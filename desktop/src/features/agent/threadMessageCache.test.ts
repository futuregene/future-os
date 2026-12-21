import type { AgentMessage } from "@future-os/thread-projection";
import { beforeEach, describe, expect, it } from "vitest";
import {
  clearThreadMessageSnapshots,
  DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES,
  deleteThreadMessageSnapshot,
  estimateThreadMessagesBytes,
  getThreadHistoryCursor,
  getThreadMessageCacheBudget,
  getThreadMessageCacheScope,
  getThreadMessageCacheStats,
  getThreadMessageSnapshot,
  invalidateThreadMessageSnapshots,
  setThreadMessageCacheBudget,
  setThreadMessageCacheScope,
  setThreadMessageSnapshot,
} from "./threadMessageCache";

function messages(id: string, content = id): AgentMessage[] {
  return [{
    id,
    role: "user",
    authorKey: "author.you",
    content,
    createdAt: "2026-01-01T00:00:00Z",
  }] as AgentMessage[];
}

function messageWithContent(id: string, content: string): AgentMessage {
  return messages(id, content)[0]!;
}

beforeEach(() => {
  clearThreadMessageSnapshots();
});

describe("threadMessageCache", () => {
  it("keeps a conversation snapshot, including an empty conversation", () => {
    const snapshot = messages("m1");
    setThreadMessageSnapshot("thread-1", "session-1", snapshot);
    setThreadMessageSnapshot("thread-empty", null, []);

    expect(getThreadMessageSnapshot("thread-1", "session-1")).toBe(snapshot);
    expect(getThreadMessageSnapshot("thread-empty", null)).toEqual([]);
    expect(getThreadMessageSnapshot("missing", null)).toBeNull();
  });

  it("does not reuse a snapshot after the Agent session changes", () => {
    setThreadMessageSnapshot("thread-1", "session-old", messages("old"));

    expect(getThreadMessageSnapshot("thread-1", "session-new")).toBeNull();
  });

  it("bounds snapshots and refreshes recency on reads", () => {
    for (let index = 0; index < 12; index++)
      setThreadMessageSnapshot(`thread-${index}`, null, messages(`m${index}`));

    expect(getThreadMessageSnapshot("thread-0", null)?.[0]?.id).toBe("m0");
    setThreadMessageSnapshot("thread-12", null, messages("m12"));

    expect(getThreadMessageSnapshot("thread-0", null)?.[0]?.id).toBe("m0");
    expect(getThreadMessageSnapshot("thread-1", null)).toBeNull();
  });

  it("keeps the default quantity and byte budget compatible", () => {
    expect(getThreadMessageCacheBudget()).toEqual({
      maxThreads: 12,
      maxBytes: DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES,
      maxSingleBytes: DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES / 4,
    });
    expect(DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES).toBe(16 * 1024 * 1024);
  });
});

describe("threadMessageCache byte estimates", () => {
  it("grows with strings, attachments and message structure", () => {
    const short = messages("m1", "short");
    const long = messages("m1", "x".repeat(4_000));
    expect(estimateThreadMessagesBytes(long)).toBeGreaterThan(estimateThreadMessagesBytes(short));

    const withAttachment = [{
      ...messageWithContent("m1", "short"),
      attachments: [{
        name: "a-very-long-attachment-name.pdf",
        path: `/tmp/workspaces/example/${"nested/".repeat(20)}a-very-long-attachment-name.pdf`,
        kind: "file",
      }],
    }] as AgentMessage[];
    expect(estimateThreadMessagesBytes(withAttachment))
      .toBeGreaterThan(estimateThreadMessagesBytes(short));
  });

  it("reuses the recorded estimate and dedupes objects shared in one snapshot", () => {
    const shared = messageWithContent("shared", "payload");
    const copy = { ...shared } as AgentMessage;
    const first = estimateThreadMessagesBytes([shared]);

    expect(estimateThreadMessagesBytes([shared])).toBe(first);
    expect(estimateThreadMessagesBytes([shared, shared])).toBeLessThan(
      estimateThreadMessagesBytes([shared, copy]),
    );
  });

  it("bills the same immutable array again for another snapshot", () => {
    const shared = messages("m1", "shared-array");
    const snapshotBytes = estimateThreadMessagesBytes(shared);
    setThreadMessageCacheBudget({
      maxThreads: 12,
      maxBytes: snapshotBytes * 4,
      maxSingleBytes: snapshotBytes * 2,
    });
    setThreadMessageSnapshot("thread-a", null, shared);
    setThreadMessageSnapshot("thread-b", null, shared);

    expect(getThreadMessageCacheStats().bytes).toBe(snapshotBytes * 2);
  });
});

describe("threadMessageCache dual limits", () => {
  it("evicts the least recently used snapshot when the byte budget is exceeded", () => {
    const big = messages("big", "B".repeat(5_000));
    const smallA = messages("small-a", "a".repeat(50));
    const smallB = messages("small-b", "b".repeat(50));
    const bigBytes = estimateThreadMessagesBytes(big);
    const smallBytes = estimateThreadMessagesBytes(smallA);
    setThreadMessageCacheBudget({
      maxThreads: 12,
      maxBytes: bigBytes + smallBytes,
      maxSingleBytes: bigBytes,
    });

    setThreadMessageSnapshot("big", null, big);
    setThreadMessageSnapshot("small-a", null, smallA);
    expect(getThreadMessageSnapshot("big", null)).toBe(big);

    setThreadMessageSnapshot("small-b", null, smallB);
    // The hit on "big" moved it to most-recently-used, so "small-a" goes first.
    expect(getThreadMessageSnapshot("big", null)).toBe(big);
    expect(getThreadMessageSnapshot("small-a", null)).toBeNull();
    expect(getThreadMessageSnapshot("small-b", null)).toBe(smallB);
    expect(getThreadMessageCacheStats().bytes).toBe(bigBytes + smallBytes);
  });

  it("skips an oversized snapshot whole and leaves no lone cursor behind", () => {
    const big = messages("big", "B".repeat(5_000));
    const small = messages("small", "s".repeat(50));
    const bigBytes = estimateThreadMessagesBytes(big);
    const smallBytes = estimateThreadMessagesBytes(small);
    setThreadMessageCacheBudget({
      maxThreads: 12,
      maxBytes: smallBytes * 4,
      maxSingleBytes: smallBytes * 2,
    });
    // The configured single-item cap is smaller than the oversized snapshot.
    expect(bigBytes).toBeGreaterThan(smallBytes * 2);

    setThreadMessageSnapshot("kept", null, small);
    setThreadMessageSnapshot("oversized", null, big, { before: 10, hasMore: true });

    expect(getThreadMessageSnapshot("oversized", null)).toBeNull();
    expect(getThreadHistoryCursor("oversized", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toMatchObject({
      count: 1,
      bytes: smallBytes,
    });

    // Replacing an existing entry with an oversized one drops the old record so
    // its cursor cannot point at messages that are no longer there.
    setThreadMessageSnapshot("thread-x", null, small, {
      before: 20,
      hasMore: true,
      truncated: true,
    });
    setThreadMessageSnapshot("thread-x", null, big, { before: 5, hasMore: true });
    expect(getThreadMessageSnapshot("thread-x", null)).toBeNull();
    expect(getThreadHistoryCursor("thread-x", null)).toBeNull();
  });

  it("evicts down to both limits when the budget shrinks", () => {
    const a = messages("a", "a".repeat(50));
    const b = messages("b", "b".repeat(50));
    const smallBytes = estimateThreadMessagesBytes(a);
    setThreadMessageSnapshot("a", null, a);
    setThreadMessageSnapshot("b", null, b);

    setThreadMessageCacheBudget({
      maxThreads: 1,
      maxBytes: smallBytes * 4,
      maxSingleBytes: smallBytes * 2,
    });

    expect(getThreadMessageSnapshot("a", null)).toBeNull();
    expect(getThreadMessageSnapshot("b", null)).toBe(b);
    expect(getThreadMessageCacheStats()).toMatchObject({ count: 1, bytes: smallBytes });

    setThreadMessageCacheBudget({
      maxThreads: 12,
      maxBytes: smallBytes * 4,
      maxSingleBytes: Math.max(1, smallBytes - 1),
    });
    expect(getThreadMessageSnapshot("b", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toMatchObject({ count: 0, bytes: 0 });
  });

  it("drops the cursor with the snapshot when the count limit evicts it", () => {
    setThreadMessageSnapshot("thread-0", null, messages("m0"), { before: 7, hasMore: true });
    for (let index = 1; index < 12; index++)
      setThreadMessageSnapshot(`thread-${index}`, null, messages(`m${index}`));

    setThreadMessageSnapshot("thread-12", null, messages("m12"));
    expect(getThreadMessageSnapshot("thread-0", null)).toBeNull();
    expect(getThreadHistoryCursor("thread-0", null)).toBeNull();
  });
});

describe("threadMessageCache hits, binding and scope consistency", () => {
  it("returns the same content and cursor on a hit without mutating them", () => {
    const snapshot = messages("m1", "stable");
    const cursor = {
      before: 42,
      hasMore: true,
      truncated: true,
      history: { sourceKey: "agent-1" } as never,
    };
    const originalMessage = snapshot[0]!;
    setThreadMessageSnapshot("thread-1", "session-1", snapshot, cursor);
    const storedBytes = getThreadMessageCacheStats().bytes;
    expect(storedBytes).toBeGreaterThan(estimateThreadMessagesBytes(snapshot));

    const hit = getThreadMessageSnapshot("thread-1", "session-1");
    expect(hit).toBe(snapshot);
    expect(hit?.[0]).toBe(originalMessage);
    expect(getThreadHistoryCursor("thread-1", "session-1")).toEqual(cursor);
    expect(snapshot[0]?.content).toBe("stable");
    expect(cursor).toEqual({
      before: 42,
      hasMore: true,
      truncated: true,
      history: { sourceKey: "agent-1" },
    });
    expect(getThreadMessageCacheStats().bytes).toBe(storedBytes);
  });

  it("invalidates both snapshot and cursor when the Agent binding changes", () => {
    setThreadMessageSnapshot("thread-1", "session-old", messages("old"), {
      before: 9,
      hasMore: true,
    });

    expect(getThreadMessageSnapshot("thread-1", "session-new")).toBeNull();
    expect(getThreadHistoryCursor("thread-1", "session-new")).toBeNull();
    expect(getThreadMessageCacheStats()).toMatchObject({ count: 0, bytes: 0 });

    setThreadMessageSnapshot("thread-1", "session-new", messages("new"), {
      before: 3,
      hasMore: false,
    });
    expect(getThreadMessageSnapshot("thread-1", "session-new")?.[0]?.id).toBe("new");
    expect(getThreadHistoryCursor("thread-1", "session-new")).toEqual({
      before: 3,
      hasMore: false,
    });
  });

  it("also drops a mismatched cursor-only reader without leaving the stale entry", () => {
    setThreadMessageSnapshot("thread-1", "session-old", messages("old"), {
      before: 12,
      hasMore: true,
    });

    expect(getThreadHistoryCursor("thread-1", "session-new")).toBeNull();
    expect(getThreadMessageCacheStats()).toMatchObject({ count: 0, bytes: 0 });
    expect(getThreadHistoryCursor("thread-1", "session-old")).toBeNull();
  });

  it("deletes one thread without touching other snapshots or the budget", () => {
    const small = messages("a", "s".repeat(50));
    const smallBytes = estimateThreadMessagesBytes(small);
    setThreadMessageCacheBudget({
      maxThreads: 5,
      maxBytes: smallBytes * 10,
      maxSingleBytes: smallBytes * 2,
    });
    setThreadMessageSnapshot("thread-a", null, small, { before: 4, hasMore: true });
    setThreadMessageSnapshot("thread-b", null, messages("b"));

    deleteThreadMessageSnapshot("thread-a");

    expect(getThreadMessageSnapshot("thread-a", null)).toBeNull();
    expect(getThreadHistoryCursor("thread-a", null)).toBeNull();
    expect(getThreadMessageSnapshot("thread-b", null)).not.toBeNull();
    expect(getThreadMessageCacheStats().count).toBe(1);
    expect(getThreadMessageCacheBudget()).toEqual({
      maxThreads: 5,
      maxBytes: smallBytes * 10,
      maxSingleBytes: smallBytes * 2,
    });
  });

  it("clears every snapshot when the cache scope changes", () => {
    setThreadMessageCacheScope("host-a");
    setThreadMessageSnapshot("thread-a", null, messages("a"), { before: 4, hasMore: true });
    setThreadMessageSnapshot("thread-b", null, messages("b"));

    setThreadMessageCacheScope("host-a");
    expect(getThreadMessageCacheScope()).toBe("host-a");
    expect(getThreadMessageSnapshot("thread-a", null)).not.toBeNull();

    setThreadMessageCacheScope("host-b");
    expect(getThreadMessageCacheScope()).toBe("host-b");
    expect(getThreadMessageSnapshot("thread-a", null)).toBeNull();
    expect(getThreadHistoryCursor("thread-a", null)).toBeNull();
    expect(getThreadMessageSnapshot("thread-b", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toEqual({ count: 0, bytes: 0, scope: "host-b" });

    setThreadMessageSnapshot("thread-c", null, messages("c"));
    setThreadMessageCacheScope(null);
    expect(getThreadMessageSnapshot("thread-c", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toEqual({ count: 0, bytes: 0, scope: null });
  });

  it("invalidates all snapshots for an account change but keeps scope and budget", () => {
    const small = messages("a", "s".repeat(50));
    const smallBytes = estimateThreadMessagesBytes(small);
    setThreadMessageCacheScope("data-root");
    setThreadMessageCacheBudget({
      maxThreads: 4,
      maxBytes: smallBytes * 8,
      maxSingleBytes: smallBytes * 2,
    });
    setThreadMessageSnapshot("thread-a", null, small, { before: 2, hasMore: true });

    invalidateThreadMessageSnapshots();

    expect(getThreadMessageSnapshot("thread-a", null)).toBeNull();
    expect(getThreadHistoryCursor("thread-a", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toEqual({ count: 0, bytes: 0, scope: "data-root" });
    expect(getThreadMessageCacheBudget()).toEqual({
      maxThreads: 4,
      maxBytes: smallBytes * 8,
      maxSingleBytes: smallBytes * 2,
    });
  });
});
