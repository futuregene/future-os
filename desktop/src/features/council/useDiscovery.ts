import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Tab } from "./navigation";
import type { Council } from "./useCouncil";
import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { usePolling } from "../../lib/usePolling";

type Command = Pick<Extract<CouncilRequest, { op: "discoverProjects" }>, "action" | "page" | "projectId" | "projectRevision">;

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
  const [flashPending, setFlashPending] = useState(false);
  const [sequence, setSequence] = useState(0);
  const [pendingTarget, setPendingTarget] = useState<string>();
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

  const decider = !!snapshot?.decider?.enabled;
  const flashRevision = snapshot?.flashDiscovery === true && snapshot.decider?.enabled === true ? snapshot.decider.revision : undefined;
  const consent = decider && data?.state === "new" && !pendingTarget && !flashPending;
  const generating = !dismissed && (flashPending || !!pendingTarget || command?.action === "restart" || (data?.state !== "ready" && data?.state !== "skipped"));
  const needsPage = projects && data?.state === "ready" && loaded !== snapshot;
  const waiting = generating && !consent && (!!pendingTarget || data?.state !== "error");
  async function execute(request: Command | { action: "start" | "restart"; flashRevision: number }) {
    if (flightRef.current)
      return;
    flightRef.current = true;
    const epoch = epochRef.current;
    const { state, generation } = data!;
    const paid = "flashRevision" in request;
    if (paid) {
      setFlashPending(true);
      setDismissed(false);
      setFailed(false);
    }
    try {
      const next = await inspect({ op: "discoverProjects", generation, ...request }, view => view.discovery);
      if (epoch !== epochRef.current)
        return;
      if (!next || next.state === "new")
        throw new Error("COUNCIL_UNAVAILABLE");
      // A competing restart can return the other reader’s current page. Never
      // present it as the result of this project’s search or offer to append it.
      const expected = request.action === "skip" ? undefined : pendingTarget ?? (state === "running" && request.action === "poll" ? data!.targetId : undefined);
      if ((expected && next.targetId !== expected) || (next.targetId && next.groups.some(group => group.projectId !== next.targetId || group.generation !== next.generation)))
        throw new Error("COUNCIL_CONFLICT");
      setPendingTarget(undefined);
      setData(next);
      setLoaded(snapshot);
      if (next.state === "skipped")
        navigate("today");
      else if ((generating || paid) && next.state === "ready")
        navigate("projects");
    }
    catch (error) {
      // A refresh invalidates inspect. Read again for ordinary requests, but
      // never replay a paid command whose outcome is unknown.
      if (epoch !== epochRef.current || (!paid && error instanceof Error && error.message === "COUNCIL_STALE"))
        return;
      setCommand(undefined);
      // Never retry a lost targeted restart as the old job's global command.
      // Retain the intended destination until a poll verifies it or we leave.
      setFailed(true);
    }
    finally {
      flightRef.current = false;
      if (paid)
        setFlashPending(false);
      setCommand(current => current === command ? undefined : current);
    }
  }
  usePolling(() => {
    const { state, page } = data!;
    return execute(command ?? (pendingTarget ? { action: "poll", page: 0 } : state === "new" ? { action: "start" } : { action: "poll", page }));
  }, 1000, {
    enabled: !!data && visible && !settings && writable && !failed && !flashPending && (!!command || waiting || needsPage),
    deps: [sequence],
  });

  if (!data)
    return;
  function run(next: Command) {
    if (next.projectId) {
      // Leave the project and release its memory scope in the same render.
      // If a board refresh races the restart, poll rather than starting twice.
      council.setProject(undefined);
      navigate("projects");
      setPendingTarget(next.projectId);
    }
    setDismissed(false);
    setFailed(false);
    setCommand(next);
    setSequence(n => n + 1);
  }
  const targetId = pendingTarget ?? data.targetId;
  const disabled = !writable || !!command || flashPending;
  // A paid scan belongs to this click only. Never queue its revision for a
  // polling tick, reconnect, or automatic retry after an ambiguous reply.
  const flashDisabled = disabled || !visible || settings || (needsPage && !failed);
  const flash = flashRevision === undefined || !Number.isSafeInteger(flashRevision) || flashRevision < 0
    ? undefined
    : {
        revision: flashRevision,
        disabled: flashDisabled,
        confirm(action: "start" | "restart") {
          if (!flashDisabled)
            void execute({ action, flashRevision });
        },
      };
  return {
    data,
    pendingTarget,
    target: snapshot?.projects.find(project => project.id === targetId),
    decider,
    consent,
    generating,
    failed,
    flash,
    flashPending,
    disabled,
    loading: !!command || flashPending || needsPage || !!council.problem,
    run,
    dismiss: () => {
      epochRef.current = Symbol("discovery");
      setCommand(undefined);
      setPendingTarget(undefined);
      setDismissed(true);
      navigate("today");
    },
  };
}

export type Discovery = NonNullable<ReturnType<typeof useDiscovery>>;
