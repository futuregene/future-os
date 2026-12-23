import type { AppSummary } from "./appsClient";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  appDoctor,
  appHistory,
  applyAppsEnabled,
  appMemoryStatus,
  appsSetupStatus,
  appStatus,
  appThreadContext,
  appWidgetSummaries,
  ensureAppWorkspace,
  listApps,
  matchApps,
  moveApp,
  openApp,
  orderApps,
  removeApp,
  restartApps,
  rollbackApp,
  saveArtifactAsApp,
  setAppPinned,
  updateAppMeta,
  warmApps,
} from "./appsClient";

const invokeCommand = vi.hoisted(() => vi.fn<(command: string, args?: unknown) => Promise<unknown>>());
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (command: string, args?: unknown) => invokeCommand(command, args),
}));

/**
 * The list's ordering and search are pure, so they are asserted without a
 * renderer: every question a reader has about "why is this card here" is
 * answered by these two functions.
 */

function app(id: string, over: Partial<AppSummary> = {}): AppSummary {
  return {
    id,
    title: id,
    description: null,
    icon: null,
    hasBackend: true,
    pinned: false,
    status: "ok",
    lastOpened: null,
    ...over,
  };
}

function ids(apps: AppSummary[]): string[] {
  return apps.map(entry => entry.id);
}

it("keeps the supervisor's order and only groups pinned cards first", () => {
  const ordered = orderApps([
    app("alpha"),
    app("pinned", { pinned: true }),
    app("beta"),
  ]);
  expect(ids(ordered)).toEqual(["pinned", "alpha", "beta"]);
});

it("does not re-sort unpinned cards by lastOpened, so a dragged order survives", () => {
  const ordered = orderApps([
    app("dragged-first", { lastOpened: 1 }),
    app("dragged-second", { lastOpened: 9 }),
  ]);
  expect(ids(ordered)).toEqual(["dragged-first", "dragged-second"]);
});

it("never mutates the array it is handed", () => {
  const input = [app("b"), app("a")];
  orderApps(input);
  expect(ids(input)).toEqual(["b", "a"]);
});

it("is stable across a re-scan: equal apps keep their relative order", () => {
  // A rescan hands the same set back in filesystem order; the visible order must
  // not shuffle because two apps happen to share a title and an open time.
  const first = orderApps([app("x"), app("y")]);
  const second = orderApps([app("y"), app("x")]);
  expect(ids(first)).toEqual(["x", "y"]);
  expect(ids(second)).toEqual(["y", "x"]);
});

it("searches id, title and description, case- and space-insensitively", () => {
  const apps = [
    app("system-monitor", { title: "系统资源", description: "CPU and memory" }),
    app("trade-os", { title: "Trade OS", description: "行情与自选股" }),
    app("nebula", { title: "Nebula" }),
  ];
  expect(ids(matchApps(apps, "MONITOR"))).toEqual(["system-monitor"]);
  expect(ids(matchApps(apps, "  trade  "))).toEqual(["trade-os"]);
  expect(ids(matchApps(apps, "行情"))).toEqual(["trade-os"]);
  expect(ids(matchApps(apps, "cpu"))).toEqual(["system-monitor"]);
  expect(matchApps(apps, "nothing-matches")).toEqual([]);
});

it("shows every app for an empty or blank query", () => {
  const apps = [app("a"), app("b")];
  expect(matchApps(apps, "")).toBe(apps);
  expect(matchApps(apps, "   ")).toBe(apps);
});

describe("supervisor commands", () => {
  beforeEach(() => invokeCommand.mockReset());

  it("passes card actions to their supervisor command with exact arguments", async () => {
    invokeCommand.mockResolvedValue(undefined);
    await setAppPinned("system-monitor", true);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_set_pinned", { id: "system-monitor", pinned: true });

    await moveApp("trade-os", false, 2);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_move", { id: "trade-os", pinned: false, index: 2 });

    await updateAppMeta("trade-os", "Trade OS", null);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_update_meta", {
      id: "trade-os",
      title: "Trade OS",
      description: null,
    });

    const report = { id: "trade-os", directory: "/a/trade-os", workspaceDeleted: true, conversationsDeleted: 2, tasksDeleted: 1 };
    invokeCommand.mockResolvedValueOnce(report);
    await expect(removeApp("trade-os")).resolves.toBe(report);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_remove", { id: "trade-os" });

    invokeCommand.mockResolvedValueOnce("weekly-digest-2");
    await expect(saveArtifactAsApp("Weekly digest", "<h1>Hi</h1>")).resolves.toBe("weekly-digest-2");
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_save_as_app", {
      title: "Weekly digest",
      html: "<h1>Hi</h1>",
    });
  });

  it("batch-fetches widget summaries for the listed apps", async () => {
    const entries = [{ appId: "system-monitor", summary: { appId: "system-monitor", metrics: [], fetchedAt: 1 }, error: null }];
    invokeCommand.mockResolvedValueOnce(entries);
    await expect(appWidgetSummaries(["system-monitor"])).resolves.toBe(entries);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_widget_summaries", { ids: ["system-monitor"] });
  });

  it("opens a app with the theme on screen and returns the session URL", async () => {
    invokeCommand.mockResolvedValueOnce("http://127.0.0.1:9/a/demo/#__token=x");
    await expect(openApp("demo", "light")).resolves.toBe("http://127.0.0.1:9/a/demo/#__token=x");
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "demo", theme: "light" });
  });

  it("forwards list, restart, doctor and setup calls", async () => {
    const snapshot = { apps: [], serverRunning: false };
    invokeCommand.mockResolvedValueOnce(snapshot);
    await expect(listApps()).resolves.toBe(snapshot);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_list", undefined);

    invokeCommand.mockResolvedValueOnce({ url: "http://127.0.0.1:9", port: 9 });
    await expect(restartApps()).resolves.toEqual({ url: "http://127.0.0.1:9", port: 9 });
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_restart", undefined);

    invokeCommand.mockResolvedValueOnce({ root: "/r", runtimePath: "/t", interpreter: null, server: null, log: "" });
    await appDoctor();
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_doctor", undefined);

    invokeCommand.mockResolvedValueOnce({ totalBytes: 100, availableBytes: 5, underPressure: true });
    await expect(appMemoryStatus()).resolves.toEqual({ totalBytes: 100, availableBytes: 5, underPressure: true });
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_memory_status", undefined);

    const status = { server: { running: true, pid: 1, port: 2, startedAt: 3 }, apps: [] };
    invokeCommand.mockResolvedValueOnce(status);
    await expect(appStatus()).resolves.toBe(status);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_status", { ids: null });

    invokeCommand.mockResolvedValueOnce(status);
    await appStatus(["demo"]);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_status", { ids: ["demo"] });

    invokeCommand.mockResolvedValueOnce({ enabled: true, skillInstalled: true, apps: 2, defaultsInstalled: [] });
    await appsSetupStatus(true);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_setup_status", { enabled: true });

    invokeCommand.mockResolvedValueOnce({ enabled: false, skillInstalled: false, apps: 0, defaultsInstalled: [] });
    await applyAppsEnabled(false);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_apply_enabled", { enabled: false });
  });

  it("forwards workspace and thread-context lookups", async () => {
    invokeCommand.mockResolvedValueOnce({ id: "w1" });
    await ensureAppWorkspace("demo");
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_ensure_workspace", { id: "demo" });

    const context = { threadId: "t1", entries: 42, tooLong: false };
    invokeCommand.mockResolvedValueOnce(context);
    await expect(appThreadContext("t1")).resolves.toBe(context);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_thread_context", { threadId: "t1" });
  });

  it("warms the host as best effort and swallows a missing runtime", async () => {
    invokeCommand.mockResolvedValueOnce(undefined);
    await expect(warmApps()).resolves.toBeUndefined();
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_warm", undefined);

    invokeCommand.mockRejectedValueOnce(new Error("no runtime"));
    await expect(warmApps()).resolves.toBeUndefined();
  });
});

describe("app history and rollback", () => {
  beforeEach(() => invokeCommand.mockReset());

  it("asks the host for an app's history, using its default page size when no limit is given", async () => {
    invokeCommand.mockResolvedValue([]);
    await appHistory("demo");
    expect(invokeCommand).toHaveBeenCalledWith("apps_history", { id: "demo", limit: undefined });

    await appHistory("demo", 5);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_history", { id: "demo", limit: 5 });
  });

  it("applies a rollback through the host command", async () => {
    invokeCommand.mockResolvedValue({ applied: true, files: [] });
    await rollbackApp("demo", "abc1234");
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "demo",
      commit: "abc1234",
      apply: true,
    });

    await rollbackApp("demo", "abc1234", false);
    expect(invokeCommand).toHaveBeenLastCalledWith("apps_rollback", {
      id: "demo",
      commit: "abc1234",
      apply: false,
    });
  });
});
