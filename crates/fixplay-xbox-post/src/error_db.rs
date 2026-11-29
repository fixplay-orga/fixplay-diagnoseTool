//! Error-database row types and the pure parsers/guards around them.
//!
//! The Xbox POST error database is a set of CSV files whose integrity is
//! described by a JSON manifest (`meta.json`). Everything in this module is
//! side-effect free: the parsers work on in-memory text, [`safe_meta_path`]
//! only joins a validated filename, and [`verify_hash`] checks a SHA-256
//! digest. File and network I/O are owned by the database loader.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use fixplay_core::error::XboxPostError;
use fixplay_core::error_db::MAX_FETCH_BYTES;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::decoder::{decode_rows, search_rows, DecodedCode, SearchResult};
use crate::protocol::{Console, Flavor};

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

/// Upstream base URL of the Xbox community error database.
pub const META_BASE_URL: &str = "https://errors.xboxresearch.com/";

/// Maximum duration of a single HTTP request issued by
/// [`XboxPostDb::fetch_and_cache`].
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// The `metaType` values this crate knows how to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetaKind {
    PostCodes,
    ErrorMasks,
    OsErrors,
}

impl MetaKind {
    /// Maps a manifest `metaType`; unknown kinds are ignored by the loader.
    fn parse(meta_type: &str) -> Option<Self> {
        match meta_type {
            "PostCodes" => Some(Self::PostCodes),
            "ErrorMasks" => Some(Self::ErrorMasks),
            "OSErrors" => Some(Self::OsErrors),
            _ => None,
        }
    }
}

/// A loaded and hash-verified Xbox POST error database.
///
/// Build one with [`XboxPostDb::from_dir`] for a local, cached or bundled
/// directory, or with [`XboxPostDb::fetch_and_cache`] to download the latest
/// upstream snapshot atomically. [`XboxPostDb::source`] reports how the data
/// was loaded so the Tauri layer can label cache/bundled/fetched.
#[derive(Debug, Clone)]
pub struct XboxPostDb {
    post_codes: Vec<PostCodeDef>,
    error_masks: Vec<ErrorMaskDef>,
    os_errors: Vec<OsErrorDef>,
    updated: Option<String>,
    source: String,
}

impl XboxPostDb {
    /// Loads and verifies a database from `dir`.
    ///
    /// `meta.json` must declare `formatVersion == 2`. Every known item is
    /// path-guarded with [`safe_meta_path`], read with the
    /// [`MAX_FETCH_BYTES`] cap and rejected unless its SHA-256 digest matches
    /// the manifest. Unknown `metaType`s are ignored. The resulting
    /// [`Self::source`] is `"dir"`.
    pub fn from_dir(dir: &Path) -> Result<Self, XboxPostError> {
        let meta_bytes = read_capped(&dir.join("meta.json"), MAX_FETCH_BYTES)?;
        let meta = parse_meta(&utf8(&meta_bytes, "meta.json")?)?;

        let mut db = Self {
            post_codes: Vec::new(),
            error_masks: Vec::new(),
            os_errors: Vec::new(),
            updated: meta.updated.clone(),
            source: "dir".to_string(),
        };

        for item in &meta.items {
            let Some(kind) = MetaKind::parse(&item.meta_type) else {
                continue;
            };
            let path = safe_meta_path(dir, &item.path)?;
            let bytes = read_capped(&path, MAX_FETCH_BYTES)?;
            if !verify_hash(&bytes, &item.hash) {
                return Err(XboxPostError::Db(format!("hash mismatch for {}", item.path)));
            }
            let text = utf8(&bytes, &item.path)?;
            match kind {
                MetaKind::PostCodes => db.post_codes = parse_post_codes(&text)?,
                MetaKind::ErrorMasks => db.error_masks = parse_error_masks(&text)?,
                MetaKind::OsErrors => db.os_errors = parse_os_errors(&text)?,
            }
        }
        Ok(db)
    }

    /// Downloads the latest database from [`META_BASE_URL`] into `dir` and
    /// returns it.
    ///
    /// All files are downloaded and hash-checked in memory before anything is
    /// written. Only after every file verifies are `meta.json` and the CSVs
    /// installed through [`install_verified`] (temp file + atomic rename), so a
    /// failed or tampered download can never replace a working cache; at most
    /// a `.tmp` file remains.
    pub fn fetch_and_cache(dir: &Path) -> Result<Self, XboxPostError> {
        Self::fetch_from(META_BASE_URL, dir)
    }

    /// Shared fetch implementation; `base_url` must end with `/`.
    fn fetch_from(base_url: &str, dir: &Path) -> Result<Self, XboxPostError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .build()
            .map_err(|e| XboxPostError::Db(format!("HTTP-Client: {e}")))?;

        let meta_bytes = fetch_capped(&client, &format!("{base_url}meta.json"))?;
        let meta = parse_meta(&utf8(&meta_bytes, "meta.json")?)?;

        let mut downloads = Vec::new();
        for item in &meta.items {
            if MetaKind::parse(&item.meta_type).is_none() {
                continue;
            }
            let target = safe_meta_path(dir, &item.path)?;
            let url = format!("{base_url}{}", item.path);
            let bytes = fetch_capped(&client, &url)?;
            if !verify_hash(&bytes, &item.hash) {
                return Err(XboxPostError::Db(format!("hash mismatch for {}", item.path)));
            }
            downloads.push((target, bytes, item.hash.clone()));
        }

        std::fs::create_dir_all(dir)
            .map_err(|e| XboxPostError::Db(format!("Cache-Verzeichnis {}: {e}", dir.display())))?;

        // `meta.json` carries no hash of its own, so its computed digest lets
        // the same atomic install path apply.
        let meta_hash = URL_SAFE.encode(Sha256::digest(&meta_bytes));
        install_verified(&dir.join("meta.json"), &meta_bytes, &meta_hash)?;
        for (target, bytes, hash) in downloads {
            install_verified(&target, &bytes, &hash)?;
        }

        Self::from_dir(dir)
    }

    /// Number of definitions loaded across all three tables.
    pub fn len(&self) -> usize {
        self.post_codes.len() + self.error_masks.len() + self.os_errors.len()
    }

    /// Whether the database holds no definitions at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Upstream `updated` timestamp from `meta.json`, if the manifest has one.
    pub fn updated(&self) -> Option<&str> {
        self.updated.as_deref()
    }

    /// How the database was loaded (`"dir"` for [`Self::from_dir`]).
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Decodes `code` against the database for `flavor` and `console`.
    ///
    /// Runs the five-stage algorithm described in [`crate::decoder`]: exact
    /// rows, bitmask rows, error masks, OS error codes and finally a fallback
    /// with an empty name/description and [`crate::decoder::Severity::Info`].
    pub fn decode(&self, code: u64, flavor: Flavor, console: Console) -> DecodedCode {
        decode_rows(
            &self.post_codes,
            &self.error_masks,
            &self.os_errors,
            code,
            flavor,
            console,
        )
    }

    /// Searches the database for `query`, optionally restricted to `console`.
    ///
    /// The match is a case-insensitive substring over the `0x`-prefixed code,
    /// the bare hex code, the name and the description. Result names carry the
    /// flavor prefix (e.g. `SMC_FATAL_V12`). At most
    /// [`crate::decoder::SEARCH_LIMIT`] results are returned; an empty or
    /// whitespace-only query yields no results.
    pub fn search(&self, query: &str, console: Option<Console>) -> Vec<SearchResult> {
        search_rows(&self.post_codes, &self.error_masks, &self.os_errors, query, console)
    }

    /// Builds a database directly from rows for test fixtures (test-only).
    #[cfg(test)]
    pub(crate) fn from_rows(
        post_codes: Vec<PostCodeDef>,
        error_masks: Vec<ErrorMaskDef>,
        os_errors: Vec<OsErrorDef>,
    ) -> Self {
        Self {
            post_codes,
            error_masks,
            os_errors,
            updated: None,
            source: "rows".to_string(),
        }
    }
}

/// Reads at most `max` bytes from `path`, erroring when the file is larger.
///
/// One byte beyond the limit is read so an oversized file is detected without
/// ever buffering more than `max + 1` bytes.
pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, XboxPostError> {
    let file = File::open(path).map_err(|e| XboxPostError::Db(format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| XboxPostError::Db(format!("{}: {e}", path.display())))?;
    if bytes.len() as u64 > max {
        return Err(XboxPostError::Db(format!(
            "file too large: {} (> {max} Bytes)",
            path.display()
        )));
    }
    Ok(bytes)
}

/// Installs `bytes` at `target` if they match `hash`, atomically.
///
/// The digest is checked first, then `<target>.tmp` is written in the same
/// directory and renamed over `target`. If verification, writing or renaming
/// fails, the temporary file is removed and the existing `target` is left
/// untouched, so a bad download can never clobber a good cache file.
pub fn install_verified(target: &Path, bytes: &[u8], hash: &str) -> Result<(), XboxPostError> {
    if !verify_hash(bytes, hash) {
        return Err(XboxPostError::Db(format!("hash mismatch for {}", target.display())));
    }

    let mut tmp_name = target.as_os_str().to_os_string();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);

    let installed = std::fs::write(&tmp, bytes)
        .map_err(|e| XboxPostError::Db(format!("{}: {e}", tmp.display())))
        .and_then(|()| {
            std::fs::rename(&tmp, target).map_err(|e| XboxPostError::Db(format!("{}: {e}", target.display())))
        });

    if installed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    installed
}

/// Decodes UTF-8 text, naming the offending manifest item in the error.
fn utf8(bytes: &[u8], name: &str) -> Result<String, XboxPostError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|e| XboxPostError::Db(format!("{name}: kein gültiges UTF-8 ({e})")))
}

/// Downloads one URL with the HTTP-status and [`MAX_FETCH_BYTES`] guards.
fn fetch_capped(client: &reqwest::blocking::Client, url: &str) -> Result<Vec<u8>, XboxPostError> {
    let response = client
        .get(url)
        .send()
        .map_err(|e| XboxPostError::Db(format!("Download fehlgeschlagen ({url}): {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(XboxPostError::Db(format!("HTTP {status} für {url}")));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_FETCH_BYTES {
            return Err(XboxPostError::Db(format!(
                "Antwort zu groß: {len} Bytes für {url} (> {MAX_FETCH_BYTES})"
            )));
        }
    }

    let mut bytes = Vec::new();
    response
        .take(MAX_FETCH_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| XboxPostError::Db(format!("Download fehlgeschlagen ({url}): {e}")))?;
    if bytes.len() as u64 > MAX_FETCH_BYTES {
        return Err(XboxPostError::Db(format!(
            "Antwort zu groß: mehr als {MAX_FETCH_BYTES} Bytes für {url}"
        )));
    }
    Ok(bytes)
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
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    /// Minimal self-cleaning temporary directory for the loader/fetch tests.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("fixplay-xbox-post-{}-{tag}-{unique}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One valid `postcodes.csv` row.
    const VALID_CSV: &str =
        "Console,Type,Code,Bitmask,IsError,Name,Description\nXOP,SMC,0xE001,0xFFFF,1,FATAL_V12,desc\n";

    /// Base64url SHA-256 digest, the encoding used by `meta.json`.
    fn hash_of(bytes: &[u8]) -> String {
        base64::engine::general_purpose::URL_SAFE.encode(sha2::Sha256::digest(bytes))
    }

    /// Writes `meta.json` describing exactly the given `(metaType, path)` items
    /// with the hashes of the already-written files.
    fn write_meta(dir: &Path, updated: Option<&str>, items: &[(&str, &str)]) {
        let items = items
            .iter()
            .map(|(meta_type, path)| {
                let bytes = std::fs::read(dir.join(path)).unwrap();
                format!(
                    r#"{{"metaType":"{meta_type}","path":"{path}","hash":"{}"}}"#,
                    hash_of(&bytes)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let updated = updated
            .map(|value| format!(r#","updated":"{value}""#))
            .unwrap_or_default();
        std::fs::write(
            dir.join("meta.json"),
            format!(r#"{{"formatVersion":2{updated},"items":[{items}]}}"#),
        )
        .unwrap();
    }

    /// Serves `routes` (request path → body) over a local HTTP/1.1 socket and
    /// answers exactly `requests` connections, then stops.
    fn serve(routes: HashMap<String, Vec<u8>>, requests: usize) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let path = request_line.split_whitespace().nth(1).unwrap_or("/");
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                match routes.get(path) {
                    Some(body) => respond(&mut stream, "200 OK", body),
                    None => respond(&mut stream, "404 Not Found", b"not found"),
                }
            }
        });
        (base, handle)
    }

    /// Writes one HTTP/1.1 response and closes the connection.
    fn respond(stream: &mut TcpStream, status: &str, body: &[u8]) {
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();
    }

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

    #[test]
    fn meta_base_url_points_at_the_community_database() {
        assert_eq!(META_BASE_URL, "https://errors.xboxresearch.com/");
    }

    #[test]
    fn from_dir_loads_a_verified_file_and_marks_the_source() {
        let dir = TempDir::new("load");
        std::fs::write(dir.path().join("postcodes.csv"), VALID_CSV).unwrap();
        write_meta(
            dir.path(),
            Some("2026-08-30T21:31:04Z"),
            &[("PostCodes", "postcodes.csv")],
        );

        let db = XboxPostDb::from_dir(dir.path()).unwrap();
        assert_eq!(db.len(), 1);
        assert_eq!(db.source(), "dir");
        assert_eq!(db.updated(), Some("2026-08-30T21:31:04Z"));
        assert!(!db.is_empty());
    }

    #[test]
    fn from_dir_loads_all_three_tables_and_unknown_types_are_ignored() {
        let dir = TempDir::new("all-kinds");
        let post = VALID_CSV;
        let masks = "Console,Type,Bitmask,Code,Name,Description\nXOP,SMC,0xFF00,0xE000,FATAL,desc\n";
        let os = "Console,Type,Code,Name,Description\nALL,OS,0x80070002,ERROR_FILE_NOT_FOUND,desc\n";
        std::fs::write(dir.path().join("postcodes.csv"), post).unwrap();
        std::fs::write(dir.path().join("errormasks.csv"), masks).unwrap();
        std::fs::write(dir.path().join("oserrors.csv"), os).unwrap();
        write_meta(
            dir.path(),
            None,
            &[
                ("PostCodes", "postcodes.csv"),
                ("ErrorMasks", "errormasks.csv"),
                ("OSErrors", "oserrors.csv"),
            ],
        );

        // Append an unknown item: it is ignored without needing a file on disk.
        let meta = std::fs::read_to_string(dir.path().join("meta.json")).unwrap().replace(
            r#""items":["#,
            r#""items":[{"metaType":"FutureCodes","path":"future.csv","hash":"AAAA"},"#,
        );
        std::fs::write(dir.path().join("meta.json"), meta).unwrap();

        let db = XboxPostDb::from_dir(dir.path()).unwrap();
        assert_eq!(db.len(), 3);
        assert_eq!(db.updated(), None);
    }

    #[test]
    fn from_dir_rejects_a_hash_mismatch_and_leaves_the_file_untouched() {
        let dir = TempDir::new("tamper");
        std::fs::write(dir.path().join("postcodes.csv"), VALID_CSV).unwrap();
        write_meta(dir.path(), None, &[("PostCodes", "postcodes.csv")]);
        assert!(XboxPostDb::from_dir(dir.path()).is_ok());

        std::fs::write(dir.path().join("postcodes.csv"), b"tampered").unwrap();
        assert!(XboxPostDb::from_dir(dir.path()).is_err());
        assert_eq!(std::fs::read(dir.path().join("postcodes.csv")).unwrap(), b"tampered");
    }

    #[test]
    fn from_dir_rejects_a_malformed_meta_version() {
        let dir = TempDir::new("bad-version");
        std::fs::write(dir.path().join("meta.json"), r#"{"formatVersion":1,"items":[]}"#).unwrap();
        assert!(XboxPostDb::from_dir(dir.path()).is_err());
    }

    #[test]
    fn read_capped_enforces_the_size_limit() {
        let dir = TempDir::new("capped");
        let path = dir.path().join("postcodes.csv");
        std::fs::write(&path, b"12345").unwrap();

        assert!(read_capped(&path, 4).is_err());
        assert_eq!(read_capped(&path, 5).unwrap(), b"12345");
        assert_eq!(read_capped(&path, 6).unwrap(), b"12345");
        assert!(read_capped(&dir.path().join("missing"), 5).is_err());
    }

    #[test]
    fn install_verified_rejects_a_bad_hash_and_keeps_the_target() {
        let dir = TempDir::new("install");
        let target = dir.path().join("good.csv");
        std::fs::write(&target, b"good").unwrap();

        assert!(install_verified(&target, b"evil", "AAAA").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"good");

        install_verified(&target, b"new", &hash_of(b"new")).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!dir.path().join("good.csv.tmp").exists());
    }

    #[test]
    fn from_rows_builds_a_fixture_database() {
        let db = XboxPostDb::from_rows(
            vec![PostCodeDef {
                consoles: vec!["XOP".into()],
                flavor: Flavor::Smc,
                code: 0xE001,
                bitmask: None,
                is_error: true,
                name: "FATAL_V12".into(),
                description: "desc".into(),
            }],
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(db.len(), 1);
        assert_eq!(db.source(), "rows");
        assert_eq!(db.updated(), None);
    }

    #[test]
    fn fetch_from_downloads_verifies_and_installs() {
        let dir = TempDir::new("fetch-ok");
        let csv = VALID_CSV.as_bytes().to_vec();
        let meta = format!(
            r#"{{"formatVersion":2,"updated":"2026-08-30T21:31:04Z","items":[{{"metaType":"PostCodes","path":"postcodes.csv","hash":"{}"}}]}}"#,
            hash_of(&csv)
        );
        let routes = HashMap::from([
            ("/meta.json".to_string(), meta.into_bytes()),
            ("/postcodes.csv".to_string(), csv),
        ]);
        let (base, server) = serve(routes, 2);

        let db = XboxPostDb::fetch_from(&base, dir.path()).unwrap();
        server.join().unwrap();

        assert_eq!(db.len(), 1);
        assert_eq!(db.source(), "dir");
        assert_eq!(db.updated(), Some("2026-08-30T21:31:04Z"));
        assert_eq!(
            std::fs::read(dir.path().join("postcodes.csv")).unwrap(),
            VALID_CSV.as_bytes()
        );
    }

    #[test]
    fn fetch_from_rejects_a_bad_hash_and_keeps_the_existing_cache() {
        let dir = TempDir::new("fetch-bad");
        std::fs::write(dir.path().join("meta.json"), b"old-meta").unwrap();
        std::fs::write(dir.path().join("postcodes.csv"), b"old-csv").unwrap();

        let meta = format!(
            r#"{{"formatVersion":2,"items":[{{"metaType":"PostCodes","path":"postcodes.csv","hash":"{}"}}]}}"#,
            hash_of(VALID_CSV.as_bytes())
        );
        let routes = HashMap::from([
            ("/meta.json".to_string(), meta.into_bytes()),
            ("/postcodes.csv".to_string(), b"tampered".to_vec()),
        ]);
        let (base, server) = serve(routes, 2);

        assert!(XboxPostDb::fetch_from(&base, dir.path()).is_err());
        server.join().unwrap();

        // The failed download must not have touched the good cache.
        assert_eq!(std::fs::read(dir.path().join("meta.json")).unwrap(), b"old-meta");
        assert_eq!(std::fs::read(dir.path().join("postcodes.csv")).unwrap(), b"old-csv");
        assert!(!dir.path().join("postcodes.csv.tmp").exists());
    }

    #[test]
    fn fetch_from_rejects_http_error_statuses() {
        let dir = TempDir::new("fetch-404");
        let (base, server) = serve(HashMap::new(), 1);

        assert!(XboxPostDb::fetch_from(&base, dir.path()).is_err());
        server.join().unwrap();
        assert!(!dir.path().join("meta.json").exists());
    }

    #[test]
    fn bundled_snapshot_loads_if_present() {
        // The snapshot is generated by `scripts/fetch-xbox-meta.sh` and bundled
        // by `src-tauri`; the crate test skips gracefully if it is absent.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/resources/xbox-meta");
        if !dir.join("meta.json").exists() {
            return;
        }
        let db = XboxPostDb::from_dir(&dir).unwrap();
        assert!(
            db.len() > 400,
            "snapshot should hold the full database, got {}",
            db.len()
        );
        assert_eq!(db.source(), "dir");
        assert!(db.updated().is_some());
    }
}
