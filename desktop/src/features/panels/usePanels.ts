import type { PanelsSnapshot } from "./panelsClient";
import { useCallback, useEffect, useRef, useState } from "react";
import { listPanels } from "./panelsClient";

/**
 * The panel list, kept fresh by polling.
 *
 * Polling rather than a watcher: panels are created by an agent writing files,
 * so there is nobody to emit an event, and a directory scan is a few hundred
 * microseconds. The `notify` watcher the desktop already runs for workspaces is
 * recursive and much more expensive than this.
 *
 * Two guards keep the poll cheap while panels are enabled in the background:
 * it only runs while the panels view is on screen (`active`) and the window is
 * visible, and a scan whose result is byte-for-byte the previous one does not
 * replace the snapshot — the shell would otherwise re-render every 5 seconds
 * for nothing.
 *
 * `panels_list` never starts the panel service — the entry and the list must
 * work before anyone has opened a panel.
 */
const POLL_MS = 5000;

export interface PanelsState {
  snapshot: PanelsSnapshot | null;
  loading: boolean;
  error: string | null;
  reload: () => void;
}

export function usePanels(enabled: boolean, active = true): PanelsState {
  const [snapshot, setSnapshot] = useState<PanelsSnapshot | null>(null);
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
      const next = await listPanels();
      if (!aliveRef.current)
        return;
      const serialized = JSON.stringify(next);
      if (serialized !== lastSerializedRef.current) {
        lastSerializedRef.current = serialized;
        setSnapshot(next);
      }
      // A scan error (an unreadable directory, a broken `panels.json`) is
      // reported next to the list rather than replacing it: the readable
      // panels are still worth showing.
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
      // Panels are off: no scan, no poll, and nothing stale left on screen.
      lastSerializedRef.current = null;
      setSnapshot(null);
      setError(null);
      setLoading(false);
      return () => {
        aliveRef.current = false;
      };
    }
    // Coming back to the panels view should not show a five-second-old list.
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
  }, [enabled, active, load]);

  const reload = useCallback(() => void load(true), [load]);

  return { snapshot, loading, error, reload };
}
