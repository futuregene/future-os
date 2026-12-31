import type { CouncilDiscovery, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Tab } from "./navigation";
import type { Council } from "./useCouncil";
import { collectCouncilDiscovery } from "@future-os/remote-protocol";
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
  const [data, setData] = useState<CouncilDiscovery>();
  // Chat can mount before the first full board. Seed the visit exactly once.
  if (!data && snapshot?.discovery)
    setData({ ...snapshot.discovery, groups: [] });
  const [loaded, setLoaded] = useState<CouncilSnapshot>();
  const [progress, setProgress] = useState<{ completed: number; total: number }>();
  const [showResults, setShowResults] = useState(false);
  const [command, setCommand] = useState<Command>();
  const [paidPending, setPaidPending] = useState(false);
  const [sequence, setSequence] = useState(0);
  const [pendingTarget, setPendingTarget] = useState<string>();
  const [failed, setFailed] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  // Continue a verified scan with the current board's reader, not the one
  // captured at page zero. A full pass may span several board refreshes.
  const readerRef = useRef({ inspect, snapshot });
  useLayoutEffect(() => {
    readerRef.current = { inspect, snapshot };
  }, [inspect, snapshot]);
  const flightRef = useRef(false);
  const epochRef = useRef(Symbol("discovery"));
  useLayoutEffect(() => {
    return () => {
      epochRef.current = Symbol("discovery");
    };
  }, []);
  useLayoutEffect(() => {
    if (!projects) {
      setLoaded(undefined);
      setShowResults(false);
    }
  }, [projects]);

  const decider = !!snapshot?.decider?.enabled;
  const discoveryRevision = snapshot?.defaultDiscovery === true && snapshot.decider?.enabled === true ? snapshot.decider.revision : undefined;
  const includeHistory = snapshot?.projectHistoryDiscovery === true;
  const consent = decider && data?.state === "new" && !pendingTarget && !paidPending;
  const generating = !dismissed && (paidPending || !!pendingTarget || command?.action === "restart" || (data?.state !== "ready" && data?.state !== "skipped"));
  const needsPage = projects && data?.state === "ready" && loaded !== snapshot;
  // Once a page has been verified, a newer board only refreshes it in the
  // background. Keep that list on screen instead of flashing the checking
  // placeholder on every snapshot change.
  const verifying = needsPage || !!command || paidPending || !!council.problem;
  const loading = !!command || paidPending || (needsPage && loaded === undefined) || !!council.problem;
  const waiting = generating && !consent && (!!pendingTarget || data?.state !== "error");
  async function execute(request: Command | { action: "start" | "restart"; discoveryRevision: number; includeProjectNames: true; includeProjectHistory?: true }) {
    if (flightRef.current)
      return;
    flightRef.current = true;
    const epoch = epochRef.current;
    const { generation, targetId } = data!;
    const paid = "discoveryRevision" in request;
    if (paid) {
      setPaidPending(true);
      setDismissed(false);
      setFailed(false);
    }
    let collecting: CouncilDiscovery | undefined;
    try {
      // A competing restart can return another reader’s results. Validate
      // the requested project and each suggestion before reading more pages.
      const expected = request.action === "poll" || request.action === "skip" ? pendingTarget ?? targetId : pendingTarget;
      function checked(view: CouncilSnapshot) {
        const page = view.discovery;
        if (!page || page.state === "new")
          throw new Error("COUNCIL_UNAVAILABLE");
        if (page.state !== "skipped" && page.targetId !== expected)
          throw new Error("COUNCIL_CONFLICT");
        for (const group of page.groups) {
          if (page.targetId && group.projectId !== page.targetId)
            throw new Error("COUNCIL_CONFLICT");
          if ((page.targetId || group.generation !== undefined) && group.generation !== page.generation)
            throw new Error("COUNCIL_CONFLICT");
        }
        return page;
      }
      const first = await inspect({ op: "discoverProjects", generation, ...request }, checked);
      if (epoch !== epochRef.current)
        return;
      // The host may have finished before Skip reached it. Leave the reader
      // without fetching additional pages or displaying a partial review.
      if (request.action === "skip" || first.state === "skipped") {
        setPendingTarget(undefined);
        setData({ ...first, groups: [] });
        setLoaded(undefined);
        setDismissed(true);
        if (generating || request.action === "skip")
          navigate(snapshot?.chat ? "chat" : "today");
        return;
      }
      // Each read rechecks the host, login scope and board epoch via inspect.
      // Never carry a start/restart grant onto a subsequent page.
      if (first.state === "ready")
        collecting = first;
      // The collector requests the next batch only after validating the last.
      // Count those batches without publishing partial suggestions or rerendering
      // the existing list during a background refresh.
      let completed = 0;
      const next = await collectCouncilDiscovery(first, async (page) => {
        if (epoch !== epochRef.current)
          return;
        if (loading)
          setProgress({ completed: ++completed, total: first.pages });
        return readerRef.current.inspect({ op: "discoverProjects", action: "poll", generation: first.generation, page }, checked);
      });
      if (epoch !== epochRef.current)
        return;
      setPendingTarget(undefined);
      setData(next);
      setLoaded(readerRef.current.snapshot);
      if ((generating || paid) && next.state === "ready") {
        // Open the results on return from a scan, not on ordinary tab visits.
        setShowResults(true);
        navigate("projects");
      }
    }
    catch (error) {
      // A refresh invalidates inspect. Read again for ordinary requests, but
      // never replay a paid command whose outcome is unknown.
      if (epoch !== epochRef.current || (!paid && !collecting && error instanceof Error && error.message === "COUNCIL_STALE"))
        return;
      // A failed page must not expose a partial list or turn Retry into
      // another start. Retain just the poll cursor of the acknowledged scan.
      if (collecting) {
        setData({ ...collecting, count: 0, page: 0, groups: [] });
        setLoaded(undefined);
        if (generating || paid)
          navigate("projects");
      }
      setCommand(undefined);
      // Keep Retry visible when a scan returns to Projects without a complete list.
      if (request.action === "restart" || (collecting && (generating || paid)))
        setShowResults(true);
      // Never retry a lost targeted restart as the old job's global command.
      // Retain the intended destination until a poll verifies it or we leave.
      setFailed(true);
    }
    finally {
      flightRef.current = false;
      setProgress(undefined);
      if (paid)
        setPaidPending(false);
      setCommand(current => current === command ? undefined : current);
    }
  }
  usePolling(() => {
    return execute(command ?? (data?.state === "new" && !pendingTarget ? { action: "start" } : { action: "poll", page: 0 }));
  }, 1000, {
    enabled: !!data && visible && !settings && writable && !failed && !paidPending && (!!command || waiting || needsPage),
    deps: [sequence],
  });

  if (!data)
    return;
  function run(next: Command) {
    // Ignore a late running poll, but let an initial start supply its token.
    if (next.action === "skip" && data?.state === "running")
      epochRef.current = Symbol("discovery");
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
  const disabled = !writable || !!command || paidPending;
  // A paid scan belongs to this click only. Never queue its revision for a
  // polling tick, reconnect, or automatic retry after an ambiguous reply.
  const paidDisabled = disabled || !visible || settings || (needsPage && !failed);
  const paidScan = discoveryRevision === undefined || !Number.isSafeInteger(discoveryRevision) || discoveryRevision <= 0
    ? undefined
    : {
        revision: discoveryRevision,
        notice: includeHistory ? "scan.historyNotice" as const : "scan.paidNotice" as const,
        disabled: paidDisabled,
        confirm(action: "start" | "restart") {
          if (!paidDisabled)
            void execute({ action, discoveryRevision, includeProjectNames: true, ...(includeHistory && { includeProjectHistory: true as const }) });
        },
      };
  return {
    data,
    pendingTarget,
    target: snapshot?.projects.find(project => project.id === targetId),
    decider,
    consent,
    generating,
    showResults,
    failed,
    paidScan,
    paidPending,
    disabled,
    verifying,
    loading,
    progress,
    run,
    dismiss: () => {
      epochRef.current = Symbol("discovery");
      setCommand(undefined);
      setPendingTarget(undefined);
      setDismissed(true);
      navigate(snapshot?.chat ? "chat" : "today");
    },
  };
}

export type Discovery = NonNullable<ReturnType<typeof useDiscovery>>;
