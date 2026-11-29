//! Tauri commands for the Xbox POST monitor (PicoDurangoPOST over USB CDC).
//!
//! A background reader thread buffers raw POST lines into `AppState`; the
//! frontend drains and decodes them through [`xbox_poll`] with the *current*
//! database and console model, so switching console takes effect immediately.
//! Background threads never emit data events (repo rule); the only event is
//! `xbox://db-status` for database lifecycle updates.

use crate::state::{AppState, XboxReaderHandle};
use fixplay_xbox_post::{
    parse_post_line, Console, FirmwareInfo, PostPort, Severity, XboxPostDb, FIRMWARE_OPTIONS,
};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{error, info, warn};

/// Maximum number of raw POST lines buffered between two `xbox_poll` calls.
/// When full, the oldest line is dropped and counted in `xbox_dropped`.
pub const XBOX_LINE_CAP: usize = 10_000;

/// Guard against a device streaming without ever sending `\n`: bytes past
/// this point in one unterminated line are discarded instead of growing.
const MAX_LINE_BYTES: usize = 65_536;

/// A serial port offered for PicoDurangoPOST connection.
#[derive(Clone, Serialize)]
pub struct XboxPortInfo {
    pub name:        String,
    pub is_pico:     bool,
    pub description: String,
}

/// Firmware identity plus active display configuration.
#[derive(Clone, Serialize)]
pub struct XboxInfoPayload {
    pub version:    String,
    pub build_date: String,
    pub mirror:     bool,
    pub portrait:   bool,
    pub timestamps: bool,
    pub colors:     bool,
}

/// One decoded POST code, as drained by `xbox_poll`.
#[derive(Clone, Serialize)]
pub struct XboxEntryPayload {
    /// Wall-clock receipt time in milliseconds since the Unix epoch.
    pub received_at_ms: u64,
    /// Delta since the previous code, when the firmware reported one.
    pub delta_ms:       Option<f64>,
    /// Firmware component token (`SMC`, `SP`, `CPU`, `OS`).
    pub flavor:         String,
    /// Numeric POST code.
    pub code:           u64,
    /// Resolved severity (`info` / `warning` / `error`).
    pub severity:       Severity,
    /// Resolved symbolic name; empty for unknown codes.
    pub name:           String,
    /// Repair hint; empty for unknown codes.
    pub description:    String,
    /// Raw line as received from the firmware.
    pub raw:            String,
}

/// Everything the frontend needs, fetched in one round-trip.
#[derive(Serialize)]
pub struct XboxPollResult {
    pub connected: bool,
    pub info:      Option<XboxInfoPayload>,
    /// Active console code (`XOP`, `XOS`, `XOX`, `XSS`, `XSX`).
    pub console:   String,
    pub entries:   Vec<XboxEntryPayload>,
    /// Lines dropped at the buffer cap since the previous poll.
    pub dropped:   u64,
}

/// Current database metadata, returned by `xbox_get_db_info` / `xbox_update_db`.
#[derive(Clone, Serialize)]
pub struct XboxDbInfoPayload {
    pub count:   usize,
    pub updated: Option<String>,
    pub source:  String,
}

/// `xbox://db-status` event payload (setup and DB updates).
#[derive(Clone, Serialize)]
pub(crate) struct XboxDbStatusPayload {
    pub loaded:  bool,
    pub count:   Option<usize>,
    pub source:  String,
    pub updated: Option<String>,
}

/// One database search hit.
#[derive(Clone, Serialize)]
pub struct XboxSearchResultPayload {
    pub code:        String,
    pub flavor:      String,
    pub name:        String,
    pub description: String,
    pub is_error:    bool,
}

/// Appends `line` at `ts`, enforcing [`XBOX_LINE_CAP`] with drop-oldest.
///
/// An overflowing line increments `dropped` so `xbox_poll` can surface
/// "N Zeilen verworfen" instead of silently losing output.
pub(crate) fn push_line(buf: &mut VecDeque<(String, u64)>, dropped: &AtomicU64, line: String, ts: u64) {
    if buf.len() >= XBOX_LINE_CAP {
        buf.pop_front();
        dropped.fetch_add(1, Ordering::Relaxed);
    }
    buf.push_back((line, ts));
}

/// Parses and decodes buffered lines with `db` and `console`.
///
/// One payload per parseable POST line; firmware echoes, REPL text and other
/// unparseable lines are skipped. `received_at_ms` is taken from the tuple.
pub(crate) fn decode_drained(
    lines: Vec<(String, u64)>,
    db: &XboxPostDb,
    console: Console,
) -> Vec<XboxEntryPayload> {
    lines
        .into_iter()
        .filter_map(|(line, received_at_ms)| {
            let raw = parse_post_line(&line)?;
            let decoded = db.decode(raw.code, raw.flavor, console);
            Some(XboxEntryPayload {
                received_at_ms,
                delta_ms: raw.delta_ms,
                flavor: raw.flavor.as_str().to_string(),
                code: decoded.code,
                severity: decoded.severity,
                name: decoded.name,
                description: decoded.description,
                raw: line,
            })
        })
        .collect()
}

/// Copies [`FirmwareInfo`] into the frontend-facing payload.
fn info_payload(info: &FirmwareInfo) -> XboxInfoPayload {
    XboxInfoPayload {
        version:    info.version.clone(),
        build_date: info.build_date.clone(),
        mirror:     info.config.mirror,
        portrait:   info.config.portrait,
        timestamps: info.config.timestamps,
        colors:     info.config.colors,
    }
}

/// Wall-clock milliseconds since the Unix epoch (0 if the clock is before it).
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Reads raw POST lines from the cloned serial handle into the shared buffer.
///
/// Exits when the stop flag is set or on a hard transport error. It never
/// emits events — `xbox_poll` drains the buffer and decodes there.
fn reader_loop(
    mut port: Box<dyn Read + Send>,
    stop: Arc<AtomicBool>,
    lines: Arc<Mutex<VecDeque<(String, u64)>>>,
    dropped: Arc<AtomicU64>,
) {
    let mut line_buf = Vec::<u8>::with_capacity(512);
    let mut read_buf = [0u8; 1024];

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match port.read(&mut read_buf) {
            Ok(0) => {}
            Ok(n) => {
                for &byte in &read_buf[..n] {
                    if byte == b'\n' {
                        let line = String::from_utf8_lossy(&line_buf)
                            .trim_end_matches('\r')
                            .to_string();
                        line_buf.clear();
                        if !line.is_empty() {
                            let ts = now_ms();
                            push_line(&mut lines.lock().unwrap(), &dropped, line, ts);
                        }
                    } else {
                        line_buf.push(byte);
                        if line_buf.len() > MAX_LINE_BYTES {
                            warn!("xbox reader: line exceeded {MAX_LINE_BYTES} bytes without a newline — dropping");
                            line_buf.clear();
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => {
                error!("xbox reader error: {}", e);
                break;
            }
        }
    }
}

/// Stops and joins the reader thread, if one is running.
fn stop_reader(handle: XboxReaderHandle) {
    handle.stop.store(true, Ordering::Relaxed);
    let _ = handle.join.join();
}

/// Takes and joins the current reader handle from `state`.
fn stop_reader_state(state: &AppState) {
    let handle = state.xbox_reader.lock().unwrap().take();
    if let Some(handle) = handle {
        stop_reader(handle);
    }
}

/// Clones `port` and spawns a fresh reader thread, storing its handle.
fn spawn_reader(state: &AppState, port: &PostPort) -> Result<(), String> {
    let reader_port = port.try_clone().map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let lines = Arc::clone(&state.xbox_lines);
    let dropped = Arc::clone(&state.xbox_dropped);
    let join = std::thread::spawn(move || reader_loop(reader_port, stop_clone, lines, dropped));
    *state.xbox_reader.lock().unwrap() = Some(XboxReaderHandle { join, stop });
    Ok(())
}

/// Bundled Xbox POST database directory (`<resource_dir>/resources/xbox-meta`).
pub(crate) fn xbox_meta_resource_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .resource_dir()
        .ok()
        .map(|resource_dir| resource_dir.join("resources").join("xbox-meta"))
}

/// Enumerates serial ports and flags Pico-compatible ones.
#[tauri::command]
pub fn xbox_list_ports() -> Result<Vec<XboxPortInfo>, String> {
    info!("xbox_list_ports invoked");
    Ok(PostPort::list_ports()
        .into_iter()
        .map(|port| XboxPortInfo {
            name:        port.name,
            is_pico:     port.is_pico,
            description: port.description,
        })
        .collect())
}

/// Opens `port`, handshakes with the firmware and starts the `post` stream.
#[tauri::command]
pub async fn xbox_connect(port: String, app: AppHandle) -> Result<XboxInfoPayload, String> {
    info!("xbox_connect: {}", port);
    let console = crate::settings::load_settings_or_default(&app).xbox_console_model;

    tokio::task::spawn_blocking(move || -> Result<XboxInfoPayload, String> {
        let state = app.state::<AppState>();

        // Clear stale firmware chips before anything can fail: a failed
        // reconnect must not leave the previous device's identity on screen.
        *state.xbox_info.lock().unwrap() = None;

        // Pause the old reader and drop the old handle before reopening.
        stop_reader_state(&state);
        let _ = state.xbox_port.lock().unwrap().take();

        let mut post = PostPort::open(&port).map_err(|e| e.to_string())?;
        let info = post.handshake().map_err(|e| e.to_string())?;
        post.start_post().map_err(|e| e.to_string())?;

        // Fresh session: discard lines from a previous connection.
        state.xbox_lines.lock().unwrap().clear();
        state.xbox_dropped.store(0, Ordering::Relaxed);
        *state.xbox_console.lock().unwrap() = console;

        let payload = info_payload(&info);
        spawn_reader(&state, &post)?;
        *state.xbox_info.lock().unwrap() = Some(info);
        *state.xbox_port.lock().unwrap() = Some(post);
        Ok(payload)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Stops the reader, closes the port and clears the firmware info.
#[tauri::command]
pub async fn xbox_disconnect(app: AppHandle) -> Result<(), String> {
    info!("xbox_disconnect invoked");
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        stop_reader_state(&state);
        // Dropping the handle closes the underlying serial port.
        let _ = state.xbox_port.lock().unwrap().take();
        *state.xbox_info.lock().unwrap() = None;
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Resolves `xbox_poll`'s `connected` flag from the reader handle.
///
/// A stored handle with a live thread means connected. A finished thread is
/// reaped and returned so the caller can join it and close the port. `None`
/// means no reader is running — including the brief window while
/// `xbox_send_firmware_option` has paused it, which is why the panel treats
/// `connected: false` as transient while an option is in flight.
fn poll_reader_state(guard: &mut Option<XboxReaderHandle>) -> (bool, Option<XboxReaderHandle>) {
    match guard.as_ref() {
        Some(handle) if handle.join.is_finished() => (false, guard.take()),
        Some(_) => (true, None),
        None => (false, None),
    }
}

/// Drains buffered POST lines and decodes them with the current DB + console.
#[tauri::command]
pub fn xbox_poll(state: State<'_, AppState>) -> XboxPollResult {
    // If the reader exited on its own (device unplugged, read error), reap it
    // and close the stored port so the next connect starts clean.
    let (connected, exited) = {
        let mut guard = state.xbox_reader.lock().unwrap();
        poll_reader_state(&mut guard)
    };
    if let Some(handle) = exited {
        let _ = handle.join.join();
        let _ = state.xbox_port.lock().unwrap().take();
        *state.xbox_info.lock().unwrap() = None;
    }

    let console = *state.xbox_console.lock().unwrap();
    let entries = {
        let db_guard = state.xbox_db.lock().unwrap();
        match db_guard.as_ref() {
            Some(db) => {
                let lines: Vec<(String, u64)> = state.xbox_lines.lock().unwrap().drain(..).collect();
                decode_drained(lines, db, console)
            }
            // No DB loaded yet: leave the lines buffered for the next poll.
            None => Vec::new(),
        }
    };
    let info = state.xbox_info.lock().unwrap().as_ref().map(info_payload);
    let dropped = state.xbox_dropped.swap(0, Ordering::Relaxed);

    XboxPollResult {
        connected,
        info,
        console: console.as_code().to_string(),
        entries,
        dropped,
    }
}

/// Selects the console model used to resolve codes and persists it.
#[tauri::command]
pub fn xbox_set_console_model(
    model: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    info!("xbox_set_console_model: {}", model);
    let console =
        Console::from_code(&model).ok_or_else(|| format!("Unbekanntes Konsolenmodell: {model}"))?;

    let mut settings = crate::settings::load_settings(&app)?;
    settings.xbox_console_model = console;
    crate::settings::save_settings(&app, &settings)?;

    *state.xbox_console.lock().unwrap() = console;
    Ok(())
}

/// Pauses the reader, applies a firmware display option, then restarts the
/// `post` stream and the reader.
///
/// Buffered lines are preserved. On failure the port is closed and the error
/// surfaced; the user can reconnect.
#[tauri::command]
pub async fn xbox_send_firmware_option(
    option: String,
    app: AppHandle,
) -> Result<XboxInfoPayload, String> {
    info!("xbox_send_firmware_option: {}", option);
    if !FIRMWARE_OPTIONS.contains(&option.as_str()) {
        return Err(format!("Unbekannte Firmware-Option: {option}"));
    }

    tokio::task::spawn_blocking(move || -> Result<XboxInfoPayload, String> {
        let state = app.state::<AppState>();

        // The REPL sequence races with the reader: pause and join it first.
        stop_reader_state(&state);
        let mut post = state
            .xbox_port
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| "Nicht verbunden — zuerst mit dem Pico verbinden".to_string())?;

        let info = match post.set_option(&option) {
            Ok(info) => info,
            Err(e) => {
                // Dropping the handle closes the port; buffered lines survive.
                drop(post);
                *state.xbox_info.lock().unwrap() = None;
                return Err(e.to_string());
            }
        };

        if let Err(e) = post.start_post() {
            drop(post);
            *state.xbox_info.lock().unwrap() = None;
            return Err(e.to_string());
        }

        let payload = info_payload(&info);
        if let Err(e) = spawn_reader(&state, &post) {
            drop(post);
            *state.xbox_info.lock().unwrap() = None;
            return Err(e);
        }
        *state.xbox_info.lock().unwrap() = Some(info);
        *state.xbox_port.lock().unwrap() = Some(post);
        Ok(payload)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Downloads the latest database, installs it in the cache and returns metadata.
#[tauri::command]
pub async fn xbox_update_db(app: AppHandle) -> Result<XboxDbInfoPayload, String> {
    info!("xbox_update_db invoked");
    let cache_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("xbox-meta");

    let db = tokio::task::spawn_blocking(move || XboxPostDb::fetch_and_cache(&cache_dir))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Download fehlgeschlagen — Internetverbindung prüfen ({e})"))?;

    let count = db.len();
    let updated = db.updated().map(str::to_string);
    *app.state::<AppState>().xbox_db.lock().unwrap() = Some(db);

    let _ = app.emit(
        "xbox://db-status",
        XboxDbStatusPayload {
            loaded: true,
            count: Some(count),
            source: "fetched".into(),
            updated: updated.clone(),
        },
    );

    Ok(XboxDbInfoPayload {
        count,
        updated,
        source: "fetched".into(),
    })
}

/// Returns the currently loaded database metadata, if any.
#[tauri::command]
pub fn xbox_get_db_info(state: State<'_, AppState>) -> Option<XboxDbInfoPayload> {
    state.xbox_db.lock().unwrap().as_ref().map(|db| XboxDbInfoPayload {
        count:   db.len(),
        updated: db.updated().map(str::to_string),
        source:  db.source().to_string(),
    })
}

/// Searches the database, optionally restricted to one console model.
#[tauri::command]
pub fn xbox_search_db(
    query: String,
    console: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<XboxSearchResultPayload>, String> {
    let console = match console {
        Some(code) => Some(
            Console::from_code(&code).ok_or_else(|| format!("Unbekanntes Konsolenmodell: {code}"))?,
        ),
        None => None,
    };

    let db_guard = state.xbox_db.lock().unwrap();
    let Some(db) = db_guard.as_ref() else {
        return Ok(Vec::new());
    };

    Ok(db
        .search(&query, console)
        .into_iter()
        .map(|result| XboxSearchResultPayload {
            code:        result.code,
            flavor:      result.flavor,
            name:        result.name,
            description: result.description,
            is_error:    result.is_error,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Loads the committed bundled snapshot shipped in `src-tauri/resources`.
    fn bundled_db() -> XboxPostDb {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("xbox-meta");
        XboxPostDb::from_dir(&dir).expect("bundled Xbox POST snapshot must load")
    }

    #[test]
    fn push_line_caps_the_buffer_and_counts_drops() {
        let mut buf = VecDeque::new();
        let dropped = AtomicU64::new(0);
        for i in 0..(XBOX_LINE_CAP as u64 + 5) {
            push_line(&mut buf, &dropped, format!("SMC: 0x{i:04x}"), i);
        }
        assert_eq!(buf.len(), XBOX_LINE_CAP);
        assert_eq!(dropped.load(Ordering::Relaxed), 5);
        assert_eq!(buf.back().unwrap().1, XBOX_LINE_CAP as u64 + 4);
    }

    #[test]
    fn decode_drained_skips_unparseable_lines_and_stamps_received_at() {
        let db = bundled_db();
        let entries = decode_drained(
            vec![("SMC: 0xe001".into(), 111), ("help".into(), 112)],
            &db,
            Console::XboxOnePhat,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].received_at_ms, 111);
        assert_eq!(entries[0].code, 0xE001);
    }

    #[test]
    fn poll_reader_state_reports_an_absent_reader_as_disconnected() {
        // The firmware-option command pauses the reader (drops the handle); a
        // poll in that window reports disconnected. The frontend must treat it
        // as transient — that contract is pinned here.
        let mut guard = None;
        let (connected, exited) = poll_reader_state(&mut guard);
        assert!(!connected);
        assert!(exited.is_none());
    }

    #[test]
    fn poll_reader_state_reports_a_live_reader_as_connected() {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        });
        let mut guard = Some(XboxReaderHandle { join, stop: Arc::clone(&stop) });

        let (connected, exited) = poll_reader_state(&mut guard);
        assert!(connected);
        assert!(exited.is_none());

        let handle = guard.take().unwrap();
        handle.stop.store(true, Ordering::Relaxed);
        handle.join.join().unwrap();
    }

    #[test]
    fn poll_reader_state_reaps_a_finished_reader() {
        let join = std::thread::spawn(|| {});
        // Wait (bounded) for the empty thread to finish so the test is not
        // racing the scheduler.
        for _ in 0..10_000 {
            if join.is_finished() {
                break;
            }
            std::thread::yield_now();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut guard = Some(XboxReaderHandle { join, stop });

        let (connected, exited) = poll_reader_state(&mut guard);
        assert!(!connected);
        assert!(guard.is_none());
        let handle = exited.expect("finished reader must be reaped");
        handle.join.join().unwrap();
    }

    #[test]
    fn stop_reader_signals_the_flag_and_joins_the_thread() {
        // The option command must not touch the port until the reader has
        // observed the stop flag; `stop_reader` returning proves the join.
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        });

        stop_reader(XboxReaderHandle { join, stop });
    }
}
