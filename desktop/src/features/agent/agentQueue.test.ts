import type { SendQueueChoiceItem } from "./SendQueuePanel";
// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../test/renderHook";
import {
  agentQueueNoticeReason,
  cancelAgentQueuedRun,
  editAgentQueuedRun,
  editAgentQueuedRunChoice,
  fetchAgentQueue,
  isParkedRow,
  releaseAgentQueuedRun,
  rewriteQueuedChoiceText,
  useAgentQueue,
} from "./agentQueue";

const mocks = vi.hoisted(() => ({ invokeCommand: vi.fn() }));

vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (...args: unknown[]) => mocks.invokeCommand(...args),
}));

/** One row as `session_queue` answers it (the Host's normalised shape). */
function row(over: Record<string, unknown> = {}) {
  return {
    runId: "run-1",
    position: 1,
    acceptedAt: "2026-11-03T10:00:00Z",
    text: "waiting here",
    state: "queued",
    ...over,
  };
}

beforeEach(() => {
  mocks.invokeCommand.mockReset();
  mocks.invokeCommand.mockResolvedValue({ activeRunId: "run-0", queued: [], recentTerminalAcks: [] });
});

describe("fetchAgentQueue", () => {
  it("reads the conversation's rows from the Agent, in the Agent's order", async () => {
    mocks.invokeCommand.mockResolvedValue({
      activeRunId: "run-0",
      queued: [row(), row({ runId: "run-2", position: 2, text: "second", state: "stale:stale" })],
      recentTerminalAcks: [],
    });

    const { rows } = await fetchAgentQueue("thread-1");

    expect(mocks.invokeCommand).toHaveBeenCalledWith("session_queue", { threadId: "thread-1" });
    expect(rows.map(entry => entry.runId)).toEqual(["run-1", "run-2"]);
    expect(rows[1]!.state).toBe("stale:stale");
    expect(isParkedRow(rows[0]!)).toBe(false);
    expect(isParkedRow(rows[1]!)).toBe(true);
  });

  it("drops rows without a run id instead of rendering an untargetable one", async () => {
    // A row the panel cannot address is a row it cannot remove or start, so it
    // must not be drawn at all.
    mocks.invokeCommand.mockResolvedValue({
      queued: [{ position: 1, text: "no id" }, row()],
    });

    const { rows } = await fetchAgentQueue("thread-1");

    expect(rows).toHaveLength(1);
    expect(rows[0]!.runId).toBe("run-1");
  });

  it("ignores entries that are not objects instead of throwing on them", async () => {
    // A host that answers with holes (a null in the array, a scalar where a row
    // belongs) must not cost the reader the whole queue: the malformed entries
    // are skipped and the rest is drawn.
    mocks.invokeCommand.mockResolvedValue({
      activeRunId: null,
      queued: [
        null,
        "junk",
        row({
          attachments: [null, { name: "no path" }, { path: "/tmp/report.pdf" }],
          choice: { mode: "single", options: [null, { id: "a" }, { id: "b", label: "B" }], title: "Pick one" },
        }),
      ],
      recentTerminalAcks: [null, { runId: "run-9", reason: "cancelled" }],
    });

    const { acks, rows } = await fetchAgentQueue("thread-1");

    expect(rows).toHaveLength(1);
    expect(rows[0]!.attachments).toEqual([
      { kind: "", name: "report.pdf", path: "/tmp/report.pdf", size: 0 },
    ]);
    expect(rows[0]!.choice?.options).toEqual([{ id: "b", label: "B" }]);
    expect(acks.map(ack => ack.runId)).toEqual(["run-9"]);
  });

  it("is empty for a conversation with no queue, not an error", async () => {
    mocks.invokeCommand.mockResolvedValue({});

    await expect(fetchAgentQueue("thread-1")).resolves.toEqual({ acks: [], rows: [] });
  });

  /**
   * A waiting message's files.
   *
   * They are on this machine (the Agent runs here), which is what makes them both
   * openable from the panel and re-sendable by an edit. Without them an edit sent
   * the words alone and the photos the message carried were gone.
   */
  it("reads the files a waiting message carries, and tells absence from none", async () => {
    mocks.invokeCommand.mockResolvedValue({
      queued: [
        row({
          attachments: [
            { kind: "image", name: "shot.png", path: "/tmp/shot.png", size: 4096 },
            // No path: nothing to open and nothing to name again, so it is not
            // drawn as a chip that would do nothing.
            { name: "nameless.png" },
          ],
        }),
        row({ runId: "run-empty", attachments: [] }),
        row({ runId: "run-old" }),
      ],
    });

    const { rows } = await fetchAgentQueue("thread-1");

    expect(rows[0]!.attachments).toEqual([
      { kind: "image", name: "shot.png", path: "/tmp/shot.png", size: 4096 },
    ]);
    expect(rows[1]!.attachments).toEqual([]);
    // An Agent older than the field says nothing; the editor then warns that a
    // save sends the text alone instead of claiming the message carried no files.
    expect(rows[2]!.attachments).toBeUndefined();
  });

  it("reads the pick a waiting message carries, and degrades without it", async () => {
    // The compatibility half of the queue's `choice` field (§5.8.3). A row that
    // answered a card carries the card's whole option list, because offering the
    // other options is the point and the sentence alone cannot recover them. A
    // row from an Agent that predates the field reports nothing at all, and one
    // whose answer cannot be opened is dropped rather than drawn as a chip that
    // would do nothing when pressed.
    mocks.invokeCommand.mockResolvedValue({
      queued: [
        row({
          choice: {
            mode: "single",
            title: "接下来做哪一件？",
            options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
            selectedIds: ["forest"],
          },
        }),
        // Answered, but with no option left to switch to: a chip that opens an
        // empty list is worse than no chip.
        row({ runId: "run-none", choice: { mode: "single", title: "q", options: [], selectedIds: ["x"] } }),
        row({ runId: "run-bad", choice: { selectedIds: "not-a-list" } }),
        row({ runId: "run-old" }),
      ],
    });

    const { rows } = await fetchAgentQueue("thread-1");

    expect(rows[0]!.choice).toEqual({
      mode: "single",
      title: "接下来做哪一件？",
      options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
      selectedIds: ["forest"],
    });
    expect(rows[1]!.choice).toBeUndefined();
    expect(rows[2]!.choice).toBeUndefined();
    // Absent is not empty: an Agent older than the field must not be described
    // as carrying an answer, or the panel would draw a chip for a card nobody
    // answered.
    expect(rows[3]!.choice).toBeUndefined();
  });

  it("serializes to the same shape the older rows had", async () => {
    // What actually protects an older reader. The parsed row carries `choice:
    // undefined` — exactly as it carries `attachments: undefined` when the Agent
    // reports none — and `undefined` does not survive JSON, so anything that
    // persists or forwards a row writes the same bytes it always wrote. Asserting
    // on the parsed key list would instead pin an in-memory detail that the
    // `attachments` precedent already settles the other way.
    mocks.invokeCommand.mockResolvedValue({ queued: [row({ runId: "run-1" })] });

    const { rows } = await fetchAgentQueue("thread-1");
    const wire = JSON.parse(JSON.stringify(rows[0]!)) as Record<string, unknown>;

    expect(rows[0]!.choice).toBeUndefined();
    expect("choice" in wire).toBe(false);
    // Same treatment the field beside it has always had.
    expect("attachments" in wire).toBe(
      rows[0]!.attachments !== undefined,
    );
  });

  /**
   * The other half of the answer: rows that left the queue without running.
   * Reading only `queued` is what let a cancelled or merged message disappear
   * with nobody told.
   */
  it("reads why rows left the queue, and skips ones it cannot explain", async () => {
    mocks.invokeCommand.mockResolvedValue({
      queued: [],
      recentTerminalAcks: [
        { reason: "merged", runId: "run-1", state: "terminal" },
        { reason: "cancelled", runId: "run-2", state: "terminal" },
        { reason: "", runId: "run-3", state: "terminal" },
        { reason: "superseded", state: "terminal" },
      ],
    });

    const { acks } = await fetchAgentQueue("thread-1");

    expect(acks).toEqual([
      { reason: "merged", runId: "run-1", state: "terminal" },
      { reason: "cancelled", runId: "run-2", state: "terminal" },
    ]);
  });

  /** A reason this client has no sentence for is named, not dropped or invented. */
  it("maps a reason to its sentence, and an unknown one to the catch-all", () => {
    expect(agentQueueNoticeReason("merged")).toBe("merged");
    expect(agentQueueNoticeReason("cancelled")).toBe("cancelled");
    expect(agentQueueNoticeReason("superseded")).toBe("superseded");
    expect(agentQueueNoticeReason("session_deleted")).toBe("session_deleted");
    expect(agentQueueNoticeReason("something_new")).toBe("other");
  });
});

describe("queue mutations", () => {
  it("addresses the row by its conversation and run id through the Agent's own commands", async () => {
    await cancelAgentQueuedRun("thread-1", "run-9");
    await releaseAgentQueuedRun("thread-1", "run-9");
    await editAgentQueuedRun("thread-1", "run-9", "corrected");

    expect(mocks.invokeCommand.mock.calls).toEqual([
      ["cancel_queued_run", { runId: "run-9", threadId: "thread-1" }],
      ["release_queued_run", { runId: "run-9", threadId: "thread-1" }],
      // The edit is its own command, not a cancel plus a send: the row keeps the
      // place the reader gave it.
      ["edit_queued_run", { message: "corrected", runId: "run-9", threadId: "thread-1" }],
    ]);
  });
});

describe("useAgentQueue", () => {
  it("reads on mount and again when the view asks for a refresh", async () => {
    mocks.invokeCommand.mockResolvedValue({ queued: [row()] });
    const harness = renderHook(() => useAgentQueue("thread-1", false));
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.rows.map(entry => entry.runId)).toEqual(["run-1"]);

    mocks.invokeCommand.mockResolvedValue({ queued: [] });
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.rows).toEqual([]);
    harness.unmount();
  });

  it("keeps the last rows when a read fails", async () => {
    mocks.invokeCommand.mockResolvedValue({ queued: [row()] });
    const harness = renderHook(() => useAgentQueue("thread-1", false));
    await act(async () => {
      await Promise.resolve();
    });

    mocks.invokeCommand.mockRejectedValue(new Error("agent offline"));
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });
    // A read failure is not a queue emptying: the panel keeps what it showed.
    expect(harness.current.rows.map(entry => entry.runId)).toEqual(["run-1"]);
    harness.unmount();
  });

  it("does not answer a conversation the view already left", async () => {
    // The read is in flight when the view switches conversation; its answer must
    // not land in the next conversation's panel.
    const pending: ((value: unknown) => void)[] = [];
    mocks.invokeCommand.mockImplementation(() => new Promise((resolve) => {
      pending.push(resolve);
    }));
    let threadId = "thread-1";
    const harness = renderHook(() => useAgentQueue(threadId, false));
    const firstRead = pending[0]!;

    threadId = "thread-2";
    harness.rerender();
    await act(async () => {
      // The answer to thread-1's read arrives after the switch.
      firstRead({ queued: [row({ runId: "run-from-1" })] });
      await Promise.resolve();
    });

    expect(harness.current.rows).toEqual([]);
    harness.unmount();
  });

  /**
   * A row that leaves the queue without running — folded into the turn ahead,
   * taken back on another device, or lost with a deleted conversation — is not
   * announced by the Agent as an event. Its terminal ack is the only trace, and
   * reading it is what stops the message from vanishing unremarked.
   */
  it("says what became of a row that left the queue after the panel opened", async () => {
    mocks.invokeCommand.mockResolvedValue({ queued: [row()], recentTerminalAcks: [] });
    const harness = renderHook(() => useAgentQueue("thread-1", true));
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.notice).toBeNull();

    mocks.invokeCommand.mockResolvedValue({
      queued: [],
      recentTerminalAcks: [{ reason: "merged", runId: "run-1", state: "terminal" }],
    });
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });

    expect(harness.current.rows).toEqual([]);
    expect(harness.current.notice).toEqual({ count: 1, reason: "merged" });
    harness.unmount();
  });

  /** The Agent's window holds older acks: those are not news for this view. */
  it("does not announce acks that predate the panel, or say the same thing twice", async () => {
    const oldAck = { reason: "cancelled", runId: "run-old", state: "terminal" };
    mocks.invokeCommand.mockResolvedValue({ queued: [], recentTerminalAcks: [oldAck] });
    const harness = renderHook(() => useAgentQueue("thread-1", true));
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.notice).toBeNull();

    mocks.invokeCommand.mockResolvedValue({
      queued: [],
      recentTerminalAcks: [oldAck, { reason: "session_deleted", runId: "run-new", state: "terminal" }],
    });
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.notice).toEqual({ count: 1, reason: "session_deleted" });

    const shown = harness.current.notice;
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });
    expect(harness.current.notice).toBe(shown);
    harness.unmount();
  });

  /** Removing a row is this window's own act: its ack would read as a fault. */
  it("does not announce a removal this window made itself", async () => {
    mocks.invokeCommand.mockResolvedValue({ queued: [row()], recentTerminalAcks: [] });
    const harness = renderHook(() => useAgentQueue("thread-1", true));
    await act(async () => {
      await Promise.resolve();
    });

    act(() => harness.current.forget("run-1"));
    mocks.invokeCommand.mockResolvedValue({
      queued: [],
      recentTerminalAcks: [{ reason: "cancelled", runId: "run-1", state: "terminal" }],
    });
    act(() => harness.current.refresh());
    await act(async () => {
      await Promise.resolve();
    });

    expect(harness.current.rows).toEqual([]);
    expect(harness.current.notice).toBeNull();
    harness.unmount();
  });

  /**
   * Changing the answer on a waiting message, and the sentence that states it.
   *
   * The row's text is what the run sends, so a new pick has to rewrite the
   * `[question → answer]` prefix the message opens with — and only that prefix:
   * whatever the reader typed after it is theirs. A pick with nothing selected
   * says so by leaving no prefix at all, rather than a claim nobody made.
   */
  describe("a waiting message's answer", () => {
    const answer = (selectedIds: string[]): SendQueueChoiceItem => ({
      mode: "single",
      options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张实验流程图" }],
      selectedIds,
      title: "接下来做哪一件？",
    });

    it("is stated together with the words it names in one in-place edit", async () => {
      const choice = answer(["flow"]);

      await editAgentQueuedRunChoice("thread-1", "run-9", "[接下来做哪一件？ → 补一张实验流程图]", choice);

      // One command: the answer and the words are one statement, so they cannot
      // land apart — and the row keeps its place in the queue.
      expect(mocks.invokeCommand.mock.calls).toEqual([[
        "edit_queued_run",
        {
          choice,
          message: "[接下来做哪一件？ → 补一张实验流程图]",
          runId: "run-9",
          threadId: "thread-1",
        },
      ]]);
    });

    it("replaces the prefix in place and keeps what the reader typed after it", () => {
      expect(rewriteQueuedChoiceText(
        "[接下来做哪一件？ → 重画森林图] 顺便把图注也改成中文",
        answer(["flow"]),
      )).toBe("[接下来做哪一件？ → 补一张实验流程图] 顺便把图注也改成中文");

      // A message with no prefix yet gains one, with no stray space.
      expect(rewriteQueuedChoiceText("顺便把图注也改成中文", answer(["flow"])))
        .toBe("[接下来做哪一件？ → 补一张实验流程图] 顺便把图注也改成中文");
    });

    it("leaves the words alone when the pick is empty", () => {
    // Nothing selected is not an answer: the message keeps its words, and no
    // prefix survives claiming a pick that is gone.
      expect(rewriteQueuedChoiceText(
        "[接下来做哪一件？ → 重画森林图] 顺便把图注也改成中文",
        answer([]),
      )).toBe("顺便把图注也改成中文");
      // A prefix that opens and never closes is not stripped by guesswork either:
      // there is no answer recorded inside it, so the words stay as they are.
      expect(rewriteQueuedChoiceText("[接下来做哪一件？ → 重画森林图", answer([])))
        .toBe("[接下来做哪一件？ → 重画森林图");
      // And a message that never had a prefix keeps exactly the words it had.
      expect(rewriteQueuedChoiceText("  顺便把图注也改成中文  ", answer([])))
        .toBe("顺便把图注也改成中文");
    });
  });

  it("holds nothing and asks nothing when no conversation is open", async () => {
    mocks.invokeCommand.mockImplementation(() => new Promise(() => {}));

    const harness = renderHook(() => useAgentQueue(null, false));
    await act(async () => {
      await Promise.resolve();
    });

    // The panel is a view of one conversation's queue: with no conversation
    // named there is no queue to show and none to read.
    expect(harness.current.rows).toEqual([]);
    expect(harness.current.notice).toBeNull();
    expect(mocks.invokeCommand).not.toHaveBeenCalled();
    harness.unmount();
  });
});
