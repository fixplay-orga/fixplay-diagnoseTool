# Xbox POST Monitor — Design

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Replace the non-functional Xbox I2C feature with a working Xbox POST-code monitor that talks to a Raspberry Pi Pico running PicoDurangoPOST firmware over USB CDC, decodes SMC/SP/CPU/OS codes against the community error database from errors.xboxresearch.com, and shows a live, filterable, saveable log.

**Why:** The shipped "Xbox I2C" panel depends on the firmware `fixplay-pico-i2c`, which does not exist in any repository or on disk. The panel therefore cannot work at all, and its bundled `xbox_error_codes.json` is an Xbox 360 E-code list that does not match the Xbox One/Series POST codes users actually read. The user owns a working Pico with PicoDurangoPOST ≥ v0.4.0 (used today with XboxPostcodeMonitor) and wants that workflow integrated into the repair tool.

---

## Goals

- Connect to the Pico on Linux, Windows and macOS over the CDC serial port at 115200 baud.
- Perform the REPL handshake, verify firmware ≥ v0.4.0, read firmware/config info, then subscribe to the live `post` stream.
- Decode every `SMC|SP|CPU|OS: 0x<hex>` line against the correct console model, with three lookup stages (exact → bitmask → error mask) and OS error codes.
- Ship an offline database snapshot, update it from `https://errors.xboxresearch.com/` (meta.json + CSVs, SHA-256 verified), and expose search.
- Live UI: console-model selector, decoded log with severity colours, error-only filter, pause, autoscroll, clear, save log.
- Remove the dead I2C domain completely (crate, commands, panel, store, mocks, tests, packaging references).

## Non-goals

- I2C bus scanning / EEPROM reading. The feature is removed with the rest of the I2C domain; a future `fixplay-pico-i2c` can return as its own domain.
- Automatic console detection. The console model is chosen by the operator, as in XboxPostcodeMonitor.
- POST-code injection or console control.
- Flashing the Pico firmware from inside the app.
- Re-implementing the XboxPostcodeMonitor GUI or its update flow for the Pico firmware.

## Anti-goals

- Any dependence on the unavailable `fixplay-pico-i2c` firmware or its NDJSON protocol.
- A network-only database. A repair bench without internet must still decode codes.
- Copying XPM source code. The protocol is re-implemented in Rust from observed behaviour; only the community data (CSVs) is reused with attribution.

## Constraints

- Tauri v2 + Rust, SvelteKit/Svelte 5 frontend, same crate-per-domain pattern as `fixplay-uart` / `fixplay-flashrom`.
- Existing conventions are binding: `serialport` 4 for serial I/O, `reqwest` (blocking) for fetches, `tracing`, `thiserror`, polled Tauri commands (no background events for UART state), 5 MB download cap, cache → bundled → background-fetch database lifecycle.
- No CSP change is needed: database fetches happen in Rust, not the webview.
- Database data is community-maintained. Attribute errors.xboxresearch.com and XboxPostcodeMonitor (MIT) in README and About.

---

## Reverse-engineered reference (verified against upstream sources and the installed app)

### Serial protocol (PicoDurangoPOST ≥ v0.4.0)

| Step | Host sends | Firmware answers |
| --- | --- | --- |
| Enter REPL | `\x03` + `\r\n` (repeat once on timeout) | prompt `>> ` |
| Version | `version\r\n` | `FW: v0.4.0 20260830` (version + build date) |
| Config | `config\r\n` | `Display mirrored: ON/OFF`, `Disp rotation portrait: ON/OFF`, `Print timestamps: ON/OFF`, `Print colors: ON/OFF` |
| Stream | `post\r\n` | one line per POST code, forever |
| Leave stream | `\x03` | prompt `>> ` |

POST line format (lowercase hex, 1–16 digits after `0x`, optional delta):

```
SMC: 0xe001
CPU: 0x14ff (+0.000 mS)
SP : 0x75 (+4252.064 mS)
OS: 0x10000a113
```

Notes:
- The REPL echoes typed characters; lines that do not match the POST pattern must be ignored (they also include the echo of `post` itself and help text).
- With `Print colors` on, the firmware wraps fields in ANSI escapes; never send `colors`, and strip `ESC [ … m` defensively.
- Without console standby power or with wrong wiring the stream is silent. The UI must say so in its empty state.
- Firmware below v0.4.0 is rejected (same minimum as XboxPostcodeMonitor).

### Database (errors.xboxresearch.com, meta format v2)

`meta.json`:

```json
{ "formatVersion": 2, "updated": "2026-08-30T21:31:04.868785+02:00",
  "items": [ { "metaType": "PostCodes", "path": "postcodes.csv", "hash": "<base64url sha256>" }, … ] }
```

| File | Records | Columns |
| --- | --- | --- |
| `postcodes.csv` | 468 | `Console,Type,Code,Bitmask,IsError,Name,Description` |
| `errormasks.csv` | 5 | `Console,Type,Bitmask,Code,Name,Description` |
| `oserrors.csv` | 1 | `Console,Type,Code,Name,Description` |

- `Console` is a comma-list inside a CSV field: `XOP`, `XOS`, `XOX`, `XSS`, `XSX`, `ALL` (and combinations like `XOP,XOS,XOX`).
- Codes/bitmasks are hex (`0xE001`, up to 9 digits for OS codes) → parse as `u64`.
- CSV is RFC 4180 with quoted fields, embedded commas and two `""` escapes; no embedded newlines.

### Decoding algorithm (parity with XPM)

1. **Exact:** row with `code == value && bitmask is None && flavor matches && (row consoles contains selected || first == ALL)`.
2. **Bitmask rows:** rows with `bitmask.is_some() && (value & bitmask) == row.code && flavor/console match`. Sort by `bitmask` descending (MSB→LSB), join names with `_`, concatenate descriptions. Severity = Error if any matched row `is_error`.
3. **Error masks:** row with `(value & bitmask) == row.code && flavor/console match` → name `"{flavor}_{mask.Name}_{value:X4}"`, severity Error.
4. **OS errors (our addition):** for `OS` flavour, exact lookup in `oserrors.csv` before the fallback (XPM loads this file but never uses it).
5. **Fallback:** return the raw code with empty name/description, severity Info.

Name format: `"{FLAVOR}_{Name}"` (exact/bitmask) and `"{FLAVOR}_{Mask}_{code:X4}"` (mask), matching XPM.

**Bitmask semantics — do not normalise.** In the real data, 442 of 468 rows carry `Bitmask=0xFFFF`; only 26 rows (mostly OS) have an empty mask. `0xFFFF` is a *real* mask and must stay `Some(0xFFFF)`. Treating it as "no mask" would move those rows into the exact stage and change decoded names (e.g. CPU `0x9184` would become `MEMORY_OG` instead of `MEMORY_OG_2BL_…`). The exact stage therefore only matches rows whose `Bitmask` field is genuinely empty, exactly as XPM does.

---

## Approaches considered

| Approach | Trade-off | Verdict |
| --- | --- | --- |
| **A. New `fixplay-xbox-post` crate + new Xbox panel, remove I2C domain** | Clean domain boundary, matches existing crate pattern, removes dead code; most files touched | **Chosen** |
| B. Reuse `fixplay-i2c` for the POST protocol | Fewer new files, but mixes two unrelated wire protocols in a crate whose name and docs no longer fit; the dead NDJSON code stays | Rejected |
| C. Shell out to XboxPostcodeMonitor | No integration; defeats the purpose of the diagnostic tool | Rejected |

Database variants: bundle-only (stale), online-only (useless offline), **bundled snapshot + verified background update** (chosen, mirrors the PS5 DB lifecycle).

---

## Architecture

### New crate `crates/fixplay-xbox-post`

Workspace member; dependencies: `fixplay-core`, `serialport 4`, `serde`, `serde_json`, `thiserror`, `tracing`, `csv 1`, `sha2`, `base64`, `reqwest` (workspace) — `sha2`/`base64` for meta hash verification, `csv` for RFC 4180 correctness.

Modules:

**`port.rs` — `PostPort`**
- `list_ports() -> Vec<PostPortInfo>` (port name, is_pico via RP2040 VID `0x2E8A`, description; CDC fallback hints like the old I2C detector).
- `open(port) -> Result<PostPort, XboxError>`: `serialport::new(port, 115200).timeout(150 ms).open()`; 8N1, no flow control.
- `enter_repl() -> Result<(), XboxError>`: send `\x03\r\n`, read until `>> ` within 1 s; one retry.
- `write_line(&str)`, `read_until_quiet(duration)` (used by connect and firmware-option commands).
- `start_post()`: `write_line("post")`; the caller then owns a reader thread.
- `close()`.

**`protocol.rs`**
- `strip_ansi(&str) -> Cow<str>`.
- `parse_version(&str) -> Option<FirmwareInfo { version, build_date }>` from `FW: `.
- `parse_config(&str) -> Option<FirmwareConfig { mirror, portrait, timestamps, colors }>`.
- `parse_post_line(&str) -> Option<RawCode { flavor, code: u64, delta_ms: Option<f64> }>` — case-insensitive flavour, optional `( +N.NNN mS )`, rejects echo/help lines.
- `parse_semver(&str) -> Option<(u16,u16,u16)>`; `MIN_FIRMWARE = (0,4,0)`. Parses the numeric prefix and ignores suffixes: `git describe --tags --dirty=-dev` produces strings like `v0.4.0-dev`, which must pass the gate (a working device reporting `-dev` must not be rejected).
- `Flavor { Smc, Sp, Cpu, Os }`, `Console { XboxOnePhat, XboxOneS, XboxOneX, XboxSeriesS, XboxSeriesX }` with string parsing/serialisation (`XOP`…`XSX`); `Console::is_match(row_consoles, selected)`.

**`decoder.rs`**
- `DecodedCode { code, flavor, severity, name, description }`; `Severity { Info, Warning, Error }`.
- `decode(db, code, flavor, console) -> DecodedCode` implementing the five-stage algorithm above.

**`error_db.rs` — `XboxPostDb`**
- Holds `Vec<PostCodeDef>`, `Vec<ErrorMaskDef>`, `Vec<OsErrorDef>`.
- `from_dir(path) -> Result<Self, XboxError>`: read `meta.json`, require `formatVersion == 2`, read each item, cap 5 MB per file, verify SHA-256 against the base64url hash (mismatch = error, previous cache stays). The verifier accepts **both padded and unpadded** base64url (upstream serves `…PyJA=`; the installed XPM snapshot carries `…PyJA`) by normalising padding before decoding. Item paths are restricted to plain filenames (reject empty, `..`, `/`, `\`, absolute paths) before any join — defense-in-depth for remote-controlled metadata.
- `fetch_and_cache(dir) -> Result<Self, XboxError>`: GET meta, download the three files to temp files, verify hashes, rename atomically, re-parse. Base URL `https://errors.xboxresearch.com/`; 5 MB per-file cap; blocking `reqwest` with timeout.
- `decode(...)`, `search(query, console) -> Vec<SearchResult>`, `len()`, `updated()`, `source()`.
- Bundled snapshot lives in `src-tauri/resources/xbox-meta/` (meta.json + 3 CSVs) and is copied to the user cache on first run when that parses cleanly, exactly like the PS5 DB. The snapshot is produced by `scripts/fetch-xbox-meta.sh` (fetch upstream → verify → copy into resources), **not** copied from an installed XboxPostcodeMonitor, so it is reproducible and current at release time.

### src-tauri

**State (`state.rs`)** — replace `i2c` and `xbox_error_db` with:

```rust
pub xbox_port:    Mutex<Option<PostPort>>,
pub xbox_reader:  Mutex<Option<ReaderHandle { join: JoinHandle<()>, stop: Arc<AtomicBool> }>>,
pub xbox_lines:   Mutex<VecDeque<(String, u64)>>,  // (raw line, received_at_ms), cap 10_000
pub xbox_dropped: AtomicU64,
pub xbox_info:    Mutex<Option<FirmwareInfo>>,     // version, build_date, config flags
pub xbox_console: Mutex<Console>,                  // loaded from settings, live-switchable
pub xbox_db:      Arc<Mutex<Option<XboxPostDb>>>,
```

`FirmwareInfo` carries `version`, `build_date` and `FirmwareConfig { mirror, portrait, timestamps, colors }` (parsed from the `config` reply during connect), so the toolbar chips need no extra round-trip. `XboxPollResult` additionally returns the current `console` so the UI never renders codes decoded for a different model.

**Reader thread** (started by `xbox_connect`): reads bytes into a line buffer, splits on `\r\n`, stamps each complete line with `received_at_ms` (`SystemTime::now`) **in the reader thread** and pushes `(line, timestamp)` onto `xbox_lines`, incrementing `xbox_dropped` at cap. Stamping on arrival keeps boot-sequence order and timing meaningful even though the UI polls at 250 ms. The handle carries a stop flag so the thread can be paused and joined before any REPL command reuses the port. On serial error it stops and leaves `xbox_port` closed; the next poll reports disconnected. Mirrors `uart.rs`'s raw-line architecture.

**Commands (`commands/xbox.rs`)**

| Command | Returns |
| --- | --- |
| `xbox_list_ports()` | `Vec<XboxPortInfo { name, is_pico, description }>` |
| `xbox_connect(port)` | `FirmwareInfo`; performs handshake + version gate + config, then `post` |
| `xbox_disconnect()` | `()` |
| `xbox_poll()` | `XboxPollResult { connected, info, console, entries, dropped }` — drains `(line, ts)` pairs, strips ANSI, decodes with current DB + console model, returns decoded entries with the reader-stamped `received_at_ms` |
| `xbox_set_console_model(model)` | `()`; validates, persists in settings, affects subsequent decodes immediately |
| `xbox_send_firmware_option(option)` | `FirmwareInfo`; allow-list `ts\|rotate\|mirror\|config\|save`. Sequence: set stop flag, join reader, `\x03` + wait `>> `, send option, read reply, send `config`, parse `FirmwareConfig`, restart `post` + reader. Returns the refreshed info (incl. config). `colors` is deliberately **not** allowed (ANSI in the stream); toggles are not auto-saved — `save` is a separate explicit option. If the REPL handshake or restart fails, the port is closed and the error surfaced; buffered lines are preserved. |
| `xbox_update_db()` | `XboxDbInfo { count, updated, source }` |
| `xbox_get_db_info()` | `Option<XboxDbInfo>` |
| `xbox_search_db(query, console?)` | `Vec<SearchResult>` |
| _(log saving)_ | Reuses the existing `save_text_file` command — no duplicate write path |

Entry payload:

```rust
pub struct PostEntryPayload {
  pub received_at_ms: u64,
  pub delta_ms: Option<f64>,
  pub flavor: String,
  pub code: u64,
  pub severity: Severity,
  pub name: String,
  pub description: String,
  pub raw: String,
}
```

**Database lifecycle (`lib.rs` setup)** — cache → bundled resource (copied to cache) → background fetch on **every** startup, not only on a cache miss, so an existing cache keeps refreshing. The fetch downloads the three small files (~60 KB) unconditionally, verifies hashes, writes atomically (temp + rename) and re-parses; `meta.json`'s `updated` is displayed but not used for comparison (the bundled snapshot and upstream use different RFC 3339 offsets for the same instant, so string comparison would re-download needlessly — unconditional download is cheaper and simpler). Emit `xbox://db-status { loaded, count, source, updated }`. On fetch failure keep the loaded DB and report `source: "failed"`.

**Settings (`settings.rs`)** — remove `i2c_baud_rate`; add `xbox_console_model: Console` (serde default `XboxOnePhat`). Unknown old JSON keys are ignored by serde, so existing settings files keep working.

### Frontend

**Navigation** — `View` union: replace `'i2c'` with `'xbox'`; sidebar entry label "Xbox POST", icon `Gamepad2` (or `Usb`), shortcut `Ctrl+4`; header title; recents sanitise unknown ids to `home`.

**`stores/xbox.ts`** — `xboxConnection` via `createConnectionStore()`; `xboxPorts`, `xboxInfo`, `xboxConsoleModel`, `xboxEntries` (chronological ring buffer, cap 2 000), `xboxDropped`, `xboxDbCount`, `xboxDbLoading`.

**`components/XboxPanel.svelte`** — sections:

1. **Toolbar:** port dropdown + refresh, Connect/Disconnect, console-model dropdown, firmware info chips (version, build date, mirror/rotation/timestamps/colors), DB status + update button.
2. **Live log:** poll `xbox_poll` every 250 ms while connected; rows `HH:mm:ss.SSS  SMC: 0xE001  [FATAL_V12]  description`, severity colour (red error, amber warning, gray info), optional `+N.NNN mS`; toggles Pause, Autoscroll, Errors-only, flavour filter; Clear; "N Zeilen verworfen" banner from `dropped`.
3. **Empty state:** explains standby power / wiring requirement; no-output ≠ no error.
4. **Save log:** `plugin-dialog` save picker, content built in the frontend (header: console model, firmware, app version, timestamp; then decoded lines + raw section) and written via the existing `save_text_file` command.
5. **DB search:** query by code/name/description, console filter, results with severity badges (moved from the removed I2C panel).

**Status bar** — Xbox DB chip now reflects the POST database.

**Mock mode** — replace the `i2c_*` mock commands with `xbox_*`; simulate a port list and a canned boot sequence (`SMC: 0xe001`, `CPU: 0x14ff`, …), an info payload and a small in-memory DB so the UI and tests run without hardware. Remove the I2C tab from `MockPanel`.

**i18n** — remove `nav.i2c`, `header.i2c`, `i18n.*` keys; add an `xbox` namespace (toolbar, hints, filters, save, db, empty state) in `de` and `en`, regenerate typesafe-i18n types; missing translations must fail `tsc`.

### Removal checklist (I2C domain)

- `crates/fixplay-i2c/` (entire crate) + workspace member + `src-tauri/Cargo.toml` dependency.
- `fixplay-core`: `I2cError` variant, the `I2cDevice` trait alias (`pub use UartDevice as I2cDevice`), `AppError::I2c`, and I2C wording in `error_db` docs. `UartDevice`/`AppState`'s UART side stay.
- `src-tauri/src/commands/i2c.rs` + `commands/mod.rs` entry; state fields; `lib.rs` Xbox DB setup block.
- `src/lib/components/I2cPanel.svelte`, `src/lib/stores/i2c.ts`, `src/lib/stores/i2c.test.ts`.
- `src/lib/mock/core.ts` and `state.ts` I2C sections; `MockPanel.svelte` I2C tab; `MockPanel.test.ts` I2C cases; `mock/_shared.ts` I2C defaults.
- `src/lib/api/tauri.ts` / `types.ts` I2C commands and types; `StatusBar.svelte` I2C/Xbox wiring; `app.ts`, `Sidebar.svelte`, `Header.svelte`, `recents.ts` allowed view list, `SettingsPanel.svelte` I2C baud selector, `stores/settings.ts`, `HomePanel.svelte` and `OnboardingModal.svelte` feature cards, i18n files; `HardwareGuide.svelte` I2C variant.
- `src-tauri/resources/xbox_error_codes.json` (replaced by `resources/xbox-meta/`).
- `settings.i2c_baud_rate`.
- README, CLAUDE.md, ROADMAP sections describing the I2C domain.
- Packaging: `tauri.conf.json` bundle resources, `packaging/aur/fixplay-diagnosetool/PKGBUILD`, `.github/workflows/release.yml` (the three `xbox_error_codes.json` lines) → install `xbox-meta/*` instead.

---

## Testing

**Rust (new crate + commands)**

- `protocol`: version/config parsing; POST lines including `CPU: 0x14ff (+0.000 mS)`, `SP : 0x75 (+4252.064 mS)`, 9-digit OS code; rejection of echo/help lines; ANSI stripping; semver gate below/at/above v0.4.0 **and with a `-dev` suffix**.
- `decoder`: exact hit (only empty-bitmask rows); bitmask hit with `0xFFFF` rows proving the name is `_`-joined (CPU `0x9184` → `MEMORY_OG_2BL_…`); MSB→LSB ordering; errormask hit; console filtering (XOP row must not match XSS); unknown code fallback; OS exact lookup; severity mapping from `IsError`.
- `error_db`: CSV parsing with embedded commas and `""` escapes (fixture row), console-list parsing, meta format version, hash match/mismatch, **padded and unpadded base64url**, **path-traversal rejection** (`../x`, `/abs`, `sub/file`), 5 MB cap, `search`.
- Commands: line-buffer cap and dropped counter; poll drains exactly once; reader-stamped timestamps survive a multi-line poll; `xbox_send_firmware_option` stops/joins the reader before touching the port and restarts it afterwards (mocked port).

**Frontend**

- `stores/xbox.test.ts`: ring-buffer cap, chronological order, console persistence, connection state transitions.
- `XboxPanel.test.ts`: renders decoded rows, applies errors-only filter, connect/disconnect with mocked commands, save-log content assembly.
- Existing suite must stay green (`npm test`, `cargo test`, `cargo clippy --all-targets -D warnings`, `npm run lint`, `npm run build`).

---

## Packaging & CI

- Add `xbox-meta/` (4 files) to `bundle.resources`, generated/maintained by `scripts/fetch-xbox-meta.sh`.
- AUR PKGBUILD: install the directory into `…/resources/xbox-meta/`.
- `release.yml`: copy and install the directory instead of the single JSON.
- AUR/release gates keep working; `cargo test` and `npm test` run in CI unchanged.

## Attribution

README, About dialog and the panel's DB footer credit: data from errors.xboxresearch.com; protocol reference XboxPostcodeMonitor and PicoDurangoPOST by xboxoneresearch (MIT). The Rust implementation is independent; only the community CSV data is redistributed.

---

## Implementation order (for the plan)

1. New crate + protocol/decoder/error_db with tests.
2. Tauri state, commands, DB lifecycle; settings.
3. Remove I2C domain (backend + packaging), keeping the app compiling.
4. Frontend store/panel/nav/i18n/mock; remove I2C UI.
5. Docs + packaging/CI + full verification.

## Left to the builder

- Exact save-log header wording and whether to include the raw section by default.
- Whether the firmware-option controls (ts/rotate/mirror/save) ship in the first version or follow as a small add-on; the command contract is specified either way.
- Whether `HardwareGuide` gets a Pico↔FACET/AARDVARK wiring variant now or in a follow-up.
- Whether to bump the app version as part of this work or in a separate release commit.
