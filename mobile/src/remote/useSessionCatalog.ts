import { eventPayload } from "@future-os/thread-projection";
import { CatalogVersionGate } from "@future-os/remote-client/catalogVersion";
import { applyCatalogDelta } from "@future-os/remote-client/catalogDelta";
import type {
  CatalogDeltaPacket,
  SnapshotVersion,
  CatalogRevisions,
  RemoteSession,
  RemoteWorkspace,
  SessionActivity,
  SessionsData,
  StreamEvent,
  ModelsData,
  RemoteModel,
  WorkspacesData,
} from "./types";
import { useCallback, useEffect, useRef, useState, type MutableRefObject, type SetStateAction } from "react";
import type { RemoteClient } from "./client";
import { detectFinished, effectiveRunStatus, sortPinnedFirst } from "./sessionStatus";

export type CatalogSyncState = Record<
  "sessions" | "workspaces" | "models" | "settings",
  "idle" | "syncing" | "ready" | "failed"
>;
const INITIAL_SYNC: CatalogSyncState = {
  sessions: "idle",
  workspaces: "idle",
  models: "idle",
  settings: "idle",
};
const MODEL_RECOVERY_DELAYS_MS = [1_000, 5_000, 15_000, 30_000] as const;
/** Must match `CATALOG_WINDOW_ROOTS` in remote-protocol: one window of the newest roots. */
const CATALOG_WINDOW_ROOTS = 50;

type SessionsWindow = { nextCursor?: string | null; totalRoots?: number | null };
type SessionWindowState = {
  pageCursor: string | null;
  totalRoots: number | null;
  loadingMore: boolean;
};

function rootCount(list: RemoteSession[]): number {
  const ids = new Set(list.map(row => row.sessionId));
  return list.filter(row => !row.parentSessionId || !ids.has(row.parentSessionId)).length;
}

/** Merge a windowed snapshot over rows the reader paged in beyond it. */
function mergeWindowRows(
  incoming: RemoteSession[],
  current: RemoteSession[],
  pagedIds: string[],
): { rows: RemoteSession[]; pagedIds: string[] } {
  const answered = new Set(incoming.map(row => row.sessionId));
  const held = new Map(current.map(row => [row.sessionId, row] as const));
  const carried: RemoteSession[] = [];
  for (const id of pagedIds) {
    const row = held.get(id);
    if (row && !answered.has(id)) carried.push(row);
  }
  return { rows: [...incoming, ...carried], pagedIds: carried.map(row => row.sessionId) };
}

/**
 * `root` plus every session below it in the local lineage. Cycle-safe: a
 * malformed parent loop ends once no session outside the set chains to it.
 * Pinned sessions are included — the pin moves a child in the sidebar, not in
 * the lineage the desktop deletes by.
 */
function subtreeSessionIds(sessions: RemoteSession[], root: string): Set<string> {
  const removed = new Set([root]);
  for (let grown = true; grown;) {
    grown = false;
    for (const session of sessions) {
      if (removed.has(session.sessionId)) continue;
      if (session.parentSessionId && removed.has(session.parentSessionId)) {
        removed.add(session.sessionId);
        grown = true;
      }
    }
  }
  return removed;
}

/**
 * The desktop's control-plane catalogue — sessions, workspaces, the model
 * list, approval settings — and the unread/rename bookkeeping that rides on
 * top of it. Isolated from connection lifecycle and the per-session timeline
 * so this is the only place that owns `sessions`-shaped state.
 *
 * `applySessionSnapshot` is the single commit point for a sessions list (from
 * either an explicit `list_sessions` request or the pushed NATS snapshot), so
 * title overrides, unread detection and pinned ordering stay consistent.
 */
export function useSessionCatalog(
  clientRef: MutableRefObject<RemoteClient | null>,
  selectedRef: MutableRefObject<string>,
  onFinished?: (session: RemoteSession) => void,
) {
  const [catalogSync, setCatalogSync] = useState<CatalogSyncState>(INITIAL_SYNC);
  const markSync = useCallback(
    (domain: keyof CatalogSyncState, state: CatalogSyncState[keyof CatalogSyncState]) =>
      setCatalogSync((current) =>
        current[domain] === state ? current : { ...current, [domain]: state },
      ),
    [],
  );
  const [sessions, setSessionsState] = useState<RemoteSession[]>([]);
  const [sessionWindow, setSessionWindowState] = useState<SessionWindowState>({
    pageCursor: null,
    totalRoots: null,
    loadingMore: false,
  });
  const sessionWindowRef = useRef<SessionWindowState>(sessionWindow);
  const updateSessionWindow = useCallback((patch: Partial<SessionWindowState>) => {
    const next = { ...sessionWindowRef.current, ...patch };
    sessionWindowRef.current = next;
    setSessionWindowState(next);
  }, []);
  const pagedIdsRef = useRef<string[]>([]);
  const workspacesFlightRef = useRef<{
    client: RemoteClient;
    epoch: number;
    promise: Promise<void>;
  } | null>(null);
  const [unreadSessions, setUnreadSessions] = useState<Set<string>>(() => new Set());
  const [workspaces, setWorkspacesLocal] = useState<RemoteWorkspace[]>([]);
  const [models, setModels] = useState<RemoteModel[]>([]);
  const [approvalTier, setApprovalTier] = useState("off");
  const [sandboxAvailable, setSandboxAvailable] = useState(false);
  const [sandboxCode, setSandboxCode] = useState<string>();
  const [titleOverrides, setTitleOverridesState] = useState<Record<string, string>>({});
  const versionGate = useRef(new CatalogVersionGate());
  const authenticatedEpoch = useRef<string | undefined>(undefined);
  const catalogEpoch = useRef(0);
  const revisions = useRef({ sessions: 0, workspaces: 0, settings: 0 });
  const sessionsRef = useRef<RemoteSession[]>([]);
  const lastStatusRef = useRef<Record<string, string | undefined>>({});
  const liveRuns = useRef(new Map<string, string>());
  const notifiedRuns = useRef(new Set<string>());
  const rememberRun = useCallback((key: string) => {
    notifiedRuns.current.add(key);
    if (notifiedRuns.current.size > 512) notifiedRuns.current.delete(notifiedRuns.current.values().next().value!);
  }, []);

  // Live terminal events cover runs too short to appear as running in a
  // catalogue snapshot. Historical replay does not call this entry point.
  const observeRunEvent = useCallback((event: StreamEvent, sessionId: string) => {
    if (!event.runId || !sessionId || (event.type !== "agent_start" && event.type !== "agent_end")) return;
    const key = JSON.stringify([sessionId, event.runId]);
    if (notifiedRuns.current.has(key)) return;
    if (event.type === "agent_start") {
      liveRuns.current.set(sessionId, key);
      return;
    }
    if (event.type !== "agent_end") return;
    let data: { state?: string; reason?: string; error?: unknown };
    try { data = eventPayload(event, event.data) as typeof data; } catch { return; }
    if (!data || typeof data !== "object" || Array.isArray(data)) return;
    rememberRun(key);
    liveRuns.current.set(sessionId, key);
    const failed = Boolean(data.error) || data.reason === "incomplete"
      || (data.state !== undefined && data.state !== "completed");
    const status = data.state === "cancelled" ? "cancelled" : failed ? "failed" : "completed";
    lastStatusRef.current[sessionId] = status;
    if (status === "cancelled") return;
    const session = sessionsRef.current.find(item => item.sessionId === sessionId);
    onFinished?.({
      sessionId, threadId: "", title: "", ...session, status, streaming: false,
    });
    if (sessionId !== selectedRef.current) {
      setUnreadSessions(previous => new Set([...previous, sessionId]));
    }
  }, [onFinished, rememberRun, selectedRef]);
  const titleOverridesRef = useRef<Record<string, string>>({});
  const setTitleOverrides = useCallback((update: SetStateAction<Record<string, string>>) => {
    const next = typeof update === "function" ? update(titleOverridesRef.current) : update;
    titleOverridesRef.current = next;
    setTitleOverridesState(next);
  }, []);
  const modelsRef = useRef<RemoteModel[]>([]);
  const sessionRefreshRef = useRef<{
    client: RemoteClient;
    epoch: number;
    dirty: boolean;
    /** Whether the flight in progress is a self-heal read (see `readSessions`). */
    keepOptimistic: boolean;
    promise: Promise<void>;
  } | null>(null);
  const modelRecoveryRef = useRef<{
    generation: number;
    timer: ReturnType<typeof setTimeout> | null;
  }>({ generation: 0, timer: null });

  const setCatalogEpoch = useCallback((epoch: string | undefined) => {
    if (authenticatedEpoch.current !== epoch) {
      authenticatedEpoch.current = epoch;
      catalogEpoch.current += 1;
      modelRecoveryRef.current.generation += 1;
      setCatalogSync(INITIAL_SYNC);
    }
    versionGate.current.authenticate(epoch);
  }, []);

  useEffect(() => {
    modelsRef.current = models;
  }, [models]);

  // A second packet can arrive before React commits the first. Advance the
  // merge base with the version gate, not one render later: otherwise an
  // unrelated delta can restore a running row whose terminal we just applied.
  const setSessions = useCallback((update: SetStateAction<RemoteSession[]>) => {
    const next = typeof update === "function" ? update(sessionsRef.current) : update;
    sessionsRef.current = next;
    setSessionsState(next);
  }, []);

  useEffect(
    () => () => {
      catalogEpoch.current += 1;
      modelRecoveryRef.current.generation += 1;
      if (modelRecoveryRef.current.timer) clearTimeout(modelRecoveryRef.current.timer);
      modelRecoveryRef.current.timer = null;
    },
    [],
  );

  /**
   * Everything that happens once a catalogue's *content* is settled: the version
   * bookkeeping, the finished-run detection every reminder hangs off, and the
   * state the screens render.
   *
   * Shared by the snapshot path and the delta path on purpose. They differ in how
   * they arrive at the rows — a whole list, or a merge into the rows already held
   * — and not at all in what a row means afterwards: a run that completed while
   * either packet was in flight must be reported once, by the same rule.
   */
  const commitSessions = useCallback((decorated: RemoteSession[]) => {
      markSync("sessions", "ready");
      revisions.current.sessions += 1;
      const { finished, next } = detectFinished(
        lastStatusRef.current,
        decorated.map(session => ({ ...session, status: effectiveRunStatus(session.status, session.streaming) })),
      );
      lastStatusRef.current = next;
      setSessions(decorated);
      // Completion reminders include the open conversation. Only unread dots
      // exclude it; watching a task is not a reason to silence its completion.
      for (const id of finished) {
        const session = decorated.find(item => item.sessionId === id);
        const run = liveRuns.current.get(id);
        if (session && (!run || !notifiedRuns.current.has(run))) {
          if (run) rememberRun(run);
          onFinished?.(session);
        }
      }
      for (const session of decorated) {
        if (!session.streaming && ["completed", "failed", "cancelled"].includes(session.status ?? "")) {
          liveRuns.current.delete(session.sessionId);
        }
      }
      const unread = finished.filter(id => id !== selectedRef.current);
      if (unread.length > 0) {
        setUnreadSessions((prev) => {
          const nextUnread = new Set(prev);
          for (const id of unread) nextUnread.add(id);
          return nextUnread;
        });
      }
    },
    [selectedRef, markSync, onFinished, rememberRun, setSessions],
  );

  /** An optimistic title wins over the host's copy until the host confirms it. */
  const decorateSessions = useCallback((list: RemoteSession[]): RemoteSession[] => {
    const overrides = titleOverridesRef.current;
    return list.map((session) => ({
      ...session,
      title: overrides[session.sessionId] ?? session.title,
    }));
  }, []);

  const applySessionSnapshot = useCallback(
    (
      list: RemoteSession[],
      version?: SnapshotVersion,
      // undefined = push, null = self-heal read that preserves optimistic titles.
      overridesAtRead?: Record<string, string> | null,
      window?: SessionsWindow,
    ) => {
      // A fresh read may repeat the current version yet still confirm that an
      // optimistic title should be retired. Pushes retain strict deduplication.
      if (!versionGate.current.accept("sessions", version, overridesAtRead !== undefined)) return false;
      if (overridesAtRead && titleOverridesRef.current === overridesAtRead) {
        setTitleOverrides({});
      } else {
        const current = titleOverridesRef.current;
        const confirmed = list.filter(session => current[session.sessionId] !== undefined && current[session.sessionId] === session.title);
        if (confirmed.length) {
          const next = { ...current };
          for (const session of confirmed) delete next[session.sessionId];
          setTitleOverrides(next);
        }
      }
      const windowed = window !== undefined
        && (window.nextCursor !== undefined || window.totalRoots !== undefined);
      let merged = list;
      if (windowed) {
        const previousPaged = pagedIdsRef.current;
        const hadPaged = previousPaged.length > 0;
        const result = mergeWindowRows(list, sessionsRef.current, previousPaged);
        merged = result.rows;
        pagedIdsRef.current = result.pagedIds;
        updateSessionWindow({
          pageCursor: hadPaged
            ? (sessionWindowRef.current.pageCursor ?? null)
            : (window?.nextCursor ?? null),
          totalRoots: window?.totalRoots !== undefined
            ? window.totalRoots
            : sessionWindowRef.current.totalRoots,
        });
      } else {
        pagedIdsRef.current = [];
        updateSessionWindow({ pageCursor: null, totalRoots: null, loadingMore: false });
      }
      commitSessions(decorateSessions(merged));
      return true;
    },
    [commitSessions, decorateSessions, setTitleOverrides, updateSessionWindow],
  );

  // A partial update cannot account for skipped revisions. Leave the gate
  // behind so the heartbeat pulls a fresh window even if other conversations
  // keep producing activity after a completion packet was lost.
  const acceptPartial = useCallback((version?: SnapshotVersion) => {
    const gate = versionGate.current;
    if (version && version.revision !== gate.revision("sessions") + 1) return false;
    return gate.accept("sessions", version);
  }, []);

  /**
   * Apply a row-level catalogue packet, for a connection that declared
   * `catalog_delta_v1`.
   *
   * The merge itself is the client package's `applyCatalogDelta`, which is where
   * the one rule that makes this lane safe lives: a row the packet does not
   * mention is kept, and removals are only ever the ids it names. What happens
   * here is the same commit a snapshot goes through, so a run that finished in
   * the few rows that arrived is reported exactly as it would be from a
   * snapshot.
   */
  const applySessionDelta = useCallback(
    (packet: CatalogDeltaPacket): boolean => {
      const accepted = packet.full
        ? versionGate.current.accept("sessions", packet.version)
        : acceptPartial(packet.version);
      if (!accepted) return false;
      const windowed = packet.nextCursor !== undefined || packet.totalRoots !== undefined;
      let merged = applyCatalogDelta(sessionsRef.current, packet);
      if (packet.full) {
        if (windowed) {
          const previousPaged = pagedIdsRef.current;
          const hadPaged = previousPaged.length > 0;
          const removed = new Set(packet.removed ?? []);
          const held = new Map(sessionsRef.current.map(row => [row.sessionId, row] as const));
          const answered = new Set(merged.map(row => row.sessionId));
          const carried = previousPaged
            .filter(id => !removed.has(id) && !answered.has(id))
            .map(id => held.get(id))
            .filter((row): row is RemoteSession => row !== undefined);
          merged = [...merged, ...carried];
          pagedIdsRef.current = carried.map(row => row.sessionId);
          updateSessionWindow({
            pageCursor: hadPaged
              ? (sessionWindowRef.current.pageCursor ?? null)
              : (packet.nextCursor ?? null),
            totalRoots: packet.totalRoots !== undefined
              ? packet.totalRoots
              : sessionWindowRef.current.totalRoots,
          });
        } else {
          pagedIdsRef.current = [];
          updateSessionWindow({ pageCursor: null, totalRoots: null, loadingMore: false });
        }
      } else if (windowed) {
        updateSessionWindow({
          ...(packet.totalRoots !== undefined ? { totalRoots: packet.totalRoots } : {}),
          ...(packet.nextCursor !== undefined && pagedIdsRef.current.length === 0
            ? { pageCursor: packet.nextCursor ?? null }
            : {}),
        });
      }
      commitSessions(decorateSessions(merged));
      return true;
    },
    [acceptPartial, commitSessions, decorateSessions, updateSessionWindow],
  );

  /**
   * Apply a catalog activity packet: the rows whose ordering timestamp moved.
   *
   * Only the rows this catalogue already holds are touched, and only their
   * `lastMessageAt`. A packet is not a snapshot — it cannot add, remove or
   * rename a row — so it must not go through `applySessionSnapshot`, which
   * reads its list as the whole catalogue and would therefore treat the other
   * rows' absence as a deletion. A session the catalogue has not learned about
   * yet is left for the structural snapshot the host pushes when it appears.
   *
   * The version gate is the same one snapshots use: the host bumps the revision
   * for a packet exactly as it does for a snapshot, which is what makes a lost
   * packet visible on the next presence heartbeat (the client then pulls the
   * catalogue itself) and rejects a repeated or out-of-order one.
   */
  const applySessionActivity = useCallback(
    (activity: SessionActivity[], version?: SnapshotVersion): boolean => {
      if (!acceptPartial(version)) return false;
      if (activity.length === 0) return true;
      const moved = new Map<string, number>();
      for (const row of activity) {
        if (typeof row?.sessionId === "string" && Number.isSafeInteger(row.lastMessageAt))
          moved.set(row.sessionId, row.lastMessageAt);
      }
      if (moved.size === 0) return true;
      setSessions((current) => {
        let changed = false;
        const next = current.map((session) => {
          const at = moved.get(session.sessionId);
          if (at === undefined || session.lastMessageAt === at) return session;
          changed = true;
          return { ...session, lastMessageAt: at };
        });
        return changed ? next : current;
      });
      return true;
    },
    [acceptPartial, setSessions],
  );

  /**
   * Re-read the catalogue.
   *
   * `keepOptimistic` decides what this read may do to a locally set title. A
   * read started right after a rename was acknowledged (`rename` below) may
   * retire the overlay outright — the desktop has already mirrored the name. A
   * read the *client* started on its own clock (the slow self-heal) must not:
   * that one can arrive while the rename is still in flight, and clearing the
   * overlay there would put the old title back on screen. It passes no
   * `overridesAtRead`, so the same code path keeps every overlay the desktop has
   * not confirmed yet.
   */
  const readSessions = useCallback(async (keepOptimistic = false) => {
    const client = clientRef.current;
    if (!client) return;
    const epoch = catalogEpoch.current;
    const revision = ++revisions.current.sessions;
    const overridesAtRead = keepOptimistic ? null : titleOverridesRef.current;
    markSync("sessions", "syncing");
    try {
      const response = await client.requestRetry<SessionsData>(
        { type: "list_sessions", limit: CATALOG_WINDOW_ROOTS },
        "list",
      );
      if (
        clientRef.current !== client ||
        catalogEpoch.current !== epoch ||
        (!response.data.version && revisions.current.sessions !== revision)
      )
        return;
      const data = response.data;
      const windowed = data.windowed === true
        || data.nextCursor !== undefined
        || data.totalRoots !== undefined;
      applySessionSnapshot(
        data.sessions ?? [],
        data.version,
        overridesAtRead,
        windowed
          ? { nextCursor: data.nextCursor ?? null, totalRoots: data.totalRoots ?? null }
          : undefined,
      );
      markSync("sessions", "ready");
    } catch {
      if (
        clientRef.current === client &&
        catalogEpoch.current === epoch &&
        revisions.current.sessions === revision
      )
        markSync("sessions", "failed");
      // If the connection has gone (refresh/reconnect cycle), swallow
      // the error — the reconnect handler will re-fetch.
    }
  }, [applySessionSnapshot, clientRef, markSync]);

  // Coalesce terminal/approval bursts without losing a change that arrived
  // after the in-flight server snapshot: one trailing read refreshes it.
  const refreshSessions = useCallback(
    (options?: { keepOptimistic?: boolean }): Promise<void> => {
      const keepOptimistic = options?.keepOptimistic === true;
      const client = clientRef.current;
      if (!client) return Promise.resolve();
      const epoch = catalogEpoch.current;
      const pending = sessionRefreshRef.current;
      if (pending?.client === client && pending.epoch === epoch) {
        pending.dirty = true;
        // A self-heal read must not be upgraded into an authoritative one (nor
        // the reverse) by whichever call happened to coalesce into it.
        pending.keepOptimistic = pending.keepOptimistic && keepOptimistic;
        return pending.promise;
      }
      const flight = {
        client,
        epoch,
        dirty: false,
        keepOptimistic,
        promise: Promise.resolve(),
      };
      sessionRefreshRef.current = flight;
      flight.promise = (async () => {
        do {
          flight.dirty = false;
          await readSessions(flight.keepOptimistic);
        } while (flight.dirty && clientRef.current === client && catalogEpoch.current === epoch);
      })().finally(() => {
        if (sessionRefreshRef.current === flight) sessionRefreshRef.current = null;
      });
      return flight.promise;
    },
    [clientRef, readSessions],
  );

  /**
   * Walk the windowed catalogue one more page. The first page is the newest
   * 50 conversation roots; older rows arrive only when the reader asks for
   * them, and keep their place across later window snapshots (see
   * `pagedIdsRef`).
   */
  const loadMoreSessions = useCallback(async (): Promise<void> => {
    const client = clientRef.current;
    const state = sessionWindowRef.current;
    if (!client || state.loadingMore) return;
    const cursor = state.pageCursor;
    if (!cursor) return;
    const epoch = catalogEpoch.current;
    updateSessionWindow({ loadingMore: true });
    try {
      const response = await client.requestRetry<SessionsData>(
        { type: "list_sessions", limit: CATALOG_WINDOW_ROOTS, cursor },
        "list",
      );
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      const page = response.data;
      const current = sessionsRef.current;
      const held = new Set(current.map(session => session.sessionId));
      const added = (page.sessions ?? []).filter(session => !held.has(session.sessionId));
      if (added.length > 0) {
        pagedIdsRef.current = [...pagedIdsRef.current, ...added.map(session => session.sessionId)];
        commitSessions(decorateSessions([...current, ...added]));
      }
      updateSessionWindow({
        pageCursor: page.nextCursor ?? null,
        totalRoots: page.totalRoots !== undefined
          ? page.totalRoots
          : sessionWindowRef.current.totalRoots,
        loadingMore: false,
      });
    } catch {
      if (clientRef.current === client && catalogEpoch.current === epoch)
        updateSessionWindow({ loadingMore: false });
    }
  }, [clientRef, commitSessions, decorateSessions, updateSessionWindow]);

  const refreshModels = useCallback(async () => {
    markSync("models", "syncing");
    const recovery = modelRecoveryRef.current;
    recovery.generation += 1;
    const generation = recovery.generation;
    if (recovery.timer) clearTimeout(recovery.timer);
    recovery.timer = null;

    // Resolve the immediate probe before returning, then continue a bounded
    // background recovery while the desktop Agent warms. A later refresh or
    // reconnect invalidates this generation, so stale timers cannot overwrite a
    // newer catalogue.
    const run = async (attempt: number): Promise<void> => {
      if (modelRecoveryRef.current.generation !== generation) return;
      const client = clientRef.current;
      if (!client) return;
      let list: RemoteModel[] | null = null;
      let allModelsHidden = false;
      try {
        const { data } = await client.requestRetry<ModelsData>({ type: "list_models" }, "list");
        list = data.models ?? [];
        allModelsHidden = data.allModelsHidden === true;
      } catch {
        // A connection or Agent warm-up failure shares the same bounded retry.
      }
      if (modelRecoveryRef.current.generation !== generation || clientRef.current !== client)
        return;
      if (list && (list.length > 0 || allModelsHidden)) {
        setModels(list);
        markSync("models", "ready");
        return;
      }
      const delay = MODEL_RECOVERY_DELAYS_MS[attempt];
      if (delay === undefined) {
        // Preserve a previously usable catalogue through a transient outage.
        if (modelsRef.current.length === 0) setModels([]);
        markSync("models", "failed");
        return;
      }
      modelRecoveryRef.current.timer = setTimeout(() => {
        modelRecoveryRef.current.timer = null;
        void run(attempt + 1);
      }, delay);
    };
    await run(0);
  }, [clientRef, markSync]);

  const refreshSettings = useCallback(async () => {
    const client = clientRef.current;
    if (!client) return;
    const epoch = catalogEpoch.current;
    const revision = ++revisions.current.settings;
    markSync("settings", "syncing");
    try {
      const data = await client.requestRetry<{
        approvalTier: string;
        sandboxAvailable: boolean;
        sandboxCode?: string;
      }>({ type: "get_settings" }, "list");
      if (
        clientRef.current !== client ||
        catalogEpoch.current !== epoch ||
        revisions.current.settings !== revision
      )
        return;
      markSync("settings", "ready");
      setApprovalTier(data.data.approvalTier);
      setSandboxAvailable(data.data.sandboxAvailable);
      setSandboxCode(typeof data.data.sandboxCode === "string" ? data.data.sandboxCode : undefined);
    } catch {
      if (
        clientRef.current === client &&
        catalogEpoch.current === epoch &&
        revisions.current.settings === revision
      )
        markSync("settings", "failed");
      // Keep the previous tier on a failed read.
    }
  }, [clientRef, markSync]);

  const refreshWorkspaces = useCallback(async () => {
    const client = clientRef.current;
    if (!client) return;
    const epoch = catalogEpoch.current;
    const pending = workspacesFlightRef.current;
    if (pending?.client === client && pending.epoch === epoch) return pending.promise;
    const revision = ++revisions.current.workspaces;
    const flight = {
      client,
      epoch,
      promise: Promise.resolve(),
    };
    workspacesFlightRef.current = flight;
    flight.promise = (async () => {
      markSync("workspaces", "syncing");
      try {
        const response = await client.requestRetry<WorkspacesData>(
          { type: "list_workspaces" },
          "list",
        );
        if (
          clientRef.current !== client ||
          catalogEpoch.current !== epoch ||
          (!response.data.version && revisions.current.workspaces !== revision)
        )
          return;
        if (versionGate.current.accept("workspaces", response.data.version))
          setWorkspacesLocal(response.data.workspaces ?? []);
        markSync("workspaces", "ready");
      } catch {
        if (
          clientRef.current === client &&
          catalogEpoch.current === epoch &&
          revisions.current.workspaces === revision
        )
          markSync("workspaces", "failed");
        // Keep the last snapshot on a failed read. Not flashing the catalogue
        // empty is the point: the desktop no longer re-sends a baseline on a timer,
        // so the recovery path is the next presence heartbeat's revision asking for
        // a fresh pull — not a retry loop that would blank the list in the meantime.
      } finally {
        if (workspacesFlightRef.current === flight) workspacesFlightRef.current = null;
      }
    })();
    return flight.promise;
  }, [clientRef, markSync]);

  /**
   * Reconcile a presence heartbeat's catalog revisions against what this client
   * has actually applied.
   *
   * This is the replacement for the desktop's old "re-send every unchanged
   * snapshot every 20s" self-heal: a heartbeated revision newer than the applied
   * one proves the pushed snapshot was lost on the at-most-once event lane, so
   * the client pulls the catalogue itself.
   *
   * Applied immediately rather than debounced. The heartbeat and the snapshot
   * are published by different desktop tasks, so whichever arrives first wins
   * and the loser is rejected by the version gate — at most one fetch per
   * change, never a duplicate. A failed pull needs no retry timer either: the
   * next heartbeat still advertises a newer revision and asks again.
   */
  const noteCatalogRevisions = useCallback(
    (version: CatalogRevisions | undefined) => {
      if (!version) return;
      // A revision from another epoch describes a desktop generation this client
      // has not authenticated; reconnect recovery owns that transition.
      const epoch = authenticatedEpoch.current;
      if (!epoch || version.epoch !== epoch) return;
      if (
        typeof version.sessions === "number" &&
        version.sessions > versionGate.current.revision("sessions")
      ) {
        void refreshSessions();
      }
      if (
        typeof version.workspaces === "number" &&
        version.workspaces > versionGate.current.revision("workspaces")
      ) {
        void refreshWorkspaces();
      }
    },
    [refreshSessions, refreshWorkspaces],
  );

  /**
   * Forget the mirrored catalogue because control of that machine moved.
   *
   * Another paired device drives it now: the host refuses this client every
   * read (`superseded`) and sends it no snapshot, so what is held here is the
   * conversation list of a machine somebody else is using — rows the reader can
   * neither open nor act on. They are dropped rather than kept greyed out,
   * because "this device is not the one driving that machine" is already the
   * picker's and the badge's statement; the list must not contradict it.
   *
   * The epoch survives, and the revisions do not. A revision never moves while
   * the host withholds a catalogue from a standby device, so a gate left holding
   * the last applied revision would reject the very first snapshot after control
   * returns as a duplicate — and reject it for as long as nothing else changed.
   * Keeping the epoch is what lets that snapshot be authenticated at all.
   *
   * Not `reset`: that one describes a pairing the phone no longer has and takes
   * the models and settings with it. Here the machine is still paired, and is
   * still answering: only what it stopped being allowed to say goes.
   */
  const forgetCatalogue = useCallback(() => {
    versionGate.current = new CatalogVersionGate();
    versionGate.current.authenticate(authenticatedEpoch.current);
    // Late answers to reads issued under the old control must not land in the
    // emptied catalogue.
    catalogEpoch.current += 1;
    markSync("sessions", "idle");
    markSync("workspaces", "idle");
    setSessions([]);
    pagedIdsRef.current = [];
    workspacesFlightRef.current = null;
    updateSessionWindow({ pageCursor: null, totalRoots: null, loadingMore: false });
    setWorkspacesLocal([]);
    setUnreadSessions(new Set());
    setTitleOverrides({});
    titleOverridesRef.current = {};
    // A run whose state was last seen here would otherwise be compared against
    // whatever this machine says about that session when control comes back.
    lastStatusRef.current = {};
    liveRuns.current.clear();
  }, [markSync, setSessions, setTitleOverrides, updateSessionWindow]);

  /** Drop catalogue state (unpair / credentials cleared). */
  const applyWorkspaces = useCallback(
    (list: RemoteWorkspace[], version?: SnapshotVersion) => {
      if (!versionGate.current.accept("workspaces", version)) return;
      markSync("workspaces", "ready");
      revisions.current.workspaces += 1;
      setWorkspacesLocal(list);
    },
    [markSync],
  );

  const reset = useCallback(() => {
    setCatalogSync(INITIAL_SYNC);
    authenticatedEpoch.current = undefined;
    versionGate.current = new CatalogVersionGate();
    catalogEpoch.current += 1;
    setUnreadSessions(new Set());
    setApprovalTier("off");
    setSandboxAvailable(false);
    setSandboxCode(undefined);
    modelRecoveryRef.current.generation += 1;
    if (modelRecoveryRef.current.timer) clearTimeout(modelRecoveryRef.current.timer);
    modelRecoveryRef.current.timer = null;
    setSessions([]);
    pagedIdsRef.current = [];
    workspacesFlightRef.current = null;
    updateSessionWindow({ pageCursor: null, totalRoots: null, loadingMore: false });
    setWorkspacesLocal([]);
    setModels([]);
    setTitleOverrides({});
    titleOverridesRef.current = {};
    // Clear the status baseline too — a stale running→completed comparison
    // after an unpair/re-pair would otherwise mark old sessions unread.
    lastStatusRef.current = {};
    liveRuns.current.clear();
    notifiedRuns.current.clear();
  }, [setSessions, setTitleOverrides, updateSessionWindow]);

  const generateTitle = useCallback(async (sessionId: string, language: string): Promise<string> => {
    const client = clientRef.current;
    if (!client || !sessionId) throw new Error("not_connected");
    const epoch = catalogEpoch.current;
    const response = await client.request<{ title: string }>(
      { type: "generate_session_title", sessionId, mode: language }, sessionId, 65_000,
    );
    if (clientRef.current !== client || catalogEpoch.current !== epoch) throw new Error("connection_changed");
    if (!response.success || !response.data?.title?.trim()) throw new Error(response.error || "title_generation_failed");
    return response.data.title;
  }, [clientRef]);

  const rename = useCallback(
    async (sessionId: string, name: string) => {
      const client = clientRef.current;
      if (!client || !sessionId || !name.trim()) return;
      const epoch = catalogEpoch.current;
      const trimmed = name.trim();
      await client.request({ type: "set_session_name", sessionId, name: trimmed }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      revisions.current.sessions += 1;
      setTitleOverrides((prev) => ({ ...prev, [sessionId]: trimmed }));
      setSessions((current) =>
        current.map((session) =>
          session.sessionId === sessionId ? { ...session, title: trimmed } : session,
        ),
      );
      // The Desktop mirrors the accepted name before replying. A read started
      // after this acknowledgement can authoritatively retire the overlay;
      // coalesced older reads must leave it for the trailing freshness read.
      void refreshSessions();
    },
    [clientRef, refreshSessions, setSessions, setTitleOverrides],
  );

  /**
   * Delete a session on the desktop and drop it locally. The desktop delete is
   * recursive — a conversation's descendants go with it — so the local
   * catalogue drops the whole subtree rather than keeping rows the desktop no
   * longer knows about. Returns true when the deleted subtree contained the
   * selected session, so the caller can close the conversation (a navigation
   * concern the catalogue doesn't own).
   */
  const deleteSession = useCallback(
    async (sessionId: string, threadId: string): Promise<boolean> => {
      const client = clientRef.current;
      if (!client || !sessionId || !threadId) throw new Error("Session unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "delete_session", sessionId, threadId }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return false;
      revisions.current.sessions += 1;
      const removed = subtreeSessionIds(sessionsRef.current, sessionId);
      setSessions((current) => current.filter((session) => !removed.has(session.sessionId)));
      return removed.has(selectedRef.current);
    },
    [clientRef, selectedRef, setSessions],
  );

  /**
   * Delete a whole workspace on the desktop. The desktop cascade removes the
   * workspace's threads too, so the local catalogue drops both. Returns true
   * when the selected session lived in that workspace, so the caller can close
   * the conversation it was showing.
   *
   * Shelved conversations are the exception, and deliberately so: the desktop
   * keeps them through a workspace delete — each becomes an ordinary archived
   * chat, because deleting a workspace is not deleting its archive (and the
   * confirmation the reader agreed to says exactly that). Dropping them here
   * emptied the shelf on this phone until the next catalogue push, i.e. the one
   * thing the dialog promised would be kept. They stay, filed under the
   * workspace they came from until that push rewrites the row; a workspace that
   * is gone from the list is what the shelf draws as a loose conversation.
   */
  const deleteWorkspace = useCallback(
    async (workspaceId: string, scope?: "active" | "archived"): Promise<boolean> => {
      const client = clientRef.current;
      if (!client || !workspaceId) throw new Error("Workspace unavailable");
      const epoch = catalogEpoch.current;
      const selectedInWorkspace =
        (sessionsRef.current.find((session) => session.sessionId === selectedRef.current)
          ?.workspaceId ?? "") === workspaceId;
      await client.request(
        { deleteScope: scope ?? "active", type: "delete_workspace", workspaceId },
        "list",
      );
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return false;
      // Which conversations survive depends on which list the delete was started
      // from, and the rows this client holds cannot answer it: the host's
      // `archived` flag means "shelved, or hidden by a shelved workspace" and
      // merges the two cases the rule turns on. Guessing from it either dropped a
      // conversation the desktop kept (an empty shelf until the next push) or
      // kept one it deleted. So the host's own lists are re-read instead, and the
      // optimistic set below is only what this client can be sure of.
      revisions.current.sessions += 1;
      revisions.current.workspaces += 1;
      setWorkspacesLocal((current) => current.filter((workspace) => workspace.id !== workspaceId));
      setTitleOverrides((current) => {
        const gone = new Set(
          sessionsRef.current
            .filter((session) => (session.workspaceId ?? "") === workspaceId)
            .map((session) => session.sessionId),
        );
        if (![...gone].some((id) => id in current)) return current;
        const next = { ...current };
        for (const id of gone) delete next[id];
        return next;
      });
      void readSessions();
      void refreshWorkspaces();
      return selectedInWorkspace;
    },
    [clientRef, readSessions, refreshWorkspaces, selectedRef, setTitleOverrides],
  );

  const setSessionPinned = useCallback(
    async (sessionId: string, threadId: string, pinned: boolean) => {
      const client = clientRef.current;
      // A row this store cannot address is refused, never skipped. Resolving
      // here would tell the caller the desktop took the pin, and the caller's
      // `catch` is the only thing that can tell the reader the tap did nothing —
      // `deleteSession` and `setWorkspacePinned` answer the same way. `threadId`
      // alone can go missing: a session notice carries `threadId: ""` (see
      // `onFinished`), and the session id cannot address the desktop's row.
      if (!client || !sessionId || !threadId) throw new Error("Session unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "set_session_pinned", sessionId, threadId, pinned }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      revisions.current.sessions += 1;
      // Optimistic local reorder: pinned sessions stay on top, everything else
      // keeps the desktop's recency order. The pushed snapshot converges on the
      // same layout (the desktop sorts by `pinned DESC, last_message_at DESC`).
      setSessions((current) =>
        sortPinnedFirst(
          current.map((session) =>
            session.sessionId === sessionId ? { ...session, pinned } : session,
          ),
        ),
      );
    },
    [clientRef, setSessions],
  );

  /**
   * Shelve a conversation (and its forks) on the desktop, then re-read the
   * catalogue.
   *
   * The host owns the refusal — a tree with a running member is not archived —
   * so a rejected promise is the reason the UI shows. The follow-up read is what
   * moves the row to the archived shelf here: the host pushes the new snapshot
   * too, but a tap that visibly did nothing until the next push reads as a
   * failed action.
   */
  /**
   * Close a choice card on the desktop without answering it (§5.9.4).
   *
   * No prompt is sent, so nothing reaches that machine's agent: the desktop
   * clears the "waiting on your choice" flag on the conversation's latest run,
   * which is the row every list reads — this phone's list and the desktop's own
   * rail. The row is patched here too, because the whole effect is a badge
   * disappearing: a tap that visibly did nothing until the next push reads as a
   * failed action.
   *
   * `threadId` is required here (unlike on the host, which can resolve it from
   * the session id) for the same reason `setSessionPinned` requires it: a row
   * this client cannot address is refused rather than resolved by guesswork.
   */
  const dismissSessionChoice = useCallback(
    async (sessionId: string, threadId: string) => {
      const client = clientRef.current;
      if (!client || !sessionId || !threadId) throw new Error("Session unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "dismiss_choice", sessionId, threadId }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      revisions.current.sessions += 1;
      setSessions(current => current.map(session => (session.sessionId === sessionId
        ? { ...session, offersChoice: false }
        : session)));
    },
    [clientRef, setSessions],
  );

  const archiveSession = useCallback(
    async (sessionId: string, threadId: string) => {
      const client = clientRef.current;
      if (!client || !sessionId || !threadId) throw new Error("Session unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "archive_session", sessionId, threadId }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      await refreshSessions().catch(() => undefined);
    },
    [clientRef, refreshSessions],
  );

  /**
   * Bring a shelved conversation's tree back, then re-read the catalogue.
   *
   * The workspace list is re-read with it, because restoring one conversation
   * out of a shelved *workspace* reopens that workspace and materializes the
   * rest as shelved on their own (the host's `restore_thread_tree`). Without
   * this read the shelf kept the workspace's heading marked archived, and the
   * active pages kept hiding a workspace the host had already reopened.
   */
  const restoreSession = useCallback(
    async (sessionId: string, threadId: string) => {
      const client = clientRef.current;
      if (!client || !sessionId || !threadId) throw new Error("Session unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "restore_session", sessionId, threadId }, sessionId);
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      await Promise.all([
        refreshSessions().catch(() => undefined),
        refreshWorkspaces().catch(() => undefined),
      ]);
    },
    [clientRef, refreshSessions, refreshWorkspaces],
  );

  /**
   * Shelve a workspace on the desktop. Its conversations leave the default
   * pages with it (the host folds the workspace's marker into each row), so
   * both lists are re-read rather than guessed at here.
   */
  const archiveWorkspace = useCallback(
    async (workspaceId: string) => {
      const client = clientRef.current;
      if (!client || !workspaceId) throw new Error("Workspace unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "archive_workspace", workspaceId }, "list");
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      await Promise.all([
        refreshSessions().catch(() => undefined),
        refreshWorkspaces().catch(() => undefined),
      ]);
    },
    [clientRef, refreshSessions, refreshWorkspaces],
  );

  /** Bring a shelved workspace, and the conversations it hid, back. */
  const restoreWorkspace = useCallback(
    async (workspaceId: string) => {
      const client = clientRef.current;
      if (!client || !workspaceId) throw new Error("Workspace unavailable");
      const epoch = catalogEpoch.current;
      await client.request({ type: "restore_workspace", workspaceId }, "list");
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      await Promise.all([
        refreshSessions().catch(() => undefined),
        refreshWorkspaces().catch(() => undefined),
      ]);
    },
    [clientRef, refreshSessions, refreshWorkspaces],
  );

  /**
   * Register an existing directory on the desktop as a workspace — the same
   * store write as the desktop's own create-workspace dialog. The directory
   * must already exist (the phone has no folder picker for the host, so it
   * types the path). The desktop answers the fresh catalogue so the shared
   * version gate applies, and echoes the created row so the caller can select
   * it without re-deriving the id from the path.
   */
  const createWorkspace = useCallback(
    async (path: string, name: string): Promise<RemoteWorkspace> => {
      const client = clientRef.current;
      const trimmedPath = path.trim();
      if (!client || !trimmedPath) throw new Error("Workspace path unavailable");
      const epoch = catalogEpoch.current;
      const response = await client.request<WorkspacesData>(
        { type: "create_workspace", path: trimmedPath, name: name.trim() },
        "list",
      );
      const workspace = response.data?.workspace;
      if (!workspace?.id) throw new Error("Invalid workspace snapshot");
      if (clientRef.current === client && catalogEpoch.current === epoch) {
        if (Array.isArray(response.data.workspaces))
          applyWorkspaces(response.data.workspaces, response.data.version);
      }
      return workspace;
    },
    [applyWorkspaces, clientRef],
  );

  const setWorkspacePinned = useCallback(
    async (workspaceId: string, pinned: boolean) => {
      const client = clientRef.current;
      if (!client || !workspaceId) throw new Error("Workspace unavailable");
      const epoch = catalogEpoch.current;
      const response = await client.request<WorkspacesData>(
        { type: "set_workspace_pinned", workspaceId, pinned }, "list",
      );
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      if (!response.data?.version || !Array.isArray(response.data.workspaces))
        throw new Error("Invalid workspace snapshot");
      // Acknowledgements, pulls and pushes share one version gate. Never apply
      // the requested flag over a snapshot that may already reflect a later write.
      applyWorkspaces(response.data.workspaces, response.data.version);
    },
    [applyWorkspaces, clientRef],
  );

  /**
   * Rename a workspace on the desktop. The host owns the name rules (trimming,
   * the empty-name refusal) and answers the fresh catalogue, so the new name
   * arrives through the same versioned snapshot a pin acknowledgement does —
   * no optimistic write, which would have to be rolled back on a refusal and
   * would show a name the host never accepted. A blank name is not sent at all
   * (the dialog's Save is closed for it too), mirroring `rename` for sessions.
   */
  const renameWorkspace = useCallback(
    async (workspaceId: string, name: string) => {
      const client = clientRef.current;
      const trimmed = name.trim();
      if (!client || !workspaceId || !trimmed) return;
      const epoch = catalogEpoch.current;
      const response = await client.request<WorkspacesData>(
        { type: "rename_workspace", workspaceId, name: trimmed }, "list",
      );
      if (clientRef.current !== client || catalogEpoch.current !== epoch) return;
      if (!response.data?.version || !Array.isArray(response.data.workspaces))
        throw new Error("Invalid workspace snapshot");
      applyWorkspaces(response.data.workspaces, response.data.version);
    },
    [applyWorkspaces, clientRef],
  );

  const remainingSessionRoots = sessionWindow.totalRoots === null
    ? 0
    : Math.max(0, sessionWindow.totalRoots - rootCount(sessions));
  const hasMoreSessions = sessionWindow.pageCursor !== null || remainingSessionRoots > 0;

  return {
    catalogSync,
    setCatalogEpoch,
    sessions,
    hasMoreSessions,
    remainingSessionRoots,
    loadingMoreSessions: sessionWindow.loadingMore,
    loadMoreSessions,
    unreadSessions,
    setUnreadSessions,
    workspaces,
    setWorkspaces: applyWorkspaces,
    models,
    approvalTier,
    setApprovalTier,
    sandboxAvailable,
    sandboxCode,
    titleOverrides,
    setTitleOverrides,
    applySessionSnapshot,
    applySessionDelta,
    applySessionActivity,
    forgetCatalogue,
    observeRunEvent,
    refreshSessions,
    noteCatalogRevisions,
    refreshModels,
    refreshSettings,
    refreshWorkspaces,
    rename,
    generateTitle,
    deleteSession,
    deleteWorkspace,
    createWorkspace,
    setSessionPinned,
    dismissSessionChoice,
    setWorkspacePinned,
    archiveSession,
    restoreSession,
    archiveWorkspace,
    restoreWorkspace,
    renameWorkspace,
    reset,
  };
}
