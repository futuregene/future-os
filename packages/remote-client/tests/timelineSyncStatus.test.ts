import { SyncEngine, type ReplayResult } from "../src/syncEngine";
import { timelineFromEntries } from "../src/timeline";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(yes => { resolve = yes; });
  return { promise, resolve };
}
const history = timelineFromEntries([
  { id: "u", kind: "user", role: "user", createdAtMs: 1, blocks: [{ kind: "text", text: "question" }] },
]);
const replay: ReplayResult = { events: [
  { type: "agent_start", runId: "r", idx: 0, data: "{}" },
  { type: "text_chunk", runId: "r", idx: 1, data: JSON.stringify({ text: "latest" }) },
],
  // A whole-run read whose events are contiguous from zero: the shared read's own
  // conclusion, which the lane keeps rather than re-derives.
  completePrefix: true,
};

beforeEach(() => jest.useFakeTimers());
afterEach(() => jest.useRealTimers());

test("reports state/history/replay timings without treating a failed attempt as synced", async () => {
  const delay = <T,>(value: T, ms: number) => new Promise<T>(resolve => setTimeout(() => resolve(value), ms));
  const onTiming = jest.fn();
  let fail = true;
  const engine = new SyncEngine({
    requestGetState: () => delay({ activeRun: { runId: "r" } }, 20),
    requestHistory: () => delay(history, 30),
    fetchReplay: async () => {
      await delay(null, 100);
      if (fail) throw new Error("offline");
      return replay;
    },
    onTiming,
  });
  try {
    const opened = engine.open("s");
    await jest.advanceTimersByTimeAsync(150);
    await opened;
    // The history read starts beside the state read, so one attempt is as long
    // as the longest of the two rather than their sum: `history` measures only
    // the part that outlived the state answer, and `elapsedMs` is the whole
    // wait. That is the point of the overlap: 130 ms, not 150 ms, before a
    // first paint over one relay link.
    expect(onTiming).toHaveBeenLastCalledWith({
      sessionId: "s", runId: "r", reason: "open", attempt: 1,
      elapsedMs: 130, stagesMs: { get_state: 20, history: 10, replay: 100 }, outcome: "failure",
      replayPlan: { mode: "full", sinceIdx: -1, cachedHighWater: -1, prefixDecision: "no-cache" },
    });
    fail = false;
    await jest.advanceTimersByTimeAsync(650);
    expect(onTiming).toHaveBeenLastCalledWith({
      sessionId: "s", runId: "r", reason: "open", attempt: 2,
      elapsedMs: 130, stagesMs: { get_state: 20, history: 10, replay: 100 }, outcome: "success",
      // Early history is visible now, but the failed first attempt never
      // established a cursor/projector baseline.
      replayPlan: { mode: "full", sinceIdx: -1, cachedHighWater: -1, prefixDecision: "baseline-untrusted" },
    });
    expect(engine.streamingFor("s")).toBe(true);
  } finally { engine.clear(); }
});

test("idle history-only open does not claim a replay was performed", async () => {
  const onTiming = jest.fn();
  const fetchReplay = jest.fn();
  const engine = new SyncEngine({
    requestGetState: async () => ({}), requestHistory: async () => history,
    fetchReplay, onTiming,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(fetchReplay).not.toHaveBeenCalled();
    expect(onTiming.mock.calls.at(-1)?.[0]).not.toHaveProperty("replayPlan");
  } finally { engine.clear(); }
});

test("explicit prefix recovery records why a retained cursor is not reused", async () => {
  const onTiming = jest.fn();
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay: async () => ({ ...replay, watermark: 1 }), onTiming,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    engine.reconcile("s", "resend", "r");
    await jest.advanceTimersByTimeAsync(0);
    expect(onTiming.mock.calls.at(-1)?.[0].replayPlan).toEqual({
      mode: "full", sinceIdx: -1, cachedHighWater: 1, prefixDecision: "reconcile-requires-full",
    });
  } finally { engine.clear(); }
});

test("readable initial history does not finish syncing while replay is pending", async () => {
  const pending = deferred<ReplayResult>();
  const onSyncStatus = jest.fn();
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay: () => pending.promise,
    onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(engine.timelineFor("s")?.items).toHaveLength(1);
    expect(onSyncStatus.mock.calls).toEqual([["s", "syncing"]]);
    pending.resolve(replay);
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
    // Caught up is different from the model finishing generation.
    expect(engine.streamingFor("s")).toBe(true);
  } finally { engine.clear(); }
});

test("warm opens retain content and stale replay cannot clear a newer sync indicator", async () => {
  const onSyncStatus = jest.fn();
  const fetchReplay = jest.fn(async () => replay);
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay, onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    const cached = engine.timelineFor("s");
    const older = deferred<ReplayResult>();
    const newer = deferred<ReplayResult>();
    fetchReplay.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);
    onSyncStatus.mockClear();
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(engine.timelineFor("s")).toBe(cached);
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    older.resolve({ events: [], watermark: 1, completePrefix: false });
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus.mock.calls).toEqual([["s", "syncing"], ["s", "syncing"]]);
    newer.resolve({ events: [], watermark: 1, completePrefix: false });
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
  } finally { engine.clear(); }
});

test("a bounded first paint that starts inside a long active run syncs instead of retrying", async () => {
  const onSyncStatus = jest.fn();
  const bounded: ReplayResult = {
    events: [
      { type: "text_chunk", runId: "r", idx: 100, data: JSON.stringify({ text: "latest " }) },
      { type: "text_chunk", runId: "r", idx: 101, data: JSON.stringify({ text: "reply" }) },
    ],
    watermark: 101,
    startIdx: 100,
    completePrefix: false,
  };
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay: async () => bounded,
    onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    // The skipped head is by design, not a corrupt feed: the lane must establish
    // from the proven tail and stop reporting `retrying`.
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
    expect(engine.cursorFor("s").get("r")).toEqual({ highWater: 101, prefixComplete: false });
    expect(engine.timelineFor("s")?.streaming).toBe(true);
    expect(engine.timelineFor("s")?.items.some(item => item.kind === "message" && item.text === "latest reply")).toBe(true);
  } finally { engine.clear(); }
});

test("an empty bounded first paint advances the cursor to its watermark", async () => {
  const onSyncStatus = jest.fn();
  const bounded: ReplayResult = {
    events: [],
    watermark: 100,
    startIdx: 90,
    rawEvents: 11,
    completePrefix: false,
  };
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay: async () => bounded,
    onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
    expect(engine.cursorFor("s").get("r")).toEqual({ highWater: 100, prefixComplete: false });
  } finally { engine.clear(); }
});

test("an empty bounded first paint keeps the active run's folded reply streaming", async () => {
  const folded = timelineFromEntries([
    { id: "u", kind: "user", role: "user", runId: "r", createdAtMs: 1, blocks: [{ kind: "text", text: "question" }] },
    {
      id: "a", kind: "assistant", role: "assistant", runId: "r", createdAtMs: 2,
      blocks: [{ kind: "text", text: "early answer" }],
      metadata: { historyFold: { startOrdinal: 1, endOrdinal: 20, toolCalls: 10, thinking: 8, hasProcess: true } },
    },
  ]);
  const fetchReplay = jest.fn<Promise<ReplayResult>, []>()
    .mockResolvedValueOnce({
      events: [{ type: "tool_result", runId: "r", idx: 100, data: "{}" }],
      watermark: 100, startIdx: 100, completePrefix: false,
    })
    .mockResolvedValueOnce({
      events: [], watermark: 120, startIdx: 110, rawEvents: 11, completePrefix: false,
    });
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => folded,
    fetchReplay,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    engine.reconcile("s", "snapshot-flip", "r");
    await jest.advanceTimersByTimeAsync(0);
    const timeline = engine.timelineFor("s");
    expect(timeline?.streaming).toBe(true);
    const replies = timeline?.items.filter(item => item.kind === "message" && item.role === "assistant") ?? [];
    expect(replies).toHaveLength(1);
    expect(replies[0]?.kind === "message" ? replies[0].streaming : undefined).toBe(true);
  } finally { engine.clear(); }
});

test("a trimmed bounded first paint advances past its surviving trailing events to the watermark", async () => {
  const onSyncStatus = jest.fn();
  const bounded: ReplayResult = {
    events: [
      { type: "text_chunk", runId: "r", idx: 100, data: JSON.stringify({ text: "latest" }) },
    ],
    watermark: 105,
    startIdx: 100,
    rawEvents: 6,
    completePrefix: false,
  };
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay: async () => bounded,
    onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
    expect(engine.cursorFor("s").get("r")).toEqual({ highWater: 105, prefixComplete: false });
  } finally { engine.clear(); }
});

test("a bounded first paint merges with the durable reply head without duplicating overlap", async () => {
  const onSyncStatus = jest.fn();
  const withHead = timelineFromEntries([
    { id: "u", kind: "user", role: "user", runId: "r", createdAtMs: 1, blocks: [{ kind: "text", text: "question" }] },
    { id: "a", kind: "assistant", role: "assistant", runId: "r", createdAtMs: 2, blocks: [{ kind: "text", text: "数据齐了。线上 1214 仍在加载，" }] },
  ]);
  const bounded: ReplayResult = {
    events: [
      { type: "text_chunk", runId: "r", idx: 100, data: JSON.stringify({ text: "线上 1214 仍在加载，" }) },
      { type: "text_chunk", runId: "r", idx: 101, data: JSON.stringify({ text: "等它就绪。" }) },
    ],
    watermark: 101,
    startIdx: 100,
    completePrefix: false,
  };
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => withHead,
    fetchReplay: async () => bounded,
    onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    const replies = engine.timelineFor("s")?.items.filter(item => item.kind === "message" && item.role === "assistant") ?? [];
    expect(replies).toHaveLength(1);
    expect(replies[0]?.kind === "message" ? replies[0].text : "").toBe("数据齐了。线上 1214 仍在加载，等它就绪。");
  } finally { engine.clear(); }
});

test("replay failures remain visibly retrying until automatic recovery succeeds", async () => {
  const onSyncStatus = jest.fn();
  const pending = deferred<ReplayResult>();
  const fetchReplay = jest.fn<Promise<ReplayResult>, []>()
    .mockRejectedValueOnce(new Error("offline"))
    .mockReturnValueOnce(pending.promise);
  const engine = new SyncEngine({
    requestGetState: async () => ({ activeRun: { runId: "r" } }),
    requestHistory: async () => history,
    fetchReplay, onSyncStatus,
  });
  try {
    await engine.open("s");
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "retrying");
    expect(engine.timelineFor("s")?.items).toHaveLength(1);
    await jest.advanceTimersByTimeAsync(500);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "syncing");
    pending.resolve(replay);
    await jest.advanceTimersByTimeAsync(0);
    expect(onSyncStatus).toHaveBeenLastCalledWith("s", "idle");
  } finally { engine.clear(); }
});
