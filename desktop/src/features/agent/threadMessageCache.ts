import type { AgentMessage } from "@future-os/thread-projection";
import type { HistoryStatus } from "../../integrations/storage/threads";

/** Keep recent conversation snapshots warm across keyed AgentThread remounts. */
const DEFAULT_MAX_CACHED_THREADS = 12;
/**
 * Byte budget for all cached, inactive thread snapshots. A conversation snapshot
 * is an estimate (strings, arrays, attachment descriptors and object structure),
 * not a heap measurement; it exists to bound growth, not to report exact memory.
 */
export const DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES = 16 * 1024 * 1024;
/** A single snapshot may use at most a quarter of the total byte budget. */
const DEFAULT_SINGLE_SNAPSHOT_SHARE = 4;

export interface ThreadMessageCacheBudget {
  maxThreads: number;
  maxBytes: number;
  maxSingleBytes: number;
}

function defaultBudget(): ThreadMessageCacheBudget {
  const maxBytes = DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES;
  return {
    maxThreads: DEFAULT_MAX_CACHED_THREADS,
    maxBytes,
    maxSingleBytes: Math.floor(maxBytes / DEFAULT_SINGLE_SNAPSHOT_SHARE),
  };
}

let budget: ThreadMessageCacheBudget = defaultBudget();

export interface ThreadMessageSnapshotCursor {
  before: number;
  /** A disjoint tail can leave the next page between two cached ranges. */
  gapBeforeId?: string;
  hasMore: boolean;
  truncated?: boolean;
  history?: HistoryStatus;
}

interface ThreadMessageSnapshot {
  agentSessionId: string | null;
  messages: AgentMessage[];
  cursor?: ThreadMessageSnapshotCursor;
  /** Estimated bytes for this snapshot, recorded once when it is cached. */
  bytes: number;
}

const snapshots = new Map<string, ThreadMessageSnapshot>();
let cachedBytes = 0;
let cacheScope: string | null = null;

// Per-object estimate cache. Only immutable values are reused across snapshots;
// a snapshot still counts every reference it holds (shared objects are deduped
// within one snapshot, while cross-snapshot reuse remains conservatively billed).
const objectEstimates = new WeakMap<object, number>();

const STRING_HEADER_BYTES = 16;
const OBJECT_HEADER_BYTES = 24;
const ARRAY_HEADER_BYTES = 32;
const NUMBER_BYTES = 8;
const BOOLEAN_BYTES = 4;
const PROPERTY_KEY_BYTES = 8;

function estimateValue(value: unknown, seen: WeakSet<object>): number {
  if (value === null || value === undefined)
    return 0;
  if (typeof value === "string")
    return STRING_HEADER_BYTES + value.length * 2;
  if (typeof value === "number")
    return NUMBER_BYTES;
  if (typeof value === "boolean")
    return BOOLEAN_BYTES;
  if (typeof value === "bigint")
    return NUMBER_BYTES + 8;
  if (typeof value === "function")
    return OBJECT_HEADER_BYTES;
  if (typeof value !== "object")
    return 0;

  if (seen.has(value))
    return 0;
  seen.add(value);

  const cached = objectEstimates.get(value);
  if (cached !== undefined)
    return cached;

  let estimate: number;
  if (Array.isArray(value)) {
    estimate = ARRAY_HEADER_BYTES + value.length * 8;
    for (const item of value)
      estimate += estimateValue(item, seen);
  }
  else if (value instanceof Date) {
    estimate = NUMBER_BYTES;
  }
  else {
    estimate = OBJECT_HEADER_BYTES;
    for (const [key, item] of Object.entries(value as Record<string, unknown>)) {
      estimate += PROPERTY_KEY_BYTES + key.length * 2;
      estimate += estimateValue(item, seen);
    }
  }
  objectEstimates.set(value, estimate);
  return estimate;
}

/**
 * Estimate the retained cost of one immutable message array. It walks the
 * object structure once (no token re-traversal, no serialization) and reuses
 * the recorded estimate for objects already measured. Shared objects inside
 * the same snapshot are counted once.
 */
export function estimateThreadMessagesBytes(messages: AgentMessage[]): number {
  return estimateValue(messages, new WeakSet<object>());
}

function estimateSnapshotBytes(
  messages: AgentMessage[],
  cursor?: ThreadMessageSnapshotCursor,
): number {
  const seen = new WeakSet<object>();
  let bytes = estimateValue(messages, seen);
  if (cursor)
    bytes += estimateValue(cursor, seen);
  return bytes;
}

function removeSnapshot(threadId: string) {
  const existing = snapshots.get(threadId);
  if (!existing)
    return;
  snapshots.delete(threadId);
  cachedBytes -= existing.bytes;
  if (cachedBytes < 0)
    cachedBytes = 0;
}

function evictToBudget() {
  for (const [threadId, snapshot] of snapshots) {
    if (snapshot.bytes > budget.maxSingleBytes)
      removeSnapshot(threadId);
  }
  while (snapshots.size > budget.maxThreads || cachedBytes > budget.maxBytes) {
    const oldest = snapshots.keys().next().value;
    if (oldest === undefined)
      break;
    removeSnapshot(oldest);
  }
}

/** Configure the quantity + byte limits. Omitted fields fall back to defaults. */
export function setThreadMessageCacheBudget(
  overrides: Partial<ThreadMessageCacheBudget> = {},
): ThreadMessageCacheBudget {
  const maxThreads = Math.max(
    1,
    Math.floor(overrides.maxThreads ?? DEFAULT_MAX_CACHED_THREADS),
  );
  const maxBytes = Math.max(
    1,
    Math.floor(overrides.maxBytes ?? DEFAULT_THREAD_MESSAGE_CACHE_MAX_BYTES),
  );
  const maxSingleBytes = Math.min(
    maxBytes,
    Math.max(
      1,
      Math.floor(overrides.maxSingleBytes ?? maxBytes / DEFAULT_SINGLE_SNAPSHOT_SHARE),
    ),
  );
  budget = { maxThreads, maxBytes, maxSingleBytes };
  evictToBudget();
  return { ...budget };
}

export function getThreadMessageCacheBudget(): ThreadMessageCacheBudget {
  return { ...budget };
}

export function getThreadMessageCacheStats() {
  return {
    count: snapshots.size,
    bytes: cachedBytes,
    scope: cacheScope,
  };
}

function touchSnapshot(threadId: string, snapshot: ThreadMessageSnapshot) {
  // Map insertion order is our LRU order; a hit only refreshes recency.
  snapshots.delete(threadId);
  snapshots.set(threadId, snapshot);
}

export function getThreadMessageSnapshot(
  threadId: string,
  agentSessionId: string | null,
): AgentMessage[] | null {
  const snapshot = snapshots.get(threadId);
  if (!snapshot)
    return null;
  if (snapshot.agentSessionId !== agentSessionId) {
    // The Agent binding changed: the old snapshot (and its cursor) is stale.
    removeSnapshot(threadId);
    return null;
  }
  touchSnapshot(threadId, snapshot);
  return snapshot.messages;
}

export function getThreadHistoryCursor(
  threadId: string,
  agentSessionId: string | null,
) {
  const snapshot = snapshots.get(threadId);
  if (!snapshot)
    return null;
  if (snapshot.agentSessionId !== agentSessionId) {
    removeSnapshot(threadId);
    return null;
  }
  touchSnapshot(threadId, snapshot);
  return snapshot.cursor ?? null;
}

export function setThreadMessageSnapshot(
  threadId: string,
  agentSessionId: string | null,
  messages: AgentMessage[],
  cursor?: ThreadMessageSnapshotCursor,
) {
  // Charge the old entry first so the new one is accounted against both limits.
  removeSnapshot(threadId);
  const bytes = estimateSnapshotBytes(messages, cursor);
  if (bytes > budget.maxSingleBytes) {
    // Skip the whole snapshot (never a truncated array or a lone cursor).
    return;
  }
  snapshots.set(threadId, { agentSessionId, messages, cursor, bytes });
  cachedBytes += bytes;
  while (snapshots.size > budget.maxThreads || cachedBytes > budget.maxBytes) {
    const oldest = snapshots.keys().next().value;
    if (oldest === undefined)
      break;
    removeSnapshot(oldest);
  }
}

/** Drop one thread's snapshot; the cache only releases references. */
export function deleteThreadMessageSnapshot(threadId: string) {
  removeSnapshot(threadId);
}

/**
 * Drop every cached snapshot after an account/binding change. The configured
 * budget and active scope stay in place.
 */
export function invalidateThreadMessageSnapshots() {
  snapshots.clear();
  cachedBytes = 0;
}

/**
 * Track the host/data-root scope the snapshots belong to. Any scope change
 * clears the snapshots, so one scope can never read another's history.
 */
export function setThreadMessageCacheScope(scopeKey: string | null) {
  if (cacheScope === scopeKey)
    return;
  cacheScope = scopeKey;
  invalidateThreadMessageSnapshots();
}

export function getThreadMessageCacheScope() {
  return cacheScope;
}

/** Test-only reset; exported to keep the cache module independently testable. */
export function clearThreadMessageSnapshots() {
  invalidateThreadMessageSnapshots();
  cacheScope = null;
  budget = defaultBudget();
}
