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

interface CuaState { enabled: boolean; globalEnabled: boolean; effective: boolean; modelSupportsImages?: boolean }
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
  persistentAction = vi.fn(async () => snapshot("paused", true)),
}: {
  persistent?: unknown;
  cua?: CuaState;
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
    root.render(<SessionModesControl sessionId="s1" />);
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
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(2);
  expect(container.textContent).toContain("持续执行");
  expect(container.textContent).toContain("Computer Use");
});

it("turns Computer Use on explicitly from the menu and keeps it open", async () => {
  const { setCua } = await render();
  expect(invoke).toHaveBeenCalledWith("get_session_computer_use", { sessionId: "s1" });
  await openMenu();
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='Computer Use']")!;
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  await act(async () => toggle.click());
  expect(setCua).toHaveBeenCalledWith("set_session_computer_use", { sessionId: "s1", enabled: true });
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("已开启");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(2);
});

it("shows a session that is enabled while the global Computer Use switch is off", async () => {
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(trigger().getAttribute("aria-label")).toContain("待全局开启");
  await openMenu();
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='Computer Use']")!;
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("待全局开启");
  expect(container.textContent).toContain("全局 Computer Use 开关");
});

it("marks Computer Use inactive when the model does not accept images", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } });
  expect(trigger().getAttribute("aria-label")).toContain("模型不支持图像");
  await openMenu();
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='Computer Use']")!;
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("模型不支持图像");
  expect(container.textContent).toContain("切换到支持图像输入的模型");
});

it("keeps the persistent menu to a switch with no pause or stop-task actions", async () => {
  const { persistentAction } = await render();
  expect(invoke).toHaveBeenCalledWith("persistent_get", { sessionId: "s1" });
  await openMenu();
  const labels = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .map(button => button.textContent?.trim());
  expect(labels).not.toContain("暂停");
  expect(labels).not.toContain("停止任务");
  const off = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.getAttribute("aria-label")?.includes("关闭持续模式"));
  await act(async () => off!.click());
  expect(persistentAction).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "off", expectedRevision: 7 },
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
    .find(button => button.getAttribute("aria-label")?.includes("关闭持续模式"));
  expect(off?.getAttribute("aria-checked")).toBe("true");
  await act(async () => off!.click());
  expect(action).toHaveBeenCalledWith({ sessionId: "s1", input: { action: "off", expectedRevision: 7 } });
});

it("starts with a single toggle and lets the server derive the objective", async () => {
  const started = {
    ...snapshot("active", true),
    task: { ...snapshot("active", true).task, objective: "整理发布说明" },
  };
  const action = vi.fn(async () => started);
  await render({ persistent: snapshot("done", false), persistentAction: action });
  await openMenu();
  const start = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.getAttribute("aria-label")?.includes("开启持续执行"));
  expect(start?.getAttribute("aria-checked")).toBe("false");
  await act(async () => start!.click());
  expect(action).toHaveBeenCalledWith({
    sessionId: "s1",
    input: { action: "start", rootUserEntryId: "composer", expectedRevision: 7 },
  });
});

it("shows the clarification state without asking for an answer in the menu", async () => {
  const asking = {
    ...snapshot("active", true),
    task: { ...snapshot("active", true).task, objective: "", clarification: "你想先处理哪个模块？" },
  };
  await render({ persistent: asking, persistentAction: vi.fn() });
  await openMenu();
  expect(container.textContent).toContain("等待回答");
  expect(container.textContent).toContain("在对话中回答澄清问题");
  expect(container.querySelector("input")).toBeNull();
});
