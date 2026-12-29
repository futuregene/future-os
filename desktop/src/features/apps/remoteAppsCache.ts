import type { AppsSnapshot } from "./appsClient";
import { listRemoteApps } from "../remote-peer/remotePeerClient";

/**
 * Short-lived cache for a remote desktop's app list.
 *
 * Two surfaces read the same list: the command palette while it is open, and
 * the Apps view when it switches to that desktop. Without a shared cache,
 * opening a remote app from the palette fetched the list twice in a row (once
 * for the rows, once for the page that opened the app), and every palette
 * reopen fetched it again. A short TTL keeps the list fresh enough for a
 * five-second-old app directory while coalescing those reads; `force` is for
 * explicit refreshes and mutations, which must see their own write.
 */
export const REMOTE_APPS_CACHE_TTL_MS = 10_000;

interface CachedRemoteApps {
  snapshot: AppsSnapshot;
  fetchedAt: number;
}

const cache = new Map<string, CachedRemoteApps>();
const inFlight = new Map<string, Promise<AppsSnapshot>>();

export async function fetchRemoteApps(desktopId: string, force = false): Promise<AppsSnapshot> {
  if (!desktopId)
    throw new Error("remote desktop id is empty");
  if (!force) {
    const cached = cache.get(desktopId);
    if (cached && Date.now() - cached.fetchedAt < REMOTE_APPS_CACHE_TTL_MS)
      return cached.snapshot;
  }
  // A read started before a mutation cannot confirm that mutation. Supersede
  // it and let ordinary readers join the new request, not the stale cache.
  if (force)
    cache.delete(desktopId);
  const pending = inFlight.get(desktopId);
  if (pending && !force)
    return pending;
  const request = listRemoteApps(desktopId)
    .then((snapshot) => {
      if (inFlight.get(desktopId) === request)
        cache.set(desktopId, { snapshot, fetchedAt: Date.now() });
      return snapshot;
    })
    .catch((caught) => {
      if (inFlight.get(desktopId) === request)
        cache.delete(desktopId);
      throw caught;
    })
    .finally(() => {
      if (inFlight.get(desktopId) === request)
        inFlight.delete(desktopId);
    });
  inFlight.set(desktopId, request);
  return request;
}

/** Drop cached lists (all, or one desktop). Used by tests and on fresh sessions. */
export function clearRemoteAppsCache(desktopId?: string): void {
  if (desktopId === undefined) {
    cache.clear();
    inFlight.clear();
  }
  else {
    cache.delete(desktopId);
    inFlight.delete(desktopId);
  }
}
