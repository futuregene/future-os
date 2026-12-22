/**
 * The composer's thinking picker offers exactly the levels the *model* declares.
 *
 * A current agent publishes the model's effective list — always starting with
 * the implicit `default`, arbitrary wire values included — and the agent clamps
 * every level outside it. The keyboard ring and the menu read that one list
 * (`modelThinkingLevels`), so both are checked here; a list with a single entry
 * is the only case that has no choice to offer.
 */
// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearCommandHandlers, hasCommandHandler, runCommand } from "../../keyboard/commands";
import { resetShortcutScopes } from "../../keyboard/scopes";
import { resetAllCommandBindings } from "../../keyboard/shortcuts";
import { ComposerControls } from "./ComposerControls";

vi.mock("../../../integrations/tauri/invoke", () => ({
  invokeCommand: vi.fn(async (command: string) => {
    if (command === "list_agent_providers")
      return { builtin: [], custom: [] };
    return [];
  }),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLElement;
let root: ReturnType<typeof createRoot>;

beforeEach(() => {
  clearCommandHandlers();
  resetAllCommandBindings();
  resetShortcutScopes();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

const narrowModel = {
  id: "narrow",
  provider: "custom",
  label: "Narrow",
  thinkingLevels: ["default", "off", "low", "high"],
  defaultThinkingLevel: "default",
};

function mount(modelOptions: Parameters<typeof ComposerControls>[0]["modelOptions"], thinkingLevel: string) {
  return act(async () => root.render(
    <ComposerControls
      approvalTier="off"
      attachmentCount={0}
      futureSessionStatus="ready"
      handleAttachFiles={async () => {}}
      inputEmpty
      modelId="custom/narrow"
      modelOptions={modelOptions}
      modelsEmptyReason={undefined}
      onThinkingLevelChange={() => {}}
      sendPending={false}
      recommendPending={false}
      compactionPending={false}
      thinkingLevel={thinkingLevel}
    />,
  ));
}

/** The combined model-and-thinking trigger. */
function thinkingTrigger(): HTMLButtonElement {
  const button = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(candidate => candidate.getAttribute("title") === "Model and thinking level");
  expect(button, "the model-and-thinking trigger").not.toBeNull();
  return button!;
}

function menuRows(): string[] {
  // The rows are plain buttons inside the shared menu surface (they carry no
  // ARIA role of their own).
  const panel = container.querySelector("[data-thinking-options]");
  if (!panel)
    return [];
  return [...panel.querySelectorAll("button")].map(row => row.textContent?.trim() ?? "");
}

/** Open the combined picker, then its pinned thinking row. */
async function openThinkingMenu() {
  await act(async () => thinkingTrigger().click());
  const row = container.querySelector<HTMLButtonElement>("[data-thinking-trigger]");
  expect(row, "the fixed thinking row").not.toBeNull();
  await act(async () => row!.click());
}

it("lists only the levels the model declares", async () => {
  await mount([narrowModel], "low");
  await openThinkingMenu();
  expect(menuRows()).toEqual(["default", "off", "low", "high"]);
});

it("localizes known effort labels and preserves arbitrary wire values", async () => {
  await mount([{ ...narrowModel, thinkingLevels: ["default", "max", "ultra", "persistent", "turbo"], defaultThinkingLevel: "default" }], "max");
  await openThinkingMenu();
  expect(menuRows()).toEqual(["default", "max", "Ultra", "Persistent", "turbo"]);
});

it("shows the stored level only while the model offers it", async () => {
  // `xhigh` came from another model (or from before this one narrowed its list):
  // the trigger must not claim an effort this model cannot run at.
  await mount([narrowModel], "xhigh");
  expect(thinkingTrigger().textContent).toContain("default");
});

it("keeps all six when the model declares nothing", async () => {
  await mount([{ id: "narrow", provider: "custom", label: "Narrow" }], "medium");
  await openThinkingMenu();
  expect(menuRows()).toEqual(["off", "minimal", "low", "medium", "high", "xhigh"]);
});

it("disables only the thinking rows when the model offers the implicit default", async () => {
  await mount([{ id: "narrow", provider: "custom", label: "Narrow", thinkingLevels: ["default"], defaultThinkingLevel: "default" }], "default");
  expect(thinkingTrigger().disabled).toBe(false);
  expect(thinkingTrigger().textContent).toContain("default");
  await openThinkingMenu();
  const rows = [...container.querySelectorAll<HTMLButtonElement>("[data-thinking-options] button")];
  expect(rows).toHaveLength(1);
  expect(rows[0]!.disabled).toBe(true);
});

it("enables the thinking rows as soon as there is a second option", async () => {
  await mount([{ ...narrowModel, thinkingLevels: ["default", "off"], defaultThinkingLevel: "default" }], "default");
  await openThinkingMenu();
  const rows = [...container.querySelectorAll<HTMLButtonElement>("[data-thinking-options] button")];
  expect(rows).toHaveLength(2);
  expect(rows.every(row => !row.disabled)).toBe(true);
});

it("enters the model ring at the end the move comes from when the stored model is gone", async () => {
  // The stored model was dropped from the catalogue (another machine's, or one this
  // build no longer ships). Stepping forward must land on the first model and stepping
  // back on the last — the same rule as a list nobody has selected from yet, in the
  // direction the hand is moving.
  const changes: string[] = [];
  const other = { id: "wide", label: "Wide", provider: "custom" };
  await act(async () => root.render(
    <ComposerControls
      approvalTier="off"
      attachmentCount={0}
      futureSessionStatus="ready"
      handleAttachFiles={async () => {}}
      inputEmpty
      modelId="custom/gone"
      modelOptions={[narrowModel, other]}
      modelsEmptyReason={undefined}
      onModelChange={id => changes.push(id)}
      onThinkingLevelChange={() => {}}
      sendPending={false}
      recommendPending={false}
      compactionPending={false}
      thinkingLevel="default"
    />,
  ));

  act(() => void runCommand("composer.model.next"));
  act(() => void runCommand("composer.model.previous"));

  expect(changes).toEqual(["custom/narrow", "custom/wide"]);
});

it("claims no key for a picker with nothing to cycle", async () => {
  // One level is no choice at all, and an empty model list has nowhere to step to:
  // the commands stay unregistered rather than swallowing a press for a no-op.
  await act(async () => root.render(
    <ComposerControls
      approvalTier="off"
      attachmentCount={0}
      futureSessionStatus="ready"
      handleAttachFiles={async () => {}}
      inputEmpty
      modelId="custom/narrow"
      modelOptions={[{ ...narrowModel, thinkingLevels: ["default"] }]}
      modelsEmptyReason={undefined}
      onThinkingLevelChange={() => {}}
      sendPending={false}
      recommendPending={false}
      compactionPending={false}
      thinkingLevel="default"
    />,
  ));

  expect(hasCommandHandler("composer.thinking.next")).toBe(false);
  expect(hasCommandHandler("composer.thinking.previous")).toBe(false);
});
