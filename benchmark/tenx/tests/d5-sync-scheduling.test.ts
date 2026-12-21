import type { ReplayEvent } from "@future-os/thread-projection";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_SYNC_OPTIONS,
  SyncEngine,
  type ReplayResult,
  type SyncEngineOptions,
  type TimelineSyncState,
} from "../../../packages/remote-client/src/syncEngine";
import { emptyTimeline, type TimelineState } from "../../../packages/remote-client/src/timeline";

const history = (text = "prompt"): TimelineState => ({
  ...emptyTimeline(),
  items: [{ kind: "message", id: "u", role: "user", text }],
});

const text = (runId: string, idx: number, value: string): ReplayEvent => ({
  type: "text_chunk",
  runId,
  idx,
  data: JSON.stringify({ text: value }),
});

const start = (runId: string, idx = 0): ReplayEvent => ({
  type: "agent_start",
  runId,
  idx,
  data: "{}",
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

function journalEngine(
  options?: SyncEngineOptions,
  deps: Partial<{
    onSyncState: (sessionId: string, state: TimelineSyncState) => void;
    onReplayFallback: (fallback: { sessionId: string; runId?: string; reason: string; bytes: number }) => void;
    onBackpressure: (info: { sessionId: string; droppedEvents: number; backlogBytes: number; highWaterBytes: number }) => void;
    onSyncStatus: (sessionId: string, status: "idle" | "syncing" | "retrying") => void;
    onTiming: (timing: unknown) => void;
    onFailure: (failure: unknown) => void;
  }> = {},
  activeRun = "r",
) {
  const journal: ReplayEvent[] = [];
  const engine = new SyncEngine({
    requestGetState: async () => (activeRun ? { activeRun: { runId: activeRun } } : {}),
    requestHistory: async () => history(),
    fetchReplay: async (_sessionId, runId, since, isCurrent) => {
      if (!isCurrent()) throw new Error("stale_sync_lane");
      const all = journal
        .filter(event => event.runId === runId)
        .slice()
        .sort((a, b) => (a.idx ?? -1) - (b.idx ?? -1));
      const watermark = all.reduce((max, event) => Math.max(max, event.idx ?? -1), -1);
      return {
        events: all
          .filter(event => since < 0 || (event.idx ?? -1) > since)
          .map(event => ({ ...event })),
        watermark,
        completePrefix: since < 0,
      } satisfies ReplayResult;
    },
    onSyncState: deps.onSyncState,
    onReplayFallback: deps.onReplayFallback,
    onBackpressure: deps.onBackpressure,
    onSyncStatus: deps.onSyncStatus,
    onTiming: deps.onTiming as never,
    onFailure: deps.onFailure as never,
  }, options);
  return { engine, journal };
}

function textIn(timeline: TimelineState | null): string {
  return (timeline?.items ?? [])
    .filter(item => item.kind === "message" && item.role === "assistant")
    .map(item => (item.kind === "message" ? item.text : ""))
    .join("");
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D5] ${JSON.stringify(payload)}`);
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("D5 independent verification: bounded sync, backpressure, preview and fences", () => {
  it("measures default flow-control parameters and bounded 1,000-event batches", async () => {
    expect(DEFAULT_SYNC_OPTIONS).toMatchObject({
      batchBudgetMs: 4,
      batchEventLimit: 128,
      backlogHighWaterBytes: 2 * 1024 * 1024,
      backlogLowWaterBytes: 1024 * 1024,
    });

    const { engine } = journalEngine();
    const commits: string[] = [];
    engine.subscribe(commit => commits.push(textIn(commit.timeline)));
    try {
      await engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      engine.event("s", start("r"));
      for (let idx = 1; idx <= 1000; idx += 1)
        engine.event("s", text("r", idx, "x"));
      await vi.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("x".repeat(1000));
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(1000);
      expect(engine.isCaughtUp("s")).toBe(true);
      const deltas: number[] = [];
      let previous = 0;
      for (const value of commits) {
        if (value.length === previous)
          continue;
        deltas.push(value.length - previous);
        previous = value.length;
      }
      expect(Math.max(...deltas)).toBeLessThanOrEqual(128);
      expect(deltas.length).toBeGreaterThanOrEqual(8);

      // Baseline mode: let one slice absorb the whole burst (pre-D5 behaviour).
      const baseline = journalEngine({ batchEventLimit: 1000, batchBudgetMs: 1_000_000, liveEventFrameMs: 0 });
      const baselineCommits: string[] = [];
      baseline.engine.subscribe(commit => baselineCommits.push(textIn(commit.timeline)));
      try {
        await baseline.engine.open("s");
        await vi.advanceTimersByTimeAsync(0);
        baseline.engine.event("s", start("r"));
        for (let idx = 1; idx <= 1000; idx += 1)
          baseline.engine.event("s", text("r", idx, "x"));
        await vi.runAllTimersAsync();
        let prev = 0;
        const baselineDeltas: number[] = [];
        for (const value of baselineCommits) {
          if (value.length === prev)
            continue;
          baselineDeltas.push(value.length - prev);
          prev = value.length;
        }
        expect(textIn(baseline.engine.timelineFor("s"))).toBe("x".repeat(1000));
        metric({
          batchBudgetMs: DEFAULT_SYNC_OPTIONS.batchBudgetMs,
          batchEventLimit: DEFAULT_SYNC_OPTIONS.batchEventLimit,
          backlogHighWaterBytes: DEFAULT_SYNC_OPTIONS.backlogHighWaterBytes,
          events: 1000,
          observedCommitCount: deltas.length,
          observedMaxCommitDelta: Math.max(...deltas),
          baselineCommitCount: baselineDeltas.length,
          baselineMaxCommitDelta: Math.max(...baselineDeltas),
        });
      }
      finally {
        baseline.engine.clear();
      }
    }
    finally {
      engine.clear();
    }
  });

  it("publishes control events on an ordered boundary between text slices", async () => {
    const { engine, journal } = journalEngine();
    const commits: TimelineState[] = [];
    engine.subscribe(commit => commits.push(commit.timeline));
    try {
      await engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      journal.push(start("r"));
      engine.event("s", start("r"));
      await vi.advanceTimersByTimeAsync(0);
      commits.length = 0;
      journal.push(text("r", 1, "a"));
      journal.push({ type: "approval_request", runId: "r", idx: 2, data: JSON.stringify({ approval_request_id: "a1", tool_name: "shell" }) });
      journal.push(text("r", 3, "b"));
      journal.push({ type: "agent_end", runId: "r", idx: 4, data: "{}" });
      engine.event("s", text("r", 1, "a"));
      engine.event("s", { type: "approval_request", runId: "r", idx: 2, data: JSON.stringify({ approval_request_id: "a1", tool_name: "shell" }) });
      engine.event("s", text("r", 3, "b"));
      engine.event("s", { type: "agent_end", runId: "r", idx: 4, data: "{}" });
      await vi.runAllTimersAsync();
      const approvalBoundary = commits.findIndex(timeline =>
        timeline.items.some(item => item.kind === "approval") && textIn(timeline) === "a",
      );
      expect(approvalBoundary).toBeGreaterThanOrEqual(0);
      expect(commits.some((timeline, index) => index > approvalBoundary && textIn(timeline) === "ab")).toBe(true);
      expect(textIn(engine.timelineFor("s"))).toBe("ab");
      expect(engine.streamingFor("s")).toBe(false);
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(4);
    }
    finally {
      engine.clear();
    }
  });

  it("keeps reliable work and resynchronizes after the 2 MiB backlog high-water mark", async () => {
    const replay = deferred<ReplayResult>();
    const backpressure: Array<{ droppedEvents: number; backlogBytes: number; highWaterBytes: number }> = [];
    const journal: ReplayEvent[] = [start("r")];
    for (let idx = 1; idx <= 12; idx += 1)
      journal.push(text("r", idx, "a"));
    let replayedOnce = false;
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      hydrateEvent: async (_sessionId, event) => event,
      fetchReplay: () => {
        if (journal.length && !replayedOnce) {
          replayedOnce = true;
          return replay.promise;
        }
        return Promise.resolve({
          events: journal.slice(),
          watermark: 12,
          completePrefix: true,
        } satisfies ReplayResult);
      },
      onBackpressure: info => backpressure.push(info),
    });
    try {
      const opened = engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      engine.mutate("s", timeline => ({
        ...timeline,
        items: [...timeline.items, { id: "local", kind: "notice" as const, tone: "neutral" as const, text: "kept" }],
      }));
      engine.event("s", {
        type: "user_message",
        data: JSON.stringify({ entry_id: "local-user", run_id: "", text: "optimistic", created_at_ms: 1 }),
      });
      const big = "x".repeat(100_000);
      for (let idx = 1; idx <= 12; idx += 1)
        engine.event("s", text("r", idx, big));
      expect(backpressure.length).toBeGreaterThan(0);
      expect(backpressure[0]!.highWaterBytes).toBe(2 * 1024 * 1024);
      expect(backpressure[0]!.droppedEvents).toBeGreaterThan(0);
      expect(engine.backlogBytesFor("s")).toBeLessThan(2 * 1024 * 1024);
      expect(engine.isBackpressured("s")).toBe(true);

      replay.resolve({ events: journal.slice(), watermark: 12, completePrefix: true });
      await opened;
      for (let turn = 0; turn < 5; turn += 1)
        await vi.advanceTimersByTimeAsync(0);
      await vi.runAllTimersAsync();
      for (let turn = 0; turn < 10; turn += 1)
        await vi.advanceTimersByTimeAsync(0);
      expect(engine.timelineFor("s")?.items.some(item => item.id === "local")).toBe(true);
      expect(engine.timelineFor("s")?.items.some(item => item.kind === "message" && item.text === "optimistic")).toBe(true);
      expect(textIn(engine.timelineFor("s"))).toBe("a".repeat(12));
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(12);
      expect(engine.isBackpressured("s")).toBe(false);
      expect(engine.syncStateFor("s").backlogBytes).toBe(0);
      metric({
        highWaterBytes: backpressure[0]!.highWaterBytes,
        reportedBacklogBytes: backpressure[0]!.backlogBytes,
        droppedEventsAtPeak: backpressure[0]!.droppedEvents,
        backlogAfterDrain: engine.syncStateFor("s").backlogBytes,
        finalHighWater: engine.cursorFor("s").get("r")?.highWater,
        reliableWorkPreserved: true,
      });
    }
    finally {
      engine.clear();
    }
  });

  it("keeps history preview readable but never caught up until replay settles", async () => {
    const replay = deferred<ReplayResult>();
    const states: TimelineSyncState[] = [];
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: () => replay.promise,
      onSyncState: (_sessionId, state) => states.push(state),
    });
    try {
      const opened = engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      const preview = engine.syncStateFor("s");
      expect(engine.timelineFor("s")).not.toBeNull();
      expect(preview).toMatchObject({
        readable: true,
        preview: true,
        syncing: true,
        caughtUp: false,
        phase: "readable-syncing",
      });
      expect(engine.isReadable("s")).toBe(true);
      expect(engine.isCaughtUp("s")).toBe(false);
      expect(states.some(state => state.readable && state.preview && !state.caughtUp)).toBe(true);

      replay.resolve({ events: [start("r"), text("r", 1, "done")], watermark: 1, completePrefix: true });
      await opened;
      await vi.advanceTimersByTimeAsync(0);
      expect(engine.syncStateFor("s")).toMatchObject({
        readable: true,
        preview: false,
        syncing: false,
        caughtUp: true,
        phase: "caught-up",
        caughtUpHighWater: 1,
      });
      expect(states.at(-1)?.caughtUp).toBe(true);
      metric({
        preview: { readable: preview.readable, caughtUp: preview.caughtUp, phase: preview.phase },
        caughtUp: { readable: true, caughtUp: true, phase: "caught-up", caughtUpHighWater: 1 },
      });
    }
    finally {
      engine.clear();
    }
  });

  it("a retrying preview is still not caught up", async () => {
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => { throw new Error("offline"); },
    });
    try {
      await engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      expect(engine.timelineFor("s")).not.toBeNull();
      expect(engine.syncStateFor("s")).toMatchObject({
        readable: true,
        preview: true,
        syncing: true,
        caughtUp: false,
        status: "retrying",
        phase: "readable-syncing",
      });
      metric({ retryingPreviewCaughtUp: engine.syncStateFor("s").caughtUp, retryingPreviewPhase: engine.syncStateFor("s").phase });
    }
    finally {
      engine.clear();
    }
  });

  it("records fallback reason and bytes, and never advances over a hole", async () => {
    const fallbacks: Array<{ reason: string; bytes: number; runId?: string }> = [];
    let call = 0;
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => {
        call += 1;
        if (call === 1) {
          return {
            events: [],
            watermark: 2,
            completePrefix: true,
            projection: {
              runId: "r",
              cursor: 2,
              events: [text("r", 2, "later"), text("r", 1, "earlier")],
            },
          } satisfies ReplayResult;
        }
        return {
          events: [start("r"), text("r", 1, "ok"), text("r", 2, "!")],
          watermark: 2,
          completePrefix: true,
        } satisfies ReplayResult;
      },
      onReplayFallback: fallback => fallbacks.push(fallback),
    });
    try {
      await engine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      expect(fallbacks).toHaveLength(1);
      expect(fallbacks[0]).toMatchObject({ sessionId: "s", runId: "r", reason: "replay_projection_invalid" });
      expect(fallbacks[0]!.bytes).toBeGreaterThan(0);
      await vi.advanceTimersByTimeAsync(500);
      expect(call).toBe(2);
      expect(textIn(engine.timelineFor("s"))).toBe("ok!");
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(2);
      expect(engine.isCaughtUp("s")).toBe(true);
      metric({ fallbackReason: fallbacks[0]!.reason, fallbackBytes: fallbacks[0]!.bytes, recoveredHighWater: 2 });
    }
    finally {
      engine.clear();
    }

    // A tail with a hole reports a fallback and leaves the cursor at the
    // confirmed prefix.
    const holeFallbacks: Array<{ reason: string; bytes: number }> = [];
    const holeEngine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async (_sessionId, _runId, since) => {
        if (since < 0) {
          return {
            events: [start("r"), text("r", 1, "a")],
            watermark: 1,
            completePrefix: true,
          } satisfies ReplayResult;
        }
        return {
          events: [text("r", 2, "b"), text("r", 4, "d")],
          watermark: 4,
          completePrefix: false,
        } satisfies ReplayResult;
      },
      onReplayFallback: fallback => holeFallbacks.push(fallback),
    });
    try {
      await holeEngine.open("s");
      await vi.advanceTimersByTimeAsync(0);
      expect(holeEngine.cursorFor("s").get("r")?.highWater).toBe(1);
      holeEngine.reconcile("s", "gap", "r");
      await vi.advanceTimersByTimeAsync(0);
      expect(holeFallbacks.at(-1)?.reason).toBe("replay_prefix_invalid");
      expect(holeFallbacks.at(-1)?.bytes).toBeGreaterThan(0);
      expect(holeEngine.cursorFor("s").get("r")?.highWater).toBe(1);
    }
    finally {
      holeEngine.clear();
    }
  });

  it("fences stale replies across A-B-A switches and host scope changes", async () => {
    const firstA = deferred<ReplayResult>();
    const secondA = deferred<ReplayResult>();
    const bReply = deferred<ReplayResult>();
    let aCalls = 0;
    const engine = new SyncEngine({
      requestGetState: async sessionId => ({
        activeRun: { runId: sessionId === "sessionA" ? "A" : "B" },
      }),
      requestHistory: async () => history(),
      fetchReplay: async (_sessionId, runId) => {
        if (runId === "A")
          return aCalls++ === 0 ? firstA.promise : secondA.promise;
        if (runId === "B")
          return bReply.promise;
        return { events: [], completePrefix: false };
      },
    });
    try {
      const openA1 = engine.open("sessionA");
      await vi.advanceTimersByTimeAsync(0);
      const openB = engine.open("sessionB");
      await vi.advanceTimersByTimeAsync(0);
      bReply.resolve({ events: [start("B"), text("B", 1, "bee")], watermark: 1, completePrefix: true });
      await openB;
      await vi.advanceTimersByTimeAsync(0);
      const openA2 = engine.open("sessionA");
      await vi.advanceTimersByTimeAsync(0);
      secondA.resolve({ events: [start("A"), text("A", 1, "new")], watermark: 1, completePrefix: true });
      await openA2;
      await vi.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("sessionA"))).toBe("new");
      expect(engine.cursorFor("sessionA").get("A")?.highWater).toBe(1);
      firstA.resolve({ events: [start("A"), text("A", 1, "stale")], watermark: 1, completePrefix: true });
      await openA1;
      await vi.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("sessionA"))).toBe("new");
      expect(textIn(engine.timelineFor("sessionB"))).toBe("bee");
      expect(engine.cursorFor("sessionA").get("A")?.highWater).toBe(1);
    }
    finally {
      engine.clear();
    }

    const oldScopeReply = deferred<ReplayResult>();
    const newScopeReply = deferred<ReplayResult>();
    let scopeCalls = 0;
    const scoped = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => (scopeCalls++ === 0 ? oldScopeReply.promise : newScopeReply.promise),
    });
    try {
      expect(scoped.setScope("host-a")).toBe(true);
      expect(scoped.setScope("host-a")).toBe(false);
      const first = scoped.open("s");
      await vi.advanceTimersByTimeAsync(0);
      expect(scoped.setScope("host-b")).toBe(true);
      expect(scoped.timelineFor("s")).toBeNull();
      expect(scoped.syncStateFor("s").readable).toBe(false);
      oldScopeReply.resolve({ events: [start("r"), text("r", 1, "old-host")], watermark: 1, completePrefix: true });
      await first;
      await vi.advanceTimersByTimeAsync(0);
      expect(scoped.timelineFor("s")).toBeNull();
      const second = scoped.open("s");
      await vi.advanceTimersByTimeAsync(0);
      newScopeReply.resolve({ events: [start("r"), text("r", 1, "new-host")], watermark: 1, completePrefix: true });
      await second;
      await vi.advanceTimersByTimeAsync(0);
      expect(textIn(scoped.timelineFor("s"))).toBe("new-host");
      expect(scoped.syncStateFor("s").caughtUp).toBe(true);
      expect(scoped.syncStateFor("s").caughtUpHighWater).toBe(1);
    }
    finally {
      scoped.clear();
    }
    metric({ abaLateReplyFenced: true, scopeLateReplyFenced: true });
  });
});
