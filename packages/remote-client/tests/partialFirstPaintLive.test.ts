import { SyncEngine, type ReplayResult } from "../src/syncEngine";
import {
  applyStreamEvent,
  applyStreamEvents,
  emptyTimeline,
  mergePartialRunReplay,
  timelineFromEntries,
  type TimelineState,
} from "../src/timeline";
import type { StreamEvent, TimelineItem } from "../src/types";

type TestEvent = StreamEvent & { runId: string; idx: number };
const event = (
  type: string,
  idx: number,
  data: unknown = {},
  runId = "r",
): TestEvent => ({ type, idx, runId, data: JSON.stringify(data) });
const text = (idx: number, value: string): TestEvent => event("text_chunk", idx, { text: value });

const fold = {
  startOrdinal: 100,
  endOrdinal: 160,
  toolCalls: 51,
  thinking: 20,
  hasProcess: true,
} as const;

function foldedHistory(reply: string, historyFold: Record<string, unknown> = fold): TimelineState {
  return timelineFromEntries([
    {
      id: "u", kind: "user", role: "user", runId: "r", createdAtMs: 1,
      blocks: [{ kind: "text", text: "question" }],
    },
    {
      id: "answer", kind: "assistant", role: "assistant", runId: "r", createdAtMs: 2,
      blocks: [{ kind: "text", text: reply }],
      metadata: { historyFold },
    },
  ] as never);
}

function bounded(events: TestEvent[], startIdx: number): ReplayResult {
  return {
    events: events as ReplayResult["events"],
    startIdx,
    watermark: events.at(-1)?.idx ?? startIdx,
    completePrefix: false,
  };
}

type Reply = Extract<TimelineItem, { kind: "message" }>;

function replies(state: TimelineState | null | undefined): Reply[] {
  return (state?.items ?? []).filter(
    (item): item is Reply => item.kind === "message" && item.role === "assistant",
  );
}

function toolCallIds(reply: Reply): string[] {
  return (reply.segments ?? []).flatMap(segment =>
    segment.kind === "tool" && segment.tool.toolCallId ? [segment.tool.toolCallId] : []);
}

const engines: SyncEngine[] = [];
beforeEach(() => jest.useFakeTimers());
afterEach(() => {
  engines.splice(0).forEach(engine => engine.clear());
  jest.useRealTimers();
});

function harness(options: {
  history: () => TimelineState;
  fetchReplay: (since: number) => ReplayResult;
}) {
  let active: string | null = "r";
  const fetchReplay = jest.fn(async (_session: string, _run: string, since: number) =>
    options.fetchReplay(since));
  const engine = new SyncEngine({
    requestGetState: async () => (active ? { activeRun: { runId: active } } : {}),
    requestHistory: async () => options.history(),
    fetchReplay,
  });
  engines.push(engine);
  return {
    engine,
    fetchReplay,
    setActive(value: string | null) { active = value; },
    async open() {
      await engine.open("s");
      await jest.advanceTimersByTimeAsync(0);
    },
    async live(...events: TestEvent[]) {
      for (const entry of events) engine.event("s", entry);
      await jest.advanceTimersByTimeAsync(120);
    },
  };
}

test("live events after a bounded first paint extend the durable reply instead of adding a second card", async () => {
  let tail: TestEvent[] = [
    event("agent_start", 100),
    text(101, "final answer"),
  ];
  const h = harness({
    history: () => foldedHistory("first part final answer"),
    fetchReplay: since => since === -1
      ? bounded(tail, 100)
      : {
          events: tail.filter(entry => entry.idx > since) as ReplayResult["events"],
          watermark: tail.at(-1)?.idx ?? -1,
          completePrefix: false,
        },
  });
  await h.open();
  let list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "first part final answer",
    streaming: true,
    historyFold: fold,
  });

  await h.live(text(102, " more"));
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "first part final answer more",
    streaming: true,
    historyFold: fold,
  });

  await h.live(text(103, " still"));
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "first part final answer more still",
    historyFold: fold,
  });

  // The terminal arrives live; the host now reports an idle run and its
  // bounded replay includes the terminal. The settled reply stays one row.
  tail = [...tail, text(102, " more"), text(103, " still"), event("agent_end", 104, { duration_ms: 1234 })];
  h.setActive(null);
  await h.live(event("agent_end", 104, { duration_ms: 1234 }));
  await jest.advanceTimersByTimeAsync(0);
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "first part final answer more still",
    streaming: false,
    durationMs: 1234,
    historyFold: fold,
  });
  expect(h.engine.streamingFor("s")).toBe(false);
});

test("folded head merges into the live tail's final answer without drawing it before earlier steps", () => {
  const base = foldedHistory("background answer");
  const replayed = applyStreamEvents(emptyTimeline(), [
    event("thinking_start", 100),
    event("thinking_delta", 101, { text: "plan" }),
    event("thinking_end", 102),
    event("tool_start", 103, { tool_name: "shell", tool_call_id: "t1", tool_args: { command: "echo 1" } }),
    event("tool_end", 104, { tool_name: "shell", tool_call_id: "t1", text: "1", exit_code: 0 }),
    text(105, "first step done"),
    event("thinking_start", 106),
    event("thinking_delta", 107, { text: "check" }),
    event("thinking_end", 108),
    event("tool_start", 109, { tool_name: "shell", tool_call_id: "t2", tool_args: { command: "echo 2" } }),
    event("tool_end", 110, { tool_name: "shell", tool_call_id: "t2", text: "2", exit_code: 0 }),
    text(111, "background answer"),
  ]);
  const list = replies(mergePartialRunReplay(base, replayed, "r"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "first step done\n\nbackground answer",
    historyFold: fold,
  });
  expect(list[0]!.segments?.map(segment => segment.kind === "text" ? segment.text : segment.kind)).toEqual([
    "thinking", "tool", "first step done", "thinking", "tool", "background answer",
  ]);
  expect(toolCallIds(list[0]!)).toEqual(["t1", "t2"]);
});

test("repeated live frames keep one merged reply with interleaved thinking and tools", async () => {
  const initialTail = [
    event("thinking_start", 100),
    event("thinking_delta", 101, { text: "plan" }),
    event("thinking_end", 102),
    event("tool_start", 103, { tool_name: "shell", tool_call_id: "t1", tool_args: { command: "echo 1" } }),
    event("tool_end", 104, { tool_name: "shell", tool_call_id: "t1", text: "1", exit_code: 0 }),
    text(105, "answer"),
  ];
  const h = harness({
    history: () => foldedHistory("answer"),
    fetchReplay: () => bounded(initialTail, 100),
  });
  await h.open();

  let list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({ id: "m_answer", text: "answer", historyFold: fold });
  expect(toolCallIds(list[0]!)).toEqual(["t1"]);

  await h.live(
    event("thinking_start", 106),
    event("thinking_delta", 107, { text: "more" }),
    event("thinking_end", 108),
    event("tool_start", 109, { tool_name: "shell", tool_call_id: "t2", tool_args: { command: "echo 2" } }),
    event("tool_end", 110, { tool_name: "shell", tool_call_id: "t2", text: "2", exit_code: 0 }),
    text(111, "and more"),
  );
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({ id: "m_answer", text: "answer\n\nand more", historyFold: fold });
  expect(toolCallIds(list[0]!)).toEqual(["t1", "t2"]);
  const segmentCount = list[0]!.segments?.length ?? 0;

  await h.live(text(112, "!"));
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({ id: "m_answer", text: "answer\n\nand more!", historyFold: fold });
  expect(toolCallIds(list[0]!)).toEqual(["t1", "t2"]);
  expect(list[0]!.segments?.length ?? 0).toBe(segmentCount);
});

test("a warm bounded first paint replaces the merged head without duplicating or losing later live updates", async () => {
  let head = "answer";
  let historyFold: Record<string, unknown> = fold;
  let tail: TestEvent[] = [event("agent_start", 100), text(101, "answer")];
  let startIdx = 100;
  const h = harness({
    history: () => foldedHistory(head, historyFold),
    fetchReplay: since => since === -1
      ? bounded(tail, startIdx)
      : {
          events: tail.filter(entry => entry.idx > since) as ReplayResult["events"],
          watermark: tail.at(-1)?.idx ?? -1,
          completePrefix: false,
        },
  });
  await h.open();
  await h.live(text(102, " first"));
  expect(replies(h.engine.timelineFor("s"))).toEqual([
    expect.objectContaining({ id: "m_answer", text: "answer first", historyFold: fold }),
  ]);

  head = "answer first";
  historyFold = { ...fold, toolCalls: 60 };
  startIdx = 200;
  tail = [event("agent_start", 200), text(201, "answer first")];
  h.engine.restart("s", "open");
  await jest.advanceTimersByTimeAsync(0);

  let list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "answer first",
    streaming: true,
    historyFold: { ...fold, toolCalls: 60 },
  });

  await h.live(text(202, " later"));
  list = replies(h.engine.timelineFor("s"));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "answer first later",
    historyFold: { ...fold, toolCalls: 60 },
  });
});

test("single-event and batched projection agree after merging a bounded first paint", () => {
  const base = foldedHistory("answer");
  const replayed = applyStreamEvents(emptyTimeline(), [
    event("tool_start", 100, { tool_name: "shell", tool_call_id: "t1", tool_args: { command: "echo 1" } }),
    event("tool_end", 101, { tool_name: "shell", tool_call_id: "t1", text: "1", exit_code: 0 }),
    text(102, "answer"),
  ]);
  const merged = mergePartialRunReplay(base, replayed, "r");
  const next = text(103, " more");
  for (const state of [applyStreamEvent(merged, next), applyStreamEvents(merged, [next])]) {
    const list = replies(state);
    expect(list).toHaveLength(1);
    expect(list[0]).toMatchObject({ id: "m_answer", text: "answer more", historyFold: fold });
    expect(toolCallIds(list[0]!)).toEqual(["t1"]);
  }
});

test("a run error after a bounded first paint keeps the fold on one failed reply", () => {
  const base = foldedHistory("answer");
  const replayed = applyStreamEvents(emptyTimeline(), [text(100, "answer")]);
  const merged = mergePartialRunReplay(base, replayed, "r");
  const failed = applyStreamEvent(merged, event("error", 101, { error: "boom" }));
  const list = replies(failed);
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({
    id: "m_answer",
    text: "answer",
    streaming: false,
    failed: true,
    error: "boom",
    historyFold: fold,
  });
});

test("a bounded tail without an assistant event preserves the durable head and accepts later live events", () => {
  const base = foldedHistory("answer");
  const replayed = applyStreamEvents(emptyTimeline(), [
    event("user_message", 100, { text: "question" }),
  ]);
  const merged = mergePartialRunReplay(base, replayed, "r");
  let list = replies(merged);
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({ id: "m_answer", text: "answer", historyFold: fold });

  list = replies(applyStreamEvent(merged, text(101, "more")));
  expect(list).toHaveLength(1);
  expect(list[0]).toMatchObject({ id: "m_answer", text: "answer\n\nmore", historyFold: fold });
});

test.each([
  ["chinese sentence overlap", "数据齐了。线上 1214 仍在加载，", "线上 1214 仍在加载，等它就绪。", "数据齐了。线上 1214 仍在加载，等它就绪。"],
  ["longest suffix prefix", "ababa", "abaXYZ", "ababaXYZ"],
  ["live repeats the head", "abc", "abcabc", "abcabc"],
  ["live is a suffix of head", "xxabc", "abc", "xxabc"],
  ["no overlap joins with break", "abc", "xyz", "abc\n\nxyz"],
])("bounded first paint trims text overlap: %s", (_name, head, live, expected) => {
  const base = foldedHistory(head);
  const replayed = applyStreamEvents(emptyTimeline(), [text(100, live)]);
  const merged = replies(mergePartialRunReplay(base, replayed, "r"));
  expect(merged).toHaveLength(1);
  expect(merged[0]!.kind === "message" ? merged[0]!.text : "").toBe(expected);
});
