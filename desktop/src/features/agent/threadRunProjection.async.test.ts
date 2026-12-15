import type { AgentMessage } from "@future-os/thread-projection";
import type { StoredRun, StoredRunEvent } from "../../integrations/storage/threadStore";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { emitFutureEvent } from "../../lib/futureEvents";
import {
  applyRecoveredEvents,
  applyRunMetadata,
  buildStreamingPreview,
  deriveRenderFields,
  loadCurrentRun,
  mergeStreamingPreview,
  recoverAbortedTurns,
  resetRunProjection,
  safeListRunEvents,
  updatePendingMessageFromRunEvents,
  upsertStreamingPreview,
} from "./threadRunProjection";

const getRun = vi.fn();
const listRunEvents = vi.fn();
const listRunEventsSince = vi.fn();
const listRunEventsBulk = vi.fn();

vi.mock("../../integrations/storage/threadStore", () => ({
  getRun: (...args: unknown[]) => getRun(...args),
  listRunEvents: (...args: unknown[]) => listRunEvents(...args),
  listRunEventsSince: (...args: unknown[]) => listRunEventsSince(...args),
  listRunEventsBulk: (...args: unknown[]) => listRunEventsBulk(...args),
  storedTimeToIso: (value: number) => new Date(value).toISOString(),
}));

vi.mock("../../lib/futureEvents", () => ({
  emitFutureEvent: vi.fn(),
}));

function message(id: string, patch: Partial<AgentMessage> = {}): AgentMessage {
  return {
    id,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: "",
    createdAt: "2026-01-01T00:00:00.000Z",
    ...patch,
  };
}

function userMessage(id: string): AgentMessage {
  return { ...message(id), role: "user", authorKey: "author.you", content: id };
}

function runEvents(runId: string, list: Array<[string, Record<string, unknown>]>, offset = 0): StoredRunEvent[] {
  return list.map(([eventType, payload], index) => ({
    id: `${runId}_e${offset + index}`,
    runId,
    eventType,
    payload: JSON.stringify(payload),
    sequence: offset + index,
    createdAt: offset + index,
  }));
}

function textEvents(runId: string, text: string, offset = 0): StoredRunEvent[] {
  return runEvents(runId, [["text_chunk", { text }]], offset);
}

/** Drive a setMessages mock to a final state. */
function collect(initial: AgentMessage[]) {
  let state = initial;
  const setMessages = vi.fn((action: unknown) => {
    state = typeof action === "function" ? (action as (p: AgentMessage[]) => AgentMessage[])(state) : action as AgentMessage[];
  });
  return { setMessages, state: () => state };
}

beforeEach(() => {
  getRun.mockReset();
  listRunEvents.mockReset();
  listRunEventsSince.mockReset();
  listRunEventsBulk.mockReset();
});

describe("upsertStreamingPreview", () => {
  it("does nothing when the send is no longer current", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-up1", "hello"));
    const { setMessages } = collect([]);
    await upsertStreamingPreview("r-up1", null, setMessages, () => false);
    expect(setMessages).not.toHaveBeenCalled();
  });

  it("hands the row back to the run when a persisted message already carries it", async () => {
    // The mid-run snapshot the agent saved for this exchange: it carries the
    // run id, so the live bubble must not be added beside it — but the run is
    // still executing, so the snapshot cannot stay a finished reply either.
    listRunEventsSince.mockResolvedValue(textEvents("r-up2", "hello"));
    const persisted = message("m1", { runId: "r-up2", content: "final", status: "complete" });
    const { setMessages, state } = collect([userMessage("u1"), persisted]);
    await upsertStreamingPreview("r-up2", 1000, setMessages);
    const reply = state()[1];
    expect(reply).toMatchObject({
      id: "m1",
      runId: "r-up2",
      content: "final",
      status: "streaming",
      runStartedAt: 1000,
    });
    // No duplicate bubble beside the snapshot.
    expect(state()).toHaveLength(2);
  });

  it("inserts a streaming bubble and updates it in place on the next push", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-up3", "partial"));
    const { setMessages, state } = collect([userMessage("u1")]);
    await upsertStreamingPreview("r-up3", 1000, setMessages);
    const bubble = state().find(m => m.id === "stream_r-up3");
    expect(bubble).toMatchObject({
      content: "partial",
      createdAt: new Date(1000).toISOString(),
      status: "streaming",
      runId: "r-up3",
    });

    // Second push: incremental fetch (since watermark) updates in place.
    listRunEventsSince.mockResolvedValue(textEvents("r-up3", " more", 1));
    await upsertStreamingPreview("r-up3", 1000, setMessages);
    const bubbles = state().filter(m => m.id === "stream_r-up3");
    expect(bubbles).toHaveLength(1);
    expect(bubbles[0]).toMatchObject({ content: "partial more" });
    expect(listRunEventsSince).toHaveBeenLastCalledWith("r-up3", 0);
  });

  it("corrects a reattached bubble stamped later than the run start", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-reattach", "still working"));
    const stale = message("stream_r-reattach", {
      runId: "r-reattach",
      runStartedAt: 1000,
      status: "streaming",
      createdAt: new Date(60_000).toISOString(),
    });
    const { setMessages, state } = collect([userMessage("u1"), stale]);

    await upsertStreamingPreview("r-reattach", 1000, setMessages);

    expect(state()[1]).toMatchObject({
      content: "still working",
      createdAt: new Date(1000).toISOString(),
      runStartedAt: 1000,
    });
  });

  it("renders reasoning-only deltas immediately and appends answer text on the next push", async () => {
    listRunEventsSince.mockResolvedValue(runEvents("r-stream", [
      ["thinking_start", {}],
      ["thinking_delta", { text: "live reasoning" }],
    ]));
    const { setMessages, state } = collect([userMessage("u1")]);

    await upsertStreamingPreview("r-stream", 1000, setMessages);
    let bubble = state().find(m => m.id === "stream_r-stream");
    expect(bubble).toMatchObject({
      content: "",
      status: "streaming",
      thinkingActive: true,
      segments: [{ kind: "thinking", text: "live reasoning" }],
    });

    listRunEventsSince.mockResolvedValue(runEvents("r-stream", [
      ["thinking_end", {}],
      ["text_chunk", { text: "live answer" }],
    ], 2));
    await upsertStreamingPreview("r-stream", 1000, setMessages);

    bubble = state().find(m => m.id === "stream_r-stream");
    expect(bubble).toMatchObject({
      content: "live answer",
      thinkingActive: false,
      segments: [
        { kind: "thinking", text: "live reasoning" },
        { kind: "text", text: "live answer" },
      ],
    });
    expect(listRunEventsSince).toHaveBeenLastCalledWith("r-stream", 1);
  });

  it("rebuilds from the full log when the event sequence regresses", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-up4", "one"));
    const { setMessages } = collect([userMessage("u1")]);
    await upsertStreamingPreview("r-up4", null, setMessages);
    // Regression: the tail starts at sequence 0 again.
    listRunEventsSince.mockResolvedValue(textEvents("r-up4", "restarted"));
    await upsertStreamingPreview("r-up4", null, setMessages);
    expect(listRunEventsSince).toHaveBeenLastCalledWith("r-up4", -1);
  });

  it("aborts the regression rebuild when the send goes stale mid-flight", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-up5", "one"));
    const { setMessages } = collect([userMessage("u1")]);
    await upsertStreamingPreview("r-up5", null, setMessages);
    let calls = 0;
    listRunEventsSince.mockImplementation(() => {
      calls += 1;
      return Promise.resolve(textEvents("r-up5", "x"));
    });
    // shouldApply: true until the rebuild fetch starts, then false.
    let applies = 0;
    const shouldApply = () => {
      applies += 1;
      return applies <= 1;
    };
    await upsertStreamingPreview("r-up5", null, setMessages, shouldApply);
    expect(calls).toBe(2);
  });

  it("evicts the oldest projector past the cache cap", async () => {
    for (let i = 0; i < 10; i += 1) {
      listRunEventsSince.mockResolvedValue(textEvents(`r-lru-${i}`, "x"));
      const { setMessages } = collect([userMessage("u1")]);

      await upsertStreamingPreview(`r-lru-${i}`, null, setMessages);
    }
    // Re-projecting the oldest starts a fresh (full-log) fetch.
    listRunEventsSince.mockResolvedValue(textEvents("r-lru-0", "x"));
    const { setMessages } = collect([userMessage("u1")]);
    await upsertStreamingPreview("r-lru-0", null, setMessages);
    expect(listRunEventsSince).toHaveBeenLastCalledWith("r-lru-0", -1);
  });

  it("keeps the reply marked running when the projection throws", async () => {
    listRunEventsSince.mockRejectedValue(new Error("ipc"));
    const snapshot = message("m-err", { content: "partial", status: "complete" });
    const { setMessages, state } = collect([userMessage("u1"), snapshot]);
    await expect(upsertStreamingPreview("r-err", 2000, setMessages)).resolves.toBeUndefined();
    expect(state()[1]).toMatchObject({ status: "streaming", runId: "r-err", content: "partial" });
  });
});

it("rebuilds the prefix if a reset invalidates an in-flight incremental read", async () => {
  const runId = "reset-during-read";
  listRunEventsSince.mockResolvedValue(textEvents(runId, "PREFIX"));
  await buildStreamingPreview(runId);
  let resolve!: (events: StoredRunEvent[]) => void;
  listRunEventsSince.mockReturnValueOnce(new Promise<StoredRunEvent[]>((r) => {
    resolve = r;
  }));
  const pending = buildStreamingPreview(runId);
  expect(listRunEventsSince).toHaveBeenLastCalledWith(runId, 0);
  resetRunProjection(runId);
  resolve(textEvents(runId, "TAIL", 1));
  listRunEventsSince.mockImplementation(async (_id: string, since: number) => since < 0
    ? [...textEvents(runId, "PREFIX"), ...textEvents(runId, "TAIL", 1)]
    : []);
  expect((await pending)?.content).toBe("PREFIXTAIL");
  expect((await buildStreamingPreview(runId))?.content).toBe("PREFIXTAIL");
});

describe("buildStreamingPreview transient unknown run", () => {
  it("retries a run the agent did not know yet instead of giving up for good", async () => {
    let now = Date.now();
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    try {
      listRunEventsSince.mockRejectedValueOnce(new Error("run r-new is not known by this session"));
      listRunEventsSince.mockResolvedValueOnce(textEvents("r-new", "hello"));

      await expect(buildStreamingPreview("r-new", 1_000)).resolves.toBeNull();
      now += 2_000;
      const bubble = await buildStreamingPreview("r-new", 1_000);

      expect(bubble?.content).toBe("hello");
    }
    finally {
      clock.mockRestore();
    }
  });

  it("stops reading a run the agent no longer knows once its events were read", async () => {
    listRunEventsSince.mockResolvedValueOnce(textEvents("r-gone", "hello"));
    listRunEventsSince.mockRejectedValueOnce(new Error("unknown run r-gone"));
    listRunEventsSince.mockResolvedValue(textEvents("r-gone", "late"));

    await expect(buildStreamingPreview("r-gone", 1_000)).resolves.toMatchObject({ content: "hello" });
    await expect(buildStreamingPreview("r-gone", 1_000)).resolves.toBeNull();
    await expect(buildStreamingPreview("r-gone", 1_000)).resolves.toBeNull();
    expect(listRunEventsSince).toHaveBeenCalledTimes(2);
  });
});

describe("buildStreamingPreview", () => {
  it("returns null when nothing is renderable and a bubble otherwise", async () => {
    listRunEventsSince.mockResolvedValue([]);
    await expect(buildStreamingPreview("r-b1")).resolves.toBeNull();
    listRunEventsSince.mockResolvedValue(textEvents("r-b2", "content"));
    const bubble = await buildStreamingPreview("r-b2", 500);
    expect(bubble).toMatchObject({
      id: "stream_r-b2",
      content: "content",
      createdAt: new Date(500).toISOString(),
      status: "streaming",
    });
  });

  it("emits file-tree-refresh when tool activity appears", async () => {
    vi.mocked(emitFutureEvent).mockClear();
    listRunEventsSince.mockResolvedValue(runEvents("r-tool", [
      ["toolcall_start", { tool_name: "read", tool_args: { path: "/a.ts" } }],
    ]));
    await buildStreamingPreview("r-tool");
    expect(emitFutureEvent).toHaveBeenCalledWith("file-tree-refresh", undefined);
  });
});

describe("file-tree invalidation follows new tool events, not historical activity", () => {
  it.each(["tool_end", "tool_result", "agent_end", "error"])("still refreshes on %s after text-only updates", async (eventType) => {
    const runId = `tree-lifecycle-${eventType}`;
    listRunEventsSince.mockResolvedValue(runEvents(runId, [
      ["toolcall_start", { tool_id: "t1", tool_name: "shell" }],
    ]));
    await buildStreamingPreview(runId);
    vi.mocked(emitFutureEvent).mockClear();
    listRunEventsSince.mockResolvedValue(runEvents(runId, [
      ["thinking_delta", { text: "reasoning" }],
      ["text_chunk", { text: "answer" }],
      ["toolcall_delta", { text: "arguments" }],
    ], 1));
    await buildStreamingPreview(runId);
    expect(emitFutureEvent).not.toHaveBeenCalled();
    listRunEventsSince.mockResolvedValue(runEvents(runId, [
      [eventType, { tool_id: "t1", tool_name: "shell", text: "done", state: "cancelled" }],
    ], 4));
    await buildStreamingPreview(runId);
    expect(emitFutureEvent).toHaveBeenCalledWith("file-tree-refresh", undefined);
  });

  it("reuses the cached snapshot on empty reads without another invalidation", async () => {
    const runId = "tree-empty-read";
    listRunEventsSince.mockResolvedValue(runEvents(runId, [
      ["tool_start", { tool_id: "t1", tool_name: "write" }],
    ]));
    const before = await buildStreamingPreview(runId);
    vi.mocked(emitFutureEvent).mockClear();
    listRunEventsSince.mockResolvedValue([]);
    const after = await buildStreamingPreview(runId);
    expect(after?.segments).toBe(before?.segments);
    expect(after?.activityItems).toBe(before?.activityItems);
    expect(emitFutureEvent).not.toHaveBeenCalled();
  });
});

describe("updatePendingMessageFromRunEvents", () => {
  it.each(["tool_end", "tool_result"])("keeps a recovered %s before later answer text on every live push", async (eventType) => {
    const runId = `recovered-order-${eventType}`;
    const events = runEvents(runId, [
      ["text_chunk", { text: "Checking files." }],
      [eventType, { tool_id: "read-1", tool_name: "read", tool_args: { path: "a.md" } }],
      ["text_chunk", { text: "Review complete." }],
      [eventType, { tool_id: "shell-1", tool_name: "shell" }],
      ["text_chunk", { text: "All done." }],
    ]);
    const { setMessages, state } = collect([message("pending", { runId, status: "streaming" })]);

    for (const [index, event] of events.entries()) {
      listRunEventsSince.mockResolvedValue([event]);
      await updatePendingMessageFromRunEvents(runId, "pending", setMessages);
      expect(listRunEventsSince).toHaveBeenLastCalledWith(runId, index - 1);
      expect(state()[0]!.segments?.map(segment => segment.kind)).toEqual(
        ["text", "activity", "text", "activity", "text"].slice(0, index + 1),
      );
    }

    expect(state()[0]!.segments?.filter(segment => segment.kind === "text").map(segment => segment.text))
      .toEqual(["Checking files.", "Review complete.", "All done."]);
    expect(deriveRenderFields(events, "").segments).toEqual(state()[0]!.segments);
  });

  it("returns early when the send is stale", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-p1", "text"));
    const { setMessages } = collect([]);
    await updatePendingMessageFromRunEvents("r-p1", "pending", setMessages, () => false);
    expect(setMessages).not.toHaveBeenCalled();
  });

  it("keeps state unchanged when nothing is renderable yet", async () => {
    listRunEventsSince.mockResolvedValue([]);
    const initial = [message("pending")];
    const { setMessages, state } = collect(initial);
    await updatePendingMessageFromRunEvents("r-p2", "pending", setMessages);
    expect(state()).toBe(initial);
  });

  it("updates the pending bubble in place and ignores a missing bubble", async () => {
    listRunEventsSince.mockResolvedValue(textEvents("r-p3", "streamed"));
    const pending = message("pending", { content: "", status: "streaming" });
    const { setMessages, state } = collect([userMessage("u1"), pending]);
    await updatePendingMessageFromRunEvents("r-p3", "pending", setMessages);
    expect(state()[1]).toMatchObject({ content: "streamed" });

    // A second run whose pending bubble is gone leaves the state alone.
    const { setMessages: set2, state: state2 } = collect([userMessage("u1")]);
    await updatePendingMessageFromRunEvents("r-p3", "missing", set2);
    expect(state2()).toHaveLength(1);
  });
});

describe("mergeStreamingPreview", () => {
  it("returns the list unchanged when the preview has no runId", () => {
    const current = [userMessage("u1")];
    expect(mergeStreamingPreview(current, message("p"))).toBe(current);
  });
});

describe("safeListRunEvents / loadCurrentRun failure paths", () => {
  it("safeListRunEvents returns [] on failure", async () => {
    listRunEvents.mockRejectedValue(new Error("down"));
    await expect(safeListRunEvents("r1")).resolves.toEqual([]);
  });

  it("loadCurrentRun returns null on failure", async () => {
    getRun.mockRejectedValue(new Error("down"));
    await expect(loadCurrentRun("r1")).resolves.toBeNull();
  });

  it("loadCurrentRun returns the run", async () => {
    getRun.mockResolvedValue({ id: "r1" } as StoredRun);
    await expect(loadCurrentRun("r1")).resolves.toMatchObject({ id: "r1" });
  });
});

describe("recoverAbortedTurns / applyRecoveredEvents", () => {
  it("returns the messages unchanged when there are no empty turns", async () => {
    const messages = [message("m1", { content: "full" })];
    await expect(recoverAbortedTurns(messages)).resolves.toBe(messages);
    expect(listRunEventsBulk).not.toHaveBeenCalled();
  });

  it("recovers content for empty turns from bulk events", async () => {
    const empty = message("m1", { runId: "r-rec", content: "" });
    listRunEventsBulk.mockResolvedValue([["r-rec", textEvents("r-rec", "recovered")]]);
    const result = await recoverAbortedTurns([empty]);
    expect(result[0]).toMatchObject({ content: "recovered" });
  });

  it("keeps the empty message when the projection has no content or segments", () => {
    const empty = message("m1", { runId: "r-empty", content: "" });
    const result = applyRecoveredEvents([empty], new Map([["r-empty", []]]));
    expect(result[0]).toBe(empty);
    // Events exist but project to nothing.
    const result2 = applyRecoveredEvents([empty], new Map([["r-empty", runEvents("r-empty", [["usage", { completion_tokens: 3 }]])]]));
    expect(result2[0]).toBe(empty);
  });

  it("returns the messages unchanged when the bulk fetch fails", async () => {
    const empty = message("m1", { runId: "r-fail", content: "" });
    listRunEventsBulk.mockRejectedValue(new Error("down"));
    await expect(recoverAbortedTurns([empty])).resolves.toEqual([empty]);
  });
});

describe("applyRunMetadata run lookup", () => {
  it("skips assistant messages whose run is not in the run list", () => {
    const otherRun = {
      id: "other-run",
      threadId: "t",
      status: "completed",
      createdAt: 1_000,
      updatedAt: 2_000,
      endedAt: 2_000,
    } as StoredRun;
    const messages = [userMessage("u1"), message("a1", { runId: "missing-run", content: "x" })];
    const result = applyRunMetadata(messages, [otherRun]);
    expect(result[1]).toMatchObject({ runId: "missing-run" });
  });
});

describe("reconnect-only live previews", () => {
  const retry = { attempt: 1, maxRetries: 5, delayMs: 2000 };

  it("shows retry state on reattach before any answer text exists", async () => {
    listRunEventsSince.mockResolvedValue(runEvents("retry-attach", [["stream_retry", retry]]));
    expect(await buildStreamingPreview("retry-attach")).toMatchObject({
      content: "",
      status: "streaming",
      reconnecting: retry,
    });
    listRunEventsSince.mockResolvedValue([]);
    expect(await buildStreamingPreview("retry-other-run")).toBeNull();
  });

  it("updates and clears an empty pending bubble", async () => {
    const pending = collect([message("pending", { status: "streaming" })]);
    listRunEventsSince.mockResolvedValue(runEvents("retry-pending", [["stream_retry", retry]]));
    await updatePendingMessageFromRunEvents("retry-pending", "pending", pending.setMessages);
    expect(pending.state()[0]?.reconnecting).toEqual(retry);
    listRunEventsSince.mockResolvedValue(runEvents("retry-pending", [["stream_resumed", {}]], 1));
    await updatePendingMessageFromRunEvents("retry-pending", "pending", pending.setMessages);
    expect(pending.state()[0]?.reconnecting).toBeUndefined();
    expect(pending.state()[0]?.content).toBe("");
  });

  it("clears the reattached bubble on cancellation with no text", async () => {
    const live = collect([]);
    listRunEventsSince.mockResolvedValue(runEvents("retry-cancel", [["stream_retry", retry]]));
    await upsertStreamingPreview("retry-cancel", null, live.setMessages);
    expect(live.state()[0]?.reconnecting).toEqual(retry);
    listRunEventsSince.mockResolvedValue(runEvents("retry-cancel", [["agent_end", { state: "cancelled" }]], 1));
    await upsertStreamingPreview("retry-cancel", null, live.setMessages);
    expect(live.state()[0]?.reconnecting).toBeUndefined();
  });
});
