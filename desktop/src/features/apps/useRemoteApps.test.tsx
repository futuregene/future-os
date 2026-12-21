// @vitest-environment jsdom
import type { AppsSnapshot } from "./appsClient";
import type { RemoteAppsPeer } from "./useRemoteApps";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../test/renderHook";
import { clearRemoteAppsCache } from "./remoteAppsCache";
import { useRemoteApps } from "./useRemoteApps";

const listRemoteApps = vi.fn<(desktopId: string) => Promise<AppsSnapshot>>();
vi.mock("../remote-peer/remotePeerClient", () => ({
  listRemoteApps: (desktopId: string) => listRemoteApps(desktopId),
}));

function snapshot(id: string, title: string): AppsSnapshot {
  return {
    apps: [{
      description: `${title} description`,
      hasBackend: false,
      id,
      pinned: false,
      status: "ok",
      title,
    }],
    serverRunning: false,
    error: null,
  };
}

function emptySnapshot(): AppsSnapshot {
  return { apps: [], serverRunning: false, error: null };
}

function peer(desktopId: string, overrides: Partial<RemoteAppsPeer> = {}): RemoteAppsPeer {
  return {
    connected: true,
    desktopId,
    features: ["apps_v1", "apps_edit_v1"],
    ...overrides,
  };
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  clearRemoteAppsCache();
  listRemoteApps.mockReset();
});

describe("useRemoteApps", () => {
  it("loads every connected apps host once and reports loading, snapshots and errors", async () => {
    let resolveA!: (value: AppsSnapshot) => void;
    const pendingA = new Promise<AppsSnapshot>((resolve) => {
      resolveA = resolve;
    });
    listRemoteApps.mockImplementation(desktopId =>
      desktopId === "desktop_a" ? pendingA : Promise.resolve(snapshot("b", "Beta")));
    const peers = [
      peer("desktop_a"),
      peer("desktop_b"),
      peer("desktop_off", { connected: false }),
      peer("desktop_old", { features: ["apps_edit_v1"] }),
    ];
    const hook = renderHook(() => useRemoteApps(peers, true, true));
    await flush();
    expect(listRemoteApps.mock.calls.map(([desktopId]) => desktopId)).toEqual(["desktop_a", "desktop_b"]);
    expect(hook.current.loading).toBe(true);

    resolveA(snapshot("a", "Alpha"));
    await flush();
    expect(hook.current.loading).toBe(false);
    expect(hook.current.snapshots.desktop_a?.apps[0]?.title).toBe("Alpha");
    expect(hook.current.snapshots.desktop_b?.apps[0]?.title).toBe("Beta");
    expect(hook.current.errors).toEqual({});
    hook.unmount();
  });

  it("waits until apps are enabled and the palette is open, and ignores peers that cannot host apps", async () => {
    listRemoteApps.mockResolvedValue(snapshot("a", "Alpha"));
    let enabled = false;
    let active = true;
    let peers = [peer("desktop_a")];
    const hook = renderHook(() => useRemoteApps(peers, enabled, active));
    await flush();
    expect(listRemoteApps).not.toHaveBeenCalled();

    enabled = true;
    active = false;
    hook.rerender();
    await flush();
    expect(listRemoteApps).not.toHaveBeenCalled();

    active = true;
    peers = [peer("desktop_a", { connected: false })];
    hook.rerender();
    await flush();
    expect(listRemoteApps).not.toHaveBeenCalled();

    peers = [peer("desktop_a", { features: [] })];
    hook.rerender();
    await flush();
    expect(listRemoteApps).not.toHaveBeenCalled();

    peers = [peer("desktop_a")];
    hook.rerender();
    await flush();
    expect(listRemoteApps).toHaveBeenCalledTimes(1);
    expect(hook.current.snapshots.desktop_a?.apps).toHaveLength(1);
    hook.unmount();
  });

  it("coalesces duplicate peers, ignores poll ticks and reuses the cache across activation changes", async () => {
    listRemoteApps.mockResolvedValue(snapshot("a", "Alpha"));
    let active = true;
    let peers = [peer("desktop_a"), peer("desktop_a")];
    const hook = renderHook(() => useRemoteApps(peers, true, active));
    await flush();
    expect(listRemoteApps).toHaveBeenCalledTimes(1);

    // A new array identity from the peer poll is not a reason to re-read.
    peers = [peer("desktop_a")];
    hook.rerender();
    await flush();
    expect(listRemoteApps).toHaveBeenCalledTimes(1);

    // Reopening the palette inside the cache TTL reuses the list.
    active = false;
    hook.rerender();
    await flush();
    active = true;
    hook.rerender();
    await flush();
    expect(listRemoteApps).toHaveBeenCalledTimes(1);

    // An explicit reload bypasses the cache.
    await act(async () => {
      hook.current.reload();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listRemoteApps).toHaveBeenCalledTimes(2);
    hook.unmount();
  });

  it("reports a failed host without failing the others and clears its stale snapshot", async () => {
    listRemoteApps.mockImplementation(async (desktopId) => {
      if (desktopId === "desktop_bad")
        throw new Error("host unreachable");
      return snapshot("good", "Good");
    });
    const hook = renderHook(() => useRemoteApps([peer("desktop_bad"), peer("desktop_good")], true, true));
    await flush();
    expect(hook.current.errors.desktop_bad).toBe("host unreachable");
    expect(hook.current.snapshots.desktop_bad).toBeUndefined();
    expect(hook.current.snapshots.desktop_good?.apps[0]?.title).toBe("Good");
    expect(hook.current.loading).toBe(false);

    // An empty list is a valid answer, not an error.
    listRemoteApps.mockImplementation(async desktopId =>
      desktopId === "desktop_bad" ? emptySnapshot() : snapshot("good", "Good"));
    await act(async () => {
      hook.current.reload();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.errors.desktop_bad).toBeUndefined();
    expect(hook.current.snapshots.desktop_bad?.apps).toEqual([]);

    // A snapshot-level error is surfaced next to its list.
    listRemoteApps.mockResolvedValue({ apps: [], serverRunning: false, error: "apps.json is broken" });
    await act(async () => {
      hook.current.reload();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.errors.desktop_bad).toBe("apps.json is broken");
    expect(hook.current.errors.desktop_good).toBe("apps.json is broken");
    hook.unmount();
  });

  it("clears snapshots and errors when apps are switched off", async () => {
    listRemoteApps.mockResolvedValue(snapshot("a", "Alpha"));
    let enabled = true;
    const hook = renderHook(() => useRemoteApps([peer("desktop_a")], enabled, true));
    await flush();
    expect(hook.current.snapshots.desktop_a).toBeTruthy();

    enabled = false;
    hook.rerender();
    await flush();
    expect(hook.current.snapshots).toEqual({});
    expect(hook.current.errors).toEqual({});
    expect(hook.current.loading).toBe(false);
    hook.unmount();
  });
});
