// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { JSDOM } from "jsdom";
import { describe, expect, it } from "vitest";

/**
 * The annotation picker injected into a app page.
 *
 * The runtime lives inside `host/src/apps/runtime/main.ts` as a String.raw
 * template. It is pulled out of that file and run in a fresh jsdom page, so
 * these assertions exercise the real injected script rather than a copy of it.
 */

function runtimeScript(): string {
  const source = readFileSync(resolve(__dirname, "../../../../host/src/apps/runtime/main.ts"), "utf8");
  const marker = "const RUNTIME_JS = String.raw`";
  const start = source.indexOf(marker);
  const end = source.indexOf("`;", start);
  if (start < 0 || end < 0)
    throw new Error("RUNTIME_JS was not found in runtime/main.ts");
  return source.slice(start + marker.length, end);
}

function mountApp(fetchImpl?: typeof fetch) {
  const dom = new JSDOM(
    "<!doctype html><html><head></head><body><section id=\"card\"><button id=\"go\">Go</button></section></body></html>",
    { url: "http://127.0.0.1:4321/a/demo/", runScripts: "outside-only" },
  );
  // jsdom ships no fetch; the runtime binds it at startup.
  dom.window.fetch = fetchImpl ?? ((() => Promise.reject(new Error("fetch is not used in this test"))) as typeof dom.window.fetch);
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

function sendAnnotate(dom: JSDOM, enabled: boolean, palette?: Record<string, unknown>) {
  dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
    data: {
      type: "future-app:annotate",
      enabled,
      ...(palette ? { palette } : {}),
      labels: { placeholder: "Describe the change", add: "Add", cancel: "Cancel" },
    },
    origin: "http://localhost:5299",
    source: dom.window as unknown as Window,
  }));
}

function overlay(dom: JSDOM) {
  const host = dom.window.document.querySelector("[data-future-app-overlay=\"root\"]") as HTMLElement | null;
  return host?.shadowRoot ?? null;
}

describe("app runtime annotation picker", () => {
  it("clears the picked highlight, label and comment box when annotation mode is turned off", () => {
    const dom = mountApp();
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
    const dom = mountApp();
    sendAnnotate(dom, true);
    const card = dom.window.document.getElementById("card")!;
    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    const shadow = overlay(dom)!;
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("block");

    dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
      data: { type: "future-app:clear-selection" },
      origin: "http://localhost:5299",
      source: dom.window as unknown as Window,
    }));
    expect((shadow.querySelector(".pick") as HTMLElement).style.display).toBe("none");
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("none");
  });

  it("adds an element comment only from the Add button — Enter never submits it", () => {
    const dom = mountApp();
    const posted: unknown[] = [];
    dom.window.postMessage = ((message: unknown) => {
      posted.push(message);
    }) as typeof dom.window.postMessage;
    sendAnnotate(dom, true);
    const card = dom.window.document.getElementById("card")!;
    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    const shadow = overlay(dom)!;
    const input = shadow.querySelector("textarea") as HTMLTextAreaElement;
    input.value = "Make this denser";
    input.dispatchEvent(new dom.window.Event("input", { bubbles: true }));

    // Enter (with or without modifiers) stays a textarea edit, never a submit.
    for (const init of [{}, { shiftKey: true }, { metaKey: true }, { ctrlKey: true }]) {
      const enter = new dom.window.KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true, ...init });
      input.dispatchEvent(enter);
      expect(enter.defaultPrevented).toBe(false);
    }
    expect(posted).toHaveLength(0);
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("block");

    // The Add button is the way to append the comment to the list.
    (shadow.querySelector("button.primary") as HTMLButtonElement).click();
    expect(posted).toEqual([expect.objectContaining({
      type: "future-app:comment",
      selector: expect.stringContaining("#card"),
      comment: "Make this denser",
    })]);
    expect((shadow.querySelector(".pop") as HTMLElement).style.display).toBe("none");
  });

  it("keeps typing keys inside the comment box away from app shortcuts", () => {
    const dom = mountApp();
    sendAnnotate(dom, true);
    const card = dom.window.document.getElementById("card")!;
    card.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
    const shadow = overlay(dom)!;
    const input = shadow.querySelector("textarea") as HTMLTextAreaElement;

    // Apps such as daily-toolkit watch keydown on document and ignore events
    // aimed at a form control. A key from the shadow-root comment box is
    // retargeted to the overlay host, so the app would mistake Backspace for
    // its own shortcut and cancel the edit.
    const seen: string[] = [];
    dom.window.document.addEventListener("keydown", (event) => {
      const target = event.target as Element;
      if (typeof target.closest === "function" && target.closest("input, textarea, select, button, a, [contenteditable]"))
        return;
      seen.push((event as KeyboardEvent).key);
      event.preventDefault();
    });

    for (const key of ["Backspace", "Enter", "1"]) {
      const press = new dom.window.KeyboardEvent("keydown", {
        key,
        code: key,
        bubbles: true,
        cancelable: true,
        composed: true,
      });
      input.dispatchEvent(press);
      expect(press.defaultPrevented).toBe(false);
    }
    expect(seen).toEqual([]);
  });

  it("paints the comment box with the app's resolved theme tokens", () => {
    const dom = mountApp();
    sendAnnotate(dom, true, {
      surface: "#101010",
      ink: "#fafafa",
      line: "#333333",
      accentFill: "#abcdef",
      shadowDialog: "0 0 12px rgba(0, 0, 0, .4)",
      font: "Inter, sans-serif",
    });
    const host = dom.window.document.querySelector("[data-future-app-overlay=\"root\"]") as HTMLElement;
    expect(host.style.getPropertyValue("--fp-surface")).toBe("#101010");
    expect(host.style.getPropertyValue("--fp-ink")).toBe("#fafafa");
    expect(host.style.getPropertyValue("--fp-line")).toBe("#333333");
    expect(host.style.getPropertyValue("--fp-accent-fill")).toBe("#abcdef");
    expect(host.style.getPropertyValue("--fp-shadow-dialog")).toBe("0 0 12px rgba(0, 0, 0, .4)");
    expect(host.style.getPropertyValue("--fp-font")).toBe("Inter, sans-serif");

    const css = overlay(dom)!.querySelector("style")!.textContent ?? "";
    expect(css).toContain(":host(.theme-dark)");
    expect(css).toContain("background: var(--fp-surface)");
    expect(css).toContain("color: var(--fp-ink)");
    expect(css).toContain("border: 1px solid var(--fp-line)");
    expect(css).toContain("box-shadow: var(--fp-shadow-dialog)");
    // Only the fallback blocks carry literal palette values; every rule that
    // paints the overlay reads a token instead.
    const rules = css.split("\n").filter(rule => !rule.startsWith(":host"));
    expect(rules.join("\n")).not.toContain("#1f2937");
    expect(rules.join("\n")).not.toContain("#2563eb");

    // Unknown keys and non-string values are ignored and never overwrite.
    sendAnnotate(dom, true, { surface: 123, bogus: "red" });
    expect(host.style.getPropertyValue("--fp-surface")).toBe("#101010");
    expect(host.style.getPropertyValue("--fp-bogus")).toBe("");
  });

  it("keeps the comment textarea inside the popover card", () => {
    const dom = mountApp();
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

  it("forwards shortcut keys to the app, leaving keys for form controls in the page", () => {
    const dom = mountApp();
    const posted: unknown[] = [];
    dom.window.postMessage = ((message: unknown) => {
      posted.push(message);
    }) as typeof dom.window.postMessage;

    // A key pressed on the page body is the app's shortcut.
    dom.window.document.body.dispatchEvent(new dom.window.KeyboardEvent("keydown", {
      key: "ArrowRight",
      code: "ArrowRight",
      bubbles: true,
    }));
    expect(posted).toEqual([expect.objectContaining({
      type: "future-app:key",
      key: "ArrowRight",
      code: "ArrowRight",
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
    })]);

    // A key aimed at a field or a button stays with the page…
    posted.length = 0;
    const input = dom.window.document.createElement("input");
    const button = dom.window.document.getElementById("go")!;
    dom.window.document.body.append(input);
    input.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "f", code: "KeyF", bubbles: true }));
    button.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true }));
    expect(posted).toHaveLength(0);

    // …except Escape, which always belongs to the app (leave fullscreen/back).
    input.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true }));
    expect(posted).toEqual([expect.objectContaining({ type: "future-app:key", key: "Escape" })]);
  });

  it("follows theme, visibility and token messages from the app and reports a 401", async () => {
    const unauthorized: unknown[] = [];
    const dom = mountApp((() => Promise.resolve({ status: 401 })) as unknown as typeof fetch);
    dom.window.postMessage = ((message: unknown) => {
      unauthorized.push(message);
    }) as typeof dom.window.postMessage;
    const events: unknown[] = [];
    dom.window.addEventListener("futureapp:themechange", event => events.push((event as CustomEvent).detail));
    dom.window.addEventListener("futureapp:visibilitychange", event => events.push((event as CustomEvent).detail));
    const send = (data: unknown) => dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
      data,
      origin: "http://localhost:5299",
      source: dom.window as unknown as Window,
    }));

    // A theme switch updates the live document instead of reloading it.
    send({ type: "future-app:theme", theme: "light" });
    expect(dom.window.document.documentElement.getAttribute("data-theme")).toBe("light");
    expect((dom.window as unknown as { futureApp: { theme: string } }).futureApp.theme).toBe("light");

    // Kept-alive frames are told when they leave the screen and come back.
    send({ type: "future-app:visibility", active: false });
    expect((dom.window as unknown as { futureApp: { active: boolean } }).futureApp.active).toBe(false);

    // A renewed session token replaces the one used for Authorization.
    send({ type: "future-app:token", token: "renewed-token" });
    expect((dom.window as unknown as { futureApp: { token: string } }).futureApp.token).toBe("renewed-token");
    expect(events).toEqual([{ theme: "light" }, { active: false }]);

    // A app API 401 asks the app for a fresh session (throttled).
    await dom.window.fetch("./api/overview");
    await dom.window.fetch("./api/overview");
    expect(unauthorized).toEqual([expect.objectContaining({ type: "future-app:unauthorized" })]);

    // Only the parent window may send these messages.
    send({ type: "future-app:theme", theme: "dark" });
    dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
      data: { type: "future-app:visibility", active: true },
      origin: "http://localhost:5299",
      source: {} as Window,
    }));
    expect(dom.window.document.documentElement.getAttribute("data-theme")).toBe("dark");
    expect((dom.window as unknown as { futureApp: { active: boolean } }).futureApp.active).toBe(false);
  });
});
