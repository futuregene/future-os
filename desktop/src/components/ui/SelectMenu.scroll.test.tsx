// @vitest-environment jsdom
import type { ReactElement } from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SelectMenu } from "./SelectMenu";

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

/**
 * A portalled menu floats over the page it was opened from, so a scroll has two
 * meanings: the reader scrolling the list inside the menu keeps it open, and the
 * page scrolling behind it closes it (a fixed panel would otherwise hang where
 * it was drawn while its trigger moved away).
 */
describe("selectMenu scroll handling", () => {
  it("closes on a page scroll but not on a scroll inside its own list", () => {
    const dismiss = vi.fn();
    mount(
      <SelectMenu open portal onDismiss={dismiss} trigger={<button type="button">model</button>}>
        <div data-testid="row">gpt-5</div>
      </SelectMenu>,
    );

    const row = document.querySelector<HTMLElement>("[data-testid='row']")!;
    expect(row).not.toBeNull();
    act(() => row.dispatchEvent(new Event("scroll", { bubbles: false })));
    expect(dismiss).not.toHaveBeenCalled();

    act(() => document.body.dispatchEvent(new Event("scroll", { bubbles: false })));
    expect(dismiss).toHaveBeenCalledTimes(1);
  });
});
