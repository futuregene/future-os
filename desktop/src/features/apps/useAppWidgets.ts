import type { AppWidgetEntry, AppWidgetSummary } from "./appsClient";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { appWidgetSummaries } from "./appsClient";

/**
 * App card widget summaries, loaded in one batch on demand.
 *
 * The host caches each summary for the widget's declared TTL, so the desktop
 * only asks for the apps currently listed and keeps its own last-good copy:
 * a failed refresh shows the old summary (or the plain card when there never
 * was one), never an empty card. Polling is slow and pauses while the window
 * is hidden or the view is off screen — widgets are an extra, not a feed.
 *
 * The same hook serves local apps and a paired desktop's apps: `options.fetch`
 * replaces the local Tauri call and `options.scope` namespaces the cache so two
 * hosts' summaries for an app id with the same name never mix.
 */
export const WIDGET_REFRESH_MS = 60_000;
/** The remote host rejects a summary batch above this size. */
export const WIDGET_BATCH_SIZE = 32;
const WIDGET_BATCH_CONCURRENCY = 4;

export interface AppWidgetState {
  summary?: AppWidgetSummary;
  loading: boolean;
  error?: string | null;
}

export type AppWidgetMap = Readonly<Record<string, AppWidgetState>>;

export type AppWidgetFetcher = (
  ids: string[],
) => Promise<AppWidgetEntry[] | null | undefined>;

export interface AppWidgetOptions {
  /** Cache namespace (the paired desktop id, or absent for local apps). */
  scope?: string;
  /** Batch reader; defaults to this machine's `apps_widget_summaries`. */
  fetch?: AppWidgetFetcher;
}

/** Last good summary per scope and app id, kept across view remounts (like the host cache). */
const widgetCache = new Map<string, AppWidgetSummary>();

const LOCAL_SCOPE = "local";

function cacheKey(scope: string, appId: string): string {
  return `${scope}\0${appId}`;
}

/** Test helper: forget summaries cached by the hook. */
export function clearAppWidgetCache() {
  widgetCache.clear();
}

function rememberSummary(scope: string, appId: string, summary: AppWidgetSummary) {
  widgetCache.set(cacheKey(scope, appId), summary);
}

/** Merge a batch response into the current map, preserving stale summaries on error. */
export function mergeWidgetEntries(
  previous: AppWidgetMap,
  entries: readonly AppWidgetEntry[],
  scope = LOCAL_SCOPE,
): AppWidgetMap {
  const next: Record<string, AppWidgetState> = { ...previous };
  for (const entry of entries) {
    if (!entry?.appId)
      continue;
    if (entry.summary) {
      rememberSummary(scope, entry.appId, entry.summary);
      next[entry.appId] = { summary: entry.summary, loading: false, error: null };
      continue;
    }
    const cached = widgetCache.get(cacheKey(scope, entry.appId)) ?? previous[entry.appId]?.summary;
    next[entry.appId] = {
      ...(cached ? { summary: cached } : {}),
      loading: false,
      error: entry.error ?? "widget summary unavailable",
    };
  }
  return next;
}

/** Keep only the ids currently listed, seeding newly listed apps from the cache. */
function syncWidgetStates(
  previous: AppWidgetMap,
  ids: readonly string[],
  scope: string,
): AppWidgetMap {
  const next: Record<string, AppWidgetState> = {};
  for (const id of ids) {
    const existing = previous[id];
    const cached = existing?.summary ?? widgetCache.get(cacheKey(scope, id));
    if (cached) {
      next[id] = existing?.summary === cached
        ? existing
        : { summary: cached, loading: false, error: existing?.error ?? null };
    }
    else {
      next[id] = existing ?? { loading: true };
    }
  }
  return next;
}

interface ScopedWidgetMap {
  scope: string;
  map: AppWidgetMap;
}

export interface AppWidgetsResult {
  widgets: AppWidgetMap;
  /** Force a batch refresh now (used by the list's refresh button). */
  refresh: () => void;
}

export function useAppWidgets(
  enabled: boolean,
  active: boolean,
  ids: readonly string[],
  options?: AppWidgetOptions,
): AppWidgetsResult {
  const scope = options?.scope ?? LOCAL_SCOPE;
  const fetcher = options?.fetch ?? appWidgetSummaries;
  const key = useMemo(() => {
    const unique = Array.from(new Set(ids));
    unique.sort();
    return unique.join("\0");
  }, [ids]);
  const unique = useMemo(() => (key ? key.split("\0") : []), [key]);
  const [store, setStore] = useState<ScopedWidgetMap>(() => ({
    scope,
    map: syncWidgetStates({}, unique, scope),
  }));
  const aliveRef = useRef(true);
  const scopeRef = useRef(scope);
  scopeRef.current = scope;
  const inFlightRef = useRef(new Set<string>());
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const idsRef = useRef<string[]>(unique);
  idsRef.current = unique;
  const idsKeyRef = useRef(key);
  idsKeyRef.current = key;

  const load = useCallback(async (force = false) => {
    const targets = idsRef.current;
    const loadScope = scope;
    if (!enabledRef.current || targets.length === 0)
      return;
    if (!force && typeof document !== "undefined" && document.visibilityState === "hidden")
      return;
    const flightId = `${loadScope}\0${idsKeyRef.current}`;
    if (inFlightRef.current.has(flightId))
      return;
    inFlightRef.current.add(flightId);
    setStore(previous => ({
      scope: loadScope,
      map: syncWidgetStates(
        previous.scope === loadScope ? previous.map : {},
        targets,
        loadScope,
      ),
    }));
    try {
      const batches: string[][] = [];
      for (let index = 0; index < targets.length; index += WIDGET_BATCH_SIZE)
        batches.push(targets.slice(index, index + WIDGET_BATCH_SIZE));
      const entries: AppWidgetEntry[] = [];
      const failures = new Map<string, string>();
      let cursor = 0;
      const worker = async () => {
        while (cursor < batches.length) {
          const batch = batches[cursor++]!;
          try {
            const received = (await fetcher(batch)) ?? [];
            entries.push(...received);
          }
          catch (caught) {
            const message = caught instanceof Error ? caught.message : String(caught);
            for (const id of batch) failures.set(id, message);
          }
        }
      };
      await Promise.all(
        Array.from({ length: Math.min(WIDGET_BATCH_CONCURRENCY, batches.length) }, worker),
      );
      for (const entry of entries) {
        if (entry?.appId && entry.summary)
          rememberSummary(loadScope, entry.appId, entry.summary);
      }
      if (!aliveRef.current || scopeRef.current !== loadScope)
        return;
      setStore((previous) => {
        const base = mergeWidgetEntries(
          previous.scope === loadScope ? previous.map : {},
          entries,
          loadScope,
        );
        if (failures.size === 0)
          return { scope: loadScope, map: base };
        const next: Record<string, AppWidgetState> = { ...base };
        for (const [id, message] of failures) {
          const cached = next[id]?.summary ?? widgetCache.get(cacheKey(loadScope, id));
          next[id] = {
            ...(cached ? { summary: cached } : {}),
            loading: false,
            error: message,
          };
        }
        return { scope: loadScope, map: next };
      });
    }
    finally {
      inFlightRef.current.delete(flightId);
    }
  }, [fetcher, scope]);

  useEffect(() => {
    aliveRef.current = true;
    if (!enabled || !active) {
      return () => {
        aliveRef.current = false;
      };
    }
    setStore(previous => ({
      scope,
      map: syncWidgetStates(
        previous.scope === scope ? previous.map : {},
        unique,
        scope,
      ),
    }));
    if (unique.length === 0) {
      return () => {
        aliveRef.current = false;
      };
    }
    void load();
    const timer = window.setInterval(() => void load(), WIDGET_REFRESH_MS);
    const onFocus = () => void load();
    const onVisibility = () => {
      if (document.visibilityState === "visible")
        void load();
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      aliveRef.current = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [enabled, active, key, unique, scope, load]);

  // A scope change must not show the previous desktop's summary for one render.
  const widgets = store.scope === scope
    ? store.map
    : syncWidgetStates({}, unique, scope);

  const refresh = useCallback(() => void load(true), [load]);

  return { widgets, refresh };
}
