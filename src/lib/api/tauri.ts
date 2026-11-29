import { invoke } from '@tauri-apps/api/core';
import type {
  FlashReadResult,
  ChipId,
  FlashBinaryStatus,
  SerialArchive,
  ErrorSearchResult,
  FlashPreviewResult,
  DiskSpace,
  AppSettings,
  UartPortInfo,
  UartPollResult,
  XboxPortInfo,
  XboxInfo,
  XboxPollResult,
  XboxDbInfo,
  XboxSearchResult,
  XboxConsole,
  UpdateChannel,
} from './types';

export const uartListPorts = (): Promise<UartPortInfo[]> =>
  invoke<UartPortInfo[]>('uart_list_ports');
export const uartConnect = (port: string): Promise<void> => invoke<void>('uart_connect', { port });
export const uartDisconnect = (): Promise<void> => invoke<void>('uart_disconnect');
export const uartSendErrlog = (): Promise<void> => invoke<void>('uart_send_errlog');
export const uartSendVersion = (): Promise<void> => invoke<void>('uart_send_version');
export const uartSendRaw = (line: string, lineEnding: string): Promise<void> =>
  invoke<void>('uart_send_raw', { line, lineEnding });
export const uartClearErrlog = (): Promise<void> => invoke<void>('uart_clear_errlog');
export const uartSetAutoPoll = (enabled: boolean): Promise<void> =>
  invoke<void>('uart_set_auto_poll', { enabled });
export const uartSetAutoReconnect = (enabled: boolean): Promise<void> =>
  invoke<void>('uart_set_auto_reconnect', { enabled });
export const uartUpdateDb = (): Promise<number> => invoke<number>('uart_update_error_db');

export const uartGetDbInfo = () => invoke<number | null>('uart_get_db_info');
export const uartPoll = (): Promise<UartPollResult> => invoke<UartPollResult>('uart_poll');
export const uartLoopbackTest = (): Promise<boolean> => invoke<boolean>('uart_loopback_test');
export const uartSearchErrorDb = (query: string) =>
  invoke<ErrorSearchResult[]>('uart_search_error_db', { query });

export const flashListProgrammers = () => invoke<string[]>('flash_list_programmers');
export const flashGetBinaryStatus = (): Promise<FlashBinaryStatus> =>
  invoke<FlashBinaryStatus>('flash_get_binary_status');
export const flashRead = (programmer: string) =>
  invoke<FlashReadResult>('flash_read', { programmer });
export const flashReadId = (programmer: string): Promise<ChipId> =>
  invoke<ChipId>('flash_read_id', { programmer });
// allow_invalid: only true when the operator explicitly confirmed the
// dangerous write — the backend re-validates and refuses otherwise.
export const flashWrite = (
  path: string,
  programmer: string,
  verify: boolean,
  allowInvalid = false
): Promise<void> => invoke<void>('flash_write', { path, programmer, verify, allowInvalid });
export const openPath = (path: string) => invoke<void>('open_path', { path });
export const saveTextFile = (path: string, content: string) =>
  invoke<void>('save_text_file', { path, content });
export const flashValidateFile = (path: string) =>
  invoke<FlashPreviewResult>('flash_validate_file', { path });

export const flashFreeDiskSpace = (): Promise<DiskSpace> =>
  invoke<DiskSpace>('flash_free_disk_space');

export const archiveListDumps = () => invoke<SerialArchive[]>('archive_list_dumps');
export const archiveDeleteDump = (binPath: string) =>
  invoke<void>('archive_delete_dump', { binPath });

export const settingsGet = () => invoke<AppSettings>('settings_get');
export const settingsSave = (settings: AppSettings) => invoke<void>('settings_save', { settings });
export const appDataDirPath = () => invoke<string>('app_data_dir_path');

// ───────────────────── Xbox POST monitor (PicoDurangoPOST) ─────────────────────
// The Pico enumerates as a USB CDC serial device; the backend buffers raw POST
// lines and `xbox_poll` drains + decodes them with the current DB and console.
// Background threads never emit data events — only `xbox://db-status` is sent.

export const xboxListPorts = (): Promise<XboxPortInfo[]> =>
  invoke<XboxPortInfo[]>('xbox_list_ports');
export const xboxConnect = (port: string): Promise<XboxInfo> =>
  invoke<XboxInfo>('xbox_connect', { port });
export const xboxDisconnect = (): Promise<void> => invoke<void>('xbox_disconnect');
export const xboxPoll = (): Promise<XboxPollResult> => invoke<XboxPollResult>('xbox_poll');
export const xboxSetConsoleModel = (model: XboxConsole): Promise<void> =>
  invoke<void>('xbox_set_console_model', { model });
export const xboxSendFirmwareOption = (option: string): Promise<XboxInfo> =>
  invoke<XboxInfo>('xbox_send_firmware_option', { option });
export const xboxUpdateDb = (): Promise<XboxDbInfo> => invoke<XboxDbInfo>('xbox_update_db');
export const xboxGetDbInfo = (): Promise<XboxDbInfo | null> =>
  invoke<XboxDbInfo | null>('xbox_get_db_info');
export const xboxSearchDb = (query: string, console?: XboxConsole): Promise<XboxSearchResult[]> =>
  invoke<XboxSearchResult[]>('xbox_search_db', { query, console });

// ───────────────────────── App / Updater ─────────────────────────
// `checkForUpdates` / `relaunchApp` use the Tauri updater + process plugins
// directly (not custom commands). `getUpdateChannel` / `appVersion` are custom
// commands that tell the frontend whether to self-update or defer to pacman.

export const getUpdateChannel = (): Promise<UpdateChannel> =>
  invoke<UpdateChannel>('get_update_channel');
export const appVersion = (): Promise<string> => invoke<string>('app_version');
