// @vitest-environment jsdom
import type { ModelThinkingPanelOption } from "./ModelThinkingPanel";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ModelThinkingPanel } from "./ModelThinkingPanel";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLElement;
let root: ReturnType<typeof createRoot>;

beforeEach(() => {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function models(count: number): ModelThinkingPanelOption[] {
  return Array.from({ length: count }, (_, index) => ({
    key: `provider/model-${index + 1}`,
    label: `Model ${index + 1}`,
    description: `Provider ${index + 1}`,
    descriptionText: `model-${index + 1} provider-${index + 1}`,
    group: index < 3 ? "Platform models" : "My models",
    selected: index === 0,
    onSelect: vi.fn(),
  }));
}

async function mount(overrides: Partial<Parameters<typeof ModelThinkingPanel>[0]> = {}) {
  const onThinking = vi.fn();
  await act(async () => root.render(
    <ModelThinkingPanel
      activeThinkingLevel="low"
      currentModelLabel="Model 1"
      currentModelLabelText="Current model"
      models={models(3)}
      noMatchesLabel="No matching models"
      onThinkingLevelSelect={onThinking}
      searchPlaceholder="Search models"
      thinkingLabel="Thinking level"
      thinkingLevelName={level => level}
      thinkingLevels={["off", "low", "high"]}
      {...overrides}
    />,
  ));
  return { onThinking };
}

const modelRows = () => [...container.querySelectorAll<HTMLButtonElement>("[data-model-options] button")];
const thinkingRows = () => [...container.querySelectorAll<HTMLButtonElement>("[data-thinking-options] button")];
const thinkingTrigger = () => container.querySelector<HTMLButtonElement>("[data-thinking-trigger]")!;

it("pins the current model and thinking row above the scrolling catalogue", async () => {
  await mount();
  const header = container.querySelector("[data-model-thinking-header]")!;
  expect(header.textContent).toContain("Current model");
  expect(header.textContent).toContain("Model 1");
  expect(thinkingTrigger().textContent).toContain("low");
  expect(container.querySelector("[data-model-options]")).not.toBeNull();
  expect(thinkingRows()).toHaveLength(0);
  expect(container.querySelector("[data-model-options]")?.contains(thinkingTrigger())).toBe(false);
});

it("opens the thinking list in place and returns to the catalogue after a choice", async () => {
  const { onThinking } = await mount();
  await act(async () => thinkingTrigger().click());
  expect(thinkingRows().map(row => row.textContent)).toEqual(["off", "low", "high"]);
  expect(container.querySelector("[data-model-options]")).toBeNull();
  expect(thinkingTrigger().getAttribute("aria-expanded")).toBe("true");

  await act(async () => thinkingRows()[2]!.click());
  expect(onThinking).toHaveBeenCalledWith("high");
  expect(container.querySelector("[data-thinking-options]")).toBeNull();
  expect(container.querySelector("[data-model-options]")).not.toBeNull();
  expect(thinkingTrigger().getAttribute("aria-expanded")).toBe("false");
});

it("keeps the single thinking row visible while disabling its only option", async () => {
  await mount({ activeThinkingLevel: "default", thinkingLevels: ["default"] });
  expect(thinkingTrigger().textContent).toContain("default");
  await act(async () => thinkingTrigger().click());
  expect(thinkingRows()).toHaveLength(1);
  expect(thinkingRows()[0]!.disabled).toBe(true);
});

it("adds search only for a long catalogue and filters it without hiding the fixed thinking row", async () => {
  await mount({ models: models(8) });
  const input = container.querySelector<HTMLInputElement>("input[aria-label='Search models']")!;
  expect(input).not.toBeNull();
  expect(modelRows()).toHaveLength(8);

  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "model-7");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(modelRows().map(row => row.textContent)).toEqual(["Model 7Provider 7"]);
  expect(thinkingTrigger()).not.toBeNull();

  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "nowhere");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(modelRows()).toHaveLength(0);
  expect(container.querySelector("[data-model-options]")?.textContent).toContain("No matching models");
  expect(thinkingTrigger()).not.toBeNull();
});

it("matches search text the catalogue does not display, such as the model id", async () => {
  await mount({ models: models(8) });
  const input = container.querySelector<HTMLInputElement>("input[aria-label='Search models']")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "provider-4");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(modelRows().map(row => row.textContent?.trim())).toEqual(["Model 4Provider 4"]);
});

it("leaves a short catalogue without a search box", async () => {
  await mount({ models: models(6) });
  expect(container.querySelector("input")).toBeNull();
  expect(modelRows()).toHaveLength(6);
});

it("keeps an explicit done action outside both scrolling lists", async () => {
  const onDone = vi.fn();
  await mount({ doneLabel: "Done", onDone, footer: <span>Settings</span> });
  const done = container.querySelector<HTMLButtonElement>("[data-thinking-done]")!;
  expect(done.textContent).toBe("Done");
  expect(container.querySelector("[data-model-options]")?.contains(done)).toBe(false);
  expect(container.querySelector("[data-model-thinking-actions]")?.textContent).toContain("Settings");

  await act(async () => thinkingTrigger().click());
  const thinkingDone = container.querySelector<HTMLButtonElement>("[data-thinking-done]")!;
  expect(thinkingDone).not.toBeNull();
  await act(async () => thinkingDone.click());
  expect(onDone).toHaveBeenCalledTimes(1);
});
