import type { Root } from "react-dom/client";
// @vitest-environment jsdom
import type { PanelsSnapshot } from "./panelsClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { PanelsView } from "./PanelsView";

/**
 * The panel list and the frame it opens.
 *
 * Asserted through the view rather than the pieces because the interesting
 * behaviour is the hand-off: search narrows the two groups, a pin click reports
 * the panel it belongs to (and not its sibling), and opening replaces the list
 * with a frame that carries the session URL and the sandbox that keeps the
 * panel out of the app.
 */

const windowApi = vi.hoisted(() => ({
  isFullscreen: vi.fn(async () => false),
  setFullscreen: vi.fn(async () => {}),
}));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => windowApi }));

const invokeCommand = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (command: string, args?: unknown) => invokeCommand(command, args),
}));
vi.mock("../../integrations/storage/files", () => ({ openExternalUrl: vi.fn(async () => {}) }));
vi.mock("../../lib/theme", () => ({ useResolvedTheme: () => "dark" }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_URL = "http://127.0.0.1:4321/p/system-monitor/#__token=abc&__theme=dark";

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  invokeCommand.mockReset();
  windowApi.isFullscreen.mockReset().mockResolvedValue(false);
  windowApi.setFullscreen.mockReset().mockResolvedValue(undefined);
  invokeCommand.mockImplementation(async (command) => {
    if (command === "panels_open")
      return SESSION_URL;
    return undefined;
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const PANELS: PanelsSnapshot["panels"] = [
  {
    id: "system-monitor",
    title: "System monitor",
    description: "Live CPU, GPU and memory",
    icon: "gauge",
    hasBackend: true,
    pinned: true,
    status: "ok",
    lastOpened: 200,
  },
  {
    id: "trade-os",
    title: "Trade OS",
    description: "Quotes, macro and a watchlist",
    icon: "chart-line",
    hasBackend: true,
    pinned: false,
    status: "ok",
    lastOpened: 100,
  },
  {
    id: "nebula",
    title: "Nebula",
    description: "A particle flow field",
    icon: "sparkles",
    hasBackend: false,
    pinned: false,
    status: "invalid",
    error: "panel.json: entry `index.html` not found",
    lastOpened: null,
  },
];

function snapshot(panels: PanelsSnapshot["panels"]): PanelsSnapshot {
  return { panels, serverRunning: true, runtime: { kind: "node", program: "node", version: "26.3.0" } };
}

function view(data: PanelsSnapshot | null, over: Partial<Parameters<typeof PanelsView>[0]> = {}) {
  act(() => root.render(
    <PanelsView
      error={null}
      leftPanelExpanded
      loading={false}
      onCreatePanel={vi.fn()}
      onReload={vi.fn()}
      onSendModify={vi.fn()}
      onToggleLeftPanel={vi.fn()}
      snapshot={data}
      {...over}
    />,
  ));
}

/** The card whose text contains `title`. */
function card(title: string): HTMLElement {
  const found = [...container.querySelectorAll<HTMLElement>("div.group")]
    .find(node => node.textContent?.includes(title));
  if (!found)
    throw new Error(`no card for ${title}`);
  return found;
}

/** The card's open button (the pin button is the only one with an aria-label). */
function openButton(title: string): HTMLButtonElement {
  return card(title).querySelector<HTMLButtonElement>("button[type='button']")!;
}

function pinButton(title: string): HTMLButtonElement {
  return card(title).querySelector<HTMLButtonElement>("button[aria-label]")!;
}

function type(value: string) {
  const input = container.querySelector<HTMLInputElement>("input[aria-label]")!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function click(element: HTMLElement) {
  await act(async () => {
    element.click();
    await Promise.resolve();
  });
}

/** Set a textarea's value the way React's controlled input listens for it. */
function typeTextarea(value: string) {
  const textarea = document.querySelector<HTMLTextAreaElement>("[data-testid='panel-annotation-input']")!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(textarea, value);
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function buttonByText(root: HTMLElement, label: string): HTMLButtonElement {
  const button = [...root.querySelectorAll<HTMLButtonElement>("button")]
    .find(node => node.textContent?.trim() === label);
  if (!button)
    throw new Error(`no button labelled ${label}`);
  return button;
}

function dragEvent(type: string, x = 0): Event {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clientX", { value: x });
  Object.defineProperty(event, "dataTransfer", {
    value: { effectAllowed: "", dropEffect: "", setData: vi.fn(), getData: vi.fn() },
  });
  return event;
}

async function fire(element: HTMLElement, event: Event) {
  await act(async () => {
    element.dispatchEvent(event);
    await Promise.resolve();
  });
}

/** jsdom has no layout: give a card a 100px wide box so before/after can be asked. */
function cardBox(element: HTMLElement, left = 0, width = 100) {
  element.getBoundingClientRect = () => ({
    x: left,
    y: 0,
    top: 0,
    left,
    right: left + width,
    bottom: 100,
    height: 100,
    width,
    toJSON: () => ({}),
  }) as DOMRect;
}

describe("panel list", () => {
  it("renders every panel with its description and backend mark", () => {
    view(snapshot(PANELS));
    const text = container.textContent ?? "";
    expect(text).toContain("System monitor");
    expect(text).toContain("Quotes, macro and a watchlist");
    expect(text).toContain("3 panels");
    // Only the two panels with a `server.ts` carry the badge.
    expect(text.split("Backend").length - 1).toBe(2);
  });

  it("names the reason a broken panel is broken instead of dropping it", () => {
    view(snapshot(PANELS));
    expect(card("Nebula").textContent).toContain("Invalid manifest");
  });

  it("keeps pinned panels above the rest", () => {
    view(snapshot(PANELS));
    const text = container.textContent ?? "";
    expect(text.indexOf("System monitor")).toBeLessThan(text.indexOf("Trade OS"));
  });

  it("narrows to the matching card and says so when nothing matches", () => {
    view(snapshot(PANELS));
    type("nebula");
    expect(container.textContent).toContain("Nebula");
    expect(container.textContent).not.toContain("Trade OS");

    type("zzz");
    expect(container.textContent).toContain("No panel matches \"zzz\"");
    expect(container.querySelector("div.group")).toBeNull();
  });

  it("shows the empty state when no panel exists", () => {
    view(snapshot([]));
    expect(container.textContent).toContain("No panels yet");
  });

  it("reports the scan error next to a list that still renders", () => {
    view(snapshot(PANELS), { error: "panels.json is not readable" });
    expect(container.textContent).toContain("panels.json is not readable");
    expect(container.textContent).toContain("Trade OS");
  });

  it("creates a panel from the header and from the empty state", async () => {
    const onCreatePanel = vi.fn();
    view(snapshot(PANELS), { onCreatePanel });
    await click(container.querySelector<HTMLButtonElement>("[data-testid='panel-create']")!);
    expect(onCreatePanel).toHaveBeenCalledTimes(1);

    const emptyCreate = vi.fn();
    view(snapshot([]), { onCreatePanel: emptyCreate });
    const button = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(node => node.textContent?.includes("Create panel"))!;
    await click(button);
    expect(emptyCreate).toHaveBeenCalledTimes(1);
  });

  it("opens the card's Modify straight into the panel's in-page composer", async () => {
    view(snapshot(PANELS));
    const modify = card("Trade OS").querySelector<HTMLButtonElement>("[data-panel-modify='trade-os']")!;
    await click(modify);
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "trade-os", theme: "dark" });
    expect(container.querySelector("iframe[data-testid='panel-frame']")).not.toBeNull();
    // The composer is the app's own overlay over the frame, not a new chat.
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
  });
});

describe("pinning", () => {
  it("pins the card that was clicked, then reloads the list", async () => {
    const onReload = vi.fn();
    view(snapshot(PANELS), { onReload });
    await click(pinButton("Trade OS"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_set_pinned", { id: "trade-os", pinned: true });
    expect(onReload).toHaveBeenCalled();
  });

  it("unpins a pinned card", async () => {
    view(snapshot(PANELS));
    await click(pinButton("System monitor"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_set_pinned", { id: "system-monitor", pinned: false });
  });

  it("keeps the failure visible when the pin write fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_set_pinned")
        throw new Error("panels.json is read-only");
      return undefined;
    });
    view(snapshot(PANELS));
    await click(pinButton("Trade OS"));
    expect(container.textContent).toContain("panels.json is read-only");
  });
});

describe("drag and drop", () => {
  it("reorders unpinned cards by dragging one past another", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const target = card("Nebula");
    cardBox(target, 0, 100);
    await fire(source, dragEvent("dragstart"));
    await fire(target, dragEvent("dragover", 90));
    await fire(target, dragEvent("drop", 90));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: false, index: 1 });
  });

  it("pins a card dropped onto the pinned section", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    await fire(source, dragEvent("dragstart"));
    await fire(target, dragEvent("dragover", 10));
    await fire(target, dragEvent("drop", 10));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: true, index: 0 });
  });

  it("unpins a pinned card dropped back into the rest", async () => {
    view(snapshot(PANELS));
    const source = card("System monitor");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    await fire(source, dragEvent("dragstart"));
    await fire(target, dragEvent("dragover", 90));
    await fire(target, dragEvent("drop", 90));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "system-monitor", pinned: false, index: 1 });
  });

  it("offers a drop zone to pin when nothing is pinned yet", async () => {
    view(snapshot(PANELS.slice(1)));
    await fire(card("Trade OS"), dragEvent("dragstart"));
    const zone = container.querySelector<HTMLElement>("[data-testid='panel-pin-dropzone']");
    expect(zone).not.toBeNull();
    await fire(zone!, dragEvent("dragover"));
    await fire(zone!, dragEvent("drop"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: true, index: 0 });
  });

  it("disables dragging while a search narrows the list", () => {
    view(snapshot(PANELS));
    expect(card("Trade OS").getAttribute("draggable")).toBe("true");
    type("trade");
    expect(card("Trade OS").getAttribute("draggable")).toBe("false");
  });

  it("keeps the failure visible when a move cannot be saved", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_move")
        throw new Error("panel trade-os does not exist");
      return undefined;
    });
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const target = card("Nebula");
    cardBox(target, 0, 100);
    await fire(source, dragEvent("dragstart"));
    await fire(target, dragEvent("dragover", 90));
    await fire(target, dragEvent("drop", 90));
    expect(container.textContent).toContain("panel trade-os does not exist");
  });
});

describe("opening a panel", () => {
  it("replaces the list with a sandboxed frame holding the session URL", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "system-monitor", theme: "dark" });
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;
    expect(frame.getAttribute("src")).toBe(SESSION_URL);
    const sandbox = frame.getAttribute("sandbox") ?? "";
    expect(sandbox).toContain("allow-scripts");
    expect(sandbox).toContain("allow-same-origin");
    // A panel must not navigate the app away, or escape the frame.
    expect(sandbox).not.toContain("allow-top-navigation");
    expect(container.textContent).not.toContain("Trade OS");
  });

  it("mints a new URL for every open, so a reopened panel gets a fresh session", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label]")!);
    expect(container.querySelector("iframe")).toBeNull();
    await click(openButton("System monitor"));
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(2);
  });

  it("goes fullscreen over the window, keeping the same document", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;
    const section = frame.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();

    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    expect(section.getAttribute("data-fullscreen")).toBe("true");
    // The panel is not reloaded on the way in: same node, same src.
    expect(container.querySelector("iframe")).toBe(frame);
    expect(windowApi.setFullscreen).toHaveBeenCalledWith(true);
    // The frame's own title bar steps aside too; only Escape brings it back.
    expect(section.querySelector("header")).toBeNull();
    expect(section.querySelector("button")).toBeNull();
  });

  it("restores the title bar when Escape leaves fullscreen", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      await Promise.resolve();
    });
    const section = container.querySelector("iframe[data-testid='panel-frame']")!.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();
    expect(section.querySelector("header")).not.toBeNull();
    expect(windowApi.setFullscreen).toHaveBeenLastCalledWith(false);
  });

  it("does not drop a reader who was already in native fullscreen", async () => {
    windowApi.isFullscreen.mockResolvedValue(true);
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    expect(windowApi.setFullscreen).not.toHaveBeenCalledWith(true);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      await Promise.resolve();
    });
    // We did not enter it, so we do not leave it.
    expect(windowApi.setFullscreen).not.toHaveBeenCalled();
  });

  it("leaves fullscreen when the panel frame forwards Escape", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:escape" },
        source: frame.contentWindow,
      }));
      await Promise.resolve();
    });
    const section = frame.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();
    expect(section.querySelector("header")).not.toBeNull();
    expect(windowApi.setFullscreen).toHaveBeenLastCalledWith(false);
  });

  it("ignores Escape forwarded by another window", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:escape" },
        source: window,
      }));
      await Promise.resolve();
    });
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBe("true");
  });

  it("collects element annotations in the page and sends them as one message", async () => {
    const onSendModify = vi.fn();
    view(snapshot(PANELS), { onSendModify });
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;

    const pick = async (selector: string, text: string) => {
      await act(async () => {
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-panel:element", selector, text },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
        await Promise.resolve();
      });
    };
    await pick("main > section.card-cpu", "CPU 12%");
    expect(container.textContent).toContain("main > section.card-cpu");
    typeTextarea("Make this card taller");
    await click(buttonByText(container, "Add"));
    expect(container.querySelectorAll("[data-testid='panel-annotation']")).toHaveLength(1);

    await pick(".card-gpu", "GPU 0%");
    typeTextarea("Use a line chart");
    await click(buttonByText(container, "Add"));
    expect(container.querySelectorAll("[data-testid='panel-annotation']")).toHaveLength(2);

    // A final general request typed but not added yet is sent too.
    typeTextarea("Overall darker palette");
    await click(buttonByText(container, "Send to agent"));
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe("system-monitor");
    const prompt = String(onSendModify.mock.calls[0]?.[1] ?? "");
    expect(prompt).toContain("Modify the panel \"System monitor\" (system-monitor):");
    expect(prompt).toContain("Element `main > section.card-cpu` (text: CPU 12%):");
    expect(prompt).toContain("Make this card taller");
    expect(prompt).toContain("Element `.card-gpu` (text: GPU 0%):");
    expect(prompt).toContain("Use a line chart");
    expect(prompt).toContain("General:");
    expect(prompt).toContain("Overall darker palette");
    // The composer closes and the frame stays.
    expect(container.querySelector("[data-testid='panel-modify-panel']")).toBeNull();
    expect(container.querySelector("iframe[data-testid='panel-frame']")).not.toBeNull();
  });

  it("ignores element picks that did not come from the panel frame", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:element", selector: "body > script", text: "forged" },
        origin: "http://evil.example",
        source: window,
      }));
      await Promise.resolve();
    });
    expect(container.textContent).not.toContain("body > script");
  });

  it("offers a retry when the frame URL cannot be minted", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_open")
        throw new Error("the panel service is not running");
      return undefined;
    });
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    expect(container.textContent).toContain("the panel service is not running");
    expect(container.textContent).toContain("Retry");
    expect(container.querySelector("iframe")).toBeNull();
  });
});
