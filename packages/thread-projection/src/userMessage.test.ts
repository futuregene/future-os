import { describe, expect, it } from "vitest";
import { upsertUserMessage, userMessageFromEvent } from "./userMessage";
import { entriesToMessages } from "./projection";
import type { AgentMessage } from "./model";

function user(id: string, runId?: string): AgentMessage {
  return { authorKey: "author.you", content: id, createdAt: "2026-01-01T00:00:00.000Z", id, role: "user", runId };
}

function assistant(id: string, runId?: string): AgentMessage {
  return { authorKey: "author.researchCopilot", content: id, createdAt: "2026-01-01T00:00:00.000Z", id, role: "assistant", runId };
}

describe("userMessageFromEvent", () => {
  it.each<[Record<string, unknown>]>([
    [{}],
    [{ entry_id: "e1" }],
    [{ run_id: "r1" }],
    [{ entry_id: "", run_id: "r1" }],
    [{ entry_id: "e1", run_id: "" }],
    [{ entry_id: 1, run_id: "r1" }],
  ])("rejects %j", (payload) => {
    expect(userMessageFromEvent(payload)).toBeNull();
  });

  it("builds a user message carrying the persisted identity", () => {
    const message = userMessageFromEvent({
      attachments: [{ kind: "image", name: "shot.png", path: "/tmp/shot.png", thumbnail: "/tmp/t.png" }],
      created_at_ms: 1_700_000_000_000,
      entry_id: "e1",
      run_id: "r1",
      text: "hello",
    });
    expect(message).toMatchObject({
      attachments: [{ kind: "image", name: "shot.png", path: "/tmp/shot.png", thumbnail: "/tmp/t.png" }],
      content: "hello",
      createdAt: new Date(1_700_000_000_000).toISOString(),
      id: "m_e1",
      role: "user",
      runId: "r1",
      sourceEntryId: "e1",
    });
  });

  it("falls back for a missing timestamp, non-string text and non-array attachments", () => {
    const message = userMessageFromEvent({
      attachments: "nope",
      created_at_ms: "yesterday",
      entry_id: "e2",
      run_id: "r2",
      text: 42,
    });
    expect(message).toMatchObject({ content: "", id: "m_e2", role: "user" });
    expect(message?.attachments).toBeUndefined();
    expect(Number.isNaN(Date.parse(message!.createdAt))).toBe(false);
  });
});

describe("upsertUserMessage", () => {
  it("replaces the message with the same id, keeping the original id", () => {
    const before = [user("m_1"), assistant("m_2")];
    const after = upsertUserMessage(before, { ...user("m_1"), content: "edited" });
    expect(after).toHaveLength(2);
    expect(after[0]).toMatchObject({ content: "edited", id: "m_1" });
    expect(after[1]).toBe(before[1]);
  });

  it("matches an existing user message by shared run id", () => {
    const before = [user("m_1", "r1")];
    const after = upsertUserMessage(before, user("m_optimistic", "r1"));
    expect(after).toHaveLength(1);
    expect(after[0]).toMatchObject({ id: "m_1" });
  });

  it("inserts a new user message before the matching assistant turn", () => {
    const before = [assistant("a1", "r1")];
    const after = upsertUserMessage(before, user("u1", "r1"));
    expect(after.map((message) => message.id)).toEqual(["u1", "a1"]);
  });

  /**
   * A reply reloaded mid-run still owns its prompt.
   *
   * `applyRunMetadata` withholds an in-flight reply's `runId` (so the live bubble
   * keeps growing) and keeps the identity in `inFlightRunId`. Reported from the
   * desktop: ask, queue a second prompt while the first is only thinking, and the
   * question rendered *below* the reply it produced — the pairing below is what
   * that array looked like, and matching only on `runId` appended it.
   */
  it("places the prompt above a reply whose stamp is withheld while it runs", () => {
    const inFlight: AgentMessage = { ...assistant("a1"), inFlightRunId: "r1" };
    const after = upsertUserMessage([inFlight], user("u1", "r1"));
    expect(after.map((message) => message.id)).toEqual(["u1", "a1"]);
  });

  it("appends a new user message when no turn matches", () => {
    const before = [assistant("a1", "r1")];
    expect(upsertUserMessage(before, user("u2", "r2")).map((message) => message.id)).toEqual(["a1", "u2"]);
    expect(upsertUserMessage(before, user("u3")).map((message) => message.id)).toEqual(["a1", "u3"]);
    expect(upsertUserMessage([], user("u1")).map((message) => message.id)).toEqual(["u1"]);
  });

  it("does not merge with a non-user message that shares the id", () => {
    const before = [assistant("same")];
    expect(upsertUserMessage(before, user("same")).map((message) => message.id)).toEqual(["same", "same"]);
  });

  /**
   * A prompt is never wedged between two halves of its own answer.
   *
   * Measured on the desktop: a reload during the run projects the agent's
   * mid-run snapshot as a settled-looking reply with no run of its own, and the
   * live bubble for that run is appended beside it. Placing the prompt before the
   * live bubble then put it *between* the two — "7s reply" / question / "2s
   * reply" — while the journal (and a full reload of it) had the pair right.
   * The stale fragment is the reply above the matched one with nothing but
   * replies in between, so it goes with the insertion.
   */
  it("places the prompt above a reply that was drawn twice for one turn", () => {
    const fragment = { ...assistant("stale-partial"), status: "complete" as const };
    const live = assistant("stream_r1", "r1");
    const after = upsertUserMessage([fragment, live], user("u1", "r1"));
    expect(after.map((message) => message.id)).toEqual(["u1", "stream_r1"]);
  });

  /** An older exchange's reply is left alone: only the contiguous run moves. */
  it("keeps an earlier exchange when the turn's reply is doubled", () => {
    const older = assistant("a0", "r0");
    const fragment = assistant("stale-partial");
    const live = assistant("stream_r1", "r1");
    const after = upsertUserMessage([user("u0", "r0"), older, fragment, live], user("u1", "r1"));
    expect(after.map((message) => message.id)).toEqual(["u0", "a0", "u1", "stream_r1"]);
  });
});

describe("persistent automatic rounds", () => {
  it("carries the round number from a live event", () => {
    const message = userMessageFromEvent({
      entry_id: "e9",
      persistent_auto_round: 3,
      run_id: "r9",
      text: "<persistent_round>…",
    });
    expect(message).toMatchObject({ persistentAutoRound: 3, role: "user" });
  });

  it("projects the round from a persisted entry's metadata", () => {
    const [message] = entriesToMessages([{
      blocks: [{ kind: "text", text: "<persistent_round>…" }],
      createdAtMs: 1_700_000_000_000,
      id: "e9",
      kind: "user",
      metadata: { persistentAutoRound: 4 },
      role: "user",
    }]);
    expect(message).toMatchObject({ persistentAutoRound: 4, role: "user" });
    // A plain human prompt carries no round marker.
    const [plain] = entriesToMessages([{
      blocks: [{ kind: "text", text: "hi" }],
      createdAtMs: 1_700_000_000_000,
      id: "e10",
      kind: "user",
      role: "user",
    }]);
    expect(plain?.persistentAutoRound).toBeUndefined();
  });
});

describe("persistent automatic rounds — legacy entries", () => {
  it("derives the round from an entry written before the metadata marker existed", () => {
    const [message] = entriesToMessages([{
      blocks: [{
        kind: "text",
        text: "<persistent_round>\nPersistent Mode is active for this session. Objective: fix it\nRound 5/8; progress:\n(1/10)\n</persistent_round>",
      }],
      createdAtMs: 1_700_000_000_000,
      id: "e11",
      kind: "user",
      role: "user",
    }]);
    expect(message).toMatchObject({ persistentAutoRound: 5, role: "user" });
  });

  it("leaves a human prompt that mentions the envelope alone", () => {
    const [message] = entriesToMessages([{
      blocks: [{ kind: "text", text: "why does <persistent_round> appear in my chat?" }],
      createdAtMs: 1_700_000_000_000,
      id: "e12",
      kind: "user",
      role: "user",
    }]);
    expect(message?.persistentAutoRound).toBeUndefined();
  });
});

describe("persistent automatic rounds — live events from an older agent", () => {
  it("derives the round from the prompt text when no marker rides the event", () => {
    const message = userMessageFromEvent({
      entry_id: "e13",
      run_id: "r13",
      text: "<persistent_round>\nPersistent Mode is active for this session. Objective: x\nRound 2/8; progress:\n(none yet)\n</persistent_round>",
    });
    expect(message).toMatchObject({ persistentAutoRound: 2, role: "user" });
  });
});
