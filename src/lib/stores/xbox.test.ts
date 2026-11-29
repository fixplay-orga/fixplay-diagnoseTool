// @vitest-environment jsdom
import { describe, it, expect } from 'vitest';
import { get } from 'svelte/store';
import type { XboxConsole, XboxConsoleModel, XboxEntry } from '$lib/api/types';
import {
  xboxEntries,
  pushXboxEntries,
  clearXboxEntries,
  XBOX_ENTRY_CAP,
  consoleModelToCode,
  consoleCodeToModel,
} from './xbox';

const e = (code: number): XboxEntry => ({
  received_at_ms: code,
  delta_ms: null,
  flavor: 'SMC',
  code,
  severity: 'info',
  name: '',
  description: '',
  raw: `SMC: 0x${code.toString(16)}`,
});

describe('xbox entry store', () => {
  it('appends chronologically and caps at 2000', () => {
    clearXboxEntries();
    pushXboxEntries(Array.from({ length: XBOX_ENTRY_CAP + 10 }, (_, i) => e(i)));
    const list = get(xboxEntries);
    expect(list).toHaveLength(XBOX_ENTRY_CAP);
    expect(list[list.length - 1].code).toBe(XBOX_ENTRY_CAP + 9);
    // The oldest entries were dropped, the newest survive in order.
    expect(list[0].code).toBe(10);
  });

  it('keeps 64-bit codes intact', () => {
    clearXboxEntries();
    pushXboxEntries([e(0x10000a113)]);
    expect(get(xboxEntries)[0].code).toBe(0x10000a113);
  });

  it('clear empties the list', () => {
    pushXboxEntries([e(1)]);
    clearXboxEntries();
    expect(get(xboxEntries)).toEqual([]);
  });
});

describe('console model ↔ code mapping', () => {
  // Rust `Console` serialises snake_case; every command/DB path uses the code.
  const pairs: [XboxConsoleModel, XboxConsole][] = [
    ['xbox_one_phat', 'XOP'],
    ['xbox_one_s', 'XOS'],
    ['xbox_one_x', 'XOX'],
    ['xbox_series_s', 'XSS'],
    ['xbox_series_x', 'XSX'],
  ];

  it('maps every settings model to its console code', () => {
    for (const [model, code] of pairs) {
      expect(consoleModelToCode(model)).toBe(code);
    }
  });

  it('maps every console code back to its settings model', () => {
    for (const [model, code] of pairs) {
      expect(consoleCodeToModel(code)).toBe(model);
    }
  });

  it('falls back to Xbox One (phat) for unknown runtime values', () => {
    expect(consoleModelToCode('xbox_unknown' as XboxConsoleModel)).toBe('XOP');
    expect(consoleCodeToModel('BAD' as XboxConsole)).toBe('xbox_one_phat');
  });
});
