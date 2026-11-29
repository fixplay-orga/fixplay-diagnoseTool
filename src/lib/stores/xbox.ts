import { writable } from 'svelte/store';
import type {
  XboxConsole,
  XboxConsoleModel,
  XboxDbInfo,
  XboxEntry,
  XboxInfo,
  XboxPortInfo,
} from '$lib/api/types';
import { createConnectionStore } from './connection';

/** Connection + reconnecting views backed by one unified status store. */
const _xboxConnection = createConnectionStore();
export const xboxConnected = _xboxConnection.connected;
export const xboxReconnecting = _xboxConnection.reconnecting;
/** Unified Xbox connection status (coarse lifecycle + booleans). */
export const xboxConnection = _xboxConnection.status;

/** Serial ports offered for PicoDurangoPOST. */
export const xboxPorts = writable<XboxPortInfo[]>([]);

/** Firmware identity + display config of the connected Pico. */
export const xboxInfo = writable<XboxInfo | null>(null);

/** Console model used to decode POST codes (persisted backend-side). */
export const xboxConsole = writable<XboxConsole>('XOP');

/** Decoded POST entries, chronological (oldest first), capped at the last 2000. */
export const xboxEntries = writable<XboxEntry[]>([]);

/** Raw lines dropped at the backend buffer cap since the last poll. */
export const xboxDropped = writable<number>(0);

/** Xbox POST error-DB metadata. */
export const xboxDbInfo = writable<XboxDbInfo | null>(null);

/** True while a database download/install is in flight. */
export const xboxDbLoading = writable<boolean>(false);

/** Maximum retained decoded entries (the panel shows a live tail of this). */
export const XBOX_ENTRY_CAP = 2000;

/**
 * Append decoded entries chronologically, keeping only the last
 * {@link XBOX_ENTRY_CAP}. Entries arrive oldest-first from a poll, so the
 * combined list stays chronological (newest at the end).
 */
export function pushXboxEntries(entries: XboxEntry[]): void {
  if (entries.length === 0) return;
  xboxEntries.update((list) => [...list, ...entries].slice(-XBOX_ENTRY_CAP));
}

/** Reset the decoded entry list (panel "Clear" / new session). */
export function clearXboxEntries(): void {
  xboxEntries.set([]);
}

/**
 * Wire model (persisted `settings.json` / `settings_get` value) → database code.
 *
 * The Rust `Console` enum serialises snake_case (`xbox_one_phat`, …), while the
 * POST commands and the error DB speak the short code (`XOP`, …). Unknown
 * runtime values fall back to `XOP` so a stale/corrupt setting can never leave
 * the console select blank.
 */
const MODEL_TO_CODE: Record<XboxConsoleModel, XboxConsole> = {
  xbox_one_phat: 'XOP',
  xbox_one_s: 'XOS',
  xbox_one_x: 'XOX',
  xbox_series_s: 'XSS',
  xbox_series_x: 'XSX',
};

const CODE_TO_MODEL: Record<XboxConsole, XboxConsoleModel> = {
  XOP: 'xbox_one_phat',
  XOS: 'xbox_one_s',
  XOX: 'xbox_one_x',
  XSS: 'xbox_series_s',
  XSX: 'xbox_series_x',
};

/**
 * Map the settings wire value to the command/database console code.
 * Unknown values fall back to `XOP` (documented in {@link MODEL_TO_CODE}).
 */
export function consoleModelToCode(model: XboxConsoleModel): XboxConsole {
  return MODEL_TO_CODE[model] ?? 'XOP';
}

/**
 * Map a command/database console code to the settings wire value.
 * Unknown values fall back to `xbox_one_phat` (Xbox One, the backend default).
 */
export function consoleCodeToModel(code: XboxConsole): XboxConsoleModel {
  return CODE_TO_MODEL[code] ?? 'xbox_one_phat';
}
