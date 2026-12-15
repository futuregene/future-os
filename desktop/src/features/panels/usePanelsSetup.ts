import type { PanelsSetupStatus } from "./panelsClient";
import { useCallback, useEffect, useRef, useState } from "react";
import { applyPanelsEnabled, panelsSetupStatus } from "./panelsClient";

/**
 * The server side of the panels switch in Settings.
 *
 * Turning panels on is not just a boolean: it installs the `future-panel` skill
 * and the starter panels, and it checks whether a TypeScript runtime is
 * available. When the switch is turned on and no runtime is found, the caller
 * is asked to start the setup conversation that installs one; a fresh app open
 * with panels already on only heals the files and reports the status — it must
 * not spawn a conversation every launch.
 */
export interface PanelsSetupState {
  status: PanelsSetupStatus | null;
  busy: boolean;
  error: string | null;
  /** Re-probe the runtime and re-read what is installed (no writes). */
  recheck: () => void;
}

export function usePanelsSetup({
  enabled,
  ready,
  onApplied,
  onNeedsRuntime,
}: {
  enabled: boolean;
  ready: boolean;
  /** Called after the switch was applied on disk (reload the panel list). */
  onApplied?: () => void;
  /** Called when panels are switched on without a usable runtime. */
  onNeedsRuntime?: () => void | Promise<void>;
}): PanelsSetupState {
  const [status, setStatus] = useState<PanelsSetupStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const appliedRef = useRef<boolean | null>(null);
  const runningRef = useRef(false);
  // The latest desired state when a toggle arrives while an apply is in
  // flight: the in-flight call finishes first, then this target is applied so
  // a quick on → off never leaves the disk in the state the user just left.
  const pendingRef = useRef<{ next: boolean; first: boolean } | null>(null);
  const aliveRef = useRef(true);
  const callbacksRef = useRef({ onApplied, onNeedsRuntime });
  callbacksRef.current = { onApplied, onNeedsRuntime };

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  const apply = useCallback(async (next: boolean, first: boolean) => {
    if (runningRef.current) {
      const pending = pendingRef.current;
      pendingRef.current = pending && pending.next === next
        ? { next, first: pending.first && first }
        : { next, first };
      return;
    }
    runningRef.current = true;
    setBusy(true);
    setError(null);
    try {
      // Reconcile the disk with the switch on every launch as well as on every
      // toggle: while panels are off the skill must not be visible to the
      // agent, and while they are on the skill and starter panels must exist.
      // Both directions are idempotent and write nothing when already right.
      const result = await applyPanelsEnabled(next);
      const superseded = pendingRef.current !== null && pendingRef.current.next !== next;
      if (!aliveRef.current || superseded)
        return;
      setStatus(result);
      callbacksRef.current.onApplied?.();
      // Only a deliberate turn-on asks for the setup conversation. A launch
      // that already has panels enabled just reports a missing runtime in
      // Settings, where the user can trigger the install.
      if (next && !result.runtime && !first)
        await callbacksRef.current.onNeedsRuntime?.();
    }
    catch (caught) {
      if (aliveRef.current && (pendingRef.current === null || pendingRef.current.next === next))
        setError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      runningRef.current = false;
      if (aliveRef.current)
        setBusy(false);
      const pending = pendingRef.current;
      pendingRef.current = null;
      if (pending && aliveRef.current && pending.next !== next)
        void apply(pending.next, pending.first);
    }
  }, []);

  useEffect(() => {
    if (!ready)
      return;
    if (appliedRef.current === enabled)
      return;
    const first = appliedRef.current === null;
    appliedRef.current = enabled;
    void apply(enabled, first);
  }, [ready, enabled, apply]);

  const recheck = useCallback(() => {
    void (async () => {
      try {
        const result = await panelsSetupStatus(appliedRef.current ?? enabled);
        if (!aliveRef.current)
          return;
        setStatus(result);
        setError(null);
      }
      catch (caught) {
        if (aliveRef.current)
          setError(caught instanceof Error ? caught.message : String(caught));
      }
    })();
  }, [enabled]);

  return { status, busy, error, recheck };
}
