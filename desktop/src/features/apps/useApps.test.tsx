import type { AppsSnapshot } from "./appsClient";
// @vitest-environment jsdom
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";
import { APPS_CHANGED_EVENT, notifyAppsChanged } from "./appsEvents";
import { useApps } from "./useApps";

const listApps = vi.fn<() => Promise<AppsSnapshot>>();
vi.mock("./appsClient", () => ({ listApps: () => listApps() }));

function snapshot(title: string): AppsSnapshot {
  return {
    apps: [{ id: "demo", title, hasBackend: false, pinned: false, status: "ok" }],
    serverRunning: false,
    error: null,
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  listApps.mockReset();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useApps", () => {
  it("does not poll while the apps view is off screen and loads on return", async () => {
    listApps.mockResolvedValue(snapshot("Demo"));
    let active = false;
    const hook = renderHook(() => useApps(true, active));
    expect(listApps).not.toHaveBeenCalled();

    active = true;
    hook.rerender();
    await flushAsync();
    expect(listApps).toHaveBeenCalledTimes(1);
    expect(hook.current.snapshot?.apps[0]?.title).toBe("Demo");

    // Leaving the view stops the timer: no scans in the background.
    active = false;
    hook.rerender();
    listApps.mockClear();
    await act(async () => {
      vi.advanceTimersByTime(20_000);
      await Promise.resolve();
    });
    expect(listApps).not.toHaveBeenCalled();

    // Coming back refreshes immediately instead of showing a stale list.
    active = true;
    hook.rerender();
    await flushAsync();
    expect(listApps).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  it("keeps the same snapshot object when a scan returns identical content", async () => {
    listApps.mockResolvedValue(snapshot("Demo"));
    const hook = renderHook(() => useApps(true, true));
    await flushAsync();
    const first = hook.current.snapshot;
    expect(first).not.toBeNull();

    await act(async () => {
      vi.advanceTimersByTime(6000);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listApps).toHaveBeenCalledTimes(2);
    expect(hook.current.snapshot).toBe(first);

    listApps.mockResolvedValue(snapshot("Renamed"));
    await act(async () => {
      vi.advanceTimersByTime(6000);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.snapshot).not.toBe(first);
    expect(hook.current.snapshot?.apps[0]?.title).toBe("Renamed");
    hook.unmount();
  });

  it("rescans immediately when another feature announces an app change", async () => {
    listApps.mockResolvedValue(snapshot("Demo"));
    const hook = renderHook(() => useApps(true, true));
    await flushAsync();
    expect(listApps).toHaveBeenCalledTimes(1);

    listApps.mockResolvedValue(snapshot("Saved from artifact"));
    await act(async () => {
      notifyAppsChanged();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listApps).toHaveBeenCalledTimes(2);
    expect(hook.current.snapshot?.apps[0]?.title).toBe("Saved from artifact");

    await act(async () => {
      window.dispatchEvent(new Event(APPS_CHANGED_EVENT));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listApps).toHaveBeenCalledTimes(3);
    hook.unmount();
  });

  it("skips the scan while the window is hidden and refreshes when it becomes visible", async () => {
    listApps.mockResolvedValue(snapshot("Demo"));
    const original = Object.getOwnPropertyDescriptor(document, "visibilityState");
    let state: DocumentVisibilityState = "hidden";
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
    try {
      const hook = renderHook(() => useApps(true, true));
      await flushAsync();
      expect(listApps).not.toHaveBeenCalled();

      await act(async () => {
        vi.advanceTimersByTime(6000);
        await Promise.resolve();
      });
      expect(listApps).not.toHaveBeenCalled();

      state = "visible";
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(listApps).toHaveBeenCalledTimes(1);
      hook.unmount();
    }
    finally {
      if (original)
        Object.defineProperty(document, "visibilityState", original);
      else
        delete (document as unknown as { visibilityState?: unknown }).visibilityState;
    }
  });
});
