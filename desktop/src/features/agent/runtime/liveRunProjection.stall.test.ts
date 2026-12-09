import type { AgentMessage } from "@future-os/thread-projection";
import type { StoredRunEvent } from "../../../integrations/storage/threadStore";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PREVIEW_STALL_AFTER_MS, resetRunProjection, updatePendingMessageFromRunEvents, upsertStreamingPreview } from "./liveRunProjection";

const listRunEventsSince = vi.fn();

vi.mock("../../../integrations/storage/threadStore", () => ({
  listRunEventsSince: (...args: unknown[]) => listRunEventsSince(...args),
}));

vi.mock("../../../lib/futureEvents", () => ({ emitFutureEvent: vi.fn() }));

/**
 * The preview's *silence*, and its bounds.
 *
 * Three separate promises live beside the projection itself: a reply that stops
 * growing says why after a while (and never before), a run that gave up is not
 * asked again but is also not re-announced on every tick, and the two ledgers
 * that remember all this stay bounded however many runs a long session touches.
 * None of the three is reachable from a single happy-path tick, which is why they
 * are here rather than in the repair file.
 */

function events(runId: string, list: Array<[string, Record<string, unknown>]>, offset = 0): StoredRunEvent[] {
  return list.map(([eventType, payload], index) => ({
    id: `${runId}_e${offset + index}`,
    runId,
    eventType,
    payload: JSON.stringify(payload),
    sequence: offset + index,
    createdAt: offset + index,
  }));
}

/** A journal whose first chunk starts mid-body: every projection of it refuses. */
function unrepairableLog(runId: string) {
  return () => events(runId, [[
    "text_chunk",
    { text: "orphan", content_key: "body", content_offset: 64, content_bytes: 6 },
  ]]);
}

function collect(initial: AgentMessage[] = []) {
  let state = initial;
  const setMessages = vi.fn((action: unknown) => {
    state = typeof action === "function" ? (action as (previous: AgentMessage[]) => AgentMessage[])(state) : action as AgentMessage[];
  });
  return { setMessages, state: () => state };
}

/**
 * A waiting optimistic bubble, the row a send opens with.
 *
 * It carries the run id, as the real one does (`sendPipeline` patches it in as
 * soon as the Agent answers with a run): that stamp is what lets a note about the
 * run land on this row and not on some other reply.
 */
function pendingReply(runId: string, id = "pending_1"): AgentMessage {
  return {
    authorKey: "author.agent",
    content: "",
    createdAt: new Date(0).toISOString(),
    id,
    role: "assistant",
    runId,
    segments: [],
    status: "streaming",
  };
}

let clock = 1_000_000;

beforeEach(() => {
  listRunEventsSince.mockReset();
  clock = 1_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => clock);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("a preview that stopped updating", () => {
  /**
   * The note is a *sustained* failure, not one bad tick: a single read that lost
   * its race with a thread switch recovers on the next tick and must stay silent,
   * or every reload would flash "sync paused". Past the window the reply carries
   * the reason the repairs ended — the projection's own refusal, not a generic
   * "something failed".
   */
  it("says why only after the silence has lasted the whole window", async () => {
    const runId = "run-stall-window";
    resetRunProjection(runId);
    listRunEventsSince.mockImplementation(async () => unrepairableLog(runId)());
    const { setMessages, state } = collect();

    await upsertStreamingPreview(runId, 1000, setMessages);
    // First failure: the reply is marked running, and says nothing yet.
    expect(state()[0]?.previewStalled).toBeUndefined();

    clock += PREVIEW_STALL_AFTER_MS - 1;
    await upsertStreamingPreview(runId, 1000, setMessages);
    expect(state()[0]?.previewStalled).toBeUndefined();

    clock += 1;
    await upsertStreamingPreview(runId, 1000, setMessages);
    const stalled = state()[0]?.previewStalled;
    expect(stalled).toBeDefined();
    // Which stage failed, how many ticks it has been, and since when — the three
    // things a reader (and a bug report) needs.
    expect(stalled).toMatchObject({ attempts: 3, stage: "projection", since: 1_000_000 });
    expect(stalled?.reason).toContain("content");
  });

  /**
   * A tick whose owner has already let go writes nothing at all — not even the
   * note. The conversation was switched away from, so the reply it would have
   * marked is not on screen any more, and marking it would be a state update into
   * a view that has moved on.
   *
   * The failure arrives through the throwing arm here (a read that cannot
   * answer), which is the arm that both marks the reply and records the streak.
   */
  it("writes nothing on a tick that no longer applies", async () => {
    const runId = "run-stall-stale-owner";
    resetRunProjection(runId);
    listRunEventsSince.mockRejectedValue(new Error("database is locked"));
    const { setMessages } = collect();

    await upsertStreamingPreview(runId, 1000, setMessages, () => false);
    clock += PREVIEW_STALL_AFTER_MS;
    await upsertStreamingPreview(runId, 1000, setMessages, () => false);
    expect(setMessages).not.toHaveBeenCalled();

    // The skipped ticks were still counted, so the first tick that applies says
    // why immediately instead of starting the window over.
    await upsertStreamingPreview(runId, 1000, setMessages);
    expect(setMessages).toHaveBeenCalledTimes(1);
  });

  /**
   * The send path's bubble gets the same note through its own writer: a read that
   * cannot answer at all is reported as a *read* failure, and the row the reader
   * is looking at (the optimistic one) is the row that carries it.
   */
  it("puts a read failure on the optimistic bubble after the window", async () => {
    const runId = "run-stall-read";
    resetRunProjection(runId);
    listRunEventsSince.mockRejectedValue(new Error("database is locked"));
    const { setMessages, state } = collect([pendingReply(runId)]);

    await updatePendingMessageFromRunEvents(runId, "pending_1", setMessages);
    expect(state()[0]?.previewStalled).toBeUndefined();

    clock += PREVIEW_STALL_AFTER_MS;
    await updatePendingMessageFromRunEvents(runId, "pending_1", setMessages);

    expect(state()[0]?.previewStalled).toMatchObject({ attempts: 2, stage: "read" });
    expect(state()[0]?.previewStalled?.reason).toBe("database is locked");
    // The row is still the send's own bubble, still running: the note explains a
    // pause, it does not end the reply.
    expect(state()).toHaveLength(1);
    expect(state()[0]).toMatchObject({ id: "pending_1", status: "streaming" });
  });

  /**
   * The send path's own "gave up" arm: a run whose durable log already refused a
   * rebuild is not read again, so this writer has to reach the same verdict from
   * the recorded reason. Otherwise the optimistic bubble would be the one row in
   * the app that silently stops growing and never says why.
   */
  it("puts the recorded give-up reason on the optimistic bubble", async () => {
    const runId = "run-stall-gave-up";
    resetRunProjection(runId);
    listRunEventsSince.mockImplementation(async () => unrepairableLog(runId)());
    const { setMessages, state } = collect([pendingReply(runId)]);

    // Two ticks of the upsert writer are what make the repairs give up (the
    // rebuild refuses the same payload as the first projection).
    await upsertStreamingPreview(runId, 1000, setMessages);
    await upsertStreamingPreview(runId, 1000, setMessages);
    const readsAfterGivingUp = listRunEventsSince.mock.calls.length;

    clock += PREVIEW_STALL_AFTER_MS;
    await updatePendingMessageFromRunEvents(runId, "pending_1", setMessages);

    // Not read again — the verdict is what stops the rereading — and the row now
    // carries the reason the projection ended.
    expect(listRunEventsSince.mock.calls.length).toBe(readsAfterGivingUp);
    expect(state()[0]?.previewStalled).toMatchObject({ stage: "projection" });
    expect(state()[0]?.previewStalled?.reason).toContain("content");
    expect(state()[0]).toMatchObject({ id: "pending_1", status: "streaming" });
  });

  /** A stale send tick writes nothing, for the same reason as the upsert path. */
  it("writes nothing on a send tick that no longer applies", async () => {
    const runId = "run-stall-read-stale";
    resetRunProjection(runId);
    listRunEventsSince.mockRejectedValue(new Error("database is locked"));
    const { setMessages } = collect([pendingReply(runId)]);

    await updatePendingMessageFromRunEvents(runId, "pending_1", setMessages, () => false);

    expect(setMessages).not.toHaveBeenCalled();
  });
});

describe("the preview ledgers' bounds", () => {
  /**
   * A run the Agent does not know stops being read for good, and that verdict is
   * kept for at most 64 runs: a session that opens and abandons hundreds of
   * conversations must not accumulate a verdict per run id for the life of the
   * window.
   *
   * Asserted through behaviour rather than the map: the run that was evicted is
   * read again (one fresh tick), while the newest one — the one still on screen —
   * is not.
   */
  it("forgets the oldest unseen-run verdict once 64 are held", async () => {
    const seen: string[] = [];
    listRunEventsSince.mockImplementation(async (runId: string) => {
      seen.push(runId);
      throw new Error(`run ${runId} is not known by this session`);
    });
    const { setMessages } = collect();

    for (let index = 0; index < 65; index++) {
      const runId = `run-unknown-${index}`;
      resetRunProjection(runId);
      await upsertStreamingPreview(runId, 1000, setMessages);
    }

    // Every run was read once on the tick that gave up on it.
    expect(seen).toHaveLength(65);

    // The oldest verdict was evicted, so that run is asked again; the newest is
    // still refused without a read.
    seen.length = 0;
    await upsertStreamingPreview("run-unknown-0", 1000, setMessages);
    await upsertStreamingPreview("run-unknown-64", 1000, setMessages);
    expect(seen).toEqual(["run-unknown-0"]);
  });

  /**
   * The failure-streak ledger is bounded the same way, and evicting a streak is
   * what makes a run start counting again instead of inheriting a `since` from a
   * failure an hour ago — which would put the note on screen on its very first
   * tick back.
   */
  it("forgets the oldest failure streak once 64 are held", async () => {
    listRunEventsSince.mockRejectedValue(new Error("database is locked"));
    const { setMessages, state } = collect();

    for (let index = 0; index < 65; index++) {
      const runId = `run-streak-${index}`;
      resetRunProjection(runId);
      await upsertStreamingPreview(runId, 1000, setMessages);
    }

    // The first run's streak was pushed out, so its next failure starts a new
    // window: no note, even though the clock moved well past the old one.
    clock += PREVIEW_STALL_AFTER_MS * 2;
    const fresh = collect();
    await upsertStreamingPreview("run-streak-0", 1000, fresh.setMessages);
    expect(fresh.state()[0]?.previewStalled).toBeUndefined();
    // …while the run whose streak survived says why immediately.
    const kept = collect();
    await upsertStreamingPreview("run-streak-64", 1000, kept.setMessages);
    expect(kept.state()[0]?.previewStalled).toMatchObject({ stage: "read" });
    expect(state().length).toBeGreaterThanOrEqual(0);
  });
});
