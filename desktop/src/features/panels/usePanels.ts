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

export function usePanels(enabled: boolean): PanelsState {
  const [snapshot, setSnapshot] = useState<PanelsSnapshot | null>(null);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const aliveRef = useRef(true);
  const inFlightRef = useRef(false);

  const load = useCallback(async () => {
    if (inFlightRef.current)
      return;
    inFlightRef.current = true;
    try {
      const next = await listPanels();
      if (!aliveRef.current)
        return;
      setSnapshot(next);
      // A scan error (an unreadable directory, a broken `panels.json`) is
      // reported next to the list rather than replacing it: the readable
      // panels are still worth showing.
      setError(next.error ?? null);
    }
    catch (caught) {
      if (aliveRef.current)
        setError(caught instanceof Error ? caught.message : String(caught));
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
      setSnapshot(null);
      setError(null);
      setLoading(false);
      return () => {
        aliveRef.current = false;
      };
    }
    setLoading(true);
    void load();
    const timer = window.setInterval(() => void load(), POLL_MS);
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => {
      aliveRef.current = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [enabled, load]);

  return { snapshot, loading, error, reload: () => void load() };
}
