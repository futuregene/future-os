import type { Root } from "react-dom/client";
// @vitest-environment jsdom
import type { PanelsSnapshot } from "./panelsClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { ShortcutHost } from "../keyboard/ShortcutHost";
import { PANEL_MODIFY_GUIDE_KEY, PANELS_LIST_GUIDE_KEY } from "./panelsGuideState";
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
const savePastedImage = vi.fn<(input: { bytes: number[]; extension: string }) => Promise<{ name: string; path: string }>>();
const deleteTempAttachment = vi.fn<(path: string) => Promise<void>>(async () => {});
const readNativeClipboardImage = vi.fn<() => Promise<{ name: string; path: string } | null>>(async () => null);
vi.mock("../../integrations/storage/files", () => ({
  deleteTempAttachment: (path: string) => deleteTempAttachment(path),
  openExternalUrl: vi.fn(async () => {}),
  readNativeClipboardImage: () => readNativeClipboardImage(),
  savePastedImage: (input: { bytes: number[]; extension: string }) => savePastedImage(input),
}));
vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (path: string) => `asset://${path}` }));
const themeState = vi.hoisted(() => ({ resolved: "dark" as "dark" | "light", palette: "futureos" }));
vi.mock("../../lib/theme", () => ({ useResolvedTheme: () => themeState.resolved, useThemePalette: () => themeState.palette }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_URL = "http://127.0.0.1:4321/a/system-monitor/#__token=abc&__theme=dark";

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  invokeCommand.mockReset();
  themeState.resolved = "dark";
  themeState.palette = "futureos";
  savePastedImage.mockReset().mockImplementation(async () => ({ name: "pasted.png", path: "/tmp/pasted.png" }));
  deleteTempAttachment.mockClear();
  readNativeClipboardImage.mockReset().mockResolvedValue(null);
  window.localStorage.clear();
  // The first-run tours have their own describe block; every other test starts
  // with them already seen so they do not appear over the UI under test.
  window.localStorage.setItem(PANELS_LIST_GUIDE_KEY, "1");
  window.localStorage.setItem(PANEL_MODIFY_GUIDE_KEY, "1");
  document.elementFromPoint = vi.fn(() => null);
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
    <>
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
      />
      <ShortcutHost />
    </>,
  ));
}

/** The card whose text contains `title`. */
function card(title: string): HTMLElement {
  const found = [...container.querySelectorAll<HTMLElement>("[data-panel-card-id]")]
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

/** jsdom has no layout: give a card a 100px wide box so before/after can be asked. */
function rectOf(left: number, top: number, width: number, height: number): DOMRect {
  return {
    x: left,
    y: top,
    top,
    left,
    right: left + width,
    bottom: top + height,
    height,
    width,
    toJSON: () => ({}),
  } as DOMRect;
}

function cardBox(element: HTMLElement, left = 0, width = 100) {
  element.getBoundingClientRect = () => rectOf(left, 0, width, 100);
}

function pointerEvent(type: string, x = 0, y = 0) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clientX", { value: x });
  Object.defineProperty(event, "clientY", { value: y });
  Object.defineProperty(event, "button", { value: 0 });
  return event;
}

async function fire(element: EventTarget, event: Event) {
  await act(async () => {
    element.dispatchEvent(event);
    await Promise.resolve();
  });
}

/** Press and hold on `source`, drag to `x/y` over `over`, then release. */
async function drag(source: HTMLElement, over: HTMLElement, x: number, y = 50) {
  const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(over);
  await fire(source, pointerEvent("pointerdown", 0, 50));
  // The first move lifts the card and freezes the layout; the second resolves
  // the drop target against it.
  await fire(window, pointerEvent("pointermove", x, y));
  await fire(window, pointerEvent("pointermove", x, y));
  await fire(window, pointerEvent("pointerup", x, y));
  hit.mockRestore();
}

describe("panel list", () => {
  it("renders every panel with its description and no backend badge", () => {
    view(snapshot(PANELS));
    const text = container.textContent ?? "";
    expect(text).toContain("System monitor");
    expect(text).toContain("Quotes, macro and a watchlist");
    expect(text).toContain("3 apps");
    // Whether a panel has a server.ts is not shown on the card.
    expect(text).not.toContain("Backend");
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
    expect(container.textContent).toContain("No app matches \"zzz\"");
    expect(container.querySelector("div.group")).toBeNull();
  });

  it("shows the empty state when no panel exists", () => {
    view(snapshot([]));
    expect(container.textContent).toContain("No apps yet");
  });

  it("reports the scan error next to a list that still renders", () => {
    view(snapshot(PANELS), { error: "panels.json is not readable" });
    expect(container.textContent).toContain("panels.json is not readable");
    expect(container.textContent).toContain("Trade OS");
  });

  it("creates a panel from a card in the list and from the empty state", async () => {
    const onCreatePanel = vi.fn();
    view(snapshot(PANELS), { onCreatePanel });
    const create = container.querySelector<HTMLButtonElement>("[data-testid='panel-create']")!;
    // It is a card in the grid, not a header button: the header only holds the
    // title, count, search and refresh.
    expect(create.closest("header")).toBeNull();
    expect(create.closest("[data-pinned-section]")).not.toBeNull();
    // The create card belongs to the all-panels group: a created panel is not
    // pinned, so it must not be offered from the pinned group.
    expect(create.closest("[data-pinned-section]")?.getAttribute("data-pinned-section")).toBe("false");
    expect(container.querySelectorAll("[data-panel-card-id]").length).toBe(3);
    expect(create.textContent).toContain("Create app");
    expect(create.textContent).toContain("Describe what you want");
    await click(create);
    expect(onCreatePanel).toHaveBeenCalledTimes(1);

    // Searching narrows the cards to the match, so the create card steps out.
    type("trade");
    expect(container.querySelector("[data-testid='panel-create']")).toBeNull();
    type("");

    const emptyCreate = vi.fn();
    view(snapshot([]), { onCreatePanel: emptyCreate });
    const button = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(node => node.textContent?.includes("Create app"))!;
    await click(button);
    expect(emptyCreate).toHaveBeenCalledTimes(1);
  });

  it("offers no Modify button on the list card, only in the opened panel", async () => {
    view(snapshot(PANELS));
    expect(container.querySelector("[data-panel-modify]")).toBeNull();
    expect(card("Trade OS").textContent).not.toContain("Modify");
    await click(openButton("Trade OS"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    // The composer is the app's own overlay over the frame, not a new chat.
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
  });

  it("lets the modify box be dragged aside so the content it covers can be selected", async () => {
    view(snapshot(PANELS));
    await click(openButton("Trade OS"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const box = container.querySelector<HTMLElement>("[data-testid='panel-modify-panel']")!;
    const hint = box.querySelector("p")!;
    await fire(hint, pointerEvent("pointerdown", 100, 500));
    await fire(box, pointerEvent("pointermove", 140, 420));
    await fire(box, pointerEvent("pointerup", 140, 420));
    expect(box.style.transform).toContain("translate(40px, -80px)");
    // Pressing inside an input keeps its pointer behaviour: the box does not move.
    const input = container.querySelector<HTMLTextAreaElement>("[data-testid='panel-annotation-input']")!;
    await fire(input, pointerEvent("pointerdown", 140, 420));
    await fire(box, pointerEvent("pointermove", 200, 300));
    await fire(box, pointerEvent("pointerup", 200, 300));
    expect(box.style.transform).toContain("translate(40px, -80px)");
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
  it("reorders unpinned cards by pressing, dragging and releasing", async () => {
    view(snapshot(PANELS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    await drag(source, target, 10);
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("opens a gap before the target card while dragging and closes it after release", async () => {
    view(snapshot(PANELS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='panel-card']")]
      .map(element => element.getAttribute("data-panel-card-id"));
    expect(cardIds()).toEqual(["system-monitor", "trade-os", "nebula"]);

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    // Dragged before Trade OS: the dragged card previews in the gap and Trade OS
    // moves back to make room.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);
    expect(container.querySelector("[data-panel-card-id=\"nebula\"]")?.getAttribute("data-dragging")).toBe("true");

    await fire(window, pointerEvent("pointermove", 90, 50));
    // Still anywhere on Trade OS: still before it, no half-card switch.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointerup", 90, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("closes the old slot in the original group while previewing a cross-group drop", async () => {
    view(snapshot(PANELS));
    const source = card("Nebula");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const idsIn = (testId: string) => [...container.querySelectorAll<HTMLElement>(`[data-testid='${testId}'] [data-testid='panel-card']`)]
      .map(element => element.getAttribute("data-panel-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    expect(idsIn("panel-section-pinned")).toEqual(["nebula", "system-monitor"]);
    expect(idsIn("panel-section-rest")).toEqual(["trade-os"]);

    await fire(window, pointerEvent("pointerup", 90, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "nebula", pinned: true, index: 0 });
  });

  it("lifts the dragged card into a floating ghost that follows the pointer", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const target = card("Nebula");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    const ghost = container.querySelector<HTMLElement>("[data-testid='panel-drag-ghost']");
    expect(ghost).not.toBeNull();
    expect(ghost?.textContent).toContain("Trade OS");
    expect(ghost?.className).toContain("shadow-2xl");
    expect(source.getAttribute("data-dragging")).toBe("true");
    expect(source.className).toContain("opacity-40");
    await fire(window, pointerEvent("pointermove", 120, 70));
    expect(ghost?.style.transform).toContain("120px");
    expect(ghost?.style.transform).toContain("70px");
    expect(ghost?.style.transform).toContain("rotate(");
    await fire(window, pointerEvent("pointerup", 120, 70));
    expect(container.querySelector("[data-testid='panel-drag-ghost']")).toBeNull();
    expect(source.getAttribute("data-dragging")).toBeNull();
    hit.mockRestore();
  });

  it("does not lift a card before the drag threshold is crossed", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 2, 50));
    expect(container.querySelector("[data-testid='panel-drag-ghost']")).toBeNull();
    expect(source.getAttribute("data-dragging")).toBeNull();
    await fire(window, pointerEvent("pointercancel", 2, 50));
  });

  it("pins a card dragged onto the pinned section", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    await drag(source, target, 10);
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: true, index: 0 });
  });

  it("unpins a pinned card dragged back into the rest", async () => {
    view(snapshot(PANELS));
    const source = card("System monitor");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    await drag(source, target, 90);
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "system-monitor", pinned: false, index: 0 });
  });

  it("pins a card dropped on the gap after the pinned cards", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    const gap = container.querySelector<HTMLElement>("[data-testid='panel-pin-dropzone']");
    expect(gap).not.toBeNull();
    gap!.getBoundingClientRect = () => rectOf(300, 0, 100, 100);
    await fire(window, pointerEvent("pointermove", 350, 50));
    expect(gap!.className).toContain("border-accent");
    await fire(window, pointerEvent("pointerup", 350, 50));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: true, index: 1 });
  });

  it("does not conjure a pinned group while dragging when nothing is pinned yet", async () => {
    view(snapshot(PANELS.slice(1)));
    const source = card("Trade OS");
    expect(container.querySelector("[data-testid='panel-section-pinned']")).toBeNull();
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 20, 50));
    await fire(window, pointerEvent("pointermove", 20, 50));
    expect(container.querySelector("[data-testid='panel-section-pinned']")).toBeNull();
    expect(container.querySelector("[data-testid='panel-pin-dropzone']")).toBeNull();
    expect(container.querySelector("[data-testid='panel-create']")?.closest("[data-testid='panel-section-rest']")).not.toBeNull();
    await fire(window, pointerEvent("pointercancel", 20, 50));
  });

  it("always places the hovered card before the target, whichever half the pointer is on", async () => {
    view(snapshot(PANELS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='panel-card']")]
      .map(element => element.getAttribute("data-panel-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    // Near the right edge of Trade OS: still before it.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointermove", 10, 50));
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointerup", 10, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("resolves the drop target from the layout captured at pickup, not the moving preview", async () => {
    view(snapshot(PANELS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint");
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='panel-card']")]
      .map(element => element.getAttribute("data-panel-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    // The preview now puts Nebula under the pointer; a live hit-test would
    // report Nebula and flip the target back and forth on every move.
    hit.mockReturnValue(card("Nebula"));
    await fire(window, pointerEvent("pointermove", 10, 50));
    await fire(window, pointerEvent("pointermove", 12, 50));
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);
    expect(hit).not.toHaveBeenCalled();

    await fire(window, pointerEvent("pointerup", 12, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("places a card last when dropped on the gap after the last card", async () => {
    view(snapshot(PANELS));
    const source = card("Trade OS");
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='panel-card']")]
      .map(element => element.getAttribute("data-panel-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    const gap = container.querySelector<HTMLElement>("[data-testid='panel-unpin-dropzone']");
    expect(gap).not.toBeNull();
    expect(gap!.getAttribute("data-drop-end")).toBe("false");
    gap!.getBoundingClientRect = () => rectOf(300, 0, 100, 100);
    await fire(window, pointerEvent("pointermove", 350, 50));
    // The preview keeps the cards where they are while the gap highlights.
    expect(cardIds()).toEqual(["system-monitor", "trade-os", "nebula"]);
    expect(gap!.className).toContain("border-accent");
    await fire(window, pointerEvent("pointerup", 350, 50));
    expect(invokeCommand).toHaveBeenCalledWith("panels_move", { id: "trade-os", pinned: false, index: 1 });
  });

  it("does not start a drag while a search narrows the list", async () => {
    view(snapshot(PANELS));
    type("e");
    const source = card("Trade OS");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    await drag(source, target, 90);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_move")).toHaveLength(0);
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
    await drag(source, target, 90);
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
    // The list stays mounted behind the frame (so it keeps its query and scroll),
    // hidden from the reader.
    const list = container.querySelector<HTMLElement>("[data-testid='panel-list']")!;
    expect(list.hidden).toBe(true);
  });

  it("restores the same document when coming back to a panel from the list", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const frame = panelFrame();
    const src = frame.getAttribute("src");

    await click(backButton());
    expect(activePanelFrame()).toBeNull();
    expect(container.querySelector<HTMLElement>("[data-testid='panel-list']")!.hidden).toBe(false);
    // The page stays mounted (hidden): nothing reloaded it on the way back.
    expect(container.contains(frame)).toBe(true);
    expect(frame.getAttribute("src")).toBe(src);

    await click(openButton("System monitor"));
    expect(panelFrame()).toBe(frame);
    expect(frame.getAttribute("src")).toBe(src);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(1);
  });

  it("keeps every visited panel alive while switching between them", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const first = panelFrame();
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const second = panelFrame();
    expect(second).not.toBe(first);
    expect(panelFrame().closest("section")!.getAttribute("aria-label")).toBe("Trade OS");
    // Both documents are still mounted; the first one is just hidden.
    expect(container.contains(first)).toBe(true);

    await press("ArrowLeft");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(panelFrame()).toBe(first);
    expect(panelFrame().closest("section")!.getAttribute("aria-label")).toBe("System monitor");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(2);
  });

  it("drops a removed panel's kept-alive frame so its slot is free again", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const kept = panelFrame();
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.contains(kept)).toBe(true);

    view(snapshot(PANELS.filter(entry => entry.id !== "system-monitor")));
    expect(container.contains(kept)).toBe(false);
    expect(container.textContent).not.toContain("System monitor");
  });

  it("goes fullscreen over the window, keeping the same document", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const frame = panelFrame();
    const section = frame.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();

    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    expect(section.getAttribute("data-fullscreen")).toBe("true");
    // The panel is not reloaded on the way in: same node, same src.
    expect(panelFrame()).toBe(frame);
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
        origin: new URL(SESSION_URL).origin,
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

  it("collects inline element comments and sends them as one message", async () => {
    const onSendModify = vi.fn();
    view(snapshot(PANELS), { onSendModify });
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;

    const comment = async (selector: string, text: string, body: string) => {
      await act(async () => {
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-panel:comment", selector, text, comment: body },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
        await Promise.resolve();
      });
    };
    await comment("main > section.card-cpu", "CPU 12%", "Make this card taller");
    expect(container.textContent).toContain("main > section.card-cpu");
    expect(container.textContent).toContain("Make this card taller");
    expect(container.querySelectorAll("[data-testid='panel-annotation']")).toHaveLength(1);

    await comment(".card-gpu", "GPU 0%", "Use a line chart");
    expect(container.querySelectorAll("[data-testid='panel-annotation']")).toHaveLength(2);

    // A final general request typed but not added yet is sent too.
    typeTextarea("Overall darker palette");
    await click(buttonByText(container, "Send to agent"));
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe("system-monitor");
    const prompt = String(onSendModify.mock.calls[0]?.[1] ?? "");
    expect(prompt).toContain("Modify the app \"System monitor\" (system-monitor):");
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

  it("sends the app's resolved theme tokens with the annotate message", async () => {
    const rootStyle = document.documentElement.style;
    rootStyle.setProperty("--color-surface", "#102030");
    rootStyle.setProperty("--color-ink", "#f0f0f0");
    rootStyle.setProperty("--color-line", "#334455");
    rootStyle.setProperty("--color-accent-fill", "#abcdef");
    try {
      view(snapshot(PANELS));
      await click(openButton("System monitor"));
      const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='panel-frame']")!;
      const post = vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation(() => {});
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);

      const annotate = post.mock.calls
        .map(call => call[0] as { type?: string; enabled?: boolean; palette?: Record<string, string> })
        .find(message => message?.type === "future-panel:annotate" && message.enabled === true);
      expect(annotate).toBeDefined();
      expect(annotate?.palette).toEqual(expect.objectContaining({
        surface: "#102030",
        ink: "#f0f0f0",
        line: "#334455",
        accentFill: "#abcdef",
      }));
    }
    finally {
      rootStyle.removeProperty("--color-surface");
      rootStyle.removeProperty("--color-ink");
      rootStyle.removeProperty("--color-line");
      rootStyle.removeProperty("--color-accent-fill");
    }
  });

  it("pastes an image into the modify input and sends it as an attachment", async () => {
    const onSendModify = vi.fn();
    view(snapshot(PANELS), { onSendModify });
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='panel-annotation-input']")!;
    const file = {
      type: "image/png",
      size: 4,
      arrayBuffer: async () => new Uint8Array([1, 2, 3, 4]).buffer,
    } as File;
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", {
      value: {
        getData: () => "",
        items: [{ kind: "file", getAsFile: () => file }],
      },
    });
    await act(async () => {
      textarea.dispatchEvent(event);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(savePastedImage).toHaveBeenCalledWith({ bytes: [1, 2, 3, 4], extension: "png" });
    expect(container.querySelectorAll("[data-testid='panel-attachment']")).toHaveLength(1);
    expect(container.querySelector<HTMLImageElement>("[data-testid='panel-attachment'] img")?.getAttribute("src")).toBe("asset:///tmp/pasted.png");

    await click(buttonByText(container, "Send to agent"));
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[2]).toEqual([
      { kind: "image", name: "pasted.png", path: "/tmp/pasted.png", temporary: true },
    ]);
  });

  it("ignores element comments that did not come from the panel frame", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:comment", selector: "body > script", text: "forged", comment: "forged" },
        origin: "http://evil.example",
        source: window,
      }));
      await Promise.resolve();
    });
    expect(container.textContent).not.toContain("body > script");
    expect(container.querySelectorAll("[data-testid='panel-annotation']")).toHaveLength(0);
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

async function press(key: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    await Promise.resolve();
  });
}

function selectedCardId(): string | null {
  return container.querySelector<HTMLElement>("[data-panel-card-id][data-selected='true']")?.getAttribute("data-panel-card-id") ?? null;
}

function activePanelFrame(): HTMLIFrameElement | null {
  return container.querySelector<HTMLIFrameElement>("[data-panel-frame-active='true'] iframe[data-testid='panel-frame']");
}

function panelFrame(): HTMLIFrameElement {
  const frame = activePanelFrame();
  if (!frame)
    throw new Error("no active panel frame");
  return frame;
}

function backButton(): HTMLButtonElement {
  return container.querySelector<HTMLButtonElement>("[data-panel-frame-active='true'] button[aria-label='Back to the list']")!;
}

async function forwardKey(frame: HTMLIFrameElement, key: string, over: Partial<{ source: Window; origin: string }> = {}) {
  await act(async () => {
    window.dispatchEvent(new MessageEvent("message", {
      // `code` is left out the way a browser forwards a key it has no code for — the
      // dispatcher falls back to the key itself, as it does for a synthetic press.
      data: { type: "future-panel:key", key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, repeat: false },
      origin: over.origin ?? new URL(SESSION_URL).origin,
      source: over.source ?? frame.contentWindow,
    }));
    await Promise.resolve();
  });
}

describe("keyboard shortcuts", () => {
  it("walks the cards with the arrow keys and opens the selected one with Enter", async () => {
    view(snapshot(PANELS));
    // The first card is selected as soon as the list shows.
    expect(selectedCardId()).toBe("system-monitor");

    await press("ArrowRight");
    expect(selectedCardId()).toBe("trade-os");
    expect(card("Trade OS").getAttribute("data-selected")).toBe("true");
    expect(card("System monitor").getAttribute("data-selected")).toBeNull();

    await press("ArrowRight");
    expect(selectedCardId()).toBe("nebula");
    // Wraps around at the end, and back at the start.
    await press("ArrowRight");
    expect(selectedCardId()).toBe("system-monitor");
    await press("ArrowLeft");
    expect(selectedCardId()).toBe("nebula");

    await press("ArrowLeft");
    await press("Enter");
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "trade-os", theme: "dark" });
    expect(container.querySelector("iframe[data-testid='panel-frame']")).not.toBeNull();
  });

  it("leaves arrow keys to the search field while the reader is typing", async () => {
    view(snapshot(PANELS));
    const input = container.querySelector<HTMLInputElement>("input[aria-label]")!;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
      await Promise.resolve();
    });
    expect(selectedCardId()).toBe("system-monitor");
  });

  it("switches to the next and previous panel while one is open", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "system-monitor", theme: "dark" });

    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
    });
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "trade-os", theme: "dark" });
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
    });
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "nebula", theme: "dark" });
    // Coming back to a visited panel restores its kept-alive page: no new
    // session is minted, the old document is simply shown again.
    await press("ArrowRight");
    expect(panelFrame().closest("section")!.getAttribute("aria-label")).toBe("System monitor");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(3);
    await press("ArrowLeft");
    expect(panelFrame().closest("section")!.getAttribute("aria-label")).toBe("Nebula");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(3);
  });

  it("toggles fullscreen with f, and Escape steps back one layer at a time", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const section = panelFrame().closest("section")!;

    await press("f");
    expect(section.getAttribute("data-fullscreen")).toBe("true");
    expect(windowApi.setFullscreen).toHaveBeenCalledWith(true);

    // First Escape leaves fullscreen — it does not also leave the panel.
    await press("Escape");
    expect(section.getAttribute("data-fullscreen")).toBeNull();
    expect(panelFrame()).toBeTruthy();

    // With the modify box open, Escape closes it before leaving the panel.
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
    await press("Escape");
    expect(container.querySelector("[data-testid='panel-modify-panel']")).toBeNull();
    expect(panelFrame()).toBeTruthy();

    // Then Escape returns to the list, with the panel it left selected.
    await press("Escape");
    expect(activePanelFrame()).toBeNull();
    expect(selectedCardId()).toBe("system-monitor");
  });

  it("answers keys forwarded from the panel frame, and ignores other windows", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const frame = panelFrame();
    await forwardKey(frame, "f");
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBe("true");

    await forwardKey(frame, "Escape");
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBeNull();

    await forwardKey(frame, "ArrowRight");
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "trade-os", theme: "dark" });

    // A message from anywhere else is not a key press from this panel.
    const opened = invokeCommand.mock.calls.filter(([command]) => command === "panels_open").length;
    await forwardKey(frame, "ArrowRight", { source: window });
    await forwardKey(frame, "ArrowRight", { origin: "http://evil.example" });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(opened);
  });

  it("clears the modify box when the keyboard switches to another panel", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
    await press("ArrowRight");
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "trade-os", theme: "dark" });
    expect(container.querySelector("[data-testid='panel-modify-panel']")).toBeNull();
  });

  it("keeps fullscreen when the keyboard switches panels", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await press("f");
    await press("ArrowRight");
    expect(invokeCommand).toHaveBeenLastCalledWith("panels_open", { id: "trade-os", theme: "dark" });
    expect(panelFrame().closest("section")!.getAttribute("data-fullscreen")).toBe("true");
  });
});

describe("remembering the view", () => {
  it("returns to the panel that was open when the view remounts", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    expect(window.localStorage.getItem("future.panels.openId")).toBe("system-monitor");

    act(() => root.unmount());
    container.remove();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    invokeCommand.mockClear();
    view(snapshot(PANELS));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("iframe[data-testid='panel-frame']")).not.toBeNull();
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "system-monitor", theme: "dark" });
  });

  it("stays on the list when the last view was the list", async () => {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await click(backButton());
    expect(window.localStorage.getItem("future.panels.openId")).toBeNull();
    expect(activePanelFrame()).toBeNull();
    expect(card("Trade OS")).toBeTruthy();
  });

  it("falls back to the list when the remembered panel no longer exists", () => {
    window.localStorage.setItem("future.panels.openId", "deleted-panel");
    view(snapshot(PANELS));
    expect(container.querySelector("iframe")).toBeNull();
    expect(card("Trade OS")).toBeTruthy();
    expect(window.localStorage.getItem("future.panels.openId")).toBeNull();
  });
  it("shows a panel that is still being built as building, then opens it when it is ready", async () => {
    const base = PANELS[0]!;
    const draft = { ...base, draft: true };
    view(snapshot([draft, PANELS[1]!]));
    expect(card("System monitor").textContent).toContain("Building");
    await click(openButton("System monitor"));
    expect(container.querySelector("[data-testid='panel-building']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(invokeCommand).not.toHaveBeenCalledWith("panels_open", expect.anything());

    // The list snapshot refreshes once the agent clears the draft flag: the
    // frame opens on its own, without the reader clicking again.
    view(snapshot([{ ...draft, draft: false }, PANELS[1]!]));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='panel-building']")).toBeNull();
    expect(container.querySelector("iframe[data-testid='panel-frame']")).not.toBeNull();
    expect(invokeCommand).toHaveBeenCalledWith("panels_open", { id: "system-monitor", theme: "dark" });
  });

  it("edits a panel's name and description inline from the card", async () => {
    const onReload = vi.fn();
    view(snapshot(PANELS), { onReload });
    await click(container.querySelector<HTMLButtonElement>("[data-panel-edit='trade-os']")!);
    const form = container.querySelector<HTMLFormElement>("[data-panel-edit-form]")!;
    expect(form.getAttribute("data-panel-edit-form")).toBe("trade-os");
    expect(container.querySelector("[data-panel-card-id='trade-os']")?.getAttribute("data-editing")).toBe("true");
    const name = form.querySelector<HTMLInputElement>("input")!;
    const description = form.querySelector<HTMLTextAreaElement>("textarea")!;
    expect(name.value).toBe("Trade OS");
    expect(description.value).toBe("Quotes, macro and a watchlist");
    act(() => {
      const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setInput.call(name, "  Market board  ");
      name.dispatchEvent(new Event("input", { bubbles: true }));
      const setArea = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setArea.call(description, "  New description ");
      description.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(buttonByText(form, "Save"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_update_meta", {
      id: "trade-os",
      title: "Market board",
      description: "New description",
    });
    expect(onReload).toHaveBeenCalled();
    expect(container.querySelector("[data-panel-edit-form]")).toBeNull();
  });

  it("clears the description when it is emptied and rejects an empty name", async () => {
    view(snapshot(PANELS));
    await click(container.querySelector<HTMLButtonElement>("[data-panel-edit='trade-os']")!);
    const form = () => container.querySelector<HTMLFormElement>("[data-panel-edit-form]")!;
    const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    const setArea = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    act(() => {
      const name = form().querySelector<HTMLInputElement>("input")!;
      setInput.call(name, "   ");
      name.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(buttonByText(form(), "Save"));
    expect(form().textContent).toContain("Name cannot be empty");
    expect(invokeCommand).not.toHaveBeenCalledWith("panels_update_meta", expect.anything());

    act(() => {
      const name = form().querySelector<HTMLInputElement>("input")!;
      const description = form().querySelector<HTMLTextAreaElement>("textarea")!;
      setInput.call(name, "Trade OS");
      name.dispatchEvent(new Event("input", { bubbles: true }));
      setArea.call(description, "");
      description.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(buttonByText(form(), "Save"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_update_meta", {
      id: "trade-os",
      title: "Trade OS",
      description: null,
    });
  });

  it("keeps the edit form open with the failure when saving fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_update_meta")
        throw new Error("panel.json is read-only");
      return undefined;
    });
    view(snapshot(PANELS));
    await click(container.querySelector<HTMLButtonElement>("[data-panel-edit='trade-os']")!);
    await click(buttonByText(container.querySelector<HTMLFormElement>("[data-panel-edit-form]")!, "Save"));
    expect(container.querySelector("[data-panel-edit-form]")?.textContent).toContain("panel.json is read-only");
  });

  it("cancels an inline edit with Escape and never opens the panel from the form", async () => {
    view(snapshot(PANELS));
    await click(container.querySelector<HTMLButtonElement>("[data-panel-edit='trade-os']")!);
    const form = container.querySelector<HTMLFormElement>("[data-panel-edit-form]")!;
    act(() => {
      form.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector("[data-panel-edit-form]")).toBeNull();
    expect(invokeCommand).not.toHaveBeenCalledWith("panels_open", expect.anything());
  });

  it("asks before deleting a panel and removes it when confirmed", async () => {
    const onReload = vi.fn();
    view(snapshot(PANELS), { onReload });
    const remove = container.querySelector<HTMLButtonElement>("[data-panel-delete='trade-os']")!;
    await click(remove);
    expect(container.querySelector("[role='dialog']")?.textContent).toContain("Delete the app \"Trade OS\"");
    expect(invokeCommand).not.toHaveBeenCalledWith("panels_remove", expect.anything());
    await click(buttonByText(container, "Delete"));
    expect(invokeCommand).toHaveBeenCalledWith("panels_remove", { id: "trade-os" });
    expect(onReload).toHaveBeenCalled();
  });

  it("keeps the delete dialog open and shows the failure when removal fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_remove")
        throw new Error("panel service refused");
      return undefined;
    });
    view(snapshot(PANELS));
    await click(container.querySelector<HTMLButtonElement>("[data-panel-delete='trade-os']")!);
    await click(buttonByText(container, "Delete"));
    expect(container.querySelector("[role='dialog']")?.textContent).toContain("panel service refused");
  });
});

describe("live panel updates", () => {
  async function openedFrame() {
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const frame = panelFrame();
    const post = vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation(() => {});
    await act(async () => {
      frame.dispatchEvent(new Event("load"));
      await Promise.resolve();
    });
    return { frame, post };
  }

  it("tells the live page about a theme switch instead of reloading the frame", async () => {
    const { frame, post } = await openedFrame();
    post.mockClear();

    themeState.resolved = "light";
    view(snapshot(PANELS));
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(1);
    expect(panelFrame()).toBe(frame);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-panel:theme", theme: "light" });
  });

  it("tells a kept-alive frame when it leaves the screen and when it returns", async () => {
    const { frame, post } = await openedFrame();
    post.mockClear();

    await click(backButton());
    const hidden = post.mock.calls.map(call => call[0] as { type?: string; active?: boolean });
    expect(hidden).toContainEqual({ type: "future-panel:visibility", active: false });
    expect(activePanelFrame()).toBeNull();

    post.mockClear();
    await click(openButton("System monitor"));
    expect(panelFrame()).toBe(frame);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-panel:visibility", active: true });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(1);
  });

  it("renews the session in place when a kept-alive panel reports a 401", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "panels_open") {
        const count = invokeCommand.mock.calls.filter(([name]) => name === "panels_open").length;
        return count === 1
          ? SESSION_URL
          : "http://127.0.0.1:4321/a/system-monitor/#__token=renewed&__theme=dark";
      }
      return undefined;
    });
    const { frame, post } = await openedFrame();
    post.mockClear();

    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:unauthorized" },
        origin: new URL(SESSION_URL).origin,
        source: frame.contentWindow,
      }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(2);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-panel:token", token: "renewed" });
    expect(panelFrame()).toBe(frame);
  });

  it("ignores an unauthorized message from another window", async () => {
    const { frame } = await openedFrame();
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-panel:unauthorized" },
        origin: new URL(SESSION_URL).origin,
        source: window,
      }));
      await Promise.resolve();
    });
    expect(frame).toBeTruthy();
    expect(invokeCommand.mock.calls.filter(([command]) => command === "panels_open")).toHaveLength(1);
  });
});

describe("first-run guides", () => {
  function guide() {
    return document.querySelector<HTMLElement>("[data-testid='panels-guide']");
  }

  async function waitForGuide() {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    return guide();
  }

  async function next() {
    await click(document.querySelector<HTMLElement>("[data-testid='panels-guide-next']")!);
  }

  it("walks through the list once: add, pin, rename, delete and reorder", async () => {
    window.localStorage.removeItem(PANELS_LIST_GUIDE_KEY);
    view(snapshot(PANELS));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 5");
    expect(first!.textContent).toContain("Add an app");
    // The hover-only action buttons stay visible while the tour points at them.
    expect(card("Trade OS").querySelector("[data-panel-pin]")!.className).toContain("opacity-100");

    await next();
    expect(guide()!.getAttribute("data-guide-step")).toBe("1");
    expect(guide()!.textContent).toContain("Pin an app");
    await next();
    expect(guide()!.textContent).toContain("Rename or describe");
    await next();
    expect(guide()!.textContent).toContain("Delete an app");
    await next();
    expect(guide()!.textContent).toContain("Reorder apps");
    expect(guide()!.textContent).toContain("5 / 5");

    await next();
    expect(guide()).toBeNull();
    expect(window.localStorage.getItem(PANELS_LIST_GUIDE_KEY)).toBe("1");

    // Reopened from the header button; Skip closes it again.
    await click(container.querySelector<HTMLElement>("[data-testid='panels-guide-open']")!);
    expect(guide()!.getAttribute("data-guide-step")).toBe("0");
    await click(document.querySelector<HTMLElement>("[data-testid='panels-guide-skip']")!);
    expect(guide()).toBeNull();
  });

  it("shows only the add step when there are no panels yet", async () => {
    window.localStorage.removeItem(PANELS_LIST_GUIDE_KEY);
    view(snapshot([]));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 1");
    expect(first!.textContent).toContain("Add an app");
    await next();
    expect(guide()).toBeNull();
  });

  it("walks through changing a panel and opens the modify box for the element step", async () => {
    window.localStorage.removeItem(PANEL_MODIFY_GUIDE_KEY);
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 4");
    expect(first!.textContent).toContain("Change this app");
    expect(container.querySelector("[data-testid='panel-modify-panel']")).toBeNull();

    await next();
    expect(guide()!.getAttribute("data-guide-step")).toBe("1");
    expect(guide()!.textContent).toContain("Pick an element");
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();

    await next();
    expect(guide()!.textContent).toContain("Paste a screenshot");
    await next();
    expect(guide()!.textContent).toContain("Send the changes");
    await next();
    expect(guide()).toBeNull();
    expect(window.localStorage.getItem(PANEL_MODIFY_GUIDE_KEY)).toBe("1");
    // Finishing leaves the modify box open so the reader can try it.
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
  });

  it("closes the modify box it opened when the panel tour is skipped", async () => {
    window.localStorage.removeItem(PANEL_MODIFY_GUIDE_KEY);
    view(snapshot(PANELS));
    await click(openButton("System monitor"));
    await waitForGuide();
    await next();
    expect(container.querySelector("[data-testid='panel-modify-panel']")).not.toBeNull();
    await click(document.querySelector<HTMLElement>("[data-testid='panels-guide-skip']")!);
    expect(guide()).toBeNull();
    expect(container.querySelector("[data-testid='panel-modify-panel']")).toBeNull();
    expect(window.localStorage.getItem(PANEL_MODIFY_GUIDE_KEY)).toBe("1");
  });
});
