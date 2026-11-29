// @vitest-environment jsdom
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/svelte';
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { get } from 'svelte/store';
import XboxPanel from './XboxPanel.svelte';
import { initI18n } from '$lib/i18n/init';
import { invoke as mockInvoke } from '$lib/mock/core';
import { mockState, resetMockState } from '$lib/mock/state';
import {
  clearXboxEntries,
  pushXboxEntries,
  xboxConnected,
  xboxInfo,
  xboxDropped,
  xboxDbInfo,
} from '$lib/stores/xbox';
import type { XboxEntry } from '$lib/api/types';

// The panel drives the real mock layer (never vi.mock('@tauri-apps/api')). Vitest
// has no MOCK alias for @tauri-apps/api, so a `window.__TAURI_INTERNALS__` shim
// routes the real invoke() through the mock handlers — the documented pattern
// (see ControllerPanel.test.ts). The save dialog is answered locally with a
// fake path so `save_text_file` records the assembled log in
// mockState.lastSavedText.

// Number of `xbox_poll` invocations routed through the shim — used by the
// mount-resume test to prove the 250 ms loop runs (and stops) on demand.
let pollCalls = 0;

function shimTauri(): void {
  (window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
    invoke: (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'xbox_poll') pollCalls++;
      if (cmd === 'plugin:dialog|save') return Promise.resolve('/mock/xbox-log.txt');
      return mockInvoke(cmd, args);
    },
  };
}

beforeEach(() => {
  initI18n();
  pollCalls = 0;
  shimTauri();
  resetMockState();
  clearXboxEntries();
  xboxConnected.set(false);
  xboxInfo.set(null);
  xboxDropped.set(0);
  xboxDbInfo.set(null);
  document.body.innerHTML = '';
});

afterEach(() => {
  // Unmount so the 250 ms poll interval is cleared via onDestroy.
  cleanup();
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

async function connectPanel(): Promise<HTMLButtonElement> {
  render(XboxPanel);
  const button = screen.getByRole('button', { name: /Verbinden/ }) as HTMLButtonElement;
  // onMount lists ports asynchronously; the button is disabled until one is
  // selected. Wait for that before clicking.
  await waitFor(() => expect(button).toBeEnabled());
  await fireEvent.click(button);
  return button;
}

describe('XboxPanel', () => {
  it('renders decoded entries after connect', async () => {
    await connectPanel();
    await waitFor(() => expect(screen.getByText(/FATAL_V12/)).toBeInTheDocument());
    expect(screen.getByText(/SMC: 0xE001/)).toBeInTheDocument();
  });

  it('errors-only hides non-error rows', async () => {
    await connectPanel();
    await waitFor(() => expect(screen.getByText(/SMC_POWER_ON/)).toBeInTheDocument());

    const toggle = screen.getByRole('checkbox', { name: 'Nur Fehler' });
    await fireEvent.click(toggle);

    await waitFor(() => expect(screen.queryByText(/SMC_POWER_ON/)).toBeNull());
    // The warning row is hidden too, but the actual error stays visible.
    expect(screen.queryByText(/OS_ENET_LINK/)).toBeNull();
    expect(screen.getByText(/FATAL_V12/)).toBeInTheDocument();
  });

  it('shows the standby/wiring empty state before any code arrives', () => {
    render(XboxPanel);
    expect(screen.getByText(/Standby-Strom/)).toBeInTheDocument();
  });

  it('resumes the 250 ms poll on mount while connected and stops on unmount', async () => {
    vi.useFakeTimers();
    try {
      // The mock cannot be "already connected" through xbox_connect without its
      // 120 ms delay, so set the mock connection state directly (what
      // xbox_poll reports as connected) plus the shared store that survives
      // panel switches.
      mockState.update((s) => ({ ...s, xbox: { ...s.xbox, connected: true } }));
      xboxConnected.set(true);

      render(XboxPanel);

      // Mount must drain once immediately to catch up on buffered lines.
      await vi.advanceTimersByTimeAsync(0);
      expect(pollCalls).toBeGreaterThanOrEqual(1);

      // …and resume the 250 ms interval.
      await vi.advanceTimersByTimeAsync(250);
      const afterTick = pollCalls;
      expect(afterTick).toBeGreaterThanOrEqual(2);

      // Unmount clears the interval — no further polls.
      cleanup();
      await vi.advanceTimersByTimeAsync(1000);
      expect(pollCalls).toBe(afterTick);
    } finally {
      vi.useRealTimers();
    }
  });

  it('renders duplicate DB search rows without throwing (C2)', async () => {
    render(XboxPanel);
    const input = screen.getByRole('textbox', { name: 'Suche' });
    await fireEvent.input(input, { target: { value: '0xE001' } });

    // The mock DB defines SMC 0xE001 for XOP and XOS; a keyed each would throw
    // each_key_duplicate here.
    await waitFor(() => expect(screen.getAllByText('0xE001')).toHaveLength(2));
  });

  it('renders log entries with identical timestamps and codes without throwing (C2)', () => {
    const entry: XboxEntry = {
      received_at_ms: 1_700_000_000_000,
      delta_ms: null,
      flavor: 'SMC',
      code: 0xe001,
      severity: 'error',
      name: 'FATAL_V12',
      description: 'duplicate row',
      raw: 'SMC: 0xe001',
    };
    pushXboxEntries([entry, { ...entry }]);

    render(XboxPanel);
    expect(screen.getAllByText(/SMC: 0xE001/)).toHaveLength(2);
  });

  it('renders firmware delta milliseconds verbatim in the log and saved file (I2)', async () => {
    pushXboxEntries([
      {
        received_at_ms: 1_700_000_000_000,
        delta_ms: 4252.064,
        flavor: 'SP',
        code: 0x75,
        severity: 'info',
        name: '',
        description: '',
        raw: 'SP : 0x75 (+4252.064 mS)',
      },
    ]);

    render(XboxPanel);
    await waitFor(() => expect(screen.getByText(/\+4252\.064 mS/)).toBeInTheDocument());

    await fireEvent.click(screen.getByRole('button', { name: 'Speichern' }));
    await waitFor(() => expect(get(mockState).lastSavedText).toContain('+4252.064 mS'));
    // The old bug divided by 1000 and rendered `+4.3 mS`.
    expect(get(mockState).lastSavedText).not.toContain('+4.3 mS');
  });

  it('keeps the session and polling alive through a firmware-option pause (I1)', async () => {
    const connectButton = await connectPanel();
    await waitFor(() => expect(screen.getByText(/FATAL_V12/)).toBeInTheDocument());
    expect(get(xboxConnected)).toBe(true);

    const ticksBefore = pollCalls;
    await fireEvent.click(screen.getByRole('button', { name: /Mirror/ }));

    // The mock reports connected:false for the whole REPL round-trip (~400 ms).
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(get(xboxConnected)).toBe(true);
    expect(pollCalls).toBeGreaterThan(ticksBefore);
    expect(screen.getByRole('button', { name: /Mirror/ })).toBeDisabled();

    await waitFor(() => expect(get(xboxInfo)?.mirror).toBe(true), { timeout: 2000 });

    // Polling continues after the pause and the connection is still up.
    const ticksAfterToggle = pollCalls;
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(pollCalls).toBeGreaterThan(ticksAfterToggle);
    expect(get(xboxConnected)).toBe(true);
    expect(connectButton).toBeEnabled();
  });

  it('assembles a save-log payload with header and decoded lines', async () => {
    await connectPanel();
    await waitFor(() => expect(screen.getByText(/FATAL_V12/)).toBeInTheDocument());

    await fireEvent.click(screen.getByRole('button', { name: 'Speichern' }));

    await waitFor(() => expect(get(mockState).lastSavedText).toContain('SMC: 0xE001'));
    const saved = get(mockState).lastSavedText;
    expect(saved).toContain('Konsole:');
    expect(saved).toContain('Firmware:');
    expect(saved).toContain('App-Version:');
    expect(saved).toContain('Zeitstempel:');
    expect(saved).toContain('--- Rohzeilen ---');
  });
});
