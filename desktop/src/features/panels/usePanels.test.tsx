import type { PanelsSnapshot } from "./panelsClient";
// @vitest-environment jsdom
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";
import { usePanels } from "./usePanels";

const listPanels = vi.fn<() => Promise<PanelsSnapshot>>();
vi.mock("./panelsClient", () => ({ listPanels: () => listPanels() }));

function snapshot(title: string): PanelsSnapshot {
  return {
    panels: [{ id: "demo", title, hasBackend: false, pinned: false, status: "ok" }],
    serverRunning: false,
    error: null,
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  listPanels.mockReset();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("usePanels", () => {
  it("does not poll while the panels view is off screen and loads on return", async () => {
    listPanels.mockResolvedValue(snapshot("Demo"));
    let active = false;
    const hook = renderHook(() => usePanels(true, active));
    expect(listPanels).not.toHaveBeenCalled();

    active = true;
    hook.rerender();
    await flushAsync();
    expect(listPanels).toHaveBeenCalledTimes(1);
    expect(hook.current.snapshot?.panels[0]?.title).toBe("Demo");

    // Leaving the view stops the timer: no scans in the background.
    active = false;
    hook.rerender();
    listPanels.mockClear();
    await act(async () => {
      vi.advanceTimersByTime(20_000);
      await Promise.resolve();
    });
    expect(listPanels).not.toHaveBeenCalled();

    // Coming back refreshes immediately instead of showing a stale list.
    active = true;
    hook.rerender();
    await flushAsync();
    expect(listPanels).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  it("keeps the same snapshot object when a scan returns identical content", async () => {
    listPanels.mockResolvedValue(snapshot("Demo"));
    const hook = renderHook(() => usePanels(true, true));
    await flushAsync();
    const first = hook.current.snapshot;
    expect(first).not.toBeNull();

    await act(async () => {
      vi.advanceTimersByTime(6000);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listPanels).toHaveBeenCalledTimes(2);
    expect(hook.current.snapshot).toBe(first);

    listPanels.mockResolvedValue(snapshot("Renamed"));
    await act(async () => {
      vi.advanceTimersByTime(6000);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.snapshot).not.toBe(first);
    expect(hook.current.snapshot?.panels[0]?.title).toBe("Renamed");
    hook.unmount();
  });

  it("skips the scan while the window is hidden and refreshes when it becomes visible", async () => {
    listPanels.mockResolvedValue(snapshot("Demo"));
    const original = Object.getOwnPropertyDescriptor(document, "visibilityState");
    let state: DocumentVisibilityState = "hidden";
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
    try {
      const hook = renderHook(() => usePanels(true, true));
      await flushAsync();
      expect(listPanels).not.toHaveBeenCalled();

      await act(async () => {
        vi.advanceTimersByTime(6000);
        await Promise.resolve();
      });
      expect(listPanels).not.toHaveBeenCalled();

      state = "visible";
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(listPanels).toHaveBeenCalledTimes(1);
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
