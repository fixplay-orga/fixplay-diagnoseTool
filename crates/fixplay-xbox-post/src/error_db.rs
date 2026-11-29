//! Error-database row types and the pure parsers/guards around them.
//!
//! The Xbox POST error database is a set of CSV files whose integrity is
//! described by a JSON manifest (`meta.json`). Everything in this module is
//! side-effect free: the parsers work on in-memory text, [`safe_meta_path`]
//! only joins a validated filename, and [`verify_hash`] checks a SHA-256
//! digest. File and network I/O are owned by the database loader.

use std::path::{Component, Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use fixplay_core::error::XboxPostError;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::Flavor;

/// The only `meta.json` schema version this crate understands.
const SUPPORTED_FORMAT_VERSION: u32 = 2;

/// A POST-code row from `postcodes.csv`.
#[derive(Debug, Clone, PartialEq)]
pub struct PostCodeDef {
    /// Console codes the row applies to (`XOP`, `XOS`, …, optionally `ALL`).
    pub consoles: Vec<String>,
    /// Firmware component that emits the code.
    pub flavor: Flavor,
    /// Numeric POST code.
    pub code: u64,
    /// Bit mask selecting the relevant code bits; `None` means an exact match.
    pub bitmask: Option<u64>,
    /// Whether the code indicates a fatal error.
    pub is_error: bool,
    /// Short symbolic name.
    pub name: String,
    /// Human-readable description / repair hint.
    pub description: String,
}

/// An error-mask row from `errormasks.csv`.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorMaskDef {
    /// Console codes the row applies to (`XOP`, `XOS`, …, optionally `ALL`).
    pub consoles: Vec<String>,
    /// Firmware component that emits the code.
    pub flavor: Flavor,
    /// Mask applied to a POST code (`code & bitmask`).
    pub bitmask: u64,
    /// Expected masked code value.
    pub code: u64,
    /// Short symbolic name.
    pub name: String,
    /// Human-readable description / repair hint.
    pub description: String,
}

/// An OS error-code row from `oserrors.csv`.
#[derive(Debug, Clone, PartialEq)]
pub struct OsErrorDef {
    /// Console codes the row applies to (`XOP`, `XOS`, …, optionally `ALL`).
    pub consoles: Vec<String>,
    /// Firmware component that emits the code (normally [`Flavor::Os`]).
    pub flavor: Flavor,
    /// Numeric OS error code.
    pub code: u64,
    /// Short symbolic name.
    pub name: String,
    /// Human-readable description / repair hint.
    pub description: String,
}

/// The parsed `meta.json` database manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaDocument {
    /// Manifest schema version; only `2` is accepted.
    pub format_version: u32,
    /// Optional upstream timestamp of the data set.
    pub updated: Option<String>,
    /// Database files described by the manifest.
    pub items: Vec<MetaItem>,
}

/// One database file described by [`MetaDocument`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaItem {
    /// Kind of file (`PostCodes`, `ErrorMasks`, `OSErrors`).
    pub meta_type: String,
    /// Plain filename relative to the database directory.
    pub path: String,
    /// Expected SHA-256 digest as base64url (padded or unpadded).
    pub hash: String,
}

/// Parses and validates a `meta.json` manifest.
///
/// Only `formatVersion == 2` is accepted; any other version is a database
/// error so a future incompatible schema is never misread.
pub fn parse_meta(json: &str) -> Result<MetaDocument, XboxPostError> {
    let document: MetaDocument =
        serde_json::from_str(json).map_err(|e| XboxPostError::Db(format!("meta.json ungültig: {e}")))?;
    if document.format_version != SUPPORTED_FORMAT_VERSION {
        return Err(XboxPostError::Db(format!(
            "meta.json: nicht unterstützte formatVersion {} (erwartet {SUPPORTED_FORMAT_VERSION})",
            document.format_version
        )));
    }
    Ok(document)
}

/// Parses `postcodes.csv` into [`PostCodeDef`] rows.
///
/// Columns are looked up by header name, so column order may vary. An empty
/// `Bitmask` cell yields `None`; `0xFFFF` is preserved verbatim.
pub fn parse_post_codes(csv: &str) -> Result<Vec<PostCodeDef>, XboxPostError> {
    let mut reader = csv_reader(csv);
    let headers = reader.headers().map_err(csv_error)?.clone();
    let console = column_index(&headers, "Console")?;
    let flavor = column_index(&headers, "Type")?;
    let code = column_index(&headers, "Code")?;
    let bitmask = column_index(&headers, "Bitmask")?;
    let is_error = column_index(&headers, "IsError")?;
    let name = column_index(&headers, "Name")?;
    let description = column_index(&headers, "Description")?;

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(csv_error)?;
        rows.push(PostCodeDef {
            consoles: parse_consoles(cell(&record, console)),
            flavor: parse_flavor(cell(&record, flavor))?,
            code: parse_required_hex(cell(&record, code), "Code")?,
            bitmask: parse_hex_u64(cell(&record, bitmask))?,
            is_error: parse_is_error(cell(&record, is_error))?,
            name: cell(&record, name).to_string(),
            description: cell(&record, description).to_string(),
        });
    }
    Ok(rows)
}

/// Parses `errormasks.csv` into [`ErrorMaskDef`] rows.
///
/// The file lists `Bitmask` before `Code`; both are looked up by header name.
pub fn parse_error_masks(csv: &str) -> Result<Vec<ErrorMaskDef>, XboxPostError> {
    let mut reader = csv_reader(csv);
    let headers = reader.headers().map_err(csv_error)?.clone();
    let console = column_index(&headers, "Console")?;
    let flavor = column_index(&headers, "Type")?;
    let bitmask = column_index(&headers, "Bitmask")?;
    let code = column_index(&headers, "Code")?;
    let name = column_index(&headers, "Name")?;
    let description = column_index(&headers, "Description")?;

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(csv_error)?;
        rows.push(ErrorMaskDef {
            consoles: parse_consoles(cell(&record, console)),
            flavor: parse_flavor(cell(&record, flavor))?,
            bitmask: parse_required_hex(cell(&record, bitmask), "Bitmask")?,
            code: parse_required_hex(cell(&record, code), "Code")?,
            name: cell(&record, name).to_string(),
            description: cell(&record, description).to_string(),
        });
    }
    Ok(rows)
}

/// Parses `oserrors.csv` into [`OsErrorDef`] rows.
///
/// The file has no `Bitmask` column.
pub fn parse_os_errors(csv: &str) -> Result<Vec<OsErrorDef>, XboxPostError> {
    let mut reader = csv_reader(csv);
    let headers = reader.headers().map_err(csv_error)?.clone();
    let console = column_index(&headers, "Console")?;
    let flavor = column_index(&headers, "Type")?;
    let code = column_index(&headers, "Code")?;
    let name = column_index(&headers, "Name")?;
    let description = column_index(&headers, "Description")?;

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(csv_error)?;
        rows.push(OsErrorDef {
            consoles: parse_consoles(cell(&record, console)),
            flavor: parse_flavor(cell(&record, flavor))?,
            code: parse_required_hex(cell(&record, code), "Code")?,
            name: cell(&record, name).to_string(),
            description: cell(&record, description).to_string(),
        });
    }
    Ok(rows)
}

/// Resolves a manifest item path against the database directory, rejecting
/// anything that could escape it.
///
/// Only a single plain filename component is accepted: empty strings, `.`,
/// `..`, absolute paths, separator characters (`/`, `\`) and multi-component
/// paths are all database errors. The path is remote-controlled data, so this
/// guard runs before any join.
pub fn safe_meta_path(dir: &Path, item_path: &str) -> Result<PathBuf, XboxPostError> {
    if item_path.is_empty() || item_path.contains('/') || item_path.contains('\\') {
        return Err(unsafe_path(item_path));
    }
    let mut components = Path::new(item_path).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) => Ok(dir.join(name)),
        _ => Err(unsafe_path(item_path)),
    }
}

/// Verifies that `bytes` hash to the SHA-256 digest encoded in `b64url`.
///
/// Both padded (`…=`) and unpadded base64url are accepted, because upstream
/// and cached manifests differ in padding. Malformed input returns `false`
/// instead of an error.
pub fn verify_hash(bytes: &[u8], b64url: &str) -> bool {
    let unpadded = b64url.trim().trim_end_matches('=');
    let mut padded = String::with_capacity(unpadded.len() + 3);
    padded.push_str(unpadded);
    while !padded.len().is_multiple_of(4) {
        padded.push('=');
    }

    let Ok(expected) = URL_SAFE.decode(padded.as_bytes()) else {
        return false;
    };
    expected == Sha256::digest(bytes).as_slice()
}

/// Builds a permissive CSV reader (variable field counts are tolerated so a
/// short row is a row-level error, not a file-level one).
fn csv_reader(csv: &str) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new()
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(csv.as_bytes())
}

/// Maps a `csv` error into the crate's database error.
fn csv_error(error: csv::Error) -> XboxPostError {
    XboxPostError::Db(format!("CSV-Fehler: {error}"))
}

/// Finds a required column by (case-insensitive) header name.
fn column_index(headers: &csv::StringRecord, name: &str) -> Result<usize, XboxPostError> {
    headers
        .iter()
        .position(|header| header.trim().eq_ignore_ascii_case(name))
        .ok_or_else(|| XboxPostError::Db(format!("Spalte {name} fehlt")))
}

/// Reads a cell, treating a missing trailing cell as empty.
fn cell(record: &csv::StringRecord, index: usize) -> &str {
    record.get(index).unwrap_or_default()
}

/// Splits a `Console` cell into uppercased console codes.
fn parse_consoles(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

/// Parses a `Type` cell into a [`Flavor`].
fn parse_flavor(raw: &str) -> Result<Flavor, XboxPostError> {
    Flavor::from_token(raw).ok_or_else(|| XboxPostError::Db(format!("unbekannter Code-Typ: {raw:?}")))
}

/// Parses an optional hex value (with or without `0x`); an empty cell is `None`.
fn parse_hex_u64(raw: &str) -> Result<Option<u64>, XboxPostError> {
    let value = raw.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    u64::from_str_radix(digits, 16)
        .map(Some)
        .map_err(|_| XboxPostError::Db(format!("ungültiger Hex-Wert: {value:?}")))
}

/// Parses a required hex value, erroring when the cell is empty.
fn parse_required_hex(raw: &str, column: &str) -> Result<u64, XboxPostError> {
    parse_hex_u64(raw)?.ok_or_else(|| XboxPostError::Db(format!("Spalte {column} ist leer")))
}

/// Parses an `IsError` cell (`1`/`0`/`true`/`false`).
fn parse_is_error(raw: &str) -> Result<bool, XboxPostError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        other => Err(XboxPostError::Db(format!("ungültiger IsError-Wert: {other:?}"))),
    }
}

/// Builds the error for a rejected manifest path.
fn unsafe_path(item_path: &str) -> XboxPostError {
    XboxPostError::Db(format!("unsicherer Metapfad: {item_path:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use sha2::Digest;
    use std::path::Path;

    #[test]
    fn parse_post_codes_handles_quoting_and_escaped_quotes() {
        // quoting + escaped quotes
        let csv = "Console,Type,Code,Bitmask,IsError,Name,Description\n\
                   \"XOP,XOS\",SMC,0xE001,0xFFFF,1,FATAL_V12,\"V_12P0 missing, \"\"check\"\" short\"\n";
        let rows = parse_post_codes(csv).unwrap();
        assert_eq!(rows[0].consoles, vec!["XOP", "XOS"]);
        assert_eq!(rows[0].bitmask, Some(0xFFFF));
        assert!(rows[0].is_error);
        assert_eq!(rows[0].description, "V_12P0 missing, \"check\" short");
        assert_eq!(rows[0].flavor, Flavor::Smc);
        assert_eq!(rows[0].code, 0xE001);
        assert_eq!(rows[0].name, "FATAL_V12");

        // bitmask 0xFFFF stays Some
        assert_eq!(rows[0].bitmask, Some(0xFFFF));
    }

    #[test]
    fn parse_post_codes_accepts_empty_bitmask_and_bool_flags() {
        let csv = "Console,Type,Code,Bitmask,IsError,Name,Description\n\
                   XSX,SP,0xAA00,,false,RAM_ERR_BANK_J,desc\n";
        let rows = parse_post_codes(csv).unwrap();
        assert_eq!(rows[0].bitmask, None);
        assert!(!rows[0].is_error);
        assert_eq!(rows[0].code, 0xAA00);

        let csv = "Console,Type,Code,Bitmask,IsError,Name,Description\n\
                   XSX,SP,0xAA01,0x00FF,true,RAM_ERR_BANK_K,desc\n";
        assert!(parse_post_codes(csv).unwrap()[0].is_error);
    }

    #[test]
    fn parse_post_codes_rejects_malformed_rows() {
        let header = "Console,Type,Code,Bitmask,IsError,Name,Description\n";
        assert!(parse_post_codes(&format!("{header}XOP,BOGUS,0x1,,0,n,d\n")).is_err());
        assert!(parse_post_codes(&format!("{header}XOP,SMC,zzz,,0,n,d\n")).is_err());
        assert!(parse_post_codes(&format!("{header}XOP,SMC,0x1,,maybe,n,d\n")).is_err());
        assert!(parse_post_codes("Console,Type,Code\nXOP,SMC,0x1\n").is_err());
    }

    #[test]
    fn parse_error_masks_reads_the_bitmask_first_layout() {
        let csv = "Console,Type,Bitmask,Code,Name,Description\n\
                   \"XOP,XOS,XOX\",SMC,0xFF00,0xE000,FATAL,\"FATAL SMC error\"\n";
        let rows = parse_error_masks(csv).unwrap();
        assert_eq!(rows[0].consoles, vec!["XOP", "XOS", "XOX"]);
        assert_eq!(rows[0].flavor, Flavor::Smc);
        assert_eq!(rows[0].bitmask, 0xFF00);
        assert_eq!(rows[0].code, 0xE000);
        assert_eq!(rows[0].name, "FATAL");
        assert_eq!(rows[0].description, "FATAL SMC error");
    }

    #[test]
    fn parse_os_errors_reads_rows_without_a_bitmask() {
        let csv = "Console,Type,Code,Name,Description\n\
                   \"ALL\",OS,0x80070002,ERROR_FILE_NOT_FOUND,\"File was not found\"\n";
        let rows = parse_os_errors(csv).unwrap();
        assert_eq!(rows[0].consoles, vec!["ALL"]);
        assert_eq!(rows[0].flavor, Flavor::Os);
        assert_eq!(rows[0].code, 0x80070002);
        assert_eq!(rows[0].name, "ERROR_FILE_NOT_FOUND");
        assert_eq!(rows[0].description, "File was not found");
    }

    #[test]
    fn parse_meta_accepts_version_two_and_reads_items() {
        // meta version + path guard + hash
        let meta = r#"{"formatVersion":2,"updated":"2026-08-30T21:31:04Z","items":[{"metaType":"PostCodes","path":"postcodes.csv","hash":"AAAA"}]}"#;
        assert!(parse_meta(meta).is_ok());
        assert!(parse_meta(r#"{"formatVersion":1,"items":[]}"#).is_err());

        let doc = parse_meta(meta).unwrap();
        assert_eq!(doc.format_version, 2);
        assert_eq!(doc.updated.as_deref(), Some("2026-08-30T21:31:04Z"));
        assert_eq!(doc.items.len(), 1);
        assert_eq!(doc.items[0].meta_type, "PostCodes");
        assert_eq!(doc.items[0].path, "postcodes.csv");
        assert_eq!(doc.items[0].hash, "AAAA");

        let without_updated = r#"{"formatVersion":2,"items":[]}"#;
        assert_eq!(parse_meta(without_updated).unwrap().updated, None);
        assert!(parse_meta("not json").is_err());
    }

    #[test]
    fn safe_meta_path_rejects_traversal_and_absolute_paths() {
        assert!(safe_meta_path(Path::new("/tmp/x"), "../evil.csv").is_err());
        assert!(safe_meta_path(Path::new("/tmp/x"), "/etc/passwd").is_err());
        assert!(safe_meta_path(Path::new("/tmp/x"), "sub/postcodes.csv").is_err());
        assert_eq!(
            safe_meta_path(Path::new("/tmp/x"), "postcodes.csv").unwrap(),
            Path::new("/tmp/x/postcodes.csv")
        );

        assert!(safe_meta_path(Path::new("/tmp/x"), "").is_err());
        assert!(safe_meta_path(Path::new("/tmp/x"), ".").is_err());
        assert!(safe_meta_path(Path::new("/tmp/x"), "..").is_err());
        assert!(safe_meta_path(Path::new("/tmp/x"), "a\\b.csv").is_err());
    }

    #[test]
    fn verify_hash_accepts_padded_and_unpadded_base64url() {
        // padded and unpadded base64url
        let digest = sha2::Sha256::digest(b"hello");
        let padded = base64::engine::general_purpose::URL_SAFE.encode(digest);
        let unpadded = padded.trim_end_matches('=').to_string();
        assert!(verify_hash(b"hello", &padded));
        assert!(verify_hash(b"hello", &unpadded));
        assert!(!verify_hash(b"hello", "AAAA"));
        assert!(!verify_hash(b"hello", ""));
        assert!(!verify_hash(b"other", &padded));
        assert!(!verify_hash(b"hello", "not base64!"));
    }
}
