/** How many app frames stay mounted (hidden) for instant switching. */
export const KEPT_ALIVE_LIMIT = 3;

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

/** Drop frames whose apps no longer exist, preserving both orders. */
export function forgetKeptAlive(state: KeptAliveFrames, ids: Set<string>): KeptAliveFrames {
  const mounted = state.mounted.filter(id => ids.has(id));
  const recent = state.recent.filter(id => ids.has(id));
  if (mounted.length === state.mounted.length && recent.length === state.recent.length)
    return state;
  return { mounted, recent };
}
