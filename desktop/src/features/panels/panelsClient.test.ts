import type { PanelSummary } from "./panelsClient";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  applyPanelsEnabled,
  ensurePanelWorkspace,
  listPanels,
  matchPanels,
  movePanel,
  openPanel,
  orderPanels,
  panelDoctor,
  panelsSetupStatus,
  panelThreadContext,
  removePanel,
  restartPanels,
  setPanelPinned,
  updatePanelMeta,
  warmPanels,
} from "./panelsClient";

const invokeCommand = vi.hoisted(() => vi.fn<(command: string, args?: unknown) => Promise<unknown>>());
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (command: string, args?: unknown) => invokeCommand(command, args),
}));

/**
 * The list's ordering and search are pure, so they are asserted without a
 * renderer: every question a reader has about "why is this card here" is
 * answered by these two functions.
 */

function panel(id: string, over: Partial<PanelSummary> = {}): PanelSummary {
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

function ids(panels: PanelSummary[]): string[] {
  return panels.map(entry => entry.id);
}

it("keeps the supervisor's order and only groups pinned cards first", () => {
  const ordered = orderPanels([
    panel("alpha"),
    panel("pinned", { pinned: true }),
    panel("beta"),
  ]);
  expect(ids(ordered)).toEqual(["pinned", "alpha", "beta"]);
});

it("does not re-sort unpinned cards by lastOpened, so a dragged order survives", () => {
  const ordered = orderPanels([
    panel("dragged-first", { lastOpened: 1 }),
    panel("dragged-second", { lastOpened: 9 }),
  ]);
  expect(ids(ordered)).toEqual(["dragged-first", "dragged-second"]);
});

it("never mutates the array it is handed", () => {
  const input = [panel("b"), panel("a")];
  orderPanels(input);
  expect(ids(input)).toEqual(["b", "a"]);
});

it("is stable across a re-scan: equal panels keep their relative order", () => {
  // A rescan hands the same set back in filesystem order; the visible order must
  // not shuffle because two panels happen to share a title and an open time.
  const first = orderPanels([panel("x"), panel("y")]);
  const second = orderPanels([panel("y"), panel("x")]);
  expect(ids(first)).toEqual(["x", "y"]);
  expect(ids(second)).toEqual(["y", "x"]);
});

it("searches id, title and description, case- and space-insensitively", () => {
  const panels = [
    panel("system-monitor", { title: "系统资源", description: "CPU and memory" }),
    panel("trade-os", { title: "Trade OS", description: "行情与自选股" }),
    panel("nebula", { title: "Nebula" }),
  ];
  expect(ids(matchPanels(panels, "MONITOR"))).toEqual(["system-monitor"]);
  expect(ids(matchPanels(panels, "  trade  "))).toEqual(["trade-os"]);
  expect(ids(matchPanels(panels, "行情"))).toEqual(["trade-os"]);
  expect(ids(matchPanels(panels, "cpu"))).toEqual(["system-monitor"]);
  expect(matchPanels(panels, "nothing-matches")).toEqual([]);
});

it("shows every panel for an empty or blank query", () => {
  const panels = [panel("a"), panel("b")];
  expect(matchPanels(panels, "")).toBe(panels);
  expect(matchPanels(panels, "   ")).toBe(panels);
});

describe("supervisor commands", () => {
  beforeEach(() => invokeCommand.mockReset());

  it("passes card actions to their supervisor command with exact arguments", async () => {
    invokeCommand.mockResolvedValue(undefined);
    await setPanelPinned("system-monitor", true);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_set_pinned", { id: "system-monitor", pinned: true });

    await movePanel("trade-os", false, 2);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_move", { id: "trade-os", pinned: false, index: 2 });

    await updatePanelMeta("trade-os", "Trade OS", null);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_update_meta", {
      id: "trade-os",
      title: "Trade OS",
      description: null,
    });

    const report = { id: "trade-os", directory: "/p/trade-os", workspaceDeleted: true, conversationsDeleted: 2, tasksDeleted: 1 };
    invokeCommand.mockResolvedValueOnce(report);
    await expect(removePanel("trade-os")).resolves.toBe(report);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_remove", { id: "trade-os" });
  });

  it("opens a panel with the theme on screen and returns the session URL", async () => {
    invokeCommand.mockResolvedValueOnce("http://127.0.0.1:9/p/demo/#__token=x");
    await expect(openPanel("demo", "light")).resolves.toBe("http://127.0.0.1:9/p/demo/#__token=x");
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "demo", theme: "light" });
  });

  it("forwards list, restart, doctor and setup calls", async () => {
    const snapshot = { panels: [], serverRunning: false };
    invokeCommand.mockResolvedValueOnce(snapshot);
    await expect(listPanels()).resolves.toBe(snapshot);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_list", undefined);

    invokeCommand.mockResolvedValueOnce({ url: "http://127.0.0.1:9", port: 9 });
    await expect(restartPanels()).resolves.toEqual({ url: "http://127.0.0.1:9", port: 9 });
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_restart", undefined);

    invokeCommand.mockResolvedValueOnce({ root: "/r", runtimePath: "/t", interpreter: null, server: null, log: "" });
    await panelDoctor();
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_doctor", undefined);

    invokeCommand.mockResolvedValueOnce({ enabled: true, skillInstalled: true, panels: 2, defaultsInstalled: [] });
    await panelsSetupStatus(true);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_setup_status", { enabled: true });

    invokeCommand.mockResolvedValueOnce({ enabled: false, skillInstalled: false, panels: 0, defaultsInstalled: [] });
    await applyPanelsEnabled(false);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_apply_enabled", { enabled: false });
  });

  it("forwards workspace and thread-context lookups", async () => {
    invokeCommand.mockResolvedValueOnce({ id: "w1" });
    await ensurePanelWorkspace("demo");
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_ensure_workspace", { id: "demo" });

    const context = { threadId: "t1", entries: 42, tooLong: false };
    invokeCommand.mockResolvedValueOnce(context);
    await expect(panelThreadContext("t1")).resolves.toBe(context);
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_thread_context", { threadId: "t1" });
  });

  it("warms the host as best effort and swallows a missing runtime", async () => {
    invokeCommand.mockResolvedValueOnce(undefined);
    await expect(warmPanels()).resolves.toBeUndefined();
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_warm", undefined);

    invokeCommand.mockRejectedValueOnce(new Error("no runtime"));
    await expect(warmPanels()).resolves.toBeUndefined();
  });
});
