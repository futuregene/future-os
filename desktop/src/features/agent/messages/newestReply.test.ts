import type { AgentMessage } from "@future-os/thread-projection";
import { describe, expect, it } from "vitest";
import { isCompletedWithoutReply } from "../agentMessageFormatters";
import { isReplyRow, newestReplyIndex } from "./newestReply";

function user(id: string): AgentMessage {
  return { id, role: "user", content: id, status: "complete" } as AgentMessage;
}

function reply(id: string, extra: Partial<AgentMessage> = {}): AgentMessage {
  return { id, role: "assistant", content: id, status: "complete", ...extra } as AgentMessage;
}

/** A standalone compaction: an assistant row whose body is one divider segment. */
function divider(id: string): AgentMessage {
  return {
    id,
    role: "assistant",
    content: "",
    status: "complete",
    segments: [{ id: `${id}-segment`, kind: "compaction", status: "completed" }],
  } as unknown as AgentMessage;
}

/** A run that settled without writing anything — no prose, no slices, no tools. */
function emptyShell(id: string, extra: Partial<AgentMessage> = {}): AgentMessage {
  return { id, role: "assistant", content: "", status: "complete", ...extra } as AgentMessage;
}

describe("isReplyRow", () => {
  it("accepts a reply with prose", () => {
    expect(isReplyRow(reply("a1"))).toBe(true);
  });

  it("rejects rows that are not replies at all", () => {
    expect(isReplyRow(user("u1"))).toBe(false);
    expect(isReplyRow(divider("d1"))).toBe(false);
    expect(isReplyRow(emptyShell("e1"))).toBe(false);
    // A truncated stream that wrote nothing is drawn as the same status line.
    expect(isReplyRow(emptyShell("e1", { truncated: true }))).toBe(false);
    // The rule is the property's, verbatim: `isCompletedWithoutReply` decides.
    expect(isCompletedWithoutReply(emptyShell("e1", { truncated: true }))).toBe(true);
  });

  it("counts a reply still streaming — its closing question has not arrived yet", () => {
    expect(isReplyRow(emptyShell("a2", { status: "streaming" }))).toBe(true);
  });

  it("counts a reply-less run that ended in a verdict, because the reader can see it", () => {
    // A failure and a stop both draw a status divider with a way back in; that
    // row is the newest turn, not a hole under it.
    expect(isReplyRow(emptyShell("a2", { status: "failed" }))).toBe(true);
    expect(isReplyRow(emptyShell("a2", { stopped: true }))).toBe(true);
  });

  it("counts a reply that only ran tools", () => {
    const toolsOnly = { ...emptyShell("a2"), activityItems: [{ id: "t1", kind: "write", status: "completed" }] } as AgentMessage;
    expect(isReplyRow(toolsOnly)).toBe(true);
  });
});

describe("newestReplyIndex", () => {
  it("finds the trailing reply", () => {
    expect(newestReplyIndex([user("u1"), reply("a1")])).toBe(1);
  });

  it("skips a compaction divider under the reply", () => {
    expect(newestReplyIndex([user("u1"), reply("a1"), divider("d1")])).toBe(1);
  });

  it("skips a reply-less shell under the reply", () => {
    expect(newestReplyIndex([user("u1"), reply("a1"), emptyShell("e1")])).toBe(1);
  });

  it("stops at a prompt instead of skipping it", () => {
    // The reader asked something new: the card above was answered by asking.
    expect(newestReplyIndex([user("u1"), reply("a1"), user("u2")])).toBe(-1);
    expect(newestReplyIndex([user("u1"), reply("a1"), divider("d1"), user("u2")])).toBe(-1);
  });

  it("returns -1 when the thread holds no reply", () => {
    expect(newestReplyIndex([])).toBe(-1);
    expect(newestReplyIndex([user("u1")])).toBe(-1);
    expect(newestReplyIndex([user("u1"), divider("d1")])).toBe(-1);
  });

  it("reaches past several dead rows to the reply that closed the turn", () => {
    expect(newestReplyIndex([user("u1"), reply("a1"), divider("d1"), emptyShell("e1"), divider("d2")])).toBe(1);
  });

  it("prefers the newest reply when an older turn also has one", () => {
    expect(newestReplyIndex([user("u1"), reply("a1"), divider("d1"), user("u2"), reply("a2"), divider("d2")])).toBe(4);
  });

  it("walks over a hole in the list instead of reading it as a turn", () => {
    // The projection can hand over a sparse array — a row whose owner stream was
    // replaced, keyed by index — and `undefined` is not a prompt: it must be
    // stepped over, not read as "the reader asked something new" and not as
    // "this is the reply".
    const sparse: AgentMessage[] = [reply("a1")];
    sparse[2] = undefined as unknown as AgentMessage;
    expect(newestReplyIndex(sparse)).toBe(0);
  });
});
