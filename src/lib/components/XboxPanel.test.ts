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
  xboxConnected,
  xboxInfo,
  xboxDropped,
  xboxDbInfo,
} from '$lib/stores/xbox';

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
