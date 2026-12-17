import type { AgentMessage } from "@future-os/thread-projection";
import type { StoredRun, StoredRunEvent } from "../../integrations/storage/threadStore";
import { upsertUserMessage } from "@future-os/thread-projection";
import { describe, expect, it } from "vitest";
import {
  applyJournalRunOutcomes,
  applyRecoveredEvents,
  applyRunMetadata,
  deriveRenderFields,
  ensureLiveReply,
  mergeStreamingPreview,
  patchMessage,
  recoverFailedRuns,
  runDurationMs,
  streamingBubbleBase,
} from "./threadRunProjection";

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

function events(list: Array<[string, Record<string, unknown>]>): StoredRunEvent[] {
  return list.map(([eventType, payload], index) => ({
    id: `e${index}`,
    runId: "r1",
    eventType,
    payload: JSON.stringify(payload),
    sequence: index,
    createdAt: index,
  }));
}

function applyPatch(
  state: AgentMessage[],
  ...args: Parameters<typeof patchMessage> extends [unknown, ...infer Rest] ? Rest : never
): AgentMessage[] {
  let next = state;
  patchMessage(
    (action) => {
      next = typeof action === "function" ? action(next) : action;
    },
    ...args,
  );
  return next;
}

describe("patchMessage", () => {
  it("patches only the matching message and leaves others untouched", () => {
    const state = applyPatch([message("a", { content: "one" }), message("b", { content: "two" })], "b", {
      content: "patched",
    });
    expect(state.map(m => m.content)).toEqual(["one", "patched"]);
  });

  it("supports a functional patch derived from the current message", () => {
    const state = applyPatch([message("a", { content: "x", outputTokens: 5 })], "a", prev => ({
      outputTokens: (prev.outputTokens ?? 0) + 1,
    }));
    expect(state[0]?.outputTokens).toBe(6);
  });

  it("is a no-op when no id matches", () => {
    const state = applyPatch([message("a", { content: "x" })], "missing", {
      content: "y",
    });
    expect(state[0]?.content).toBe("x");
  });
});

describe("runDurationMs", () => {
  it("uses persisted start/end when both present and ordered", () => {
    const run = { startedAt: 1000, endedAt: 3500 } as StoredRun;
    expect(runDurationMs(run)).toBe(2500);
  });

  it("ignores an inverted end/start and falls back to null without a fallback anchor", () => {
    const run = { startedAt: 3000, endedAt: 1000 } as StoredRun;
    expect(runDurationMs(run)).toBeNull();
  });

  it("returns null when nothing is known", () => {
    expect(runDurationMs(null)).toBeNull();
    expect(runDurationMs(undefined)).toBeNull();
  });

  it("falls back to elapsed-since-anchor while the run is still settling", () => {
    expect(runDurationMs(null, Date.now())).toBeGreaterThanOrEqual(0);
  });
});

function user(id: string, patch: Partial<AgentMessage> = {}): AgentMessage {
  return message(id, {
    role: "user",
    authorKey: "author.you",
    status: "complete",
    ...patch,
  });
}

function assistant(id: string, patch: Partial<AgentMessage> = {}): AgentMessage {
  return message(id, { status: "complete", ...patch });
}

function run(id: string, patch: Partial<StoredRun> = {}): StoredRun {
  return {
    id,
    threadId: "t1",
    status: "completed",
    createdAt: 0,
    updatedAt: 0,
    ...patch,
  } as StoredRun;
}

describe("applyRunMetadata", () => {
  it("localizes a journal-backed failure without requiring a run row", () => {
    const result = applyJournalRunOutcomes([
      assistant("a1", { status: "failed", runError: "Authentication failed (401)" }),
    ]);
    expect(result[0]?.terminationTitle?.trim()).not.toBe("");
    expect(result[0]?.terminationNotice?.trim()).not.toBe("");
  });

  it("uses canonical run ids instead of positional or timestamp alignment", () => {
    const result = applyRunMetadata(
      [
        user("u1"),
        assistant("a1", {
          runId: "r-old",
          createdAt: "2030-01-01T00:00:00.000Z",
        }),
        user("u2"),
        assistant("a2", {
          runId: "r-new",
          createdAt: "2020-01-01T00:00:00.000Z",
        }),
      ],
      [
        run("r-new", { status: "failed", modelId: "new-model" }),
        run("r-old", { status: "completed", modelId: "old-model" }),
      ],
    );

    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r-old",
      status: "complete",
      modelId: "old-model",
    });
    expect(result[3]).toMatchObject({
      id: "a2",
      runId: "r-new",
      status: "failed",
      modelId: "new-model",
    });
  });

  it("marks the most recent exchange failed when its run failed", () => {
    const messages = [user("u1"), assistant("a1"), user("u2"), assistant("a2")];
    // Newest run first (created_at DESC): a2 ↔ r2 (failed), a1 ↔ r1.
    const result = applyRunMetadata(messages, [
      run("r2", { status: "failed", modelId: "m-2" }),
      run("r1", { status: "completed", modelId: "m-1" }),
    ]);
    expect(result[3]).toMatchObject({
      id: "a2",
      runId: "r2",
      status: "failed",
      modelId: "m-2",
      stopped: false,
    });
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "complete",
      modelId: "m-1",
      stopped: false,
    });
  });

  it("marks a cancelled run's exchange as stopped without failing it", () => {
    const result = applyRunMetadata([user("u1"), assistant("a1")], [run("r1", { status: "cancelled" })]);
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "complete",
      stopped: true,
    });
    expect(result[1]?.terminationNotice).toContain("stopped this response manually");
  });

  it("reads a stop recorded as a failure as the stop it was", () => {
    // The phone's stop button used to leave the desktop with a `failed` row
    // carrying the Agent's `[RUN_CANCELLED] …` text, which drew "Model service
    // error / try again later" over a reply the reader had stopped on purpose.
    // Those rows are already on disk, so they still have to read as a stop.
    const result = applyRunMetadata(
      [user("u1"), assistant("a1")],
      [run("r1", {
        status: "failed",
        errorMessage: "[RUN_CANCELLED] run was cancelled before it answered",
      })],
    );
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "complete",
      stopped: true,
    });
    expect(result[1]?.terminationTitle).toBeUndefined();
    expect(result[1]?.terminationNotice).toContain("stopped this response manually");
  });

  it("uses the run start for a stopped reply with a later persisted partial", () => {
    const startedAt = Date.parse("2026-07-01T10:00:00.000Z");
    const result = applyRunMetadata(
      [user("u1"), assistant("a1", {
        runId: "r1",
        content: "partial",
        createdAt: "2026-07-01T12:14:00.000Z",
      })],
      [run("r1", { status: "cancelled", startedAt, endedAt: startedAt + 135 * 60_000 })],
    );
    expect(result[1]?.createdAt).toBe(new Date(startedAt).toISOString());
  });

  it("restores the classified failure notice beside a persisted partial reply", () => {
    const result = applyRunMetadata(
      [user("u1"), assistant("a1", { content: "partial" })],
      [
        run("r1", {
          status: "failed",
          errorMessage: "error decoding response body",
        }),
      ],
    );
    expect(result[1]?.content).toBe("partial");
    expect(result[1]?.terminationTitle).toContain("Model service connection interrupted");
    expect(result[1]?.terminationNotice).toContain("Please wait");
  });

  it("aligns from the newest end and ignores extra older runs", () => {
    // One exchange, two runs: only the newest run pairs with the exchange.
    const result = applyRunMetadata(
      [user("u1"), assistant("a1")],
      [run("r-new", { status: "failed" }), run("r-old", { status: "completed" })],
    );
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r-new",
      status: "failed",
    });
  });

  it("leaves older exchanges untouched when there are fewer runs than exchanges", () => {
    const result = applyRunMetadata(
      [user("u1"), assistant("a1"), user("u2"), assistant("a2")],
      [run("r2", { status: "failed" })],
    );
    // Newest exchange pairs with the only run; the older exchange keeps its defaults.
    expect(result[3]).toMatchObject({
      id: "a2",
      runId: "r2",
      status: "failed",
    });
    expect(result[1]?.runId).toBeUndefined();
    expect(result[1]?.status).toBe("complete");
  });

  it("does not consume a run slot for a compaction divider", () => {
    const divider = assistant("div", {
      content: "",
      segments: [{ id: "s", kind: "compaction" }],
    });
    const result = applyRunMetadata(
      [user("u1"), assistant("a1"), divider, user("u2"), assistant("a2")],
      [run("r2", { status: "failed" }), run("r1", { status: "completed" })],
    );
    expect(result[4]).toMatchObject({
      id: "a2",
      runId: "r2",
      status: "failed",
    });
    expect(result[1]).toMatchObject({ id: "a1", runId: "r1" });
    // The divider stays a plain complete marker with no run attached.
    expect(result[2]?.runId).toBeUndefined();
    expect(result[2]?.status).toBe("complete");
  });

  it("keeps an aborted (empty) exchange at the run start after a long run", () => {
    const startMs = Date.parse("2026-07-01T10:00:01.000Z");
    const stopMs = Date.parse("2026-07-01T12:15:00.000Z");
    const result = applyRunMetadata(
      [
        user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
        // The exchange's projected time falls inside the run's window (as real
        // session-derived exchanges do) so window matching can pair them.
        assistant("a1", { content: "", createdAt: "2026-07-01T10:00:01.000Z" }),
      ],
      [
        run("r1", {
          status: "cancelled",
          startedAt: startMs,
          endedAt: stopMs,
        }),
      ],
    );
    expect(result[1]?.createdAt).toBe(new Date(startMs).toISOString());
    expect(result[1]?.stopped).toBe(true);
  });

  it("does not stamp a run that failed before any assistant entry onto the previous exchange", () => {
    // r2 (402 insufficient credit) died before the agent saved an entry: the
    // projected history ends with u2. Positional newest-first pairing would
    // stamp r2 onto a1 — the previous, successful exchange — and mislabel it as
    // failed. Window matching excludes the orphan instead.
    const result = applyRunMetadata(
      [
        user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
        assistant("a1", {
          content: "answer",
          createdAt: "2026-07-01T10:00:05.000Z",
        }),
        user("u2", { createdAt: "2026-07-01T10:05:00.000Z" }),
      ],
      [
        run("r2", {
          status: "failed",
          startedAt: Date.parse("2026-07-01T10:05:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:05:02.000Z"),
        }),
        run("r1", {
          status: "completed",
          startedAt: Date.parse("2026-07-01T10:00:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:00:06.000Z"),
        }),
      ],
    );
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "complete",
    });
  });

  it("keeps later exchanges aligned when a middle run left no assistant entry", () => {
    // Exchange 2's run failed without an entry; exchange 3 succeeded afterwards.
    const result = applyRunMetadata(
      [
        user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
        assistant("a1", {
          content: "one",
          createdAt: "2026-07-01T10:00:05.000Z",
        }),
        user("u2", { createdAt: "2026-07-01T10:05:00.000Z" }),
        user("u3", { createdAt: "2026-07-01T10:10:00.000Z" }),
        assistant("a3", {
          content: "three",
          createdAt: "2026-07-01T10:10:05.000Z",
        }),
      ],
      [
        run("r3", {
          status: "completed",
          startedAt: Date.parse("2026-07-01T10:10:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:10:06.000Z"),
        }),
        run("r2", {
          status: "failed",
          startedAt: Date.parse("2026-07-01T10:05:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:05:02.000Z"),
        }),
        run("r1", {
          status: "completed",
          startedAt: Date.parse("2026-07-01T10:00:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:00:06.000Z"),
        }),
      ],
    );
    expect(result[4]).toMatchObject({
      id: "a3",
      runId: "r3",
      status: "complete",
    });
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "complete",
    });
  });

  it("falls back to positional pairing when no run window matches any exchange (legacy timestamps)", () => {
    const result = applyRunMetadata(
      [user("u1"), assistant("a1")],
      [run("r1", { status: "failed", startedAt: 1000, endedAt: 2000 })],
    );
    // a1's 2026 timestamp is outside r1's window, but with no window matches at
    // all the positional fallback must still stamp the run.
    expect(result[1]).toMatchObject({
      id: "a1",
      runId: "r1",
      status: "failed",
    });
  });

  it("keeps a completed exchange's own reply time rather than restamping it", () => {
    const replyTs = "2026-07-01T10:00:07.000Z";
    const result = applyRunMetadata(
      [user("u1"), assistant("a1", { content: "answer", createdAt: replyTs })],
      [run("r1", { status: "completed", endedAt: 999 })],
    );
    expect(result[1]?.createdAt).toBe(replyTs);
  });

  it("returns messages unchanged when there are no runs", () => {
    const messages = [user("u1"), assistant("a1")];
    expect(applyRunMetadata(messages, [])).toBe(messages);
  });

  it("leaves the in-flight exchange unstamped when its mid-run partial entry is persisted", () => {
    // The agent's save_callback persists each completed LLM call mid-run, so a
    // reload during streaming surfaces a partial assistant entry for the
    // ACTIVE run's exchange. Exchanges then outnumber settled runs — stamping the
    // newest settled run onto the partial entry misaligns every pairing and
    // defeats streamingBubbleBase's dedup (the frozen partial renders next to
    // the growing live bubble).
    const result = applyRunMetadata(
      [
        user("u1"),
        assistant("a1", { content: "first answer" }),
        user("u2"),
        assistant("a2-partial", { content: "ABC" }),
      ],
      [
        run("r2", { status: "running", createdAt: 2 }),
        run("r1", { status: "completed", createdAt: 1, modelId: "m-1" }),
      ],
    );
    // The in-flight exchange keeps no runId — the streaming bubble owns it.
    expect(result[3]?.runId).toBeUndefined();
    // The settled run pairs with its real owner.
    expect(result[1]).toMatchObject({ id: "a1", runId: "r1", modelId: "m-1" });
  });

  it("strips the run id from a mid-run partial stamped by the active run", () => {
    // PR #66's save_closure stamps run_id on EVERY persisted assistant message,
    // so a partial entry saved while the run streams now carries the active
    // run's id. Leaving that stamp makes the live-bubble guards treat the run
    // as settled — after a mid-run reload the streaming bubble is suppressed and
    // the user sees a frozen "complete" partial (the core acceptance scenario:
    // "switch to a running conversation and it keeps growing"). applyRunMetadata
    // must strip the stamp so the entry re-enters in-flight handling.
    const result = applyRunMetadata(
      [
        user("u1"),
        assistant("a1", { content: "first answer" }),
        user("u2"),
        assistant("a2-partial", { content: "ABC", runId: "r2" }),
      ],
      [
        run("r2", { status: "running", createdAt: 2 }),
        run("r1", { status: "completed", createdAt: 1, modelId: "m-1" }),
      ],
    );
    // The active run's partial loses its stamp — the streaming bubble owns it.
    expect(result[3]?.runId).toBeUndefined();
    // The settled run still binds its real owner exactly.
    expect(result[1]).toMatchObject({ id: "a1", runId: "r1", modelId: "m-1" });

    // End-to-end: with the stamp stripped, the live bubble for the active run
    // survives a reload instead of being suppressed by the persisted partial.
    const base = streamingBubbleBase(result, "r2", "stream_r2", "ABCDE");
    expect(base).not.toBeNull();
    expect(base!.some(message => message.id === "a2-partial")).toBe(false);
  });

  /**
   * A withheld stamp keeps the run it belongs to.
   *
   * Reported from the desktop: ask a question, queue a second prompt while the
   * first is only *thinking* (nothing written yet), and the question rendered
   * BELOW the reply it produced — a 7s “thinking” bubble, then the question, then
   * the queued run's bubble. The prompt is placed by matching run ids
   * (`upsertUserMessage`), and stripping the stamp above left it nothing to match,
   * so it was appended past its own answer. The identity moves to
   * `inFlightRunId` instead of being dropped, and the pairing is asserted here so
   * the next strip cannot quietly reintroduce the swap.
   */
  it("keeps the owner of a mid-run partial, and its prompt stays above the reply", () => {
    const result = applyRunMetadata(
      [
        user("u1"),
        assistant("a1", { content: "first answer" }),
        user("u2"),
        assistant("a2-partial", { content: "", runId: "r2" }),
      ],
      [
        run("r2", { status: "running", createdAt: 2 }),
        run("r1", { status: "completed", createdAt: 1, modelId: "m-1" }),
      ],
    );
    // Still withheld from the live-bubble guards…
    expect(result[3]?.runId).toBeUndefined();
    // …but the reply still knows which run and prompt it answers.
    expect(result[3]?.inFlightRunId).toBe("r2");

    // The queued prompt for that run lands above it, not below.
    const placed = upsertUserMessage(result, {
      authorKey: "author.you",
      content: "second prompt",
      createdAt: "2026-01-01T00:00:02.000Z",
      id: "m-u3",
      inFlightRunId: undefined,
      role: "user",
      runId: "r2",
    });
    expect(placed.map(message => message.id)).toEqual([
      "u1",
      "a1",
      "u2",
      "m-u3",
      "a2-partial",
    ]);
  });

  it("does not assign a stray failed run to a canonical in-flight reply", () => {
    const result = applyRunMetadata(
      [user("u1"), assistant("partial", { content: "still working", runId: "active" })],
      [
        run("stray", { status: "failed", errorMessage: "Future Agent run no longer active" }),
        run("active", { status: "running" }),
      ],
    );
    expect(result[1]?.runId).toBeUndefined();
    expect(result[1]?.status).not.toBe("failed");
    expect(result[1]?.terminationTitle).toBeUndefined();
    expect(streamingBubbleBase(result, "active", "stream_active", "still working"))
      .toEqual([result[0]]);
  });

  it("does not let a canonical active run reserve an unrelated legacy reply", () => {
    const result = applyRunMetadata(
      [
        user("u1"),
        assistant("legacy-1"),
        user("u2"),
        assistant("legacy-2"),
        user("u3"),
        assistant("partial", { runId: "active" }),
      ],
      [run("active", { status: "running" }), run("settled", { status: "completed" })],
    );
    expect(result[3]?.runId).toBe("settled");
    expect(result[5]?.runId).toBeUndefined();
  });

  it("still stamps the newest exchange when the active run has no persisted entry yet", () => {
    // Exchanges == settled runs here: the active run's first LLM call hasn't
    // completed, so its exchange has no entry on disk and the newest assistant
    // exchange belongs to the last settled run.
    const result = applyRunMetadata(
      [user("u1"), assistant("a1", { content: "answer" }), user("u2")],
      [run("r2", { status: "running", createdAt: 2 }), run("r1", { status: "completed", createdAt: 1 })],
    );
    expect(result[1]).toMatchObject({ id: "a1", runId: "r1" });
  });

  it("keeps an existing agent-recorded durationMs over the run's wall-clock", () => {
    const result = applyRunMetadata(
      [user("u1"), assistant("a1", { durationMs: 1234 })],
      [run("r1", { startedAt: 1000, endedAt: 9000 })],
    );
    expect(result[1]?.durationMs).toBe(1234);
  });
});

describe("recoverFailedRuns", () => {
  const r1Window = {
    startedAt: Date.parse("2026-07-01T10:00:00.000Z"),
    endedAt: Date.parse("2026-07-01T10:00:06.000Z"),
  };
  const r2Window = {
    startedAt: Date.parse("2026-07-01T10:05:00.000Z"),
    endedAt: Date.parse("2026-07-01T10:05:02.000Z"),
  };

  it("appends a failure bubble for a run that failed before any assistant entry", () => {
    const result = recoverFailedRuns(
      [
        user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
        assistant("a1", {
          content: "answer",
          createdAt: "2026-07-01T10:00:05.000Z",
        }),
        user("u2", { createdAt: "2026-07-01T10:05:00.000Z" }),
      ],
      [
        run("r2", {
          status: "failed",
          errorMessage: "API request failed (HTTP 402). insufficient credit",
          ...r2Window,
        }),
        run("r1", { status: "completed", ...r1Window }),
      ],
    );
    expect(result).toHaveLength(4);
    const bubble = result[3]!;
    expect(bubble).toMatchObject({
      id: "failed_r2",
      role: "assistant",
      runId: "r2",
      status: "failed",
      createdAt: new Date(r2Window.endedAt).toISOString(),
    });
    expect(bubble.content).toBe("");
    expect(bubble.terminationNotice?.trim()).not.toBe("");
  });

  it("inserts the bubble at its chronological position when a later exchange succeeded", () => {
    const result = recoverFailedRuns(
      [
        user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
        assistant("a1", {
          content: "one",
          createdAt: "2026-07-01T10:00:05.000Z",
          runId: "r1",
        }),
        user("u2", { createdAt: "2026-07-01T10:05:00.000Z" }),
        user("u3", { createdAt: "2026-07-01T10:10:00.000Z" }),
        assistant("a3", {
          content: "three",
          createdAt: "2026-07-01T10:10:05.000Z",
          runId: "r3",
        }),
      ],
      [
        run("r3", {
          status: "completed",
          startedAt: Date.parse("2026-07-01T10:10:00.000Z"),
          endedAt: Date.parse("2026-07-01T10:10:06.000Z"),
        }),
        run("r2", { status: "failed", errorMessage: "boom", ...r2Window }),
        run("r1", { status: "completed", ...r1Window }),
      ],
    );
    expect(result.map(m => m.id)).toEqual(["u1", "a1", "u2", "failed_r2", "u3", "a3"]);
  });

  it("appends a failure bubble when the FIRST run of the session failed (no assistant entry at all)", () => {
    // The "prompt acknowledgement omitted run_id" case: the run failed before
    // the agent saved anything — the user's message is the only exchange inside the
    // run's window, so the trust guard must not require an assistant reply.
    const result = recoverFailedRuns(
      [user("u1", { createdAt: "2026-07-01T10:00:00.000Z" })],
      [
        run("r1", {
          status: "failed",
          errorMessage: "Future Agent prompt acknowledgement omitted run_id.",
          ...r1Window,
        }),
      ],
    );
    expect(result).toHaveLength(2);
    expect(result[1]).toMatchObject({
      id: "failed_r1",
      role: "assistant",
      runId: "r1",
      status: "failed",
    });
    expect(result[1]!.content).toBe("");
    expect(result[1]!.terminationNotice?.trim()).not.toBe("");
  });

  it("leaves messages unchanged when the failed run already owns a projected exchange", () => {
    const messages = [
      user("u1", { createdAt: "2026-07-01T10:00:00.000Z" }),
      assistant("a1", {
        content: "partial",
        createdAt: "2026-07-01T10:00:05.000Z",
        runId: "r1",
        status: "failed",
      }),
    ];
    const result = recoverFailedRuns(messages, [run("r1", { status: "failed", errorMessage: "boom", ...r1Window })]);
    expect(result).toBe(messages);
  });

  it("ignores failed runs without a usable start time (legacy rows)", () => {
    const messages = [user("u1"), assistant("a1", { content: "answer" })];
    const result = recoverFailedRuns(messages, [run("r1", { status: "failed", errorMessage: "boom" })]);
    expect(result).toBe(messages);
  });

  it("ignores completed and cancelled runs", () => {
    const messages = [user("u1", { createdAt: "2026-07-01T10:00:00.000Z" })];
    const result = recoverFailedRuns(messages, [
      run("r2", { status: "completed", ...r2Window }),
      run("r1", { status: "cancelled", ...r1Window }),
      // A stop written as a failure before the settlement fix: still a stop, so
      // it gets no failure bubble either.
      run("r3", {
        status: "failed",
        errorMessage: "[RUN_CANCELLED] run was cancelled before it answered",
        ...r1Window,
      }),
    ]);
    expect(result).toBe(messages);
  });

  it("skips recovery entirely when no run window matches any exchange (legacy timestamps)", () => {
    // Legacy session entries have no real timestamps (the agent backfills
    // load-time `now`), so every exchange sits after every run — window matching is
    // meaningless and bubbles would land at the wrong end of history.
    const messages = [
      user("u1", { createdAt: "2026-07-20T09:00:00.000Z" }),
      assistant("a1", {
        content: "answer",
        createdAt: "2026-07-20T09:00:01.000Z",
      }),
    ];
    const result = recoverFailedRuns(messages, [run("r1", { status: "failed", errorMessage: "boom", ...r1Window })]);
    expect(result).toBe(messages);
  });
});

describe("applyRecoveredEvents", () => {
  it("fills an empty aborted exchange with the streamed partial text", () => {
    const messages = [user("u1"), assistant("a1", { content: "", runId: "r1", stopped: true })];
    const result = applyRecoveredEvents(messages, new Map([["r1", events([["text_chunk", { text: "half a poem" }]])]]));
    expect(result[1]?.content).toBe("half a poem");
    expect(result[1]?.segments).toBeDefined();
    // Recovery doesn't touch the stopped marker the run metadata set.
    expect(result[1]?.stopped).toBe(true);
  });

  it("leaves an exchange that already has content untouched", () => {
    const messages = [user("u1"), assistant("a1", { content: "final answer", runId: "r1" })];
    const result = applyRecoveredEvents(
      messages,
      new Map([["r1", events([["text_chunk", { text: "something else" }]])]]),
    );
    expect(result[1]?.content).toBe("final answer");
  });

  it("leaves an exchange with segments untouched (tool activity already projected)", () => {
    const withSegments = assistant("a1", {
      content: "",
      runId: "r1",
      segments: [{ id: "s", kind: "text", text: "kept" }],
    });
    const result = applyRecoveredEvents(
      [user("u1"), withSegments],
      new Map([["r1", events([["text_chunk", { text: "ignored" }]])]]),
    );
    expect(result[1]?.segments).toEqual([{ id: "s", kind: "text", text: "kept" }]);
    expect(result[1]?.content).toBe("");
  });

  it("leaves an empty exchange untouched when its events carried no text", () => {
    const messages = [user("u1"), assistant("a1", { content: "", runId: "r1" })];
    const result = applyRecoveredEvents(messages, new Map([["r1", events([])]]));
    expect(result[1]?.content).toBe("");
  });

  it("ignores exchanges without a runId", () => {
    const messages = [user("u1"), assistant("a1", { content: "" })];
    const result = applyRecoveredEvents(messages, new Map([["r1", events([["text_chunk", { text: "x" }]])]]));
    expect(result[1]?.content).toBe("");
  });
});

describe("deriveRenderFields", () => {
  const thinkingEvents = () => events([
    ["thinking_start", {}],
    ["thinking_delta", { text: "Synthetic planning.\n" }],
    ["thinking_delta", { text: "Synthetic draft." }],
    ["thinking_end", {}],
    ["agent_end", {}],
  ]);

  it("retains streamed reasoning when completion contains no answer text", () => {
    const result = deriveRenderFields(thinkingEvents(), "");
    expect(result.content).toBe("");
    expect(result.segments).toEqual([
      expect.objectContaining({ kind: "thinking", text: "Synthetic planning.\nSynthetic draft." }),
    ]);
  });

  it("keeps reasoning alongside the empty-answer notice at completion", () => {
    const result = deriveRenderFields(thinkingEvents(), "No final answer.");
    expect(result.segments).toEqual([
      expect.objectContaining({ kind: "thinking", text: "Synthetic planning.\nSynthetic draft." }),
      expect.objectContaining({ kind: "text", text: "No final answer." }),
    ]);
  });

  it("renders RPC-only answer text after the existing reasoning", () => {
    const result = deriveRenderFields(thinkingEvents(), "RPC answer");
    expect(result.content).toBe("RPC answer");
    expect(result.segments?.map(segment => segment.kind)).toEqual(["thinking", "text"]);
    expect(result.segments?.[1]).toMatchObject({ text: "RPC answer" });
  });

  it("keeps reasoning and streamed text without appending a duplicate RPC answer", () => {
    const result = deriveRenderFields(events([
      ["thinking_delta", { text: "Synthetic planning." }],
      ["thinking_end", {}],
      ["text_chunk", { text: "Answer" }],
      ["agent_end", {}],
    ]), "Answer");
    expect(result.content).toBe("Answer");
    expect(result.segments?.map(segment => segment.kind)).toEqual(["thinking", "text"]);
    expect(result.segments?.filter(segment => segment.kind === "text")).toHaveLength(1);
  });

  it("prefers event-derived content and segments when the events carried text", () => {
    const result = deriveRenderFields(events([["text_chunk", { text: "Hello" }]]), "fallback");
    expect(result.content).toBe("Hello");
    expect(result.segments).toBeDefined();
  });

  it("falls back to the stored reply when events carried no assistant text", () => {
    const result = deriveRenderFields(events([]), "stored reply");
    expect(result.content).toBe("stored reply");
    expect(result.segments).toBeUndefined();
  });

  // A settled run's raw rows are retired into a projection snapshot, so this
  // re-read can legitimately come back empty (a build that cannot expand the
  // snapshot). The reply must not lose the timeline it streamed as: without
  // `segments` the renderer falls back to prose + a flat activity list, which
  // moves every tool row below the answer that came after it.
  it("keeps the streamed timeline when the settled run's log comes back empty", () => {
    const streamed = [
      { id: "s1", kind: "activity" as const, item: { id: "c1", kind: "shell" as const, status: "completed" as const, target: "ls" } },
      { id: "s2", kind: "text" as const, text: "Answer" },
    ];
    const result = deriveRenderFields(events([]), "Answer", {
      segments: streamed,
      outputTokens: 42,
    });
    expect(result.content).toBe("Answer");
    expect(result.segments?.map(segment => segment.kind)).toEqual(["activity", "text"]);
    expect(result.outputTokens).toBe(42);
  });

  it("prefers a usage-only projection's own token count over the bubble's", () => {
    const result = deriveRenderFields(events([["usage", { output_tokens: 7 }]]), "", {
      outputTokens: 42,
    });
    expect(result.outputTokens).toBe(7);
    expect(result.segments).toBeUndefined();
  });
});

describe("streamingBubbleBase", () => {
  it("does not treat a user run identity as a persisted assistant reply", () => {
    const current = [message("user", { role: "user", runId: "active" })];
    expect(streamingBubbleBase(current, "active", "stream_active", "live")).toEqual(current);
  });
  const RUN = "r1";
  const BUBBLE = `stream_${RUN}`;

  it("returns null when a settled run's persisted message already carries the runId", () => {
    const current = [user("u1"), assistant("a1", { runId: RUN, content: "done" })];
    expect(streamingBubbleBase(current, RUN, BUBBLE, "done")).toBeNull();
  });

  it("ignores the bubble itself when checking the runId guard", () => {
    const current = [user("u1"), assistant(BUBBLE, { runId: RUN, content: "live" })];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "live");
    expect(base).toBe(current);
  });

  it("drops the mid-run persisted entry that duplicates the live projection (short snapshot)", () => {
    // The reported bug: persisted "Hello wor" (< 80 chars) failed the old
    // includes(content[:80]) guard, so the bubble was inserted alongside it.
    const persisted = assistant("a-partial", { content: "Hello wor" });
    const current = [user("u1"), assistant("a1", { content: "earlier reply" }), user("u2"), persisted];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "Hello world, how are you?");
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
    expect(base?.some(m => m.id === "a1")).toBe(true);
    expect(base?.some(m => m.id === "u2")).toBe(true);
  });

  it("drops the persisted entry of a multi-call exchange (finalText is the last call's text)", () => {
    // Two LLM calls persisted separately; entriesToMessages keeps only the last
    // call's text as content, which is a substring (not prefix) of the live projection.
    const persisted = assistant("a-partial", { content: "second call text" });
    const current = [user("u1"), persisted];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "first call text second call text and more");
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
  });

  it("keeps an earlier exchange's reply even when the new stream starts alike", () => {
    const earlier = assistant("a1", { content: "OK" });
    const current = [user("u1"), earlier, user("u2")];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "OK, let me help with that");
    expect(base?.some(m => m.id === "a1")).toBe(true);
  });

  it("returns null when another exchange's persisted reply already covers the live text", () => {
    const earlier = assistant("a1", {
      content: "Hello world, how are you today?",
    });
    const current = [user("u1"), earlier, user("u2")];
    // u2's exchange has no persisted entry; u1's reply happens to contain the head.
    expect(streamingBubbleBase(current, RUN, BUBBLE, "Hello world, how")).toBeNull();
  });

  it("does not prefix-suppress an earlier exchange that carries a canonical runId", () => {
    // N9 / 5.4E: the prefix heuristic is legacy-only. A settled canonical exchange
    // (runId present) whose reply shares a head with a repeated question's live
    // text ("continue" / "yes" / deterministic output) must NOT kill the new
    // bubble — that prefix match was the mis-kill. The runId guard at the top
    // already covers the settled-reload race for canonical data.
    const earlier = assistant("a1", {
      runId: "r-prev",
      content: "Hello world, how are you today?",
    });
    const current = [user("u1"), earlier, user("u2")];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "Hello world, how");
    expect(base).not.toBeNull();
    expect(base?.some(m => m.id === "a1")).toBe(true);
  });

  it("returns the list unchanged when the in-flight exchange has no persisted entry", () => {
    const current = [user("u1"), assistant("a1", { content: "previous reply" }), user("u2")];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "brand new stream");
    expect(base).toBe(current);
  });

  it("returns the list unchanged when live content is empty (thinking-only so far)", () => {
    const persisted = assistant("a-partial", { content: "partial text" });
    const current = [user("u1"), persisted];
    // Same-exchange persisted entry is always dropped — the bubble will fill in
    // as events arrive.
    const base = streamingBubbleBase(current, RUN, BUBBLE, "");
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
  });

  it("drops the same-exchange persisted entry even when it carries another run's id", () => {
    // Defense in depth: a runId that is NOT the active run's (e.g. a stale
    // misaligned stamp) must not shield the in-flight exchange's mid-run snapshot
    // from the dedup — the bubble replaces it either way.
    const persisted = assistant("a-partial", {
      content: "ABC",
      runId: "r-old-settled",
    });
    const current = [user("u1"), assistant("a1", { content: "earlier reply" }), user("u2"), persisted];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "ABC");
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
    expect(base?.some(m => m.id === "a1")).toBe(true);
  });

  it("drops the same-exchange snapshot that has no text yet (thinking/tools-only)", () => {
    // Mid-run the exchange may have produced only thinking + tool calls: the
    // persisted entry's `content` is empty but its segments still render, so
    // leaving it in place duplicates the live bubble's thinking/activity.
    const persisted = assistant("a-partial", {
      content: "",
      segments: [
        { id: "s1", kind: "thinking", text: "Let me think…" },
        {
          id: "s2",
          kind: "activity",
          item: {
            id: "t1",
            kind: "read",
            status: "completed",
            target: "/a.ts",
          },
        },
      ],
    });
    const current = [user("u1"), assistant("a1", { content: "earlier reply" }), user("u2"), persisted];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "");
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
    expect(base?.some(m => m.id === "a1")).toBe(true);
  });

  it("keeps a compaction divider sitting at the head of the in-flight exchange", () => {
    // A divider is a marker, not a reply snapshot — the bubble must be
    // appended AFTER it, never replace it.
    const divider = assistant("div", {
      content: "",
      segments: [{ id: "s", kind: "compaction" }],
    });
    const current = [user("u1"), divider];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "live text");
    expect(base?.some(m => m.id === "div")).toBe(true);
  });

  it("drops the durable divider row for a checkpoint the live bubble renders", () => {
    // A checkpoint that opened the exchange has no reply entry persisted yet, so
    // durable history renders it as a divider-ONLY row; the run's replay renders
    // the same checkpoint inside the bubble. Keeping both drew it twice.
    const divider = assistant("m_cp_1", {
      content: "",
      segments: [
        { id: "seg_cp_1_compaction", kind: "compaction", checkpointId: "cp_1", tokensBefore: 903_386 },
      ],
    });
    const current = [user("u1"), divider];
    const base = streamingBubbleBase(current, RUN, BUBBLE, "live text", new Set(["cp_1"]));
    expect(base?.some(m => m.id === "m_cp_1")).toBe(false);
    expect(base?.some(m => m.id === "u1")).toBe(true);
  });

  it("keeps a divider for a different checkpoint than the live bubble renders", () => {
    // An older exchange's checkpoint is not superseded by this run's replay.
    const earlier = assistant("m_cp_old", {
      content: "",
      segments: [
        { id: "seg_cp_old_compaction", kind: "compaction", checkpointId: "cp_old" },
      ],
    });
    const base = streamingBubbleBase([user("u1"), earlier], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base?.some(m => m.id === "m_cp_old")).toBe(true);
  });

  it("keeps a divider whose checkpoint neither side names", () => {
    // A running divider (or a checkpoint released from the journal) carries no
    // id — the durable row is the only copy, so it must stay.
    const divider = assistant("div", {
      content: "",
      segments: [{ id: "s", kind: "compaction", tokensBefore: 900_000 }],
    });
    const base = streamingBubbleBase([user("u1"), divider], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base?.some(m => m.id === "div")).toBe(true);
  });

  it("keeps a divider nested inside a reply that also has other content", () => {
    // Only a divider-only row is a placeholder for the live reply; a persisted
    // reply that merely contains a divider is a real snapshot (and is replaced
    // by the bubble through the same-turn rule, not by checkpoint identity).
    const reply = assistant("a-partial", {
      content: "reply so far",
      segments: [{ id: "seg_cp_1_compaction", kind: "compaction", checkpointId: "cp_1" }],
    });
    const base = streamingBubbleBase([user("u1"), reply], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
  });

  it("drops the exchange snapshot even when a compaction divider trails it", () => {
    // A mid-turn compaction signal appended as its own row at the very end must
    // not hide the reply snapshot in front of it: the live bubble owns the
    // reply, and keeping the snapshot next to it duplicates the answer.
    const snapshot = assistant("a-partial", { content: "so far", inFlightRunId: RUN });
    const divider = assistant("compaction_cp_1", {
      content: "",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_1", tokensBefore: 213_018, tokensAfter: 124_246 }],
    });
    const base = streamingBubbleBase([user("u1"), snapshot, divider], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base?.some(m => m.id === "a-partial")).toBe(false);
    expect(base?.some(m => m.id === "compaction_cp_1")).toBe(false);
  });

  it("keeps an unrelated trailing divider while dropping the reply snapshot behind it", () => {
    const snapshot = assistant("a-partial", { content: "so far" });
    const divider = assistant("compaction_old", {
      content: "",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_old" }],
    });
    const base = streamingBubbleBase([user("u1"), snapshot, divider], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base?.map(m => m.id)).toEqual(["u1", "compaction_old"]);
  });

  it("ignores a compaction divider that wrongly carried the active run id", () => {
    const divider = assistant("compaction_cp_1", {
      content: "",
      runId: RUN,
      status: "streaming",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_1" }],
    });
    const base = streamingBubbleBase([user("u1"), divider], RUN, BUBBLE, "live", new Set(["cp_1"]));
    expect(base).not.toBeNull();
    expect(base?.some(m => m.id === "compaction_cp_1")).toBe(false);
  });
});

describe("mergeStreamingPreview", () => {
  it("replaces a persisted mid-run snapshot when switching back to an active thread", () => {
    const previous = assistant("a1", {
      content: "earlier reply",
      runId: "r-old",
    });
    const partial = assistant("a-partial", {
      content: "好的，根据李白《静夜思》诗意来创作——",
    });
    const preview = assistant("stream_r1", {
      content: "好的，根据李白《静夜思》诗意来创作——",
      runId: "r1",
      status: "streaming",
    });

    const result = mergeStreamingPreview([user("u1"), previous, user("u2"), partial], preview);

    expect(result.map(message => message.id)).toEqual(["u1", "a1", "u2", "stream_r1"]);
    expect(
      result.filter(message => message.role === "assistant" && message.content === preview.content),
    ).toHaveLength(1);
  });

  it("does not resurrect a preview after the run's persisted reply has settled", () => {
    const settled = assistant("a2", { content: "done", runId: "r1" });
    const preview = assistant("stream_r1", {
      content: "done",
      runId: "r1",
      status: "streaming",
    });

    const current = [user("u1"), settled];
    expect(mergeStreamingPreview(current, preview)).toBe(current);
  });

  it("draws a checkpoint carried by both the durable row and the live reply exactly once", () => {
    // End-to-end shape of the residue: a pre-turn/mid-turn checkpoint commits
    // before any reply entry of that exchange is persisted, so history has a
    // divider-only row while the run's replay already renders the checkpoint.
    const divider = assistant("m_cp_1", {
      content: "",
      segments: [
        { id: "seg_cp_1_compaction", kind: "compaction", checkpointId: "cp_1", tokensBefore: 903_386 },
      ],
    });
    const preview = assistant("stream_r1", {
      content: "",
      runId: "r1",
      status: "streaming",
      segments: [
        { id: "cp_1", kind: "compaction", checkpointId: "cp_1", tokensBefore: 903_386, status: "completed" },
      ],
    });

    const result = mergeStreamingPreview([user("u1"), divider], preview);

    expect(result.map(message => message.id)).toEqual(["u1", "stream_r1"]);
    expect(
      result.flatMap(message => message.segments ?? []).filter(segment => segment.kind === "compaction"),
    ).toHaveLength(1);
  });

  it("recovers a reply frozen behind a mid-turn compaction divider", () => {
    // Reproduces the reported frozen frame: a mid-turn divider appended at the
    // end was wrongly marked streaming with the active run id, leaving the real
    // reply `complete` (folded) and making the live-bubble guard reject every
    // tick because the divider carried the run id. The next live preview must
    // replace the snapshot and divider with the streaming reply.
    const snapshot = assistant("a1", { content: "so far", inFlightRunId: "r1", status: "complete" });
    const divider = assistant("compaction_cp_1", {
      content: "",
      runId: "r1",
      status: "streaming",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_1" }],
    });
    const preview = assistant("stream_r1", {
      content: "live text",
      runId: "r1",
      status: "streaming",
    });

    const result = mergeStreamingPreview([user("u1"), snapshot, divider], preview);

    expect(result.map(message => message.id)).toEqual(["u1", "compaction_cp_1", "stream_r1"]);
    expect(result[2]).toMatchObject({ status: "streaming", runId: "r1", content: "live text" });
  });
});

describe("legacy run rows and malformed timestamps", () => {
  // One fixture closes several fallbacks at once: a row written by an older build
  // that recorded a start time but neither an end time nor an error message. Every
  // fixture elsewhere in this spec supplies a complete run, so these arms had never
  // run - `run.endedAt ?? run.updatedAt ?? run.startedAt` never reached its third
  // operand, `runEndedIso`'s `typeof ms === "number"` never saw a non-number, and
  // the failure bubble's `errorMessage ?? ""` never had an empty error.
  function legacyRun(id: string): StoredRun {
    return {
      id,
      threadId: "t1",
      status: "failed",
      createdAt: 1_000,
      startedAt: 1_000,
      endedAt: null,
      updatedAt: null,
      errorMessage: null,
    } as unknown as StoredRun;
  }

  it("rebuilds a failure bubble from a run with no end time and no error text", () => {
    // The user turn inside the run's window is the trust evidence the guard needs
    // (and is also the "first run failed before any reply was saved" shape); there
    // is no assistant reply, so the run counts as an orphan and gets a bubble.
    const user: AgentMessage = {
      id: "u1",
      role: "user",
      content: "prompt",
      createdAt: "1970-01-01T00:00:01.000Z",
    } as unknown as AgentMessage;

    const result = recoverFailedRuns([user], [legacyRun("r-legacy")]);

    expect(result).toHaveLength(2);
    const bubble = result.find(message => message.runId === "r-legacy")!;
    expect(bubble.status).toBe("failed");
    expect(bubble.content).toBe("");
    // `errorMessage ?? ""` yields an empty message, so the title/notice are the
    // library's neutral wording rather than a literal "undefined".
    expect(bubble.terminationTitle).not.toContain("undefined");
    expect(bubble.terminationNotice).not.toContain("undefined");
    // `runEndedIso(run) ?? new Date().toISOString()`: with no end time the bubble is
    // stamped now rather than left without a sortable createdAt.
    expect(Number.isFinite(Date.parse(bubble.createdAt))).toBe(true);
    expect(Date.parse(bubble.createdAt)).toBeGreaterThan(1_000);
  });

  it("windows a legacy run from its start time when it recorded no end", () => {
    // `runWindow` needs a numeric `startedAt` and derives `end` through its own
    // chain, so a row with only a start time still produces a usable window.
    const result = applyRunMetadata(
      [message("a1", { createdAt: "1970-01-01T00:00:01.000Z" })],
      [legacyRun("r-legacy")],
    );

    expect(result[0]!.runId).toBe("r-legacy");
    expect(result[0]!.status).toBe("failed");
  });

  it("skips a message whose createdAt cannot be parsed", () => {
    // boundary: `Date.parse` yields NaN for a malformed stamp, and `Number.isFinite`
    // is what keeps NaN out of the per-role timestamp lists - a NaN in there would
    // poison every window comparison (`NaN >= x` is false for every run). Both the
    // USER branch and the assistant branch collect timestamps, so each needs its own
    // malformed row: a user entry is the only exchange in a session whose first run
    // failed, so its branch matters independently.
    const result = applyRunMetadata(
      [
        user("u-bad", { createdAt: "not a date" }),
        assistant("a-bad", { createdAt: "also not a date" }),
        user("u-ok", { createdAt: "1970-01-01T00:00:01.000Z" }),
        assistant("a-ok", { createdAt: "1970-01-01T00:00:02.000Z" }),
      ],
      [run("r-legacy", { status: "failed", startedAt: 1_000, createdAt: 1_000 })],
    );

    // Neither malformed row is stamped, and neither poisons the window: the two
    // well-formed rows inside the window are the ones the run lands on.
    expect(result[0]!.runId).toBeUndefined();
    expect(result[1]!.runId).toBeUndefined();
    expect(result[3]!.runId).toBe("r-legacy");
  });

  it("keeps a persisted row's own status and falls back to complete", () => {
    // boundary: `run.status === "failed" ? "failed" : (message.status ?? "complete")`.
    // A non-failed run stamping a row that was persisted WITHOUT a status (an older
    // transcript) must render it as a finished reply rather than an unknown state,
    // and a row that carries its own status keeps it.
    const result = applyRunMetadata(
      [
        user("u1", { createdAt: "1970-01-01T00:00:01.000Z" }),
        assistant("a1", { createdAt: "1970-01-01T00:00:02.000Z", status: undefined }),
      ],
      [run("r-ok", { status: "completed", startedAt: 1_000, createdAt: 1_000, endedAt: 3_000 })],
    );

    expect(result[1]!.runId).toBe("r-ok");
    expect(result[1]!.status).toBe("complete");
  });
});

describe("ensureLiveReply", () => {
  it("marks the in-flight snapshot as the streaming reply it is", () => {
    // A reload during a run surfaces the assistant entry the agent saved after
    // its last model call: complete, no elapsed time, no stop button. The run is
    // still executing, so that row has to read as streaming again.
    const snapshot = assistant("a1", {
      content: "so far",
      segments: [{ id: "s1", kind: "text", text: "so far", status: "complete" } as never],
    });
    const result = ensureLiveReply([user("u1"), snapshot], "r1", 5_000);

    expect(result).toHaveLength(2);
    expect(result[1]).toMatchObject({
      id: "a1",
      role: "assistant",
      status: "streaming",
      runId: "r1",
      runStartedAt: 5_000,
      createdAt: new Date(5_000).toISOString(),
      content: "so far",
    });
    // The work already on screen stays: re-marking must not look like a reset.
    expect(result[1]!.segments).toEqual(snapshot.segments);
  });

  it("leaves an already-streaming reply alone, identity included", () => {
    const live = assistant("stream_r1", { runId: "r1", status: "streaming" });
    const messages = [user("u1"), live];
    expect(ensureLiveReply(messages, "r1", 1_000)).toBe(messages);
  });

  it("never resurrects a settled reply from an earlier exchange", () => {
    const settled = assistant("a1", { runId: "r0" });
    const messages = [user("u1"), settled, user("u2")];
    const result = ensureLiveReply(messages, "r1", 1_000);

    expect(result[1]).toBe(settled);
    // With nothing of this run in the transcript, the bubble it would have
    // opened with is appended instead of touching the older answer.
    expect(result[3]).toMatchObject({ id: "stream_r1", status: "streaming", runId: "r1" });
  });

  it("never hands the running timer to the previous answer when this run's prompt is not loaded yet", () => {
    // Reported from the phone: send a prompt from the mobile client while the
    // desktop shows the same conversation, and the previous exchange's reply
    // wears the new run's elapsed time and token count ("1s · 35 tokens" over an
    // answer that had already ended) with the new prompt drawn below it.
    // What makes the array look like this is a reload taken the instant the run
    // started, before the agent published the user entry: the trailing reply is
    // AFTER the last user message, but it belongs to run `r0`.
    const settled = assistant("a1", { runId: "r0", durationMs: 2_253, outputTokens: 35 });
    const previousPrompt = user("u1", { runId: "r0" });

    const result = ensureLiveReply([previousPrompt, settled], "r1", 1_000);

    // The answer to the previous prompt is not this run's reply: it keeps its
    // completion state, its owner and its own stats.
    expect(result[1]).toBe(settled);
    expect(result[1]).toMatchObject({ status: "complete", runId: "r0", durationMs: 2_253 });
    // …and this run gets the bubble it would have opened with instead.
    expect(result[2]).toMatchObject({
      id: "stream_r1",
      status: "streaming",
      runId: "r1",
      runStartedAt: 1_000,
      content: "",
    });
  });

  it("adopts the snapshot whose withheld stamp still names this run", () => {
    // `applyRunMetadata` hides an in-flight run's id from the live-bubble guards
    // and keeps it in `inFlightRunId`: that snapshot IS this run's reply.
    const snapshot = assistant("a1", { inFlightRunId: "r1", content: "streamed so far" });

    const result = ensureLiveReply([user("u1"), snapshot], "r1", 1_000);

    expect(result).toHaveLength(2);
    expect(result[1]).toMatchObject({ id: "a1", status: "streaming", runId: "r1" });
  });

  it("opens an empty streaming bubble when no entry has landed yet", () => {
    const result = ensureLiveReply([user("u1")], "r1", null);

    expect(result).toHaveLength(2);
    expect(result[1]).toMatchObject({
      id: "stream_r1",
      status: "streaming",
      thinkingActive: true,
      content: "",
      runId: "r1",
    });
  });

  it("keeps the snapshot's timestamp when the run row carries no start", () => {
    const snapshot = assistant("a1", { createdAt: "2026-01-01T00:00:07.000Z" });
    const result = ensureLiveReply([user("u1"), snapshot], "r1", null);
    expect(result[1]!.createdAt).toBe("2026-01-01T00:00:07.000Z");
  });

  it("drops a settle-time verdict that cannot stand on a reply still being written", () => {
    const snapshot = assistant("a1", {
      status: "failed",
      stopped: true,
      terminationNotice: "stopped",
      terminationTitle: "stopped",
    });
    const result = ensureLiveReply([user("u1"), snapshot], "r1", 1_000);

    expect(result[1]).toMatchObject({ status: "streaming", stopped: false });
    expect(result[1]!.terminationNotice).toBeUndefined();
    expect(result[1]!.terminationTitle).toBeUndefined();
  });

  it("re-marks the reply snapshot, not a trailing compaction divider, as streaming", () => {
    // A compaction signal arriving as its own trailing row used to capture
    // `lastAssistantIdx`: the divider was marked streaming (it still rendered as
    // a divider) while the real reply stayed `complete`, folding the reply as a
    // settled answer mid-run with no generating dot or stop button.
    const snapshot = assistant("a1", { inFlightRunId: "r1", content: "so far" });
    const divider = assistant("compaction_cp_1", {
      content: "",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_1" }],
    });
    const result = ensureLiveReply([user("u1"), snapshot, divider], "r1", 5_000);

    expect(result).toHaveLength(3);
    expect(result[1]).toMatchObject({ id: "a1", status: "streaming", runId: "r1" });
    expect(result[2]).toBe(divider);
    expect(result[2]!.status).toBe("complete");
  });

  it("opens a live bubble instead of marking a lone compaction divider streaming", () => {
    const divider = assistant("compaction_cp_1", {
      content: "",
      segments: [{ id: "s", kind: "compaction", checkpointId: "cp_1" }],
    });
    const result = ensureLiveReply([user("u1"), divider], "r1", 5_000);

    expect(result.map(message => message.id)).toEqual(["u1", "compaction_cp_1", "stream_r1"]);
    expect(result[1]!.status).toBe("complete");
    expect(result[2]).toMatchObject({ status: "streaming", runId: "r1" });
  });
});
