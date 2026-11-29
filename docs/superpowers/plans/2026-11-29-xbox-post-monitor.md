# Xbox POST Monitor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the dead Xbox I2C feature with a working PicoDurangoPOST serial monitor: new `fixplay-xbox-post` crate (protocol, decoder, verified community database), Tauri commands + poll, and a new Xbox panel; remove the I2C domain end to end.

**Architecture:** A blocking serial transport performs the REPL handshake and starts the `post` stream; a reader thread buffers `(line, received_at_ms)` pairs; `xbox_poll` drains and decodes them against the cached CSV database with the selected console model. The database follows the PS5 lifecycle (cache → bundled → background fetch) with SHA-256 verification. The frontend is a new sidebar panel built from the existing connection/log store factories.

**Tech Stack:** Rust (Tauri v2, `serialport` 4, `csv` 1, `sha2`, `base64`, blocking `reqwest` 0.13), SvelteKit 2 / Svelte 5 runes, Tailwind v4, typesafe-i18n, Vitest.

**Spec:** `docs/superpowers/specs/2026-11-29-xbox-post-monitor-design.md`

## Global Constraints

- Serial: 115200 baud, 8N1, no flow control. Firmware minimum **v0.4.0**; accept `-dev` suffixes (`v0.4.0-dev`).
- Never send the `colors` command (ANSI in the stream); strip ANSI defensively.
- Database: base URL `https://errors.xboxresearch.com/`, meta `formatVersion == 2`, 5 MB per-file cap, verify SHA-256 (accept padded **and** unpadded base64url), reject item paths that are not plain filenames.
- DB lifecycle: cache → bundled `resources/xbox-meta/` → background fetch on every startup; a failed fetch must never replace a working database.
- `0xFFFF` in `postcodes.csv` is a real bitmask — never normalise it to `None`.
- Codes are **u64** end to end (OS codes exceed 32 bits).
- Tauri command boundary is `Result<T, String>`; background threads never emit data events — data flows through `xbox_poll`.
- User-facing strings are German; code, comments and commit messages English. `#![warn(missing_docs)]` in the new crate.
- No CSP change (fetches happen in Rust).
- Commits: conventional, directly on `main` (user preference), no PRs. This work is ROADMAP item **#127**; create that entry in Task 1 and reference `(#127)` in every commit.
- Tests: Rust inline `#[cfg(test)]`; frontend Vitest with the mock layer, never `vi.mock('@tauri-apps/api')`.

## Review Focus

1. **Firmware echo / REPL help / ANSI text arrives in the stream** — must be ignored, never rendered or decoded as a code. (Task 1 tests `parse_post_line` rejection cases.)
2. **Firmware reports `v0.4.0-dev` or an older build** — a strict parser would reject a working device; an absent gate would accept a too-old one. (Task 1 tests the suffix and boundary.)
3. **Console unpowered or mis-wired (silent stream)** — the UI must explain standby power instead of looking frozen. (Task 9 tests the empty state.)
4. **Malformed/malicious `meta.json`** (wrong formatVersion, `../` path, hash mismatch, oversized file) — the previous good DB must survive. (Tasks 2 and 3 test each rejection.)
5. **64-bit OS codes** (`0x10000a113`) — must survive Rust parsing, JSON serialisation and the TS number path. (Tasks 1 and 8 test the value.)

---

### Task 1: Crate scaffold + protocol primitives

**Files:**
- Create: `crates/fixplay-xbox-post/Cargo.toml`
- Create: `crates/fixplay-xbox-post/src/lib.rs`
- Create: `crates/fixplay-xbox-post/src/protocol.rs`
- Modify: `Cargo.toml` (workspace members)
- Test: inline in `protocol.rs`

**Interfaces:**
- Produces:
  - `pub const MIN_FIRMWARE: (u16, u16, u16) = (0, 4, 0);`
  - `pub enum Flavor { Smc, Sp, Cpu, Os }` with `as_str(&self) -> &'static str` and `from_token(&str) -> Option<Self>` (case-insensitive).
  - `pub enum Console { XboxOnePhat, XboxOneS, XboxOneX, XboxSeriesS, XboxSeriesX }` (serde `snake_case`) with `as_code(&self) -> &'static str`, `from_code(&str) -> Option<Self>`, `matches(&self, row_consoles: &[String]) -> bool` (row contains this code, or row's first entry is `ALL`).
  - `pub struct FirmwareConfig { pub mirror: bool, pub portrait: bool, pub timestamps: bool, pub colors: bool }` (`Default`, serde).
  - `pub struct FirmwareInfo { pub version: String, pub build_date: String, pub config: FirmwareConfig }`.
  - `pub struct RawCode { pub flavor: Flavor, pub code: u64, pub delta_ms: Option<f64> }`.
  - `pub fn strip_ansi(&str) -> String`, `parse_version(&str) -> Option<(String, String)>`, `parse_config(&str) -> Option<FirmwareConfig>`, `parse_post_line(&str) -> Option<RawCode>`, `parse_semver(&str) -> Option<(u16, u16, u16)>`, `firmware_supported(&str) -> bool`.

- [ ] **Step 0: Add the ROADMAP item**

Append to `ROADMAP.md`: `- [ ] **#127** Xbox POST monitor replaces the I2C domain — new fixplay-xbox-post crate (PicoDurangoPOST serial protocol, verified community DB from errors.xboxresearch.com), new Xbox panel, full I2C removal.` (leave unchecked until Task 10).

- [ ] **Step 1: Add the crate skeleton**

`Cargo.toml` members: add `"crates/fixplay-xbox-post"`. Crate manifest:

```toml
[package]
name    = "fixplay-xbox-post"
version = "0.1.0"
edition = "2021"

[dependencies]
fixplay-core = { path = "../fixplay-core" }
serialport   = "4"
serde        = { workspace = true }
serde_json   = { workspace = true }
thiserror    = { workspace = true }
tracing      = { workspace = true }
csv          = "1"
sha2         = "0.10"
base64       = "0.22"
reqwest      = { version = "0.13", features = ["blocking"] }
```

`lib.rs` starts with `#![warn(missing_docs)]`, the crate doc, `pub mod protocol;` and `pub use protocol::*;` for the types above (more modules added in later tasks).

- [ ] **Step 2: Write the failing protocol tests**

In `protocol.rs`, `#[cfg(test)] mod tests` with these cases (exact assertions):

```rust
assert_eq!(strip_ansi("\u{1b}[32mSMC\u{1b}[0m: 0xe001"), "SMC: 0xe001");
assert_eq!(parse_post_line("SMC: 0xe001").unwrap(), RawCode { flavor: Flavor::Smc, code: 0xE001, delta_ms: None });
assert_eq!(parse_post_line("CPU: 0x14ff (+0.000 mS)").unwrap().code, 0x14FF);
assert_eq!(parse_post_line("SP : 0x75 (+4252.064 mS)").unwrap(), RawCode { flavor: Flavor::Sp, code: 0x75, delta_ms: Some(4252.064) });
assert_eq!(parse_post_line("OS: 0x10000a113").unwrap().code, 0x10000A113);
assert!(parse_post_line("post").is_none());
assert!(parse_post_line("  help    - Show this help message").is_none());
assert!(parse_post_line("SMC: 0x12").is_some());          // short codes are real (firmware prints 0x%llx)
assert!(parse_post_line("SMC: 0xZZ").is_none());           // non-hex
assert!(parse_post_line("SM: 0xe001").is_none());          // bad flavour
assert!(parse_post_line("SMC: e001").is_none());           // missing 0x
assert!(parse_post_line("SMC: 0x1234567890abcdef0").is_none()); // > 16 digits
assert_eq!(parse_version("FW: v0.4.0 20260830\r\n").unwrap(), ("v0.4.0".into(), "20260830".into()));
assert!(parse_version(">> ").is_none());
let cfg = parse_config("Display mirrored: ON\nDisp rotation portrait: OFF\nPrint timestamps: OFF\nPrint colors: ON\n").unwrap();
assert!(cfg.mirror && cfg.colors && !cfg.portrait && !cfg.timestamps);
assert_eq!(parse_semver("v0.4.0"), Some((0, 4, 0)));
assert_eq!(parse_semver("v0.4.0-dev"), Some((0, 4, 0)));
assert_eq!(parse_semver("v0.4"), Some((0, 4, 0)));
assert!(!firmware_supported("v0.3.9"));
assert!(firmware_supported("v0.4.0"));
assert!(firmware_supported("v0.5.1-dev"));
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test -p fixplay-xbox-post`
Expected: FAIL — unresolved items / functions not defined.

- [ ] **Step 4: Implement the protocol module**

- `strip_ansi`: byte/char state machine skipping `ESC '['` until a byte in `@..=~`.
- `parse_post_line`: strip ANSI, trim, `split_once(':')`; flavour via `Flavor::from_token`; remainder must start with `0x`/`0X`; hex run of 1–16 chars → `u64::from_str_radix`; optional ` (+<float> mS)` suffix parsed with `f64`.
- `parse_version`: line starting with `FW: `, `split_whitespace()` → version, build date.
- `parse_config`: require at least one of the four labels; `contains("ON")` per label (ignoring the `OFF` substring by checking the value after the colon).
- `parse_semver`: strip leading `v`/`V`; take leading `[0-9.]`; split on `.`; major+minor required, patch optional/default 0; suffixes ignored.
- `firmware_supported`: `parse_semver(version) >= Some(MIN_FIRMWARE)`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p fixplay-xbox-post` and `cargo clippy -p fixplay-xbox-post --all-targets -- -D warnings`
Expected: PASS, no warnings.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock crates/fixplay-xbox-post
git commit -m "feat(xbox-post): scaffold crate with POST line protocol (#127)"
```

---

### Task 2: Database parsing, meta validation and hash verification

**Files:**
- Create: `crates/fixplay-xbox-post/src/error_db.rs`
- Modify: `crates/fixplay-xbox-post/src/lib.rs`
- Modify: `crates/fixplay-core/src/error.rs`
- Test: inline in `error_db.rs` and `error.rs`

**Interfaces:**
- Consumes: `Flavor`, `Console`, `strip_ansi` from Task 1.
- Produces:
  - `pub struct PostCodeDef { pub consoles: Vec<String>, pub flavor: Flavor, pub code: u64, pub bitmask: Option<u64>, pub is_error: bool, pub name: String, pub description: String }`
  - `pub struct ErrorMaskDef { pub consoles: Vec<String>, pub flavor: Flavor, pub bitmask: u64, pub code: u64, pub name: String, pub description: String }`
  - `pub struct OsErrorDef { pub consoles: Vec<String>, pub flavor: Flavor, pub code: u64, pub name: String, pub description: String }`
  - `pub struct MetaDocument { pub format_version: u32, pub updated: Option<String>, pub items: Vec<MetaItem> }`, `pub struct MetaItem { pub meta_type: String, pub path: String, pub hash: String }`.
  - Pure helpers the tests pin: `parse_meta(json: &str) -> Result<MetaDocument, XboxPostError>`, `parse_post_codes(csv: &str) -> Result<Vec<PostCodeDef>, XboxPostError>`, `parse_error_masks(csv: &str) -> Result<Vec<ErrorMaskDef>, XboxPostError>`, `parse_os_errors(csv: &str) -> Result<Vec<OsErrorDef>, XboxPostError>`, `safe_meta_path(dir: &Path, item_path: &str) -> Result<PathBuf, XboxPostError>`, `verify_hash(bytes: &[u8], b64url: &str) -> bool`.
  - `XboxPostError` lives in `fixplay-core/src/error.rs` with variants `PortNotFound(String)`, `Serial(#[source] Box<dyn Error + Send + Sync>)`, `NotConnected`, `FirmwareTooOld(String)`, `Protocol(String)`, `Db(String)`; `AppError::XboxPost(#[from] XboxPostError)`.
- Task 3 consumes these parsers to build `XboxPostDb`; nothing here touches the filesystem except `safe_meta_path`.

- [ ] **Step 1: Add the error type to core**

Modify `crates/fixplay-core/src/error.rs`: add `XboxPostError` (variants above, thiserror messages in German where user-facing) and `AppError::XboxPost`. Remove nothing yet (I2C removal is Task 7). Add a unit test that `AppError::from(XboxPostError::NotConnected)` renders `contains("nicht verbunden")`.

- [ ] **Step 2: Write the failing DB tests**

In `error_db.rs` tests:

```rust
// quoting + escaped quotes
let csv = "Console,Type,Code,Bitmask,IsError,Name,Description\n\
           \"XOP,XOS\",SMC,0xE001,0xFFFF,1,FATAL_V12,\"V_12P0 missing, \"\"check\"\" short\"\n";
let rows = parse_post_codes(csv).unwrap();
assert_eq!(rows[0].consoles, vec!["XOP", "XOS"]);
assert_eq!(rows[0].bitmask, Some(0xFFFF));
assert!(rows[0].is_error);
assert_eq!(rows[0].description, "V_12P0 missing, \"check\" short");

// bitmask 0xFFFF stays Some
assert_eq!(rows[0].bitmask, Some(0xFFFF));

// meta version + path guard + hash
let meta = r#"{"formatVersion":2,"updated":"2026-08-30T21:31:04Z","items":[{"metaType":"PostCodes","path":"postcodes.csv","hash":"AAAA"}]}"#;
assert!(parse_meta(meta).is_ok());
assert!(parse_meta(r#"{"formatVersion":1,"items":[]}"#).is_err());
assert!(safe_meta_path(Path::new("/tmp/x"), "../evil.csv").is_err());
assert!(safe_meta_path(Path::new("/tmp/x"), "/etc/passwd").is_err());
assert!(safe_meta_path(Path::new("/tmp/x"), "sub/postcodes.csv").is_err());
assert_eq!(safe_meta_path(Path::new("/tmp/x"), "postcodes.csv").unwrap(), Path::new("/tmp/x/postcodes.csv"));

// padded and unpadded base64url
let digest = sha2::Sha256::digest(b"hello");
let padded = base64::engine::general_purpose::URL_SAFE.encode(digest);
let unpadded = padded.trim_end_matches('=').to_string();
assert!(verify_hash(b"hello", &padded));
assert!(verify_hash(b"hello", &unpadded));
assert!(!verify_hash(b"hello", "AAAA"));
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test -p fixplay-xbox-post`
Expected: FAIL — missing functions.

- [ ] **Step 4: Implement the DB module**

- `parse_meta`: serde structs `MetaDocument { format_version, updated: Option<String>, items }`, deny `format_version != 2`; accept camelCase via `#[serde(rename_all = "camelCase")]`.
- CSV parsing via `csv::ReaderBuilder::new().flexible(true)`; `Console` cell split on `,`; `Code`/`Bitmask` parsed with a `parse_hex_u64` helper (optional `0x`, empty → `None`); `IsError` accepts `1`/`0`/`true`/`false`.
- `parse_os_errors`: same reader, no Bitmask column.
- `safe_meta_path`: reject empty, `/`, `\`, `..`, and any path with more than one component; return `dir.join(name)`.
- `verify_hash`: normalize padding (strip `=` then pad to a multiple of 4), `URL_SAFE` decode, `Sha256` compare.
- Do **not** implement file I/O here — Task 3 owns `from_dir`/`fetch_and_cache`.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p fixplay-xbox-post` and `cargo clippy -p fixplay-xbox-post --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add Cargo.lock crates/fixplay-core/src/error.rs crates/fixplay-xbox-post
git commit -m "feat(xbox-post): CSV/meta parsers with hash and path guards (#127)"
```

---

### Task 3: Database loading, verified fetch and bundled snapshot

**Files:**
- Modify: `crates/fixplay-xbox-post/src/error_db.rs`
- Create: `scripts/fetch-xbox-meta.sh`
- Create: `src-tauri/resources/xbox-meta/{meta.json,postcodes.csv,errormasks.csv,oserrors.csv}` (generated by the script)
- Test: inline in `error_db.rs`

**Interfaces:**
- Consumes: all parsers from Task 2 and `fixplay_core::error_db::MAX_FETCH_BYTES`.
- Produces:
  - `pub struct XboxPostDb` with `from_dir(&Path) -> Result<Self, XboxPostError>`, `fetch_and_cache(&Path) -> Result<Self, XboxPostError>`, `len(&self) -> usize`, `updated(&self) -> Option<&str>`, `source(&self) -> &str` (plus `decode`/`search`, Task 4), and `pub(crate) fn from_rows(...)` for test fixtures.
  - Pure I/O helpers the tests pin: `read_capped(path: &Path, max: u64) -> Result<Vec<u8>, XboxPostError>` and `install_verified(target: &Path, bytes: &[u8], hash: &str) -> Result<(), XboxPostError>` (verify first, write `.tmp`, rename; on any failure the target stays untouched).
  - `pub const META_BASE_URL: &str = "https://errors.xboxresearch.com/";`

- [ ] **Step 1: Write the failing load/fetch tests**

```rust
// from_dir with a temp dir holding meta.json + one CSV
let dir = tempdir();
write(dir.join("postcodes.csv"), valid_csv);
write(dir.join("meta.json"), format!(r#"{{"formatVersion":2,"updated":"2026-08-30T21:31:04Z","items":[{{"metaType":"PostCodes","path":"postcodes.csv","hash":"{}"}}]}}"#, hash(base64url)));
let db = XboxPostDb::from_dir(&dir).unwrap();
assert_eq!(db.len(), 1);
assert_eq!(db.source(), "dir");

// hash mismatch must fail and leave the file untouched
write(dir.join("postcodes.csv"), b"tampered");
assert!(XboxPostDb::from_dir(&dir).is_err());
assert_eq!(read(dir.join("postcodes.csv")), b"tampered");

// malformed meta version fails
write(dir.join("meta.json"), r#"{"formatVersion":1,"items":[]}"#);
assert!(XboxPostDb::from_dir(&dir).is_err());

// size cap helper (tiny max keeps the test fast)
let p = dir.join("postcodes.csv"); std::fs::write(&p, b"12345").unwrap();
assert!(read_capped(&p, 4).is_err());
assert_eq!(read_capped(&p, 5).unwrap(), b"12345");

// install_verified: a bad hash must not replace the existing good file
let target = dir.join("good.csv"); std::fs::write(&target, b"good").unwrap();
assert!(install_verified(&target, b"evil", "AAAA").is_err());
assert_eq!(std::fs::read(&target).unwrap(), b"good");
install_verified(&target, b"new", &hash_of(b"new")).unwrap();
assert_eq!(std::fs::read(&target).unwrap(), b"new");
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p fixplay-xbox-post`
Expected: FAIL — `XboxPostDb` missing.

- [ ] **Step 3: Implement loading and fetch**

- `from_dir`: read `meta.json` → `parse_meta`; for each item `safe_meta_path`, read ≤ `MAX_FETCH_BYTES`, `verify_hash` (mismatch → `Db("hash mismatch for …")`), parse by `meta_type` (`PostCodes`, `ErrorMasks`, `OSErrors`); unknown types ignored. Store `updated` and `source = "dir"` (the Tauri layer labels cache/bundled).
- `fetch_and_cache`: GET `META_BASE_URL + "meta.json"` (status check, `MAX_FETCH_BYTES`), parse, then for each item GET `META_BASE_URL + path` (status + size cap), verify hash, write `dir/<file>.tmp`, then rename over the target; finally `from_dir(dir)`. Any failure returns `Db(...)` and leaves existing files untouched (only `.tmp` files may remain).
- `from_rows(post_codes, error_masks, os_errors) -> Self` for Task 4 fixtures (doc-comment it as test-only).
- `read_capped`: open, `take(max + 1)`, read to end; more than `max` bytes → `Db("file too large")`.
- `install_verified`: compute/compare the hash first (`Db("hash mismatch for …")`), write `<target>.tmp` in the same directory, `fs::rename` over the target; remove the temp on failure. `fetch_and_cache` uses it for every downloaded file, so a bad download can never clobber a good cache.
- `scripts/fetch-xbox-meta.sh`: download `meta.json` + the three CSVs into `src-tauri/resources/xbox-meta/`, verify `jq -e '.formatVersion == 2'` and the hash of every file before writing. Run it and commit the four files. Needs network; if offline, copy once from `~/.local/opt/XboxPostcodeMonitor/meta/` and note it in the commit message.

- [ ] **Step 4: Run tests + clippy**

Run: `cargo test -p fixplay-xbox-post && cargo clippy -p fixplay-xbox-post --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.lock crates/fixplay-xbox-post scripts/fetch-xbox-meta.sh src-tauri/resources/xbox-meta
git commit -m "feat(xbox-post): verified local load, atomic fetch and bundled snapshot (#127)"
```

---

### Task 4: Decoder and search

**Files:**
- Create: `crates/fixplay-xbox-post/src/decoder.rs`
- Modify: `crates/fixplay-xbox-post/src/error_db.rs` (add `decode`/`search` impls)
- Modify: `crates/fixplay-xbox-post/src/lib.rs`
- Test: inline in `decoder.rs` and `error_db.rs`

**Interfaces:**
- Consumes: `XboxPostDb` and row types from Task 3; `Flavor`, `Console` from Task 1.
- Produces:
  - `pub enum Severity { Info, Warning, Error }` (serde `snake_case`).
  - `pub struct DecodedCode { pub code: u64, pub flavor: Flavor, pub severity: Severity, pub name: String, pub description: String }`.
  - `pub struct SearchResult { pub code: String, pub flavor: String, pub name: String, pub description: String, pub is_error: bool }`.
  - `XboxPostDb::decode(&self, code: u64, flavor: Flavor, console: Console) -> DecodedCode`.
  - `XboxPostDb::search(&self, query: &str, console: Option<Console>) -> Vec<SearchResult>`.

- [ ] **Step 1: Write the failing decoder tests**

Build a fixture DB in the test (rows constructed directly, not via CSV):

```rust
let db = XboxPostDb::from_rows(post_codes, error_masks, os_errors);
// exact: only a genuinely empty bitmask matches
assert_eq!(db.decode(0x9001, Flavor::Cpu, Console::XboxOnePhat).name, "CPU_EXACT_ONLY");
// bitmask: 0xFFFF rows match, names joined MSB→LSB
let d = db.decode(0xE001, Flavor::Smc, Console::XboxOnePhat);
assert_eq!(d.name, "SMC_FATAL_V12");
assert_eq!(d.severity, Severity::Error);
// multi-bit row ordering
let d = db.decode(0x9184, Flavor::Cpu, Console::XboxOnePhat);
assert_eq!(d.name, "CPU_MEMORY_OG_2BL_BANK1");
// errormask
let d = db.decode(0xE7A1, Flavor::Smc, Console::XboxOnePhat);
assert_eq!(d.name, "SMC_FATAL_E7A1");
assert_eq!(d.severity, Severity::Error);
// console filtering: an XOP row must not match XSS
assert_eq!(db.decode(0xE001, Flavor::Smc, Console::XboxSeriesS).name, "");
// OS exact lookup from oserrors.csv
assert_eq!(db.decode(0x80070002, Flavor::Os, Console::XboxOnePhat).name, "OS_ERROR_FILE_NOT_FOUND");
// 64-bit OS code
assert_eq!(db.decode(0x10000A113, Flavor::Os, Console::XboxSeriesX).name, "OS_ENET_INIT");
// unknown falls back to raw code, Info
let d = db.decode(0xDEADBEEF, Flavor::Cpu, Console::XboxOnePhat);
assert_eq!(d.name, "");
assert_eq!(d.severity, Severity::Info);
```

Search test:

```rust
let r = db.search("v12", Some(Console::XboxOnePhat));
assert!(r.iter().any(|x| x.code == "0xE001"));
assert!(db.search("v12", Some(Console::XboxSeriesS)).is_empty()); // fixture only has XOP rows
assert!(db.search("0x80070002", None).iter().any(|x| x.name == "OS_ERROR_FILE_NOT_FOUND"));
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p fixplay-xbox-post`
Expected: FAIL — `decode`/`search`/`from_rows` missing.

- [ ] **Step 3: Implement the decoder**

`decode` follows the spec's five stages exactly:
1. rows with `bitmask.is_none()`, code/flavor/console match → `Severity` from `is_error`, name `"{flavor}_{row.name}"`.
2. rows with `bitmask.is_some()` and `(code & mask) == row.code`, flavor/console match; sort by mask desc; join names with `_`, concatenate descriptions; severity Error if any `is_error`.
3. error masks `(code & mask) == row.code`; name `"{flavor}_{mask.name}_{code:X4}"`, severity Error.
4. flavor `Os`: exact `os_errors` match → `"{flavor}_{row.name}"`.
5. fallback: empty name/description, severity Info.

`from_rows` is a `pub(crate)` test-only constructor (or `#[cfg(test)]`) so fixtures need no CSV.
`search`: case-insensitive substring over code (`0x…` and bare hex), name and description; console filter via `Console::matches`; cap 200 results; map to `SearchResult` (`code` formatted `0x{:X}`, flavor `as_str`).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p fixplay-xbox-post && cargo clippy -p fixplay-xbox-post --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/fixplay-xbox-post
git commit -m "feat(xbox-post): POST decoder with bitmask/errormask/OS stages (#127)"
```

---

### Task 5: Serial transport

**Files:**
- Create: `crates/fixplay-xbox-post/src/port.rs`
- Modify: `crates/fixplay-xbox-post/src/lib.rs`
- Test: inline in `port.rs` (pure helpers only; hardware is exercised in Task 6 manually)

**Interfaces:**
- Consumes: `protocol` helpers from Task 1, `XboxPostError` from Task 2.
- Produces:
  - `pub struct PostPortInfo { pub name: String, pub is_pico: bool, pub description: String }`
  - `pub struct PostPort { /* inner: Box<dyn serialport::SerialPort> */ }`
  - `PostPort::list_ports() -> Vec<PostPortInfo>`
  - `PostPort::open(port: &str) -> Result<Self, XboxPostError>`
  - `handshake(&mut self) -> Result<FirmwareInfo, XboxPostError>` (enter REPL, `version`, gate, `config`)
  - `start_post(&mut self) -> Result<(), XboxPostError>`
  - `enter_repl(&mut self) -> Result<(), XboxPostError>`
  - `write_line(&mut self, line: &str) -> Result<(), XboxPostError>`
  - `read_until_quiet(&mut self, quiet: Duration, max: Duration) -> Result<String, XboxPostError>`
  - `set_option(&mut self, option: &str) -> Result<FirmwareInfo, XboxPostError>` (assumes the reader is paused; returns refreshed info)
  - `try_clone(&self) -> Result<Box<dyn serialport::SerialPort>, XboxPostError>`
  - `pub const FIRMWARE_OPTIONS: [&str; 5] = ["ts", "rotate", "mirror", "config", "save"];`
  - `pub fn describe_port(port: &serialport::SerialPortInfo) -> (bool, String)` — RP2040 VID `0x2E8A` → `(true, "Raspberry Pi Pico (RP2040)")`; CDC/product hints → pico=true with product text.

- [ ] **Step 1: Write the failing helper tests**

```rust
let p = serialport::SerialPortInfo {
    port_name: "/dev/ttyACM0".into(),
    port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo {
        vid: 0x2E8A, pid: 0x000A, serial_number: None, manufacturer: Some("Raspberry Pi".into()),
        product: Some("Pico".into()),
    }),
};
assert_eq!(describe_port(&p).0, true);
let q = serialport::SerialPortInfo { port_name: "COM7".into(), port_type: serialport::SerialPortType::UsbPort(serialport::UsbPortInfo { vid: 0x1234, pid: 1, serial_number: None, manufacturer: None, product: Some("USB CDC Bridge".into()) }) };
assert!(describe_port(&q).0);
assert!(FIRMWARE_OPTIONS.iter().all(|o| *o != "colors"));
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p fixplay-xbox-post`
Expected: FAIL — module missing.

- [ ] **Step 3: Implement the transport**

- `open`: `serialport::new(port, 115200).timeout(150 ms).open()`, map `NotFound`/`PermissionDenied`/lock errors to German messages like the UART command does.
- `enter_repl`: write `"\x03\r\n"`, read until quiet; retry once; success when the output contains `">> "`; otherwise `Protocol("REPL-Prompt nicht erhalten")`.
- `handshake`: `enter_repl` → `version` → read → `parse_version` (missing → `Protocol`) → `firmware_supported` (false → `FirmwareTooOld(version)`) → `config` → read → `parse_config` (missing → `Protocol`); return `FirmwareInfo`.
- `start_post`: `write_line("post")`.
- `read_until_quiet`: loop reading into a buffer until no bytes for `quiet` (100 ms) or `max` (1 s) elapsed; return lossy UTF-8.
- `set_option`: validate against `FIRMWARE_OPTIONS` (`Protocol("unbekannte Option")` otherwise), `\x03`, `read_until_quiet` for the prompt, `write_line(option)`, read, `write_line("config")`, read, parse; return refreshed info.
- `list_ports`: `serialport::available_ports()`, map through `describe_port`, sort by name.

- [ ] **Step 4: Run tests + clippy**

Run: `cargo test -p fixplay-xbox-post && cargo clippy -p fixplay-xbox-post --all-targets -- -D warnings`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/fixplay-xbox-post
git commit -m "feat(xbox-post): PicoDurangoPOST serial transport and REPL handshake (#127)"
```

---

### Task 6: Tauri integration — state, commands, settings, DB lifecycle, packaging

**Files:**
- Modify: `Cargo.toml` (workspace, if not already), `src-tauri/Cargo.toml` (add `fixplay-xbox-post`)
- Modify: `src-tauri/src/state.rs`
- Modify: `src-tauri/src/settings.rs`
- Create: `src-tauri/src/commands/xbox.rs`
- Modify: `src-tauri/src/commands/mod.rs`
- Modify: `src-tauri/src/lib.rs` (setup + `invoke_handler!`)
- Modify: `src-tauri/tauri.conf.json` (bundle resources)
- Modify: `packaging/aur/fixplay-diagnosetool/PKGBUILD`, `.github/workflows/release.yml`
- Test: inline in `commands/xbox.rs` (pure helpers) and `settings.rs`

**Interfaces:**
- Consumes: everything from Tasks 1–4; `save_text_file` (already registered) for log saving.
- Produces (registered commands):
  - `xbox_list_ports() -> Result<Vec<XboxPortInfo>, String>`
  - `xbox_connect(port: String) -> Result<XboxInfoPayload, String>`
  - `xbox_disconnect() -> Result<(), String>`
  - `xbox_poll() -> XboxPollResult`
  - `xbox_set_console_model(model: String) -> Result<(), String>`
  - `xbox_send_firmware_option(option: String) -> Result<XboxInfoPayload, String>`
  - `xbox_update_db() -> Result<XboxDbInfoPayload, String>`
  - `xbox_get_db_info() -> Option<XboxDbInfoPayload>`
  - `xbox_search_db(query: String, console: Option<String>) -> Result<Vec<XboxSearchResultPayload>, String>`
  - Payload structs: `XboxPortInfo { name, is_pico, description }`, `XboxInfoPayload { version, build_date, mirror, portrait, timestamps, colors }`, `XboxEntryPayload { received_at_ms: u64, delta_ms: Option<f64>, flavor, code: u64, severity, name, description, raw }`, `XboxPollResult { connected, info: Option<XboxInfoPayload>, console: String, entries, dropped: u64 }`, `XboxDbInfoPayload { count, updated: Option<String>, source }`, `XboxDbStatusPayload { loaded, count: Option<usize>, source, updated }`, `XboxSearchResultPayload { code, flavor, name, description, is_error }`.
  - AppState fields: `xbox_port: Mutex<Option<PostPort>>`, `xbox_reader: Mutex<Option<XboxReaderHandle>>` (struct with `join: JoinHandle<()>` and `stop: Arc<AtomicBool>`), `xbox_lines: Arc<Mutex<VecDeque<(String, u64)>>>`, `xbox_dropped: Arc<AtomicU64>`, `xbox_info: Mutex<Option<FirmwareInfo>>`, `xbox_console: Mutex<Console>`, `xbox_db: Arc<Mutex<Option<XboxPostDb>>>`.
  - `pub const XBOX_LINE_CAP: usize = 10_000;` and pure helper `pub(crate) fn push_line(buf: &mut VecDeque<(String,u64)>, dropped: &AtomicU64, line: String, ts: u64)`.

- [ ] **Step 1: Write the failing pure-helper tests**

In `commands/xbox.rs`:

```rust
let mut buf = VecDeque::new();
let dropped = AtomicU64::new(0);
for i in 0..(XBOX_LINE_CAP as u64 + 5) { push_line(&mut buf, &dropped, format!("SMC: 0x{i:04x}"), i); }
assert_eq!(buf.len(), XBOX_LINE_CAP);
assert_eq!(dropped.load(Ordering::Relaxed), 5);
assert_eq!(buf.back().unwrap().1, XBOX_LINE_CAP as u64 + 4);
```

And a decode-drain test: `fn decode_drained(lines: Vec<(String,u64)>, db: &XboxPostDb, console: Console) -> Vec<XboxEntryPayload>` returns one payload per parseable line, stamps `received_at_ms` from the tuple, skips unparseable lines.

```rust
let entries = decode_drained(vec![("SMC: 0xe001".into(), 111), ("help".into(), 112)], &db, Console::XboxOnePhat);
assert_eq!(entries.len(), 1);
assert_eq!(entries[0].received_at_ms, 111);
assert_eq!(entries[0].code, 0xE001);
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test -p fixplay-tauri` (or `cargo test --workspace`)
Expected: FAIL — module/functions missing.

- [ ] **Step 3: Add state and reader**

- State fields + defaults as above; `XboxReaderHandle`.
- `reader_loop(port: Box<dyn SerialPort>, stop: Arc<AtomicBool>, lines: Arc<Mutex<VecDeque<(String,u64)>>>, dropped: Arc<AtomicU64>)`: read into a 1024-byte buffer, split on `\n`, strip `\r`, stamp `SystemTime::now()` millis, `push_line`; on error, exit (leaving `xbox_port` closed → poll reports disconnected).
- `xbox_connect` (async, `spawn_blocking`): stop+join an existing reader (set its stop flag), `PostPort::open`, `handshake` (version gate), clone for the reader, `start_post`, store port/info/console (from settings), spawn reader, clear buffers.
- `xbox_disconnect`: set stop flag, join, `close`, clear info.
- `xbox_poll`: connected = reader alive; drain lines; `decode_drained`; `dropped = swap(0)`; include info (payload) and console code.
- `xbox_set_console_model`: parse `Console::from_code`, persist in settings, update `xbox_console`.
- `xbox_send_firmware_option` (async): stop+join reader, take the port, `set_option`, restart `post` + reader, update info, return payload. On failure close the port and surface the error; buffered lines survive.
- `xbox_update_db` / `xbox_get_db_info` / `xbox_search_db` as specified.
- German user-facing error strings at the command boundary.

- [ ] **Step 4: Settings**

`AppSettings`: add `#[serde(default = "default_xbox_console")] pub xbox_console_model: Console` (default `XboxOnePhat`). **Keep `i2c_baud_rate` for now** — `commands/i2c.rs` still reads it until Task 7, and the workspace must build after every task. Add a legacy-JSON test: `{"baud_rate":9600}` still deserialises with the default console.

- [ ] **Step 5: lib.rs setup + registry**

- Setup: cache dir `app_data_dir()/xbox-meta`, resource dir `<resource_dir>/resources/xbox-meta`.
  - Step 1 `XboxPostDb::from_dir(&cache_dir)` → state + emit `xbox://db-status { source:"cache" }`.
  - Step 2 if none: `from_dir(&resource_dir)` → state, copy the four files into the cache dir, emit `source:"bundled"`.
  - Step 3 **always** spawn a thread running `fetch_and_cache(&cache_dir)`; on success replace state + emit `source:"fetched"`; on failure emit `source:"failed"` with the still-loaded count.
- Register the nine commands in `invoke_handler!` next to the UART block.

- [ ] **Step 6: Packaging**

- `tauri.conf.json` `bundle.resources`: replace `"resources/xbox_error_codes.json"` with `"resources/xbox-meta"` (keep `resources/error_codes.json`).
- `packaging/aur/fixplay-diagnosetool/PKGBUILD`: replace the single-file install with a loop installing `src-tauri/resources/xbox-meta/*` into `${pkgdir}/usr/lib/fixplay-diagnosetool/resources/xbox-meta/`.
- `.github/workflows/release.yml`: in "Create pacman package", copy the four files into `/tmp/pkgbuild/files/xbox-meta/` and emit an install loop in the generated PKGBUILD.

- [ ] **Step 7: Verify**

Run: `cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo build -p fixplay-tauri`
Expected: PASS. Manual smoke (optional): `make dev`, connect the Pico, confirm codes appear.

- [ ] **Step 8: Commit**

```bash
git add Cargo.toml Cargo.lock src-tauri packaging/aur .github/workflows/release.yml
git commit -m "feat(xbox-post): Tauri state, commands, DB lifecycle and packaging (#127)"
```

---

### Task 7: Remove the I2C backend domain

**Files:**
- Delete: `crates/fixplay-i2c/` (whole directory)
- Delete: `src-tauri/src/commands/i2c.rs`
- Modify: `Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/src/commands/mod.rs`
- Modify: `crates/fixplay-core/src/error.rs`, `crates/fixplay-core/src/traits.rs`, `crates/fixplay-core/src/error_db.rs` (docs), `crates/fixplay-core/src/lib.rs`
- Modify: `src-tauri/src/state.rs`, `src-tauri/src/lib.rs`
- Delete: `src-tauri/resources/xbox_error_codes.json`

**Interfaces:**
- Produces: no I2C symbols remain; the crate builds without `fixplay-i2c`.
- Consumes: Task 6's Xbox integration (which must not reference I2C).

- [ ] **Step 1: Delete the crate and command module**

Remove the directory, the `commands::i2c` module declaration, the `fixplay-i2c` dependency in `src-tauri/Cargo.toml`, and `crates/fixplay-i2c` from workspace members. Update `Cargo.lock` via `cargo check`.

- [ ] **Step 2: Strip core I2C surface**

In `fixplay-core`: remove `I2cError`, `AppError::I2c`, the `pub use UartDevice as I2cDevice` alias, the I2C doc paragraph in `traits.rs`, and I2C mentions in `error_db.rs` docs. Check `crates/fixplay-core/src/lib.rs` re-exports and delete/adjust any unit tests that construct `I2cError`.

- [ ] **Step 3: Strip state and setup**

Remove `i2c` and `xbox_error_db` fields + defaults; remove the whole "Xbox error-code DB (I2C path)" setup block and the 13 `commands::i2c::*` registry entries from `lib.rs`. Remove `i2c_baud_rate` from `AppSettings` (default, struct, `Default` impl) and update the settings tests `default_settings_has_expected_values` / `save_and_load_round_trips_via_json` accordingly.

- [ ] **Step 4: Delete the old resource**

`git rm src-tauri/resources/xbox_error_codes.json`.

- [ ] **Step 5: Verify**

Run: `cargo test --workspace && cargo clippy --workspace -- -D warnings`
Expected: PASS, no references to `i2c` remain in Rust (`grep -rn "i2c" crates src-tauri` returns nothing).

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "refactor: remove the non-functional I2C bridge domain (#127)"
```

---

### Task 8: Frontend API, types, store and mocks

**Files:**
- Modify: `src/lib/api/types.ts`
- Modify: `src/lib/api/tauri.ts`
- Create: `src/lib/stores/xbox.ts`
- Create: `src/lib/stores/xbox.test.ts`
- Modify: `src/lib/mock/state.ts`, `src/lib/mock/core.ts`, `src/lib/mock/_shared.ts`
- Modify: `src/lib/mock/core.test.ts` (if it lists commands)

**Interfaces:**
- Consumes: the command payloads from Task 6.
- Produces:
  - Types `XboxPortInfo`, `XboxInfo`, `XboxEntry`, `XboxPollResult`, `XboxDbInfo`, `XboxDbStatus`, `XboxSearchResult`, `XboxConsole = 'XOP'|'XOS'|'XOX'|'XSS'|'XSX'` (command arguments) and `XboxConsoleModel = 'xbox_one_phat'|'xbox_one_s'|'xbox_one_x'|'xbox_series_s'|'xbox_series_x'` (the snake_case `AppSettings.xbox_console_model` wire value).
  - Mapping helpers `consoleModelToCode(model) -> XboxConsole` and `consoleCodeToModel(code) -> XboxConsoleModel` (exported from `stores/xbox.ts`), with tests for all five mappings.
  - `api/tauri.ts`: `xboxListPorts`, `xboxConnect(port)`, `xboxDisconnect()`, `xboxPoll()`, `xboxSetConsoleModel(model)`, `xboxSendFirmwareOption(option)`, `xboxUpdateDb()`, `xboxGetDbInfo()`, `xboxSearchDb(query, console?)`.
  - `stores/xbox.ts`: `xboxConnected`, `xboxReconnecting`, `xboxConnection` (from `createConnectionStore`); `xboxPorts`, `xboxInfo`, `xboxConsole`, `xboxEntries`, `xboxDropped`, `xboxDbInfo`, `xboxDbLoading`; `XBOX_ENTRY_CAP = 2000`; `pushXboxEntries(entries: XboxEntry[])` appends and keeps the last 2000; `clearXboxEntries()`.

- [ ] **Step 1: Write the failing store tests**

`src/lib/stores/xbox.test.ts`:

```ts
// @vitest-environment jsdom
import { get } from 'svelte/store';
import { xboxEntries, pushXboxEntries, clearXboxEntries, XBOX_ENTRY_CAP } from './xbox';

const e = (code: number): XboxEntry => ({ received_at_ms: code, delta_ms: null, flavor: 'SMC', code, severity: 'info', name: '', description: '', raw: `SMC: 0x${code.toString(16)}` });

it('appends chronologically and caps at 2000', () => { clearXboxEntries(); pushXboxEntries(Array.from({length: XBOX_ENTRY_CAP + 10}, (_, i) => e(i))); const list = get(xboxEntries); expect(list).toHaveLength(XBOX_ENTRY_CAP); expect(list[list.length - 1].code).toBe(XBOX_ENTRY_CAP + 9); });
it('keeps 64-bit codes intact', () => { clearXboxEntries(); pushXboxEntries([e(0x10000a113)]); expect(get(xboxEntries)[0].code).toBe(0x10000a113); });
it('clear empties the list', () => { pushXboxEntries([e(1)]); clearXboxEntries(); expect(get(xboxEntries)).toEqual([]); });
```

And a mock test: `xbox_poll` returns the seeded entries and `xbox_connect` toggles `mockState.xbox.connected`.

- [ ] **Step 2: Run to verify failure**

Run: `npx vitest run src/lib/stores/xbox.test.ts`
Expected: FAIL — module not found.

- [ ] **Step 3: Implement types, wrappers, store**

Types mirror the Rust serde field names exactly (snake_case where the Rust struct is snake_case: `build_date`, `received_at_ms`, `delta_ms`, `is_pico`, `is_error`). Wrappers follow the existing `invoke<T>(cmd, args)` style. Store uses `createConnectionStore()`, a plain `writable` list with append-and-slice, and the two console model↔code mapping helpers. `AppSettings.xbox_console_model` and the mock default are the snake_case model form (Rust serializes `Console` with `rename_all = "snake_case"`), while the panel's `<select>` and the commands use codes.

- [ ] **Step 4: Replace I2C mocks with Xbox mocks**

`mock/state.ts`: replace `i2c: MockI2cState` with `xbox: MockXboxState { ports, connected, info, entries, db_count }` and update `ERROR_INJECTABLE` (`xbox_connect`, `xbox_update_db`). Delete `MockI2cState`. `mock/core.ts`: replace the `i2c_*` handlers with `xbox_*` handlers: `xbox_list_ports`, `xbox_connect` (sets connected, seeds 6 entries including `0xE001` and `0x10000a113`), `xbox_disconnect`, `xbox_poll` (returns seeded entries once, then empty), `xbox_set_console_model`, `xbox_send_firmware_option`, `xbox_update_db`, `xbox_get_db_info`, `xbox_search_db`. `mock/_shared.ts`: drop `i2c_baud_rate`, add `xbox_console_model: 'XOP'`. Also make the `save_text_file` mock store the content in `mockState.lastSavedText` (a new string field) — the Task 9 save-log test asserts on it.

- [ ] **Step 5: Verify**

Run: `npx vitest run src/lib/stores/xbox.test.ts src/lib/mock && npx tsc --noEmit` (or `npm run check`)
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/lib/api src/lib/stores/xbox.ts src/lib/stores/xbox.test.ts src/lib/mock
git commit -m "feat(xbox-post): frontend API, store and mock layer (#127)"
```

---

### Task 9: Xbox panel, navigation, i18n and removal of the I2C UI

**Files:**
- Create: `src/lib/components/XboxPanel.svelte`
- Create: `src/lib/components/XboxPanel.test.ts`
- Delete: `src/lib/components/I2cPanel.svelte`, `src/lib/stores/i2c.ts`, `src/lib/stores/i2c.test.ts`
- Modify: `src/lib/stores/app.ts`, `src/lib/stores/recents.ts`, `src/lib/components/Sidebar.svelte`, `Header.svelte`, `StatusBar.svelte`, `StatusBar.test.ts`, `HomePanel.svelte`, `OnboardingModal.svelte`, `SettingsPanel.svelte`, `MockPanel.svelte`, `MockPanel.test.ts`, `src/routes/+page.svelte`, `src/lib/i18n/de/index.ts`, `src/lib/i18n/en/index.ts` (+ regenerated i18n types)

**Interfaces:**
- Consumes: `stores/xbox.ts` and `api/tauri.ts` from Task 8; `plugin-dialog` `save` + `save_text_file`.
- Produces: `View` includes `'xbox'` instead of `'i2c'`; panel with poll loop; i18n `xbox` namespace.

- [ ] **Step 1: Write the failing panel test**

`XboxPanel.test.ts` (jsdom, `initI18n()` in `beforeEach`, mock layer via `resetMockState()`):

```ts
it('renders decoded entries after connect', async () => { render(XboxPanel); await fireEvent.click(screen.getByText(/Verbinden/)); await waitFor(() => expect(screen.getByText(/FATAL_V12/)).toBeInTheDocument()); });
it('errors-only hides info rows', async () => { ... expect(screen.queryByText(/OS_ENET_INIT/)).toBeNull(); });
it('shows the standby/wiring empty state before any code arrives', () => { render(XboxPanel); expect(screen.getByText(/Standby-Strom/)).toBeInTheDocument(); });
it('assembles a save-log payload with header and decoded lines', async () => { /* the mock `save_text_file` stores the last content in mockState.lastSavedText */ ... expect(mockState.lastSavedText).toContain('SMC: 0xE001'); });
```

- [ ] **Step 2: Run to verify failure**

Run: `npx vitest run src/lib/components/XboxPanel.test.ts`
Expected: FAIL — component missing.

- [ ] **Step 3: Implement the panel**

Sections and behaviour:
- Toolbar: port `<select>` + ↻ (`xboxListPorts`), Connect/Disconnect (`xboxConnect`/`xboxDisconnect`), console `<select>` (values are console codes; initial value = `consoleModelToCode(settings_get().xbox_console_model)`, changes call `xboxSetConsoleModel(code)` and persist `consoleCodeToModel(code)`), firmware chips (version, build date, mirror/rotation/timestamps/colors) from `xboxInfo`, DB chip + "DB aktualisieren" (`xboxUpdateDb`, disabled while `xboxDbLoading`).
- Poll loop: `setInterval(250)` while connected; `xboxPoll` → append `entries`, set `xboxDropped`, `xboxInfo`, console; clear the interval on disconnect/unmount.
- Live log: chronological, autoscroll to bottom unless paused; row `HH:mm:ss.SSS  FLAVOR: 0xCODE  [NAME]  description` with severity colors (red error, amber warning, gray info); `delta_ms` shown as `+N.N mS`; toggles Pause, Autoscroll, "Nur Fehler", flavour filter; Clear (`clearXboxEntries`).
- Dropped banner when `xboxDropped > 0`.
- Empty state text: "Keine Codes — Konsole braucht mindestens Standby-Strom und die Verkabelung muss stimmen."
- Save log: `save` dialog from `plugin-dialog`, content = header (`Konsole`, `Firmware`, `App-Version`, `Zeitstempel`) + one decoded line per entry + a `--- Rohzeilen ---` section; write via `save_text_file` (already registered).
- DB search: query input + console filter → `xboxSearchDb`, result cards with code/name/description and an error badge.

- [ ] **Step 4: Navigation, views and status bar**

- `app.ts`: `View` union `'home'|'flash'|'uart'|'xbox'|'archive'|'controller'`; `SHORTCUT_VIEWS` slot 4 → `'xbox'`.
- `recents.ts`: `RecentView` + allowed list → `'xbox'`; sanitise unknown stored ids (an old `'i2c'` in localStorage must be dropped, not rendered).
- `Sidebar.svelte`: entry `{ id:'xbox', label:(ll)=>ll.nav.xbox(), icon: Usb, key:4 }`.
- `Header.svelte`, `StatusBar.svelte`, `HomePanel.svelte`: `'i2c'` → `'xbox'`; status bar chip uses `xboxConnected`/`xboxDbInfo` and `statusBar.xboxTitle`.
- `+page.svelte`: import/wire `XboxPanel` for `$activeView === 'xbox'`.
- `OnboardingModal.svelte`: replace the I2C tool card with "Xbox POST".
- `SettingsPanel.svelte`: delete the I2C baud block; `stores/settings.ts` defaults drop `i2c_baud_rate`, add `xbox_console_model: 'XOP'`.
- `MockPanel.svelte` + test: remove the I2C tab.

- [ ] **Step 5: i18n**

In `de/index.ts` first: remove `nav.i2c`, `header.i2c`, `home.i2cDesc`, the whole `i18n` group, `settings.i2cBaud*`, `mock.i2cTab`, and `statusBar.i2cTitle`; keep the existing `statusBar.xboxDbLoading`/`xboxDb` keys (they now describe the POST DB); add `nav.xbox` ("Xbox POST"), `header.xbox` ("Xbox POST-Diagnose"), `home.xboxDesc`, `statusBar.xboxTitle`. Add the `xbox` namespace: `port`, `refresh`, `connect`, `disconnect`, `console`, `firmware`, `db`, `updateDb`, `pause`, `autoscroll`, `errorsOnly`, `allFlavors`, `clear`, `save`, `saveTitle`, `empty`, `dropped`, `search`, `searchPlaceholder`, `noResults`, `connected`, `disconnected`, `errorConnect`. Mirror every key in `en/index.ts`, then `npm run i18n`.

- [ ] **Step 6: Verify**

Run: `npm run check && npm run lint && npx vitest run src/lib/components/XboxPanel.test.ts src/lib/components/StatusBar.test.ts src/lib/components/MockPanel.test.ts`
Expected: PASS, zero svelte-check warnings.

- [ ] **Step 7: Commit**

```bash
git add -A
git commit -m "feat(xbox-post): Xbox panel with live decoded log, filters, save and search (#127)"
```

---

### Task 10: Docs, roadmap and full verification

**Files:**
- Modify: `README.md`, `CLAUDE.md`, `ROADMAP.md`, `docs/superpowers/specs/2026-11-29-xbox-post-monitor-design.md` (only if implementation deviates)
- Modify: any remaining `i2c` references in docs

- [ ] **Step 1: Update docs**

- `README.md`: replace the "I2C / Pico Bridge" section with "Xbox POST Monitor" (PicoDurangoPOST ≥ 0.4.0, 115200, live SMC/SP/CPU/OS codes, DB from errors.xboxresearch.com, save log).
- `CLAUDE.md`: domain list (`Xbox POST` instead of `Xbox I2C`), crate list (`fixplay-xbox-post`), error-DB lifecycle paragraph (new base URL, meta format, always-fetch-on-startup), commands list (`commands/xbox.rs`), frontend view union.
- `ROADMAP.md`: add a new checked item describing the replacement, remove/annotate the I2C entries.
- Attribution in README/About: data from errors.xboxresearch.com, protocol reference XboxPostcodeMonitor/PicoDurangoPOST (MIT).

- [ ] **Step 2: Full verification**

Run:
```
grep -rn "i2c\|I2c\|I2C" crates src-tauri src/lib src/routes README.md CLAUDE.md | grep -v node_modules | grep -v target
make test            # cargo test --workspace && npm run test
make lint            # cargo clippy --workspace -- -D warnings && npm run lint
npm run check
npm run build
```
Expected: the grep shows only the intentional historical note in ROADMAP.md; all gates PASS.

- [ ] **Step 3: Manual hardware smoke (if the Pico is attached)**

`make dev` → Xbox POST panel → connect `/dev/ttyACM0` → console dropdown → power the console → codes appear and decode; firmware chips show v0.4.x; save log writes a file; DB update reports the fetched count.

- [ ] **Step 4: Commit**

```bash
git add README.md CLAUDE.md ROADMAP.md
git commit -m "docs: document the Xbox POST monitor and retire I2C (#127)"
```
