// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../../test/renderHook";
import { DEFAULT_RAIL_NAV, moveRailNavEntry, moveVisibleRailNavEntry, normalizeRailNav, RAIL_NAV_STORAGE_KEY, useRailNav } from "./useRailNav";

beforeEach(() => {
  localStorage.clear();
});

describe("the rail nav configuration", () => {
  it("opens on the default order with every entry visible", () => {
    const hook = renderHook(() => useRailNav());
    expect(hook.current.entries).toEqual([
      { id: "council", visible: true },
      { id: "models", visible: true },
      { id: "skills", visible: true },
      { id: "tasks", visible: true },
      { id: "apps", visible: true },
      { id: "remote", visible: true },
    ]);
    hook.unmount();
  });

  it("hides an entry and remembers the choice across mounts", () => {
    const first = renderHook(() => useRailNav());
    act(() => first.current.setVisible("skills", false));
    expect(first.current.entries.find(entry => entry.id === "skills")?.visible).toBe(false);
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!)).toContainEqual({ id: "skills", visible: false });
    first.unmount();

    const second = renderHook(() => useRailNav());
    expect(second.current.entries.find(entry => entry.id === "skills")?.visible).toBe(false);
    second.unmount();
  });

  it("moves an entry one place and remembers the new order", () => {
    const first = renderHook(() => useRailNav());
    act(() => first.current.move("remote", -1));
    expect(first.current.entries.map(entry => entry.id)).toEqual(["council", "models", "skills", "tasks", "remote", "apps"]);
    act(() => first.current.move("models", 1));
    expect(first.current.entries.map(entry => entry.id)).toEqual(["council", "skills", "models", "tasks", "remote", "apps"]);
    first.unmount();

    const second = renderHook(() => useRailNav());
    expect(second.current.entries.map(entry => entry.id)).toEqual(["council", "skills", "models", "tasks", "remote", "apps"]);
    second.unmount();
  });

  it("leaves the order unchanged when an entry is moved past either edge", () => {
    const hook = renderHook(() => useRailNav());
    act(() => hook.current.move("council", -1));
    act(() => hook.current.move("remote", 1));
    expect(hook.current.entries.map(entry => entry.id)).toEqual(DEFAULT_RAIL_NAV.map(entry => entry.id));
    hook.unmount();
  });

  it("resets to the default order with every entry visible", () => {
    const hook = renderHook(() => useRailNav());
    act(() => hook.current.setVisible("tasks", false));
    act(() => hook.current.move("remote", -1));
    act(() => hook.current.reset());
    expect(hook.current.entries).toEqual(DEFAULT_RAIL_NAV);
    hook.unmount();
  });

  it("falls back to the defaults for a corrupt write", () => {
    localStorage.setItem(RAIL_NAV_STORAGE_KEY, "{not json");
    const hook = renderHook(() => useRailNav());
    expect(hook.current.entries).toEqual(DEFAULT_RAIL_NAV);
    hook.unmount();
  });

  it("keeps drawing the defaults when storage refuses to read", () => {
    const getItem = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("denied");
    });
    try {
      const hook = renderHook(() => useRailNav());
      expect(hook.current.entries).toEqual(DEFAULT_RAIL_NAV);
      hook.unmount();
    }
    finally {
      getItem.mockRestore();
    }
  });
});

describe("rail nav normalization", () => {
  it("accepts a stored order as-is when every entry is present", () => {
    const stored = [
      { id: "remote", visible: false },
      { id: "apps", visible: true },
      { id: "council", visible: false },
      { id: "skills", visible: true },
      { id: "models", visible: true },
      { id: "tasks", visible: false },
    ];
    expect(normalizeRailNav(stored)).toEqual(stored);
  });

  it("appends a missing entry visible so a new release cannot hide it", () => {
    expect(normalizeRailNav([{ id: "remote", visible: false }, { id: "models", visible: true }])).toEqual([
      { id: "council", visible: true },
      { id: "remote", visible: false },
      { id: "models", visible: true },
      { id: "skills", visible: true },
      { id: "tasks", visible: true },
      { id: "apps", visible: true },
    ]);
  });

  it("drops unknown ids, duplicates and malformed items", () => {
    expect(normalizeRailNav([
      { id: "newChat", visible: false },
      { id: "models", visible: false },
      { id: "models", visible: true },
      null,
      "remote",
      { id: "tasks", visible: "no" },
    ])).toEqual([
      { id: "council", visible: true },
      { id: "models", visible: false },
      { id: "tasks", visible: true },
      { id: "skills", visible: true },
      { id: "apps", visible: true },
      { id: "remote", visible: true },
    ]);
  });

  it("returns the default order for a non-array value", () => {
    expect(normalizeRailNav("models,skills")).toEqual(DEFAULT_RAIL_NAV);
    expect(normalizeRailNav(null)).toEqual(DEFAULT_RAIL_NAV);
  });

  it("moves only among the entries a page shows, keeping hidden rows in their slots", () => {
    const entries = normalizeRailNav(null);
    const visible = ["models", "skills", "tasks", "apps", "remote"] as const;
    expect(moveVisibleRailNavEntry(entries, visible, "skills", -1).map(entry => entry.id))
      .toEqual(["council", "skills", "models", "tasks", "apps", "remote"]);
    expect(moveVisibleRailNavEntry(entries, visible, "models", -1).map(entry => entry.id))
      .toEqual(entries.map(entry => entry.id));
    expect(moveVisibleRailNavEntry(entries, visible, "remote", 1).map(entry => entry.id))
      .toEqual(entries.map(entry => entry.id));
  });

  it("returns a copy from a no-op move", () => {
    const entries = normalizeRailNav(null);
    expect(moveRailNavEntry(entries, "council", -1)).toEqual(entries);
    expect(moveRailNavEntry(entries, "remote", 1)).toEqual(entries);
  });
});
