// @vitest-environment jsdom
import type { ReactElement } from "react";
import { graphGeometry } from "@future-os/git-graph";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { LaneGraph } from "./LaneGraph";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const cleanups: Array<() => void> = [];
afterEach(() => cleanups.splice(0).forEach(cleanup => cleanup()));

function mount(node: ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(node));
  cleanups.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return container;
}

const palette = ["L0", "L1"];

describe("laneGraph", () => {
  it("draws nothing for a row the decoder could not read", () => {
    // A synthetic row ("…" for a folded or unreadable history) decodes to null.
    // The row still draws its own text; the picture simply is not there, and an
    // empty `<svg>` would leave a gap the width of a lane.
    expect(mount(<LaneGraph geometry={null} height={34} width={56} />).querySelector("svg")).toBeNull();
  });

  it("draws the strokes the decoder produced, and nothing for an empty row", () => {
    const [geometry] = graphGeometry([{ graph: "o │ " }], palette);
    const svg = mount(<LaneGraph geometry={geometry ?? null} height={34} width={56} center={17} />)
      .querySelector("svg");
    expect(svg).not.toBeNull();
    expect(svg!.getAttribute("aria-hidden")).toBe("true");
    // The decoder draws this row as one commit disc and one vertical thread;
    // both become SVG shapes, so nothing here is a glyph.
    expect(svg!.querySelectorAll("line").length).toBe(1);
    expect(svg!.querySelectorAll("circle").length).toBe(1);
  });
});
