// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import i18n from "../../../i18n";
import { SendChoiceMenu } from "./SendChoiceMenu";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const cleanups: Array<() => void> = [];
afterEach(() => cleanups.splice(0).forEach(cleanup => cleanup()));

function mount(props: Partial<Parameters<typeof SendChoiceMenu>[0]> = {}) {
  const handlers = { onEnqueue: vi.fn(), onInterruptAndSend: vi.fn(), onOpenChange: vi.fn() };
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(
    <SendChoiceMenu
      count={0}
      onEnqueue={handlers.onEnqueue}
      onInterruptAndSend={handlers.onInterruptAndSend}
      onOpenChange={handlers.onOpenChange}
      open
      {...props}
    />,
  ));
  cleanups.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return { container, ...handlers };
}

function rows(container: HTMLElement) {
  // The trigger is an icon button with an `aria-label`; the rows are not.
  return [...container.querySelectorAll<HTMLButtonElement>("button")].filter(
    button => !button.getAttribute("aria-label"),
  );
}

function key(init: KeyboardEventInit) {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
  });
}

/**
 * The send menu while a reply streams: both answers have to be reachable from the
 * keyboard, because the reader's hands are in the field — and the two answers
 * spend very different things (a queued draft vs. an interrupted run).
 */
describe("send choice menu", () => {
  it("walks the rows with the arrows and confirms the highlighted one", () => {
    const { container, onEnqueue, onInterruptAndSend } = mount();
    key({ key: "ArrowDown" });
    expect(rows(container)[1]!.getAttribute("aria-current")).toBe("true");

    key({ key: "Enter" });
    expect(onInterruptAndSend).toHaveBeenCalledTimes(1);
    expect(onEnqueue).not.toHaveBeenCalled();
  });

  it("leaves a key that an input method or a nearer handler already took alone", () => {
    // Composing: Enter confirms the candidate list. defaultPrevented: the editor
    // behind the menu already answered, and answering twice would both pick a row
    // and send the draft.
    const guard = (event: KeyboardEvent) => event.preventDefault();
    window.addEventListener("keydown", guard, true);
    const { onEnqueue, onInterruptAndSend } = mount();
    key({ key: "Enter" });
    window.removeEventListener("keydown", guard, true);
    key({ isComposing: true, key: "Enter" });
    expect(onEnqueue).not.toHaveBeenCalled();
    expect(onInterruptAndSend).not.toHaveBeenCalled();
  });

  it("closes when the layer is dismissed, so the caller owns the open state", () => {
    const { onOpenChange } = mount();
    // A pointer landing outside the menu (the layer listens on `document`).
    act(() => {
      document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("follows the pointer, so a click and the highlight agree", () => {
    const { container } = mount();
    const [queue, interrupt] = rows(container);
    // Each row claims the highlight as the pointer enters it — the two are one
    // gesture, not a hover for reading and a click for doing.
    act(() => queue!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(rows(container)[0]!.getAttribute("aria-current")).toBe("true");
    act(() => interrupt!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(rows(container)[1]!.getAttribute("aria-current")).toBe("true");
    act(() => queue!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(rows(container)[0]!.getAttribute("aria-current")).toBe("true");
    // The label names the row's real effect, so the reader is never guessing.
    expect(container.textContent).toContain(i18n.t("agent:composer.sendWhileRunning.interrupt"));
  });
});
