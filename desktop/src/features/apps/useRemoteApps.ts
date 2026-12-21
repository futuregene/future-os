import type { AppsSnapshot } from "./appsClient";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { fetchRemoteApps } from "./remoteAppsCache";

/** A host capability that says the paired desktop can list its apps. */
export const REMOTE_APPS_FEATURE = "apps_v1";

/** The peer fields the remote app list needs; `RemotePeer` satisfies it. */
export interface RemoteAppsPeer {
  desktopId: string;
  connected: boolean;
  features: readonly string[];
}

export interface RemoteAppsState {
  /** Latest list per reachable desktop, keyed by desktopId. */
  snapshots: Readonly<Record<string, AppsSnapshot>>;
  /** True while at least one host's list is being read. */
  loading: boolean;
  /** Per-desktop failures, including a snapshot's own `error` field. */
  errors: Readonly<Record<string, string>>;
  reload: () => void;
}

function reachableAppPeers(peers: readonly RemoteAppsPeer[]): RemoteAppsPeer[] {
  const seen = new Set<string>();
  const reachable: RemoteAppsPeer[] = [];
  for (const peer of peers) {
    if (!peer.connected || !peer.features.includes(REMOTE_APPS_FEATURE) || seen.has(peer.desktopId))
      continue;
    seen.add(peer.desktopId);
    reachable.push(peer);
  }
  return reachable;
}

/**
 * The app lists of paired desktops, loaded on demand.
 *
 * The command palette needs remote apps while it is open, and only then: unlike
 * the local directory it is not a five-second poll, because every host read is
 * a network round trip and the list only matters while someone is searching.
 * The shared cache in `remoteAppsCache` coalesces overlapping reads with the
 * Apps view and with a quick reopen; a peer that is offline, lacks `apps_v1`,
 * rejects, or has no apps simply contributes nothing.
 */
export function useRemoteApps(
  peers: readonly RemoteAppsPeer[],
  enabled: boolean,
  active: boolean,
): RemoteAppsState {
  const [snapshots, setSnapshots] = useState<Record<string, AppsSnapshot>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [loading, setLoading] = useState(false);
  const aliveRef = useRef(true);
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const pendingRef = useRef(new Set<string>());

  const reachable = useMemo(() => reachableAppPeers(peers), [peers]);
  const reachableKey = reachable.map(peer => peer.desktopId).join("\0");
  const reachableRef = useRef(reachable);
  reachableRef.current = reachable;

  const load = useCallback(async (force = false) => {
    if (!aliveRef.current || !enabledRef.current)
      return;
    const targets = reachableRef.current;
    if (targets.length === 0)
      return;
    await Promise.all(targets.map(async (peer) => {
      const desktopId = peer.desktopId;
      if (pendingRef.current.has(desktopId))
        return;
      pendingRef.current.add(desktopId);
      if (aliveRef.current)
        setLoading(true);
      try {
        const next = await fetchRemoteApps(desktopId, force);
        if (!aliveRef.current || !enabledRef.current)
          return;
        setSnapshots((current) => {
          const previous = current[desktopId];
          if (previous && JSON.stringify(previous) === JSON.stringify(next))
            return current;
          return { ...current, [desktopId]: next };
        });
        const nextError = next.error ?? null;
        setErrors((current) => {
          if (nextError === null) {
            if (!(desktopId in current))
              return current;
            const rest = { ...current };
            delete rest[desktopId];
            return rest;
          }
          if (current[desktopId] === nextError)
            return current;
          return { ...current, [desktopId]: nextError };
        });
      }
      catch (caught) {
        if (!aliveRef.current || !enabledRef.current)
          return;
        const message = caught instanceof Error ? caught.message : String(caught);
        setErrors(current => (current[desktopId] === message ? current : { ...current, [desktopId]: message }));
        setSnapshots((current) => {
          if (!(desktopId in current))
            return current;
          const rest = { ...current };
          delete rest[desktopId];
          return rest;
        });
      }
      finally {
        pendingRef.current.delete(desktopId);
        if (aliveRef.current)
          setLoading(pendingRef.current.size > 0);
      }
    }));
  }, []);

  useEffect(() => {
    aliveRef.current = true;
    if (!enabled) {
      pendingRef.current.clear();
      setSnapshots({});
      setErrors({});
      setLoading(false);
      return () => {
        aliveRef.current = false;
      };
    }
    if (active && reachableKey.length > 0)
      void load(false);
    return () => {
      aliveRef.current = false;
    };
  }, [enabled, active, reachableKey, load]);

  const reload = useCallback(() => {
    void load(true);
  }, [load]);

  return { snapshots, loading, errors, reload };
}
