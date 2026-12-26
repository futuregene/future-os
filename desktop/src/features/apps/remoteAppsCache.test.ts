import type { AppsSnapshot } from "./appsClient";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { clearRemoteAppsCache, fetchRemoteApps } from "./remoteAppsCache";

const listRemoteApps = vi.fn<(desktopId: string) => Promise<AppsSnapshot>>();
vi.mock("../remote-peer/remotePeerClient", () => ({
  listRemoteApps: (desktopId: string) => listRemoteApps(desktopId),
}));

function snapshot(title: string): AppsSnapshot {
  return {
    apps: [{ hasBackend: false, id: "demo", pinned: false, status: "ok", title }],
    serverRunning: false,
    error: null,
  };
}

beforeEach(() => {
  clearRemoteAppsCache();
  listRemoteApps.mockReset();
});

describe("fetchRemoteApps", () => {
  it("coalesces concurrent reads for one desktop and reuses a fresh result", async () => {
    listRemoteApps.mockResolvedValue(snapshot("Demo"));
    const [first, second] = await Promise.all([
      fetchRemoteApps("desktop_a"),
      fetchRemoteApps("desktop_a"),
    ]);
    expect(listRemoteApps).toHaveBeenCalledTimes(1);
    expect(first).toBe(second);
    expect(first.apps[0]?.title).toBe("Demo");

    const cached = await fetchRemoteApps("desktop_a");
    expect(listRemoteApps).toHaveBeenCalledTimes(1);
    expect(cached).toBe(first);

    // Other desktops have their own cache entry.
    await fetchRemoteApps("desktop_b");
    expect(listRemoteApps.mock.calls.map(([desktopId]) => desktopId)).toEqual(["desktop_a", "desktop_b"]);
  });

  it("bypasses the cache on an explicit refresh and forgets failures", async () => {
    listRemoteApps.mockResolvedValueOnce(snapshot("First")).mockResolvedValueOnce(snapshot("Second"));
    await fetchRemoteApps("desktop_a");
    const forced = await fetchRemoteApps("desktop_a", true);
    expect(listRemoteApps).toHaveBeenCalledTimes(2);
    expect(forced.apps[0]?.title).toBe("Second");

    listRemoteApps.mockRejectedValueOnce(new Error("offline"));
    await expect(fetchRemoteApps("desktop_a", true)).rejects.toThrow("offline");
    // The failed read left no stale entry; the next read tries again.
    listRemoteApps.mockResolvedValueOnce(snapshot("Back"));
    const recovered = await fetchRemoteApps("desktop_a");
    expect(recovered.apps[0]?.title).toBe("Back");
    expect(listRemoteApps).toHaveBeenCalledTimes(4);
  });

  it("a post-mutation refresh supersedes an older pending list, even in the cache", async () => {
    let finish!: (value: AppsSnapshot) => void;
    listRemoteApps.mockReturnValueOnce(new Promise((resolve) => {
      finish = resolve;
    })).mockResolvedValueOnce(snapshot("After edit"));
    const earlier = fetchRemoteApps("desktop_a");
    const refresh = fetchRemoteApps("desktop_a", true);
    finish(snapshot("Before edit"));
    await earlier;
    expect((await refresh).apps[0]?.title).toBe("After edit");
    expect((await fetchRemoteApps("desktop_a")).apps[0]?.title).toBe("After edit");
  });

  it("can be cleared as a whole or per desktop", async () => {
    listRemoteApps.mockResolvedValue(snapshot("Demo"));
    await fetchRemoteApps("desktop_a");
    await fetchRemoteApps("desktop_b");
    clearRemoteAppsCache("desktop_a");
    await fetchRemoteApps("desktop_a");
    expect(listRemoteApps).toHaveBeenCalledTimes(3);
    await fetchRemoteApps("desktop_b");
    expect(listRemoteApps).toHaveBeenCalledTimes(3);
    clearRemoteAppsCache();
    await fetchRemoteApps("desktop_a");
    expect(listRemoteApps).toHaveBeenCalledTimes(4);
  });
});
