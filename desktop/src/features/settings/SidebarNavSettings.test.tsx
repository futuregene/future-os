// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RAIL_NAV_STORAGE_KEY } from "../../components/layout/hooks/useRailNav";
import i18n from "../../i18n";
import { AppearancePage } from "./AppearancePage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  buildInfo: { version: "0.0.2-130+nightly", isRelease: false } as { version: string; isRelease: boolean } | null,
}));

vi.mock("../../integrations/tauri/useBuildInfo", () => ({
  useBuildInfo: () => ({ data: mocks.buildInfo }),
}));

let root: ReturnType<typeof createRoot>;
let container: HTMLDivElement;

beforeEach(async () => {
  localStorage.clear();
  mocks.buildInfo = { version: "0.0.2-130+nightly", isRelease: false };
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
});

function render() {
  act(() => {
    root.render(
      <AppearancePage bellOnComplete onToggleBellOnComplete={() => {}} />,
    );
  });
}

function switches() {
  return [...container.querySelectorAll<HTMLButtonElement>("[role=switch]")]
    .filter(entry => entry.getAttribute("aria-label")?.startsWith("Show "));
}

function buttonByLabel(label: string) {
  return container.querySelector<HTMLButtonElement>(`button[aria-label='${label}']`);
}

describe("sidebar navigation settings", () => {
  it("lists New Chat first as fixed, with no visibility or move control", () => {
    render();
    const fixed = container.querySelector("[data-testid='rail-nav-fixed']")!;
    expect(fixed.closest("div[class*='gap-4']")?.textContent).toContain("New Chat");
    expect(fixed.closest("div[class*='gap-4']")?.textContent).toContain("Fixed");
    expect(switches().map(entry => entry.getAttribute("aria-label"))).toEqual([
      "Show Council",
      "Show Models",
      "Show Skills",
      "Show Scheduled tasks",
      "Show Apps",
      "Show Remote",
    ]);
    expect(buttonByLabel("Move New Chat up")).toBeNull();
    expect(buttonByLabel("Move New Chat down")).toBeNull();
    // Council is the first adjustable entry, so it cannot move further up.
    expect(buttonByLabel("Move Council up")!.disabled).toBe(true);
    expect(buttonByLabel("Move Remote down")!.disabled).toBe(true);
  });

  it("preserves a hidden Council entry at its new position after reopening", async () => {
    await i18n.changeLanguage("zh");
    render();
    act(() => buttonByLabel("下移军机处")!.click());
    act(() => buttonByLabel("显示军机处")!.click());
    const saved = JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!);
    expect(saved[1]).toEqual({ id: "council", visible: false });
    act(() => root.render(null));
    await i18n.changeLanguage("en");
    render();
    expect(switches()[1]).toBe(buttonByLabel("Show Council"));
    expect(buttonByLabel("Show Council")!.getAttribute("aria-checked")).toBe("false");
    act(() => buttonByLabel("Move Council up")!.click());
    expect(buttonByLabel("Move Council up")!.disabled).toBe(true);
  });

  it("hides the Council row on a release build and moves only among the rows shown", () => {
    localStorage.setItem(RAIL_NAV_STORAGE_KEY, JSON.stringify([
      { id: "models", visible: true },
      { id: "council", visible: true },
      { id: "skills", visible: true },
      { id: "tasks", visible: true },
      { id: "apps", visible: true },
      { id: "remote", visible: true },
    ]));
    mocks.buildInfo = { version: "2.3.0", isRelease: true };
    render();
    expect(switches().map(entry => entry.getAttribute("aria-label"))).toEqual([
      "Show Models",
      "Show Skills",
      "Show Scheduled tasks",
      "Show Apps",
      "Show Remote",
    ]);
    expect(buttonByLabel("Show Council")).toBeNull();
    expect(buttonByLabel("Move Council up")).toBeNull();
    expect(buttonByLabel("Move Models up")!.disabled).toBe(true);
    // Skills moves past the hidden Council slot to swap with Models visually.
    act(() => buttonByLabel("Move Skills up")!.click());
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!).map((entry: { id: string }) => entry.id))
      .toEqual(["skills", "council", "models", "tasks", "apps", "remote"]);
  });

  it("hides the Council row until the build info resolves", () => {
    mocks.buildInfo = null;
    render();
    expect(buttonByLabel("Show Council")).toBeNull();
    expect(buttonByLabel("Show Models")).not.toBeNull();
  });

  it("toggles an entry off and stores it", () => {
    render();
    act(() => buttonByLabel("Show Skills")!.click());
    expect(buttonByLabel("Show Skills")!.getAttribute("aria-checked")).toBe("false");
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!)).toContainEqual({ id: "skills", visible: false });
  });

  it("reorders entries with the move buttons and stores the order", () => {
    render();
    act(() => buttonByLabel("Move Remote up")!.click());
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!).map((entry: { id: string }) => entry.id))
      .toEqual(["council", "models", "skills", "tasks", "remote", "apps"]);
    // The moved entry's own buttons follow it, and the new last entry cannot move down.
    expect(buttonByLabel("Move Apps down")!.disabled).toBe(true);
    act(() => buttonByLabel("Move Apps up")!.click());
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!).map((entry: { id: string }) => entry.id))
      .toEqual(["council", "models", "skills", "tasks", "apps", "remote"]);
  });

  it("restores an arrangement rendered later", () => {
    localStorage.setItem(RAIL_NAV_STORAGE_KEY, JSON.stringify([
      { id: "remote", visible: true },
      { id: "tasks", visible: false },
      { id: "apps", visible: true },
      { id: "models", visible: true },
      { id: "skills", visible: true },
    ]));
    render();
    expect(switches().map(entry => entry.getAttribute("aria-label"))).toEqual([
      "Show Council",
      "Show Remote",
      "Show Scheduled tasks",
      "Show Apps",
      "Show Models",
      "Show Skills",
    ]);
    expect(buttonByLabel("Show Scheduled tasks")!.getAttribute("aria-checked")).toBe("false");
  });
});
