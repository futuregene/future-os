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
  cua = cuaOff,
}: {
  cua?: CuaState;
} = {}) {
  const setCua = vi.fn(async (_command: string, args: { enabled: boolean }) => ({
    enabled: args.enabled,
    globalEnabled: cua.globalEnabled,
    effective: args.enabled && cua.globalEnabled,
  }));
  invoke.mockImplementation(async (command: string, args?: unknown) => {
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
  return { setCua };
}

function trigger() {
  return container.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!;
}

async function openMenu() {
  await act(async () => trigger().click());
}

it("offers only the Computer Use switch and no Persistent Mode entry", async () => {
  await render();
  const group = container.querySelector("[data-testid='session-modes']")!;
  expect(group.querySelectorAll("button[aria-haspopup='menu']")).toHaveLength(1);
  expect(group.querySelector("button[role='switch']")).toBeNull();
  await openMenu();
  expect(container.textContent).toContain("会话模式");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(container.textContent).toContain("Computer Use");
  expect(container.textContent).not.toContain("持续执行");
  expect(invoke.mock.calls.filter(([command]) => command === "persistent_get")).toHaveLength(0);
  expect(invoke.mock.calls.filter(([command]) => command === "persistent_control")).toHaveLength(0);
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
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
});

it("hides the Computer Use switch while the global Computer Use setting is off", async () => {
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(container.querySelector("[data-testid='session-modes'] button")).toBeNull();
  expect(invoke.mock.calls.filter(([command]) => command === "get_session_computer_use")).toHaveLength(1);
});

it("hides the Computer Use switch when the model does not accept images", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } });
  expect(container.querySelector("[data-testid='session-modes'] button")).toBeNull();
});

it("updates Computer Use from events without polling", async () => {
  await render();
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        sessionId: "other",
        eventType: "session_computer_use_changed",
        payload: { enabled: true, globalEnabled: true, effective: true },
      },
    }));
  });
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
