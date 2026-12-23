import type { AppWidgetEntry } from "./appsClient";
// @vitest-environment jsdom
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";
import { clearAppWidgetCache, useAppWidgets, WIDGET_BATCH_SIZE, WIDGET_REFRESH_MS } from "./useAppWidgets";

const appWidgetSummaries = vi.fn<(ids: string[]) => Promise<AppWidgetEntry[]>>();
vi.mock("./appsClient", () => ({
  appWidgetSummaries: (ids: string[]) => appWidgetSummaries(ids),
}));

function summary(appId: string, cpu: number) {
  return {
    appId,
    metrics: [{ label: "CPU", value: `${cpu}%` }],
    updatedAt: 1_700_000_000_000,
    fetchedAt: 1_700_000_000_000,
  };
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  clearAppWidgetCache();
  appWidgetSummaries.mockReset();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useAppWidgets", () => {
  it("batch-loads listed widgets, polls slowly and never polls with no widget apps", async () => {
    appWidgetSummaries.mockResolvedValue([{ appId: "system-monitor", summary: summary("system-monitor", 12) }]);
    const ids = ["system-monitor", "trade-os", "system-monitor"];
    const hook = renderHook(() => useAppWidgets(true, true, ids));
    await flushAsync();
    expect(appWidgetSummaries).toHaveBeenCalledTimes(1);
    expect(appWidgetSummaries).toHaveBeenLastCalledWith(["system-monitor", "trade-os"]);
    expect(hook.current.widgets["system-monitor"]?.summary?.metrics[0]).toEqual({ label: "CPU", value: "12%" });

    // Nothing polls before the slow refresh interval elapses.
    await act(async () => {
      vi.advanceTimersByTime(WIDGET_REFRESH_MS - 1_000);
      await Promise.resolve();
    });
    expect(appWidgetSummaries).toHaveBeenCalledTimes(1);
    await act(async () => {
      vi.advanceTimersByTime(1_000);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(appWidgetSummaries).toHaveBeenCalledTimes(2);
    hook.unmount();

    appWidgetSummaries.mockClear();
    const empty = renderHook(() => useAppWidgets(true, true, []));
    await flushAsync();
    await act(async () => {
      vi.advanceTimersByTime(WIDGET_REFRESH_MS * 3);
      await Promise.resolve();
    });
    expect(appWidgetSummaries).not.toHaveBeenCalled();
    empty.unmount();
  });

  it("skips hidden-window refresh and reloads when visible again", async () => {
    appWidgetSummaries.mockResolvedValue([{ appId: "a", summary: summary("a", 1) }]);
    const original = Object.getOwnPropertyDescriptor(document, "visibilityState");
    let state: DocumentVisibilityState = "hidden";
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
    try {
      const hook = renderHook(() => useAppWidgets(true, true, ["a"]));
      await flushAsync();
      expect(appWidgetSummaries).not.toHaveBeenCalled();

      state = "visible";
      await act(async () => {
        document.dispatchEvent(new Event("visibilitychange"));
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(appWidgetSummaries).toHaveBeenCalledTimes(1);
      expect(hook.current.widgets.a?.summary?.metrics[0]?.value).toBe("1%");
      hook.unmount();
    }
    finally {
      if (original)
        Object.defineProperty(document, "visibilityState", original);
      else
        delete (document as unknown as { visibilityState?: unknown }).visibilityState;
    }
  });

  it("keeps the last summary when a refresh fails and reports an initial failure", async () => {
    appWidgetSummaries.mockResolvedValueOnce([{ appId: "a", summary: summary("a", 1) }]);
    const hook = renderHook(() => useAppWidgets(true, true, ["a"]));
    await flushAsync();
    expect(hook.current.widgets.a?.summary?.metrics[0]?.value).toBe("1%");

    appWidgetSummaries.mockRejectedValueOnce(new Error("host down"));
    await act(async () => {
      hook.current.refresh();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.widgets.a?.summary?.metrics[0]?.value).toBe("1%");
    expect(hook.current.widgets.a?.error).toBe("host down");
    hook.unmount();

    clearAppWidgetCache();
    appWidgetSummaries.mockResolvedValueOnce([{ appId: "b", error: "widget route returned 500" }]);
    const failed = renderHook(() => useAppWidgets(true, true, ["b"]));
    await flush();
    expect(failed.current.widgets.b?.summary).toBeUndefined();
    expect(failed.current.widgets.b?.error).toContain("500");
    failed.unmount();
  });

  it("reuses cached summaries across remounts immediately", async () => {
    appWidgetSummaries.mockResolvedValue([{ appId: "a", summary: summary("a", 7) }]);
    const first = renderHook(() => useAppWidgets(true, true, ["a"]));
    await flushAsync();
    expect(first.current.widgets.a?.summary?.metrics[0]?.value).toBe("7%");
    first.unmount();

    appWidgetSummaries.mockClear();
    appWidgetSummaries.mockReturnValue(new Promise(() => {}));
    const second = renderHook(() => useAppWidgets(true, true, ["a"]));
    // Seeded from the shared cache before the new batch resolves.
    expect(second.current.widgets.a?.summary?.metrics[0]?.value).toBe("7%");
    expect(appWidgetSummaries).toHaveBeenCalledTimes(1);
    second.unmount();
  });

  it("reads a remote desktop batch in its own cache scope", async () => {
    appWidgetSummaries.mockResolvedValue([{ appId: "shared", summary: summary("shared", 1) }]);
    const local = renderHook(() => useAppWidgets(true, true, ["shared"]));
    await flushAsync();
    expect(local.current.widgets.shared?.summary?.metrics[0]?.value).toBe("1%");
    local.unmount();

    const remoteFetch = vi.fn(async () => [
      { appId: "shared", summary: summary("shared", 9) },
    ]);
    const remote = renderHook(() =>
      useAppWidgets(true, true, ["shared"], { scope: "desktop_a", fetch: remoteFetch }));
    // The local summary must not seed another desktop's card.
    expect(remote.current.widgets.shared?.summary).toBeUndefined();
    await flushAsync();
    expect(remoteFetch).toHaveBeenCalledWith(["shared"]);
    expect(remote.current.widgets.shared?.summary?.metrics[0]?.value).toBe("9%");
    remote.unmount();

    remoteFetch.mockReturnValue(new Promise(() => {}));
    const again = renderHook(() =>
      useAppWidgets(true, true, ["shared"], { scope: "desktop_a", fetch: remoteFetch }));
    expect(again.current.widgets.shared?.summary?.metrics[0]?.value).toBe("9%");
    await flushAsync();
    expect(remoteFetch).toHaveBeenCalledTimes(2);
    again.unmount();
  });

  it("splits more than 32 widget ids into bounded batches and keeps partial results", async () => {
    const ids = Array.from({ length: 35 }, (_, index) => `app-${index}`);
    const remoteFetch = vi.fn(async (batch: string[]) => {
      if (batch.length < WIDGET_BATCH_SIZE)
        throw new Error("second batch failed");
      return batch.map(id => ({ appId: id, summary: summary(id, 8) }));
    });
    const hook = renderHook(() =>
      useAppWidgets(true, true, ids, { scope: "desktop_batch", fetch: remoteFetch }));
    await flushAsync();
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(remoteFetch).toHaveBeenCalledTimes(2);
    expect(remoteFetch.mock.calls.map(call => call[0].length).sort((a, b) => b - a)).toEqual([32, 3]);
    expect(hook.current.widgets["app-0"]?.summary?.metrics[0]?.value).toBe("8%");
    expect(hook.current.widgets["app-33"]?.summary?.metrics[0]?.value).toBe("8%");
    expect(hook.current.widgets["app-7"]?.summary).toBeUndefined();
    expect(hook.current.widgets["app-7"]?.error).toBe("second batch failed");
    hook.unmount();
  });

  it("keeps a remote desktop's last summary when its batch fails", async () => {
    const remoteFetch = vi.fn(async () => [
      { appId: "shared", summary: summary("shared", 4) },
    ]);
    const hook = renderHook(() =>
      useAppWidgets(true, true, ["shared"], { scope: "desktop_a", fetch: remoteFetch }));
    await flushAsync();
    expect(hook.current.widgets.shared?.summary?.metrics[0]?.value).toBe("4%");

    remoteFetch.mockRejectedValueOnce(new Error("desktop is offline"));
    await act(async () => {
      hook.current.refresh();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(hook.current.widgets.shared?.summary?.metrics[0]?.value).toBe("4%");
    expect(hook.current.widgets.shared?.error).toBe("desktop is offline");
    hook.unmount();
  });
});
