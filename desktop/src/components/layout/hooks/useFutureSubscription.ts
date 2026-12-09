import type { FutureTokenPlan } from "../../../integrations/agent/providers";
import { useEffect, useState } from "react";
import { getFutureTokenPlan, peekFutureTokenPlan } from "../../../integrations/agent/providers";
import { onFutureEvent } from "../../../lib/futureEvents";

/**
 * The signed-in account's plan, or `null` when nothing is known — signed out,
 * or the platform could not be asked. The community edition still reads it:
 * the plan's `eligible_models` is what keeps plan models in the picker, and
 * hiding billing surfaces is the account menu's job, not this hook's.
 *
 * The whole snapshot is returned, not just `active`: the account menu names the
 * plan, and a caller that only gates on it reads `.active`. `null` means
 * unknown, so callers must not gate on it — a failed read must not look like a
 * missing subscription and lock models the account can actually call.
 *
 * One read per app session. It reuses the cached snapshot the account page
 * shows instead of fetching again, and drops that cache when the credential
 * changes or a run ends — the plan's window usage moves with every model call,
 * and a subscription can lapse between sessions.
 */
export function useFutureSubscription(enabled: boolean): FutureTokenPlan | null {
  const [plan, setPlan] = useState<FutureTokenPlan | null>(() => peekFutureTokenPlan());

  useEffect(() => {
    if (!enabled) {
      setPlan(null);
      return;
    }
    let cancelled = false;
    getFutureTokenPlan().then(
      (next) => {
        if (!cancelled)
          setPlan(next);
      },
      () => {
        if (!cancelled)
          setPlan(null);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [enabled]);

  // A credential change means the subscription belongs to an account that may
  // no longer be the one signed in; until the next read, nothing is known.
  useEffect(
    () => onFutureEvent("future-auth-changed", () => setPlan(null)),
    [],
  );

  useEffect(() => {
    if (!enabled)
      return;
    let cancelled = false;
    const unsubscribe = onFutureEvent("agent_end", () => {
      // Forced: the just-finished run may have been paid from a window that is
      // now used up, and a subscription bought while the app was open must stop
      // greying the picker without a restart.
      getFutureTokenPlan(true).then(
        (next) => {
          if (!cancelled)
            setPlan(next);
        },
        () => {
          if (!cancelled)
            setPlan(null);
        },
      );
    });
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, [enabled]);

  return plan;
}
