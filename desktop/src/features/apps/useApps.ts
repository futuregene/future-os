import type { AppsSnapshot } from "./appsClient";
import { useCallback, useEffect, useRef, useState } from "react";
import { listApps } from "./appsClient";
import { APPS_CHANGED_EVENT } from "./appsEvents";

/**
 * The app list, kept fresh by polling.
 *
 * Polling rather than a watcher: apps are created by an agent writing files,
 * so there is nobody to emit an event, and a directory scan is a few hundred
 * microseconds. The `notify` watcher the desktop already runs for workspaces is
 * recursive and much more expensive than this.
 *
 * Two guards keep the poll cheap while apps are enabled in the background:
 * it only runs while the apps view is on screen (`active`) and the window is
 * visible, and a scan whose result is byte-for-byte the previous one does not
 * replace the snapshot — the shell would otherwise re-render every 5 seconds
 * for nothing.
 *
 * `apps_list` never starts the app service — the entry and the list must
 * work before anyone has opened a app.
 */
const POLL_MS = 5000;

export interface AppsState {
  snapshot: AppsSnapshot | null;
  loading: boolean;
  error: string | null;
  reload: () => void;
}

export function useApps(enabled: boolean, active = true): AppsState {
  const [snapshot, setSnapshot] = useState<AppsSnapshot | null>(null);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const aliveRef = useRef(true);
  const inFlightRef = useRef(false);
  /** The last snapshot as JSON, to skip state updates for an unchanged scan. */
  const lastSerializedRef = useRef<string | null>(null);

  const load = useCallback(async (force = false) => {
    if (inFlightRef.current)
      return;
    if (!force && typeof document !== "undefined" && document.visibilityState === "hidden")
      return;
    inFlightRef.current = true;
    try {
      const next = await listApps();
      if (!aliveRef.current)
        return;
      const serialized = JSON.stringify(next);
      if (serialized !== lastSerializedRef.current) {
        lastSerializedRef.current = serialized;
        setSnapshot(next);
      }
      // A scan error (an unreadable directory, a broken `apps.json`) is
      // reported next to the list rather than replacing it: the readable
      // apps are still worth showing.
      const nextError = next.error ?? null;
      setError(current => (current === nextError ? current : nextError));
    }
    catch (caught) {
      if (aliveRef.current) {
        const message = caught instanceof Error ? caught.message : String(caught);
        setError(current => (current === message ? current : message));
      }
    }
    finally {
      inFlightRef.current = false;
      if (aliveRef.current)
        setLoading(false);
    }
  }, []);

  useEffect(() => {
    aliveRef.current = true;
    if (!enabled) {
      // Apps are off: no scan, no poll, and nothing stale left on screen.
      lastSerializedRef.current = null;
      setSnapshot(null);
      setError(null);
      setLoading(false);
      return () => {
        aliveRef.current = false;
      };
    }
    // Coming back to the apps view should not show a five-second-old list.
    if (active)
      void load();
    if (!active) {
      return () => {
        aliveRef.current = false;
      };
    }
    setLoading(true);
    const timer = window.setInterval(() => void load(), POLL_MS);
    const onFocus = () => void load();
    const onAppsChanged = () => void load(true);
    const onVisibility = () => {
      if (document.visibilityState === "visible")
        void load();
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener(APPS_CHANGED_EVENT, onAppsChanged);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      aliveRef.current = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener(APPS_CHANGED_EVENT, onAppsChanged);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [enabled, active, load]);

  const reload = useCallback(() => void load(true), [load]);

  return { snapshot, loading, error, reload };
}
