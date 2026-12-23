// @vitest-environment jsdom
import type { MentionEditorHandle } from "./MentionEditor";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, createRef } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MentionEditor } from "./MentionEditor";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const WEBKIT_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
const CHROME_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const IDLE_CLASS = "composer-caret-idle";
const IDLE_DELAY_MS = 1500;

describe("mention editor idle native-caret suppression", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  let editor: HTMLDivElement;
  let wrapper: HTMLDivElement;
  const editorHandle = createRef<MentionEditorHandle>();
  let originalRangeRects: PropertyDescriptor | undefined;

  function installWebkit(ua = WEBKIT_UA, supports = true) {
    vi.stubGlobal("CSS", {
      supports: (property: string, value: string) =>
        supports && property === "-webkit-user-modify" && value === "read-only",
    });
    vi.spyOn(window.navigator, "userAgent", "get").mockReturnValue(ua);
  }

  async function mount() {
    act(() => root.render(<MentionEditor ref={editorHandle} onSubmit={() => {}} placeholder="Message" />));
    editor = container.querySelector<HTMLDivElement>("[role=textbox]")!;
    wrapper = editor.parentElement as HTMLDivElement;
    Object.defineProperty(editor, "clientHeight", { configurable: true, value: 100 });
    vi.spyOn(editor, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 100, 500, 100));
    vi.spyOn(wrapper, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 100, 500, 100));
    await act(async () => {
      editor.textContent = "draft";
    });
  }

  function selectEnd() {
    const range = document.createRange();
    range.setStart(editor.firstChild!, editor.textContent!.length);
    range.collapse(true);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
  }

  function advanceIdle() {
    act(() => {
      vi.advanceTimersByTime(IDLE_DELAY_MS);
    });
  }

  beforeEach(() => {
    vi.useFakeTimers();
    originalRangeRects = Object.getOwnPropertyDescriptor(Range.prototype, "getClientRects");
    Object.defineProperty(Range.prototype, "getClientRects", {
      configurable: true,
      value: () => [new DOMRect(10, 120, 40, 20)],
    });
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    if (originalRangeRects)
      Object.defineProperty(Range.prototype, "getClientRects", originalRangeRects);
    else
      Reflect.deleteProperty(Range.prototype, "getClientRects");
  });

  it("keeps the focused editor writable across an idle pause and shows the overlay", async () => {
    installWebkit();
    await mount();
    editor.focus();
    selectEnd();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    act(() => {
      vi.advanceTimersByTime(IDLE_DELAY_MS - 1);
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    const css = readFileSync(join(import.meta.dirname, "../../styles/globals.css"), "utf8");
    const selector = css.match(/([^{}]+)\{[^{}]*-webkit-user-modify:\s*read-only/)![1]!.replace(/\/\*[\s\S]*?\*\//g, "").trim();
    expect(document.activeElement).toBe(editor);
    expect(editor.matches(selector)).toBe(false);
    const overlay = container.querySelector<HTMLDivElement>(".composer-idle-caret");
    expect(overlay).not.toBeNull();
    expect(overlay!.style.left).toBe("50px");
    expect(overlay!.style.top).toBe("20px");
    expect(overlay!.style.height).toBe("20px");
    act(() => editor.blur());
    expect(editor.matches(selector)).toBe(true);
  });

  it("still marks the wrapper read-only when focus drifted to the body, without an overlay", async () => {
    installWebkit();
    await mount();
    // A fresh WKWebView window can leave activeElement on BODY after
    // activation while the editor's retained native caret still pins GPU memory.
    expect(document.activeElement).not.toBe(editor);
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    expect(container.querySelector(".composer-idle-caret")).toBeNull();
  });

  it("wakes synchronously on keydown before the browser's default action", async () => {
    installWebkit();
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    act(() => {
      editor.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }));
      expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    });
    expect(container.querySelector(".composer-idle-caret")).toBeNull();
    // Idle countdown restarts after the wake.
    act(() => {
      vi.advanceTimersByTime(IDLE_DELAY_MS - 1);
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
  });

  it("keeps the wrapper read-only on blur but drops the overlay, and wakes on pointerdown", async () => {
    installWebkit();
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    expect(container.querySelector(".composer-idle-caret")).not.toBeNull();
    act(() => {
      editor.blur();
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    expect(container.querySelector(".composer-idle-caret")).toBeNull();
    act(() => {
      editor.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
  });

  it("clears read-only when the window loses focus and restarts idle on focus", async () => {
    installWebkit();
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    expect(container.querySelector(".composer-idle-caret")).toBeNull();
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
  });

  it("wakes when the editor content mutates programmatically", async () => {
    installWebkit();
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(true);
    await act(async () => {
      editor.textContent = "draft plus";
      await Promise.resolve();
    });
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
  });

  it("is a no-op outside WebKit and when the CSS property is unsupported", async () => {
    installWebkit(CHROME_UA, true);
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    expect(container.querySelector(".composer-idle-caret")).toBeNull();

    act(() => root.unmount());
    vi.restoreAllMocks();
    Object.defineProperty(Range.prototype, "getClientRects", {
      configurable: true,
      value: () => [new DOMRect(10, 120, 40, 20)],
    });
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    root = createRoot(container);
    installWebkit(WEBKIT_UA, false);
    await mount();
    editor.focus();
    selectEnd();
    advanceIdle();
    expect(wrapper.classList.contains(IDLE_CLASS)).toBe(false);
    expect(container.querySelector(".composer-idle-caret")).toBeNull();
  });
});
