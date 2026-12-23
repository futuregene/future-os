import type { AgentSessionUsage } from "../../integrations/agent/sessionUsage";
import { useEffect, useRef, useState } from "react";
import { parseSessionUsage } from "../../integrations/agent/sessionUsage";
import { requestRemotePeer } from "./remotePeerClient";

/**
 * One conversation's token usage and amount, as its host reports it.
 *
 * Read from the host's own session state (`get_state`), which is where this
 * app's header figure comes from too — the same source, so a remote
 * conversation's account book and the host's own cannot disagree.
 *
 * Fetched on demand rather than with the transcript: the figure is only ever
 * looked at when the dialog opens, and a state read on every streaming push
 * would be a request per delta.
 */
export function useRemoteUsage(
  desktopId: string,
  sessionId: string,
  enabled: boolean,
): { usage: AgentSessionUsage | undefined; loading: boolean; error: string | null } {
  const [usage, setUsage] = useState<AgentSessionUsage | undefined>(undefined);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /**
   * Which conversation the figures on screen belong to.
   *
   * A conversation's usage is its own, so a figure that outlives the conversation
   * it describes is one conversation's tokens under another's title — the same
   * class of mistake as one machine's facts under another's. Cleared when the
   * address changes, and kept while the *same* conversation is read again (a
   * re-read that briefly said "not reported" would be a worse answer than the
   * figure already on screen).
   */
  const addressedRef = useRef<string | null>(null);

  useEffect(() => {
    if (!enabled || !desktopId || !sessionId) {
      setUsage(undefined);
      setError(null);
      return;
    }
    const address = `${desktopId}::${sessionId}`;
    if (addressedRef.current !== address) {
      addressedRef.current = address;
      setUsage(undefined);
      setError(null);
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    void requestRemotePeer<Record<string, unknown>>(
      desktopId,
      { type: "get_state", sessionId },
      sessionId,
    ).then((state) => {
      // Absent on an older host, and on a session with nothing recorded yet: the
      // dialog then says so rather than showing a fabricated zero.
      if (!cancelled)
        setUsage(parseSessionUsage(state?.usage));
    }).catch((err: unknown) => {
      if (!cancelled)
        setError(err instanceof Error ? err.message : String(err));
    }).finally(() => {
      if (!cancelled)
        setLoading(false);
    });
    return () => {
      cancelled = true;
    };
  }, [desktopId, sessionId, enabled]);

  return { error, loading, usage };
}
