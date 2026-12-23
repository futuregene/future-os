/** How many app frames stay mounted (hidden) for instant switching. */
export const KEPT_ALIVE_LIMIT = 3;

/** A hidden frame is released after this long; reopening restores its saved state. */
export const KEPT_ALIVE_SUSPEND_MS = 60_000;
/** Apps with a backend are heavier, so they hibernate sooner. */
export const KEPT_ALIVE_HEAVY_SUSPEND_MS = 20_000;
/** Under memory pressure only the visible frame stays warm and hidden ones go quickly. */
export const KEPT_ALIVE_PRESSURE_LIMIT = 1;
export const KEPT_ALIVE_PRESSURE_SUSPEND_MS = 10_000;

export interface KeptAliveEnvironment {
  /** `navigator.deviceMemory` (GiB), when the engine exposes it. */
  deviceMemory?: number;
  /** Used JS heap share (0–1), when `performance.memory` is available. */
  heapRatio?: number;
  /** The host reports low available physical memory. */
  osPressure?: boolean;
  /** Backend-bearing apps cost more to keep alive than a static page. */
  hasBackend?: boolean;
}

/** Read the browser hints that describe how much this machine can keep warm. */
export function readKeptAliveEnvironment(): KeptAliveEnvironment {
  const nav = (typeof navigator !== "undefined" ? navigator : undefined) as
    | (Navigator & { deviceMemory?: number })
    | undefined;
  const perf = (typeof performance !== "undefined" ? performance : undefined) as
    | (Performance & { memory?: { usedJSHeapSize?: number; jsHeapSizeLimit?: number } })
    | undefined;
  const used = perf?.memory?.usedJSHeapSize;
  const limit = perf?.memory?.jsHeapSizeLimit;
  return {
    deviceMemory: typeof nav?.deviceMemory === "number" && nav.deviceMemory > 0 ? nav.deviceMemory : undefined,
    heapRatio: typeof used === "number" && typeof limit === "number" && limit > 0 ? used / limit : undefined,
  };
}

/** Whether this machine is under visible memory pressure. */
export function underMemoryPressure(env: KeptAliveEnvironment = {}): boolean {
  return env.osPressure === true
    || (env.heapRatio !== undefined && env.heapRatio >= 0.75)
    || (env.deviceMemory !== undefined && env.deviceMemory <= 2);
}

/** Dynamic kept-alive count: smaller on low-memory machines and under pressure. */
export function keptAliveLimit(env: KeptAliveEnvironment = {}): number {
  if (underMemoryPressure(env))
    return KEPT_ALIVE_PRESSURE_LIMIT;
  if (env.deviceMemory !== undefined && env.deviceMemory <= 4)
    return 2;
  return KEPT_ALIVE_LIMIT;
}

/** Delay before a hidden frame is released; backend apps hibernate sooner. */
export function keptAliveSuspendMs(env: KeptAliveEnvironment = {}): number {
  if (underMemoryPressure(env))
    return KEPT_ALIVE_PRESSURE_SUSPEND_MS;
  return env.hasBackend ? KEPT_ALIVE_HEAVY_SUSPEND_MS : KEPT_ALIVE_SUSPEND_MS;
}

/**
 * Kept-alive app frames, split into two orders on purpose:
 * `mounted` is the iframe mount order and drives rendering, so a live frame
 * never moves in the DOM (moving an iframe can reload it); `recent` is the
 * activation order (least → most recently activated) and drives LRU eviction.
 */
export interface KeptAliveFrames {
  mounted: string[];
  recent: string[];
}

/**
 * Mark `id` as the most recently activated app. Reactivating a mounted app
 * only refreshes its recency; a new app is appended and, past the limit, the
 * least recently activated frame is evicted (not the oldest mounted one).
 */
export function activateKeptAlive(
  state: KeptAliveFrames,
  id: string,
  limit = KEPT_ALIVE_LIMIT,
): KeptAliveFrames {
  if (state.mounted.includes(id) && state.recent[state.recent.length - 1] === id)
    return state;
  const recent = [...state.recent.filter(entry => entry !== id), id];
  const evicted = new Set(recent.slice(0, Math.max(0, recent.length - limit)));
  const nextRecent = recent.filter(entry => !evicted.has(entry));
  const nextMounted = state.mounted.filter(entry => !evicted.has(entry));
  if (!nextMounted.includes(id))
    nextMounted.push(id);
  return { mounted: nextMounted, recent: nextRecent };
}

/** Release every hidden warm frame, optionally keeping the one on screen. */
export function suspendKeptAlive(
  state: KeptAliveFrames,
  keepId: string | null,
): KeptAliveFrames {
  const keep = new Set(keepId ? [keepId] : []);
  const mounted = state.mounted.filter(id => keep.has(id));
  const recent = state.recent.filter(id => keep.has(id));
  if (mounted.length === state.mounted.length && recent.length === state.recent.length)
    return state;
  return { mounted, recent };
}

/** Drop frames whose apps no longer exist, preserving both orders. */
export function forgetKeptAlive(state: KeptAliveFrames, ids: Set<string>): KeptAliveFrames {
  const mounted = state.mounted.filter(id => ids.has(id));
  const recent = state.recent.filter(id => ids.has(id));
  if (mounted.length === state.mounted.length && recent.length === state.recent.length)
    return state;
  return { mounted, recent };
}
