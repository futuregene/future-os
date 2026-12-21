import {
  DEFAULT_SYNC_OPTIONS,
  SyncEngine,
  type SyncEngineOptions,
  type TimelineSyncState,
} from "../src/syncEngine";
import { emptyTimeline, type TimelineState } from "../src/timeline";
import type { ReplayResult } from "../src/syncEngine";
import type { ReplayEvent } from "@future-os/thread-projection";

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

beforeEach(() => jest.useFakeTimers());
afterEach(() => jest.useRealTimers());

describe("D5 bounded live scheduling", () => {
  test("default options are 4 ms / 128 events with a 2 MiB high-water mark", () => {
    expect(DEFAULT_SYNC_OPTIONS).toMatchObject({
      batchBudgetMs: 4,
      batchEventLimit: 128,
      backlogHighWaterBytes: 2 * 1024 * 1024,
    });
  });

  test("a 1,000-event short-increment burst yields in bounded batches and lands in order", async () => {
    const { engine } = journalEngine();
    const commits: string[] = [];
    engine.subscribe(commit => {
      commits.push(textIn(commit.timeline));
    });
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      engine.event("s", start("r"));
      for (let idx = 1; idx <= 1000; idx += 1) {
        engine.event("s", text("r", idx, "x"));
      }
      await jest.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("x".repeat(1000));
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(1000);
      // Each yield commits at most the configured 128-event slice, so the UI
      // gets multiple bounded commits instead of one 1,000-event microtask.
      let previous = 0;
      let yielded = 0;
      for (const value of commits) {
        if (value.length === previous) continue;
        expect(value.length - previous).toBeLessThanOrEqual(128);
        yielded += 1;
        previous = value.length;
      }
      expect(yielded).toBeGreaterThanOrEqual(8);
    } finally {
      engine.clear();
    }
  });

  test("the time budget yields even before the event limit is reached", async () => {
    const { engine } = journalEngine({ batchBudgetMs: 4, batchEventLimit: 1000 });
    const commits: number[] = [];
    engine.subscribe(commit => commits.push(commit.timeline.items.length));
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      engine.event("s", start("r"));
      await jest.advanceTimersByTimeAsync(0);
      // Queue the slow mutation first, then the events synchronously before the
      // lane's microtask drains: the mutation spends the whole 4 ms budget and
      // forces the events onto the next slice.
      engine.mutate("s", (timeline) => {
        jest.setSystemTime(Date.now() + 10);
        return {
          ...timeline,
          items: [...timeline.items, { id: "slow", kind: "notice" as const, tone: "neutral" as const, text: "ok" }],
        };
      });
      for (let idx = 1; idx <= 5; idx += 1) engine.event("s", text("r", idx, "x"));
      await jest.advanceTimersByTimeAsync(0);
      await Promise.resolve();
      expect(engine.timelineFor("s")?.items.some(item => item.id === "slow")).toBe(true);
      expect(textIn(engine.timelineFor("s"))).toBe("");
      await jest.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("xxxxx");
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(5);
    } finally {
      engine.clear();
    }
  });

  test("control events publish on an ordered boundary between text slices", async () => {
    const { engine, journal } = journalEngine();
    const commits: TimelineState[] = [];
    engine.subscribe(commit => commits.push(commit.timeline));
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      journal.push(start("r"));
      engine.event("s", start("r"));
      await jest.advanceTimersByTimeAsync(0);
      commits.length = 0;
      journal.push(text("r", 1, "a"));
      journal.push({ type: "approval_request", runId: "r", idx: 2, data: JSON.stringify({ approval_request_id: "a1", tool_name: "shell" }) });
      journal.push(text("r", 3, "b"));
      journal.push({ type: "agent_end", runId: "r", idx: 4, data: "{}" });
      engine.event("s", text("r", 1, "a"));
      engine.event("s", { type: "approval_request", runId: "r", idx: 2, data: JSON.stringify({ approval_request_id: "a1", tool_name: "shell" }) });
      engine.event("s", text("r", 3, "b"));
      engine.event("s", { type: "agent_end", runId: "r", idx: 4, data: "{}" });
      await jest.runAllTimersAsync();
      const approvalBoundary = commits.findIndex(timeline =>
        timeline.items.some(item => item.kind === "approval")
        && textIn(timeline) === "a",
      );
      expect(approvalBoundary).toBeGreaterThanOrEqual(0);
      // The approval boundary landed before the trailing text and terminal event.
      expect(commits.some((timeline, index) => index > approvalBoundary && textIn(timeline) === "ab")).toBe(true);
      expect(textIn(engine.timelineFor("s"))).toBe("ab");
      expect(engine.streamingFor("s")).toBe(false);
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(4);
    } finally {
      engine.clear();
    }
  });
});

describe("D5 duplicate, disorder, reconnect and generation fences", () => {
  test("1,000 increments with duplicates and swapped pairs converge to the authoritative order", async () => {
    const { engine, journal } = journalEngine();
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      journal.push(start("r"));
      const events: ReplayEvent[] = [];
      for (let idx = 1; idx <= 1000; idx += 1) events.push(text("r", idx, "x"));
      // The authoritative journal already holds all 1,000 positions; the live
      // stream then delivers swapped pairs with every event duplicated.
      journal.push(...events);
      engine.event("s", start("r"));
      for (let index = 0; index < events.length; index += 2) {
        const first = events[index]!;
        const second = events[index + 1];
        for (const event of second ? [second, first] : [first]) {
          engine.event("s", event);
          engine.event("s", { ...event });
        }
        // Let queued gap reconciles run between pairs.
        await jest.advanceTimersByTimeAsync(0);
      }
      await jest.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("x".repeat(1000));
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(1000);
      expect(engine.isCaughtUp("s")).toBe(true);
    } finally {
      engine.clear();
    }
  });

  test("a reconnect fills only the missing tail and a late old response cannot overwrite it", async () => {
    const { engine, journal } = journalEngine();
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      for (let idx = 0; idx <= 3; idx += 1) {
        const event = idx === 0 ? start("r") : text("r", idx, "a");
        journal.push(event);
        engine.event("s", event);
      }
      await jest.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("aaa");
      expect(engine.isCaughtUp("s")).toBe(true);

      // New events arrive while disconnected.
      for (let idx = 4; idx <= 6; idx += 1) journal.push(text("r", idx, "b"));
      // A reconnect starts; a second reconnect replaces its late reply.
      const late = deferred<ReplayResult>();
      const fetches: Array<typeof late> = [];
      let call = 0;
      const original = engine["deps"].fetchReplay;
      engine["deps"].fetchReplay = (_sessionId, runId, since, current) => {
        call += 1;
        if (call === 1) {
          fetches.push(late);
          return late.promise;
        }
        return original(_sessionId, runId, since, current);
      };
      engine.reconcile("s", "reconnect");
      await jest.advanceTimersByTimeAsync(0);
      engine.restart("s", "reconnect");
      await jest.runAllTimersAsync();
      expect(textIn(engine.timelineFor("s"))).toBe("aaabbb");
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(6);
      // The old attempt answers late with stale content and must be ignored.
      late.resolve({
        events: [text("r", 4, "STALE")],
        watermark: 4,
        completePrefix: false,
      });
      await jest.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("s"))).toBe("aaabbb");
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(6);
    } finally {
      engine.clear();
    }
  });

  test("A to B to A keeps A's newest state and fences A's late first reply", async () => {
    const firstA = deferred<ReplayResult>();
    const secondA = deferred<ReplayResult>();
    const bReply = deferred<ReplayResult>();
    let aCalls = 0;
    const engine = new SyncEngine({
      requestGetState: async (sessionId) => ({
        activeRun: { runId: sessionId === "sessionA" ? "A" : "B" },
      }),
      requestHistory: async () => history(),
      fetchReplay: async (_sessionId, runId) => {
        if (runId === "A") return aCalls++ === 0 ? firstA.promise : secondA.promise;
        if (runId === "B") return bReply.promise;
        return { events: [], completePrefix: false };
      },
    });
    try {
      const openA1 = engine.open("sessionA");
      await jest.advanceTimersByTimeAsync(0);
      const openB = engine.open("sessionB");
      await jest.advanceTimersByTimeAsync(0);
      bReply.resolve({ events: [start("B"), text("B", 1, "bee")], watermark: 1, completePrefix: true });
      await openB;
      await jest.advanceTimersByTimeAsync(0);
      const openA2 = engine.open("sessionA");
      await jest.advanceTimersByTimeAsync(0);
      secondA.resolve({ events: [start("A"), text("A", 1, "new")], watermark: 1, completePrefix: true });
      await openA2;
      await jest.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("sessionA"))).toBe("new");
      expect(engine.cursorFor("sessionA").get("A")?.highWater).toBe(1);
      // The first A attempt answers late after the lane was replaced.
      firstA.resolve({ events: [start("A"), text("A", 1, "stale")], watermark: 1, completePrefix: true });
      await openA1;
      await jest.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("sessionA"))).toBe("new");
      expect(textIn(engine.timelineFor("sessionB"))).toBe("bee");
      expect(engine.cursorFor("sessionA").get("A")?.highWater).toBe(1);
    } finally {
      engine.clear();
    }
  });

  test("setScope increments the isolation generation and fences old-scope responses", async () => {
    const oldReply = deferred<ReplayResult>();
    const newReply = deferred<ReplayResult>();
    let calls = 0;
    const states: Array<[string, TimelineSyncState]> = [];
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => (calls++ === 0 ? oldReply.promise : newReply.promise),
      onSyncState: (sessionId, state) => states.push([sessionId, state]),
    });
    try {
      expect(engine.setScope("host-a")).toBe(true);
      expect(engine.setScope("host-a")).toBe(false);
      expect(engine.scopeKey()).toBe("host-a");
      const first = engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      expect(engine.setScope("host-b")).toBe(true);
      expect(engine.timelineFor("s")).toBeNull();
      expect(engine.syncStateFor("s").readable).toBe(false);
      // The old host's reply arrives after the switch.
      oldReply.resolve({ events: [start("r"), text("r", 1, "old-host")], watermark: 1, completePrefix: true });
      await first;
      await jest.advanceTimersByTimeAsync(0);
      expect(engine.timelineFor("s")).toBeNull();

      const second = engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      newReply.resolve({ events: [start("r"), text("r", 1, "new-host")], watermark: 1, completePrefix: true });
      await second;
      await jest.advanceTimersByTimeAsync(0);
      expect(textIn(engine.timelineFor("s"))).toBe("new-host");
      expect(states.at(-1)?.[1].caughtUp).toBe(true);
      expect(states.at(-1)?.[1].caughtUpHighWater).toBe(1);
    } finally {
      engine.clear();
    }
  });
});

describe("D5 snapshot fallback and preview state", () => {
  test("invalid snapshot falls back to full replay, recording reason and bytes", async () => {
    const fallbacks: Array<{ reason: string; bytes: number; runId?: string }> = [];
    const timings: Array<Record<string, unknown>> = [];
    let call = 0;
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => {
        call += 1;
        if (call === 1) {
          // Out-of-order snapshot projection.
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
      onTiming: timing => timings.push(timing as unknown as Record<string, unknown>),
    });
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      expect(fallbacks).toHaveLength(1);
      expect(fallbacks[0]).toMatchObject({ sessionId: "s", runId: "r", reason: "replay_projection_invalid" });
      expect(fallbacks[0]!.bytes).toBeGreaterThan(0);
      expect(timings[0]).toMatchObject({ replayFallback: { reason: "replay_projection_invalid" } });
      await jest.advanceTimersByTimeAsync(500);
      expect(call).toBe(2);
      expect(textIn(engine.timelineFor("s"))).toBe("ok!");
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(2);
      expect(engine.isCaughtUp("s")).toBe(true);
      expect(timings.at(-1)).toMatchObject({ outcome: "success" });
    } finally {
      engine.clear();
    }
  });

  test("a tail with a hole falls back without advancing the cursor over the gap", async () => {
    const fallbacks: Array<{ reason: string; bytes: number }> = [];
    const engine = new SyncEngine({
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
        // Missing idx 3, and the watermark claims 4.
        return {
          events: [text("r", 2, "b"), text("r", 4, "d")],
          watermark: 4,
          completePrefix: false,
        } satisfies ReplayResult;
      },
      onReplayFallback: fallback => fallbacks.push(fallback),
    });
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(1);
      engine.reconcile("s", "gap", "r");
      await jest.advanceTimersByTimeAsync(0);
      expect(fallbacks.at(-1)?.reason).toBe("replay_prefix_invalid");
      expect(fallbacks.at(-1)?.bytes).toBeGreaterThan(0);
      // The invalid tail did not advance beyond the confirmed index 1.
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(1);
    } finally {
      engine.clear();
    }
  });

  test("history preview is readable but not caught up until replay settles", async () => {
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
      await jest.advanceTimersByTimeAsync(0);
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
      await jest.advanceTimersByTimeAsync(0);
      expect(engine.syncStateFor("s")).toMatchObject({
        readable: true,
        preview: false,
        syncing: false,
        caughtUp: true,
        phase: "caught-up",
        caughtUpHighWater: 1,
      });
      expect(states.at(-1)?.caughtUp).toBe(true);
    } finally {
      engine.clear();
    }
  });

  test("a readable preview whose replay is retrying is still not caught up", async () => {
    const engine = new SyncEngine({
      requestGetState: async () => ({ activeRun: { runId: "r" } }),
      requestHistory: async () => history(),
      fetchReplay: async () => { throw new Error("offline"); },
    });
    try {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      expect(engine.timelineFor("s")).not.toBeNull();
      expect(engine.syncStateFor("s")).toMatchObject({
        readable: true,
        preview: true,
        syncing: true,
        caughtUp: false,
        status: "retrying",
        phase: "readable-syncing",
      });
    } finally {
      engine.clear();
    }
  });
});

describe("D5 backpressure at the high-water mark", () => {
  test("2 MiB backlog drops replayable copies, keeps reliable work, and resynchronizes", async () => {
    const replay = deferred<ReplayResult>();
    const backpressure: Array<{ droppedEvents: number; backlogBytes: number; highWaterBytes: number }> = [];
    const journal: ReplayEvent[] = [start("r")];
    for (let idx = 1; idx <= 12; idx += 1) journal.push(text("r", idx, "a"));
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
    let replayedOnce = false;
    try {
      const opened = engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
      // Queue reliable work before overflowing: a mutation and a
      // session-scoped event have no replayable run position.
      engine.mutate("s", timeline => ({
        ...timeline,
        items: [...timeline.items, { id: "local", kind: "notice" as const, tone: "neutral" as const, text: "kept" }],
      }));
      engine.event("s", {
        type: "user_message",
        data: JSON.stringify({ entry_id: "local-user", run_id: "", text: "optimistic", created_at_ms: 1 }),
      });
      // Large replayable live frames exceed 2 MiB while the open replay is still
      // pending, so their copies are dropped and rebuilt from the journal.
      const big = "x".repeat(100_000);
      for (let idx = 1; idx <= 12; idx += 1) {
        engine.event("s", text("r", idx, big));
      }
      expect(backpressure.length).toBeGreaterThan(0);
      expect(backpressure[0]!.highWaterBytes).toBe(2 * 1024 * 1024);
      expect(backpressure[0]!.droppedEvents).toBeGreaterThan(0);
      expect(engine.backlogBytesFor("s")).toBeLessThan(2 * 1024 * 1024);
      expect(engine.isBackpressured("s")).toBe(true);

      replay.resolve({ events: journal.slice(), watermark: 12, completePrefix: true });
      await opened;
      for (let turn = 0; turn < 5; turn += 1) await jest.advanceTimersByTimeAsync(0);
      await jest.runAllTimersAsync();
      for (let turn = 0; turn < 10; turn += 1) await jest.advanceTimersByTimeAsync(0);
      // Reliable mutation and non-replayable event survived; replayable copies
      // were rebuilt from the authoritative journal without duplicates.
      expect(engine.timelineFor("s")?.items.some(item => item.id === "local")).toBe(true);
      expect(engine.timelineFor("s")?.items.some(item =>
        item.kind === "message" && item.text === "optimistic",
      )).toBe(true);
      expect(textIn(engine.timelineFor("s"))).toBe("a".repeat(12));
      expect(engine.cursorFor("s").get("r")?.highWater).toBe(12);
      expect(engine.isBackpressured("s")).toBe(false);
      expect(engine.syncStateFor("s").backlogBytes).toBe(0);
    } finally {
      engine.clear();
    }
  });
});
