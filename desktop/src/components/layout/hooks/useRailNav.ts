import { useCallback, useSyncExternalStore } from "react";

/**
 * The standing entries in the activity rail's nav column (below New Chat), in
 * the order the reader arranged them.
 *
 * New Chat is deliberately not one of them: it is the one entry the rail always
 * offers, so it stays pinned above this list and the settings page shows it as
 * fixed. Apps and Council keep their places even when the feature is off.
 * Showing a shortcut does not enable its underlying feature.
 */
export type RailNavEntryId = "council" | "models" | "skills" | "tasks" | "apps" | "remote";

export interface RailNavEntry {
  id: RailNavEntryId;
  visible: boolean;
}

/** The order the rail has always drawn, and the one a first launch gets. */
export const DEFAULT_RAIL_NAV: readonly RailNavEntry[] = [
  { id: "council", visible: true },
  { id: "models", visible: true },
  { id: "skills", visible: true },
  { id: "tasks", visible: true },
  { id: "apps", visible: true },
  { id: "remote", visible: true },
];

export const RAIL_NAV_STORAGE_KEY = "future.activityRail.nav";

const KNOWN_IDS: readonly RailNavEntryId[] = DEFAULT_RAIL_NAV.map(entry => entry.id);

function isRailNavEntryId(value: unknown): value is RailNavEntryId {
  return typeof value === "string" && (KNOWN_IDS as readonly string[]).includes(value);
}

function defaultEntries(): RailNavEntry[] {
  return DEFAULT_RAIL_NAV.map(entry => ({ ...entry }));
}

/**
 * Accept a stored value only as far as it is trustworthy.
 *
 * A stored order can be missing an entry (a new rail entry shipped after the
 * reader last arranged theirs), name an unknown one (a downgrade), repeat one,
 * or carry a non-boolean visibility. Missing entries use their defaults;
 * unknown or duplicate entries are dropped, so the
 * rail can never lose a feature entry to a stale or corrupt write.
 */
export function normalizeRailNav(value: unknown): RailNavEntry[] {
  const entries: RailNavEntry[] = [];
  const seen = new Set<RailNavEntryId>();
  if (Array.isArray(value)) {
    for (const item of value) {
      if (!item || typeof item !== "object")
        continue;
      const candidate = item as { id?: unknown; visible?: unknown };
      if (!isRailNavEntryId(candidate.id) || seen.has(candidate.id))
        continue;
      seen.add(candidate.id);
      entries.push({
        id: candidate.id,
        visible: typeof candidate.visible === "boolean" ? candidate.visible : true,
      });
    }
  }
  for (const entry of DEFAULT_RAIL_NAV) {
    if (seen.has(entry.id))
      continue;
    // Before Council was configurable it sat immediately below New Chat.
    // Preserve that position without reordering the user's other shortcuts.
    if (entry.id === "council")
      entries.unshift({ ...entry });
    else
      entries.push({ ...entry });
  }
  return entries;
}

/** The entries with one entry's visibility changed. */
export function setRailNavVisibility(entries: readonly RailNavEntry[], id: RailNavEntryId, visible: boolean): RailNavEntry[] {
  return entries.map(entry => (entry.id === id ? { ...entry, visible } : entry));
}

/** Swap one entry with its neighbour; an edge move returns the list unchanged. */
export function moveRailNavEntry(entries: readonly RailNavEntry[], id: RailNavEntryId, delta: -1 | 1): RailNavEntry[] {
  const index = entries.findIndex(entry => entry.id === id);
  const target = index + delta;
  if (index === -1 || target < 0 || target >= entries.length)
    return [...entries];
  const next = entries.map(entry => ({ ...entry }));
  const [moved] = next.splice(index, 1);
  next.splice(target, 0, moved!);
  return next;
}

/**
 * Swap one entry with its next neighbour among the entries a page is showing.
 * Entries the page hides keep their slots, so a visible move never lands on a
 * row the reader cannot see.
 */
export function moveVisibleRailNavEntry(
  entries: readonly RailNavEntry[],
  visible: readonly RailNavEntryId[],
  id: RailNavEntryId,
  delta: -1 | 1,
): RailNavEntry[] {
  const order = entries.filter(entry => visible.includes(entry.id)).map(entry => entry.id);
  const index = order.indexOf(id);
  const target = index + delta;
  if (index === -1 || target < 0 || target >= order.length)
    return [...entries];
  [order[index], order[target]] = [order[target]!, order[index]!];
  let next = 0;
  return entries.map((entry) => {
    if (!visible.includes(entry.id))
      return { ...entry };
    const nextId = order[next++]!;
    const moved = entries.find(item => item.id === nextId)!;
    return { ...moved };
  });
}

function parseRailNav(raw: string | null): RailNavEntry[] {
  if (!raw)
    return defaultEntries();
  try {
    return normalizeRailNav(JSON.parse(raw));
  }
  catch {
    // A corrupt write is treated like a first launch rather than an empty rail.
    return defaultEntries();
  }
}

const listeners = new Set<() => void>();
let cachedRaw: string | null | undefined;
let cachedSnapshot: RailNavEntry[] = defaultEntries();
let writeFailed = false;

function getSnapshot(): RailNavEntry[] {
  if (writeFailed)
    return cachedSnapshot;
  let raw: string | null;
  try {
    raw = localStorage.getItem(RAIL_NAV_STORAGE_KEY);
  }
  catch {
    // Storage is unavailable: draw what this window already has.
    return cachedSnapshot;
  }
  if (raw !== cachedRaw) {
    cachedRaw = raw;
    cachedSnapshot = parseRailNav(raw);
  }
  return cachedSnapshot;
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (typeof window !== "undefined") {
    const onStorage = (event: StorageEvent) => {
      if (event.key !== null && event.key !== RAIL_NAV_STORAGE_KEY)
        return;
      writeFailed = false;
      cachedRaw = undefined;
      for (const current of listeners) current();
    };
    window.addEventListener("storage", onStorage);
    return () => {
      listeners.delete(listener);
      window.removeEventListener("storage", onStorage);
    };
  }
  return () => listeners.delete(listener);
}

function commit(next: RailNavEntry[]) {
  cachedSnapshot = next;
  const raw = JSON.stringify(next);
  cachedRaw = raw;
  try {
    localStorage.setItem(RAIL_NAV_STORAGE_KEY, raw);
    writeFailed = false;
  }
  catch {
    // Storage is best effort: the change still applies for this window.
    writeFailed = true;
  }
  for (const listener of listeners) listener();
}

/**
 * The rail nav's entries, visibility and order, persisted per window beside the
 * rail's view choice.
 */
export function useRailNav() {
  const entries = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  const setVisible = useCallback((id: RailNavEntryId, visible: boolean) => {
    commit(setRailNavVisibility(getSnapshot(), id, visible));
  }, []);

  const move = useCallback((id: RailNavEntryId, delta: -1 | 1, visible?: readonly RailNavEntryId[]) => {
    const entries = getSnapshot();
    commit(visible ? moveVisibleRailNavEntry(entries, visible, id, delta) : moveRailNavEntry(entries, id, delta));
  }, []);

  const reset = useCallback(() => {
    commit(defaultEntries());
  }, []);

  return { entries, move, reset, setVisible };
}
