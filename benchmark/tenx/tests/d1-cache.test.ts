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
} from "../../../desktop/src/features/agent/threadMessageCache";

function messages(id: string, content = id): AgentMessage[] {
  return [{
    id,
    role: "user",
    authorKey: "author.you",
    content,
    createdAt: "2026-01-01T00:00:00Z",
  }] as AgentMessage[];
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D1] ${JSON.stringify(payload)}`);
}

beforeEach(() => {
  clearThreadMessageSnapshots();
});

describe("D1 independent verification: bounded thread message cache", () => {
  it("enforces the quantity and byte limits together and keeps stats consistent", () => {
    const sample = messages("m0", "x".repeat(500));
    const sampleCursor = { before: 0, hasMore: true };
    setThreadMessageSnapshot("probe", "s1", sample, sampleCursor);
    const singleBytes = getThreadMessageCacheStats().bytes;
    clearThreadMessageSnapshots();
    const maxBytes = singleBytes * 4;
    setThreadMessageCacheBudget({ maxThreads: 3, maxBytes, maxSingleBytes: singleBytes + 64 });
    expect(getThreadMessageCacheBudget()).toMatchObject({ maxThreads: 3, maxBytes, maxSingleBytes: singleBytes + 64 });

    for (let i = 0; i < 3; i += 1)
      setThreadMessageSnapshot(`t${i}`, "s1", messages(`m${i}`, "x".repeat(500)), { before: i, hasMore: true });
    expect(getThreadMessageCacheStats()).toMatchObject({ count: 3, bytes: singleBytes * 3 });

    // Count limit evicts the oldest (cursor included).
    setThreadMessageSnapshot("t3", "s1", messages("m3", "x".repeat(500)), { before: 3, hasMore: true });
    expect(getThreadMessageSnapshot("t0", "s1")).toBeNull();
    expect(getThreadHistoryCursor("t0", "s1")).toBeNull();
    expect(getThreadMessageCacheStats().count).toBe(3);

    // Shrinking the byte budget evicts LRU entries until both limits hold.
    setThreadMessageCacheBudget({ maxThreads: 12, maxBytes: singleBytes + 128, maxSingleBytes: singleBytes + 64 });
    const stats = getThreadMessageCacheStats();
    expect(stats.bytes).toBeLessThanOrEqual(singleBytes + 128);
    expect(stats.count).toBeLessThanOrEqual(2);
    expect(stats.bytes).toBeGreaterThanOrEqual(0);
  });

  it("skips an oversized snapshot whole and never leaves a lone cursor", () => {
    const small = messages("small", "s".repeat(40));
    const big = messages("big", "b".repeat(2_000));
    const smallBytes = estimateThreadMessagesBytes(small);
    const bigBytes = estimateThreadMessagesBytes(big);
    setThreadMessageCacheBudget({ maxThreads: 12, maxBytes: smallBytes * 4, maxSingleBytes: smallBytes * 2 });
    setThreadMessageSnapshot("small", null, small, { before: 2, hasMore: true });
    const smallSnapshotBytes = getThreadMessageCacheStats().bytes;
    setThreadMessageSnapshot("big", null, big, { before: 9, hasMore: true });

    expect(bigBytes).toBeGreaterThan(smallBytes * 2);
    expect(getThreadMessageSnapshot("big", null)).toBeNull();
    expect(getThreadHistoryCursor("big", null)).toBeNull();
    expect(getThreadMessageCacheStats()).toEqual({ count: 1, bytes: smallSnapshotBytes, scope: null });

    // Replacing an entry with an oversized one drops the old snapshot + cursor.
    setThreadMessageSnapshot("replaced", null, small, { before: 4, hasMore: true, truncated: true });
    setThreadMessageSnapshot("replaced", null, big, { before: 1, hasMore: true });
    expect(getThreadMessageSnapshot("replaced", null)).toBeNull();
    expect(getThreadHistoryCursor("replaced", null)).toBeNull();
  });

  it("keeps scope, binding, cursor and deletion invalidation consistent", () => {
    setThreadMessageCacheScope("agent:host-a");
    expect(getThreadMessageCacheScope()).toBe("agent:host-a");
    const snapshot = messages("m1", "scope-a");
    const cursor = { before: 7, hasMore: true, truncated: true }
    setThreadMessageSnapshot("t1", "session-a", snapshot, cursor);
    expect(getThreadMessageSnapshot("t1", "session-a")).toBe(snapshot);
    expect(getThreadHistoryCursor("t1", "session-a")).toEqual(cursor);

    // Same scope is a no-op; a different scope clears snapshots but not config/scope.
    setThreadMessageCacheScope("agent:host-a");
    expect(getThreadMessageSnapshot("t1", "session-a")).toBe(snapshot);
    setThreadMessageCacheScope("agent:host-b");
    expect(getThreadMessageCacheScope()).toBe("agent:host-b");
    expect(getThreadMessageSnapshot("t1", "session-a")).toBeNull();
    expect(getThreadMessageCacheStats()).toEqual({ count: 0, bytes: 0, scope: "agent:host-b" });

    // Agent binding change rejects and drops the old snapshot/cursor.
    setThreadMessageSnapshot("t2", "session-a", snapshot, cursor);
    expect(getThreadMessageSnapshot("t2", "session-b")).toBeNull();
    expect(getThreadHistoryCursor("t2", "session-a")).toBeNull();

    // Deleting and invalidating release references without touching later entries.
    setThreadMessageSnapshot("t3", null, snapshot, cursor);
    deleteThreadMessageSnapshot("t3");
    expect(getThreadMessageSnapshot("t3", null)).toBeNull();
    expect(getThreadHistoryCursor("t3", null)).toBeNull();

    setThreadMessageSnapshot("t4", null, snapshot, cursor);
    invalidateThreadMessageSnapshots();
    expect(getThreadMessageCacheStats()).toEqual({ count: 0, bytes: 0, scope: "agent:host-b" });
    expect(getThreadHistoryCursor("t4", null)).toBeNull();
  });

  it("measures the baseline unbounded 12-snapshot cache against the 16 MiB default budget", () => {
    const content = "x".repeat(1_500_000);
    const snapshot = messages("m", content);
    const snapshotBytes = estimateThreadMessagesBytes(snapshot);
    expect(getThreadMessageCacheBudget()).toEqual({
      maxThreads: 12,
      maxBytes: DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES,
      maxSingleBytes: DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES / 4,
    });

    // Legacy behaviour: keep 12 snapshots regardless of bytes. The fixture fits
    // the single-snapshot cap (4 MiB), so the byte-only baseline is explicit.
    expect(snapshotBytes).toBeLessThan(DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES / 4);
    const legacyRetainedBytes = snapshotBytes * 12;
    for (let i = 0; i < 12; i += 1)
      setThreadMessageSnapshot(`long-${i}`, null, messages(`m${i}`, content), { before: i, hasMore: true });

    const stats = getThreadMessageCacheStats();
    expect(stats.bytes).toBeLessThanOrEqual(DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES);
    expect(stats.count).toBeLessThan(12);
    expect(stats.count).toBeGreaterThan(0);
    expect(stats.bytes).toBeLessThan(legacyRetainedBytes);
    // Every retained entry has its own cursor; evicted entries have neither.
    for (let i = 0; i < 12; i += 1) {
      const snapshot = getThreadMessageSnapshot(`long-${i}`, null);
      const cursor = getThreadHistoryCursor(`long-${i}`, null);
      expect(Boolean(snapshot) === Boolean(cursor)).toBe(true);
    }
    metric({
      legacyRetainedBytes,
      legacyCount: 12,
      boundedBytes: stats.bytes,
      boundedCount: stats.count,
      maxBytes: DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES,
      singleSnapshotBytes: snapshotBytes,
      byteReductionPct: Number(((1 - stats.bytes / legacyRetainedBytes) * 100).toFixed(2)),
    });
  });

  it("still keeps 12 short conversations without byte eviction", () => {
    for (let i = 0; i < 12; i += 1)
      setThreadMessageSnapshot(`short-${i}`, null, messages(`m${i}`, "short"), { before: i, hasMore: false });
    expect(getThreadMessageCacheStats().count).toBe(12);
    expect(getThreadMessageCacheStats().bytes).toBeLessThan(DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES);
    // LRU touch on the oldest keeps it while the next insert evicts the new oldest.
    expect(getThreadMessageSnapshot("short-0", null)?.[0]?.id).toBe("m0");
    setThreadMessageSnapshot("short-12", null, messages("m12", "short"));
    expect(getThreadMessageSnapshot("short-0", null)?.[0]?.id).toBe("m0");
    expect(getThreadMessageSnapshot("short-1", null)).toBeNull();
  });
});
