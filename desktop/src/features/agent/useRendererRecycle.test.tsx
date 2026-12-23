// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../test/renderHook";
import { saveComposerDraft } from "./composerDraft";
import { recordOlderHistoryPage, resetRendererRecycleTracking } from "./rendererRecycle";
import { useRendererRecycle } from "./useRendererRecycle";

const mocks = vi.hoisted(() => ({
  request: vi.fn(async () => ({
    status: "recycled" as const,
    reason: null,
    oldPid: 100,
    newPid: 101,
    fallbackReload: false,
    recovered: true,
    elapsedMs: 120,
  })),
}));

vi.mock("../../integrations/storage/rendererRecycle", () => ({
  requestRendererRecycle: mocks.request,
}));

function input(overrides: Record<string, unknown> = {}) {
  return {
    activeThreadId: "long" as string | null,
    isMacOS: true,
    localThreadVisible: true,
    overlayOpen: false,
    streamingThreadIds: [] as string[],
    activeRunThreadIds: [] as string[],
    stoppingThreadIds: [] as string[],
    hasActiveApproval: false,
    hasPendingPrompt: false,
    onDiagnostic: vi.fn(),
    ...overrides,
  };
}

beforeEach(() => {
  resetRendererRecycleTracking();
  sessionStorage.clear();
  mocks.request.mockClear();
});

describe("useRendererRecycle", () => {
  it("requests once after leaving a deeply paged conversation while idle", () => {
    for (let i = 0; i < 30; i += 1)
      recordOlderHistoryPage("long");
    let props = input();
    const h = renderHook(() => useRendererRecycle(props));
    expect(mocks.request).not.toHaveBeenCalled();
    props = input({ activeThreadId: "short" });
    h.rerender();
    expect(mocks.request).toHaveBeenCalledTimes(1);
    expect(mocks.request).toHaveBeenCalledWith({
      fromThreadId: "long",
      toThreadId: "short",
      fromOlderPages: 30,
      idle: true,
    });
    // Further renders do not repeat the request.
    props = input({ activeThreadId: "short", streamingThreadIds: [] });
    h.rerender();
    expect(mocks.request).toHaveBeenCalledTimes(1);
    h.unmount();
  });

  it("waits for a busy shell to become idle, then requests within the switch window", () => {
    for (let i = 0; i < 12; i += 1)
      recordOlderHistoryPage("long");
    let props = input();
    const h = renderHook(() => useRendererRecycle(props));
    props = input({ activeThreadId: "short", hasActiveApproval: true });
    h.rerender();
    expect(mocks.request).not.toHaveBeenCalled();
    props = input({ activeThreadId: "short" });
    h.rerender();
    expect(mocks.request).toHaveBeenCalledTimes(1);
    h.unmount();
  });

  it("does not request when the switch is shallow, off-macOS, drafted or non-local", () => {
    recordOlderHistoryPage("long");
    let props = input();
    const h = renderHook(() => useRendererRecycle(props));
    props = input({ activeThreadId: "short" });
    h.rerender();
    expect(mocks.request).not.toHaveBeenCalled();
    h.unmount();

    for (let i = 0; i < 10; i += 1)
      recordOlderHistoryPage("long");
    saveComposerDraft("short", { text: "draft" });
    props = input({ activeThreadId: "long" });
    const h2 = renderHook(() => useRendererRecycle(props));
    props = input({ activeThreadId: "short" });
    h2.rerender();
    expect(mocks.request).not.toHaveBeenCalled();
    h2.unmount();

    sessionStorage.clear();
    props = input({ activeThreadId: "long", isMacOS: false });
    const h3 = renderHook(() => useRendererRecycle(props));
    props = input({ activeThreadId: "short", isMacOS: false });
    h3.rerender();
    expect(mocks.request).not.toHaveBeenCalled();
    h3.unmount();
  });

  it("expires a candidate when the shell stays busy past the grace window", () => {
    for (let i = 0; i < 10; i += 1)
      recordOlderHistoryPage("long");
    let props = input();
    const h = renderHook(() => useRendererRecycle(props));
    const realNow = Date.now;
    const start = realNow();
    let now = start;
    Date.now = () => now;
    try {
      props = input({ activeThreadId: "short", streamingThreadIds: ["other"] });
      h.rerender();
      now = start + 20_000;
      props = input({ activeThreadId: "short" });
      act(() => h.rerender());
      expect(mocks.request).not.toHaveBeenCalled();
    }
    finally {
      Date.now = realNow;
      h.unmount();
    }
  });
});
