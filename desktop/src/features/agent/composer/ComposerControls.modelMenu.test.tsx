/**
 * Opening the model picker is also the moment to ask for a fresh catalogue: a
 * model published since the agent started must show up without a restart, and
 * asking must never block the picker that is opening.
 */
// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetModelCatalogRefreshForTests } from "../../../integrations/agent/modelCatalogRefresh";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { resetShortcutScopes } from "../../keyboard/scopes";
import { resetAllCommandBindings } from "../../keyboard/shortcuts";
import { ComposerControls } from "./ComposerControls";

vi.mock("../../../integrations/tauri/invoke", () => ({
  invokeCommand: vi.fn(async (command: string) => {
    if (command === "list_agent_providers")
      return { builtin: [], custom: [] };
    return { requested: true };
  }),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLElement;
let root: ReturnType<typeof createRoot>;

beforeEach(() => {
  resetAllCommandBindings();
  resetShortcutScopes();
  resetModelCatalogRefreshForTests();
  vi.mocked(invokeCommand).mockClear();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const models = [
  { id: "one", provider: "custom", label: "One" },
  { id: "two", provider: "custom", label: "Two" },
];

/** The combined model-and-thinking trigger, found by its title. */
function modelTrigger(): HTMLElement {
  const button = [...container.querySelectorAll<HTMLElement>("button")]
    .find(candidate => candidate.getAttribute("title") === "Model and thinking level");
  expect(button, "the model-and-thinking trigger").not.toBeNull();
  return button!;
}

async function mount() {
  await act(async () => root.render(
    <ComposerControls
      approvalTier="off"
      attachmentCount={0}
      futureSessionStatus="ready"
      handleAttachFiles={async () => {}}
      inputEmpty
      modelId="custom/one"
      modelOptions={models}
      modelsEmptyReason={undefined}
      onModelChange={() => {}}
      onThinkingLevelChange={() => {}}
      sendPending={false}
      recommendPending={false}
      compactionPending={false}
      thinkingLevel="off"
    />,
  ));
}

it("asks for a background catalogue refresh when the picker opens", async () => {
  await mount();
  expect(invokeCommand).not.toHaveBeenCalledWith("request_future_models_refresh");

  await act(async () => modelTrigger().click());
  expect(invokeCommand).toHaveBeenCalledWith("request_future_models_refresh");
});

it("does not ask again when the picker is merely closed", async () => {
  await mount();
  await act(async () => modelTrigger().click());
  await act(async () => modelTrigger().click());

  const requests = vi.mocked(invokeCommand).mock.calls.filter(([command]) => command === "request_future_models_refresh");
  expect(requests).toHaveLength(1);
});

const mixedModels = [
  { id: "kimi-k3.1-pro", provider: "future", label: "Kimi K3.1 Pro", recommended: true },
  { id: "one", provider: "custom", label: "One" },
];

async function mountWith(options: typeof mixedModels, modelId: string) {
  await act(async () => root.render(
    <ComposerControls
      approvalTier="off"
      attachmentCount={0}
      futureSessionStatus="ready"
      handleAttachFiles={async () => {}}
      inputEmpty
      modelId={modelId}
      modelOptions={options}
      modelsEmptyReason={undefined}
      onModelChange={() => {}}
      onThinkingLevelChange={() => {}}
      sendPending={false}
      recommendPending={false}
      compactionPending={false}
      thinkingLevel="off"
    />,
  ));
  await act(async () => modelTrigger().click());
}

it("titles the platform and personal runs when both are present", async () => {
  await mountWith(mixedModels, "future/kimi-k3.1-pro");

  // Only the catalogue — the fixed header above it already prints the active model.
  const panel = container.querySelector("[data-model-options]");
  const text = panel?.textContent ?? "";
  const platformAt = text.indexOf("Platform models");
  const modelAt = text.indexOf("Kimi K3.1 Pro");
  const mineAt = text.indexOf("My models");
  expect(platformAt, "platform heading").toBeGreaterThanOrEqual(0);
  expect(mineAt, "personal heading").toBeGreaterThanOrEqual(0);
  // Platform run first, then the reader's own — the order the list itself uses.
  expect(platformAt).toBeLessThan(modelAt);
  expect(modelAt).toBeLessThan(mineAt);
});

it("leaves a one-run list untitled", async () => {
  // Someone with no provider of their own: headings would only say "this is
  // the only list there is".
  await mountWith([{ id: "kimi-k3.1-pro", provider: "future", label: "Kimi K3.1 Pro", recommended: true }], "future/kimi-k3.1-pro");

  const text = container.querySelector("div.shadow-panel")?.textContent ?? "";
  expect(text).toContain("Kimi K3.1 Pro");
  expect(text).not.toContain("Platform models");
  expect(text).not.toContain("My models");
});

it("closes the picker from its explicit Done action", async () => {
  await mountWith(mixedModels, "future/kimi-k3.1-pro");
  expect(container.querySelector("[data-model-options]")).not.toBeNull();
  const done = container.querySelector<HTMLButtonElement>("[data-thinking-done]")!;
  expect(done.textContent).toBe("Done");
  await act(async () => done.click());
  expect(container.querySelector("[data-model-options]")).toBeNull();
});
