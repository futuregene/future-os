import type { Root } from "react-dom/client";
// @vitest-environment jsdom
import type { AppsSnapshot } from "./appsClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { ShortcutHost } from "../keyboard/ShortcutHost";
import { APP_MODIFY_GUIDE_KEY, APPS_LIST_GUIDE_KEY } from "./appsGuideState";
import { AppsView } from "./AppsView";
import { clearRemoteAppsCache, fetchRemoteApps } from "./remoteAppsCache";
import { clearAppWidgetCache } from "./useAppWidgets";

/**
 * The app list and the frame it opens.
 *
 * Asserted through the view rather than the pieces because the interesting
 * behaviour is the hand-off: search narrows the two groups, a pin click reports
 * the app it belongs to (and not its sibling), and opening replaces the list
 * with a frame that carries the session URL and the sandbox that keeps the
 * app out of the app.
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
  clearRemoteAppsCache();
  clearAppWidgetCache();
  // The first-run tours have their own describe block; every other test starts
  // with them already seen so they do not appear over the UI under test.
  window.localStorage.setItem(APPS_LIST_GUIDE_KEY, "1");
  window.localStorage.setItem(APP_MODIFY_GUIDE_KEY, "1");
  document.elementFromPoint = vi.fn(() => null);
  windowApi.isFullscreen.mockReset().mockResolvedValue(false);
  windowApi.setFullscreen.mockReset().mockResolvedValue(undefined);
  invokeCommand.mockImplementation(async (command) => {
    if (command === "apps_open")
      return SESSION_URL;
    if (command === "apps_widget_summaries")
      return [];
    return undefined;
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const APPS: AppsSnapshot["apps"] = [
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
    error: "app.json: entry `index.html` not found",
    lastOpened: null,
  },
];

function snapshot(apps: AppsSnapshot["apps"]): AppsSnapshot {
  return { apps, serverRunning: true, runtime: { kind: "node", program: "node", version: "26.3.0" } };
}

function remotePeer() {
  return {
    desktopId: "desktop_studio",
    pairId: "pair_studio",
    name: "Studio iMac",
    icon: "laptop",
    connected: true,
    stopped: false,
    error: null,
    bridgeInstanceId: "bridge_studio",
    features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
    agentAvailable: true,
  };
}

async function flushRemote() {
  for (let i = 0; i < 6; i += 1) {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
  }
}

async function selectDesktop(desktopId: string) {
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(switcher, desktopId);
    switcher.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve();
  });
  await flushRemote();
}

function view(data: AppsSnapshot | null, over: Partial<Parameters<typeof AppsView>[0]> = {}) {
  act(() => root.render(
    <>
      <AppsView
        error={null}
        leftPanelExpanded
        loading={false}
        onCreateApp={vi.fn()}
        onReload={vi.fn()}
        onSendModify={vi.fn()}
        onToggleLeftPanel={vi.fn()}
        remotePeers={[]}
        snapshot={data}
        {...over}
      />
      <ShortcutHost />
    </>,
  ));
}

/** The card whose text contains `title`. */
function card(title: string): HTMLElement {
  const found = [...container.querySelectorAll<HTMLElement>("[data-app-card-id]")]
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
  const textarea = document.querySelector<HTMLTextAreaElement>("[data-testid='app-annotation-input']")!;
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

describe("app list", () => {
  it("renders every app with its description and no backend badge", () => {
    view(snapshot(APPS));
    const text = container.textContent ?? "";
    expect(text).toContain("System monitor");
    expect(text).toContain("Quotes, macro and a watchlist");
    expect(text).toContain("3 apps");
    // Whether a app has a server.ts is not shown on the card.
    expect(text).not.toContain("Backend");
  });

  it("names the reason a broken app is broken instead of dropping it", () => {
    view(snapshot(APPS));
    expect(card("Nebula").textContent).toContain("Invalid manifest");
  });

  it("keeps pinned apps above the rest", () => {
    view(snapshot(APPS));
    const text = container.textContent ?? "";
    expect(text.indexOf("System monitor")).toBeLessThan(text.indexOf("Trade OS"));
  });

  it("narrows to the matching card and says so when nothing matches", () => {
    view(snapshot(APPS));
    type("nebula");
    expect(container.textContent).toContain("Nebula");
    expect(container.textContent).not.toContain("Trade OS");

    type("zzz");
    expect(container.textContent).toContain("No app matches \"zzz\"");
    expect(container.querySelector("div.group")).toBeNull();
  });

  it("shows the empty state when no app exists", () => {
    view(snapshot([]));
    expect(container.textContent).toContain("No apps yet");
    expect(container.textContent).not.toContain("Create a watchlist app");
  });

  it("reports the scan error next to a list that still renders", () => {
    view(snapshot(APPS), { error: "apps.json is not readable" });
    expect(container.textContent).toContain("apps.json is not readable");
    expect(container.textContent).toContain("Trade OS");
  });

  it("creates a app from a card in the list and from the empty state", async () => {
    const onCreateApp = vi.fn();
    view(snapshot(APPS), { onCreateApp });
    const create = container.querySelector<HTMLButtonElement>("[data-testid='app-create']")!;
    // It is a card in the grid, not a header button: the header only holds the
    // title, count, search and refresh.
    expect(create.closest("header")).toBeNull();
    expect(create.closest("[data-pinned-section]")).not.toBeNull();
    // The create card belongs to the all-apps group: a created app is not
    // pinned, so it must not be offered from the pinned group.
    expect(create.closest("[data-pinned-section]")?.getAttribute("data-pinned-section")).toBe("false");
    expect(container.querySelectorAll("[data-app-card-id]").length).toBe(3);
    expect(create.textContent).toContain("Create app");
    expect(create.textContent).toContain("Describe what you want");
    await click(create);
    expect(onCreateApp).toHaveBeenCalledTimes(1);

    // Searching narrows the cards to the match, so the create card steps out.
    type("trade");
    expect(container.querySelector("[data-testid='app-create']")).toBeNull();
    type("");

    const emptyCreate = vi.fn();
    view(snapshot([]), { onCreateApp: emptyCreate });
    const button = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(node => node.textContent?.includes("Create app"))!;
    await click(button);
    expect(emptyCreate).toHaveBeenCalledTimes(1);
  });

  it("offers no Modify button on the list card, only in the opened app", async () => {
    view(snapshot(APPS));
    expect(container.querySelector("[data-app-modify]")).toBeNull();
    expect(card("Trade OS").textContent).not.toContain("Modify");
    await click(openButton("Trade OS"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    // The composer is the app's own overlay over the frame, not a new chat.
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();
  });

  it("lets the modify box be dragged aside so the content it covers can be selected", async () => {
    view(snapshot(APPS));
    await click(openButton("Trade OS"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const box = container.querySelector<HTMLElement>("[data-testid='app-modify-app']")!;
    const hint = box.querySelector("p")!;
    await fire(hint, pointerEvent("pointerdown", 100, 500));
    await fire(box, pointerEvent("pointermove", 140, 420));
    await fire(box, pointerEvent("pointerup", 140, 420));
    expect(box.style.transform).toContain("translate(40px, -80px)");
    // Pressing inside an input keeps its pointer behaviour: the box does not move.
    const input = container.querySelector<HTMLTextAreaElement>("[data-testid='app-annotation-input']")!;
    await fire(input, pointerEvent("pointerdown", 140, 420));
    await fire(box, pointerEvent("pointermove", 200, 300));
    await fire(box, pointerEvent("pointerup", 200, 300));
    expect(box.style.transform).toContain("translate(40px, -80px)");
  });
});

describe("pinning", () => {
  it("pins the card that was clicked, then reloads the list", async () => {
    const onReload = vi.fn();
    view(snapshot(APPS), { onReload });
    await click(pinButton("Trade OS"));
    expect(invokeCommand).toHaveBeenCalledWith("apps_set_pinned", { id: "trade-os", pinned: true });
    expect(onReload).toHaveBeenCalled();
  });

  it("unpins a pinned card", async () => {
    view(snapshot(APPS));
    await click(pinButton("System monitor"));
    expect(invokeCommand).toHaveBeenCalledWith("apps_set_pinned", { id: "system-monitor", pinned: false });
  });

  it("keeps the failure visible when the pin write fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_set_pinned")
        throw new Error("apps.json is read-only");
      return undefined;
    });
    view(snapshot(APPS));
    await click(pinButton("Trade OS"));
    expect(container.textContent).toContain("apps.json is read-only");
  });
});

describe("drag and drop", () => {
  it("reorders unpinned cards by pressing, dragging and releasing", async () => {
    view(snapshot(APPS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    await drag(source, target, 10);
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("opens a gap before the target card while dragging and closes it after release", async () => {
    view(snapshot(APPS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='app-card']")]
      .map(element => element.getAttribute("data-app-card-id"));
    expect(cardIds()).toEqual(["system-monitor", "trade-os", "nebula"]);

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    // Dragged before Trade OS: the dragged card previews in the gap and Trade OS
    // moves back to make room.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);
    expect(container.querySelector("[data-app-card-id=\"nebula\"]")?.getAttribute("data-dragging")).toBe("true");

    await fire(window, pointerEvent("pointermove", 90, 50));
    // Still anywhere on Trade OS: still before it, no half-card switch.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointerup", 90, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("closes the old slot in the original group while previewing a cross-group drop", async () => {
    view(snapshot(APPS));
    const source = card("Nebula");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const idsIn = (testId: string) => [...container.querySelectorAll<HTMLElement>(`[data-testid='${testId}'] [data-testid='app-card']`)]
      .map(element => element.getAttribute("data-app-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    expect(idsIn("app-section-pinned")).toEqual(["nebula", "system-monitor"]);
    expect(idsIn("app-section-rest")).toEqual(["trade-os"]);

    await fire(window, pointerEvent("pointerup", 90, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "nebula", pinned: true, index: 0 });
  });

  it("lifts the dragged card into a floating ghost that follows the pointer", async () => {
    view(snapshot(APPS));
    const source = card("Trade OS");
    const target = card("Nebula");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    const ghost = container.querySelector<HTMLElement>("[data-testid='app-drag-ghost']");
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
    expect(container.querySelector("[data-testid='app-drag-ghost']")).toBeNull();
    expect(source.getAttribute("data-dragging")).toBeNull();
    hit.mockRestore();
  });

  it("does not lift a card before the drag threshold is crossed", async () => {
    view(snapshot(APPS));
    const source = card("Trade OS");
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 2, 50));
    expect(container.querySelector("[data-testid='app-drag-ghost']")).toBeNull();
    expect(source.getAttribute("data-dragging")).toBeNull();
    await fire(window, pointerEvent("pointercancel", 2, 50));
  });

  it("pins a card dragged onto the pinned section", async () => {
    view(snapshot(APPS));
    const source = card("Trade OS");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    await drag(source, target, 10);
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "trade-os", pinned: true, index: 0 });
  });

  it("unpins a pinned card dragged back into the rest", async () => {
    view(snapshot(APPS));
    const source = card("System monitor");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    await drag(source, target, 90);
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "system-monitor", pinned: false, index: 0 });
  });

  it("pins a card dropped on the gap after the pinned cards", async () => {
    view(snapshot(APPS));
    const source = card("Trade OS");
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    const gap = container.querySelector<HTMLElement>("[data-testid='app-pin-dropzone']");
    expect(gap).not.toBeNull();
    gap!.getBoundingClientRect = () => rectOf(300, 0, 100, 100);
    await fire(window, pointerEvent("pointermove", 350, 50));
    expect(gap!.className).toContain("border-accent");
    await fire(window, pointerEvent("pointerup", 350, 50));
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "trade-os", pinned: true, index: 1 });
  });

  it("does not conjure a pinned group while dragging when nothing is pinned yet", async () => {
    view(snapshot(APPS.slice(1)));
    const source = card("Trade OS");
    expect(container.querySelector("[data-testid='app-section-pinned']")).toBeNull();
    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 20, 50));
    await fire(window, pointerEvent("pointermove", 20, 50));
    expect(container.querySelector("[data-testid='app-section-pinned']")).toBeNull();
    expect(container.querySelector("[data-testid='app-pin-dropzone']")).toBeNull();
    expect(container.querySelector("[data-testid='app-create']")?.closest("[data-testid='app-section-rest']")).not.toBeNull();
    await fire(window, pointerEvent("pointercancel", 20, 50));
  });

  it("always places the hovered card before the target, whichever half the pointer is on", async () => {
    view(snapshot(APPS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(target);
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='app-card']")]
      .map(element => element.getAttribute("data-app-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    await fire(window, pointerEvent("pointermove", 90, 50));
    // Near the right edge of Trade OS: still before it.
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointermove", 10, 50));
    expect(cardIds()).toEqual(["system-monitor", "nebula", "trade-os"]);

    await fire(window, pointerEvent("pointerup", 10, 50));
    hit.mockRestore();
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("resolves the drop target from the layout captured at pickup, not the moving preview", async () => {
    view(snapshot(APPS));
    const source = card("Nebula");
    const target = card("Trade OS");
    cardBox(target, 0, 100);
    const hit = vi.spyOn(document, "elementFromPoint");
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='app-card']")]
      .map(element => element.getAttribute("data-app-card-id"));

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
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "nebula", pinned: false, index: 0 });
  });

  it("places a card last when dropped on the gap after the last card", async () => {
    view(snapshot(APPS));
    const source = card("Trade OS");
    const cardIds = () => [...container.querySelectorAll<HTMLElement>("[data-testid='app-card']")]
      .map(element => element.getAttribute("data-app-card-id"));

    await fire(source, pointerEvent("pointerdown", 0, 50));
    await fire(window, pointerEvent("pointermove", 10, 50));
    const gap = container.querySelector<HTMLElement>("[data-testid='app-unpin-dropzone']");
    expect(gap).not.toBeNull();
    expect(gap!.getAttribute("data-drop-end")).toBe("false");
    gap!.getBoundingClientRect = () => rectOf(300, 0, 100, 100);
    await fire(window, pointerEvent("pointermove", 350, 50));
    // The preview keeps the cards where they are while the gap highlights.
    expect(cardIds()).toEqual(["system-monitor", "trade-os", "nebula"]);
    expect(gap!.className).toContain("border-accent");
    await fire(window, pointerEvent("pointerup", 350, 50));
    expect(invokeCommand).toHaveBeenCalledWith("apps_move", { id: "trade-os", pinned: false, index: 1 });
  });

  it("does not start a drag while a search narrows the list", async () => {
    view(snapshot(APPS));
    type("e");
    const source = card("Trade OS");
    const target = card("System monitor");
    cardBox(target, 0, 100);
    await drag(source, target, 90);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_move")).toHaveLength(0);
  });

  it("keeps the failure visible when a move cannot be saved", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_move")
        throw new Error("app trade-os does not exist");
      return undefined;
    });
    view(snapshot(APPS));
    const source = card("Trade OS");
    const target = card("Nebula");
    cardBox(target, 0, 100);
    await drag(source, target, 90);
    expect(container.textContent).toContain("app trade-os does not exist");
  });
});

describe("opening a app", () => {
  it("replaces the list with a sandboxed frame holding the session URL", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "system-monitor", theme: "dark" });
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='app-frame']")!;
    expect(frame.getAttribute("src")).toBe(SESSION_URL);
    const sandbox = frame.getAttribute("sandbox") ?? "";
    expect(sandbox).toContain("allow-scripts");
    expect(sandbox).toContain("allow-same-origin");
    // A app must not navigate the app away, or escape the frame.
    expect(sandbox).not.toContain("allow-top-navigation");
    // The list stays mounted behind the frame (so it keeps its query and scroll),
    // hidden from the reader.
    const list = container.querySelector<HTMLElement>("[data-testid='app-list']")!;
    expect(list.hidden).toBe(true);
  });

  it("opens the app the shell requests, switching between kept-alive frames without remounting", async () => {
    view(snapshot(APPS), { openRequest: { id: "trade-os", nonce: 1 } });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "trade-os", theme: "dark" });
    const first = appFrame();
    expect(container.querySelector<HTMLElement>("[data-testid='app-list']")!.hidden).toBe(true);

    view(snapshot(APPS), { openRequest: { id: "system-monitor", nonce: 2 } });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "system-monitor", theme: "dark" });
    const second = appFrame();
    expect(second).not.toBe(first);
    expect(container.contains(first)).toBe(true);

    view(snapshot(APPS), { openRequest: { id: "trade-os", nonce: 3 } });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(appFrame()).toBe(first);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(2);
  });

  it("switches to a remote app requested by the shell and opens its frame", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { appId?: string; type: string } };
        if (payload.command.type === "list_apps")
          return snapshot(APPS);
        if (payload.command.type === "open_app")
          return { appId: payload.command.appId, html: "<!doctype html><html><body>trade</body></html>", title: "Trade OS", token: "tok-1" };
      }
      return undefined;
    });
    view(snapshot([]), {
      openRequest: { desktopId: "desktop_studio", id: "trade-os", nonce: 1 },
      remotePeers: [remotePeer()],
    });
    await flushRemote();
    expect(container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!.value).toBe("desktop_studio");
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).not.toBeNull();
    expect(invokeCommand).toHaveBeenCalledWith("remote_peer_request", {
      command: { appId: "trade-os", appTheme: "dark", type: "open_app" },
      desktopId: "desktop_studio",
      lane: "list",
    });
  });

  it("reuses the remote list the palette fetched instead of asking the host twice", async () => {
    let listCalls = 0;
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { appId?: string; type: string } };
        if (payload.command.type === "list_apps") {
          listCalls += 1;
          return snapshot(APPS);
        }
        if (payload.command.type === "open_app")
          return { appId: payload.command.appId, html: "<!doctype html><html><body>trade</body></html>", title: "Trade OS", token: "tok-1" };
      }
      return undefined;
    });
    // The palette reads the list before the row is chosen.
    await act(async () => {
      await fetchRemoteApps("desktop_studio");
    });
    expect(listCalls).toBe(1);
    view(snapshot([]), {
      openRequest: { desktopId: "desktop_studio", id: "trade-os", nonce: 1 },
      remotePeers: [remotePeer()],
    });
    await flushRemote();
    expect(listCalls).toBe(1);
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).not.toBeNull();
  });

  it("keeps kept-alive local frames intact when a remote app opens from the palette", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_open")
        return SESSION_URL;
      if (command === "remote_peer_request") {
        const payload = args as { command: { appId?: string; type: string } };
        if (payload.command.type === "list_apps")
          return snapshot(APPS);
        if (payload.command.type === "open_app")
          return { appId: payload.command.appId, html: "<!doctype html><html><body>trade</body></html>", title: "Trade OS", token: "tok-1" };
      }
      return undefined;
    });
    const peers = [remotePeer()];
    view(snapshot(APPS), { remotePeers: peers });
    await click(openButton("System monitor"));
    await flushRemote();
    const localFrame = appFrame();
    expect(localFrame).toBeTruthy();

    view(snapshot(APPS), {
      openRequest: { desktopId: "desktop_studio", id: "trade-os", nonce: 1 },
      remotePeers: peers,
    });
    await flushRemote();
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).not.toBeNull();
    expect(container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!.value).toBe("desktop_studio");
    // The local kept-alive document remains mounted (hidden) behind the remote one.
    expect(container.contains(localFrame)).toBe(true);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(1);

    view(snapshot(APPS), {
      openRequest: { desktopId: "local", id: "trade-os", nonce: 2 },
      remotePeers: peers,
    });
    await flushRemote();
    expect(container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!.value).toBe("local");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(2);
    const frames = [...container.querySelectorAll<HTMLIFrameElement>("iframe[data-testid='app-frame']")];
    expect(frames).toHaveLength(2);
    // The earlier local frame was reactivated, not remounted.
    expect(frames[0]).toBe(localFrame);
  });

  it("shows a remote error or empty list without crashing when the requested app is missing", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return { apps: [], error: "host list failed", serverRunning: false };
      }
      return undefined;
    });
    view(snapshot(APPS), {
      openRequest: { desktopId: "desktop_studio", id: "trade-os", nonce: 1 },
      remotePeers: [remotePeer()],
    });
    await flushRemote();
    expect(container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!.value).toBe("desktop_studio");
    expect(container.textContent).toContain("host list failed");
    expect(container.querySelector("[data-testid='remote-app-list']")).not.toBeNull();

    invokeCommand.mockImplementation(async (command) => {
      if (command === "remote_peer_request")
        throw new Error("desktop is offline");
      return undefined;
    });
    view(snapshot(APPS), {
      openRequest: { desktopId: "desktop_studio", id: "trade-os", nonce: 2 },
      remotePeers: [remotePeer()],
    });
    await flushRemote();
    expect(container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!.value).toBe("desktop_studio");
    expect(container.textContent).toContain("desktop is offline");
  });

  it("restores the same document when coming back to a app from the list", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const frame = appFrame();
    const src = frame.getAttribute("src");

    await click(backButton());
    expect(activeAppFrame()).toBeNull();
    expect(container.querySelector<HTMLElement>("[data-testid='app-list']")!.hidden).toBe(false);
    // The page stays mounted (hidden): nothing reloaded it on the way back.
    expect(container.contains(frame)).toBe(true);
    expect(frame.getAttribute("src")).toBe(src);

    await click(openButton("System monitor"));
    expect(appFrame()).toBe(frame);
    expect(frame.getAttribute("src")).toBe(src);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(1);
  });

  it("keeps every visited app alive while switching between them", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const first = appFrame();
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const second = appFrame();
    expect(second).not.toBe(first);
    expect(appFrame().closest("section")!.getAttribute("aria-label")).toBe("Trade OS");
    // Both documents are still mounted; the first one is just hidden.
    expect(container.contains(first)).toBe(true);

    await press("ArrowLeft");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(appFrame()).toBe(first);
    expect(appFrame().closest("section")!.getAttribute("aria-label")).toBe("System monitor");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(2);
  });

  it("keeps frames by LRU activation rather than mount order", async () => {
    const fourth: AppsSnapshot["apps"][number] = {
      id: "notes",
      title: "Notes",
      description: "Scratch notes",
      icon: "notebook",
      hasBackend: false,
      pinned: false,
      status: "ok",
      lastOpened: null,
    };
    view(snapshot([...APPS, fourth]));

    async function openFromList(title: string) {
      await click(openButton(title));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      return appFrame();
    }
    async function loadedFrame(frame: HTMLIFrameElement) {
      // The injected runtime acknowledges a state flush synchronously. Test
      // frames must do the same before their page may be discarded.
      const post = vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, registered: true, ok: true },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      return post;
    }

    // Open A, B, C in turn (each leaving the previous one hidden).
    const frameA = await openFromList("System monitor");
    const postA = await loadedFrame(frameA);
    await click(backButton());
    expect(postA.mock.calls.map(call => call[0])).toContainEqual({ type: "future-app:visibility", active: false });

    const frameB = await openFromList("Trade OS");
    await loadedFrame(frameB);
    await click(backButton());

    const frameC = await openFromList("Nebula");
    await loadedFrame(frameC);
    await click(backButton());

    // Reactivate A: it is already mounted, so it is shown again in place and
    // becomes the most recently used frame.
    postA.mockClear();
    const openedAgain = await openFromList("System monitor");
    expect(openedAgain).toBe(frameA);
    expect(postA.mock.calls.map(call => call[0])).toContainEqual({ type: "future-app:visibility", active: true });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(3);
    await click(backButton());

    // Opening D flushes and evicts B (least recently used), not A (oldest
    // mounted): activation order was A, B, C, then A -> LRU is B.
    const frameD = await openFromList("Notes");
    await act(async () => {
      await Promise.resolve();
    });
    expect(frameD).not.toBe(frameA);
    expect(container.contains(frameB)).toBe(false);
    expect(container.contains(frameA)).toBe(true);
    expect(container.contains(frameC)).toBe(true);
    expect(container.contains(frameD)).toBe(true);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(4);
  });

  it("drops a removed app's kept-alive frame so its slot is free again", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const kept = appFrame();
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.contains(kept)).toBe(true);

    view(snapshot(APPS.filter(entry => entry.id !== "system-monitor")));
    expect(container.contains(kept)).toBe(false);
    expect(container.textContent).not.toContain("System monitor");
  });

  it("goes fullscreen over the window, keeping the same document", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const frame = appFrame();
    const section = frame.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();

    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    expect(section.getAttribute("data-fullscreen")).toBe("true");
    // The app is not reloaded on the way in: same node, same src.
    expect(appFrame()).toBe(frame);
    expect(windowApi.setFullscreen).toHaveBeenCalledWith(true);
    // The frame's own title bar steps aside too; only Escape brings it back.
    expect(section.querySelector("header")).toBeNull();
    expect(section.querySelector("button")).toBeNull();
  });

  it("restores the title bar when Escape leaves fullscreen", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      await Promise.resolve();
    });
    const section = container.querySelector("iframe[data-testid='app-frame']")!.closest("section")!;
    expect(section.getAttribute("data-fullscreen")).toBeNull();
    expect(section.querySelector("header")).not.toBeNull();
    expect(windowApi.setFullscreen).toHaveBeenLastCalledWith(false);
  });

  it("does not drop a reader who was already in native fullscreen", async () => {
    windowApi.isFullscreen.mockResolvedValue(true);
    view(snapshot(APPS));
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

  it("leaves fullscreen when the app frame forwards Escape", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='app-frame']")!;
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:escape" },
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
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='app-frame']")!;
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:escape" },
        source: window,
      }));
      await Promise.resolve();
    });
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBe("true");
  });

  it("collects inline element comments and sends them as one message", async () => {
    const onSendModify = vi.fn();
    view(snapshot(APPS), { onSendModify });
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='app-frame']")!;

    const comment = async (selector: string, text: string, body: string) => {
      await act(async () => {
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:comment", selector, text, comment: body },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
        await Promise.resolve();
      });
    };
    await comment("main > section.card-cpu", "CPU 12%", "Make this card taller");
    expect(container.textContent).toContain("main > section.card-cpu");
    expect(container.textContent).toContain("Make this card taller");
    expect(container.querySelectorAll("[data-testid='app-annotation']")).toHaveLength(1);

    await comment(".card-gpu", "GPU 0%", "Use a line chart");
    expect(container.querySelectorAll("[data-testid='app-annotation']")).toHaveLength(2);

    // A final general request typed but not added yet is sent too.
    typeTextarea("Overall darker palette");
    await click(buttonByText(container, "Send to agent"));
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe("system-monitor");
    const prompt = String(onSendModify.mock.calls[0]?.[1] ?? "");
    expect(prompt).toContain("Modify the app \"System monitor\" (subdirectory `system-monitor/`):");
    expect(prompt).toContain("Element `main > section.card-cpu` (text: CPU 12%):");
    expect(prompt).toContain("Make this card taller");
    expect(prompt).toContain("Element `.card-gpu` (text: GPU 0%):");
    expect(prompt).toContain("Use a line chart");
    expect(prompt).toContain("General:");
    expect(prompt).toContain("Overall darker palette");
    // The composer closes and the frame stays.
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();
    expect(container.querySelector("iframe[data-testid='app-frame']")).not.toBeNull();
  });

  it("prompts before reloading when the agent commits an update", async () => {
    vi.useFakeTimers();
    try {
      const onSendModify = vi.fn();
      let commits = [{ sha: "oldsha", subject: "Old version", date: "2026-01-01" }];
      invokeCommand.mockImplementation(async (command) => {
        if (command === "apps_open")
          return SESSION_URL;
        if (command === "apps_history")
          return commits;
        return undefined;
      });
      view(snapshot(APPS), { onSendModify });
      await click(openButton("System monitor"));
      const opensBefore = invokeCommand.mock.calls.filter(([command]) => command === "apps_open").length;

      await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
      typeTextarea("Make the cards larger");
      await click(buttonByText(container, "Send to agent"));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(onSendModify).toHaveBeenCalledTimes(1);
      expect(container.querySelector("[data-testid='app-update-banner']")).toBeNull();

      commits = [
        { sha: "newsha", subject: "Make cards larger", date: "2026-01-02" },
        { sha: "oldsha", subject: "Old version", date: "2026-01-01" },
      ];
      await act(async () => {
        await vi.advanceTimersByTimeAsync(3000);
      });
      expect(container.querySelector("[data-testid='app-update-banner']")?.textContent)
        .toContain("A new version is ready");
      // The old page stays mounted until the reader accepts.
      expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(opensBefore);

      await click(container.querySelector<HTMLButtonElement>("[data-testid='app-update-accept']")!);
      expect(container.querySelector("[data-testid='app-update-banner']")).toBeNull();
      expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(opensBefore + 1);
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("reloads automatically when returning after an update lands while the app view is hidden", async () => {
    const onSendModify = vi.fn();
    let commits = [{ sha: "oldsha", subject: "Old version", date: "2026-01-01" }];
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open")
        return SESSION_URL;
      if (command === "apps_history")
        return commits;
      return undefined;
    });
    view(snapshot(APPS), { onSendModify });
    await click(openButton("System monitor"));
    const opensBefore = invokeCommand.mock.calls.filter(([command]) => command === "apps_open").length;

    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    typeTextarea("Make the cards larger");
    await click(buttonByText(container, "Send to agent"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    // Another section covers the kept-alive app while the agent commits.
    view(snapshot(APPS), { onSendModify, active: false });
    commits = [
      { sha: "newsha", subject: "Make cards larger", date: "2026-01-02" },
      { sha: "oldsha", subject: "Old version", date: "2026-01-01" },
    ];
    view(snapshot(APPS), { onSendModify, active: true });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='app-update-banner']")).toBeNull();
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(opensBefore + 1);
  });

  it("reloads a kept-alive app when its files changed while another section covered it", async () => {
    let commits = [{ sha: "oldsha", subject: "Old version", date: "2026-01-01" }];
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open")
        return SESSION_URL;
      if (command === "apps_history")
        return commits;
      return undefined;
    });
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const opensBefore = invokeCommand.mock.calls.filter(([command]) => command === "apps_open").length;

    view(snapshot(APPS), { active: false });
    commits = [
      { sha: "newsha", subject: "Changed elsewhere", date: "2026-01-02" },
      { sha: "oldsha", subject: "Old version", date: "2026-01-01" },
    ];
    view(snapshot(APPS), { active: true });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(opensBefore + 1);
  });

  it("sends the app's resolved theme tokens with the annotate message", async () => {
    const rootStyle = document.documentElement.style;
    rootStyle.setProperty("--color-surface", "#102030");
    rootStyle.setProperty("--color-ink", "#f0f0f0");
    rootStyle.setProperty("--color-line", "#334455");
    rootStyle.setProperty("--color-accent-fill", "#abcdef");
    try {
      view(snapshot(APPS));
      await click(openButton("System monitor"));
      const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='app-frame']")!;
      const post = vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation(() => {});
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);

      const annotate = post.mock.calls
        .map(call => call[0] as { type?: string; enabled?: boolean; palette?: Record<string, string> })
        .find(message => message?.type === "future-app:annotate" && message.enabled === true);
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
    view(snapshot(APPS), { onSendModify });
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='app-annotation-input']")!;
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
    expect(container.querySelectorAll("[data-testid='app-attachment']")).toHaveLength(1);
    expect(container.querySelector<HTMLImageElement>("[data-testid='app-attachment'] img")?.getAttribute("src")).toBe("asset:///tmp/pasted.png");

    await click(buttonByText(container, "Send to agent"));
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[2]).toEqual([
      { kind: "image", name: "pasted.png", path: "/tmp/pasted.png", temporary: true },
    ]);
  });

  it("ignores element comments that did not come from the app frame", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:comment", selector: "body > script", text: "forged", comment: "forged" },
        origin: "http://evil.example",
        source: window,
      }));
      await Promise.resolve();
    });
    expect(container.textContent).not.toContain("body > script");
    expect(container.querySelectorAll("[data-testid='app-annotation']")).toHaveLength(0);
  });

  it("offers a retry when the frame URL cannot be minted", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open")
        throw new Error("the app service is not running");
      return undefined;
    });
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    expect(container.textContent).toContain("the app service is not running");
    expect(container.textContent).toContain("Retry");
    expect(container.querySelector("iframe")).toBeNull();
  });
});

describe("app history and rollback", () => {
  const COMMITS = [
    {
      sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      shortSha: "bbbbbbb",
      time: "2026-12-20T10:30:00Z",
      author: "FutureOS",
      subject: "app(system-monitor): v2",
      body: "",
    },
    {
      sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      shortSha: "aaaaaaa",
      time: "2026-12-19T09:15:00Z",
      author: "FutureOS",
      subject: "Create app",
      body: "",
    },
  ];

  function rollbackReport(applied: boolean) {
    return {
      appId: "system-monitor",
      target: COMMITS[1]!.sha,
      targetShort: COMMITS[1]!.shortSha,
      targetSubject: COMMITS[1]!.subject,
      targetTime: COMMITS[1]!.time,
      current: COMMITS[0]!.sha,
      commit: applied ? "dddddddddddddddddddddddddddddddddddddddd" : null,
      files: [{ path: "system-monitor/index.html", status: "modified" }],
      applied,
    };
  }

  async function settleDialog() {
    for (let index = 0; index < 6; index += 1) {
      await act(async () => {
        await Promise.resolve();
      });
    }
  }

  it("opens the history dialog from the toolbar, previews the dry run, confirms rollback and reloads the iframe with a fresh session", async () => {
    let opens = 0;
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_open") {
        opens += 1;
        return opens === 1
          ? SESSION_URL
          : "http://127.0.0.1:4321/a/system-monitor/#__token=fresh&__theme=dark";
      }
      if (command === "apps_history")
        return COMMITS;
      if (command === "apps_rollback") {
        const { apply } = args as { apply: boolean };
        return rollbackReport(apply);
      }
      return undefined;
    });
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(appFrame().getAttribute("src")).toBe(SESSION_URL);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-button']")!);
    await settleDialog();
    expect(invokeCommand).toHaveBeenCalledWith("apps_history", { id: "system-monitor", limit: undefined });
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(2);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await settleDialog();
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent).toContain("aaaaaaa");
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "system-monitor",
      commit: COMMITS[1]!.sha,
      apply: false,
    });
    expect(container.querySelector("[data-testid='app-history-preview-file']")?.textContent)
      .toContain("system-monitor/index.html");
    // The preview alone has not reloaded the page or changed the runner URL yet.
    expect(appFrame().getAttribute("src")).toBe(SESSION_URL);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await settleDialog();

    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "system-monitor",
      commit: COMMITS[1]!.sha,
      apply: true,
    });
    expect(invokeCommand.mock.calls.filter(([command, args]) => command === "apps_history"
      && (args as { limit?: number } | undefined)?.limit === undefined)).toHaveLength(2);
    expect(appFrame().getAttribute("src")).toContain("__token=fresh");
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent).toContain("aaaaaaa");
  });

  it("undoes the last change from the toolbar and reloads only that kept-alive frame", async () => {
    let systemOpens = 0;
    const tradeUrl = "http://127.0.0.1:4321/a/trade-os/#__token=trade&__theme=dark";
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_open") {
        const { id } = args as { id: string };
        if (id === "trade-os")
          return tradeUrl;
        systemOpens += 1;
        return systemOpens === 1
          ? SESSION_URL
          : "http://127.0.0.1:4321/a/system-monitor/#__token=undone&__theme=dark";
      }
      if (command === "apps_history")
        return COMMITS;
      if (command === "apps_rollback") {
        const { apply } = args as { apply: boolean };
        return rollbackReport(apply);
      }
      return undefined;
    });
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await settleDialog();
    expect(appFrame().getAttribute("src")).toBe(SESSION_URL);

    // Keep a second app alive; undoing in the first must reload only its frame.
    view(snapshot(APPS), { openRequest: { id: "trade-os", nonce: 2 } });
    await settleDialog();
    const tradeFrame = appFrame();
    expect(tradeFrame.getAttribute("src")).toBe(tradeUrl);

    view(snapshot(APPS), { openRequest: { id: "system-monitor", nonce: 3 } });
    await settleDialog();
    const beforeUndo = appFrame();
    expect(beforeUndo.getAttribute("src")).toBe(SESSION_URL);
    expect(container.contains(tradeFrame)).toBe(true);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-undo-button']")!);
    await settleDialog();
    // Opening undo previews the previous version straight away (dry run only).
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "system-monitor",
      commit: COMMITS[1]!.sha,
      apply: false,
    });
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent).toContain("aaaaaaa");
    expect(container.querySelector("[data-testid='app-history-preview-file']")?.textContent)
      .toContain("system-monitor/index.html");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await settleDialog();
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "system-monitor",
      commit: COMMITS[1]!.sha,
      apply: true,
    });
    expect(appFrame().getAttribute("src")).toContain("__token=undone");
    // The other kept-alive document and the frame slot stay untouched.
    expect(container.contains(tradeFrame)).toBe(true);
    expect(tradeFrame.getAttribute("src")).toBe(tradeUrl);
    expect(tradeFrame.closest("[hidden]")).not.toBeNull();
    expect(container.querySelectorAll("[data-app-frame-active='true']")).toHaveLength(1);
  });
});

async function press(key: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    await Promise.resolve();
  });
}

function selectedCardId(): string | null {
  return container.querySelector<HTMLElement>("[data-app-card-id][data-selected='true']")?.getAttribute("data-app-card-id") ?? null;
}

function activeAppFrame(): HTMLIFrameElement | null {
  return container.querySelector<HTMLIFrameElement>("[data-app-frame-active='true'] iframe[data-testid='app-frame']");
}

function appFrame(): HTMLIFrameElement {
  const frame = activeAppFrame();
  if (!frame)
    throw new Error("no active app frame");
  return frame;
}

function backButton(): HTMLButtonElement {
  return container.querySelector<HTMLButtonElement>("[data-app-frame-active='true'] button[aria-label='Back to the list']")!;
}

function lastAppOpen() {
  const calls = invokeCommand.mock.calls.filter(([command]) => command === "apps_open");
  return calls[calls.length - 1];
}

async function forwardKey(frame: HTMLIFrameElement, key: string, over: Partial<{ source: Window; origin: string }> = {}) {
  await act(async () => {
    window.dispatchEvent(new MessageEvent("message", {
      // `code` is left out the way a browser forwards a key it has no code for — the
      // dispatcher falls back to the key itself, as it does for a synthetic press.
      data: { type: "future-app:key", key, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, repeat: false },
      origin: over.origin ?? new URL(SESSION_URL).origin,
      source: over.source ?? frame.contentWindow,
    }));
    await Promise.resolve();
  });
}

describe("keyboard shortcuts", () => {
  it("walks the cards with the arrow keys and opens the selected one with Enter", async () => {
    view(snapshot(APPS));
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
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "trade-os", theme: "dark" });
    expect(container.querySelector("iframe[data-testid='app-frame']")).not.toBeNull();
  });

  it("leaves arrow keys to the search field while the reader is typing", async () => {
    view(snapshot(APPS));
    const input = container.querySelector<HTMLInputElement>("input[aria-label]")!;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
      await Promise.resolve();
    });
    expect(selectedCardId()).toBe("system-monitor");
  });

  it("switches to the next and previous app while one is open", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(lastAppOpen()).toEqual(["apps_open", { id: "system-monitor", theme: "dark" }]);

    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
    });
    expect(lastAppOpen()).toEqual(["apps_open", { id: "trade-os", theme: "dark" }]);
    await press("ArrowRight");
    await act(async () => {
      await Promise.resolve();
    });
    expect(lastAppOpen()).toEqual(["apps_open", { id: "nebula", theme: "dark" }]);
    // Coming back to a visited app restores its kept-alive page: no new
    // session is minted, the old document is simply shown again.
    await press("ArrowRight");
    expect(appFrame().closest("section")!.getAttribute("aria-label")).toBe("System monitor");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(3);
    await press("ArrowLeft");
    expect(appFrame().closest("section")!.getAttribute("aria-label")).toBe("Nebula");
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(3);
  });

  it("toggles fullscreen with f, and Escape steps back one layer at a time", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const section = appFrame().closest("section")!;

    await press("f");
    expect(section.getAttribute("data-fullscreen")).toBe("true");
    expect(windowApi.setFullscreen).toHaveBeenCalledWith(true);

    // First Escape leaves fullscreen — it does not also leave the app.
    await press("Escape");
    expect(section.getAttribute("data-fullscreen")).toBeNull();
    expect(appFrame()).toBeTruthy();

    // With the modify box open, Escape closes it before leaving the app.
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();
    await press("Escape");
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();
    expect(appFrame()).toBeTruthy();

    // Then Escape returns to the list, with the app it left selected.
    await press("Escape");
    expect(activeAppFrame()).toBeNull();
    expect(selectedCardId()).toBe("system-monitor");
  });

  it("answers keys forwarded from the app frame, and ignores other windows", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    const frame = appFrame();
    await forwardKey(frame, "f");
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBe("true");

    await forwardKey(frame, "Escape");
    expect(frame.closest("section")!.getAttribute("data-fullscreen")).toBeNull();

    await forwardKey(frame, "ArrowRight");
    expect(lastAppOpen()).toEqual(["apps_open", { id: "trade-os", theme: "dark" }]);

    // A message from anywhere else is not a key press from this app.
    const opened = invokeCommand.mock.calls.filter(([command]) => command === "apps_open").length;
    await forwardKey(frame, "ArrowRight", { source: window });
    await forwardKey(frame, "ArrowRight", { origin: "http://evil.example" });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(opened);
  });

  it("clears the modify box when the keyboard switches to another app", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Modify']")!);
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();
    await press("ArrowRight");
    expect(lastAppOpen()).toEqual(["apps_open", { id: "trade-os", theme: "dark" }]);
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();
  });

  it("keeps fullscreen when the keyboard switches apps", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await press("f");
    await press("ArrowRight");
    expect(lastAppOpen()).toEqual(["apps_open", { id: "trade-os", theme: "dark" }]);
    expect(appFrame().closest("section")!.getAttribute("data-fullscreen")).toBe("true");
  });
});

describe("remembering the view", () => {
  it("returns to the app that was open when the view remounts", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    expect(window.localStorage.getItem("future.apps.openId")).toBe("system-monitor");

    act(() => root.unmount());
    container.remove();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    invokeCommand.mockClear();
    view(snapshot(APPS));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("iframe[data-testid='app-frame']")).not.toBeNull();
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "system-monitor", theme: "dark" });
  });

  it("stays on the list when the last view was the list", async () => {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await click(backButton());
    expect(window.localStorage.getItem("future.apps.openId")).toBeNull();
    expect(activeAppFrame()).toBeNull();
    expect(card("Trade OS")).toBeTruthy();
  });

  it("falls back to the list when the remembered app no longer exists", () => {
    window.localStorage.setItem("future.apps.openId", "deleted-app");
    view(snapshot(APPS));
    expect(container.querySelector("iframe")).toBeNull();
    expect(card("Trade OS")).toBeTruthy();
    expect(window.localStorage.getItem("future.apps.openId")).toBeNull();
  });
  it("shows a app that is still being built as building, then opens it when it is ready", async () => {
    const base = APPS[0]!;
    const draft = { ...base, draft: true };
    view(snapshot([draft, APPS[1]!]));
    expect(card("System monitor").textContent).toContain("Building");
    await click(openButton("System monitor"));
    expect(container.querySelector("[data-testid='app-building']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(invokeCommand).not.toHaveBeenCalledWith("apps_open", expect.anything());

    // The list snapshot refreshes once the agent clears the draft flag: the
    // frame opens on its own, without the reader clicking again.
    view(snapshot([{ ...draft, draft: false }, APPS[1]!]));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='app-building']")).toBeNull();
    expect(container.querySelector("iframe[data-testid='app-frame']")).not.toBeNull();
    expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "system-monitor", theme: "dark" });
  });

  it("edits a app's name and description inline from the card", async () => {
    const onReload = vi.fn();
    view(snapshot(APPS), { onReload });
    await click(container.querySelector<HTMLButtonElement>("[data-app-edit='trade-os']")!);
    const form = container.querySelector<HTMLFormElement>("[data-app-edit-form]")!;
    expect(form.getAttribute("data-app-edit-form")).toBe("trade-os");
    expect(container.querySelector("[data-app-card-id='trade-os']")?.getAttribute("data-editing")).toBe("true");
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
    expect(invokeCommand).toHaveBeenCalledWith("apps_update_meta", {
      id: "trade-os",
      title: "Market board",
      description: "New description",
    });
    expect(onReload).toHaveBeenCalled();
    expect(container.querySelector("[data-app-edit-form]")).toBeNull();
  });

  it("clears the description when it is emptied and rejects an empty name", async () => {
    view(snapshot(APPS));
    await click(container.querySelector<HTMLButtonElement>("[data-app-edit='trade-os']")!);
    const form = () => container.querySelector<HTMLFormElement>("[data-app-edit-form]")!;
    const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    const setArea = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    act(() => {
      const name = form().querySelector<HTMLInputElement>("input")!;
      setInput.call(name, "   ");
      name.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(buttonByText(form(), "Save"));
    expect(form().textContent).toContain("Name cannot be empty");
    expect(invokeCommand).not.toHaveBeenCalledWith("apps_update_meta", expect.anything());

    act(() => {
      const name = form().querySelector<HTMLInputElement>("input")!;
      const description = form().querySelector<HTMLTextAreaElement>("textarea")!;
      setInput.call(name, "Trade OS");
      name.dispatchEvent(new Event("input", { bubbles: true }));
      setArea.call(description, "");
      description.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(buttonByText(form(), "Save"));
    expect(invokeCommand).toHaveBeenCalledWith("apps_update_meta", {
      id: "trade-os",
      title: "Trade OS",
      description: null,
    });
  });

  it("keeps the edit form open with the failure when saving fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_update_meta")
        throw new Error("app.json is read-only");
      return undefined;
    });
    view(snapshot(APPS));
    await click(container.querySelector<HTMLButtonElement>("[data-app-edit='trade-os']")!);
    await click(buttonByText(container.querySelector<HTMLFormElement>("[data-app-edit-form]")!, "Save"));
    expect(container.querySelector("[data-app-edit-form]")?.textContent).toContain("app.json is read-only");
  });

  it("cancels an inline edit with Escape and never opens the app from the form", async () => {
    view(snapshot(APPS));
    await click(container.querySelector<HTMLButtonElement>("[data-app-edit='trade-os']")!);
    const form = container.querySelector<HTMLFormElement>("[data-app-edit-form]")!;
    act(() => {
      form.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector("[data-app-edit-form]")).toBeNull();
    expect(invokeCommand).not.toHaveBeenCalledWith("apps_open", expect.anything());
  });

  it("asks before deleting a app and removes it when confirmed", async () => {
    const onReload = vi.fn();
    view(snapshot(APPS), { onReload });
    const remove = container.querySelector<HTMLButtonElement>("[data-app-delete='trade-os']")!;
    await click(remove);
    expect(container.querySelector("[role='dialog']")?.textContent).toContain("Delete the app \"Trade OS\"");
    expect(invokeCommand).not.toHaveBeenCalledWith("apps_remove", expect.anything());
    await click(buttonByText(container, "Delete"));
    expect(invokeCommand).toHaveBeenCalledWith("apps_remove", { id: "trade-os" });
    expect(onReload).toHaveBeenCalled();
  });

  it("keeps the delete dialog open and shows the failure when removal fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_remove")
        throw new Error("app service refused");
      return undefined;
    });
    view(snapshot(APPS));
    await click(container.querySelector<HTMLButtonElement>("[data-app-delete='trade-os']")!);
    await click(buttonByText(container, "Delete"));
    expect(container.querySelector("[role='dialog']")?.textContent).toContain("app service refused");
  });
});

describe("live app updates", () => {
  async function openedFrame() {
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const frame = appFrame();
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
    view(snapshot(APPS));
    await act(async () => {
      await Promise.resolve();
    });

    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(1);
    expect(appFrame()).toBe(frame);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-app:theme", theme: "light" });
  });

  it("keeps a hidden frame mounted when its state flush is unacknowledged or fails", async () => {
    const fourth: AppsSnapshot["apps"][number] = {
      id: "notes",
      title: "Notes",
      description: "Scratch notes",
      icon: "notebook",
      hasBackend: false,
      pinned: false,
      status: "ok",
      lastOpened: null,
    };
    view(snapshot([...APPS, fourth]));
    const origin = new URL(SESSION_URL).origin;
    async function openAndLoad(title: string, answer: { registered: boolean; ok: boolean }) {
      await click(openButton(title));
      const frame = appFrame();
      vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, ...answer },
          origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      return frame;
    }

    const frameA = await openAndLoad("System monitor", { registered: true, ok: true });
    await click(backButton());
    await openAndLoad("Trade OS", { registered: false, ok: false });
    await click(backButton());
    await openAndLoad("Nebula", { registered: true, ok: true });
    await click(backButton());
    // Reactivate A, so the least recently used hidden frame is Trade OS.
    await click(openButton("System monitor"));
    expect(appFrame()).toBe(frameA);
    await click(backButton());

    await openAndLoad("Notes", { registered: true, ok: true });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    // Trade OS never confirmed its flush. It stays mounted instead of losing
    // whatever was in the page; the other acknowledged frames remain intact.
    expect(container.querySelectorAll("iframe[data-testid='app-frame']")).toHaveLength(4);
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(4);
  });

  it("uses the backend grace period after returning to the app list", async () => {
    vi.useFakeTimers();
    try {
      view(snapshot(APPS));
      await click(openButton("Trade OS"));
      const frame = appFrame();
      vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, registered: true, ok: true },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      await click(backButton());
      expect(container.contains(frame)).toBe(true);
      // No app is open on the list, but the hidden backend page still gets its
      // own 20 s grace period instead of the plain 60 s one.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(19_000);
      });
      expect(container.contains(frame)).toBe(true);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2_000);
      });
      expect(container.contains(frame)).toBe(false);
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("keeps the suspend timer when Chromium heap samples change", async () => {
    vi.useFakeTimers();
    const originalMemory = Object.getOwnPropertyDescriptor(performance, "memory");
    Object.defineProperty(performance, "memory", {
      configurable: true,
      value: { usedJSHeapSize: 10_000_000, jsHeapSizeLimit: 100_000_000 },
    });
    try {
      view(snapshot(APPS));
      await click(openButton("Trade OS"));
      const frame = appFrame();
      vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, registered: true, ok: true },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      await click(backButton());
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10_000);
      });
      // An unrelated render samples a different heap size but keeps the same
      // not-under-pressure decision; the 20 s grace period must not restart.
      Object.defineProperty(performance, "memory", {
        configurable: true,
        value: { usedJSHeapSize: 20_000_000, jsHeapSizeLimit: 100_000_000 },
      });
      view(snapshot(APPS));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(11_000);
      });
      expect(container.contains(frame)).toBe(false);
    }
    finally {
      if (originalMemory)
        Object.defineProperty(performance, "memory", originalMemory);
      else
        delete (performance as Performance & { memory?: unknown }).memory;
      vi.useRealTimers();
    }
  });

  it("releases a hidden frame after its grace period only when the flush succeeds", async () => {
    vi.useFakeTimers();
    try {
      view(snapshot(APPS));
      await click(openButton("Trade OS"));
      const frame = appFrame();
      vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, registered: true, ok: true },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      // Switch to another backend app: the hidden heavy page gets its short
      // grace period, and the visible page remains warm.
      await act(async () => {
        openButton("System monitor").click();
        await Promise.resolve();
        await Promise.resolve();
      });
      const visible = appFrame();
      expect(container.contains(frame)).toBe(true);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(21_000);
      });
      expect(container.contains(frame)).toBe(false);
      expect(container.contains(visible)).toBe(true);
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("caps the warm pool immediately when the host reports OS memory pressure", async () => {
    vi.useFakeTimers();
    try {
      invokeCommand.mockImplementation(async (command) => {
        if (command === "apps_open")
          return SESSION_URL;
        if (command === "apps_widget_summaries")
          return [];
        if (command === "apps_memory_status")
          return { totalBytes: 100, availableBytes: 5, underPressure: true };
        return undefined;
      });
      view(snapshot(APPS));
      await click(openButton("Trade OS"));
      const frame = appFrame();
      vi.spyOn(frame.contentWindow!, "postMessage").mockImplementation((message: unknown) => {
        const data = message as { type?: string; requestId?: number } | null;
        if (data?.type !== "future-app:flush-state" || typeof data.requestId !== "number")
          return;
        window.dispatchEvent(new MessageEvent("message", {
          data: { type: "future-app:state", requestId: data.requestId, registered: true, ok: true },
          origin: new URL(SESSION_URL).origin,
          source: frame.contentWindow,
        }));
      });
      await act(async () => {
        frame.dispatchEvent(new Event("load"));
        await Promise.resolve();
      });
      await act(async () => {
        openButton("System monitor").click();
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      const visible = appFrame();
      // The pressure policy shrinks the pool to the visible frame; the hidden
      // backend app is released as soon as it confirms its state instead of
      // waiting out the normal 20 s grace period.
      expect(container.contains(frame)).toBe(false);
      expect(container.contains(visible)).toBe(true);
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("tells a kept-alive frame when it leaves the screen and when it returns", async () => {
    const { frame, post } = await openedFrame();
    post.mockClear();

    await click(backButton());
    const hidden = post.mock.calls.map(call => call[0] as { type?: string; active?: boolean });
    expect(hidden).toContainEqual({ type: "future-app:visibility", active: false });
    expect(activeAppFrame()).toBeNull();

    post.mockClear();
    await click(openButton("System monitor"));
    expect(appFrame()).toBe(frame);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-app:visibility", active: true });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(1);
  });

  it("renews the session in place when a kept-alive app reports a 401", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open") {
        const count = invokeCommand.mock.calls.filter(([name]) => name === "apps_open").length;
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
        data: { type: "future-app:unauthorized" },
        origin: new URL(SESSION_URL).origin,
        source: frame.contentWindow,
      }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(2);
    expect(post.mock.calls.map(call => call[0])).toContainEqual({ type: "future-app:token", token: "renewed" });
    expect(appFrame()).toBe(frame);
  });

  it("ignores an unauthorized message from another window", async () => {
    const { frame } = await openedFrame();
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:unauthorized" },
        origin: new URL(SESSION_URL).origin,
        source: window,
      }));
      await Promise.resolve();
    });
    expect(frame).toBeTruthy();
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(1);
  });
});

describe("first-run guides", () => {
  function guide() {
    return document.querySelector<HTMLElement>("[data-testid='apps-guide']");
  }

  async function waitForGuide() {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    return guide();
  }

  async function next() {
    await click(document.querySelector<HTMLElement>("[data-testid='apps-guide-next']")!);
  }

  it("walks through the list once: add, pin, rename, delete and reorder", async () => {
    window.localStorage.removeItem(APPS_LIST_GUIDE_KEY);
    view(snapshot(APPS));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 5");
    expect(first!.textContent).toContain("Add an app");
    // The hover-only action buttons stay visible while the tour points at them.
    expect(card("Trade OS").querySelector("[data-app-pin]")!.className).toContain("opacity-100");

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
    expect(window.localStorage.getItem(APPS_LIST_GUIDE_KEY)).toBe("1");

    // Reopened from the header button; Skip closes it again.
    await click(container.querySelector<HTMLElement>("[data-testid='apps-guide-open']")!);
    expect(guide()!.getAttribute("data-guide-step")).toBe("0");
    await click(document.querySelector<HTMLElement>("[data-testid='apps-guide-skip']")!);
    expect(guide()).toBeNull();
  });

  it("shows only the add step when there are no apps yet", async () => {
    window.localStorage.removeItem(APPS_LIST_GUIDE_KEY);
    view(snapshot([]));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 1");
    expect(first!.textContent).toContain("Add an app");
    await next();
    expect(guide()).toBeNull();
  });

  it("walks through changing a app and opens the modify box for the element step", async () => {
    window.localStorage.removeItem(APP_MODIFY_GUIDE_KEY);
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    const first = await waitForGuide();
    expect(first).not.toBeNull();
    expect(first!.textContent).toContain("1 / 4");
    expect(first!.textContent).toContain("Change this app");
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();

    await next();
    expect(guide()!.getAttribute("data-guide-step")).toBe("1");
    expect(guide()!.textContent).toContain("Pick an element");
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();

    await next();
    expect(guide()!.textContent).toContain("Paste a screenshot");
    await next();
    expect(guide()!.textContent).toContain("Send the changes");
    await next();
    expect(guide()).toBeNull();
    expect(window.localStorage.getItem(APP_MODIFY_GUIDE_KEY)).toBe("1");
    // Finishing leaves the modify box open so the reader can try it.
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();
  });

  it("closes the modify box it opened when the app tour is skipped", async () => {
    window.localStorage.removeItem(APP_MODIFY_GUIDE_KEY);
    view(snapshot(APPS));
    await click(openButton("System monitor"));
    await waitForGuide();
    await next();
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();
    await click(document.querySelector<HTMLElement>("[data-testid='apps-guide-skip']")!);
    expect(guide()).toBeNull();
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();
    expect(window.localStorage.getItem(APP_MODIFY_GUIDE_KEY)).toBe("1");
  });
});

it("keeps the header and desktop switcher visible on a remote desktop's app list", async () => {
  invokeCommand.mockImplementation(async (command) => {
    if (command === "remote_peer_request")
      return snapshot(APPS);
    if (command === "apps_open")
      return SESSION_URL;
    return undefined;
  });
  view(snapshot(APPS), {
    remotePeers: [{
      desktopId: "desktop_studio",
      pairId: "pair_studio",
      name: "Studio iMac",
      icon: "laptop",
      connected: true,
      stopped: false,
      error: null,
      bridgeInstanceId: "bridge_studio",
      features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
      agentAvailable: true,
    }],
  });
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  expect(switcher).not.toBeNull();
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(switcher, "desktop_studio");
    switcher.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve();
  });
  await act(async () => await Promise.resolve());

  const header = [...container.querySelectorAll("header")].find(node => node.closest("[hidden]") === null);
  expect(header).toBeDefined();
  const remoteSwitcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  expect(remoteSwitcher.value).toBe("desktop_studio");
  expect(container.querySelector("[data-testid='remote-app-list']")).not.toBeNull();
  expect(container.querySelectorAll("[data-testid='app-card']").length).toBe(APPS.length);
  expect(container.querySelector("[data-testid='apps-diagnostics-open']")).not.toBeNull();
});

it("opens the app diagnostics panel from the local list header", async () => {
  const runtimeStatus = {
    server: { running: true, pid: 4242, port: 5555, startedAt: 1_700_000_000_000 },
    caches: {
      route: { entries: 1, bytes: 1024, budgetEntries: 100, budgetAppBytes: 1024, budgetTotalBytes: 4096 },
      html: { entries: 0, bytes: 0, budgetEntries: 10, budgetBytes: 1024 },
      remoteResource: { entries: 0, bytes: 0, budgetEntries: 10, budgetBytes: 1024 },
    },
    idle: { thresholdMs: 300000, unloaded: 1, dbsClosed: 1, loadedApps: ["system-monitor"] },
    isolation: { enabled: true, idleMs: 60000, workers: ["system-monitor"], spawns: 2, requests: 5, crashes: 0, idleExits: 1, fallbacks: 0 },
    apps: [
      {
        id: "system-monitor",
        title: "System monitor",
        status: "ok" as const,
        draft: false,
        hasBackend: true,
        ok: true,
        error: null,
        isolated: true,
        loaded: true,
        workerRunning: true,
        data: { path: "/home/.future/apps/system-monitor/data", bytes: 2048, files: 2 },
      },
    ],
  };
  invokeCommand.mockImplementation(async (command, args) => {
    if (command === "apps_status") {
      expect(args).toEqual({ ids: null });
      return runtimeStatus;
    }
    if (command === "apps_widget_summaries")
      return [];
    if (command === "apps_open")
      return SESSION_URL;
    return undefined;
  });
  view(snapshot(APPS));

  await click(container.querySelector<HTMLElement>("[data-testid='apps-diagnostics-open']")!);
  await flushRemote();

  expect(invokeCommand).toHaveBeenCalledWith("apps_status", { ids: null });
  expect(container.querySelector("[data-testid='app-diagnostics-service']")?.textContent).toContain("Running");
  expect(container.querySelector("[data-testid='app-diagnostics-app']")?.textContent).toContain("System monitor");
  expect(container.querySelector("[data-testid='app-diagnostics-app']")?.textContent).toContain("2.0 KiB in 2 file(s)");

  await click(container.querySelector<HTMLElement>("[data-testid='app-diagnostics-close']")!);
  expect(container.querySelector("[data-testid='app-diagnostics-service']")).toBeNull();
});

describe("remote app diagnostics", () => {
  function runtimeStatus(overrides: Record<string, unknown> = {}) {
    return {
      server: { running: true, pid: 4242, port: 5555, startedAt: 1_700_000_000_000 },
      caches: {
        route: { entries: 1, bytes: 1024, budgetEntries: 100, budgetAppBytes: 1024, budgetTotalBytes: 4096 },
        html: { entries: 0, bytes: 0, budgetEntries: 10, budgetBytes: 1024 },
        remoteResource: { entries: 0, bytes: 0, budgetEntries: 10, budgetBytes: 1024 },
      },
      idle: { thresholdMs: 300000, unloaded: 1, dbsClosed: 1, loadedApps: ["system-monitor"] },
      isolation: {
        enabled: true,
        idleMs: 60000,
        workers: ["system-monitor"],
        spawns: 2,
        requests: 5,
        crashes: 0,
        idleExits: 1,
        fallbacks: 0,
      },
      apps: [
        {
          id: "system-monitor",
          title: "System monitor",
          status: "ok" as const,
          draft: false,
          hasBackend: true,
          ok: true,
          error: null,
          isolated: true,
          loaded: true,
          workerRunning: true,
          data: { path: "/home/.future/apps/system-monitor/data", bytes: 1024, files: 2 },
        },
      ],
      ...overrides,
    };
  }

  it("opens remote diagnostics through app_status and never calls the local command", async () => {
    const requests: string[] = [];
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        requests.push(payload.command.type);
        if (payload.command.type === "list_apps")
          return snapshot(APPS);
        if (payload.command.type === "app_status")
          return runtimeStatus();
      }
      if (command === "apps_status")
        throw new Error("a remote list must not call the local status command");
      if (command === "apps_widget_summaries")
        return [];
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");
    expect(requests).not.toContain("app_status");

    await click(container.querySelector<HTMLElement>("[data-testid='apps-diagnostics-open']")!);
    await flushRemote();

    const statusCall = invokeCommand.mock.calls.find(([command, args]) =>
      command === "remote_peer_request"
      && (args as { command: { type: string } }).command.type === "app_status");
    expect(statusCall?.[1]).toEqual({
      desktopId: "desktop_studio",
      command: { type: "app_status" },
      lane: "list",
    });
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_status")).toHaveLength(0);
    expect(container.querySelector("[data-testid='app-diagnostics-service']")?.textContent).toContain("Running");
    expect(container.querySelector("[data-testid='app-diagnostics-service']")?.textContent).toContain("4,242");
    expect(container.querySelector("[data-testid='app-diagnostics-app']")?.textContent).toContain("System monitor");
    expect(container.querySelector("[data-testid='app-diagnostics-app']")?.textContent).toContain("1.0 KiB in 2 file(s)");
  });

  it("shows the remote service-down state and retries app_status", async () => {
    let calls = 0;
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot(APPS);
        if (payload.command.type === "app_status") {
          calls += 1;
          if (calls === 1)
            throw new Error("app service is not running (start it with `future app open <id>`)");
          return runtimeStatus();
        }
      }
      if (command === "apps_widget_summaries")
        return [];
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");
    await click(container.querySelector<HTMLElement>("[data-testid='apps-diagnostics-open']")!);
    await flushRemote();

    expect(container.querySelector("[data-testid='app-diagnostics-service-down']")?.textContent)
      .toContain("App service is not running");
    await click(container.querySelector<HTMLElement>("[data-testid='app-diagnostics-retry']")!);
    await flushRemote();
    expect(calls).toBe(2);
    expect(container.querySelector("[data-testid='app-diagnostics-service-down']")).toBeNull();
    expect(container.querySelector("[data-testid='app-diagnostics-service']")?.textContent).toContain("Running");
  });

  it("shows the remote empty state when the host reports no apps", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot([]);
        if (payload.command.type === "app_status")
          return runtimeStatus({ apps: [] });
      }
      if (command === "apps_widget_summaries")
        return [];
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");
    await click(container.querySelector<HTMLElement>("[data-testid='apps-diagnostics-open']")!);
    await flushRemote();

    expect(container.querySelector("[data-testid='app-diagnostics-empty']")?.textContent)
      .toContain("No apps to diagnose");
  });

  it("shows a retryable error when the host rejects app_status", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot(APPS);
        if (payload.command.type === "app_status")
          throw new Error("Unsupported command: app_status");
      }
      if (command === "apps_widget_summaries")
        return [];
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");
    await click(container.querySelector<HTMLElement>("[data-testid='apps-diagnostics-open']")!);
    await flushRemote();

    expect(container.querySelector("[data-testid='app-diagnostics-error']")?.textContent)
      .toContain("Could not read app status: Unsupported command: app_status");
    expect(container.querySelector("[data-testid='app-diagnostics-retry']")).not.toBeNull();
  });
});

describe("app widget cards", () => {
  const widgetApp = {
    id: "system-monitor",
    title: "System monitor",
    description: "Live CPU, GPU and memory",
    icon: "gauge",
    hasBackend: true,
    pinned: true,
    status: "ok" as const,
    lastOpened: 200,
    hasWidget: true,
  };
  const plainApp = {
    id: "trade-os",
    title: "Trade OS",
    description: "Quotes, macro and a watchlist",
    icon: "chart-line",
    hasBackend: true,
    pinned: false,
    status: "ok" as const,
    lastOpened: 100,
    hasWidget: false,
  };

  it("renders a declared widget from the host without an iframe or kept-alive frame", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open")
        return SESSION_URL;
      if (command === "apps_widget_summaries") {
        return [{
          appId: "system-monitor",
          summary: {
            appId: "system-monitor",
            metrics: [{ label: "CPU", value: "12%" }],
            text: "Host ready",
            updatedAt: 1_700_000_000_000,
            fetchedAt: 1_700_000_000_000,
          },
          error: null,
        }];
      }
      return undefined;
    });
    view(snapshot([widgetApp, plainApp]));
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_widget_summaries", { ids: ["system-monitor"] });
    const widget = card("System monitor").querySelector<HTMLElement>("[data-testid='app-widget']")!;
    expect(widget.textContent).toContain("CPU");
    expect(widget.textContent).toContain("12%");
    expect(widget.textContent).toContain("Host ready");
    expect(card("Trade OS").querySelector("[data-testid='app-widget']")).toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_open")).toHaveLength(0);
  });

  it("keeps the ordinary card when the summary fails", async () => {
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_widget_summaries") {
        return [{ appId: "system-monitor", summary: null, error: "widget route returned 500" }];
      }
      return undefined;
    });
    view(snapshot([widgetApp]));
    await flushRemote();
    const target = card("System monitor");
    expect(target.textContent).toContain("Live CPU, GPU and memory");
    expect(openButton("System monitor")).toBeTruthy();
    const error = target.querySelector<HTMLElement>("[data-testid='app-widget-error']")!;
    expect(error.textContent).toContain("Summary unavailable");
    expect(error.getAttribute("title")).toBe("widget route returned 500");
  });

  it("does not ask for widgets while an app is open over the list", async () => {
    window.localStorage.setItem("future.apps.openId", "system-monitor");
    invokeCommand.mockImplementation(async (command) => {
      if (command === "apps_open")
        return SESSION_URL;
      if (command === "apps_widget_summaries")
        return [];
      return undefined;
    });
    view(snapshot([widgetApp]));
    await flushRemote();
    expect(invokeCommand.mock.calls.filter(([command]) => command === "apps_widget_summaries")).toHaveLength(0);
  });

  it("renders remote widget summaries on the paired desktop's cards without opening an app", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot([widgetApp, plainApp]);
        if (payload.command.type === "app_widget_summaries") {
          return [{
            appId: "system-monitor",
            summary: {
              appId: "system-monitor",
              metrics: [{ label: "CPU", value: "37%" }],
              text: "Remote host ready",
              updatedAt: 1_700_000_000_000,
              fetchedAt: 1_700_000_000_000,
            },
            error: null,
          }];
        }
        if (payload.command.type === "open_app")
          throw new Error("widget cards must not open an app");
      }
      if (command === "apps_widget_summaries")
        throw new Error("a remote list must not call the local widget command");
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");

    expect(container.querySelector("[data-testid='remote-app-list']")).not.toBeNull();
    const widget = card("System monitor").querySelector<HTMLElement>("[data-testid='app-widget']")!;
    expect(widget.textContent).toContain("CPU");
    expect(widget.textContent).toContain("37%");
    expect(widget.textContent).toContain("Remote host ready");
    expect(card("Trade OS").querySelector("[data-testid='app-widget']")).toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    const widgetCall = invokeCommand.mock.calls.find(([command, args]) =>
      command === "remote_peer_request"
      && (args as { command: { type: string } }).command.type === "app_widget_summaries");
    expect(widgetCall?.[1]).toEqual({
      desktopId: "desktop_studio",
      command: { type: "app_widget_summaries", appRequest: { ids: ["system-monitor"] } },
      lane: "list",
    });
  });

  it("keeps remote cards usable when the widget batch fails", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot([widgetApp, plainApp]);
        if (payload.command.type === "app_widget_summaries")
          throw new Error("desktop refused widget summaries");
      }
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");

    const target = card("System monitor");
    expect(target.textContent).toContain("Live CPU, GPU and memory");
    expect(openButton("System monitor")).toBeTruthy();
    const error = target.querySelector<HTMLElement>("[data-testid='app-widget-error']")!;
    expect(error.textContent).toContain("Summary unavailable");
    expect(error.getAttribute("title")).toBe("desktop refused widget summaries");
    expect(card("Trade OS")).toBeTruthy();
  });

  it("does not request remote widgets when no listed remote app declares one", async () => {
    const requests: string[] = [];
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        requests.push(payload.command.type);
        if (payload.command.type === "list_apps")
          return snapshot([plainApp]);
      }
      if (command === "apps_widget_summaries")
        requests.push("local_widgets");
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");

    expect(requests).toContain("list_apps");
    expect(requests).not.toContain("app_widget_summaries");
    expect(requests).not.toContain("local_widgets");
  });

  it("pauses remote widget polling while one of its apps is open", async () => {
    let widgetCalls = 0;
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot([widgetApp]);
        if (payload.command.type === "app_widget_summaries") {
          widgetCalls += 1;
          return [{
            appId: "system-monitor",
            summary: {
              appId: "system-monitor",
              metrics: [{ label: "CPU", value: "21%" }],
              updatedAt: 1_700_000_000_000,
              fetchedAt: 1_700_000_000_000,
            },
            error: null,
          }];
        }
        if (payload.command.type === "open_app") {
          return {
            appId: "system-monitor",
            html: "<!doctype html><html><body>remote</body></html>",
            title: "System monitor",
            token: "tok-1",
          };
        }
      }
      return undefined;
    });
    view(snapshot([]), { remotePeers: [remotePeer()] });
    await selectDesktop("desktop_studio");
    expect(widgetCalls).toBe(1);
    expect(card("System monitor").querySelector("[data-testid='app-widget']")?.textContent).toContain("21%");

    await click(openButton("System monitor"));
    await flushRemote();
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).not.toBeNull();
    const before = widgetCalls;
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
      await Promise.resolve();
    });
    await flushRemote();
    expect(widgetCalls).toBe(before);
  });

  it("keeps each desktop's widget summary in its own scope when switching back", async () => {
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_widget_summaries") {
        return [{
          appId: "system-monitor",
          summary: {
            appId: "system-monitor",
            metrics: [{ label: "CPU", value: "12%" }],
            updatedAt: 1_700_000_000_000,
            fetchedAt: 1_700_000_000_000,
          },
          error: null,
        }];
      }
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot([widgetApp]);
        if (payload.command.type === "app_widget_summaries") {
          return [{
            appId: "system-monitor",
            summary: {
              appId: "system-monitor",
              metrics: [{ label: "CPU", value: "37%" }],
              updatedAt: 1_700_000_000_000,
              fetchedAt: 1_700_000_000_000,
            },
            error: null,
          }];
        }
      }
      return undefined;
    });
    view(snapshot([widgetApp]), { remotePeers: [remotePeer()] });
    await flushRemote();
    expect(card("System monitor").querySelector("[data-testid='app-widget']")?.textContent).toContain("12%");

    await selectDesktop("desktop_studio");
    expect(card("System monitor").querySelector("[data-testid='app-widget']")?.textContent).toContain("37%");

    await selectDesktop("local");
    expect(card("System monitor").querySelector("[data-testid='app-widget']")?.textContent).toContain("12%");
  });
});

it("always opens on this computer even when a remote desktop was chosen before", () => {
  window.localStorage.setItem("future.apps.desktopId", "desktop_studio");
  view(snapshot([]), {
    remotePeers: [{
      desktopId: "desktop_studio",
      pairId: "pair_studio",
      name: "Studio iMac",
      icon: "laptop",
      connected: true,
      stopped: false,
      error: null,
      bridgeInstanceId: "bridge_studio",
      features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
      agentAvailable: true,
    }],
  });
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  expect(switcher.value).toBe("local");
  expect(container.querySelector("[data-testid='app-list']")).not.toBeNull();
  expect(container.querySelector("[data-testid='remote-app-list']")).toBeNull();
  expect(container.querySelector("[data-testid='app-create']")).not.toBeNull();
});

it("shows the same empty state on a supported remote desktop and creates there", async () => {
  const requests: unknown[] = [];
  invokeCommand.mockImplementation(async (command, args) => {
    if (command === "remote_peer_request") {
      const payload = args as { command: { type: string } };
      requests.push(payload.command);
      if (payload.command.type === "list_apps")
        return snapshot([]);
      return null;
    }
    return undefined;
  });
  const onCreateApp = vi.fn();
  const onCreateAppOnRemote = vi.fn();
  view(snapshot([]), {
    onCreateApp,
    onCreateAppOnRemote,
    remotePeers: [{
      desktopId: "desktop_studio",
      pairId: "pair_studio",
      name: "Studio iMac",
      icon: "laptop",
      connected: true,
      stopped: false,
      error: null,
      bridgeInstanceId: "bridge_studio",
      features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
      agentAvailable: true,
    }],
  });
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(switcher, "desktop_studio");
    switcher.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve();
  });
  await act(async () => await Promise.resolve());
  expect(container.querySelector("[data-testid='remote-app-list']")).not.toBeNull();
  const create = container.querySelector<HTMLButtonElement>("[data-testid='app-create']")!;
  expect(create).not.toBeNull();
  await click(create);
  expect(onCreateAppOnRemote).toHaveBeenCalledWith("desktop_studio");
  expect(onCreateApp).not.toHaveBeenCalled();
});

it("supports rename, pin, delete and reorder on a remote desktop's app list", async () => {
  const remoteApps = () => snapshot(APPS.map(app => ({ ...app })));
  const sent: Record<string, unknown>[] = [];
  invokeCommand.mockImplementation(async (command, args) => {
    if (command === "remote_peer_request") {
      const payload = args as { command: Record<string, unknown> };
      sent.push(payload.command);
      if (payload.command.type === "list_apps")
        return remoteApps();
      return null;
    }
    return undefined;
  });
  view(snapshot([]), {
    remotePeers: [{
      desktopId: "desktop_studio",
      pairId: "pair_studio",
      name: "Studio iMac",
      icon: "laptop",
      connected: true,
      stopped: false,
      error: null,
      bridgeInstanceId: "bridge_studio",
      features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
      agentAvailable: true,
    }],
  });
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(switcher, "desktop_studio");
    switcher.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve();
  });
  await act(async () => await Promise.resolve());

  // Drag reorder sends the same move command as the local list.
  const source = card("Nebula");
  const target = card("Trade OS");
  cardBox(target, 0, 100);
  await drag(source, target, 10);
  expect(sent).toContainEqual({ type: "move_app", appId: "nebula", appPinned: false, appIndex: 0 });

  // Pin/unpin through the card control.
  await click(card("Trade OS").querySelector<HTMLButtonElement>("[data-app-pin]")!);
  expect(sent).toContainEqual({ type: "set_app_pinned", appId: "trade-os", appPinned: true });

  // Rename/describe inline.
  await click(card("Trade OS").querySelector<HTMLButtonElement>("[data-app-edit]")!);
  const editingCard = container.querySelector<HTMLElement>("[data-app-card-id='trade-os']")!;
  const name = editingCard.querySelector<HTMLInputElement>("input[aria-label='Name']")!;
  const desc = editingCard.querySelector<HTMLTextAreaElement>("textarea[aria-label='Description']")!;
  const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  const setArea = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    setInput.call(name, "Trade OS Pro");
    name.dispatchEvent(new Event("input", { bubbles: true }));
    setArea.call(desc, "New description");
    desc.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => {
    editingCard.querySelector<HTMLFormElement>("form")!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await Promise.resolve();
  });
  expect(sent).toContainEqual({
    type: "update_app_meta",
    appId: "trade-os",
    appMeta: { title: "Trade OS Pro", description: "New description" },
  });

  // Delete through the confirmation dialog.
  await click(card("Nebula").querySelector<HTMLButtonElement>("[data-app-delete]")!);
  await click([...container.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Delete")!);
  expect(sent).toContainEqual({ type: "delete_app", appId: "nebula" });
});

it("keeps a self-paired desktop in the switcher and takes over before listing its apps", async () => {
  const requests: string[] = [];
  invokeCommand.mockImplementation(async (command, args) => {
    if (command === "remote_peer_request") {
      const payload = args as { command: { type: string } };
      requests.push(payload.command.type);
      if (payload.command.type === "list_apps")
        return snapshot(APPS);
      return { control: "active" };
    }
    return undefined;
  });
  view(snapshot([]), {
    remotePeers: [
      {
        desktopId: "desktop_self",
        pairId: "pair_self",
        isSelf: true,
        name: null,
        icon: null,
        connected: true,
        stopped: false,
        error: null,
        bridgeInstanceId: "bridge_self",
        features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
        agentAvailable: true,
        control: "standby",
      },
      {
        desktopId: "desktop_studio",
        pairId: "pair_studio",
        name: "Studio iMac",
        icon: "laptop",
        connected: true,
        stopped: false,
        error: null,
        bridgeInstanceId: "bridge_studio",
        features: ["apps_v1", "apps_edit_v1", "apps_manage_v1"],
        agentAvailable: true,
      },
    ],
  });
  const switcher = container.querySelector<HTMLSelectElement>("[data-testid='apps-desktop-switcher']")!;
  const options = [...switcher.querySelectorAll<HTMLOptionElement>("option")].map(option => option.value);
  expect(options).toEqual(["local", "desktop_self", "desktop_studio"]);
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  await act(async () => {
    setter.call(switcher, "desktop_self");
    switcher.dispatchEvent(new Event("change", { bubbles: true }));
    await Promise.resolve();
  });
  await act(async () => await Promise.resolve());
  expect(requests[0]).toBe("takeover");
  expect(requests).toContain("list_apps");
  expect(container.querySelector("[data-testid='remote-app-list']")).not.toBeNull();
  expect(container.querySelectorAll("[data-testid='app-card']").length).toBe(APPS.length);
});

describe("lite apps", () => {
  const liteApp: AppsSnapshot["apps"][number] = {
    id: "quick-reference",
    title: "Quick reference",
    description: "Handy numbers",
    icon: "book",
    hasBackend: false,
    pinned: false,
    status: "ok",
    lastOpened: null,
    lite: {
      title: "Around here",
      components: [
        { type: "metric", label: "Tokens", value: 1200, unit: "today" },
        { type: "text", title: "Cheat sheet", text: "First step" },
      ],
    },
  };

  const sourcedLite: AppsSnapshot["apps"][number] = {
    id: "quick-reference",
    title: "Quick reference",
    description: "Live numbers",
    icon: "book",
    hasBackend: true,
    pinned: false,
    status: "ok",
    lastOpened: null,
    lite: {
      components: [
        { type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } },
      ],
    },
  };

  it("opens natively without apps_open or an iframe, and returns to the list", async () => {
    view(snapshot([...APPS, liteApp]));
    await click(openButton("Quick reference"));
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect(container.querySelector("iframe[data-testid='app-frame']")).toBeNull();
    expect(container.querySelector<HTMLElement>("[data-testid='app-list']")!.hidden).toBe(true);
    expect(invokeCommand).not.toHaveBeenCalledWith("apps_open", expect.anything());
    expect(container.textContent).toContain("Around here");
    expect(container.textContent).toContain("Cheat sheet");
    expect(container.textContent).toContain("1200");

    const back = container.querySelector<HTMLButtonElement>("[data-testid='lite-app-frame'] button[aria-label='Back to the list']")!;
    await click(back);
    expect(container.querySelector("[data-testid='lite-app-frame']")).toBeNull();
    expect(container.querySelector<HTMLElement>("[data-testid='app-list']")!.hidden).toBe(false);
  });

  it("opens a shell-requested lite app natively", async () => {
    view(snapshot([...APPS, liteApp]), { openRequest: { id: "quick-reference", nonce: 1 } });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
  });

  it("does not occupy a kept-alive iframe slot", async () => {
    const extraA: AppsSnapshot["apps"][number] = { ...APPS[1]!, id: "alpha", title: "Alpha", pinned: false };
    const extraB: AppsSnapshot["apps"][number] = { ...APPS[1]!, id: "beta", title: "Beta", pinned: false };
    const apps = [...APPS, liteApp, extraA, extraB];
    view(snapshot(apps));
    await click(openButton("Quick reference"));
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();

    await click(openButton("System monitor"));
    const first = appFrame();
    await click(openButton("Trade OS"));
    await click(openButton("Alpha"));
    expect([...container.querySelectorAll("iframe[data-testid='app-frame']")]).toHaveLength(3);
    expect(container.querySelector("[data-testid='lite-app-frame']")).toBeNull();

    // The three iframe apps are all still mounted and reactivation reuses the
    // original document; re-opening the lite app does not evict any of them.
    await click(openButton("Quick reference"));
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect([...container.querySelectorAll("iframe[data-testid='app-frame']")]).toHaveLength(3);
    await click(openButton("System monitor"));
    expect(appFrame()).toBe(first);
  });

  it("adds no kept-alive slot when opened from the shell palette either", async () => {
    const extraA: AppsSnapshot["apps"][number] = { ...APPS[1]!, id: "alpha", title: "Alpha", pinned: false };
    const extraB: AppsSnapshot["apps"][number] = { ...APPS[1]!, id: "beta", title: "Beta", pinned: false };
    const apps = [...APPS, liteApp, extraA, extraB];
    view(snapshot(apps), { openRequest: { id: "quick-reference", nonce: 1 } });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();

    await click(openButton("System monitor"));
    await click(openButton("Trade OS"));
    await click(openButton("Alpha"));
    expect([...container.querySelectorAll("iframe[data-testid='app-frame']")]).toHaveLength(3);
  });

  it("opens a remote lite app natively from its host's list without opening a bundle", async () => {
    const remoteApps = [...APPS.filter(app => app.id !== "system-monitor"), liteApp];
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "list_apps")
          return snapshot(remoteApps);
      }
      return undefined;
    });
    view(snapshot([]), {
      openRequest: { desktopId: "desktop_studio", id: "quick-reference", nonce: 1 },
      remotePeers: [remotePeer()],
    });
    await flushRemote();

    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect(container.querySelector("[data-testid='remote-app-frame']")).toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(container.textContent).toContain("1200");
    expect(invokeCommand).not.toHaveBeenCalledWith("remote_peer_request", expect.objectContaining({
      command: expect.objectContaining({ type: "open_app" }),
    }));
  });

  it("fetches a sourced component through the app session and renders it natively", async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      text: async () => JSON.stringify({ summary: { today: 7 } }),
    }));
    vi.stubGlobal("fetch", fetchMock);
    try {
      view(snapshot([...APPS, sourcedLite]));
      await click(openButton("Quick reference"));
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(invokeCommand).toHaveBeenCalledWith("apps_open", { id: "quick-reference", theme: "dark" });
      expect(fetchMock).toHaveBeenCalledTimes(1);
      const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
      expect(url).toBe("http://127.0.0.1:4321/a/quick-reference/api/stats");
      expect((init.headers as Record<string, string>).Authorization).toBe("Bearer abc");
      expect(container.querySelector("iframe")).toBeNull();
      expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("7");
    }
    finally {
      vi.unstubAllGlobals();
    }
  });

  it("marks lite cards with a Lite badge", async () => {
    view(snapshot([...APPS, liteApp]));
    expect(card("Quick reference").querySelector("[data-testid='lite-badge']")?.textContent).toBe("Lite");
    expect(card("System monitor").querySelector("[data-testid='lite-badge']")).toBeNull();
  });

  it("sends a modification from a lite app's Modify composer", async () => {
    const onSendModify = vi.fn();
    view(snapshot([...APPS, liteApp]), { onSendModify });
    await click(openButton("Quick reference"));
    const modify = container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-button']")!;
    expect(modify.textContent).toBe("Modify");
    await click(modify);
    const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='lite-modify-input']")!;
    const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    act(() => {
      setValue.call(textarea, "Add a compact view of today's spend");
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-send']")!);
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe("quick-reference");
    const prompt = String(onSendModify.mock.calls[0]?.[1] ?? "");
    expect(prompt).toContain("Modify the app \"Quick reference\" (subdirectory `quick-reference/`):");
    expect(prompt).toContain("Add a compact view of today's spend");
    expect(container.querySelector("[data-testid='lite-modify-app']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
  });

  it("opens lite version history, previews rollback and refreshes the app list after applying", async () => {
    const COMMITS = [
      {
        sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        shortSha: "bbbbbbb",
        time: "2026-12-20T10:30:00Z",
        author: "FutureOS",
        subject: "app(quick-reference): v2",
        body: "",
      },
      {
        sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        shortSha: "aaaaaaa",
        time: "2026-12-19T09:15:00Z",
        author: "FutureOS",
        subject: "Create app",
        body: "",
      },
    ];
    const rollbackReport = (applied: boolean) => ({
      appId: "quick-reference",
      target: COMMITS[1]!.sha,
      targetShort: COMMITS[1]!.shortSha,
      targetSubject: COMMITS[1]!.subject,
      targetTime: COMMITS[1]!.time,
      current: COMMITS[0]!.sha,
      commit: applied ? "dddddddddddddddddddddddddddddddddddddddd" : null,
      files: [{ path: "quick-reference/app.json", status: "modified" }],
      applied,
    });
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_history")
        return COMMITS;
      if (command === "apps_rollback") {
        const { apply } = args as { apply: boolean };
        return rollbackReport(apply);
      }
      return undefined;
    });
    const onReload = vi.fn();
    view(snapshot([...APPS, liteApp]), { onReload });
    await click(openButton("Quick reference"));

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-button']")!);
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_history", { id: "quick-reference", limit: undefined });
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(2);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "quick-reference",
      commit: COMMITS[1]!.sha,
      apply: false,
    });
    expect(container.querySelector("[data-testid='app-history-preview-file']")?.textContent)
      .toContain("quick-reference/app.json");
    expect(onReload).not.toHaveBeenCalled();

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "quick-reference",
      commit: COMMITS[1]!.sha,
      apply: true,
    });
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent).toContain("aaaaaaa");
    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
  });

  it("undoes the last lite change straight from the toolbar", async () => {
    const COMMITS = [
      {
        sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        shortSha: "bbbbbbb",
        time: "2026-12-20T10:30:00Z",
        author: "FutureOS",
        subject: "app(quick-reference): v2",
        body: "",
      },
      {
        sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        shortSha: "aaaaaaa",
        time: "2026-12-19T09:15:00Z",
        author: "FutureOS",
        subject: "Create app",
        body: "",
      },
    ];
    invokeCommand.mockImplementation(async (command, args) => {
      if (command === "apps_history")
        return COMMITS;
      if (command === "apps_rollback") {
        const { apply } = args as { apply: boolean };
        return {
          appId: "quick-reference",
          target: COMMITS[1]!.sha,
          targetShort: COMMITS[1]!.shortSha,
          targetSubject: COMMITS[1]!.subject,
          targetTime: COMMITS[1]!.time,
          current: COMMITS[0]!.sha,
          commit: apply ? "dddddddddddddddddddddddddddddddddddddddd" : null,
          files: [{ path: "quick-reference/app.json", status: "modified" }],
          applied: apply,
        };
      }
      return undefined;
    });
    const onReload = vi.fn();
    view(snapshot([...APPS, liteApp]), { onReload });
    await click(openButton("Quick reference"));
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-undo-button']")!);
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "quick-reference",
      commit: COMMITS[1]!.sha,
      apply: false,
    });
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent).toContain("aaaaaaa");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flushRemote();
    expect(invokeCommand).toHaveBeenCalledWith("apps_rollback", {
      id: "quick-reference",
      commit: COMMITS[1]!.sha,
      apply: true,
    });
    expect(onReload).toHaveBeenCalledTimes(1);
  });
});
