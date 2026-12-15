// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { JSDOM } from "jsdom";
import { describe, expect, it } from "vitest";

/**
 * The annotation picker injected into a panel page.
 *
 * The runtime lives inside `host/src/panels/runtime/main.ts` as a String.raw
 * template. It is pulled out of that file and run in a fresh jsdom page, so
 * these assertions exercise the real injected script rather than a copy of it.
 */

function runtimeScript(): string {
  const source = readFileSync(resolve(__dirname, "../../../../host/src/panels/runtime/main.ts"), "utf8");
  const marker = "const RUNTIME_JS = String.raw`";
  const start = source.indexOf(marker);
  const end = source.indexOf("`;", start);
  if (start < 0 || end < 0)
    throw new Error("RUNTIME_JS was not found in runtime/main.ts");
  return source.slice(start + marker.length, end);
}

function mountPanel() {
  const dom = new JSDOM(
    "<!doctype html><html><head></head><body><section id=\"card\"><button id=\"go\">Go</button></section></body></html>",
    { url: "http://127.0.0.1:4321/p/demo/", runScripts: "outside-only" },
  );
  // jsdom ships no fetch; the runtime binds it at startup.
  dom.window.fetch = (() => Promise.reject(new Error("fetch is not used in this test"))) as typeof dom.window.fetch;
  // jsdom has no layout: give elements a box so the overlay is not skipped as
  // zero-sized.
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    top: 10,
    left: 10,
    right: 210,
    bottom: 90,
    width: 200,
    height: 80,
    x: 10,
    y: 10,
    toJSON: () => ({}),
  });
  dom.window.eval(runtimeScript());
  return dom;
}

function sendAnnotate(dom: JSDOM, enabled: boolean) {
  dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
    data: {
      type: "future-panel:annotate",
      enabled,
      labels: { placeholder: "Describe the change", add: "Add", cancel: "Cancel" },
    },
    origin: "http://localhost:5299",
    source: dom.window as unknown as Window,
  }));
}

function overlay(dom: JSDOM) {
  const host = dom.window.document.querySelector("[data-future-panel-overlay=\"root\"]") as HTMLElement | null;
  return host?.shadowRoot ?? null;
}

describe("panel runtime annotation picker", () => {
  it("clears the picked highlight, label and comment box when annotation mode is turned off", () => {
    const dom = mountPanel();
    sendAnnotate(dom, true);
    const shadow = overlay(dom)!;
    expect(shadow).not.toBeNull();

    const card = dom.window.document.getElementById("card")!;
    card.dispatchEvent(new dom.window.MouseEvent("mousemove", { bubbles: true }));
    expect((shadow.querySelector(".hover") as HTMLElement).style.display).toBe("block");

    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("block");
    expect((shadow.querySelector(".tag") as HTMLElement).style.display).toBe("block");
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("block");

    sendAnnotate(dom, false);
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".tag") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".hover") as HTMLElement).style.display).toBe("none");

    // The picker is detached: clicking again must not bring the highlight back.
    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("none");
  });

  it("clears the highlight when the parent asks to clear the selection", () => {
    const dom = mountPanel();
    sendAnnotate(dom, true);
    const card = dom.window.document.getElementById("card")!;
    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    const shadow = overlay(dom)!;
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("block");

    dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
      data: { type: "future-panel:clear-selection" },
      origin: "http://localhost:5299",
      source: dom.window as unknown as Window,
    }));
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("none");
  });

  it("keeps the comment textarea inside the popover card", () => {
    const dom = mountPanel();
    sendAnnotate(dom, true);
    const shadow = overlay(dom)!;
    const css = shadow.querySelector("style")!.textContent ?? "";
    const rules = css.split("\n");
    const shared = rules.find(rule => rule.startsWith(".box, .tag, .pop {")) ?? "";
    const pop = rules.find(rule => rule.startsWith(".pop {")) ?? "";
    const textarea = rules.find(rule => rule.startsWith("textarea {")) ?? "";

    // Both are border-box: the popover's padding and border are inside its
    // 340px, and the textarea's 100% width already includes its own padding
    // and border, so its right edge stays inside the card.
    expect(shared).toContain("box-sizing: border-box");
    expect(pop).toMatch(/width: 340px/);
    expect(pop).toContain("max-width: calc(100vw - 16px)");
    expect(textarea).toContain("box-sizing: border-box");
    expect(textarea).toContain("width: 100%");
  });
});
