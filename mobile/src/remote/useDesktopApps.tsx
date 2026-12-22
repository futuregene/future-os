import { useCallback, useEffect, useMemo, useState } from "react";
import { loadAppsCatalogCache, saveAppsCatalogCache } from "./appsCatalogCache";
import { DesktopScope, useRemoteControls } from "./RemoteContext";
import type { RemoteAppSnapshot, RemoteAppSummary } from "./appTypes";
import type { PairedDesktop } from "./types";

export interface DeviceAppsState {
  ready: boolean;
  /** Whether that desktop advertises remote apps (`apps_v1`). */
  supported: boolean;
  workspaceId?: string | null;
  apps: RemoteAppSummary[];
  error: string | null;
  /** True when these rows came from the last known offline catalogue. */
  offline?: boolean;
}

/**
 * A paired desktop's app catalogue, read through that machine's own runtime.
 *
 * One probe is mounted per paired desktop; callers keep every machine that
 * advertises `apps_v1` (even when its catalogue is empty), which is what the
 * device dropdown offers and what decides whether the Apps entry is reachable. The probe sits inside
 * `DesktopScope` so the read goes down that machine's connection rather than the
 * active one.
 */
export function AppsProbe({ desktopId, reload, onResult }: {
  desktopId: string;
  reload: number;
  onResult(desktopId: string, state: DeviceAppsState): void;
}) {
  const { listApps, capabilities, desktopOnline } = useRemoteControls();
  const supported = capabilities?.has("apps_v1") ?? false;
  useEffect(() => {
    let alive = true;
    const fallback = (error: string | null) => loadAppsCatalogCache(desktopId).then((cached) => {
      if (!alive) return;
      if (cached) {
        onResult(desktopId, {
          ready: true,
          supported,
          apps: cached.snapshot.apps,
          workspaceId: cached.snapshot.workspaceId,
          error: null,
          offline: true,
        });
      } else {
        onResult(desktopId, { ready: true, supported, apps: [], error });
      }
    });
    if (!supported) {
      onResult(desktopId, { ready: true, supported, apps: [], error: null });
      return () => { alive = false; };
    }
    if (!desktopOnline) {
      void fallback(null);
      return () => { alive = false; };
    }
    listApps()
      .then((snapshot: RemoteAppSnapshot) => {
        if (!alive) return;
        void saveAppsCatalogCache(desktopId, snapshot);
        onResult(desktopId, {
          ready: true,
          supported: true,
          apps: snapshot.apps,
          workspaceId: snapshot.workspaceId,
          error: snapshot.error ?? null,
          offline: false,
        });
      })
      .catch((caught: unknown) => {
        if (!alive) return;
        void fallback(caught instanceof Error ? caught.message : String(caught));
      });
    return () => { alive = false; };
  }, [desktopId, supported, desktopOnline, listApps, reload, onResult]);
  return null;
}

/** Mount the per-desktop probes, one inside each machine's own scope. */
export function DesktopAppsProbes({ desktops, refreshVersions, onResult }: {
  desktops: PairedDesktop[];
  refreshVersions: Record<string, number>;
  onResult(desktopId: string, state: DeviceAppsState): void;
}) {
  return <>
    {desktops.map(desktop => (
      <DesktopScope key={desktop.desktopId} desktopId={desktop.desktopId}>
        <AppsProbe
          desktopId={desktop.desktopId}
          reload={refreshVersions[desktop.desktopId] ?? 0}
          onResult={onResult}
        />
      </DesktopScope>
    ))}
  </>;
}

/**
 * Probe every paired desktop's app catalogue and keep the results by machine.
 *
 * Shared by the Apps screen and the conversation list's More menu, so both read
 * the same probe and both agree on which machines actually have apps.
 */
export function useDesktopAppsCatalog() {
  const remote = useRemoteControls();
  const [appsByDesktop, setAppsByDesktop] = useState<Record<string, DeviceAppsState>>({});
  const [refreshVersions, setRefreshVersions] = useState<Record<string, number>>({});

  const handleProbeResult = useCallback((desktopId: string, state: DeviceAppsState) => {
    setAppsByDesktop(current => {
      const previous = current[desktopId];
      if (
        previous
        && previous.ready === state.ready
        && previous.supported === state.supported
        && previous.error === state.error
        && previous.offline === state.offline
        && previous.workspaceId === state.workspaceId
        && previous.apps === state.apps
      ) return current;
      return { ...current, [desktopId]: state };
    });
  }, []);

  const refreshDesktop = useCallback((desktopId: string) => {
    setRefreshVersions(current => ({
      ...current,
      [desktopId]: (current[desktopId] ?? 0) + 1,
    }));
  }, []);

  // A desktop that advertises apps is offered even with an empty list: its
  // empty state is where a first app gets created for that machine.
  const eligible = useMemo(
    () => remote.desktops.filter(desktop => appsByDesktop[desktop.desktopId]?.supported === true),
    [appsByDesktop, remote.desktops],
  );
  const probing = remote.desktops.some(desktop => !appsByDesktop[desktop.desktopId]?.ready);

  return {
    appsByDesktop,
    refreshVersions,
    handleProbeResult,
    refreshDesktop,
    eligible,
    probing,
  };
}
