import { writable } from 'svelte/store';
import { browser } from '$app/environment';

// Auto-tracks the most recently visited panels (excluding the Start page) so
// the sidebar can surface a "zuletzt genutzt" quick-row. Backed by localStorage
// so the order survives restarts. Capped to MAX entries, most-recent-first,
// with duplicates collapsed (a re-visit just moves the entry to the front).

const STORAGE_KEY = 'fixplay-recent-views';
const MAX = 4;

export type RecentView = 'flash' | 'uart' | 'xbox' | 'controller' | 'archive';

// The only panels that may appear in the quick-row. Stored entries are
// sanitised against this list on read so a value from an older build (e.g. the
// removed `'i2c'` panel) is dropped instead of rendering a dead nav item.
const ALLOWED: RecentView[] = ['flash', 'uart', 'xbox', 'controller', 'archive'];

function isRecentView(v: unknown): v is RecentView {
  return typeof v === 'string' && (ALLOWED as string[]).includes(v);
}

function read(): RecentView[] {
  if (!browser) return [];
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const arr = JSON.parse(raw);
    if (!Array.isArray(arr)) return [];
    return arr.filter(isRecentView);
  } catch {
    return [];
  }
}

function write(views: RecentView[]) {
  if (!browser) return;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(views));
  } catch {
    /* ignored */
  }
}

export const recentViews = writable<RecentView[]>(read());

/** Record a visit. No-op for the home view and for unknown strings. */
export function pushRecent(view: string) {
  if (view === 'home' || !view) return;
  // Only track real tool panels.
  if (!isRecentView(view)) return;
  recentViews.update((prev) => {
    const next = [view, ...prev.filter((x) => x !== view)].slice(0, MAX);
    write(next);
    return next;
  });
}
