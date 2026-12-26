import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Tab } from "./navigation";
import type { Council } from "./useCouncil";
import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { usePolling } from "../../lib/usePolling";

type Command = Pick<Extract<CouncilRequest, { op: "discoverProjects" }>, "action" | "page">;

function subscribe(notify: () => void) {
  document.addEventListener("visibilitychange", notify);
  return () => document.removeEventListener("visibilitychange", notify);
}

export function useReaderVisible() {
  return useSyncExternalStore(subscribe, () => !document.hidden);
}

// Mounted only in the reader, keyed by the host binding. The board supplies
// initial status; only an explicit discovery reply can advance this visit.
export function useDiscovery(council: Council, visible: boolean, projects: boolean, navigate: (tab: Tab) => void) {
  const { snapshot, writable, settings, inspect } = council;
  const [data, setData] = useState(snapshot?.discovery);
  const [loaded, setLoaded] = useState<CouncilSnapshot>();
  const [command, setCommand] = useState<Command>();
  const [sequence, setSequence] = useState(0);
  const [failed, setFailed] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const flightRef = useRef(false);
  const epochRef = useRef(Symbol("discovery"));
  useLayoutEffect(() => {
    return () => {
      epochRef.current = Symbol("discovery");
    };
  }, []);
  useLayoutEffect(() => {
    if (!projects)
      setLoaded(undefined);
  }, [projects]);

  const generating = !dismissed && (command?.action === "restart" || (data?.state !== "ready" && data?.state !== "skipped"));
  const needsPage = projects && data?.state === "ready" && loaded !== snapshot;
  const waiting = generating && data?.state !== "error";
  usePolling(async () => {
    if (flightRef.current)
      return;
    flightRef.current = true;
    const epoch = epochRef.current;
    const { state, generation, page } = data!;
    const request = command ?? (state === "new" ? { action: "start" } : { action: "poll", page });
    try {
      const next = await inspect({ op: "discoverProjects", generation, ...request }, view => view.discovery);
      if (epoch !== epochRef.current)
        return;
      if (!next || next.state === "new")
        throw new Error("COUNCIL_UNAVAILABLE");
      setData(next);
      setLoaded(snapshot);
      if (next.state === "skipped")
        navigate("today");
      else if (generating && next.state === "ready")
        navigate("projects");
    }
    catch (error) {
      // A simultaneous board refresh invalidates inspect. Keep the generation
      // and ask again rather than treating its status summary as completion.
      if (error instanceof Error && error.message === "COUNCIL_STALE")
        return;
      setCommand(undefined);
      setFailed(true);
    }
    finally {
      flightRef.current = false;
      setCommand(current => current === command ? undefined : current);
    }
  }, 1000, {
    enabled: !!data && visible && !settings && writable && !failed && (!!command || waiting || needsPage),
    deps: [sequence],
  });

  if (!data)
    return;
  function run(next: Command) {
    setDismissed(false);
    setFailed(false);
    setCommand(next);
    setSequence(n => n + 1);
  }
  return {
    data,
    generating,
    failed,
    disabled: !writable || !!command,
    loading: !!command || needsPage || !!council.problem,
    run,
    dismiss: () => {
      epochRef.current = Symbol("discovery");
      setCommand(undefined);
      setDismissed(true);
      navigate("today");
    },
  };
}

export type Discovery = NonNullable<ReturnType<typeof useDiscovery>>;
