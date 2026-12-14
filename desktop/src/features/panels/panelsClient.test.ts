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

it("puts pinned panels first, then recent, then title", () => {
  const ordered = orderPanels([
    panel("alpha", { lastOpened: 10 }),
    panel("beta", { lastOpened: 30 }),
    panel("pinned-old", { pinned: true, lastOpened: 1 }),
    panel("pinned-new", { pinned: true, lastOpened: 5 }),
    panel("gamma"),
  ]);
  expect(ids(ordered)).toEqual(["pinned-new", "pinned-old", "beta", "alpha", "gamma"]);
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
  expect(ids(first)).toEqual(ids(second));
});

it("treats a missing lastOpened as never opened", () => {
  const ordered = orderPanels([panel("never"), panel("once", { lastOpened: 1 })]);
  expect(ids(ordered)).toEqual(["once", "never"]);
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
