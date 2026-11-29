// @vitest-environment jsdom
import { describe, it, expect } from 'vitest';
import { get } from 'svelte/store';
import type { XboxEntry } from '$lib/api/types';
import { xboxEntries, pushXboxEntries, clearXboxEntries, XBOX_ENTRY_CAP } from './xbox';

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
