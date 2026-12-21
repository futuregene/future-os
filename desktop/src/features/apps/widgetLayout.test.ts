import { beforeEach, describe, expect, it } from "vitest";
import {
  cycleWidgetSize,
  loadWidgetSizes,
  saveWidgetSizes,
  WIDGET_SIZE_STORAGE_KEY,
  widgetSizeClass,
} from "./widgetLayout";

beforeEach(() => {
  localStorage.removeItem(WIDGET_SIZE_STORAGE_KEY);
});

describe("widget layout preferences", () => {
  it("cycles compact, regular and wide in order", () => {
    expect(cycleWidgetSize("compact")).toBe("regular");
    expect(cycleWidgetSize("regular")).toBe("wide");
    expect(cycleWidgetSize("wide")).toBe("compact");
  });

  it("gives each size a distinct width class", () => {
    expect(new Set([
      widgetSizeClass("compact"),
      widgetSizeClass("regular"),
      widgetSizeClass("wide"),
    ]).size).toBe(3);
  });

  it("persists valid sizes and drops unknown values", () => {
    saveWidgetSizes({ a: "wide", b: "compact" });
    localStorage.setItem(WIDGET_SIZE_STORAGE_KEY, JSON.stringify({ a: "wide", b: "bogus", c: "regular" }));
    expect(loadWidgetSizes()).toEqual({ a: "wide", c: "regular" });
  });

  it("degrades to an empty layout when stored JSON is corrupt", () => {
    localStorage.setItem(WIDGET_SIZE_STORAGE_KEY, "{not json");
    expect(loadWidgetSizes()).toEqual({});
  });
});
