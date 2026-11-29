//! Serial transport for the PicoDurangoPOST firmware.
//!
//! [`PostPort`] owns the serial handle and implements the REPL handshake, the
//! `post` stream trigger and the firmware-option commands. The protocol parsing
//! itself lives in [`crate::protocol`]; this module only speaks bytes and maps
//! transport failures to [`XboxPostError`].
//!
//! The reader thread that drains the live `post` stream is owned by the Tauri
//! layer (see `try_clone`): it reads raw lines while this handle stays free for
//! REPL commands after the caller has paused/joined that thread.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use fixplay_core::error::XboxPostError;
use serialport::{SerialPortInfo, SerialPortType};
use tracing::warn;

use crate::protocol::{firmware_supported, parse_config, parse_version, FirmwareInfo};

/// USB vendor ID of the Raspberry Pi RP2040 (Pico / Pico W).
const PICO_VID: u16 = 0x2E8A;

/// Baud rate of the PicoDurangoPOST USB CDC interface.
const BAUD_RATE: u32 = 115_200;

/// Per-read serial timeout. A read erroring with this timeout is how
/// [`PostPort::read_until_quiet`] detects a silence gap.
const READ_TIMEOUT: Duration = Duration::from_millis(150);

/// Silence window that ends a REPL reply read.
const REPLY_QUIET: Duration = Duration::from_millis(100);

/// Hard cap on a single REPL reply read.
const REPLY_MAX: Duration = Duration::from_secs(1);

/// Prompt printed by the PicoDurangoPOST REPL.
const REPL_PROMPT: &str = ">> ";

/// Number of attempts used to obtain the REPL prompt.
const REPL_ATTEMPTS: usize = 2;

/// Firmware display/output options that may be toggled at runtime.
///
/// `colors` is deliberately absent: enabling ANSI colour output would inject
/// escape sequences into the `post` stream, so it is not offered over the REPL.
pub const FIRMWARE_OPTIONS: [&str; 5] = ["ts", "rotate", "mirror", "config", "save"];

/// A serial port offered for PicoDurangoPOST connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostPortInfo {
    /// Operating-system port name (`/dev/ttyACM0`, `COM7`, …).
    pub name: String,
    /// Whether the port looks like a Raspberry Pi Pico / RP2040 CDC device.
    pub is_pico: bool,
    /// User-facing description (product name, or a canonical Pico label).
    pub description: String,
}

/// Minimal I/O seam over the serial handle.
///
/// The production implementation wraps `serialport::SerialPort`; tests provide
/// a fake transport so the REPL sequencing (handshake, prompt retry, option
/// command) can be exercised without hardware.
trait PortIo: Read + Write + Send {
    /// Clones the transport for the Tauri-layer reader thread.
    fn try_clone_reader(&self) -> io::Result<Box<dyn Read + Send>>;
}

/// Production [`PortIo`] backed by a `serialport` handle.
struct SerialIo(Box<dyn serialport::SerialPort>);

impl Read for SerialIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for SerialIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl PortIo for SerialIo {
    fn try_clone_reader(&self) -> io::Result<Box<dyn Read + Send>> {
        self.0
            .try_clone()
            .map(|cloned| Box::new(cloned) as Box<dyn Read + Send>)
            .map_err(io::Error::other)
    }
}

/// An open PicoDurangoPOST serial connection.
pub struct PostPort {
    /// The underlying USB CDC transport (see [`PortIo`]).
    io: Box<dyn PortIo>,
    /// Firmware identity captured by [`PostPort::handshake`] and refreshed by
    /// [`PostPort::set_option`]. Needed because the `config` command returns
    /// only the flags, not the version/build date.
    firmware: Option<FirmwareInfo>,
}

impl PostPort {
    /// Enumerates serial ports, sorted by port name.
    ///
    /// Enumeration failures are logged and reported as an empty list rather
    /// than an error, so the UI can still show its empty state.
    pub fn list_ports() -> Vec<PostPortInfo> {
        match serialport::available_ports() {
            Ok(ports) => {
                let mut infos: Vec<PostPortInfo> = ports
                    .iter()
                    .map(|port| {
                        let (is_pico, description) = describe_port(port);
                        PostPortInfo {
                            name: port.port_name.clone(),
                            is_pico,
                            description,
                        }
                    })
                    .collect();
                infos.sort_by(|a, b| a.name.cmp(&b.name));
                infos
            }
            Err(err) => {
                warn!("failed to enumerate serial ports: {err}");
                Vec::new()
            }
        }
    }

    /// Opens `port` at 115200 baud with a 150 ms read timeout.
    ///
    /// Common failures are mapped to German messages: a missing port becomes
    /// [`XboxPostError::PortNotFound`], permission and busy/lock failures become
    /// [`XboxPostError::Serial`] with an actionable hint (mirroring the UART
    /// command).
    pub fn open(port: &str) -> Result<Self, XboxPostError> {
        let serial = serialport::new(port, BAUD_RATE)
            .timeout(READ_TIMEOUT)
            .open()
            .map_err(|e| map_open_error(port, e))?;
        Ok(Self {
            io: Box::new(SerialIo(serial)),
            firmware: None,
        })
    }

    /// Performs the full handshake: enter the REPL, read and gate the firmware
    /// version, then read the active configuration.
    ///
    /// Returns the firmware identity and caches it for later
    /// [`Self::set_option`] calls. A missing `version`/`config` reply is a
    /// [`XboxPostError::Protocol`] error; firmware below the minimum supported
    /// version is [`XboxPostError::FirmwareTooOld`].
    pub fn handshake(&mut self) -> Result<FirmwareInfo, XboxPostError> {
        self.enter_repl()?;

        self.write_line("version")?;
        let version_out = self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;
        let (version, build_date) =
            parse_version(&version_out).ok_or_else(|| XboxPostError::Protocol("Versionszeile fehlt".to_string()))?;
        if !firmware_supported(&version) {
            return Err(XboxPostError::FirmwareTooOld(version));
        }

        self.write_line("config")?;
        let config_out = self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;
        let config = parse_config(&config_out)
            .ok_or_else(|| XboxPostError::Protocol("Konfigurationsausgabe fehlt".to_string()))?;

        let info = FirmwareInfo {
            version,
            build_date,
            config,
        };
        self.firmware = Some(info.clone());
        Ok(info)
    }

    /// Tells the firmware to start streaming POST codes (`post` command).
    ///
    /// Must be preceded by a successful [`Self::handshake`], which leaves the
    /// device at the REPL prompt.
    pub fn start_post(&mut self) -> Result<(), XboxPostError> {
        self.write_line("post")
    }

    /// Enters the firmware REPL by sending Ctrl-C + newline and waiting for the
    /// `>> ` prompt. Retries once before failing with
    /// [`XboxPostError::Protocol`].
    pub fn enter_repl(&mut self) -> Result<(), XboxPostError> {
        for _ in 0..REPL_ATTEMPTS {
            self.write_bytes(b"\x03\r\n")?;
            let output = self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;
            if output.contains(REPL_PROMPT) {
                return Ok(());
            }
        }
        Err(XboxPostError::Protocol("REPL-Prompt nicht erhalten".to_string()))
    }

    /// Writes `line` followed by CRLF and flushes it.
    pub fn write_line(&mut self, line: &str) -> Result<(), XboxPostError> {
        let mut bytes = Vec::with_capacity(line.len() + 2);
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        self.write_bytes(&bytes)
    }

    /// Reads until no bytes arrived for `quiet` or `max` elapsed, whichever
    /// comes first.
    ///
    /// Returns everything received as lossy UTF-8. Only hard transport failures
    /// (including a closed/disconnected port) are errors; a plain silence gap is
    /// a normal, successful return.
    pub fn read_until_quiet(&mut self, quiet: Duration, max: Duration) -> Result<String, XboxPostError> {
        let started = Instant::now();
        let mut last_data = started;
        let mut buf = Vec::with_capacity(256);
        let mut chunk = [0u8; 256];

        loop {
            if started.elapsed() >= max {
                break;
            }
            match self.io.read(&mut chunk) {
                // A zero-length read does not count as data; only the silence
                // window (or the hard cap) ends the loop.
                Ok(0) => {
                    if last_data.elapsed() >= quiet {
                        break;
                    }
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    last_data = Instant::now();
                }
                Err(ref e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                    if last_data.elapsed() >= quiet {
                        break;
                    }
                }
                Err(e) => return Err(XboxPostError::Serial(e.into())),
            }
        }

        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Applies a firmware display/output [`FIRMWARE_OPTIONS`] option and returns
    /// the refreshed firmware info.
    ///
    /// The caller must have paused/joined the `post` reader thread first: the
    /// option sequence runs over the same serial handle and would race with it.
    /// Requires a prior successful [`Self::handshake`] to know the version and
    /// build date, which the `config` reply does not repeat.
    pub fn set_option(&mut self, option: &str) -> Result<FirmwareInfo, XboxPostError> {
        if !FIRMWARE_OPTIONS.contains(&option) {
            return Err(XboxPostError::Protocol(format!("unbekannte Option: {option}")));
        }
        let (version, build_date) = match &self.firmware {
            Some(info) => (info.version.clone(), info.build_date.clone()),
            None => return Err(XboxPostError::Protocol("Handshake nicht ausgeführt".to_string())),
        };

        // Leave the post stream (or a half-typed line) and wait for the prompt.
        self.write_bytes(b"\x03")?;
        self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;

        self.write_line(option)?;
        self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;

        self.write_line("config")?;
        let config_out = self.read_until_quiet(REPLY_QUIET, REPLY_MAX)?;
        let config = parse_config(&config_out)
            .ok_or_else(|| XboxPostError::Protocol("Konfigurationsausgabe fehlt".to_string()))?;

        let info = FirmwareInfo {
            version,
            build_date,
            config,
        };
        self.firmware = Some(info.clone());
        Ok(info)
    }

    /// Clones the underlying handle for a reader thread (see module docs).
    ///
    /// The returned reader is exactly the transport's read half; the Tauri
    /// layer treats it as a plain `Read` (it never issues REPL commands there).
    pub fn try_clone(&self) -> Result<Box<dyn Read + Send>, XboxPostError> {
        self.io
            .try_clone_reader()
            .map_err(|e| XboxPostError::Serial(e.into()))
    }

    /// Writes raw bytes and flushes the port.
    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), XboxPostError> {
        self.io
            .write_all(bytes)
            .map_err(|e| XboxPostError::Serial(e.into()))?;
        self.io.flush().map_err(|e| XboxPostError::Serial(e.into()))
    }
}

/// Classifies a serial port for the PicoDurangoPOST UI.
///
/// Returns `(is_pico, description)`. An RP2040 vendor ID is always a Pico; a
/// product/manufacturer hint such as "CDC", "Pico" or "Raspberry" marks other
/// CDC devices as Pico-compatible and uses the product name as description.
/// Everything else is reported as `(false, product_name_or_empty)`.
pub fn describe_port(port: &SerialPortInfo) -> (bool, String) {
    let SerialPortType::UsbPort(usb) = &port.port_type else {
        return (false, String::new());
    };

    if usb.vid == PICO_VID {
        return (true, "Raspberry Pi Pico (RP2040)".to_string());
    }

    let product = usb.product.as_deref().unwrap_or("");
    let manufacturer = usb.manufacturer.as_deref().unwrap_or("");
    let product_lower = product.to_ascii_lowercase();
    let manufacturer_lower = manufacturer.to_ascii_lowercase();
    let looks_like_pico = ["cdc", "pico", "raspberry", "rp2040"]
        .iter()
        .any(|hint| product_lower.contains(hint) || manufacturer_lower.contains(hint))
        || product_lower.contains("usb serial");

    if looks_like_pico {
        let description = if product.is_empty() {
            "USB CDC (RP2040)"
        } else {
            product
        };
        (true, description.to_string())
    } else {
        (false, product.to_string())
    }
}

/// Maps a serial-port open failure to a German [`XboxPostError`].
///
/// Mirrors the hints the UART command gives for the same failure modes.
fn map_open_error(port: &str, err: serialport::Error) -> XboxPostError {
    match err.kind() {
        serialport::ErrorKind::NoDevice | serialport::ErrorKind::Io(io::ErrorKind::NotFound) => {
            XboxPostError::PortNotFound(port.to_string())
        }
        serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied) => {
            XboxPostError::Serial(format!("Kein Zugriff auf {port} — fehlende Berechtigung (dialout-Gruppe?)").into())
        }
        _ if err.to_string().contains("lock") || err.to_string().contains("busy") => {
            XboxPostError::Serial(format!("Port {port} bereits in Benutzung — andere App geöffnet?").into())
        }
        _ => XboxPostError::Serial(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// Scripted fake transport: each `read` returns the next queued reply chunk;
    /// once the queue is empty, `read` simulates the serial timeout after a
    /// short sleep so `read_until_quiet` ends the reply at its quiet window.
    struct FakeIo {
        replies: VecDeque<Vec<u8>>,
        written: Arc<Mutex<Vec<u8>>>,
        /// Set after a queued chunk is fully returned: the next read simulates
        /// the firmware's silence gap, so each chunk ends exactly one
        /// `read_until_quiet` call (a real reply is not glued to the next one).
        silence_pending: bool,
    }

    impl Read for FakeIo {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.silence_pending {
                self.silence_pending = false;
                std::thread::sleep(Duration::from_millis(110));
                return Err(io::Error::new(io::ErrorKind::TimedOut, "fake silence"));
            }
            if let Some(mut front) = self.replies.pop_front() {
                let n = front.len().min(buf.len());
                buf[..n].copy_from_slice(&front[..n]);
                if n < front.len() {
                    front.drain(..n);
                    self.replies.push_front(front);
                } else {
                    self.silence_pending = true;
                }
                return Ok(n);
            }
            std::thread::sleep(Duration::from_millis(110));
            Err(io::Error::new(io::ErrorKind::TimedOut, "fake silence"))
        }
    }

    impl Write for FakeIo {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl PortIo for FakeIo {
        fn try_clone_reader(&self) -> io::Result<Box<dyn Read + Send>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "fake transport"))
        }
    }

    /// Builds a `PostPort` over a scripted fake transport and returns the bytes
    /// the port writes.
    fn fake_port(replies: &[&str]) -> (PostPort, Arc<Mutex<Vec<u8>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let io = FakeIo {
            replies: replies.iter().map(|reply| reply.as_bytes().to_vec()).collect(),
            written: Arc::clone(&written),
            silence_pending: false,
        };
        (
            PostPort {
                io: Box::new(io),
                firmware: None,
            },
            written,
        )
    }

    fn take_written(written: &Arc<Mutex<Vec<u8>>>) -> String {
        String::from_utf8_lossy(&written.lock().unwrap()).into_owned()
    }

    #[test]
    fn handshake_accepts_echoed_version_and_config_replies() {
        let (mut port, written) = fake_port(&[
            ">> ",
            "version\r\n\r\nFW: v0.4.0 20260830\r\n>> ",
            "config\r\nDisplay mirrored: ON\r\nDisp rotation portrait: OFF\r\nPrint timestamps: ON\r\nPrint colors: OFF\r\n>> ",
        ]);

        let info = port.handshake().unwrap();
        assert_eq!(info.version, "v0.4.0");
        assert_eq!(info.build_date, "20260830");
        assert!(info.config.mirror && info.config.timestamps);
        assert!(!info.config.portrait && !info.config.colors);

        let sent = take_written(&written);
        assert!(sent.contains("\u{3}\r\n"), "missing Ctrl-C: {sent:?}");
        assert!(sent.contains("version\r\n"), "{sent:?}");
        assert!(sent.contains("config\r\n"), "{sent:?}");
    }

    #[test]
    fn handshake_rejects_firmware_below_the_minimum() {
        let (mut port, _) = fake_port(&[">> ", "FW: v0.3.9 20250101\r\n"]);
        let err = port.handshake().unwrap_err();
        assert!(
            matches!(err, XboxPostError::FirmwareTooOld(ref version) if version == "v0.3.9"),
            "{err:?}"
        );
    }

    #[test]
    fn enter_repl_retries_once_before_the_prompt_arrives() {
        let (mut port, written) = fake_port(&["booting\r\n", ">> "]);
        port.enter_repl().unwrap();
        assert_eq!(take_written(&written).matches('\u{3}').count(), 2);
    }

    #[test]
    fn enter_repl_fails_after_two_missing_prompts() {
        let (mut port, _) = fake_port(&["no prompt\r\n", "still none\r\n"]);
        let err = port.enter_repl().unwrap_err();
        assert!(matches!(err, XboxPostError::Protocol(_)), "{err:?}");
        assert!(err.to_string().contains("REPL-Prompt"), "{err}");
    }

    #[test]
    fn set_option_refreshes_the_cached_config() {
        let (mut port, written) = fake_port(&[
            ">> ",
            "FW: v0.4.0 20260830\r\n",
            "Display mirrored: OFF\r\nDisp rotation portrait: OFF\r\nPrint timestamps: OFF\r\nPrint colors: OFF\r\n",
            // set_option: prompt after Ctrl-C, option echo, refreshed config.
            ">> ",
            "ts\r\n",
            "Display mirrored: OFF\r\nDisp rotation portrait: OFF\r\nPrint timestamps: ON\r\nPrint colors: OFF\r\n",
        ]);

        let before = port.handshake().unwrap();
        assert!(!before.config.timestamps);

        let after = port.set_option("ts").unwrap();
        assert!(after.config.timestamps);
        // The version/build date survive: `config` does not repeat them.
        assert_eq!(after.version, "v0.4.0");
        assert_eq!(after.build_date, "20260830");

        let sent = take_written(&written);
        assert!(sent.contains("ts\r\n"), "{sent:?}");
        // set_option leaves restarting the `post` stream to the caller.
        assert!(!sent.contains("post\r\n"), "{sent:?}");
    }

    #[test]
    fn start_post_writes_the_post_command() {
        // The option command restarts the stream through `start_post`; this
        // pins the restart half of that sequence.
        let (mut port, written) = fake_port(&[]);
        port.start_post().unwrap();
        assert_eq!(take_written(&written), "post\r\n");
    }

    #[test]
    fn set_option_rejects_unknown_options_and_missing_handshake() {
        let (mut port, written) = fake_port(&[]);

        let err = port.set_option("colors").unwrap_err();
        assert!(err.to_string().contains("unbekannte Option"), "{err}");

        let err = port.set_option("ts").unwrap_err();
        assert!(err.to_string().contains("Handshake"), "{err}");

        assert!(written.lock().unwrap().is_empty());
    }

    #[test]
    fn describe_port_detects_pico_and_cdc_hints() {
        let p = serialport::SerialPortInfo {
            port_name: "/dev/ttyACM0".into(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: 0x2E8A,
                pid: 0x000A,
                serial_number: None,
                manufacturer: Some("Raspberry Pi".into()),
                product: Some("Pico".into()),
            }),
        };
        assert!(describe_port(&p).0);
        assert_eq!(describe_port(&p).1, "Raspberry Pi Pico (RP2040)");

        let q = serialport::SerialPortInfo {
            port_name: "COM7".into(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: 0x1234,
                pid: 1,
                serial_number: None,
                manufacturer: None,
                product: Some("USB CDC Bridge".into()),
            }),
        };
        assert!(describe_port(&q).0);
        assert_eq!(describe_port(&q).1, "USB CDC Bridge");
        assert!(FIRMWARE_OPTIONS.iter().all(|o| *o != "colors"));
    }

    #[test]
    fn firmware_options_are_the_five_supported_ones() {
        assert_eq!(FIRMWARE_OPTIONS.len(), 5);
        assert!(FIRMWARE_OPTIONS.contains(&"ts"));
        assert!(FIRMWARE_OPTIONS.contains(&"rotate"));
        assert!(FIRMWARE_OPTIONS.contains(&"mirror"));
        assert!(FIRMWARE_OPTIONS.contains(&"config"));
        assert!(FIRMWARE_OPTIONS.contains(&"save"));
        assert!(FIRMWARE_OPTIONS.iter().all(|o| *o != "colors"));
    }

    #[test]
    fn describe_port_rejects_unrelated_usb_and_non_usb_ports() {
        let usb = serialport::SerialPortInfo {
            port_name: "COM3".into(),
            port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: 0x0403,
                pid: 0x6001,
                serial_number: None,
                manufacturer: Some("FTDI".into()),
                product: Some("FT232R USB UART".into()),
            }),
        };
        let (is_pico, description) = describe_port(&usb);
        assert!(!is_pico);
        assert_eq!(description, "FT232R USB UART");

        let native = serialport::SerialPortInfo {
            port_name: "/dev/ttyS0".into(),
            port_type: serialport::SerialPortType::PciPort,
        };
        assert_eq!(describe_port(&native), (false, String::new()));
    }

    #[test]
    fn map_open_error_reports_missing_port_in_german() {
        let err = serialport::Error::new(serialport::ErrorKind::Io(std::io::ErrorKind::NotFound), "not found");
        match map_open_error("/dev/ttyACM9", err) {
            XboxPostError::PortNotFound(name) => assert_eq!(name, "/dev/ttyACM9"),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn map_open_error_hints_permission_denied() {
        let err = serialport::Error::new(
            serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied),
            "denied",
        );
        let message = map_open_error("/dev/ttyACM0", err).to_string();

        assert!(message.contains("Kein Zugriff"), "{message}");
        assert!(message.contains("dialout"), "{message}");
    }

    #[test]
    fn map_open_error_hints_busy_lock() {
        let err = serialport::Error::new(serialport::ErrorKind::Unknown, "port is locked by another process");
        let message = map_open_error("/dev/ttyACM0", err).to_string();
        assert!(message.contains("bereits in Benutzung"), "{message}");
    }
}
