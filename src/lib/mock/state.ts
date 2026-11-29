// Reactive, runtime-editable backing store for the browser mock layer.
//
// In MOCK mode the `@tauri-apps/api/core` alias points at `./core.ts`, whose
// handlers read every fake value from this store instead of from hardcoded
// literals. The MockPanel component binds inputs to the same store, so editing
// a field in the hosted web preview changes what the next `invoke()` returns —
// no source edits, no restart.
//
// The store persists to localStorage so preview tweaks survive reloads.
// This module is bundled in both builds, but it is only *read* in MOCK mode
// (the real Tauri backend never imports it); the MockPanel is guarded by
// `__MOCK_MODE__` and tree-shaken out of the desktop build.

import { writable, get } from 'svelte/store';
import type {
  DeviceInfo,
  NvsData,
  NorValidation,
  SerialArchive,
  UartPortInfo,
  UartEntryEvent,
  ErrorSearchResult,
  XboxPortInfo,
  XboxInfo,
  XboxEntry,
} from '$lib/api/types';
import type { HidDeviceInfo } from '$lib/controllers/tauri-hid-device';

export interface MockFlashState {
  devices: DeviceInfo[];
  programmers: string[];
  nvs: NvsData;
  validation: NorValidation;
  dumps_match: boolean;
  /** Delay per 10% progress step for the read1/read2 sequence. */
  read_step_ms: number;
  /** Delay per 10% progress step for the write sequence. */
  write_step_ms: number;
  /** Delay per 10% progress step for the verify sequence. */
  verify_step_ms: number;
  archive: SerialArchive[];
}

export interface MockUartState {
  ports: UartPortInfo[];
  connected: boolean;
  reconnecting: boolean;
  /** Error-DB entry count, or null if "no DB". */
  db_count: number | null;
  lines: string[];
  entries: UartEntryEvent[];
  search_results: ErrorSearchResult[];
  loopback_ok: boolean;
}

export interface MockControllerInput {
  /** Stick axes, normalized -1..+1. */
  lx: number;
  ly: number;
  rx: number;
  ry: number;
  /** Analog triggers 0..255. */
  l2: number;
  r2: number;
  /** Pressed digital buttons (keys match DS5_BUTTON_MAP names). */
  buttons: Record<string, boolean>;
  /** Battery 0..100. */
  battery: number;
  charging: boolean;
  /** Simulated touchpad touch points (0..1, up to 2). {active,x,y} with x in
   * 0..1919 and y in 0..1079 raw pad coords (pad is 1920×1080, #125) — written
   * into the DS5 input report at touchpad offset 32 so the touchpad gesture
   * visualizer (#57) can be exercised in a browser. */
  touchPoints: { active: boolean; x: number; y: number }[];
}

export interface MockHidState {
  devices: HidDeviceInfo[];
  connected: boolean;
  /**
   * Transport the mock simulates for generated input frames (#123). `'usb'`
   * delivers report id 1 with a 64-byte body; `'bt'` delivers report id 0x31
   * with a 77-byte CRC-framed payload (seq in the top 6 bits of byte 0).
   * `hid_connect` re-derives this from the product id (BT pid 0x0df2), the
   * MockPanel can override it.
   */
  simulateTransport: 'usb' | 'bt';
  /**
   * Armed HID transport-error injections (#123, #126 hardware-validation
   * rehearsal). Members of `HID_ERROR_INJECTABLE`; while an entry is present
   * the corresponding hid operation (write/connect/read) rejects with a
   * Tauri-style string error. Array (not Set) so the state stays
   * JSON-serializable for the localStorage persistence.
   */
  injectErrors: HidErrorInjectable[];
  /** Simulated controller input — the mock hid_poll builds a DS5 input report
   * from this so the visualizer + testers can be exercised in a browser with no
   * hardware. Driven by the MockPanel "Controller" tab. */
  input: MockControllerInput;
}

export interface MockXboxState {
  ports: XboxPortInfo[];
  connected: boolean;
  /** Firmware identity returned by `xbox_connect` / `xbox_poll`. */
  info: XboxInfo | null;
  /** Seeded POST entries — `xbox_poll` drains them once, then returns empty. */
  entries: XboxEntry[];
  /** Xbox POST error-DB entry count. */
  db_count: number;
  /** Database provenance reported by `xbox_get_db_info` (`bundled`/`fetched`). */
  db_source: string;
  /** Upstream `updated` timestamp reported by `xbox_get_db_info`. */
  db_updated: string | null;
}

export interface MockState {
  flash: MockFlashState;
  uart: MockUartState;
  hid: MockHidState;
  xbox: MockXboxState;
  /** Content of the last `save_text_file` call (asserted by the save-log test). */
  lastSavedText: string;
  /**
   * Error injection: map a command name → error message. When an entry exists,
   * `invoke(cmd)` rejects with that message instead of running the handler, so
   * the UI's error paths (toast/log/red banner) can be exercised in the
   * hosted preview without real hardware failing. An empty string clears it.
   * Only the keys listed in `ERROR_INJECTABLE` are honored.
   */
  errors: Record<string, string>;
}

/** Commands the MockPanel is allowed to inject errors for. */
export const ERROR_INJECTABLE: string[] = [
  'flash_read',
  'flash_write',
  'flash_read_id',
  'uart_connect',
  'xbox_connect',
  'hid_connect',
  'uart_update_error_db',
  'xbox_update_db',
];

/**
 * HID transport operations the mock layer can inject failures for (#123, #126
 * hardware-validation rehearsal). While armed, the corresponding mock handler
 * rejects with a Tauri-style string error:
 *
 *   - `hid-write`  → `hid_send_output_report` and `hid_send_feature_report`
 *   - `hid-connect`→ `hid_connect`
 *   - `hid-read`   → `hid_poll`
 *
 * (Name deliberately differs from the brief's `ERROR_INJECTABLE` sketch — that
 * name is already taken by the command-level injection list above, #72, and
 * existing exports are never renamed.)
 */
export const HID_ERROR_INJECTABLE = ['hid-write', 'hid-connect', 'hid-read'] as const;
export type HidErrorInjectable = (typeof HID_ERROR_INJECTABLE)[number];

/**
 * Runtime protocol-mirroring state (#123) — written by the mock hid handlers,
 * read by tests to assert what the protocol layer actually sent. Kept out of
 * the persisted `mockState` store on purpose: output reports and polls fire at
 * high frequency, and a store write per frame would spam the localStorage
 * persistence subscription.
 */
export const mockHidRuntime: {
  /** Last output-report frame exactly as `hid_send_output_report` received it
   * (report-id byte at index 0 — TauriHIDDevice.sendReport prepends it). */
  lastOutputReport: number[] | null;
  /** Lightbar RGB mirrored from the last accepted output report: USB frame
   * offsets 45-47 (common 44-46 after the id byte) or BT offsets 47-49. */
  mirroredLightbar: [number, number, number];
  /** Cyclic Bluetooth input sequence counter (mod 64, top 6 bits of byte 0). */
  btInputSeq: number;
  /** HID write diagnostics counters (#124), reported by the mock
   * `hid_diagnostics` handler. They increment per output report (60 fps in a
   * live mock session), so they live here — not in the persisted store — for
   * the same reason as the mirror state above. `lastWriteError` mirrors the
   * Rust `last_write_error` (null until a write fails, e.g. an armed
   * `hid-write` injection). */
  writeCount: number;
  writeErrors: number;
  lastWriteError: string | null;
} = {
  lastOutputReport: null,
  mirroredLightbar: [0, 0, 0],
  btInputSeq: 0,
  writeCount: 0,
  writeErrors: 0,
  lastWriteError: null,
};

/**
 * Canned DS5 feature replies (#123): report id → staged reply buffer. The
 * mock `hid_send_feature_report` fills this from the real DS5 reply rules, and
 * `hid_receive_feature_report` reads it (replies are deliberately never
 * deleted — repeated receives return the same staged buffer, idempotent by
 * design, mirroring a device feature report that stays readable). Cleared by
 * `resetMockState()`.
 */
export const mockFeatureReplies = new Map<number, number[]>();

const STORAGE_KEY = 'fixplay-mock-state';

const defaultValidation: NorValidation = {
  size_ok: true,
  header_ok: true,
  mbr1_ok: true,
  mbr2_ok: true,
  emc_ipl_a_ok: true,
  emc_ipl_b_ok: true,
  usb_pdc_a_ok: true,
  usb_pdc_b_ok: true,
};

function defaultNvs(): NvsData {
  return {
    serial: 'SN9X-MOCK-0001',
    mac_address: 'A4:B5:C6:D7:E8:F9',
    sku: 'CFI-1000',
    board_id: 'MOCK-BOARD-001',
    console_type: 1,
    fw_version: '21.01.04.00',
  };
}

function defaultArchive(): SerialArchive[] {
  return [
    {
      serial: 'SN9X-MOCK-0001',
      dumps: [
        {
          bin_path: '/mock/archive/SN9X-MOCK-0001/2026-07-01_read.bin',
          timestamp: Date.now(),
          size_bytes: 2 * 1024 * 1024,
          validation_ok: true,
          fw_version: '21.01.04.00',
          serial: 'SN9X-MOCK-0001',
        },
      ],
    },
  ];
}

function defaultUartEntries(): UartEntryEvent[] {
  return [
    {
      entry: {
        error_code: 0xe0000001,
        timestamp: Date.now(),
        power_states: 1,
        up_cause: 1,
        temp_soc: 45,
        raw_fields: ['E0000001', '0001', '0001', '0031'],
      },
      description: 'Beispiel-Fehlereintrag (Mock)',
    },
  ];
}

/** Mock PicoDurangoPOST firmware identity. */
export function defaultXboxInfo(): XboxInfo {
  return {
    version: 'PicoDurangoPOST 1.4.2 (Mock)',
    build_date: '2026-11-20',
    mirror: false,
    portrait: false,
    timestamps: true,
    colors: true,
  };
}

/**
 * Six canned decoded POST entries for `xbox_connect` to seed. The Task 9 panel
 * tests assert on `SMC: 0xE001` (FATAL_V12) and `OS: 0x10000a113`
 * (OS_ENET_INIT), so those two names/codes must stay stable.
 */
export function defaultXboxEntries(): XboxEntry[] {
  const now = Date.now();
  const entry = (
    offset: number,
    flavor: string,
    code: number,
    severity: XboxEntry['severity'],
    name: string,
    description: string
  ): XboxEntry => ({
    received_at_ms: now + offset,
    delta_ms: offset === 0 ? null : offset,
    flavor,
    code,
    severity,
    name,
    description,
    raw: `${flavor}: 0x${code.toString(16).toUpperCase()}`,
  });
  return [
    entry(0, 'SMC', 0x0001, 'info', 'SMC_POWER_ON', 'Spannungsversorgung stabil (Mock)'),
    entry(120, 'SP', 0x0002, 'info', 'SP_BOOT', 'Southbridge startet (Mock)'),
    entry(240, 'CPU', 0x0003, 'info', 'CPU_INIT', 'CPU-Initialisierung läuft (Mock)'),
    entry(360, 'SMC', 0xe001, 'error', 'FATAL_V12', '12-V-Schiene fehlt oder bricht ein (Mock)'),
    entry(
      480,
      'OS',
      0x10000a113,
      'error',
      'OS_ENET_INIT',
      'Ethernet-Controller initialisiert nicht (Mock)'
    ),
    entry(600, 'OS', 0x10000a114, 'warning', 'OS_ENET_LINK', 'Kein Link am Ethernet-Port (Mock)'),
  ];
}

function defaultHidDevices(): HidDeviceInfo[] {
  return [
    {
      vendor_id: 0x054c,
      product_id: 0x0ce6,
      manufacturer: 'Sony Interactive Entertainment',
      product: 'DualSense Wireless Controller',
      serial_number: null,
      usage_page: 1,
      usage: 5,
      path: '/dev/hidraw4',
    },
  ];
}

/**
 * Next free mock HID device path: scan the live device list for
 * `/dev/hidraw<N>` paths and return max(N) + 1 (floor 4 — the kernel's first
 * DualSense hidraw, matching defaultHidDevices). Scanning the live paths —
 * not a stored counter — keeps the result monotonic against removals: after
 * [hidraw4, hidraw5] minus hidraw4, a length-based formula would re-emit
 * hidraw5 and collide with the surviving device. Non-hidraw paths are
 * ignored. Pure so it tests without the store.
 */
export function nextMockHidPath(devices: HidDeviceInfo[]): string {
  let max = 4;
  for (const d of devices) {
    const m = /^\/dev\/hidraw(\d+)$/.exec(d.path);
    if (m) max = Math.max(max, Number(m[1]));
  }
  return `/dev/hidraw${max + 1}`;
}

export const DEFAULT_MOCK_STATE: MockState = {
  flash: {
    devices: [
      { id: 'ch341a-0', name: 'CH341A Programmer #0', device_type: 'Ch341' },
      { id: 'ch341a-1', name: 'CH341A Programmer #1', device_type: 'Ch341' },
    ],
    programmers: ['ch341a_spi', 'dummy', 'ft2232_spi'],
    nvs: defaultNvs(),
    validation: { ...defaultValidation },
    dumps_match: true,
    read_step_ms: 60,
    write_step_ms: 60,
    verify_step_ms: 40,
    archive: defaultArchive(),
  },
  uart: {
    ports: [
      { name: '/dev/ttyUSB0', is_bridge: true, description: 'CP2105 UART Bridge (Mock)' },
      { name: '/dev/ttyUSB1', is_bridge: false, description: 'FTDI FT232R (Mock)' },
    ],
    connected: true,
    reconnecting: false,
    db_count: 1280,
    lines: ['> errlog read', 'E0000001 0001 0001 0031', '> version', '21.01.04.00'],
    entries: defaultUartEntries(),
    search_results: [
      { code: 0xe0000001, description: 'Mock-Treffer für "{query}"', category: 'generic' },
    ],
    loopback_ok: true,
  },
  hid: {
    devices: defaultHidDevices(),
    connected: true,
    simulateTransport: 'usb',
    injectErrors: [],
    input: {
      lx: 0,
      ly: 0,
      rx: 0,
      ry: 0,
      l2: 0,
      r2: 0,
      buttons: {},
      battery: 75,
      charging: false,
      touchPoints: [
        { active: false, x: 0, y: 0 },
        { active: false, x: 0, y: 0 },
      ],
    },
  },
  xbox: {
    ports: [
      {
        name: '/dev/ttyACM0',
        is_pico: true,
        description: 'PicoDurangoPOST (Mock)',
      },
      { name: '/dev/ttyUSB0', is_pico: false, description: 'USB-Seriell-Adapter (Mock)' },
    ],
    connected: false,
    info: null,
    entries: [],
    db_count: 960,
    db_source: 'bundled',
    db_updated: '2026-11-20',
  },
  lastSavedText: '',
  errors: {},
};

function clone(state: MockState): MockState {
  return JSON.parse(JSON.stringify(state)) as MockState;
}

/** Deep-ish merge of saved state over defaults so new fields stay populated. */
function load(): MockState {
  const base = clone(DEFAULT_MOCK_STATE);
  if (typeof localStorage === 'undefined') return base;
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return base;
    const saved = JSON.parse(raw) as Partial<MockState>;
    if (saved.flash) {
      Object.assign(base.flash, saved.flash);
      if (saved.flash.nvs) Object.assign(base.flash.nvs, saved.flash.nvs);
      if (saved.flash.validation) Object.assign(base.flash.validation, saved.flash.validation);
    }
    if (saved.uart) Object.assign(base.uart, saved.uart);
    if (saved.hid) Object.assign(base.hid, saved.hid);
    if (saved.xbox) Object.assign(base.xbox, saved.xbox);
  } catch {
    // Corrupt entry — fall back to defaults.
  }
  return base;
}

export const mockState = writable<MockState>(load());

// Persist on every change (browser only).
mockState.subscribe((v) => {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(v));
  } catch {
    // Quota / private mode — ignore; the store still works in-memory.
  }
});

/** Reset every mock value back to the shipped defaults and clear saved state. */
export function resetMockState(): void {
  if (typeof localStorage !== 'undefined') {
    try {
      localStorage.removeItem(STORAGE_KEY);
    } catch {
      /* ignore */
    }
  }
  mockState.set(clone(DEFAULT_MOCK_STATE));
  // Runtime protocol state is not part of the persisted store — clear it here.
  mockHidRuntime.lastOutputReport = null;
  mockHidRuntime.mirroredLightbar = [0, 0, 0];
  mockHidRuntime.btInputSeq = 0;
  mockHidRuntime.writeCount = 0;
  mockHidRuntime.writeErrors = 0;
  mockHidRuntime.lastWriteError = null;
  mockFeatureReplies.clear();
}

/** Convenience for the mock core handlers: read the current state once. */
export function getMockState(): MockState {
  return get(mockState);
}
