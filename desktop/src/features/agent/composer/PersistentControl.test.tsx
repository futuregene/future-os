// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { PersistentControl } from "./PersistentControl";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ i18n: { language: "zh" } }) }));
vi.mock("../../../integrations/tauri/invoke", () => ({ invokeCommand: vi.fn() }));

const invoke = vi.mocked(invokeCommand);
(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function snapshot(phase: "active" | "paused" | "done", enabled: boolean) {
  return {
    enabled,
    task: {
      id: "p1",
      revision: 7,
      generation: 2,
      phase,
      enabled,
      objective: "修复测试",
      progress: "已修复 2 个",
      rounds: 2,
      spentMicros: 5_000_000,
      limits: { maxRounds: 12, maxDurationMs: 1_800_000 },
    },
  };
}

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  invoke.mockReset();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function render(get: () => Promise<unknown>, action: (...args: unknown[]) => Promise<unknown> = vi.fn(async () => snapshot("paused", true))) {
  invoke.mockImplementation(async (command: string, ...args: unknown[]) => {
    if (command === "persistent_get")
      return get();
    if (command === "persistent_control")
      return action(...args);
    return {};
  });
  await act(async () => {
    root.render(<PersistentControl sessionId="s1" getDraft={() => "修复测试"} />);
    await Promise.resolve();
  });
}

it("reads once, shows the task and pauses the authoritative revision", async () => {
  const action = vi.fn(async () => snapshot("paused", true));
  await render(vi.fn(async () => snapshot("active", true)), action);
  expect(invoke).toHaveBeenCalledWith("persistent_get", { sessionId: "s1" });
  const pause = container.querySelector<HTMLButtonElement>("button[aria-label=\"暂停\"]")!;
  expect(pause).toBeTruthy();
  await act(async () => pause.click());
  expect(action).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "pause", reason: "user_pause", expectedRevision: 7 },
  });
});

it("updates from persistent_changed without polling", async () => {
  const get = vi.fn(async () => snapshot("active", true));
  await render(get);
  expect(get).toHaveBeenCalledTimes(1);
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: { sessionId: "s1", eventType: "persistent_changed", payload: snapshot("paused", false) },
    }));
  });
  expect(container.querySelector("button[aria-label=\"暂停\"]")).toBeNull();
  expect(container.querySelector("button[aria-label=\"开启持续执行\"]")).toBeTruthy();
  expect(get).toHaveBeenCalledTimes(1);
});
