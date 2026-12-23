import { describe, expect, it } from "vitest";
import {
  activateKeptAlive,
  KEPT_ALIVE_HEAVY_SUSPEND_MS,
  KEPT_ALIVE_LIMIT,
  KEPT_ALIVE_PRESSURE_LIMIT,
  KEPT_ALIVE_PRESSURE_SUSPEND_MS,
  KEPT_ALIVE_SUSPEND_MS,
  keptAliveLimit,
  keptAliveSuspendMs,
  suspendKeptAlive,
  underMemoryPressure,
} from "./keptAlive";

describe("suspendKeptAlive", () => {
  it("releases hidden frames while keeping the visible app", () => {
    let state = activateKeptAlive({ mounted: [], recent: [] }, "a");
    state = activateKeptAlive(state, "b");
    state = activateKeptAlive(state, "c");

    const suspended = suspendKeptAlive(state, "b");
    expect(suspended).toEqual({ mounted: ["b"], recent: ["b"] });
  });

  it("releases every frame when the list or another section is visible", () => {
    const state = activateKeptAlive({ mounted: [], recent: [] }, "a");
    expect(suspendKeptAlive(state, null)).toEqual({ mounted: [], recent: [] });
    // Already empty is returned as the same object, so no render is scheduled.
    const empty = { mounted: [], recent: [] };
    expect(suspendKeptAlive(empty, "missing")).toBe(empty);
  });
});

describe("dynamic kept-alive policy", () => {
  it("shrinks the warm limit and suspend delay under memory pressure", () => {
    expect(keptAliveLimit({})).toBe(KEPT_ALIVE_LIMIT);
    expect(keptAliveLimit({ deviceMemory: 4 })).toBe(2);
    expect(keptAliveLimit({ heapRatio: 0.8 })).toBe(KEPT_ALIVE_PRESSURE_LIMIT);
    expect(keptAliveLimit({ deviceMemory: 2 })).toBe(KEPT_ALIVE_PRESSURE_LIMIT);
    expect(keptAliveLimit({ osPressure: true })).toBe(KEPT_ALIVE_PRESSURE_LIMIT);
    expect(underMemoryPressure({ heapRatio: 0.5, deviceMemory: 8 })).toBe(false);
    expect(underMemoryPressure({ osPressure: true })).toBe(true);
    expect(keptAliveSuspendMs({})).toBe(KEPT_ALIVE_SUSPEND_MS);
    expect(keptAliveSuspendMs({ hasBackend: true })).toBe(KEPT_ALIVE_HEAVY_SUSPEND_MS);
    expect(keptAliveSuspendMs({ heapRatio: 0.9, hasBackend: true }))
      .toBe(KEPT_ALIVE_PRESSURE_SUSPEND_MS);
    expect(keptAliveSuspendMs({ osPressure: true, hasBackend: true }))
      .toBe(KEPT_ALIVE_PRESSURE_SUSPEND_MS);
  });
});
