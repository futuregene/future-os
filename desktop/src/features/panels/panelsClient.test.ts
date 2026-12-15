import type { PanelSummary } from "./panelsClient";
import { expect, it } from "vitest";
import { matchPanels, orderPanels } from "./panelsClient";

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
