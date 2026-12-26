import type { RemotePeer } from "../../../features/remote-peer/remotePeerClient";
import type { StoredThread } from "../../../integrations/storage/threadStore";
import { useLayoutEffect, useState } from "react";
import { useCouncil } from "../../../features/council/useCouncil";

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
