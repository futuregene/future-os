import { describe, expect, it } from "vitest";
import { activateKeptAlive, suspendKeptAlive } from "./keptAlive";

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
