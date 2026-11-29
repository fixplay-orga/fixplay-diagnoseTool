//! Pure POST-code decoding and error-database search.
//!
//! [`Severity`], [`DecodedCode`] and [`SearchResult`] are the data shapes the
//! Tauri layer hands to the UI. The actual algorithms live here as free
//! functions over the error-database row slices; [`crate::error_db::XboxPostDb`]
//! exposes them as `decode`/`search` methods.

use serde::{Deserialize, Serialize};

use crate::error_db::{ErrorMaskDef, OsErrorDef, PostCodeDef};
use crate::protocol::{Console, Flavor};

/// Maximum number of results returned by a database search.
pub const SEARCH_LIMIT: usize = 200;

/// How severe a decoded POST code is.
///
/// Serialised in `snake_case` (`"info"`, `"warning"`, `"error"`) for the
/// frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational / non-fatal code (also the fallback for unknown codes).
    Info,
    /// Warning-level code.
    Warning,
    /// Fatal error.
    Error,
}

/// A POST code resolved against the error database.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedCode {
    /// Numeric code as received from the firmware.
    pub code: u64,
    /// Firmware component that emitted the code.
    pub flavor: Flavor,
    /// Resolved severity.
    pub severity: Severity,
    /// Resolved symbolic name; empty when the code is unknown.
    pub name: String,
    /// Repair hint; empty when the code is unknown.
    pub description: String,
}

/// One hit from [`crate::error_db::XboxPostDb::search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// Code formatted as `0x` plus uppercase hex.
    pub code: String,
    /// Firmware component token (`SMC`, `SP`, `CPU`, `OS`).
    pub flavor: String,
    /// Symbolic name prefixed with the flavor token, e.g. `SMC_FATAL_V12`.
    pub name: String,
    /// Human-readable description / repair hint.
    pub description: String,
    /// Whether the row represents an error.
    pub is_error: bool,
}

/// Decodes `code` against the database tables using the five-stage algorithm.
///
/// 1. Exact rows (genuinely empty bitmask) matching code, flavour and console.
/// 2. Bitmask rows where `code & bitmask == row.code`, ordered by bitmask
///    descending (MSB→LSB), names joined with `_` and descriptions with `; `.
/// 3. The first error mask where `code & bitmask == row.code`, name
///    `"{flavor}_{mask.name}_{code:04X}"` and [`Severity::Error`].
/// 4. For `Os`, an exact `os_errors` lookup; OS codes are errors, so
///    [`Severity::Error`].
/// 5. Fallback: empty name/description, [`Severity::Info`].
///
/// `0xFFFF` is a real bitmask and therefore only participates in stage 2, never
/// in the exact stage.
pub(crate) fn decode_rows(
    post_codes: &[PostCodeDef],
    error_masks: &[ErrorMaskDef],
    os_errors: &[OsErrorDef],
    code: u64,
    flavor: Flavor,
    console: Console,
) -> DecodedCode {
    // Stage 1: genuinely unmasked exact rows.
    if let Some(row) = post_codes
        .iter()
        .find(|row| row.bitmask.is_none() && row.code == code && row.flavor == flavor && console.matches(&row.consoles))
    {
        return DecodedCode {
            code,
            flavor,
            severity: severity_from_error(row.is_error),
            name: format!("{}_{}", flavor.as_str(), row.name),
            description: row.description.clone(),
        };
    }

    // Stage 2: bitmask rows, most significant mask first.
    let mut matched: Vec<(u64, &PostCodeDef)> = post_codes
        .iter()
        .filter(|row| row.flavor == flavor && console.matches(&row.consoles))
        .filter_map(|row| {
            row.bitmask
                .filter(|mask| (code & *mask) == row.code)
                .map(|mask| (mask, row))
        })
        .collect();
    if !matched.is_empty() {
        matched.sort_by_key(|(mask, _)| std::cmp::Reverse(*mask));
        let name = matched
            .iter()
            .map(|(_, row)| row.name.as_str())
            .collect::<Vec<_>>()
            .join("_");
        let description = matched
            .iter()
            .map(|(_, row)| row.description.as_str())
            .filter(|description| !description.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let severity = if matched.iter().any(|(_, row)| row.is_error) {
            Severity::Error
        } else {
            Severity::Info
        };
        return DecodedCode {
            code,
            flavor,
            severity,
            name: format!("{}_{}", flavor.as_str(), name),
            description,
        };
    }

    // Stage 3: error masks, e.g. SMC 0xE7A1 -> "SMC_FATAL_E7A1".
    if let Some(row) = error_masks
        .iter()
        .find(|row| row.flavor == flavor && console.matches(&row.consoles) && (code & row.bitmask) == row.code)
    {
        return DecodedCode {
            code,
            flavor,
            severity: Severity::Error,
            name: format!("{}_{}_{:04X}", flavor.as_str(), row.name, code),
            description: row.description.clone(),
        };
    }

    // Stage 4: OS error codes from oserrors.csv (our addition over XPM).
    if flavor == Flavor::Os {
        if let Some(row) = os_errors
            .iter()
            .find(|row| row.flavor == flavor && row.code == code && console.matches(&row.consoles))
        {
            return DecodedCode {
                code,
                flavor,
                severity: Severity::Error,
                name: format!("{}_{}", flavor.as_str(), row.name),
                description: row.description.clone(),
            };
        }
    }

    // Stage 5: unknown code.
    DecodedCode {
        code,
        flavor,
        severity: Severity::Info,
        name: String::new(),
        description: String::new(),
    }
}

/// Searches all three tables for `query`.
///
/// The query is matched case-insensitively as a substring of the prefixed code
/// (`0xE001`), the bare hex code (`E001`), the name or the description. When
/// `console` is given, rows that do not apply to it are skipped. Names are
/// reported flavor-prefixed (e.g. `SMC_FATAL_V12`), matching decoded names. At
/// most [`SEARCH_LIMIT`] results are returned; an empty or whitespace-only
/// query yields no results.
pub(crate) fn search_rows(
    post_codes: &[PostCodeDef],
    error_masks: &[ErrorMaskDef],
    os_errors: &[OsErrorDef],
    query: &str,
    console: Option<Console>,
) -> Vec<SearchResult> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }

    let mut results = Vec::new();
    for row in post_codes {
        if results.len() == SEARCH_LIMIT {
            return results;
        }
        if !row_matches(&needle, row.code, row.flavor.as_str(), &row.name, &row.description)
            || !console_applies(console, &row.consoles)
        {
            continue;
        }
        results.push(SearchResult {
            code: format!("0x{:X}", row.code),
            flavor: row.flavor.as_str().to_string(),
            name: format!("{}_{}", row.flavor.as_str(), row.name),
            description: row.description.clone(),
            is_error: row.is_error,
        });
    }

    for row in error_masks {
        if results.len() == SEARCH_LIMIT {
            return results;
        }
        if !row_matches(&needle, row.code, row.flavor.as_str(), &row.name, &row.description)
            || !console_applies(console, &row.consoles)
        {
            continue;
        }
        results.push(SearchResult {
            code: format!("0x{:X}", row.code),
            flavor: row.flavor.as_str().to_string(),
            name: format!("{}_{}", row.flavor.as_str(), row.name),
            description: row.description.clone(),
            is_error: true,
        });
    }

    for row in os_errors {
        if results.len() == SEARCH_LIMIT {
            return results;
        }
        if !row_matches(&needle, row.code, row.flavor.as_str(), &row.name, &row.description)
            || !console_applies(console, &row.consoles)
        {
            continue;
        }
        results.push(SearchResult {
            code: format!("0x{:X}", row.code),
            flavor: row.flavor.as_str().to_string(),
            name: format!("{}_{}", row.flavor.as_str(), row.name),
            description: row.description.clone(),
            is_error: true,
        });
    }

    results
}

/// Maps an `IsError` flag onto its severity.
fn severity_from_error(is_error: bool) -> Severity {
    if is_error {
        Severity::Error
    } else {
        Severity::Info
    }
}

/// Whether an optional console filter accepts a row.
fn console_applies(console: Option<Console>, row_consoles: &[String]) -> bool {
    console.is_none_or(|console| console.matches(row_consoles))
}

/// Whether `needle` (already lowercased) occurs in the code, the name, the
/// flavor-prefixed display name (`SMC_FATAL_V12`), the flavor token (`SMC`) or
/// the description.
fn row_matches(needle: &str, code: u64, flavor: &str, name: &str, description: &str) -> bool {
    let bare = format!("{code:X}").to_lowercase();
    let prefixed = format!("0x{bare}");
    let display_name = format!("{flavor}_{name}").to_lowercase();
    prefixed.contains(needle)
        || bare.contains(needle)
        || name.to_lowercase().contains(needle)
        || display_name.contains(needle)
        || flavor.to_lowercase().contains(needle)
        || description.to_lowercase().contains(needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error_db::XboxPostDb;

    /// Builds a `postcodes.csv` row for the fixture database.
    fn post(
        consoles: &[&str],
        flavor: Flavor,
        code: u64,
        bitmask: Option<u64>,
        is_error: bool,
        name: &str,
        description: &str,
    ) -> PostCodeDef {
        PostCodeDef {
            consoles: consoles.iter().map(|c| c.to_string()).collect(),
            flavor,
            code,
            bitmask,
            is_error,
            name: name.to_string(),
            description: description.to_string(),
        }
    }

    /// Builds an `errormasks.csv` row for the fixture database.
    fn mask_row(
        consoles: &[&str],
        flavor: Flavor,
        bitmask: u64,
        code: u64,
        name: &str,
        description: &str,
    ) -> ErrorMaskDef {
        ErrorMaskDef {
            consoles: consoles.iter().map(|c| c.to_string()).collect(),
            flavor,
            bitmask,
            code,
            name: name.to_string(),
            description: description.to_string(),
        }
    }

    /// Builds an `oserrors.csv` row for the fixture database.
    fn os_row(consoles: &[&str], code: u64, name: &str, description: &str) -> OsErrorDef {
        OsErrorDef {
            consoles: consoles.iter().map(|c| c.to_string()).collect(),
            flavor: Flavor::Os,
            code,
            name: name.to_string(),
            description: description.to_string(),
        }
    }

    /// Fixture DB covering every decode stage and the search paths.
    ///
    /// `0x9001` exists twice: once with an empty bitmask (the real exact row)
    /// and once with `0xFFFF` to prove the exact stage ignores masked rows.
    fn fixture_db() -> XboxPostDb {
        XboxPostDb::from_rows(
            vec![
                post(&["XOP"], Flavor::Cpu, 0x9001, None, false, "EXACT_ONLY", "exact row"),
                post(
                    &["XOP"],
                    Flavor::Cpu,
                    0x9001,
                    Some(0xFFFF),
                    true,
                    "MASKED_SHADOW",
                    "must not win",
                ),
                post(
                    &["XOP"],
                    Flavor::Cpu,
                    0x9002,
                    None,
                    false,
                    "NON_ERROR_EXACT",
                    "info row",
                ),
                post(
                    &["XOP"],
                    Flavor::Smc,
                    0xE001,
                    Some(0xFFFF),
                    true,
                    "FATAL_V12",
                    "V_12P0 missing",
                ),
                post(&["XOP"], Flavor::Cpu, 0x9100, Some(0xFF00), true, "MEMORY_OG", "memory"),
                post(&["XOP"], Flavor::Cpu, 0x0084, Some(0x00FF), true, "2BL_BANK1", "bank"),
                post(
                    &["XSS", "XSX"],
                    Flavor::Os,
                    0x10000A113,
                    None,
                    true,
                    "ENET_INIT",
                    "ethernet",
                ),
            ],
            vec![mask_row(
                &["XOP", "XOS", "XOX"],
                Flavor::Smc,
                0xF000,
                0xE000,
                "FATAL",
                "FATAL SMC error",
            )],
            vec![os_row(
                &["ALL"],
                0x80070002,
                "ERROR_FILE_NOT_FOUND",
                "File was not found",
            )],
        )
    }

    #[test]
    fn severity_serialises_snake_case() {
        assert_eq!(serde_json::to_string(&Severity::Info).unwrap(), "\"info\"");
        assert_eq!(serde_json::to_string(&Severity::Warning).unwrap(), "\"warning\"");
        assert_eq!(serde_json::to_string(&Severity::Error).unwrap(), "\"error\"");
    }

    #[test]
    fn decode_prefers_an_empty_bitmask_exact_row() {
        let db = fixture_db();
        // exact: only a genuinely empty bitmask matches
        assert_eq!(
            db.decode(0x9001, Flavor::Cpu, Console::XboxOnePhat).name,
            "CPU_EXACT_ONLY"
        );
        assert_eq!(
            db.decode(0x9001, Flavor::Cpu, Console::XboxOnePhat).description,
            "exact row"
        );
        assert_eq!(
            db.decode(0x9001, Flavor::Cpu, Console::XboxOnePhat).severity,
            Severity::Info
        );
        // is_error = false also maps to Info
        assert_eq!(
            db.decode(0x9002, Flavor::Cpu, Console::XboxOnePhat).severity,
            Severity::Info
        );
    }

    #[test]
    fn decode_bitmask_rows_are_joined_msb_to_lsb() {
        let db = fixture_db();
        // bitmask: 0xFFFF rows match, names joined MSB→LSB
        let d = db.decode(0xE001, Flavor::Smc, Console::XboxOnePhat);
        assert_eq!(d.name, "SMC_FATAL_V12");
        assert_eq!(d.severity, Severity::Error);

        // multi-bit row ordering: 0x9184 matches 0xFF00/0x9100 and 0x00FF/0x0084
        let d = db.decode(0x9184, Flavor::Cpu, Console::XboxOnePhat);
        assert_eq!(d.name, "CPU_MEMORY_OG_2BL_BANK1");
        assert_eq!(d.description, "memory; bank");
        assert_eq!(d.severity, Severity::Error);
    }

    #[test]
    fn decode_falls_back_to_the_error_mask_stage() {
        let db = fixture_db();
        // errormask: 0xE7A1 & 0xF000 == 0xE000
        let d = db.decode(0xE7A1, Flavor::Smc, Console::XboxOnePhat);
        assert_eq!(d.name, "SMC_FATAL_E7A1");
        assert_eq!(d.severity, Severity::Error);
        assert_eq!(d.description, "FATAL SMC error");
    }

    #[test]
    fn decode_respects_the_console_filter() {
        let db = fixture_db();
        // console filtering: an XOP row must not match XSS
        assert_eq!(db.decode(0xE001, Flavor::Smc, Console::XboxSeriesS).name, "");
        assert_eq!(
            db.decode(0xE001, Flavor::Smc, Console::XboxSeriesS).severity,
            Severity::Info
        );
    }

    #[test]
    fn decode_finds_os_errors_in_both_tables() {
        let db = fixture_db();
        // OS exact lookup from oserrors.csv
        let d = db.decode(0x80070002, Flavor::Os, Console::XboxOnePhat);
        assert_eq!(d.name, "OS_ERROR_FILE_NOT_FOUND");
        assert_eq!(d.description, "File was not found");
        assert_eq!(d.severity, Severity::Error);

        // 64-bit OS codes also live in postcodes.csv with an empty bitmask
        assert_eq!(
            db.decode(0x10000A113, Flavor::Os, Console::XboxSeriesX).name,
            "OS_ENET_INIT"
        );
    }

    #[test]
    fn decode_unknown_code_falls_back_to_info() {
        let db = fixture_db();
        // unknown falls back to raw code, Info
        let d = db.decode(0xDEADBEEF, Flavor::Cpu, Console::XboxOnePhat);
        assert_eq!(d.name, "");
        assert_eq!(d.description, "");
        assert_eq!(d.severity, Severity::Info);
        assert_eq!(d.code, 0xDEADBEEF);
        assert_eq!(d.flavor, Flavor::Cpu);
    }

    #[test]
    fn search_matches_code_name_and_description_case_insensitively() {
        let db = fixture_db();

        let r = db.search("v12", Some(Console::XboxOnePhat));
        assert!(r.iter().any(|x| x.code == "0xE001"));
        assert!(db.search("v12", Some(Console::XboxSeriesS)).is_empty()); // fixture only has XOP rows

        let hit = r.iter().find(|x| x.code == "0xE001").unwrap();
        assert_eq!(hit.flavor, "SMC");
        assert_eq!(hit.name, "SMC_FATAL_V12");
        assert!(hit.is_error);

        // bare hex, uppercase query and name/description substrings
        assert!(db.search("e001", None).iter().any(|x| x.code == "0xE001"));
        assert!(db.search("FATAL_V", None).iter().any(|x| x.code == "0xE001"));
        assert!(db.search("bank", None).iter().any(|x| x.name == "CPU_2BL_BANK1"));
    }

    #[test]
    fn search_matches_the_flavor_prefixed_display_name_and_token() {
        let db = fixture_db();
        // The UI shows `SMC_FATAL_V12`; searching that exact display name used
        // to miss because only the unprefixed row name was compared.
        assert!(db
            .search("SMC_FATAL_V12", None)
            .iter()
            .any(|x| x.code == "0xE001"));
        // The flavor token alone matches every row of that component.
        let smc = db.search("smc", None);
        assert!(smc.iter().any(|x| x.code == "0xE001"));
        assert!(smc.iter().all(|x| x.flavor == "SMC"));
    }

    #[test]
    fn search_matches_os_errors_by_prefixed_code() {
        let db = fixture_db();
        assert!(db
            .search("0x80070002", None)
            .iter()
            .any(|x| x.name == "OS_ERROR_FILE_NOT_FOUND"));
        let hit = db
            .search("0x80070002", None)
            .into_iter()
            .find(|x| x.name == "OS_ERROR_FILE_NOT_FOUND")
            .unwrap();
        assert_eq!(hit.code, "0x80070002");
        assert_eq!(hit.flavor, "OS");
        assert!(hit.is_error);
    }

    #[test]
    fn search_reports_masks_as_errors() {
        let db = fixture_db();
        let hit = db
            .search("0xE000", None)
            .into_iter()
            .find(|x| x.name == "SMC_FATAL")
            .unwrap();
        assert_eq!(hit.code, "0xE000");
        assert!(hit.is_error);
    }

    #[test]
    fn search_with_an_empty_query_returns_nothing() {
        let db = fixture_db();
        assert!(db.search("", None).is_empty());
        assert!(db.search("   ", None).is_empty());
    }

    #[test]
    fn search_is_capped_at_the_limit() {
        let rows = (0..250)
            .map(|i| {
                post(
                    &["XOP"],
                    Flavor::Cpu,
                    0x1000 + i,
                    None,
                    false,
                    &format!("ROW_{i}"),
                    "bulk",
                )
            })
            .collect();
        let db = XboxPostDb::from_rows(rows, Vec::new(), Vec::new());
        assert_eq!(db.search("ROW_", None).len(), SEARCH_LIMIT);
    }
}
