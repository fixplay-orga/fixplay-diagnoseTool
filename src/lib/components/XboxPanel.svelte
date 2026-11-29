<script lang="ts">
  // Xbox POST monitor — live decoded POST codes from a PicoDurangoPOST Pico.
  //
  // The backend buffers raw firmware lines; `xbox_poll` drains and decodes
  // them. Polling only runs while connected (250 ms) and every poll appends to
  // the shared store, so switching panels keeps the log alive. Pause freezes
  // the rendered list (polling may continue in the background); Autoscroll,
  // "Errors only" and the flavour filter are pure view concerns.
  import { onMount, onDestroy } from 'svelte';
  import { get } from 'svelte/store';
  import LL from '$lib/i18n/i18n-svelte';
  import { save as saveDialog } from '@tauri-apps/plugin-dialog';
  import {
    xboxListPorts,
    xboxConnect,
    xboxDisconnect,
    xboxPoll,
    xboxSetConsoleModel,
    xboxSendFirmwareOption,
    xboxUpdateDb,
    xboxGetDbInfo,
    xboxSearchDb,
    saveTextFile,
    settingsGet,
    settingsSave,
  } from '$lib/api/tauri';
  import {
    xboxConnected,
    xboxPorts,
    xboxInfo,
    xboxEntries,
    xboxDropped,
    xboxDbInfo,
    xboxDbLoading,
    pushXboxEntries,
    clearXboxEntries,
    consoleModelToCode,
    consoleCodeToModel,
  } from '$lib/stores/xbox';
  import { appSettings } from '$lib/stores/settings';
  import { currentVersion } from '$lib/stores/updater';
  import type { XboxConsole, XboxEntry, XboxSearchResult } from '$lib/api/types';
  import type { TranslationFunctions } from '$lib/i18n/i18n-types';
  import type { LocalizedString } from 'typesafe-i18n';

  const CONSOLES: XboxConsole[] = ['XOP', 'XOS', 'XOX', 'XSS', 'XSX'];

  // Typed accessors (same pattern as the sidebar) so a renamed i18n key is a
  // compile error instead of a blank option.
  const consoleLabels: Record<XboxConsole, (ll: TranslationFunctions) => LocalizedString> = {
    XOP: (ll) => ll.xbox.consoleXop(),
    XOS: (ll) => ll.xbox.consoleXos(),
    XOX: (ll) => ll.xbox.consoleXox(),
    XSS: (ll) => ll.xbox.consoleXss(),
    XSX: (ll) => ll.xbox.consoleXsx(),
  };

  const chipCls =
    'rounded border border-gray-700 bg-gray-800 px-1.5 py-0.5 font-mono text-xs text-gray-300 disabled:opacity-40';
  const smallBtnCls =
    'rounded bg-gray-700 px-2.5 py-1 text-xs text-gray-200 hover:bg-gray-600 disabled:opacity-40';

  let selectedPort = $state('');
  let consoleCode = $state<XboxConsole>('XOP');
  let loading = $state(false);
  let connectError = $state<string | null>(null);

  // True while a firmware display-option command is in flight. The backend
  // pauses the reader for that REPL round-trip, so polls report
  // `connected: false` mid-command; that is transient, never a disconnect.
  let firmwareBusy = $state(false);

  // View state (Pause freezes rendering; polling may continue).
  let paused = $state(false);
  let autoscroll = $state(true);
  let errorsOnly = $state(false);
  let flavorFilter = $state('all');
  let frozen = $state<XboxEntry[] | null>(null);

  // DB search
  let searchQuery = $state('');
  let searchConsole = $state<'all' | XboxConsole>('all');
  let searchResults = $state<XboxSearchResult[]>([]);
  let searching = $state(false);

  let logEl = $state<HTMLDivElement | undefined>();
  let pollTimer: ReturnType<typeof setInterval> | null = null;
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;

  const source = $derived(frozen ?? $xboxEntries);
  const visibleEntries = $derived(
    source
      .filter((e) => !errorsOnly || e.severity === 'error')
      .filter((e) => flavorFilter === 'all' || e.flavor === flavorFilter)
  );
  const flavors = $derived(Array.from(new Set($xboxEntries.map((e) => e.flavor))));

  function pad(n: number, width = 2): string {
    return String(n).padStart(width, '0');
  }

  /** HH:mm:ss.SSS of the wall-clock receipt time. */
  function timeOf(ms: number): string {
    const d = new Date(ms);
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
  }

  function hexCode(code: number): string {
    return code.toString(16).toUpperCase();
  }

  /**
   * One decoded log line: `HH:mm:ss.SSS  FLAVOR: 0xCODE  [NAME]  description`.
   * The delta trails the line when the firmware reported one. The firmware
   * already reports milliseconds (`+4252.064 mS`), so it is rendered verbatim
   * with three decimals — never divided by 1000.
   */
  function entryLine(e: XboxEntry): string {
    const name = e.name ? `  [${e.name}]` : '';
    const desc = e.description ? `  ${e.description}` : '';
    const delta = e.delta_ms != null ? `  +${e.delta_ms.toFixed(3)} mS` : '';
    return `${timeOf(e.received_at_ms)}  ${e.flavor}: 0x${hexCode(e.code)}${name}${desc}${delta}`;
  }

  function severityClass(severity: XboxEntry['severity']): string {
    return severity === 'error'
      ? 'text-red-400'
      : severity === 'warning'
        ? 'text-amber-400'
        : 'text-gray-400';
  }

  async function pollTick(): Promise<void> {
    // Captured before the request: a poll issued while a firmware option is in
    // flight sees the reader paused and must not end the session even if the
    // option command finishes before the response arrives.
    const issuedDuringOption = firmwareBusy;
    try {
      const r = await xboxPoll();
      // The backend resets the drop counter every poll; accumulate it here so
      // the banner reflects the whole session instead of flashing for 250 ms.
      xboxDropped.update((n) => n + r.dropped);
      pushXboxEntries(r.entries);
      if (r.console) consoleCode = r.console as XboxConsole;
      if (issuedDuringOption || firmwareBusy) {
        // Transient reader pause: only refresh data that is actually present.
        if (r.info) xboxInfo.set(r.info);
        return;
      }
      // Authoritative poll: a null info means the session ended, so clear the
      // firmware chips along with the connection state.
      xboxInfo.set(r.info);
      xboxConnected.set(r.connected);
      if (!r.connected) stopPolling();
    } catch {
      // Transient poll failure — keep the interval so the next tick retries.
    }
  }

  function startPolling(): void {
    // Exactly one interval: connect-after-mount, mount-after-connect and a
    // stale timer can never stack a second 250 ms loop.
    if (pollTimer) return;
    pollTimer = setInterval(() => void pollTick(), 250);
  }

  function stopPolling(): void {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  async function refreshPorts(): Promise<void> {
    const ports = await xboxListPorts().catch(() => []);
    xboxPorts.set(ports);
    if (!ports.some((p) => p.name === selectedPort)) {
      const preferred = ports.find((p) => p.is_pico) ?? ports[0];
      selectedPort = preferred?.name ?? '';
    }
  }

  async function connect(): Promise<void> {
    if (!selectedPort) return;
    loading = true;
    connectError = null;
    try {
      const info = await xboxConnect(selectedPort);
      xboxInfo.set(info);
      xboxConnected.set(true);
      clearXboxEntries();
      xboxDropped.set(0);
      frozen = null;
      paused = false;
      await pollTick();
      startPolling();
    } catch (e) {
      connectError = String(e);
    } finally {
      loading = false;
    }
  }

  async function disconnect(): Promise<void> {
    loading = true;
    stopPolling();
    try {
      await xboxDisconnect();
    } catch (e) {
      connectError = String(e);
    }
    xboxConnected.set(false);
    xboxInfo.set(null);
    loading = false;
  }

  async function changeConsole(): Promise<void> {
    try {
      await xboxSetConsoleModel(consoleCode);
      appSettings.update((s) => ({
        ...s,
        xbox_console_model: consoleCodeToModel(consoleCode),
      }));
      await settingsSave(get(appSettings));
    } catch (e) {
      connectError = String(e);
    }
  }

  async function toggleFirmware(option: string): Promise<void> {
    if (firmwareBusy) return;
    firmwareBusy = true;
    let succeeded = false;
    try {
      xboxInfo.set(await xboxSendFirmwareOption(option));
      // The command restarts the reader before returning, so the session is
      // still connected even though polls during the pause reported otherwise.
      xboxConnected.set(true);
      startPolling();
      succeeded = true;
    } catch (e) {
      connectError = String(e);
    } finally {
      firmwareBusy = false;
    }
    // Authoritative re-sync after the pause: success confirms connected and
    // keeps polling; a failure left the port closed, which this poll records
    // and then stops the interval.
    await pollTick();
    if (succeeded) startPolling();
  }

  async function updateDb(): Promise<void> {
    xboxDbLoading.set(true);
    try {
      xboxDbInfo.set(await xboxUpdateDb());
    } catch (e) {
      connectError = String(e);
    } finally {
      xboxDbLoading.set(false);
    }
  }

  function togglePause(): void {
    paused = !paused;
    frozen = paused ? [...$xboxEntries] : null;
  }

  function clear(): void {
    clearXboxEntries();
    xboxDropped.set(0);
    if (paused) frozen = [];
  }

  function logText(): string {
    const ll = get(LL);
    const info = $xboxInfo;
    const lines: string[] = [];
    lines.push(ll.xbox.saveHeader());
    lines.push(
      ll.xbox.saveConsole({
        console: `${consoleCode} (${consoleLabels[consoleCode](ll)})`,
      })
    );
    lines.push(
      ll.xbox.saveFirmware({
        firmware: info ? `${info.version} (${info.build_date})` : '—',
      })
    );
    lines.push(ll.xbox.saveAppVersion({ version: get(currentVersion) || '?' }));
    lines.push(ll.xbox.saveTimestamp({ timestamp: new Date().toISOString() }));
    lines.push('');
    for (const e of $xboxEntries) lines.push(entryLine(e));
    lines.push('');
    lines.push(ll.xbox.saveRawSection());
    for (const e of $xboxEntries) lines.push(e.raw);
    return lines.join('\n');
  }

  async function saveLog(): Promise<void> {
    const path = await saveDialog({
      title: get(LL).xbox.saveTitle(),
      defaultPath: `xbox-post-log-${Date.now()}.txt`,
      filters: [{ name: 'Text', extensions: ['txt'] }],
    }).catch(() => null);
    if (path && typeof path === 'string') {
      await saveTextFile(path, logText()).catch(console.error);
    }
  }

  function onSearchInput(e: Event): void {
    searchQuery = (e.target as HTMLInputElement).value;
    if (debounceTimer) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(() => void runSearch(), 300);
  }

  async function runSearch(): Promise<void> {
    const q = searchQuery.trim();
    if (!q) {
      searchResults = [];
      return;
    }
    searching = true;
    try {
      searchResults = await xboxSearchDb(
        q,
        searchConsole === 'all' ? undefined : searchConsole
      );
    } catch {
      searchResults = [];
    } finally {
      searching = false;
    }
  }

  function onSearchConsoleChange(): void {
    if (searchQuery.trim()) void runSearch();
  }

  // Keep the tail in view unless the user paused or disabled autoscroll.
  $effect(() => {
    const count = visibleEntries.length;
    if (!autoscroll || paused || !logEl) return;
    void count;
    logEl.scrollTop = logEl.scrollHeight;
  });

  onMount(async () => {
    // The backend keeps buffering while another panel is shown, but this
    // component's interval was stopped on unmount. Re-mounting while still
    // connected must drain once immediately (catching up on those lines) and
    // resume the 250 ms loop. startPolling() is idempotent, so a connect that
    // races this mount never leaves two intervals behind.
    if (get(xboxConnected)) {
      void pollTick();
      startPolling();
    }
    await refreshPorts();
    const settings = await settingsGet().catch(() => null);
    if (settings) {
      appSettings.set(settings);
      consoleCode = consoleModelToCode(settings.xbox_console_model);
    }
    const db = await xboxGetDbInfo().catch(() => null);
    if (db) xboxDbInfo.set(db);
  });

  onDestroy(() => {
    stopPolling();
    if (debounceTimer) clearTimeout(debounceTimer);
  });
</script>

<section class="flex min-h-0 flex-1 flex-col gap-3 rounded-lg bg-gray-900 p-4">
  <div>
    <h2 class="text-lg font-semibold text-gray-100">{$LL.header.xbox()}</h2>
    <p class="mt-0.5 text-xs text-gray-500">{$LL.xbox.intro()}</p>
  </div>

  <!-- Toolbar: port, connect, console -->
  <div class="flex flex-wrap items-center gap-2">
    <select
      bind:value={selectedPort}
      disabled={$xboxConnected}
      aria-label={$LL.xbox.port()}
      class="rounded border border-gray-700 bg-gray-800 px-2 py-1 text-sm text-gray-100 disabled:opacity-50 focus:outline-none"
    >
      {#each $xboxPorts as p (p.name)}
        <option value={p.name}>{p.name}{p.is_pico ? ' — Pico' : ''}</option>
      {:else}
        <option value="">{$LL.xbox.port()}</option>
      {/each}
    </select>

    <button
      onclick={refreshPorts}
      disabled={$xboxConnected}
      title={$LL.xbox.refresh()}
      aria-label={$LL.xbox.refresh()}
      class="text-xs text-gray-400 hover:text-gray-200 disabled:opacity-40">↻</button
    >

    <button
      onclick={$xboxConnected ? disconnect : connect}
      disabled={loading || firmwareBusy || (!$xboxConnected && !selectedPort)}
      class="rounded px-3 py-1 text-sm font-medium text-white disabled:opacity-40
             {$xboxConnected
        ? 'bg-red-700 hover:bg-red-600'
        : loading
          ? 'cursor-wait bg-blue-800'
          : 'bg-green-700 hover:bg-green-600'}"
    >
      {#if $xboxConnected}{$LL.xbox.disconnect()}{:else if loading}{$LL.xbox.connecting()}{:else}{$LL.xbox.connect()}{/if}
    </button>

    <label class="ml-2 flex items-center gap-1.5 text-xs text-gray-500">
      {$LL.xbox.console()}
      <select
        bind:value={consoleCode}
        onchange={changeConsole}
        class="rounded border border-gray-700 bg-gray-800 px-2 py-1 text-xs text-gray-100 focus:outline-none"
      >
        {#each CONSOLES as c (c)}
          <option value={c}>{consoleLabels[c]($LL)}</option>
        {/each}
      </select>
    </label>
  </div>

  <!-- Firmware identity + display config -->
  {#if $xboxInfo}
    <div class="flex flex-wrap items-center gap-1.5">
      <span class={chipCls}
        >{$LL.xbox.firmware()}: <span class="text-cyan-400">{$xboxInfo.version}</span></span
      >
      <span class={chipCls}>{$LL.xbox.build()} {$xboxInfo.build_date}</span>
      <button
        class={chipCls}
        disabled={firmwareBusy}
        onclick={() => toggleFirmware('mirror')}
        >{$LL.xbox.mirror()}: {$xboxInfo.mirror ? $LL.xbox.on() : $LL.xbox.off()}</button
      >
      <button
        class={chipCls}
        disabled={firmwareBusy}
        onclick={() => toggleFirmware('rotate')}
        >{$LL.xbox.rotation()}: {$xboxInfo.portrait ? $LL.xbox.on() : $LL.xbox.off()}</button
      >
      <button
        class={chipCls}
        disabled={firmwareBusy}
        onclick={() => toggleFirmware('ts')}
        >{$LL.xbox.timestamps()}: {$xboxInfo.timestamps ? $LL.xbox.on() : $LL.xbox.off()}</button
      >
      <span class={chipCls}
        >{$LL.xbox.colors()}: {$xboxInfo.colors ? $LL.xbox.on() : $LL.xbox.off()}</span
      >
    </div>
  {/if}

  <!-- DB status -->
  <div class="flex flex-wrap items-center gap-2 text-xs">
    <span class="text-gray-500">{$LL.xbox.db()}:</span>
    {#if $xboxDbLoading}
      <span class="animate-pulse text-gray-500">{$LL.statusBar.xboxDbLoading()}</span>
    {:else if $xboxDbInfo}
      <span class="text-green-400">{$xboxDbInfo.count.toLocaleString()}</span>
    {:else}
      <span class="text-red-400">{$LL.statusBar.dbNotLoaded()}</span>
    {/if}
    <button onclick={updateDb} disabled={$xboxDbLoading} class={smallBtnCls}
      >{$LL.xbox.updateDb()}</button
    >
    {#if connectError}
      <span class="ml-auto text-red-400">{$LL.xbox.errorConnect({ error: connectError })}</span>
    {/if}
  </div>

  <!-- Connection state -->
  <div class="flex items-center gap-2">
    <span class="h-2 w-2 rounded-full {$xboxConnected ? 'bg-green-400' : 'bg-gray-600'}"></span>
    <span class="text-xs text-gray-400">
      {$xboxConnected
        ? $LL.xbox.connected({ port: selectedPort })
        : $LL.xbox.disconnected()}
    </span>
  </div>

  {#if $xboxDropped > 0}
    <div
      class="rounded border border-amber-600/40 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-300"
    >
      {$LL.xbox.dropped({ count: $xboxDropped })}
    </div>
  {/if}

  <!-- Log controls -->
  <div class="flex flex-wrap items-center gap-2 text-xs">
    <span class="font-medium text-gray-400">{$LL.xbox.logTitle()}</span>

    <label class="flex cursor-pointer select-none items-center gap-1.5 text-gray-400">
      <input
        type="checkbox"
        checked={paused}
        onchange={togglePause}
        class="h-3.5 w-3.5 accent-blue-500"
      />
      {$LL.xbox.pause()}
    </label>

    <label class="flex cursor-pointer select-none items-center gap-1.5 text-gray-400">
      <input type="checkbox" bind:checked={autoscroll} class="h-3.5 w-3.5 accent-blue-500" />
      {$LL.xbox.autoscroll()}
    </label>

    <label class="flex cursor-pointer select-none items-center gap-1.5 text-gray-400">
      <input type="checkbox" bind:checked={errorsOnly} class="h-3.5 w-3.5 accent-blue-500" />
      {$LL.xbox.errorsOnly()}
    </label>

    <select
      bind:value={flavorFilter}
      aria-label={$LL.xbox.allFlavors()}
      class="rounded border border-gray-700 bg-gray-800 px-2 py-1 text-xs text-gray-100 focus:outline-none"
    >
      <option value="all">{$LL.xbox.allFlavors()}</option>
      {#each flavors as f (f)}
        <option value={f}>{f}</option>
      {/each}
    </select>

    <button onclick={clear} class="ml-auto {smallBtnCls}">{$LL.xbox.clear()}</button>
    <button onclick={saveLog} class={smallBtnCls}>{$LL.xbox.save()}</button>
  </div>

  <!-- Live log -->
  <div
    bind:this={logEl}
    class="min-h-40 flex-1 overflow-auto rounded bg-gray-950 p-2.5 font-mono text-xs leading-relaxed"
  >
    {#if visibleEntries.length > 0}
      <!-- Keyed by row index: a burst can share `received_at_ms` and the DB can
           hold duplicate (flavor, code) rows, so a composite key is not unique.
           The list is append-only/filtered, so the index is stable enough. -->
      {#each visibleEntries as e, i (i)}
        <div class={severityClass(e.severity)}>{entryLine(e)}</div>
      {/each}
    {:else if $xboxEntries.length === 0}
      <div class="flex h-full items-center justify-center p-4 text-center font-sans text-gray-500">
        {$LL.xbox.empty()}
      </div>
    {:else}
      <div class="p-2 font-sans text-gray-500">{$LL.xbox.noResults()}</div>
    {/if}
  </div>

  <!-- DB search -->
  <div class="flex flex-col gap-1">
    <div class="flex flex-wrap items-center gap-2">
      <input
        type="text"
        placeholder={$LL.xbox.searchPlaceholder()}
        value={searchQuery}
        oninput={onSearchInput}
        aria-label={$LL.xbox.search()}
        class="min-w-0 flex-1 rounded border border-gray-700 bg-gray-800 px-2 py-1.5 text-xs text-gray-100 placeholder:text-gray-600 focus:border-gray-500 focus:outline-none"
      />
      <select
        bind:value={searchConsole}
        onchange={onSearchConsoleChange}
        aria-label={$LL.xbox.console()}
        class="rounded border border-gray-700 bg-gray-800 px-2 py-1.5 text-xs text-gray-100 focus:outline-none"
      >
        <option value="all">{$LL.xbox.allConsoles()}</option>
        {#each CONSOLES as c (c)}
          <option value={c}>{c}</option>
        {/each}
      </select>
    </div>

    {#if searchResults.length > 0}
      <div class="max-h-40 overflow-y-auto rounded border border-gray-700 bg-gray-800 text-xs">
        <!-- Keyed by index: the DB has duplicate (code, flavor) rows for
             different consoles (e.g. SMC 0xE001 under XOP and XOS), so that
             pair is not a unique key. -->
        {#each searchResults as r, i (i)}
          <div
            class="flex items-start gap-2 border-b border-gray-700 px-2 py-1.5 last:border-0"
          >
            <span class="w-24 shrink-0 font-mono text-orange-400">{r.code}</span>
            <span class="shrink-0 text-gray-500">{r.flavor}</span>
            <span class="shrink-0 text-gray-200">{r.name}</span>
            <span class="flex-1 text-gray-400">{r.description}</span>
            {#if r.is_error}
              <span
                class="shrink-0 rounded bg-red-900/50 px-1.5 py-0.5 text-[10px] text-red-300"
                >{$LL.xbox.errorBadge()}</span
              >
            {/if}
          </div>
        {/each}
      </div>
    {:else if searchQuery.trim() && !searching}
      <span class="text-xs text-gray-500">{$LL.xbox.noResults()}</span>
    {/if}
  </div>
</section>
