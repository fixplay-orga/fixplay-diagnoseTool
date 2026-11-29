export interface DeviceInfo {
  id: string;
  name: string;
  device_type: 'Ch341' | 'Uart';
}

export interface ChipId {
  manufacturer: number;
  device: number;
  description: string;
}

/** flashrom binary self-check result (queried on mount; see flash_get_binary_status). */
export interface FlashBinaryStatus {
  ok: boolean;
  reason: string | null;
  path: string;
}

export interface FlashInfo {
  chip_id: ChipId;
  size_bytes: number;
}

export interface FlashProgress {
  percent_done: number;
  percent_total: number;
}

export interface UartMessage {
  timestamp: number;
  raw: string;
}

export interface ErrlogEntry {
  error_code: number;
  timestamp: number;
  power_states: number;
  up_cause: number;
  temp_soc: number;
  raw_fields: [string, string, string, string];
}

export interface UartEntryEvent {
  entry: ErrlogEntry;
  description: string | null;
}

export interface UartPortInfo {
  name: string;
  is_bridge: boolean;
  description: string;
}

/** Severity shared by the message-style logs (flash, controller). */
export type LogLevel = 'info' | 'warn' | 'error';

/** Common fields every subsystem log entry shares, regardless of style. */
export interface LogEntry {
  id: number;
  timestamp_ms: number;
}

/**
 * A log entry that carries a free-form `message` plus a severity `level`.
 * Used by the flash and controller logs (the "human-readable status" style).
 */
export interface TextLogEntry extends LogEntry {
  message: string;
  level: LogLevel;
}

/**
 * A log entry that carries the `raw` line text plus an optional `kind` tag.
 * Used by the UART and I2C logs (the "wire output" style).
 */
export interface RawLogEntry extends LogEntry {
  raw: string;
  kind?: 'status' | 'error';
}

export interface UartLogEntry extends RawLogEntry {
  parsed?: UartEntryEvent;
}

export interface UartPollResult {
  connected: boolean;
  reconnecting: boolean;
  lines: string[];
  entries: UartEntryEvent[];
  db_count: number | null;
  /** Lines dropped at the backend buffer cap since the last poll (overflow). */
  dropped_lines: number;
}

// ───────────────────── Xbox POST monitor (PicoDurangoPOST) ─────────────────────

/** Console model used to resolve codes against the Xbox POST database. */
export type XboxConsole = 'XOP' | 'XOS' | 'XOX' | 'XSS' | 'XSX';

/**
 * Console model in the persisted settings / `settings_get` wire shape.
 * The Rust `Console` enum is `#[serde(rename_all = "snake_case")]`, so it
 * serialises as the variant name — not the database code above.
 */
export type XboxConsoleModel =
  'xbox_one_phat' | 'xbox_one_s' | 'xbox_one_x' | 'xbox_series_s' | 'xbox_series_x';

/** A serial port offered for PicoDurangoPOST connection. */
export interface XboxPortInfo {
  name: string;
  is_pico: boolean;
  description: string;
}

/** Firmware identity plus active display configuration. */
export interface XboxInfo {
  version: string;
  build_date: string;
  mirror: boolean;
  portrait: boolean;
  timestamps: boolean;
  colors: boolean;
}

/** One decoded POST code, as drained by `xbox_poll`. */
export interface XboxEntry {
  /** Wall-clock receipt time in milliseconds since the Unix epoch. */
  received_at_ms: number;
  /** Delta since the previous code, when the firmware reported one. */
  delta_ms: number | null;
  /** Firmware component token (`SMC`, `SP`, `CPU`, `OS`). */
  flavor: string;
  /** Numeric POST code (stays a JS number — 64-bit codes fit in 2^53). */
  code: number;
  severity: 'info' | 'warning' | 'error';
  /** Resolved symbolic name; empty for unknown codes. */
  name: string;
  /** Repair hint; empty for unknown codes. */
  description: string;
  /** Raw line as received from the firmware. */
  raw: string;
}

/** Everything `xbox_poll` returns in one round-trip. */
export interface XboxPollResult {
  connected: boolean;
  info: XboxInfo | null;
  /** Active console code (`XOP`, `XOS`, `XOX`, `XSS`, `XSX`). */
  console: string;
  entries: XboxEntry[];
  /** Lines dropped at the backend buffer cap since the previous poll. */
  dropped: number;
}

/** Current database metadata (`xbox_get_db_info` / `xbox_update_db`). */
export interface XboxDbInfo {
  count: number;
  updated: string | null;
  source: string;
}

/** `xbox://db-status` event payload (setup and DB updates). */
export interface XboxDbStatus {
  loaded: boolean;
  count: number | null;
  source: string;
  updated: string | null;
}

/** One database search hit. */
export interface XboxSearchResult {
  code: string;
  flavor: string;
  name: string;
  description: string;
  is_error: boolean;
}

export interface NorValidation {
  size_ok: boolean;
  header_ok: boolean;
  mbr1_ok: boolean;
  mbr2_ok: boolean;
  emc_ipl_a_ok: boolean;
  emc_ipl_b_ok: boolean;
  usb_pdc_a_ok: boolean;
  usb_pdc_b_ok: boolean;
}

export interface NvsData {
  serial: string;
  mac_address: string;
  sku: string;
  board_id: string;
  console_type: number;
  fw_version: string;
}

export interface FlashReadResult {
  dumps_match: boolean;
  validation: NorValidation;
  nvs: NvsData | null;
  archive_path: string;
}

export interface FlashProgressEvent {
  phase: 'read1' | 'read2' | 'write' | 'verify';
  percent: number;
}

export interface FlashStatusEvent {
  message: string;
  level: 'info' | 'warn' | 'error';
}

/** Flash log entries use the shared message+level style. */
export type FlashLogEntry = TextLogEntry;

export interface DumpEntry {
  bin_path: string;
  timestamp: number;
  size_bytes: number;
  validation_ok: boolean;
  fw_version: string | null;
  serial: string;
}

export interface SerialArchive {
  serial: string;
  dumps: DumpEntry[];
}

export interface ErrorSearchResult {
  code: number;
  description: string;
  category: string;
}

export interface FlashPreviewResult {
  path: string;
  size_bytes: number;
  validation: NorValidation;
  nvs: NvsData | null;
}

/** Free / total disk space (bytes) for the volume holding the dump archive. */
export interface DiskSpace {
  free_bytes: number;
  total_bytes: number;
}

export interface AppSettings {
  flashrom_path: string | null;
  archive_dir: string | null;
  baud_rate: number;
  auto_reconnect: boolean;
  tablet_mode: boolean;
  /** Console model used to resolve Xbox POST codes against the error DB. */
  xbox_console_model: XboxConsoleModel;
}

/** How the running app was installed — decides self-update vs. package manager. */
export interface UpdateChannel {
  managed: boolean;
  hint: string;
}
