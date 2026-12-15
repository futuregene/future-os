// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { RAIL_NAV_STORAGE_KEY } from "../../components/layout/hooks/useRailNav";
import i18n from "../../i18n";
import { AppearancePage } from "./AppearancePage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: ReturnType<typeof createRoot>;
let container: HTMLDivElement;

beforeEach(async () => {
  localStorage.clear();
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
      "Show Models",
      "Show Skills",
      "Show Scheduled tasks",
      "Show Panels",
      "Show Remote",
    ]);
    expect(buttonByLabel("Move New Chat up")).toBeNull();
    expect(buttonByLabel("Move New Chat down")).toBeNull();
    // Models is the first adjustable entry, so it cannot move further up.
    expect(buttonByLabel("Move Models up")!.disabled).toBe(true);
    expect(buttonByLabel("Move Remote down")!.disabled).toBe(true);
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
      .toEqual(["models", "skills", "tasks", "remote", "panels"]);
    // The moved entry's own buttons follow it, and the new last entry cannot move down.
    expect(buttonByLabel("Move Panels down")!.disabled).toBe(true);
    act(() => buttonByLabel("Move Panels up")!.click());
    expect(JSON.parse(localStorage.getItem(RAIL_NAV_STORAGE_KEY)!).map((entry: { id: string }) => entry.id))
      .toEqual(["models", "skills", "tasks", "panels", "remote"]);
  });

  it("restores an arrangement rendered later", () => {
    localStorage.setItem(RAIL_NAV_STORAGE_KEY, JSON.stringify([
      { id: "remote", visible: true },
      { id: "tasks", visible: false },
      { id: "panels", visible: true },
      { id: "models", visible: true },
      { id: "skills", visible: true },
    ]));
    render();
    expect(switches().map(entry => entry.getAttribute("aria-label"))).toEqual([
      "Show Remote",
      "Show Scheduled tasks",
      "Show Panels",
      "Show Models",
      "Show Skills",
    ]);
    expect(buttonByLabel("Show Scheduled tasks")!.getAttribute("aria-checked")).toBe("false");
  });
});
