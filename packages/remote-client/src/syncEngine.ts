/**
 * Per-session serial sync engine — the single writer for a session's timeline.
 *
 * The timeline cache + per-run cursors are logically ONE atomic unit (the
 * cursor's meaning is "the cache provably contains ≤ high-water"). The audit's
 * root cause A was that seven paths mutated them separately and raced. This
 * module collapses every mutation into a small set of *sync instructions*, fed
 * through one serial lane per session. Cursor advance and timeline commit
 * happen inside the same instruction, so they cannot interleave.
 *
 * The live event stream is a *tickle*, not a data source (root cause B):
 * at-most-once pushes can drop any suffix, including agent_end. The durable
 * replay via get_events_since is the truth, and **reconcile is the only
 * backfill path**. Every integrity trigger — a gap, an incomplete prefix, a
 * truncated run, a snapshot streaming-flip, an open/switch, a reconnect —
 * converges to the same reconcile instruction.
 *
 * Reconcile has two shapes:
 *   - FULL  (since = -1): the run's prefix is not provably complete, or the
 *     run was replaced (run_snapshot). Rebuilds the timeline from durable
 *     history, strips the run's partial items, and replays the whole run. This
 *     is the anti-H3/H5 path: a mid-run join or a reconnect that lost the
 *     prefix converges here.
 *   - TAIL  (since = highWater): the prefix is complete. Folds the dropped
 *     tail (gap fill, reconnect while streaming, snapshot-flip) onto the live
 *     snapshot without disturbing the prefix. A warm open/reconnect of the
 *     same active run also refreshes durable history, retaining the proven
 *     run's items and projector together before applying just this tail.
 *
 * Invariant (module doc + tests): at any instant a session's timeline equals
 * settled history + the active run's replay over [0, highWater] when its prefix
 * is complete. Any input that contradicts this converges to a reconcile.
 *
 * The engine is framework-agnostic: the provider feeds instructions via
 * `event`/`reconcile`/`mutate` and receives committed timelines via
 * `subscribe`. Enqueue calls are synchronous so the NATS callback keeps its
 * tight path; network and history work ride the lane's own promise chain.
 */

import {
  createStreamEventBatch,
  applyReplayEvents,
  mergePartialRunReplay,
  dropSupersededCompactionDividers,
  foldLiveCompactionPlaceholdersIntoHistory,
  settleInterruptedStandaloneCompactions,
  emptyTimeline,
  isCompactionDividerRow,
  keepLocalAttachmentPaths,
  stripRunItems,
  upsertTruncationNotice,
  type TimelineState,
} from "./timeline";
// The run cursor and the replay-window check are the host's wire contract, not
// this client's: the desktop's remote client reads the same feed, so they live
// in the shared package and are imported rather than restated here.
import {
  advanceCursor,
  cursorHighWater,
  isPrefixComplete,
  newCursor,
  nextEvent,
  tailCoversRange,
  needsContentHydration,
  eventPayload,
  hasEventPayload,
  parseJsonText,
  withEventPayload,
  type ReplayEvent,
  type RunCursor,
  type RunReplay,
} from "@future-os/thread-projection";
import type { StreamEvent, RemoteSessionState } from "./types";
import { retainedSize } from "./retainedSize";

/**
 * Paginated replay pages, merged by the caller (P0 H2 pagination).
 *
 * The shape is the shared read's (`readRunReplay`), not this module's: it is
 * what the host's `get_events_since` contract produces, and the desktop's remote
 * client consumes the identical result.
 */
export type ReplayResult = RunReplay;

/**
 * Everything a sync instruction may need to touch the desktop. The provider
 * wires these to its live client; the lane never reaches for a module global,
 * so a session's queue stays correct across client generations.
 */
export interface SyncDeps {
  /** Hidden sessions keep cached UI but defer expensive history/replay until opened. */
  isSessionVisible?(sessionId: string): boolean;
  requestGetState(sessionId: string): Promise<RemoteSessionState>;
  requestHistory(sessionId: string, isCurrent: () => boolean): Promise<TimelineState>;
  fetchReplay(sessionId: string, runId: string, sinceIdx: number, isCurrent: () => boolean): Promise<ReplayResult>;
  /**
   * Whether this connection's Desktop agreed to send a feed that omits source
   * indices (the client declared `lean_events_v1`). Omitted slices are not loss:
   * the integrity checks must not demand them, or every reconcile retries a
   * range the peer will never send.
   */
  feedOmitsIndices?: () => boolean;
  hydrateEvent?(sessionId: string, event: StreamEvent, isCurrent: () => boolean): Promise<StreamEvent>;
  onFailure?(failure: SyncFailure): void;
  onRecovered?(sessionId: string): void;
  /** Replay progress is independent of whether a cached timeline is readable. */
  onSyncStatus?(sessionId: string, status: TimelineSyncStatus): void;
  /** Richer D5 sync phase: readable preview vs syncing vs caught up. */
  onSyncState?(sessionId: string, state: TimelineSyncState): void;
  /** A replay had to fall back or failed validation; reports why and how many bytes were read. */
  onReplayFallback?(fallback: ReplayFallback): void;
  /** The live queue crossed its byte high-water mark and dropped replayable copies. */
  onBackpressure?(info: BackpressureInfo): void;
  /** One metadata-only timing sample per reconcile attempt, including failures. */
  onTiming?(timing: SyncTiming): void;
}

export type TimelineSyncStatus = "idle" | "syncing" | "retrying";
export type TimelineSyncPhase = "unreadable" | "readable" | "readable-syncing" | "syncing" | "caught-up";
export type SyncStage = "get_state" | "history" | "replay";

/** Bounded scheduling defaults from the D5 flow-control experiment. */
export interface SyncEngineOptions {
  /** Coalescing window for text deltas; control events bypass it. */
  liveEventFrameMs?: number;
  /** Maximum live events applied in one cooperative slice. */
  batchEventLimit?: number;
  /** Time budget for one cooperative slice (first of limit/budget yields). */
  batchBudgetMs?: number;
  /** Pending live-op byte high-water mark (default 2 MiB). */
  backlogHighWaterBytes?: number;
  /** Backpressure clears once the pending queue falls to this mark. */
  backlogLowWaterBytes?: number;
}

const DEFAULT_SYNC_OPTIONS: Required<SyncEngineOptions> = {
  liveEventFrameMs: 80,
  batchEventLimit: 128,
  batchBudgetMs: 4,
  backlogHighWaterBytes: 2 * 1024 * 1024,
  backlogLowWaterBytes: 1 * 1024 * 1024,
};
export { DEFAULT_SYNC_OPTIONS };

/** Result of one sync lane, separating readable content from caught-up state. */
export interface TimelineSyncState {
  readable: boolean;
  syncing: boolean;
  caughtUp: boolean;
  /** The readable timeline is only a history preview; replay has not settled. */
  preview: boolean;
  phase: TimelineSyncPhase;
  status: TimelineSyncStatus;
  pendingReconciles: number;
  backlogBytes: number;
  backpressured: boolean;
  /** High-water mark proven applied only when caughtUp is true. */
  caughtUpHighWater: number;
}

export interface ReplayFallback {
  sessionId: string;
  runId?: string;
  reason: string;
  bytes: number;
}

export interface BackpressureInfo {
  sessionId: string;
  droppedEvents: number;
  backlogBytes: number;
  highWaterBytes: number;
}

export type PrefixReuseDecision =
  | "reused" | "reconcile-requires-full" | "no-cache" | "baseline-untrusted"
  | "run-inactive-or-changed" | "not-streaming" | "missing-projector"
  | "prefix-incomplete" | "missing-assistant" | "truncated";

export interface SyncTiming {
  sessionId: string;
  runId?: string;
  reason: ReconcileReason;
  attempt: number;
  elapsedMs: number;
  stagesMs: Partial<Record<SyncStage, number>>;
  /** History-refresh replay selection, captured before preview/commit mutates
   * the cache. The first failed guard explains why readable UI wasn't reused. */
  replayPlan?: {
    mode: "full" | "incremental" | "snapshot";
    sinceIdx: number;
    cachedHighWater: number;
    prefixDecision: PrefixReuseDecision;
  };
  /** Present only when this attempt had to fall back during replay. */
  replayFallback?: {
    reason: string;
    bytes: number;
  };
  outcome: "success" | "failure" | "stale";
}

export interface SyncFailure {
  sessionId: string;
  runId?: string;
  reason: ReconcileReason;
  stage: SyncStage;
  attempt: number;
  retryInMs: number;
  error: unknown;
}

export type ReconcileReason =
  "gap" | "prefix" | "truncated" | "snapshot-flip" | "open" | "reconnect" | "resend";

/** A committed timeline + its cursor, delivered to subscribers. */
export interface Commit {
  sessionId: string;
  timeline: TimelineState;
  cursor: RunCursor;
}

/** A synchronous timeline mutation (approval decision, optimistic bubble…). */
type Mutator = (timeline: TimelineState) => TimelineState;

type Op =
  | { kind: "event"; event: StreamEvent; bytes: number; replayable: boolean; seq: number }
  | { kind: "mutate"; apply: Mutator; seq: number };

interface ReconcileRequest {
  reason: ReconcileReason;
  runId?: string;
  initialState?: Promise<RemoteSessionState>;
}

interface SessionLane {
  sessionId: string;
  lastUsed: number;
  cachedBytes?: number;
  generation: number;
  chain: Promise<void>;
  cursor: RunCursor;
  timeline: TimelineState | null;
  ops: Op[];
  nextSeq: number;
  bufferedBytes: number;
  droppedEvents: number;
  replayQueue: ReconcileRequest[];
  reconciling?: ReconcileRequest;
  syncStatus?: TimelineSyncStatus;
  /** History was committed before the reconcile's replay completed. */
  preview: boolean;
  /** Pending live ops crossed the high-water mark and dropped replayable copies. */
  backpressured: boolean;
  /** Last replay validation fallback observed by this lane's current attempt. */
  replayFallback?: { reason: string; bytes: number };
  lastSyncStateKey: string;
  established: boolean;
  /** Invalidations also fence in-flight replay and survive a warm restart. */
  baselineVersion: number;
  retryAttempt: number;
  retryNotBefore: number;
  retryTimer: ReturnType<typeof setTimeout> | null;
}

const MAX_REPLAY_QUEUE = 6;
const RECONCILE_RETRY_MAX_MS = 30_000;
// Approval, failure and terminal events must publish on their own ordered
// boundary instead of waiting behind a text batch's yield.
const CONTROL_EVENT_TYPES = new Set([
  "approval_request",
  "approval_decision",
  "error",
  "agent_end",
  "run_snapshot",
]);

export class SyncEngine {
  private lanes = new Map<string, SessionLane>();
  private subscribers = new Set<(commit: Commit) => void>();
  private generation = 0;
  private cacheClock = 0;
  private scope = "";
  private deps: SyncDeps;
  private options: Required<SyncEngineOptions>;
  private liveFlushTimer: ReturnType<typeof setTimeout> | null = null;
  private liveFlushLanes = new Set<SessionLane>();

  constructor(deps: SyncDeps, options: SyncEngineOptions = {}) {
    this.deps = deps;
    this.options = { ...DEFAULT_SYNC_OPTIONS, ...options };
  }

  /** Current isolation generation key (host/account identity). */
  scopeKey(): string {
    return this.scope;
  }

  /**
   * Switch the host/account scope. A changed scope fences every in-flight
   * response and drops the old lanes, so a late reply can never write into the
   * new scope's state. Returns true when the scope changed.
   */
  setScope(scope: string): boolean {
    if (scope === this.scope) return false;
    const before = [...this.lanes.keys()];
    this.scope = scope;
    this.clear();
    for (const sessionId of before) {
      this.deps.onSyncState?.(sessionId, this.syncStateFor(sessionId));
    }
    return true;
  }

  subscribe(fn: (commit: Commit) => void): () => void {
    this.subscribers.add(fn);
    return () => this.subscribers.delete(fn);
  }

  /** Enqueue a live event for the session. Never throws. */
  event(sessionId: string, event: StreamEvent): void {
    if (!this.isVisible(sessionId)) return;
    const lane = this.laneFor(sessionId);
    // First contact for a real session: establish the timeline from durable
    // history + a full replay so a mid-run join gets its prefix (H3), not just
    // the live tail.
    const establishing = !lane.established && lane.sessionId !== "";
    if (establishing) {
      this.enqueueReplay(lane, { reason: "open" });
    }
    const bytes = liveEventBytes(event);
    const replayable = isReplayableEvent(event);
    const highWater = this.options.backlogHighWaterBytes;
    if (lane.bufferedBytes + bytes > highWater) {
      this.applyBackpressure(lane, replayable ? (event.runId ?? "") : null);
      // A dropped replayable copy (including an oversized live packet) is
      // covered by the durable prefix replay queued above; never buffer it.
      if (replayable) return;
      // A non-replayable event larger than the high-water still has to survive:
      // keep it in the reliable queue below.
    }
    lane.bufferedBytes += bytes;
    lane.ops.push({ kind: "event", event, bytes, replayable, seq: ++lane.nextSeq });
    // First contact already queued an immediate reconcile step, which will
    // drain this op. Established lanes collect live deltas for one display
    // frame so React Native receives one timeline commit instead of one per
    // token, while retaining every event and its cursor in order.
    if (!establishing) {
      if (["text_chunk", "thinking_delta", "tool_delta", "toolcall_delta"].includes(event.type)) {
        this.scheduleLiveFlush(lane, this.options.liveEventFrameMs);
      } else {
        // Approval, failure and terminal state must not wait behind the text
        // cadence. Drain in order, including any text already queued.
        this.liveFlushLanes.delete(lane);
        if (this.liveFlushLanes.size === 0 && this.liveFlushTimer) {
          clearTimeout(this.liveFlushTimer);
          this.liveFlushTimer = null;
        }
        this.loop(lane);
      }
    }
  }

  /**
   * Pending live queue crossed the high-water mark: drop only replayable event
   * copies, keep every non-replayable op, and schedule a prefix rebuild for the
   * runs whose copies were dropped. `extraRunId` names a replayable incoming
   * event that is being dropped instead of queued.
   */
  private applyBackpressure(lane: SessionLane, extraRunId: string | null): void {
    const runs = new Set<string>();
    let droppedEvents = 0;
    const kept: Op[] = [];
    for (const op of lane.ops) {
      if (op.kind === "event" && op.replayable) {
        if (op.event.runId) runs.add(op.event.runId);
        droppedEvents += 1;
        continue;
      }
      kept.push(op);
    }
    if (extraRunId !== null) {
      if (extraRunId) runs.add(extraRunId);
      droppedEvents += 1;
    }
    lane.ops = kept;
    lane.bufferedBytes = kept.reduce((total, op) => total + (op.kind === "event" ? op.bytes : 0), 0);
    lane.droppedEvents += droppedEvents;
    lane.backpressured = true;
    for (const runId of runs) {
      this.enqueueReplay(lane, { reason: "prefix", ...(runId ? { runId } : {}) });
    }
    if (droppedEvents > 0 && runs.size === 0) this.enqueueReplay(lane, { reason: "prefix" });
    this.deps.onBackpressure?.({
      sessionId: lane.sessionId,
      droppedEvents,
      backlogBytes: lane.bufferedBytes,
      highWaterBytes: this.options.backlogHighWaterBytes,
    });
    this.emitSyncState(lane);
  }

  /** Enqueue a reconcile. Repeats of the same reason+run are folded. */
  reconcile(sessionId: string, reason: ReconcileReason, runId?: string): void {
    if (!this.isVisible(sessionId)) {
      const cached = this.lanes.get(sessionId);
      if (cached && requiresFreshPrefix(reason)) this.invalidateBaseline(cached);
      return;
    }
    this.enqueueReplay(this.laneFor(sessionId), { reason, runId });
  }

  /** Reconcile visible real lanes (all lanes when no visibility policy is set).
   * Lanes that never
   * established (their first history load failed while the backend was down)
   * are included — this is exactly the case that must self-heal on recovery;
   * the draft lane ("") has no desktop state and is skipped by runReconcile. */
  reconcileAll(reason: ReconcileReason): void {
    for (const lane of this.lanes.values()) {
      if (lane.sessionId !== "") this.reconcile(lane.sessionId, reason);
    }
  }

  /**
   * Invalidate work that may still be awaiting an old transport generation and
   * immediately rebuild visible real lanes from durable state. A reconnect must
   * not enqueue behind a request that was suspended with the previous socket.
   */
  restartAll(reason: ReconcileReason): void {
    const sessionIds = [...this.lanes.keys()].filter((sessionId) => sessionId !== "");
    for (const sessionId of sessionIds) this.restart(sessionId, reason);
  }

  /** Share the opening state request with the model controls and start history
   * immediately when it resolves, without waiting behind a previous open. */
  open(sessionId: string): Promise<RemoteSessionState> {
    const state = Promise.resolve().then(() => this.deps.requestGetState(sessionId));
    this.restart(sessionId, "open", state);
    return state;
  }

  /**
   * Immediately restart one lane, preserving its last committed UI snapshot and
   * the non-replayable work it was still holding (see `carryReliableOps`).
   */
  restart(sessionId: string, reason: ReconcileReason, initialState?: Promise<RemoteSessionState>): void {
    if (!sessionId || !this.isVisible(sessionId)) return;
    const previous = this.lanes.get(sessionId);
    if (previous?.retryTimer) clearTimeout(previous.retryTimer);
    const carried = carryReliableOps(previous);
    const lane: SessionLane = {
      sessionId,
      lastUsed: ++this.cacheClock,
      cachedBytes: previous?.cachedBytes,
      generation: this.generation,
      chain: Promise.resolve(),
      cursor: previous ? new Map(previous.cursor) : newCursor(),
      timeline: previous?.timeline ?? null,
      ops: carried,
      nextSeq: carried.reduce((max, op) => Math.max(max, op.seq), 0),
      bufferedBytes: carried.reduce((total, op) => total + (op.kind === "event" ? op.bytes : 0), 0),
      droppedEvents: previous?.droppedEvents ?? 0,
      replayQueue: [],
      syncStatus: undefined,
      preview: previous?.preview ?? false,
      backpressured: previous?.backpressured ?? false,
      lastSyncStateKey: "",
      established: previous?.established ?? false,
      baselineVersion: previous?.baselineVersion ?? 0,
      retryAttempt: 0,
      retryNotBefore: 0,
      retryTimer: null,
    };
    this.lanes.set(sessionId, lane);
    this.enqueueReplay(lane, { reason, initialState });
  }

  /**
   * Apply a synchronous timeline mutation inside the lane. Never throws.
   *
   * A mutation is local intent the durable journal cannot rebuild, so it
   * outlives the lane it was queued on: a restart hands it to its successor,
   * which applies it after its own reconcile — see `carryReliableOps`.
   */
  mutate(sessionId: string, apply: Mutator): void {
    const lane = this.laneFor(sessionId);
    lane.ops.push({ kind: "mutate", apply, seq: ++lane.nextSeq });
    this.loop(lane);
  }

  /**
   * Whether a mutation queued into this lane could still be published by it.
   *
   * False while the session is invisible — a lane commits nothing while it is
   * off screen — or when the lane was dropped or replaced under the caller. A
   * caller that parks work and waits for the lane to publish it (an
   * older-history page, an approval decision) asks this to fail fast instead
   * of sitting out its own timeout, because the reason the work cannot land
   * *now* is already known.
   *
   * The answer is deliberately conservative: a replaced lane is reported as
   * unable to publish even though its queued mutations are carried to the
   * successor (see `carryReliableOps`), so a false answer means "not from this
   * lane", not "the work is gone".
   */
  canCommit(sessionId: string): boolean {
    const lane = this.lanes.get(sessionId);
    if (!lane) return this.isVisible(sessionId);
    return (
      lane.generation === this.generation &&
      this.lanes.get(sessionId) === lane &&
      this.isVisible(sessionId)
    );
  }

  /** Current committed timeline, or null before the lane establishes. */
  timelineFor(sessionId: string): TimelineState | null {
    return this.lanes.get(sessionId)?.timeline ?? null;
  }

  /** D5 sync state: readable preview, syncing, and caught-up are distinct. */
  syncStateFor(sessionId: string): TimelineSyncState {
    const lane = this.lanes.get(sessionId);
    if (!lane) {
      return {
        readable: false,
        syncing: false,
        caughtUp: false,
        preview: false,
        phase: "unreadable",
        status: "idle",
        pendingReconciles: 0,
        backlogBytes: 0,
        backpressured: false,
        caughtUpHighWater: -1,
      };
    }
    const status = lane.syncStatus ?? "idle";
    const pendingReconciles = lane.replayQueue.length + (lane.reconciling ? 1 : 0);
    const readable = lane.timeline !== null;
    const backlogBytes = lane.bufferedBytes;
    const busy = status !== "idle" || pendingReconciles > 0 || lane.retryTimer !== null
      || lane.retryNotBefore > Date.now() || lane.backpressured;
    const caughtUp = readable && lane.established && !lane.preview && !busy
      && lane.ops.length === 0;
    const syncing = !caughtUp && (busy || lane.ops.length > 0 || !lane.established && readable);
    const phase: TimelineSyncPhase = caughtUp
      ? "caught-up"
      : readable
        ? (syncing ? "readable-syncing" : "readable")
        : (syncing ? "syncing" : "unreadable");
    return {
      readable,
      syncing,
      caughtUp,
      preview: lane.preview,
      phase,
      status,
      pendingReconciles,
      backlogBytes,
      backpressured: lane.backpressured,
      caughtUpHighWater: caughtUp ? highWaterForLane(lane) : -1,
    };
  }

  isReadable(sessionId: string): boolean {
    return this.syncStateFor(sessionId).readable;
  }

  isCaughtUp(sessionId: string): boolean {
    return this.syncStateFor(sessionId).caughtUp;
  }

  isBackpressured(sessionId: string): boolean {
    return this.lanes.get(sessionId)?.backpressured ?? false;
  }

  backlogBytesFor(sessionId: string): number {
    return this.lanes.get(sessionId)?.bufferedBytes ?? 0;
  }

  cursorFor(sessionId: string): RunCursor {
    return this.lanes.get(sessionId)?.cursor ?? newCursor();
  }

  /** The committed snapshot's streaming flag — the send guard's source. */
  streamingFor(sessionId: string): boolean {
    return this.lanes.get(sessionId)?.timeline?.streaming ?? false;
  }

  /**
   * Whether a run is already whole on this device.
   *
   * `agent_end` is the last event a finished run writes (119 of 119 completed
   * and cancelled runs), and the cursor only ever advances over contiguous
   * ranges, so a settled timeline whose prefix is complete holds every event of
   * that run. Re-reading it from the journal would download what is already
   * rendered — which a reader sees as the sync notice appearing at the end of
   * every reply, for no new content.
   *
   * False when the terminal never arrived (the timeline still says streaming),
   * when the prefix is incomplete (a mid-run join), or when the run is unknown —
   * those are exactly the cases the settle reconcile exists to heal.
   */
  runCompleteLocally(sessionId: string, runId: string): boolean {
    if (!runId) return false;
    const lane = this.lanes.get(sessionId);
    if (!lane || lane.timeline?.streaming !== false) return false;
    return isPrefixComplete(lane.cursor, runId);
  }

  /**
   * Whether this lane still reads as a run in flight — the lane's own flag, or
   * any row it is still holding open as streaming.
   *
   * The two can disagree, and the disagreement is what a reader sees: a live
   * bucket merged back into a settled timeline keeps `streaming: true` on an
   * assistant row while the lane itself says nothing is running, so the
   * transcript draws "generating" under a reply that already has its duration.
   * Liveness verdicts from outside the lane (the session catalogue, which says
   * whether the desktop is running anything) ask this rather than the flag, so
   * a row that no terminal ever cleared is still visible to them.
   */
  laneShowsRunInFlight(sessionId: string): boolean {
    const timeline = this.lanes.get(sessionId)?.timeline;
    if (!timeline) return false;
    if (timeline.streaming === true) return true;
    return timeline.items.some(item => item.kind === "message" && item.streaming === true);
  }

  /**
   * Settle a lane whose run this device already holds whole (its terminal is in
   * the committed prefix) but whose rows still read as streaming.
   *
   * Purely local: no read, no sync notice, nothing to download — the reply and
   * its duration are already on screen, and only the stale "generating" marker
   * has to go. Queued like any other lane mutation, so it never lands while the
   * conversation is off screen.
   */
  settleLocally(sessionId: string): void {
    const lane = this.lanes.get(sessionId);
    if (!lane?.timeline) return;
    if (!this.laneShowsRunInFlight(sessionId)) return;
    // Only a run this device already holds whole can be settled without reading
    // it: with no run named there is nothing in flight to wait for, and with one
    // named its terminal must be in the committed prefix. Anything else is the
    // reconcile's job, so this can never invent an end for a live run.
    const run = lane.timeline.currentRunId ?? "";
    if (run && !this.runCompleteLocally(sessionId, run)) return;
    this.mutate(sessionId, settledTimeline);
  }

  /** Evict inactive cached conversations as a unit (timeline, cursor, queued
   * work and retry). Called on navigation, not every streaming frame. The
   * selected session and optimistic draft are never truncated to meet a cache
   * budget; a single large active session is an explicit exception. */
  pruneCache(selected: string, maxSessions = 8, maxBytes = 16 * 1024 * 1024): string[] {
    const lanes = [...this.lanes.values()].filter(lane => lane.sessionId !== "");
    let bytes = 0;
    for (const lane of lanes) {
      lane.cachedBytes ??= retainedSize(lane.timeline) + retainedSize(lane.cursor)
        + [...(lane.timeline?.liveRuns?.values() ?? [])].reduce((total, run) => total + run.projector.estimatedBytes(), 0);
      bytes += lane.cachedBytes + lane.bufferedBytes;
    }
    let count = lanes.length;
    const evicted: string[] = [];
    for (const lane of lanes.filter(lane => lane.sessionId !== selected).sort((a, b) => a.lastUsed - b.lastUsed)) {
      if (count <= maxSessions && bytes <= maxBytes) break;
      if (lane.retryTimer) clearTimeout(lane.retryTimer);
      this.liveFlushLanes.delete(lane);
      // Both are part of the accounted total; capture them before clearing.
      const released = (lane.cachedBytes ?? 0) + lane.bufferedBytes;
      lane.ops = [];
      lane.bufferedBytes = 0;
      lane.replayQueue = [];
      this.lanes.delete(lane.sessionId);
      bytes -= released;
      count--;
      evicted.push(lane.sessionId);
    }
    return evicted;
  }

  /** Drop all lanes (unpair / credentials cleared). */
  clear(): void {
    this.generation += 1;
    if (this.liveFlushTimer) clearTimeout(this.liveFlushTimer);
    this.liveFlushTimer = null;
    this.liveFlushLanes.clear();
    for (const lane of this.lanes.values()) {
      if (lane.retryTimer) clearTimeout(lane.retryTimer);
    }
    this.lanes.clear();
  }

  private laneFor(sessionId: string): SessionLane {
    let lane = this.lanes.get(sessionId);
    if (!lane) {
      lane = {
        sessionId,
        lastUsed: ++this.cacheClock,
        generation: this.generation,
        chain: Promise.resolve(),
        cursor: newCursor(),
        timeline: null,
        ops: [],
        nextSeq: 0,
        bufferedBytes: 0,
        droppedEvents: 0,
        replayQueue: [],
        syncStatus: undefined,
        preview: false,
        backpressured: false,
        lastSyncStateKey: "",
        established: false,
        baselineVersion: 0,
        retryAttempt: 0,
        retryNotBefore: 0,
        retryTimer: null,
      };
      this.lanes.set(sessionId, lane);
    }
    return lane;
  }

  private scheduleLiveFlush(lane: SessionLane, delay = this.options.liveEventFrameMs): void {
    this.liveFlushLanes.add(lane);
    if (this.liveFlushTimer) return;
    this.liveFlushTimer = setTimeout(() => {
      this.liveFlushTimer = null;
      const lanes = [...this.liveFlushLanes];
      this.liveFlushLanes.clear();
      for (const pending of lanes) {
        if (this.isCurrent(pending)) this.loop(pending);
      }
    }, delay);
  }

  private invalidateBaseline(lane: SessionLane): void {
    lane.established = false;
    lane.baselineVersion += 1;
  }

  private enqueueReplay(lane: SessionLane, request: ReconcileRequest): void {
    // A prefix request queued behind an opening full replay does not need to
    // discard that in-flight pass: the open already reads from -1, and the
    // prefix request will run its own fresh pass after it settles. Other fresh
    // reasons (resend/truncated) still supersede an in-flight pass.
    const behindOpeningFullReplay = request.reason === "prefix"
      && lane.reconciling?.reason === "open";
    if (requiresFreshPrefix(request.reason) && !behindOpeningFullReplay) {
      this.invalidateBaseline(lane);
    }
    const matches = (existing: ReconcileRequest) =>
      existing.reason === request.reason && existing.runId === request.runId;
    const duplicate = (lane.reconciling && matches(lane.reconciling)) || lane.replayQueue.some(matches);
    if (duplicate) return;
    if (lane.replayQueue.length >= MAX_REPLAY_QUEUE) return;
    lane.replayQueue.push(request);
    this.setSyncStatus(lane, lane.retryNotBefore > Date.now() ? "retrying" : "syncing");
    this.emitSyncState(lane);
    this.loop(lane);
  }

  /** Serial loop — reconciles first, then the queued ops, atomically. */
  private loop(lane: SessionLane): void {
    lane.chain = lane.chain
      .then(() => this.step(lane))
      .catch(() => {
        // A failed step must never kill the lane chain.
      });
  }

  private async step(lane: SessionLane): Promise<void> {
    if (!this.isCurrent(lane)) return;
    if (lane.retryNotBefore > Date.now()) {
      this.scheduleRetry(lane);
      return;
    }
    let justReconciledRun: string | null = null;
    const request = lane.replayQueue.shift();
    if (request) {
      lane.reconciling = request;
      this.setSyncStatus(lane, "syncing");
      const failure = await this.runReconcile(lane, request);
      lane.reconciling = undefined;
      if (!this.isCurrent(lane)) return;
      if (failure) {
        // Preserve both the reconcile instruction and every queued live op.
        // Marking a failed request as "just reconciled" made applyOps discard
        // the gap event and its suffix under exactly the weak-network condition
        // reconcile is meant to heal.
        lane.replayQueue.unshift(request);
        lane.retryAttempt += 1;
        const delay = Math.min(
          RECONCILE_RETRY_MAX_MS,
          500 * 2 ** Math.min(lane.retryAttempt - 1, 6),
        );
        lane.retryNotBefore = Date.now() + delay;
        this.setSyncStatus(lane, "retrying");
        this.deps.onFailure?.({
          sessionId: lane.sessionId,
          ...(failure.runId ? { runId: failure.runId } : {}),
          reason: request.reason,
          stage: failure.stage,
          attempt: lane.retryAttempt,
          retryInMs: delay,
          error: failure.error,
        });
        this.scheduleRetry(lane);
        return;
      }
      lane.retryNotBefore = 0;
      if (lane.retryTimer) clearTimeout(lane.retryTimer);
      lane.retryTimer = null;
      justReconciledRun = request.runId ?? null;
    }
    await this.applyOps(lane, justReconciledRun);
    if (request && lane.retryNotBefore === 0) {
      lane.retryAttempt = 0;
      this.deps.onRecovered?.(lane.sessionId);
    }
    if (lane.replayQueue.length === 0 && lane.retryNotBefore === 0) {
      this.setSyncStatus(lane, "idle");
    }
    this.maybeClearBackpressure(lane);
    this.emitSyncState(lane);
  }

  private setSyncStatus(lane: SessionLane, status: TimelineSyncStatus): void {
    if (!this.isCurrent(lane) || lane.syncStatus === status) return;
    lane.syncStatus = status;
    this.deps.onSyncStatus?.(lane.sessionId, status);
    this.emitSyncState(lane);
  }

  private emitSyncState(lane: SessionLane): void {
    if (!this.deps.onSyncState || !this.isCurrent(lane)) return;
    const state = this.syncStateFor(lane.sessionId);
    const key = `${state.readable}:${state.syncing}:${state.caughtUp}:${state.preview}:${state.phase}:${state.status}:${state.pendingReconciles}:${state.backpressured}:${state.caughtUpHighWater}:${state.backlogBytes}`;
    if (key === lane.lastSyncStateKey) return;
    lane.lastSyncStateKey = key;
    this.deps.onSyncState(lane.sessionId, state);
  }

  private maybeClearBackpressure(lane: SessionLane): void {
    if (!lane.backpressured) return;
    if (lane.bufferedBytes <= this.options.backlogLowWaterBytes
      && lane.replayQueue.length === 0 && !lane.reconciling) {
      lane.backpressured = false;
      this.emitSyncState(lane);
    }
  }

  private scheduleRetry(lane: SessionLane): void {
    if (!this.isCurrent(lane)) return;
    if (lane.retryTimer) return;
    const delay = Math.max(0, lane.retryNotBefore - Date.now());
    lane.retryTimer = setTimeout(() => {
      lane.retryTimer = null;
      if (!this.isCurrent(lane)) return;
      this.loop(lane);
    }, delay);
  }

  private async runReconcile(
    lane: SessionLane,
    request: ReconcileRequest,
  ): Promise<{ stage: SyncStage; runId?: string; error: unknown } | null> {
    if (lane.sessionId === "") return null; // the draft lane has no desktop state.
    let stage: SyncStage = "get_state";
    let targetRunId = request.runId ?? "";
    const version = lane.baselineVersion;
    const isCurrent = () => this.isCurrent(lane) && lane.baselineVersion === version;
    const started = performance.now();
    let stageStarted = started;
    const stagesMs: SyncTiming["stagesMs"] = {};
    let replayPlan: SyncTiming["replayPlan"];
    let outcome: SyncTiming["outcome"] = "failure";
    lane.replayFallback = undefined;
    const enterStage = (next: SyncStage) => {
      const now = performance.now();
      stagesMs[stage] = now - stageStarted;
      stageStarted = now;
      stage = next;
    };
    try {
      // An opening state is consumed once. A failed reconcile must retry
      // against fresh state, not keep reusing a rejected/stale promise.
      const initialState = request.initialState;
      delete request.initialState;
      // A reconcile that is going to read durable history whatever the state
      // answers (`open`, `reconnect`, or a lane with nothing established yet)
      // reads it now, beside the state read rather than after it. The two
      // requests are independent, and this is the reader's whole wait: a phone
      // opening a conversation pays them over one relay link, one round trip
      // after another. The history read keeps its own cancellation — a state
      // rejection drops the result through `isCurrent` — so nothing is
      // committed on behalf of a lane that has moved on.
      const readsHistoryAnyway =
        request.reason === "open" ||
        request.reason === "reconnect" ||
        lane.timeline === null;
      // Issue the state read first: the pair is in flight together either way,
      // and keeping `get_state` ahead of the history page on the wire leaves
      // every ordered fixture — and every earlier reader of a trace — true.
      const stateRead = initialState ?? this.deps.requestGetState(lane.sessionId);
      const earlyHistory = readsHistoryAnyway
        ? this.deps.requestHistory(lane.sessionId, isCurrent)
        : null;
      // If the state read fails first this chain is abandoned; it must not
      // surface afterwards as an unhandled rejection.
      earlyHistory?.catch(() => undefined);
      const state = await stateRead;
      if (!isCurrent()) throw new Error("stale_sync_lane");
      let activeRunId = state.activeRun?.runId ?? "";
      // The reconcile target is the requested run (a snapshot-flip run that
      // just settled is no longer active) else the active run.
      targetRunId = request.runId || activeRunId ||
        (lane.timeline?.streaming ? lane.timeline.currentRunId ?? "" : "");

      const refreshHistory = this.needsHistory(lane, targetRunId, request);
      if (refreshHistory) {
        enterStage("history");
        // The stage label covers whichever read is still running: when the
        // history read started beside the state read, this wait is only its
        // tail, so `get_state` reports the overlap and `history` the remainder.
        const history = await (earlyHistory ?? this.deps.requestHistory(lane.sessionId, isCurrent));
        if (!isCurrent()) throw new Error("stale_sync_lane");
        const settledReply = history.items.some(item =>
          item.kind === "message" && item.role === "assistant" && item.runId === targetRunId &&
          (item.durationMs != null || item.failed || item.stopped),
        );
        // The run can finish between get_state and history. Its durable terminal
        // reply is newer evidence: never replace it with a cached active prefix.
        if (settledReply && activeRunId === targetRunId) activeRunId = "";
        let base: TimelineState = { ...mergeLiveInto(history, lane.timeline, targetRunId || activeRunId), streaming: !!activeRunId, compacting: state.isCompacting === true };
        // Refresh durable rows/attachments even on warm opens, but do not
        // download the already-proven active prefix again. Its projector and
        // visible items must be retained together, not just the cursor.
        const prefixDecision = this.runPrefixDecision(lane, targetRunId, activeRunId, request.reason);
        const resume = prefixDecision === "reused";
        const cachedHighWater = cursorHighWater(lane.cursor, targetRunId);
        const since = resume ? cachedHighWater : -1;
        if (resume) base = retainRunPrefix(base, lane.timeline!, targetRunId);
        // A settled durable reply already contains the terminal metadata. Still
        // read replay for its cursor, but never replace that reply with a partial
        // or evicted replay when reopening idle.
        const durableReply = !activeRunId && settledReply;
        if (targetRunId) {
          replayPlan = { mode: resume ? "incremental" : "full", sinceIdx: since, cachedHighWater, prefixDecision };
          // History is already readable. A cold open must not wait for every
          // replay page before its first paint (or turn a slow replay into a
          // history timeout). This preview does NOT establish the lane or
          // advance its cursor; live ops still queue behind the full replay.
          if (lane.timeline === null || durableReply) {
            lane.timeline = {
              ...base,
              streaming: !!activeRunId,
              items: base.items.map(item =>
                item.kind === "message" && item.role === "assistant" && item.runId === activeRunId
                  ? { ...item, streaming: true }
                  : item,
              ),
            };
            // A preview is readable history, not a caught-up lane: replay is
            // still in flight and its cursor/baseline are not established yet.
            lane.preview = true;
            this.commit(lane);
            this.emitSyncState(lane);
          }
          enterStage("replay");
          const replay = await this.replayInto(lane, base, targetRunId, since);
          if (replay.usedSnapshot && replayPlan) replayPlan.mode = "snapshot";
          if (!isCurrent()) throw new Error("stale_sync_lane");
          base = durableReply ? base : replay.timeline;
          lane.cursor = replay.cursor;
        }
        // A read from the run's start that came back without its terminal is
        // the log itself saying the run has not finished — the second source
        // `runInFlight` needs, and the one that survives the host's snapshot
        // having been taken before the run was. `base.streaming` is that
        // verdict: the replay settles it to false on an `agent_end` and leaves
        // it true when the events carry no terminal.
        const logUnfinished = since === -1 && !durableReply && base.streaming === true;
        // A session with nothing running must not inherit a cached generating
        // flag — but "get_state named no active run" is one answer about
        // liveness, not the only one (see `runInFlight`). The reply settles only
        // when both sources agree that it has.
        lane.timeline = runInFlight({
          runId: targetRunId,
          activeRunId,
          interruptedRunId: interruptedRunId(state),
          logUnfinished,
          items: base.items,
        })
          ? markRunStreaming(base, targetRunId)
          : settledTimeline(base);
        this.commit(lane);
      } else {
        enterStage("replay");
        await this.tailReconcile(lane, targetRunId);
        const inFlight = runInFlight({
          runId: targetRunId,
          activeRunId,
          interruptedRunId: interruptedRunId(state),
          // A tail read proves a suffix, never the run's end: it cannot keep a
          // flag alive here, so silence settles as it always has.
          logUnfinished: false,
          items: lane.timeline?.items ?? [],
        });
        if (inFlight && lane.timeline) {
          const marked = markRunStreaming(lane.timeline, targetRunId);
          if (marked !== lane.timeline) {
            lane.timeline = marked;
            this.commit(lane);
          }
        } else if (lane.timeline?.streaming) {
          lane.timeline = settledTimeline(lane.timeline);
          this.commit(lane);
        }
      }
      if (!isCurrent()) throw new Error("stale_sync_lane");
      // Historical run events may describe an older compaction. The session
      // snapshot owns the baseline; live events queued during this reconcile
      // are applied afterwards and can release or acquire the fence.
      if (lane.timeline) {
        // A manual compaction that the session says is no longer running owes
        // its divider a terminal frame this client may never receive (the agent
        // restarted mid-summary, the stream dropped). Between turns the
        // snapshot is the authority, so the placeholder is closed here rather
        // than left reading "compacting" for the rest of the session. The
        // running fence itself is only ever *released* by this answer, never
        // acquired, so a compaction still in flight keeps its divider.
        const items = state.isCompacting === true
          ? lane.timeline.items
          : settleInterruptedStandaloneCompactions(lane.timeline.items);
        const compacting = state.isCompacting === true;
        if (items !== lane.timeline.items || (lane.timeline.compacting === true) !== compacting) {
          lane.timeline = { ...lane.timeline, items, compacting };
          this.commit(lane);
        }
      }
      lane.established = true;
      lane.preview = false;
      this.maybeClearBackpressure(lane);
      outcome = "success";
      this.emitSyncState(lane);
      return null;
    } catch (error) {
      // Network/desktop failure mid-reconcile — keep the last committed
      // snapshot and let the lane's bounded retry timer try the same instruction.
      return {
        stage,
        ...(targetRunId ? { runId: targetRunId } : {}),
        error,
      };
    } finally {
      const now = performance.now();
      stagesMs[stage] = now - stageStarted;
      this.deps.onTiming?.({
        sessionId: lane.sessionId,
        ...(targetRunId ? { runId: targetRunId } : {}),
        reason: request.reason,
        attempt: lane.retryAttempt + 1,
        elapsedMs: now - started,
        stagesMs,
        ...(replayPlan ? { replayPlan } : {}),
        ...(lane.replayFallback ? { replayFallback: lane.replayFallback } : {}),
        outcome: isCurrent() ? outcome : "stale",
      });
      this.emitSyncState(lane);
    }
  }

  /**
   * Fold a run's missing tail onto the live snapshot. The prefix is already
   * complete and stays untouched — this is gap fill, a reconnect while
   * streaming, and the snapshot-flip check for a run that just settled.
   */
  private async tailReconcile(lane: SessionLane, runId: string): Promise<void> {
    if (!runId || !lane.timeline) return;
    const since = cursorHighWater(lane.cursor, runId);
    const replay = await this.replayInto(lane, lane.timeline, runId, since);
    if (!this.isCurrent(lane)) throw new Error("stale_sync_lane");
    lane.cursor = replay.cursor;
    lane.timeline = replay.timeline;
    this.commit(lane);
  }

  /**
   * Fetch a run's events from `since` and fold them into `base`. A FULL fetch
   * (since = -1) rebuilds the run's items from the replay (strip first, then
   * re-apply); a TAIL fetch appends without touching existing items. Both
   * advance the cursor; a full fetch marks the prefix complete.
   */
  private async replayInto(
    lane: SessionLane,
    base: TimelineState,
    runId: string,
    since: number,
  ): Promise<{ timeline: TimelineState; cursor: RunCursor; usedSnapshot?: boolean }> {
    const version = lane.baselineVersion;
    const isCurrent = () => this.isCurrent(lane) && lane.baselineVersion === version;
    let result: ReplayResult;
    try {
      result = await this.deps.fetchReplay(lane.sessionId, runId, since, isCurrent);
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      if (isReplayFallbackReason(reason)) this.reportReplayFallback(lane, runId, reason, null);
      throw error;
    }
    if (!isCurrent()) throw new Error("stale_sync_lane");
    const cursor = new Map(lane.cursor);
    // A replacement can rewind. Never pair a rebuilt prefix with a cursor or
    // dedup keys belonging to the superseded snapshot.
    if (since === -1 || result.projection?.events?.length) cursor.delete(runId);
    if (result.projection?.events?.length) {
      // A folded projection's run id rides on the envelope, not necessarily on
      // each event. Stamp the replayed run's id onto the events so the
      // projection's agent_start/agent_end match the same `assistant:{runId}`
      // item as the live stream — without this, agent_start builds an
      // `assistant:` ghost that no later agent_end can clear, leaving a
      // permanent run indicator.
      const events = withRun(result.projection.events, runId);
      const cursorIdx = result.projection.cursor;
      const projectionRun = result.projection.runId;
      let previousIdx = -1;
      const ordered = events.every(event => {
        const idx = event.idx;
        const valid = Number.isSafeInteger(idx) && (idx as number) >= 0
          && (idx as number) <= (cursorIdx as number) && (idx as number) > previousIdx;
        previousIdx = idx ?? -1;
        return valid;
      });
      if ((projectionRun && projectionRun !== runId) || events.some(event => event.runId !== runId)
        || !Number.isSafeInteger(cursorIdx) || cursorIdx < 0
        || !ordered
        || (result.watermark !== undefined && cursorIdx !== result.watermark)) {
        this.reportReplayFallback(lane, runId, "replay_projection_invalid", result);
        this.invalidateBaseline(lane);
        throw new Error("replay_projection_invalid");
      }
      const stripped = freshRunBase(base, runId);
      const projected = await applyReplayEvents(emptyTimeline(), events, { isCurrent });
      advanceCursor(cursor, runId, cursorIdx, true);
      return {
        cursor,
        usedSnapshot: true,
        timeline: {
          ...stripped,
          // A snapshot can carry the same user_message already supplied by
          // durable history. Keep its authoritative row/attachments once.
          items: mergeLiveInto(stripped, projected, runId).items,
          liveRuns: new Map([...(stripped.liveRuns ?? []), ...(projected.liveRuns ?? [])]),
          seenEvents: new Set([...stripped.seenEvents, ...projected.seenEvents]),
          currentRunId: projected.currentRunId,
          streaming: projected.streaming,
        },
      };
    }
    const events = withRun(result.events, runId);
    if (events.some(event => event.runId !== runId)) {
      this.reportReplayFallback(lane, runId, "replay_run_changed", result);
      this.invalidateBaseline(lane);
      throw new Error("replay_run_changed");
    }
    // A bounded first paint of an in-flight run may start inside the run and
    // report `startIdx`. Its proven range begins one index before that start,
    // not at 0; demanding the skipped head here is what trapped the lane in
    // `retrying` on long runs.
    const validationSince = result.startIdx !== undefined ? result.startIdx - 1 : since;
    if (since >= 0 || result.startIdx !== undefined
      || (result.watermark !== undefined && !result.truncated)) {
      // A tail (and a watermarked full reply) must be contiguous and reach the pinned watermark. Do not
      // advance over a gap or accept a reset journal as an empty successful
      // sync. Preserve the UI, invalidate the baseline, and retry from -1.
      //
      // "Contiguous" means one event per index only for a peer that trims
      // nothing. A lean peer omits slices on purpose (the client declared
      // `lean_events_v1`), so it states how many source events the range held
      // (`rawEvents`) and ordering plus that count take the place of counting
      // arrivals — see `tailCoversRange`.
      const invalid = result.truncated
        || !tailCoversRange(events, validationSince, result.watermark, result.rawEvents);
      if (invalid) {
        this.reportReplayFallback(lane, runId, "replay_prefix_invalid", result);
        this.invalidateBaseline(lane);
        throw new Error("replay_prefix_invalid");
      }
    }
    const completePrefix = result.completePrefix;
    const watermark = Number.isSafeInteger(result.watermark) && (result.watermark as number) >= 0
      ? result.watermark as number
      : undefined;
    if (events.length === 0) {
      // A bounded first paint whose lean window was trimmed away entirely still
      // proved coverage through its watermark; moving the cursor there keeps the
      // next pushed frame from looking like a gap.
      if (watermark !== undefined)
        advanceCursor(cursor, runId, watermark, completePrefix);
      return { timeline: base, cursor };
    }
    const partialFirstPaint = since === -1 && result.startIdx !== undefined && result.startIdx > 0;
    let next = await applyReplayEvents(partialFirstPaint ? emptyTimeline() : since === -1 ? freshRunBase(base, runId) : base, events, {
      isCurrent,
      onEvent: ev => advanceCursor(cursor, ev.runId ?? runId, ev.idx ?? -1, completePrefix),
    });
    if (partialFirstPaint)
      next = mergePartialRunReplay(base, next, runId);
    // A trimmed feed can drop the range's trailing events too; the read still
    // covered through its pinned watermark.
    if (watermark !== undefined)
      advanceCursor(cursor, runId, watermark, completePrefix);
    const settled = events.some((ev) => ev.type === "agent_end");
    if (result.truncated) next = { ...next, items: upsertTruncationNotice(next.items, runId) };
    // A settled replay overrides the live streaming flag; an empty replay
    // leaves it alone (the run may have ended between the fetch and now).
    return { timeline: { ...next, streaming: settled ? false : next.streaming }, cursor };
  }

  private reportReplayFallback(
    lane: SessionLane,
    runId: string,
    reason: string,
    result: ReplayResult | null,
  ): void {
    const bytes = result ? estimateReplayBytes(result) : 0;
    lane.replayFallback = { reason, bytes };
    this.deps.onReplayFallback?.({
      sessionId: lane.sessionId,
      ...(runId ? { runId } : {}),
      reason,
      bytes,
    });
  }

  /**
   * Apply the queued synchronous ops to the snapshot in order. `justReconciledRun`
   * is the run the immediately-preceding reconcile covered. If the journal
   * still has not caught up to a queued gap, retain the tail and use bounded
   * backoff; neither dropping it nor an immediate replay loop is safe.
   */
  private async applyOps(lane: SessionLane, justReconciledRun: string | null): Promise<void> {
    if (lane.ops.length === 0) {
      this.maybeClearBackpressure(lane);
      this.emitSyncState(lane);
      return;
    }
    let timeline = lane.timeline ?? emptyTimeline();
    const ops = lane.ops;
    lane.ops = [];
    const deadline = Date.now() + this.options.batchBudgetMs;
    const generation = lane.generation;
    const isCurrent = () => lane.generation === generation && this.isVisible(lane.sessionId);
    const beforeStreaming = timeline.streaming;
    let flipRunId: string | undefined;
    let changed = false;
    let processedEvents = 0;
    const pendingKeys = new Set<string>();
    let batch: ReturnType<typeof createStreamEventBatch> | null = null;
    const flushBatch = () => {
      if (!batch) return;
      timeline = batch.finish();
      batch = null;
    };
    const commitBoundary = () => {
      flushBatch();
      if (changed) {
        lane.timeline = timeline;
        this.commit(lane);
        changed = false;
      }
    };
    const append = (event: StreamEvent) => {
      batch ??= createStreamEventBatch(timeline);
      batch.append(event);
      if (event.runId != null && typeof event.idx === "number" && event.idx >= 0)
        pendingKeys.add(`${event.runId}:${event.idx}`);
      changed = true;
      if (event.type === "agent_end") flipRunId = event.runId ?? flipRunId;
    };

    for (let index = 0; index < ops.length; index += 1) {
      // A burst can contain thousands of tokens. Draining it in one promise
      // microtask starves native back/touch events, even though navigation
      // itself never awaits the run. Commit a bounded prefix, then yield via
      // a timer (not another promise) so the UI can leave the conversation.
      // The batch yields on whichever comes first: the event limit or the
      // time budget.
      const op = ops[index];
      if (!op) continue;
      const budgetReached = (processedEvents > 0 || index > 0) && Date.now() >= deadline;
      if ((op.kind === "event" && processedEvents >= this.options.batchEventLimit) || budgetReached) {
        lane.ops.unshift(...ops.slice(index));
        this.scheduleLiveFlush(lane, 0);
        break;
      }
      if (op.kind === "event") processedEvents += 1;
      if (op.kind === "mutate") {
        flushBatch();
        const next = op.apply(timeline);
        if (next !== timeline) {
          timeline = next;
          changed = true;
        }
        continue;
      }
      let event = op.event;
      const requiredContent = !hasEventPayload(event) && event.data.length <= 32 * 1024
        && event.data.includes('"content_refs"') && needsContentHydration(event.type, eventPayload(event, event.data));
      if (requiredContent || (!hasEventPayload(event) && event.data.length > 32 * 1024)) {
        // Publish the already-applied prefix before yielding to IO. A failed
        // body read keeps this event and every later operation pending.
        flushBatch();
        if (changed) { lane.timeline = timeline; this.commit(lane); changed = false; }
        try {
          if (!this.deps.hydrateEvent && requiredContent) throw new Error("content_reader_unavailable");
          if (this.deps.hydrateEvent) {
            event = await this.deps.hydrateEvent(lane.sessionId, event, isCurrent);
          } else {
            const data = await parseJsonText(event.data, { isCurrent });
            if (needsContentHydration(event.type, data)) throw new Error("content_reader_unavailable");
            event = withEventPayload(event, data);
          }
          if (!isCurrent()) return;
        } catch {
          if (!isCurrent()) return;
          lane.ops.unshift(...ops.slice(index));
          this.enqueueReplay(lane, { reason: "gap", runId: event.runId });
          break;
        }
      }
      // The broadcaster keeps the settled run's run_id + idx until the next
      // run starts, so a standalone compaction emitted between runs arrives
      // stamped inside that run at an idx past its end. It is session fan-out,
      // not run content (desktop parity: #750's is_run_stamped_fanout): apply
      // it without cursor bookkeeping. Treating it as run content either
      // replays a settled run on every compaction (its frames never enter the
      // run's replay, so the "gap" can never heal) or, once the cursor moved
      // past the stamped idx, drops the compaction's only terminal event.
      if (isRunStampedCompaction(event)) {
        lane.bufferedBytes -= op.bytes;
        append(event);
        if (CONTROL_EVENT_TYPES.has(event.type)) commitBoundary();
        continue;
      }
      const wasFirst = event.runId != null && !lane.cursor.has(event.runId);
      const omitsIndices = this.deps.feedOmitsIndices?.() === true;
      const verdict = nextEvent(lane.cursor, event.runId, event.idx, event.coalescedCount, {
        omitIndices: omitsIndices,
        data: event.data,
      });
      if (verdict.kind === "overlap") {
        // A merged event whose range starts below the high-water: a reconcile
        // landed while the desktop was still holding its merge window open, so
        // the merge covers source events this session already applied. Its text
        // cannot be trimmed (the merge hides where the already-seen head ends),
        // and appending it wholesale would render that overlap twice — the
        // reader sees the reply's tail again with a code fence reopened inside
        // it. Drop the merge and take the range from durable replay, which
        // carries every source event exactly once.
        lane.bufferedBytes -= op.bytes;
        if (event.runId) this.enqueueReplay(lane, { reason: "gap", runId: event.runId });
        continue;
      }
      if (verdict.kind === "gap") {
        // Preserve the entire suffix, including mutations and terminal events.
        lane.ops.unshift(...ops.slice(index));
        if (event.runId) {
          if (justReconciledRun === event.runId) {
            lane.retryAttempt += 1;
            const delay = Math.min(RECONCILE_RETRY_MAX_MS, 500 * 2 ** Math.min(lane.retryAttempt - 1, 6));
            lane.retryNotBefore = Date.now() + delay;
            this.deps.onFailure?.({
              sessionId: lane.sessionId,
              runId: event.runId,
              reason: "gap",
              stage: "replay",
              attempt: lane.retryAttempt,
              retryInMs: delay,
              error: new Error("replay_gap_unresolved"),
            });
            this.scheduleRetry(lane);
          }
          this.enqueueReplay(lane, { reason: "gap", runId: event.runId });
        }
        break;
      }
      lane.bufferedBytes -= op.bytes;
      if (verdict.kind === "dup") {
        // A late out-of-order event below the high-water is not always a
        // duplicate: if its own key never reached the timeline but the index
        // right before it did, the prefix has a hole. Rebuild from the durable
        // journal rather than silently dropping it.
        const key = event.runId != null && typeof event.idx === "number" && event.idx >= 0
          ? `${event.runId}:${event.idx}` : null;
        if (key && !timeline.seenEvents.has(key) && !pendingKeys.has(key)) {
          const prevKey = `${event.runId}:${(event.idx as number) - 1}`;
          if ((event.idx as number) > 0
            && (timeline.seenEvents.has(prevKey) || pendingKeys.has(prevKey))) {
            this.enqueueReplay(lane, { reason: "gap", runId: event.runId ?? "" });
          }
        }
        continue;
      }
      if (verdict.kind === "apply") {
        advanceCursor(lane.cursor, event.runId!, verdict.idx);
        append(event);
        if (CONTROL_EVENT_TYPES.has(event.type)) commitBoundary();
        // A run whose first seen frame leaves its prefix incomplete is a run
        // this client joined in flight: the beginning — the prompt, the reply's
        // first half — is only in the journal, so reconcile it from -1. The
        // cursor already knows whether the beginning is present: a frame that
        // covers it (a coalesced range from idx 0) marks the prefix complete and
        // spends nothing here.
        //
        // The trimmed lane's tolerance for holes (above) is the *other* case and
        // must not reach this one: it is about slices the peer omits inside a run
        // this client already renders whole. A join is missing the *envelope*
        // events — the prompt, `agent_start`, the reply's text — and
        // `remote_host::lean` drops reasoning/argument slices, never those, so
        // the journal can rebuild exactly what this client displays. The
        // desktop's remote client (`useRemoteTimeline`) draws the same line
        // between a joined run and a hole it is already following.
        if (wasFirst && !isPrefixComplete(lane.cursor, event.runId)) {
          this.enqueueReplay(lane, { reason: "prefix", runId: event.runId ?? "" });
        }
      } else {
        // untracked — no cursor, apply as-is (dedup lives in the reducer).
        append(event);
        if (CONTROL_EVENT_TYPES.has(event.type)) commitBoundary();
      }
    }

    flushBatch();
    if (changed) {
      lane.timeline = timeline;
      this.commit(lane);
    }
    this.maybeClearBackpressure(lane);
    this.emitSyncState(lane);
    // A run settling in this batch may have lost its tail (M11) — reconcile
    // the settled run so the durable journal supersedes the partial replay.
    // Only when it might have: a terminal applied over a contiguous prefix
    // means the run is already whole here, and re-reading it would show a sync
    // notice for content that is on screen.
    if (
      beforeStreaming &&
      !timeline.streaming &&
      flipRunId &&
      !this.runCompleteLocally(lane.sessionId, flipRunId)
    ) {
      this.enqueueReplay(lane, { reason: "snapshot-flip", runId: flipRunId });
    }
  }

  private runPrefixDecision(lane: SessionLane, runId: string, activeRunId: string, reason: ReconcileReason): PrefixReuseDecision {
    if (reason !== "open" && reason !== "reconnect") return "reconcile-requires-full";
    const cached = lane.timeline;
    if (!cached) return "no-cache";
    if (!lane.established) return "baseline-untrusted";
    if (!runId || runId !== activeRunId || cached.currentRunId !== runId) return "run-inactive-or-changed";
    const accumulator = cached.liveRuns?.get(runId);
    if (!accumulator) return "missing-projector";
    if (!cached.streaming || !accumulator.streaming) return "not-streaming";
    if (!isPrefixComplete(lane.cursor, runId)) return "prefix-incomplete";
    if (!cached.items.some(item => item.id === accumulator.assistantId)) return "missing-assistant";
    if (cached.items.some(item => item.runId === runId && item.kind === "notice" && item.text === "truncated")) return "truncated";
    return "reused";
  }

  private needsHistory(lane: SessionLane, runId: string, request: ReconcileRequest): boolean {
    // Open/reconnect still refresh durable history. Only their active replay
    // may reuse a prefix after runPrefixDecision checks the complete cached unit.
    if (
      request.reason === "open" ||
      requiresFreshPrefix(request.reason) ||
      request.reason === "reconnect"
    )
      return true;
    // A lane with no established timeline has no live baseline to top up — the
    // only way to build it is from durable history (idle sessions have no
    // active run for a tail reconcile to target).
    if (!lane.established || lane.timeline === null) return true;
    return !isPrefixComplete(lane.cursor, runId);
  }

  private commit(lane: SessionLane): void {
    lane.cachedBytes = undefined;
    if (!lane.timeline || !this.isCurrent(lane)) return;
    for (const fn of this.subscribers) {
      fn({ sessionId: lane.sessionId, timeline: lane.timeline, cursor: lane.cursor });
    }
  }

  private isVisible(sessionId: string): boolean {
    return sessionId === "" || this.deps.isSessionVisible?.(sessionId) !== false;
  }

  private isCurrent(lane: SessionLane): boolean {
    return lane.generation === this.generation && this.lanes.get(lane.sessionId) === lane
      && this.isVisible(lane.sessionId);
  }
}

/** A compaction lifecycle frame the broadcaster stamped with the surrounding
 * run's identity because it was emitted between runs. Only run-stamped frames
 * are exempted: cursor-less frames were never tracked anyway, and a run's own
 * pre_turn/mid_turn compaction IS run content (it sits inside the reply's
 * segment stream, journaled and replayable with the run). */
function isRunStampedCompaction(event: StreamEvent): boolean {
  return event.type.startsWith("compaction_") && event.runId != null;
}

/**
 * The queued work a replaced lane hands to its successor.
 *
 * A restart swaps the lane, and with it everything the old one was holding —
 * but a `mutate` is *local intent* the durable journal cannot rebuild (an
 * approval decision, an optimistic bubble, a paged-in older history row). A
 * caller that parks one behind an in-flight reconcile and waits for the lane
 * to publish it would otherwise be starved for good: whatever replaces the
 * lane drops the op with it, and on a foreground return that is a restart
 * (visibility loss parks the op, the reconnect's `restartAll` then discards
 * it). So mutations come across, and the successor's first step applies them
 * after its own reconcile — over the fresh baseline they describe, which is
 * exactly where the intent belongs.
 *
 * Replayable live events deliberately do not come across. A restart rebuilds
 * the lane's content from durable replay, so a carried live frame could only
 * duplicate what that rebuild already applied (or, for a frame the journal has
 * not caught up with, strand an idx the successor's cursor has moved past).
 * Non-replayable live events (no run/idx, or run-stamped compaction fan-out)
 * cannot be rebuilt from the journal, so they travel with the mutations.
 */
function carryReliableOps(previous: SessionLane | undefined): Op[] {
  return (previous?.ops ?? []).filter(
    (op) => op.kind === "mutate" || !op.replayable,
  );
}

/** Live events with a replayable position can be rebuilt from durable history. */
function isReplayableEvent(event: StreamEvent): boolean {
  return event.runId != null && typeof event.idx === "number"
    && Number.isSafeInteger(event.idx) && event.idx >= 0
    && !isRunStampedCompaction(event);
}

function liveEventBytes(event: StreamEvent): number {
  return JSON.stringify(event).length * 2;
}

function estimateReplayBytes(result: ReplayResult): number {
  try {
    return JSON.stringify(result).length * 2;
  } catch {
    return 0;
  }
}

function isReplayFallbackReason(reason: string): boolean {
  return reason.startsWith("replay_");
}

function highWaterForLane(lane: SessionLane): number {
  const current = lane.timeline?.currentRunId ?? "";
  if (current && lane.cursor.has(current)) return cursorHighWater(lane.cursor, current);
  let max = -1;
  for (const cursor of lane.cursor.values()) max = Math.max(max, cursor.highWater);
  return max;
}

/**
 * Whether the run a reconcile is about is still being written.
 *
 * `get_state`'s `activeRun` is the host's in-memory run registry, and the lane
 * used to read "no active run" as "nothing is running" — one source, assumed to
 * be the only one. That is not enough: the state is a snapshot taken for one
 * request, so it can answer about a moment the run had not reached yet (a run
 * that registers just after the snapshot was taken, or whose registry entry a
 * restart took with it). Settling on that silence published a reply whose own
 * log had no terminal in it. Measured on a phone (2026-10-25): a reply with a
 * shell call still running and 36,640 tokens was drawn with a finished footer,
 * and its answer was folded away into "show process".
 *
 * So two independent sources decide, and they fail in different ways — which is
 * exactly why neither is dropped:
 *
 *   1. the host's registry — `activeRun` names the run being worked on, and
 *      `interruptedRun` names the journal's unterminated run that nobody is
 *      working on any more (the agent crashed or restarted mid-run);
 *   2. the run's own log, as this pass just read it: a read from the run's
 *      *start* that came back without an `agent_end` says the run has not
 *      finished. Only a whole-run read counts — a tail read proves a suffix and
 *      says nothing about the rest, so it never keeps a flag alive here, which
 *      is what still lets a lost terminal settle instead of locking the composer
 *      forever.
 *
 * A reply row carrying its own terminal (duration, failed, stopped) settles
 * regardless: that is the run's end as recorded in its own log, and no liveness
 * guess outranks it.
 *
 * What must not decide alone is the log's silence. An agent that died mid-run
 * leaves exactly that shape and nothing would ever settle it — which is what
 * `interruptedRun`, the host's own reconciliation of journal against liveness,
 * is for. Both directions are pinned in the engine tests: a run being written
 * must not read as finished, and an idle session must not read as running.
 */
function runInFlight(args: {
  /** The run this reconcile is about (nothing to judge when empty). */
  runId: string;
  /** `get_state.activeRun`, empty when the host named no run. */
  activeRunId: string;
  /** `get_state.interruptedRun`, empty when the host named none. */
  interruptedRunId: string;
  /** This pass read the run from its start and the log carried no terminal. */
  logUnfinished: boolean;
  items: TimelineState["items"];
}): boolean {
  const { runId, activeRunId, interruptedRunId, logUnfinished, items } = args;
  if (!runId) return false;
  const replies = items.filter(item =>
    item.kind === "message" && item.role === "assistant" && item.runId === runId);
  // The run's own terminal, wherever the row came from.
  if (replies.some(reply =>
    reply.kind === "message" && (reply.durationMs != null || reply.failed || reply.stopped)))
    return false;
  if (activeRunId === runId) return true;
  if (interruptedRunId === runId) return false;
  return logUnfinished;
}

/** The host's report of a run that ended without a terminal. */
function interruptedRunId(state: RemoteSessionState): string {
  return state.interruptedRun?.runId ?? "";
}

/** Keep the in-flight run's rows consistent with the lane's own flag. A
 * durable folded row carries no `streaming` flag of its own, so a reconcile
 * whose replay contributed nothing for it (an empty bounded first paint) could
 * leave the lane streaming (composer: stop button) while the reply row read
 * settled (footer: "completed"). Liveness decided by `runInFlight` owns both. */
function markRunStreaming(timeline: TimelineState, runId: string): TimelineState {
  if (!runId) return timeline;
  let changed = timeline.streaming !== true;
  const items = timeline.items.map(item => {
    if (item.kind === "message" && item.role === "assistant" && item.runId === runId
      && item.streaming !== true) {
      changed = true;
      return { ...item, streaming: true };
    }
    return item;
  });
  return changed ? { ...timeline, streaming: true, items } : timeline;
}

/** A timeline with nothing in flight: what a session with no live run shows. */
function settledTimeline(timeline: TimelineState): TimelineState {
  return {
    ...timeline,
    streaming: false,
    items: timeline.items.map(item =>
      item.kind === "message" && item.streaming ? { ...item, streaming: false } : item,
    ),
  };
}

function freshRunBase(base: TimelineState, runId: string): TimelineState {
  return {
    ...stripRunItems(base, runId),
    seenEvents: new Set([...base.seenEvents].filter(key => !key.startsWith(`${runId}:`))),
  };
}

/** The replayed run's id, stamped onto events the envelope did not name. */
function withRun(events: ReplayEvent[], runId: string): ReplayEvent[] {
  return events.map(event => (event.runId ? event : { ...event, runId }));
}

function requiresFreshPrefix(reason: ReconcileReason): boolean {
  return reason === "prefix" || reason === "resend" || reason === "truncated";
}

/** Keep the active run's proven projection over freshly loaded durable rows.
 * History may already contain a partial assistant entry with a different id;
 * replace that mirror, while retaining authoritative user attachments. */
function retainRunPrefix(base: TimelineState, cached: TimelineState, runId: string): TimelineState {
  const strippedBase = stripRunItems(base, runId);
  // The durable copy of a checkpoint the retained prefix already renders (the
  // prefix outranks a freshly loaded history row — see the compaction identity
  // note in projection.ts).
  const stripped: TimelineState = {
    ...strippedBase,
    items: dropSupersededCompactionDividers(strippedBase.items, cached.items),
  };
  return {
    ...stripped,
    items: [...stripped.items, ...cached.items.filter(item =>
      item.runId === runId && !(item.kind === "message" && item.role === "user"))],
    liveRuns: new Map([...(stripped.liveRuns ?? []), [runId, cached.liveRuns!.get(runId)!]]),
    seenEvents: new Set([...stripped.seenEvents, ...[...cached.seenEvents].filter(key => key.startsWith(`${runId}:`))]),
    currentRunId: runId,
    streaming: true,
  };
}

/**
 * Build the full-reconcile base: durable history is the settled truth; fold in
 * the live cache's items that history doesn't carry and that aren't part of
 * the active run (optimistic bubbles, notices, approval cards) so they survive
 * the rebuild. Live messages already represented by a durable message of the
 * same role and run are dropped, even when their live and entry ids differ.
 *
 * `centredRunId` is the run this reconcile is about (the requested run, else the
 * one `get_state` reports active). The history read is a contiguous tail, so a
 * message from a run the window does not carry is older than everything in it:
 * paging up serves it again, and appending it here claimed it was the newest
 * thing on screen. Measured on a phone (2026-10-20): a 31-minute run streamed
 * live, the app slept across newer exchanges, and the first refresh afterwards
 * drew that old exchange *below* the newest one, so the tail of the transcript
 * read backwards. What may still follow the window is the run in flight, whose
 * rows the window cannot carry whole.
 */
function mergeLiveInto(
  history: TimelineState,
  live: TimelineState | null,
  centredRunId: string,
): TimelineState {
  if (!live) return { ...history, streaming: history.streaming };
  // A durable checkpoint supersedes the live placeholder of the same
  // compaction wherever the placeholder landed (its frames never enter any
  // replay, so nothing else can settle it).
  const compactionFold = foldLiveCompactionPlaceholdersIntoHistory(history.items, live.items);
  const historyItems = compactionFold.history;
  const liveItems = compactionFold.live;
  const historyIds = new Set(historyItems.map((item) => item.id));
  const historyMessageRuns = new Set(
    historyItems.flatMap((item) =>
      item.kind === "message" && item.runId ? [`${item.role}:${item.runId}`] : [],
    ),
  );
  /** Every run the window carries, in any role: its prompt may be durable while
   * the reply row is not (or arrives through a different subscription). */
  const historyRuns = new Set(
    historyItems.flatMap((item) =>
      item.kind === "message" && item.runId ? [item.runId] : [],
    ),
  );
  // Keep only transient items the durable history does not carry: optimistic bubbles, notices,
  // approval cards, and live user mirrors of prompts not yet durable.
  // Settled assistant mirrors have live ids (assistant:<run>) rather than
  // durable entry ids (m_<entry>). Drop them by role + run identity too, or a
  // warm open appends an old reply between the newest prompt and its reply.
  // The active run's *assistant* items are dropped by fullReconcile's stripRunItems
  // (the replay rebuilds them). Cached durable rows outside the new window
  // remain reachable through paging and must not be appended after its tail.
  const folded = liveItems.filter((item) => {
    if (live.durableItemIds?.has(item.id)) return false;
    if (historyIds.has(item.id)) return false;
    if (
      item.kind === "message" &&
      !!item.runId &&
      historyMessageRuns.has(`${item.role}:${item.runId}`)
    ) {
      return false;
    }
    // Same rule for a message whose run the window does not carry at all: it is
    // older than the whole window (the window is a contiguous tail), so paging
    // up is what brings it back. Only the run in flight — which the window
    // cannot carry whole — and the window's own runs (their prompt may be
    // durable before the reply row is) are drawn after the window. An empty
    // window is not evidence of anything: a session with no durable rows keeps
    // what it has. Nor is a prompt this client minted itself (`local:<id>`): it
    // is the only record of a send whose durable row the window may not carry
    // yet (a run still queued behind another), so it is local intent rather
    // than a history row that paging already serves.
    const staleMessageOutsideWindow =
      historyItems.length > 0 &&
      item.kind === "message" &&
      !!item.runId &&
      item.runId !== centredRunId &&
      !historyRuns.has(item.runId) &&
      item.streaming !== true &&
      !(item.role === "user" && !item.id.startsWith("m_"));
    if (staleMessageOutsideWindow) return false;
    // The rule is about *the run* an item belongs to, so a divider-only row —
    // which belongs to no run — never reached it. A manual compaction's marker
    // has no `runId` at all: it is `m_<checkpoint>` (or `compaction:<op>` for
    // one still in flight), and it stayed in `folded` no matter how far the
    // window moved. Measured on a phone (2026-11-15): the divider for a
    // checkpoint three and a half hours old was drawn directly under the newest
    // reply's footer, as if the compaction had just happened.
    //
    // Same reasoning, same answer: the window is a contiguous tail of entries,
    // and a checkpoint it does not carry is older than everything in it, so
    // paging up serves the durable copy in its real place. What may follow the
    // window is a compaction that has not produced a durable row yet — still
    // running, or settled with no checkpoint id to page to.
    const staleDividerOutsideWindow =
      historyItems.length > 0 &&
      isCompactionDividerRow(item) &&
      !(item.segments ?? []).some(segment =>
        segment.kind === "compaction" && segment.status === "running");
    if (staleDividerOutsideWindow) return false;
    return true;
  });
  const settledReplies = new Map(liveItems.flatMap(item =>
    item.kind === "message" && item.role === "assistant" && item.runId && !item.streaming
      ? [[item.runId, item] as const] : [],
  ));
  // The picture a prompt was sent with lives on this device under its picker
  // path; the durable row names the host's copy of the same file. Drawing the
  // prompt from the row below however is what keeps the photo on screen instead
  // of blinking out to a download — see `keepLocalAttachmentPaths`.
  const liveUserAttachments = new Map(liveItems.flatMap(item =>
    item.kind === "message" && item.role === "user" && item.runId && item.attachments?.length
      ? [[item.runId, item.attachments] as const] : [],
  ));
  const items = dropSupersededCompactionDividers(historyItems, liveItems).map(item => {
    if (item.kind !== "message" || !item.runId) return item;
    if (item.role === "user") {
      const attachments = keepLocalAttachmentPaths(
        item.attachments,
        liveUserAttachments.get(item.runId),
      );
      return attachments === item.attachments ? item : { ...item, attachments };
    }
    if (item.role !== "assistant") return item;
    const cached = settledReplies.get(item.runId);
    if (!cached) return item;
    // The entry page can arrive before its terminal metadata is attached.
    // Preserve known stats for this exact run, never infer them from read time.
    return {
      ...item,
      durationMs: item.durationMs ?? cached.durationMs,
      outputTokens: item.outputTokens ?? cached.outputTokens,
      reasoningTokens: item.reasoningTokens ?? cached.reasoningTokens,
    };
  });
  return {
    ...history,
    items: [...items, ...folded],
    // History is authoritative on open; replay/queued events restore live state.
    streaming: history.streaming,
  };
}
