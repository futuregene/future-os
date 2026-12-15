import type { AgentMessage } from "@future-os/thread-projection";
import { describe, expect, it } from "vitest";
import { reconcileThreadHistory } from "./reconcileThreadHistory";

function message(id: string, overrides: Partial<AgentMessage> = {}): AgentMessage {
  return { id, role: "assistant", authorKey: "author.researchCopilot", content: id, createdAt: "2026-01-01T00:00:00Z", ...overrides };
}

describe("history reconciliation", () => {
  it("matches optimistic and canonical exchanges by run while preserving DOM ids", () => {
    const user = message("pending_user", { role: "user", runId: "r1" });
    const assistant = message("local_assistant", { runId: "r1" });
    const current = [user, assistant];
    const result = reconcileThreadHistory(current, [
      { ...user, id: "stored_user" },
      { ...assistant, id: "stored_assistant", content: "persisted" },
    ], current, false, true);
    expect(result.messages.map(item => item.id)).toEqual(["pending_user", "local_assistant"]);
    expect(result.messages[1]?.content).toBe("persisted");
  });

  it("does not overwrite live writes even during a settling refresh", () => {
    const old = message("pending", { runId: "r1", status: "streaming" });
    const live = { ...old, content: "newer streamed text" };
    const next = message("pending_user_next", { role: "user", runId: "r2" });
    const result = reconcileThreadHistory([live, next], [{ ...old, id: "canonical", status: "complete" }], [old], false, true);
    expect(result.messages).toEqual([live, next]);
  });

  it("keeps pages prepended while a tail request was running", () => {
    const oldest = message("old");
    const tail = message("tail");
    const result = reconcileThreadHistory([oldest, tail], [{ ...tail, content: "fresh" }], [tail], true, false);
    expect(result.keptOlder).toBe(true);
    expect(result.messages.map(item => item.content)).toEqual(["old", "fresh"]);
  });

  it("keeps the array and row references for unchanged history", () => {
    const current = [message("same", { attachments: [] })];
    expect(reconcileThreadHistory(current, [{ ...current[0]! }], current, true, false).messages).toBe(current);
  });
});

it("keeps a local-only exchange that never reached the agent at its own time", () => {
  // A send whose prompt never reached the agent (network/IPC failure) is
  // persisted nowhere, so its optimistic row stays local-only for good. It is
  // NOT the newest write: appending it on every reload put an older exchange
  // below the newest reply, and the transcript read newest-first.
  const older = message("older", { createdAt: "2026-01-01T00:00:00Z" });
  const staleUser = message("pending_user_lost", {
    role: "user",
    runId: "run-lost",
    content: "继续上一个任务。",
    createdAt: "2026-01-01T00:05:00Z",
  });
  const staleFailure = message("pending_lost", {
    runId: "run-lost",
    status: "failed",
    createdAt: "2026-01-01T00:05:01Z",
  });
  const newerUser = message("pending_user_ok", { role: "user", runId: "run-ok", createdAt: "2026-01-01T00:10:00Z" });
  const newerReply = message("m_reply", { runId: "run-ok", createdAt: "2026-01-01T00:11:00Z" });
  const current = [older, staleUser, staleFailure, newerUser, newerReply];
  const result = reconcileThreadHistory(
    current,
    [older, newerUser, newerReply],
    current,
    false,
    true,
  );
  expect(result.messages.map(item => item.id)).toEqual([
    "older",
    "pending_user_lost",
    "pending_lost",
    "pending_user_ok",
    "m_reply",
  ]);
});

it("keeps a newer local-only row at the end", () => {
  const older = message("older", { createdAt: "2026-01-01T00:00:00Z" });
  const tail = message("tail", { createdAt: "2026-01-01T00:10:00Z" });
  const streaming = message("pending", {
    runId: "run-live",
    status: "streaming",
    createdAt: "2026-01-01T00:20:00Z",
  });
  const result = reconcileThreadHistory([older, tail, streaming], [older, tail], [older, tail], false, false);
  expect(result.messages.map(item => item.id)).toEqual(["older", "tail", "pending"]);
});

it("live mobile user arriving during history refresh keeps canonical position", () => {
  const previous = message("previous");
  const liveUser = message("user_123", { role: "user", runId: "remote-run", content: "from phone", status: "complete" });
  const storedUser = message("m_persisted", { role: "user", runId: "remote-run", content: "from phone", status: "complete" });
  const reply = message("m_reply", { runId: "remote-run", content: "reply", status: "complete" });
  const result = reconcileThreadHistory([previous, liveUser], [previous, storedUser, reply], [previous], false, true);
  expect(result.messages.map(m => m.content)).toEqual(["previous", "from phone", "reply"]);
});

it("puts a prompt that arrived mid-reload above the reply its run is writing", () => {
  // The other half of the same read: the page this reload resolved does not hold
  // the prompt yet (it was read a few milliseconds after the run started), so the
  // row has to be put back by the run it belongs to. Ordering by `createdAt`
  // cannot do that — a live bubble is stamped with its run's start (…:00.000Z),
  // which precedes the prompt's own entry time (…:00.020Z), so the question was
  // drawn BELOW the empty answer being written for it.
  const previousPrompt = message("u_prev", { role: "user", runId: "run-prev", createdAt: "2026-01-01T00:00:05Z" });
  const previousReply = message("m_prev", { status: "complete", runId: "run-prev", createdAt: "2026-01-01T00:00:10Z" });
  const liveReply = message("stream_run-new", {
    status: "streaming",
    runId: "run-new",
    content: "",
    createdAt: "2026-01-01T00:10:00.000Z",
  });
  const livePrompt = message("user_new", {
    role: "user",
    runId: "run-new",
    content: "帮我查找济南的天气",
    createdAt: "2026-01-01T00:10:00.020Z",
  });

  const result = reconcileThreadHistory(
    [previousPrompt, previousReply, livePrompt],
    [previousPrompt, previousReply, liveReply],
    [previousPrompt, previousReply],
    false,
    false,
  );

  expect(result.messages.map(m => m.id)).toEqual(["u_prev", "m_prev", "user_new", "stream_run-new"]);
});

it("keeps the questions on screen when a reload lands on a truncated page", () => {
  // The shape measured on this machine (a mesh thread, 6199 entries): the newest
  // turn was far larger than one page, so the host served its newest rows without
  // the question they answer and flagged the page `truncated`. The projection
  // cannot build a turn without its question, so the page arrived as one in-turn
  // compaction divider that matched nothing on screen — and the reload rebuilt
  // the transcript from it, deleting every question and reply the reader had
  // already loaded. What was left was one answer with no question above it.
  const previousQuestion = message("m_u_prev", {
    role: "user",
    runId: "run-prev",
    content: "继续 mesh 开发并提交 PR",
    createdAt: "2026-01-01T09:20:00Z",
  });
  const previousReply = message("m_a_prev", { runId: "run-prev", createdAt: "2026-01-01T09:21:00Z" });
  const question = message("m_277699d8", {
    role: "user",
    runId: "run-giant",
    content: "这个文件列表的命令行删除掉 不允许列出文件",
    createdAt: "2026-01-01T09:47:00Z",
  });
  const reply = message("m_a8654202", { runId: "run-giant", createdAt: "2026-01-01T09:52:00Z" });
  const divider = message("m_checkpoint_1", {
    content: "",
    createdAt: "2026-01-01T09:50:00Z",
    segments: [{ id: "seg_cp_1", kind: "compaction", checkpointId: "cp-1" }],
  });
  const current = [previousQuestion, previousReply, question, reply];

  const result = reconcileThreadHistory(current, [divider], current, true, true, true);

  expect(result.keptOlder).toBe(true);
  expect(result.messages.map(item => item.id)).toEqual([
    "m_u_prev",
    "m_a_prev",
    "m_277699d8",
    "m_checkpoint_1",
    "m_a8654202",
  ]);
});

it("folds a truncated page into the screen in place and by time", () => {
  const u1 = message("u1", { role: "user", runId: "run-1", createdAt: "2026-01-01T00:00:00Z" });
  const a1 = message("a1", { runId: "run-1", content: "first reply", createdAt: "2026-01-01T00:00:05Z" });
  const u2 = message("u2", { role: "user", runId: "run-2", createdAt: "2026-01-01T00:10:00Z" });
  const a2 = message("a2", { runId: "run-2", content: "still streaming", createdAt: "2026-01-01T00:10:05Z" });
  const current = [u1, a1, u2, a2];
  const divider = message("m_checkpoint_1", {
    content: "",
    createdAt: "2026-01-01T00:05:00Z",
    segments: [{ id: "seg_cp_1", kind: "compaction", checkpointId: "cp-1" }],
  });
  const pageReply = { ...a2, content: "persisted reply" };

  const result = reconcileThreadHistory([u1, a1, u2, a2], [divider, pageReply], current, true, true, true);

  // The page's version of a row on screen replaces it where it already is; a row
  // the page introduces lands at its own place in time.
  expect(result.messages.map(item => item.id)).toEqual(["u1", "a1", "m_checkpoint_1", "u2", "a2"]);
  expect(result.messages[4]?.content).toBe("persisted reply");
});

it("keeps older rows when a complete tail page carries only newer history", () => {
  const u1 = message("u1", { role: "user", runId: "run-1", createdAt: "2026-01-01T00:00:00Z" });
  const a1 = message("a1", { runId: "run-1", createdAt: "2026-01-01T00:00:05Z" });
  const u2 = message("u2", { role: "user", runId: "run-2", createdAt: "2026-01-01T00:10:00Z" });
  const a2 = message("a2", { runId: "run-2", createdAt: "2026-01-01T00:10:05Z" });

  // Nothing on screen belongs to the page (it was written while this thread sat
  // in the background/open) — that is not a reason to drop the conversation.
  const result = reconcileThreadHistory([u1, a1], [u2, a2], [u1, a1], true, true, false);

  expect(result.keptOlder).toBe(true);
  expect(result.messages.map(item => item.id)).toEqual(["u1", "a1", "u2", "a2"]);
});

it("does not duplicate a live reply across repeated divider-first reloads", () => {
  const question = message("u1", { role: "user", runId: "run-1", createdAt: "2026-01-01T00:00:00Z" });
  const streaming = message("pending_live", {
    runId: "run-1",
    status: "streaming",
    content: "",
    createdAt: "2026-01-01T00:00:05Z",
  });
  const divider = message("m_checkpoint_1", {
    content: "",
    createdAt: "2026-01-01T00:10:00Z",
    segments: [{ id: "seg_cp_1", kind: "compaction", checkpointId: "cp-1" }],
  });
  const pageLive = message("stream_run-1", { ...streaming });

  const first = reconcileThreadHistory(
    [question, streaming],
    [divider, pageLive],
    [question, streaming],
    true,
    false,
    true,
  );
  expect(first.messages.map(item => item.id)).toEqual(["u1", "pending_live", "m_checkpoint_1"]);

  const second = reconcileThreadHistory(
    first.messages,
    [divider, pageLive],
    first.messages,
    true,
    false,
    true,
  );
  expect(second.messages.map(item => item.id)).toEqual(["u1", "m_checkpoint_1", "pending_live"]);
});

it("keeps a live bubble below a truncated page's newest rows", () => {
  const question = message("u1", { role: "user", runId: "run-1", createdAt: "2026-01-01T00:00:00Z" });
  const reply = message("a1", { runId: "run-1", createdAt: "2026-01-01T00:00:05Z" });
  const streaming = message("stream_run-2", {
    runId: "run-2",
    status: "streaming",
    content: "",
    createdAt: "2026-01-01T00:20:00.000Z",
  });
  const divider = message("m_checkpoint_1", {
    content: "",
    createdAt: "2026-01-01T00:10:00Z",
    segments: [{ id: "seg_cp_1", kind: "compaction", checkpointId: "cp-1" }],
  });

  const result = reconcileThreadHistory(
    [question, reply, streaming],
    [divider],
    [question, reply, streaming],
    true,
    false,
    true,
  );

  expect(result.messages.map(item => item.id)).toEqual(["u1", "a1", "m_checkpoint_1", "stream_run-2"]);
});
