import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppState } from "react-native";
import type {
  AppWidgetEntry,
  AppWidgetSummary,
  RemoteAppSummary,
} from "./appTypes";

/**
 * App card widget summaries for a paired desktop's app list.
 *
 * The host fetches each declared read-only route and caches the result for
 * the widget's TTL. The phone only asks for the visible, healthy, non-draft
 * apps that declare `hasWidget`, in bounded batches (the host accepts at most
 * 32 ids per command), and paints the returned metrics/text/time with native
 * components — no WebView, manifest or page session.
 *
 * Summaries are cached per paired desktop so the same app id on two machines
 * never mixes. A failed refresh keeps the last good summary and marks it
 * unavailable; a failed first read leaves the ordinary card with a compact
 * unavailable note. Polling is slow (60 s), refreshes when the app returns to
 * the foreground, and pauses while the page is hidden (backgrounded, covered
 * by an open app, or unmounted).
 */
export const WIDGET_REFRESH_MS = 60_000;
/** Upper bound on one `app_widget_summaries` batch, matching the host. */
export const WIDGET_BATCH_SIZE = 32;

const DEFAULT_SCOPE = "app-widget-local";
const UNAVAILABLE = "widget summary unavailable";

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
  /** Cache namespace: the paired desktop id. */
  scope?: string;
  /** Batch reader for this desktop's `app_widget_summaries` command. */
  fetch?: AppWidgetFetcher;
}

interface ScopedWidgetMap {
  scope: string;
  map: AppWidgetMap;
}

export interface AppWidgetsResult {
  widgets: AppWidgetMap;
  /** Force a batch refresh now (the app list's refresh button). */
  refresh: () => void;
}

/** Last good summary per scope and app id, kept across screen remounts. */
const widgetCache = new Map<string, AppWidgetSummary>();
/** Batches currently in flight, keyed by scope + sorted ids, to dedupe work. */
const inFlightBatches = new Map<string, Promise<BatchOutcome>>();

function cacheKey(scope: string, appId: string): string {
  return `${scope}\0${appId}`;
}

/** Test helper: forget summaries cached by the hook. */
export function clearAppWidgetCache() {
  widgetCache.clear();
  inFlightBatches.clear();
}

function rememberSummary(scope: string, appId: string, summary: AppWidgetSummary) {
  widgetCache.set(cacheKey(scope, appId), summary);
}

function isWidgetApp(app: RemoteAppSummary): boolean {
  return app.hasWidget === true && app.status === "ok" && app.draft !== true;
}

/** The app ids a list should request summaries for. */
export function widgetAppIds(apps: readonly RemoteAppSummary[]): string[] {
  return apps.filter(isWidgetApp).map(app => app.id);
}

/** Merge a batch response into the current map, preserving stale summaries on error. */
export function mergeWidgetEntries(
  previous: AppWidgetMap,
  entries: readonly AppWidgetEntry[],
  scope = DEFAULT_SCOPE,
): AppWidgetMap {
  const next: Record<string, AppWidgetState> = { ...previous };
  for (const entry of entries) {
    if (!entry?.appId) continue;
    if (entry.summary) {
      rememberSummary(scope, entry.appId, entry.summary);
      next[entry.appId] = { summary: entry.summary, loading: false, error: null };
      continue;
    }
    const cached = widgetCache.get(cacheKey(scope, entry.appId)) ?? previous[entry.appId]?.summary;
    next[entry.appId] = {
      ...(cached ? { summary: cached } : {}),
      loading: false,
      error: entry.error ?? UNAVAILABLE,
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

function chunkIds(ids: readonly string[], size = WIDGET_BATCH_SIZE): string[][] {
  const chunks: string[][] = [];
  for (let index = 0; index < ids.length; index += size) {
    chunks.push(ids.slice(index, index + size));
  }
  return chunks;
}

interface BatchFailure {
  ids: string[];
  error: string;
}

interface BatchOutcome {
  entries: AppWidgetEntry[];
  failures: BatchFailure[];
}

async function fetchOutcome(
  fetcher: AppWidgetFetcher,
  ids: readonly string[],
): Promise<BatchOutcome> {
  const entries: AppWidgetEntry[] = [];
  const failures: BatchFailure[] = [];
  for (const chunk of chunkIds(ids)) {
    try {
      const rows = await fetcher(chunk);
      if (Array.isArray(rows)) entries.push(...rows);
      else failures.push({ ids: chunk, error: "widget summary unavailable" });
    }
    catch (caught) {
      failures.push({
        ids: chunk,
        error: caught instanceof Error ? caught.message : String(caught),
      });
    }
  }
  return { entries, failures };
}

function applyOutcome(
  previous: AppWidgetMap,
  targets: readonly string[],
  outcome: BatchOutcome,
  scope: string,
): AppWidgetMap {
  const merged = mergeWidgetEntries(previous, outcome.entries, scope);
  const next: Record<string, AppWidgetState> = { ...merged };
  const returned = new Set(outcome.entries.map(entry => entry.appId));
  const failed = new Map<string, string>();
  for (const failure of outcome.failures) {
    for (const id of failure.ids) failed.set(id, failure.error);
  }
  for (const id of targets) {
    const error = failed.get(id);
    if (error !== undefined) {
      const cached = widgetCache.get(cacheKey(scope, id)) ?? next[id]?.summary;
      next[id] = {
        ...(cached ? { summary: cached } : {}),
        loading: false,
        error,
      };
      continue;
    }
    if (!returned.has(id) && next[id]?.loading) {
      const cached = widgetCache.get(cacheKey(scope, id)) ?? next[id]?.summary;
      next[id] = {
        ...(cached ? { summary: cached } : {}),
        loading: false,
        error: UNAVAILABLE,
      };
    }
  }
  return next;
}

function appInBackground(): boolean {
  return AppState.currentState === "background";
}

export function useAppWidgets(
  enabled: boolean,
  active: boolean,
  ids: readonly string[],
  options?: AppWidgetOptions,
): AppWidgetsResult {
  const scope = options?.scope ?? DEFAULT_SCOPE;
  const fallbackFetcher = useCallback<AppWidgetFetcher>(
    () => Promise.reject(new Error("widget summary fetcher is not configured")),
    [],
  );
  const fetcher = options?.fetch ?? fallbackFetcher;
  const fetcherRef = useRef<AppWidgetFetcher>(fetcher);

  const key = useMemo(() => {
    const unique = Array.from(new Set(ids));
    unique.sort();
    return unique.join("\0");
  }, [ids]);
  const unique = useMemo(() => (key ? key.split("\0") : []), [key]);

  const [foreground, setForeground] = useState(() => !appInBackground());
  const [store, setStore] = useState<ScopedWidgetMap>(() => ({
    scope,
    map: syncWidgetStates({}, unique, scope),
  }));
  const aliveRef = useRef(true);
  const scopeRef = useRef(scope);
  const enabledRef = useRef(enabled);
  const idsRef = useRef<string[]>(unique);
  const idsKeyRef = useRef(key);

  // Keep callbacks and timers on this render's values without touching refs
  // during render (React's compiler rules forbid it). Runs before the load
  // effect below, so a changed batch sees its new ids immediately.
  useEffect(() => {
    fetcherRef.current = fetcher;
    scopeRef.current = scope;
    enabledRef.current = enabled;
    idsRef.current = unique;
    idsKeyRef.current = key;
  });

  useEffect(() => {
    const subscription = AppState.addEventListener("change", (next) => {
      setForeground(next !== "background");
    });
    return () => subscription.remove();
  }, []);

  const load = useCallback(async (force = false) => {
    const targets = idsRef.current;
    const loadScope = scope;
    if (!enabledRef.current || targets.length === 0) return;
    if (!force && appInBackground()) return;
    const flightId = `${loadScope}\0${idsKeyRef.current}`;
    let work = inFlightBatches.get(flightId);
    if (!work) {
      work = fetchOutcome(fetcherRef.current, targets);
      inFlightBatches.set(flightId, work);
      void work.finally(() => {
        if (inFlightBatches.get(flightId) === work) inFlightBatches.delete(flightId);
      });
    }
    const outcome = await work;
    // Remember successful entries even when this hook instance unmounted while
    // the batch was in flight, so a remount within TTL stays instant.
    for (const entry of outcome.entries) {
      if (entry?.appId && entry.summary)
        rememberSummary(loadScope, entry.appId, entry.summary);
    }
    if (!aliveRef.current || scopeRef.current !== loadScope) return;
    setStore((previous) => {
      const base = previous.scope === loadScope ? previous.map : {};
      return {
        scope: loadScope,
        map: applyOutcome(base, targets, outcome, loadScope),
      };
    });
  }, [scope]);

  useEffect(() => {
    aliveRef.current = true;
    if (!enabled || !active) {
      return () => { aliveRef.current = false; };
    }
    // eslint-disable-next-line react-hooks/set-state-in-effect -- sync cached summaries before the first batch
    setStore(previous => ({
      scope,
      map: syncWidgetStates(
        previous.scope === scope ? previous.map : {},
        unique,
        scope,
      ),
    }));
    if (unique.length === 0 || !foreground) {
      return () => { aliveRef.current = false; };
    }
    void load();
    const timer = setInterval(() => {
      if (!appInBackground()) void load();
    }, WIDGET_REFRESH_MS);
    return () => {
      aliveRef.current = false;
      clearInterval(timer);
    };
  }, [enabled, active, foreground, key, unique, scope, load]);

  // A scope change must not show the previous desktop's summary for one render.
  const widgets = store.scope === scope
    ? store.map
    : syncWidgetStates({}, unique, scope);

  const refresh = useCallback(() => { void load(true); }, [load]);

  return { widgets, refresh };
}
