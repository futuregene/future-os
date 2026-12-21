import { beforeEach, describe, expect, it, vi } from "vitest";
import { fetchLocalReplyProcess, forgetLocalProcesses } from "./localProcess";

const nativeRead = vi.fn<(command: string, args: Record<string, unknown>) => Promise<unknown>>();

vi.mock("../../../integrations/storage/historyTransfer", () => ({
  requestNativeRead: (command: string, args: Record<string, unknown>) => nativeRead(command, args),
}));

const user = {
  blocks: [{ kind: "text", text: "question" }],
  createdAtMs: 1767225600000,
  id: "u1",
  kind: "user",
  role: "user",
};

const work = {
  blocks: [
    { kind: "reasoning", text: "thinking" },
    { kind: "tool_call", arguments: { path: "/tmp/a" }, name: "read", toolCallId: "c1" },
  ],
  createdAtMs: 1767225601000,
  id: "a1",
  kind: "assistant",
  role: "assistant",
};

const result = {
  blocks: [{ isError: false, kind: "tool_result", toolCallId: "c1" }],
  createdAtMs: 1767225602000,
  id: "t1",
  kind: "tool",
  role: "tool",
};

const answer = {
  blocks: [{ kind: "text", text: "Final answer" }],
  createdAtMs: 1767225603000,
  id: "a2",
  kind: "assistant",
  role: "assistant",
};

beforeEach(() => {
  nativeRead.mockReset();
  forgetLocalProcesses("T1");
});

describe("fetchLocalReplyProcess", () => {
  it("expands one folded exchange across pages and returns its process blocks", async () => {
    nativeRead
      .mockResolvedValueOnce({ entries: [user, work], hasMore: true, nextOffset: 2 })
      .mockResolvedValueOnce({ entries: [result, answer], hasMore: false, nextOffset: 4 });

    const blocks = await fetchLocalReplyProcess({ endOrdinal: 4, sourceKey: "agent:1", startOrdinal: 0, threadId: "T1" });

    expect(nativeRead).toHaveBeenCalledTimes(2);
    expect(nativeRead).toHaveBeenNthCalledWith(1, "get_thread_exchange_entries", {
      endOrdinal: 4,
      limit: 300,
      startOrdinal: 0,
      threadId: "T1",
    });
    expect(nativeRead).toHaveBeenNthCalledWith(2, "get_thread_exchange_entries", {
      endOrdinal: 4,
      limit: 300,
      startOrdinal: 2,
      threadId: "T1",
    });
    const text = JSON.stringify(blocks);
    expect(text).toContain("read");
    expect(text).toContain("/tmp/a");
    expect(text).toContain("completed");
    expect(text).not.toContain("Final answer");
  });

  it("caches by thread, source and range and lets a changed source re-read", async () => {
    nativeRead.mockResolvedValue({ entries: [user, work, result, answer], hasMore: false, nextOffset: 4 });

    const first = await fetchLocalReplyProcess({ endOrdinal: 4, sourceKey: "agent:1", startOrdinal: 0, threadId: "T1" });
    const second = await fetchLocalReplyProcess({ endOrdinal: 4, sourceKey: "agent:1", startOrdinal: 0, threadId: "T1" });
    expect(second).toBe(first);
    expect(nativeRead).toHaveBeenCalledTimes(1);

    await fetchLocalReplyProcess({ endOrdinal: 4, sourceKey: "legacy:T1", startOrdinal: 0, threadId: "T1" });
    expect(nativeRead).toHaveBeenCalledTimes(2);
  });

  it("does not cache a failed expansion", async () => {
    nativeRead.mockRejectedValueOnce(new Error("history transfer failed"));
    await expect(fetchLocalReplyProcess({ endOrdinal: 4, startOrdinal: 0, threadId: "T1" }))
      .rejects
      .toThrow("history transfer failed");

    nativeRead.mockResolvedValueOnce({ entries: [user, work, result, answer], hasMore: false, nextOffset: 4 });
    await expect(fetchLocalReplyProcess({ endOrdinal: 4, startOrdinal: 0, threadId: "T1" }))
      .resolves
      .toBeDefined();
    expect(nativeRead).toHaveBeenCalledTimes(2);
  });
});
