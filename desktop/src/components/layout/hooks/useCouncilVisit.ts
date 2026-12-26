import type { RemotePeer } from "../../../features/remote-peer/remotePeerClient";
import type { StoredThread } from "../../../integrations/storage/threadStore";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { useCouncil } from "../../../features/council/useCouncil";

// A late status response is never a navigation request. Wait only for the
// initial pairing pass and first verified status, while the launch is idle.
export function useCouncilStartup(council: ReturnType<typeof useCouncil>, launching: boolean, idle: boolean, open: (section: "council") => void) {
  const doneRef = useRef(false);
  const cancel = useCallback(() => {
    doneRef.current = true;
  }, []);
  const { startup, problem, target } = council;
  const waiting = problem === "checking" || (!!target && launching && (problem === "offline" || problem === "revoked"));
  useLayoutEffect(() => {
    const navigation = performance.getEntriesByType?.("navigation")[0] as PerformanceNavigationTiming | undefined;
    if (!idle || document.hidden || location.search || location.hash || (navigation && navigation.type !== "navigate"))
      cancel();
    if (doneRef.current)
      return;
    if (!waiting) {
      cancel();
      if (startup)
        open("council");
      return;
    }
    const events = ["pointerdown", "keydown", "input", "click", "wheel", "hashchange", "popstate", "visibilitychange"];
    events.forEach(name => window.addEventListener(name, cancel, true));
    return () => events.forEach(name => window.removeEventListener(name, cancel, true));
  }, [idle, waiting, startup, cancel, open]);
  return cancel;
}

type Destination = { desktopId: string; sessionId: string } | { threadId: string; sessionId: string };

/**
 * Keep exactly one reader mounted while looking at its source. The Book
 * instance belongs to a single login, pairing and scope, even across polls.
 */
export function useCouncilVisit(authenticated: boolean, identity: string | null, peers: RemotePeer[], open: boolean, inThread: boolean, local: StoredThread | null, remote: { desktopId: string; sessionId: string } | null) {
  const [visit, setVisit] = useState<{ book: ReturnType<typeof useCouncil>["book"]; destination: Destination }>();
  const council = useCouncil(authenticated, identity, peers, open || !!visit);
  const to = visit?.destination;
  const visiting = !!(inThread && to && council.enabled && council.book && council.book === visit.book
    && ("desktopId" in to
      ? council.peer?.desktopId === to.desktopId && remote?.desktopId === to.desktopId && remote.sessionId === to.sessionId
      : !remote && !council.target && local?.id === to.threadId && local.agentSessionId === to.sessionId));
  useLayoutEffect(() => {
    if (visit && !visiting)
      setVisit(undefined);
  }, [visit, visiting]);
  function remember(destination: Destination) {
    setVisit({ book: council.book, destination });
  }
  return { council, visiting, remember };
}
