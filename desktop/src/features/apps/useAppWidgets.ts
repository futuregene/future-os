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
 */
export const WIDGET_REFRESH_MS = 60_000;

export interface AppWidgetState {
  summary?: AppWidgetSummary;
  loading: boolean;
  error?: string | null;
}

export type AppWidgetMap = Readonly<Record<string, AppWidgetState>>;

/** Last good summary per app id, kept across view remounts (like the host cache). */
const widgetCache = new Map<string, AppWidgetSummary>();

/** Test helper: forget summaries cached by the hook. */
export function clearAppWidgetCache() {
  widgetCache.clear();
}

/** Merge a batch response into the current map, preserving stale summaries on error. */
export function mergeWidgetEntries(
  previous: AppWidgetMap,
  entries: readonly AppWidgetEntry[],
): AppWidgetMap {
  const next: Record<string, AppWidgetState> = { ...previous };
  for (const entry of entries) {
    if (!entry?.appId)
      continue;
    if (entry.summary) {
      widgetCache.set(entry.appId, entry.summary);
      next[entry.appId] = { summary: entry.summary, loading: false, error: null };
      continue;
    }
    const cached = widgetCache.get(entry.appId) ?? previous[entry.appId]?.summary;
    next[entry.appId] = {
      ...(cached ? { summary: cached } : {}),
      loading: false,
      error: entry.error ?? "widget summary unavailable",
    };
  }
  return next;
}

/** Keep only the ids currently listed, seeding newly listed apps from the cache. */
function syncWidgetStates(previous: AppWidgetMap, ids: readonly string[]): AppWidgetMap {
  const next: Record<string, AppWidgetState> = {};
  for (const id of ids) {
    const existing = previous[id];
    const cached = existing?.summary ?? widgetCache.get(id);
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

export interface AppWidgetsResult {
  widgets: AppWidgetMap;
  /** Force a batch refresh now (used by the list's refresh button). */
  refresh: () => void;
}

export function useAppWidgets(
  enabled: boolean,
  active: boolean,
  ids: readonly string[],
): AppWidgetsResult {
  const key = useMemo(() => {
    const unique = Array.from(new Set(ids));
    unique.sort();
    return unique.join("\0");
  }, [ids]);
  const unique = useMemo(() => (key ? key.split("\0") : []), [key]);
  const [widgets, setWidgets] = useState<AppWidgetMap>({});
  const aliveRef = useRef(true);
  const inFlightRef = useRef(false);
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const idsRef = useRef<string[]>(unique);
  idsRef.current = unique;

  const load = useCallback(async (force = false) => {
    const targets = idsRef.current;
    if (!enabledRef.current || targets.length === 0)
      return;
    if (!force && typeof document !== "undefined" && document.visibilityState === "hidden")
      return;
    if (inFlightRef.current)
      return;
    inFlightRef.current = true;
    setWidgets(previous => syncWidgetStates(previous, targets));
    try {
      const entries = (await appWidgetSummaries(targets)) ?? [];
      if (!aliveRef.current)
        return;
      setWidgets(previous => mergeWidgetEntries(previous, entries));
    }
    catch (caught) {
      if (!aliveRef.current)
        return;
      const message = caught instanceof Error ? caught.message : String(caught);
      setWidgets((previous) => {
        const next: Record<string, AppWidgetState> = { ...previous };
        for (const id of targets) {
          const cached = widgetCache.get(id) ?? previous[id]?.summary;
          next[id] = {
            ...(cached ? { summary: cached } : {}),
            loading: false,
            error: message,
          };
        }
        return next;
      });
    }
    finally {
      inFlightRef.current = false;
    }
  }, []);

  useEffect(() => {
    aliveRef.current = true;
    if (!enabled || !active) {
      return () => {
        aliveRef.current = false;
      };
    }
    setWidgets(previous => syncWidgetStates(previous, unique));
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
  }, [enabled, active, key, unique, load]);

  const refresh = useCallback(() => void load(true), [load]);

  return { widgets, refresh };
}
