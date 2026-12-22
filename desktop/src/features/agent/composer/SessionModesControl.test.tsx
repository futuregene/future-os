// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { SessionModesControl } from "./SessionModesControl";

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

interface CuaState { enabled: boolean; globalEnabled: boolean; effective: boolean }
const cuaOff: CuaState = { enabled: false, globalEnabled: true, effective: false };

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

async function render({
  persistent = snapshot("active", true),
  cua = cuaOff,
  draft = "修复测试",
  persistentAction = vi.fn(async () => snapshot("paused", true)),
}: {
  persistent?: unknown;
  cua?: CuaState;
  draft?: string;
  persistentAction?: (...args: unknown[]) => Promise<unknown>;
} = {}) {
  const setCua = vi.fn(async (_command: string, args: { enabled: boolean }) => ({
    enabled: args.enabled,
    globalEnabled: cua.globalEnabled,
    effective: args.enabled && cua.globalEnabled,
  }));
  invoke.mockImplementation(async (command: string, args?: unknown) => {
    if (command === "persistent_get")
      return persistent;
    if (command === "persistent_control")
      return persistentAction(...(args === undefined ? [] : [args]));
    if (command === "get_session_computer_use")
      return cua;
    if (command === "set_session_computer_use")
      return setCua(command, args as { enabled: boolean });
    return {};
  });
  await act(async () => {
    root.render(<SessionModesControl sessionId="s1" getDraft={() => draft} />);
    await Promise.resolve();
  });
  return { setCua, persistentAction };
}

function trigger() {
  return container.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!;
}

async function openMenu() {
  await act(async () => trigger().click());
}

it("keeps both execution modes behind one compact icon menu", async () => {
  await render();
  const group = container.querySelector("[data-testid='session-modes']")!;
  expect(group.querySelectorAll("button[aria-haspopup='menu']")).toHaveLength(1);
  expect(group.querySelector("button[role='switch']")).toBeNull();
  await openMenu();
  expect(container.textContent).toContain("会话模式");
  expect(container.querySelector("button[role='switch']")).toBeTruthy();
  expect(container.textContent).toContain("持续执行");
  expect(container.textContent).toContain("Computer Use");
});

it("turns Computer Use on explicitly from the menu and keeps it open", async () => {
  const { setCua } = await render();
  expect(invoke).toHaveBeenCalledWith("get_session_computer_use", { sessionId: "s1" });
  await openMenu();
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch']")!;
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  await act(async () => toggle.click());
  expect(setCua).toHaveBeenCalledWith("set_session_computer_use", { sessionId: "s1", enabled: true });
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("已开启");
  expect(container.querySelector("button[role='switch']")).toBeTruthy();
});

it("shows a session that is enabled while the global Computer Use switch is off", async () => {
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(trigger().getAttribute("aria-label")).toContain("待全局开启");
  await openMenu();
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch']")!;
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("待全局开启");
  expect(container.textContent).toContain("全局 Computer Use 开关");
});

it("pauses the authoritative persistent revision from the menu", async () => {
  const { persistentAction } = await render();
  expect(invoke).toHaveBeenCalledWith("persistent_get", { sessionId: "s1" });
  await openMenu();
  const pause = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim() === "暂停")!;
  await act(async () => pause.click());
  expect(persistentAction).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "pause", reason: "user_pause", expectedRevision: 7 },
  });
});

it("updates both modes from events without polling", async () => {
  await render();
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: { sessionId: "s1", eventType: "persistent_changed", payload: snapshot("paused", false) },
    }));
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        sessionId: "other",
        eventType: "session_computer_use_changed",
        payload: { enabled: true, globalEnabled: true, effective: true },
      },
    }));
  });
  expect(trigger().getAttribute("aria-label")).toContain("已暂停");
  expect(trigger().getAttribute("aria-label")).toContain("Computer Use 已关闭");
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        sessionId: "s1",
        eventType: "session_computer_use_changed",
        payload: { enabled: true, globalEnabled: true, effective: true },
      },
    }));
  });
  expect(trigger().getAttribute("aria-label")).toContain("Computer Use 已开启");
  expect(invoke.mock.calls.filter(([command]) => command === "persistent_get")).toHaveLength(1);
  expect(invoke.mock.calls.filter(([command]) => command === "get_session_computer_use")).toHaveLength(1);
});

it("refreshes Computer Use when the global master switch changes", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true } });
  const reads = () => invoke.mock.calls.filter(([command]) => command === "get_session_computer_use").length;
  expect(reads()).toBe(1);
  act(() => {
    window.dispatchEvent(new CustomEvent("future:computer-use-changed", { detail: { enabled: false } }));
  });
  await act(async () => {
    await Promise.resolve();
  });
  expect(reads()).toBe(2);
});

it("opens task details in the menu and can turn persistent mode off", async () => {
  const action = vi.fn(async () => snapshot("paused", true));
  await render({ persistentAction: action });
  await openMenu();
  expect(container.textContent).toContain("修复测试");
  expect(container.textContent).toContain("已修复 2 个");
  const off = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.includes("关闭持续模式"));
  expect(off).toBeTruthy();
  await act(async () => off!.click());
  expect(action).toHaveBeenCalledWith({ sessionId: "s1", input: { action: "off", expectedRevision: 7 } });
});

it("starts from an empty composer draft and lets the server derive the objective", async () => {
  const started = {
    ...snapshot("active", true),
    task: { ...snapshot("active", true).task, objective: "整理发布说明" },
  };
  const action = vi.fn(async () => started);
  await render({ persistent: snapshot("done", false), draft: "", persistentAction: action });
  await openMenu();
  const start = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.includes("开启持续执行"));
  expect(start).toBeTruthy();
  await act(async () => start!.click());
  expect(action).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "start", rootUserEntryId: "composer", expectedRevision: 7 },
  });
});

it("answers a clarification question from the menu before the objective is set", async () => {
  const asking = {
    ...snapshot("active", true),
    task: { ...snapshot("active", true).task, objective: "", clarification: "你想先处理哪个模块？" },
  };
  const resolved = {
    ...snapshot("active", true),
    task: { ...snapshot("active", true).task, objective: "修复桌面设置页" },
  };
  const action = vi.fn(async () => resolved);
  await render({ persistent: asking, draft: "", persistentAction: action });
  await openMenu();
  expect(container.textContent).toContain("你想先处理哪个模块？");
  const input = container.querySelector<HTMLInputElement>("input[aria-label='你的回答']")!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(input, "修复桌面设置页");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const submit = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim() === "确定目标");
  expect(submit).toBeTruthy();
  await act(async () => submit!.click());
  expect(action).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "start", answer: "修复桌面设置页", rootUserEntryId: "composer", expectedRevision: 7 },
  });
});
