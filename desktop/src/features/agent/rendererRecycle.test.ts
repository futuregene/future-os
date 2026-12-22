// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { saveComposerDraft } from "./composerDraft";
import {
  activeRunThreadIds,
  decideRendererRecycle,
  isPendingRendererRecycleFresh,
  isRendererRecycleIdle,
  loadUnsentComposerDraft,
  olderHistoryPagesLoaded,
  recordOlderHistoryPage,
  RENDERER_RECYCLE_MIN_OLDER_PAGES,
  RENDERER_RECYCLE_SWITCH_GRACE_MS,
  resetRendererRecycleTracking,
  setThreadStopping,
  stoppingThreadIds,
  streamingThreadIds,
} from "./rendererRecycle";

const IDLE = {
  streamingThreadIds: [],
  activeRunThreadIds: [],
  stoppingThreadIds: [],
  hasActiveApproval: false,
  hasPendingPrompt: false,
  hasActiveDraft: false,
  hasDepartedDraft: false,
  localThreadVisible: true,
  overlayOpen: false,
};

beforeEach(() => {
  resetRendererRecycleTracking();
  sessionStorage.clear();
});

describe("older history page tracker", () => {
  it("counts successful older pages per conversation, ignoring empty ids", () => {
    recordOlderHistoryPage("long");
    recordOlderHistoryPage("long");
    recordOlderHistoryPage("short");
    recordOlderHistoryPage(null);
    recordOlderHistoryPage(undefined);
    expect(olderHistoryPagesLoaded("long")).toBe(2);
    expect(olderHistoryPagesLoaded("short")).toBe(1);
    expect(olderHistoryPagesLoaded("other")).toBe(0);
    expect(olderHistoryPagesLoaded(null)).toBe(0);
  });

  it("tracks stop-confirmation windows by conversation", () => {
    setThreadStopping("t1", true);
    expect(stoppingThreadIds()).toEqual(["t1"]);
    setThreadStopping("t1", false);
    expect(stoppingThreadIds()).toEqual([]);
    setThreadStopping(null, true);
    expect(stoppingThreadIds()).toEqual([]);
  });
});

describe("run/streaming status projection", () => {
  it("treats only non-settled runs as active, ignoring synthetic legacy history placeholders", () => {
    expect(activeRunThreadIds({
      done: { status: "completed" },
      failed: { status: "failed" },
      cancelled: { status: "cancelled" },
      queued: { status: "queued" },
      running: { status: "running", runId: "3f163ab7-3e17-4d0c-9b3c-9f4d4b0a9d5e" },
      approval: { status: "waiting_approval" },
      importedLong: { status: "running", runId: "history:long:msg-9987" },
      importedShort: { status: "running", runId: "history:short:msg-3" },
      missing: undefined,
    })).toEqual(["queued", "running", "approval"]);
    expect(streamingThreadIds({ a: true, b: false, c: undefined })).toEqual(["a"]);
  });
});

describe("conservative idle verdict", () => {
  it("is idle only when every busy signal is clear", () => {
    expect(isRendererRecycleIdle(IDLE)).toBe(true);
    const busyCases = [
      { streamingThreadIds: ["long"] },
      { activeRunThreadIds: ["other"] },
      { stoppingThreadIds: ["short"] },
      { hasActiveApproval: true },
      { hasPendingPrompt: true },
      { hasActiveDraft: true },
      { hasDepartedDraft: true },
      { localThreadVisible: false },
      { overlayOpen: true },
    ];
    for (const override of busyCases) {
      expect(isRendererRecycleIdle({ ...IDLE, ...override })).toBe(false);
    }
  });

  it("only treats a stored, non-empty composer draft as unsent input", () => {
    expect(loadUnsentComposerDraft("short")).toBe(false);
    saveComposerDraft("short", { text: "   " });
    expect(loadUnsentComposerDraft("short")).toBe(false);
    saveComposerDraft("short", { text: "half typed" });
    expect(loadUnsentComposerDraft("short")).toBe(true);
    expect(loadUnsentComposerDraft("long")).toBe(false);
    expect(loadUnsentComposerDraft(null)).toBe(false);
  });
});

describe("decideRendererRecycle", () => {
  const base = {
    isMacOS: true,
    fromThreadId: "long",
    toThreadId: "short",
    fromOlderPages: RENDERER_RECYCLE_MIN_OLDER_PAGES,
    idle: true,
    inFlight: false,
  };

  it("requests only for a macOS switch away from a deeply paged idle conversation", () => {
    expect(decideRendererRecycle(base)).toEqual({ action: "request" });
    expect(decideRendererRecycle({ ...base, isMacOS: false })).toEqual({ action: "skip", reason: "unsupported-platform" });
    expect(decideRendererRecycle({ ...base, fromThreadId: null })).toEqual({ action: "skip", reason: "no-switch" });
    expect(decideRendererRecycle({ ...base, toThreadId: null })).toEqual({ action: "skip", reason: "no-switch" });
    expect(decideRendererRecycle({ ...base, toThreadId: "long" })).toEqual({ action: "skip", reason: "no-switch" });
    expect(decideRendererRecycle({ ...base, fromOlderPages: RENDERER_RECYCLE_MIN_OLDER_PAGES - 1 }))
      .toEqual({ action: "skip", reason: "not-deeply-paged" });
    expect(decideRendererRecycle({ ...base, fromOlderPages: 30 })).toEqual({ action: "request" });
    expect(decideRendererRecycle({ ...base, idle: false })).toEqual({ action: "skip", reason: "busy" });
    expect(decideRendererRecycle({ ...base, inFlight: true })).toEqual({ action: "skip", reason: "in-flight" });
  });

  it("keeps a switch candidate only while still on target inside the grace window", () => {
    const pending = { fromThreadId: "long", toThreadId: "short", fromOlderPages: 30, switchedAtMs: 1_000 };
    expect(isPendingRendererRecycleFresh(pending, 1_000, "short")).toBe(true);
    expect(isPendingRendererRecycleFresh(pending, 1_000 + RENDERER_RECYCLE_SWITCH_GRACE_MS, "short")).toBe(true);
    expect(isPendingRendererRecycleFresh(pending, 1_000 + RENDERER_RECYCLE_SWITCH_GRACE_MS + 1, "short")).toBe(false);
    expect(isPendingRendererRecycleFresh(pending, 1_500, "long")).toBe(false);
    expect(isPendingRendererRecycleFresh(pending, 1_500, null)).toBe(false);
    expect(isPendingRendererRecycleFresh(null, 1_500, "short")).toBe(false);
    expect(isPendingRendererRecycleFresh(pending, 999, "short")).toBe(false);
  });
});
