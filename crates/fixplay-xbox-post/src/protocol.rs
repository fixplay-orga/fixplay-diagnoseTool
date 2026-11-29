//! Pure parsing of the PicoDurangoPOST serial protocol.
//!
//! Everything here is side-effect free so it can be unit tested without a
//! device: ANSI stripping, POST/version/config line parsing and the firmware
//! version gate.

use serde::{Deserialize, Serialize};

/// Minimum PicoDurangoPOST firmware version supported by this crate.
pub const MIN_FIRMWARE: (u16, u16, u16) = (0, 4, 0);

/// Firmware component that emitted a POST/error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// System management controller (`SMC`).
    Smc,
    /// Southbridge / service processor (`SP`).
    Sp,
    /// Central processing unit (`CPU`).
    Cpu,
    /// Operating system (`OS`).
    Os,
}

impl Flavor {
    /// Canonical uppercase token as printed by the firmware.
    pub fn as_str(&self) -> &'static str {
        match self {
            Flavor::Smc => "SMC",
            Flavor::Sp => "SP",
            Flavor::Cpu => "CPU",
            Flavor::Os => "OS",
        }
    }

    /// Parses a firmware token case-insensitively.
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_uppercase().as_str() {
            "SMC" => Some(Flavor::Smc),
            "SP" => Some(Flavor::Sp),
            "CPU" => Some(Flavor::Cpu),
            "OS" => Some(Flavor::Os),
            _ => None,
        }
    }
}

/// Xbox console model, matching the console codes used by the error database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Console {
    /// Xbox One (original / "phat", code `XOP`).
    XboxOnePhat,
    /// Xbox One S (code `XOS`).
    XboxOneS,
    /// Xbox One X (code `XOX`).
    XboxOneX,
    /// Xbox Series S (code `XSS`).
    XboxSeriesS,
    /// Xbox Series X (code `XSX`).
    XboxSeriesX,
}

impl Console {
    /// The database console code (`XOP`, `XOS`, `XOX`, `XSS`, `XSX`).
    pub fn as_code(&self) -> &'static str {
        match self {
            Console::XboxOnePhat => "XOP",
            Console::XboxOneS => "XOS",
            Console::XboxOneX => "XOX",
            Console::XboxSeriesS => "XSS",
            Console::XboxSeriesX => "XSX",
        }
    }

    /// Parses a console code case-insensitively.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_uppercase().as_str() {
            "XOP" => Some(Console::XboxOnePhat),
            "XOS" => Some(Console::XboxOneS),
            "XOX" => Some(Console::XboxOneX),
            "XSS" => Some(Console::XboxSeriesS),
            "XSX" => Some(Console::XboxSeriesX),
            _ => None,
        }
    }

    /// Whether a database row applies to this console.
    ///
    /// A row whose first console entry is `ALL` matches every console;
    /// otherwise the row must contain this console's code.
    pub fn matches(&self, row_consoles: &[String]) -> bool {
        if let Some(first) = row_consoles.first() {
            if first.trim().eq_ignore_ascii_case("ALL") {
                return true;
            }
        }
        row_consoles
            .iter()
            .any(|code| code.trim().eq_ignore_ascii_case(self.as_code()))
    }
}

/// Display/output options reported by the firmware `config` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FirmwareConfig {
    /// Display output is mirrored.
    pub mirror: bool,
    /// Display is rotated to portrait.
    pub portrait: bool,
    /// Lines are prefixed with timestamps.
    pub timestamps: bool,
    /// ANSI colours are enabled.
    pub colors: bool,
}

/// Firmware identity reported by the `version` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareInfo {
    /// Version string, for example `v0.4.0`.
    pub version: String,
    /// Build date, for example `20260830`.
    pub build_date: String,
    /// Active display/output configuration.
    pub config: FirmwareConfig,
}

/// A single POST/error code parsed from a firmware line.
#[derive(Debug, Clone, PartialEq)]
pub struct RawCode {
    /// Firmware component that emitted the code.
    pub flavor: Flavor,
    /// Numeric error code.
    pub code: u64,
    /// Milliseconds since the previous code, when the firmware reported it.
    pub delta_ms: Option<f64>,
}

/// Removes ANSI CSI escape sequences (colour codes) from `input`.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Parses a single POST line such as `SMC: 0xe001 (+12.345 mS)`.
///
/// Returns `None` for anything that is not a POST code (firmware echo, REPL
/// help text, non-hex payloads, codes longer than 16 hex digits, …). Short
/// codes are valid: the firmware prints them with `0x%llx`.
pub fn parse_post_line(line: &str) -> Option<RawCode> {
    let cleaned = strip_ansi(line);
    let (token, rest) = cleaned.trim().split_once(':')?;
    let flavor = Flavor::from_token(token.trim())?;

    let rest = rest.trim();
    let hex = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))?;
    let hex_len = hex.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
    if hex_len == 0 || hex_len > 16 {
        return None;
    }

    let code = u64::from_str_radix(&hex[..hex_len], 16).ok()?;
    let delta_ms = parse_delta(&hex[hex_len..])?;
    Some(RawCode { flavor, code, delta_ms })
}

/// Parses the optional ` (+N.NNN mS)` suffix of a POST line.
///
/// The outer `Option` fails on malformed suffixes; the inner one is `None` when
/// the suffix is absent.
fn parse_delta(suffix: &str) -> Option<Option<f64>> {
    let suffix = suffix.trim();
    if suffix.is_empty() {
        return Some(None);
    }
    let inner = suffix.strip_prefix('(')?.strip_suffix(')')?.trim();
    let inner = inner.strip_prefix('+')?.trim();
    let number = inner.strip_suffix("mS")?.trim();
    number.parse::<f64>().ok().map(Some)
}

/// Parses a firmware version reply (`FW: v0.4.0 20260830`) into
/// `(version, build_date)`.
///
/// The reply is scanned line by line because the firmware REPL echoes the typed
/// command and appends a prompt, e.g. `"version\r\n\r\nFW: v0.4.0 …\r\n>> "`.
/// The first line whose trimmed form starts with `FW: ` wins; a bare reply
/// without the echo and prompt is accepted too.
pub fn parse_version(line: &str) -> Option<(String, String)> {
    let cleaned = strip_ansi(line);
    for line in cleaned.lines() {
        let Some(rest) = line.trim().strip_prefix("FW: ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let version = parts.next()?.to_string();
        let build_date = parts.next()?.to_string();
        return Some((version, build_date));
    }
    None
}

/// Parses the firmware `config` output into [`FirmwareConfig`].
///
/// Requires at least one known label; missing labels keep their default
/// (`false`).
pub fn parse_config(input: &str) -> Option<FirmwareConfig> {
    let cleaned = strip_ansi(input);
    let mut config = FirmwareConfig::default();
    let mut found = false;

    for line in cleaned.lines() {
        if let Some(on) = flag_value(line, "Display mirrored:") {
            config.mirror = on;
            found = true;
        } else if let Some(on) = flag_value(line, "Disp rotation portrait:") {
            config.portrait = on;
            found = true;
        } else if let Some(on) = flag_value(line, "Print timestamps:") {
            config.timestamps = on;
            found = true;
        } else if let Some(on) = flag_value(line, "Print colors:") {
            config.colors = on;
            found = true;
        }
    }

    found.then_some(config)
}

/// Reads the value after a `label:` prefix as an ON/OFF flag.
fn flag_value(line: &str, label: &str) -> Option<bool> {
    let value = line.trim().strip_prefix(label)?;
    Some(value.trim().to_ascii_uppercase().contains("ON"))
}

/// Parses the leading `major.minor[.patch]` of a version string.
///
/// A leading `v`/`V` and any suffix such as `-dev` are ignored, so
/// `git describe` output like `v0.4.0-dev` yields `(0, 4, 0)`.
pub fn parse_semver(version: &str) -> Option<(u16, u16, u16)> {
    let trimmed = version.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let numeric: String = without_v
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();

    let mut parts = numeric.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = match parts.next() {
        Some(part) => part.parse().ok()?,
        None => 0,
    };
    Some((major, minor, patch))
}

/// Whether `version` satisfies [`MIN_FIRMWARE`].
pub fn firmware_supported(version: &str) -> bool {
    parse_semver(version).is_some_and(|version| version >= MIN_FIRMWARE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_color_codes() {
        assert_eq!(strip_ansi("\u{1b}[32mSMC\u{1b}[0m: 0xe001"), "SMC: 0xe001");
    }

    #[test]
    fn parse_post_line_accepts_post_codes() {
        assert_eq!(
            parse_post_line("SMC: 0xe001").unwrap(),
            RawCode {
                flavor: Flavor::Smc,
                code: 0xE001,
                delta_ms: None
            }
        );
        assert_eq!(parse_post_line("CPU: 0x14ff (+0.000 mS)").unwrap().code, 0x14FF);
        assert_eq!(
            parse_post_line("SP : 0x75 (+4252.064 mS)").unwrap(),
            RawCode {
                flavor: Flavor::Sp,
                code: 0x75,
                delta_ms: Some(4252.064)
            }
        );
        assert_eq!(parse_post_line("OS: 0x10000a113").unwrap().code, 0x10000A113);
    }

    #[test]
    fn parse_post_line_rejects_non_post_lines() {
        assert!(parse_post_line("post").is_none());
        assert!(parse_post_line("  help    - Show this help message").is_none());
        assert!(parse_post_line("SMC: 0xZZ").is_none()); // non-hex
        assert!(parse_post_line("SM: 0xe001").is_none()); // bad flavour
        assert!(parse_post_line("SMC: e001").is_none()); // missing 0x
        assert!(parse_post_line("SMC: 0x1234567890abcdef0").is_none()); // > 16 digits
    }

    #[test]
    fn parse_post_line_accepts_short_codes() {
        // The firmware prints codes with `0x%llx`, so short codes are real.
        assert!(parse_post_line("SMC: 0x12").is_some());
    }

    #[test]
    fn parse_version_reads_fw_line() {
        assert_eq!(
            parse_version("FW: v0.4.0 20260830\r\n").unwrap(),
            ("v0.4.0".into(), "20260830".into())
        );
        assert!(parse_version(">> ").is_none());
    }

    #[test]
    fn parse_version_skips_the_repl_echo_and_prompt() {
        // What the Pico actually sends after `version`: the typed characters are
        // echoed, then the FW line, then the prompt.
        let reply = "version\r\n\r\nFW: v0.4.0 20260830\r\n>> ";
        assert_eq!(
            parse_version(reply).unwrap(),
            ("v0.4.0".into(), "20260830".into())
        );
    }

    #[test]
    fn parse_version_strips_ansi_colour_codes() {
        let reply = "\u{1b}[32mFW: v0.4.0 20260830\u{1b}[0m\r\n>> ";
        assert_eq!(
            parse_version(reply).unwrap(),
            ("v0.4.0".into(), "20260830".into())
        );
    }

    #[test]
    fn parse_config_reads_flags() {
        let cfg = parse_config(
            "Display mirrored: ON\nDisp rotation portrait: OFF\nPrint timestamps: OFF\nPrint colors: ON\n",
        )
        .unwrap();
        assert!(cfg.mirror && cfg.colors && !cfg.portrait && !cfg.timestamps);
    }

    #[test]
    fn parse_semver_parses_numeric_prefix() {
        assert_eq!(parse_semver("v0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v0.4.0-dev"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v0.4"), Some((0, 4, 0)));
    }

    #[test]
    fn firmware_supported_gates_min_version() {
        assert!(!firmware_supported("v0.3.9"));
        assert!(firmware_supported("v0.4.0"));
        assert!(firmware_supported("v0.5.1-dev"));
    }

    #[test]
    fn flavor_tokens_are_case_insensitive() {
        assert_eq!(Flavor::from_token("smc"), Some(Flavor::Smc));
        assert_eq!(Flavor::from_token(" Sp "), Some(Flavor::Sp));
        assert_eq!(Flavor::from_token("CPU"), Some(Flavor::Cpu));
        assert_eq!(Flavor::from_token("os"), Some(Flavor::Os));
        assert_eq!(Flavor::from_token("bogus"), None);
        assert_eq!(Flavor::Smc.as_str(), "SMC");
        assert_eq!(Flavor::Os.as_str(), "OS");
    }

    #[test]
    fn console_codes_round_trip() {
        for console in [
            Console::XboxOnePhat,
            Console::XboxOneS,
            Console::XboxOneX,
            Console::XboxSeriesS,
            Console::XboxSeriesX,
        ] {
            assert_eq!(Console::from_code(console.as_code()), Some(console));
        }
        assert_eq!(Console::XboxOnePhat.as_code(), "XOP");
        assert_eq!(Console::XboxSeriesX.as_code(), "XSX");
        assert_eq!(Console::from_code("xop"), Some(Console::XboxOnePhat));
        assert_eq!(Console::from_code("nope"), None);
    }

    #[test]
    fn console_matches_respects_all_and_codes() {
        let row = vec!["XOP".to_string(), "XOS".to_string()];
        assert!(Console::XboxOnePhat.matches(&row));
        assert!(Console::XboxOneS.matches(&row));
        assert!(!Console::XboxSeriesX.matches(&row));

        let all = vec!["ALL".to_string()];
        assert!(Console::XboxSeriesS.matches(&all));

        assert!(!Console::XboxOnePhat.matches(&[]));
    }
}
