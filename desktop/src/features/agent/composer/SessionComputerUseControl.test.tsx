// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { SessionComputerUseControl } from "./SessionComputerUseControl";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ i18n: { language: "zh" } }) }));
vi.mock("../../../integrations/tauri/invoke", () => ({ invokeCommand: vi.fn() }));

const invoke = vi.mocked(invokeCommand);
(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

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

async function render(initial: { enabled: boolean; globalEnabled: boolean; effective: boolean }) {
  const set = vi.fn(async (_command: string, args: { enabled: boolean }) => ({
    enabled: args.enabled,
    globalEnabled: initial.globalEnabled,
    effective: args.enabled && initial.globalEnabled,
  }));
  invoke.mockImplementation(async (command: string, args?: unknown) => {
    if (command === "get_session_computer_use")
      return initial;
    if (command === "set_session_computer_use")
      return set(command, args as { enabled: boolean });
    return {};
  });
  await act(async () => {
    root.render(<SessionComputerUseControl sessionId="s1" />);
    await Promise.resolve();
  });
  return { set };
}

it("reads the session switch once and turns it on explicitly", async () => {
  const { set } = await render({ enabled: false, globalEnabled: true, effective: false });
  expect(invoke).toHaveBeenCalledWith("get_session_computer_use", { sessionId: "s1" });
  const button = container.querySelector<HTMLButtonElement>("button")!;
  expect(button.getAttribute("aria-pressed")).toBe("false");
  expect(button.textContent).toContain("已关闭");
  await act(async () => button.click());
  expect(set).toHaveBeenCalledWith("set_session_computer_use", { sessionId: "s1", enabled: true });
  expect(button.getAttribute("aria-pressed")).toBe("true");
  expect(button.textContent).toContain("已开启");
});

it("shows a session that is enabled while the global master switch is off", async () => {
  await render({ enabled: true, globalEnabled: false, effective: false });
  const button = container.querySelector<HTMLButtonElement>("button")!;
  expect(button.getAttribute("aria-pressed")).toBe("true");
  expect(button.textContent).toContain("待全局开启");
  expect(button.title).toContain("全局 Computer Use 开关未开启");
});

it("updates from session_computer_use_changed for this session only", async () => {
  await render({ enabled: false, globalEnabled: true, effective: false });
  const button = container.querySelector<HTMLButtonElement>("button")!;
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        sessionId: "other",
        eventType: "session_computer_use_changed",
        payload: { enabled: true, globalEnabled: true, effective: true },
      },
    }));
  });
  expect(button.textContent).toContain("已关闭");
  act(() => {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        sessionId: "s1",
        eventType: "session_computer_use_changed",
        payload: { enabled: true, globalEnabled: true, effective: true },
      },
    }));
  });
  expect(button.getAttribute("aria-pressed")).toBe("true");
  expect(button.textContent).toContain("已开启");
  expect(invoke).toHaveBeenCalledTimes(1);
});

it("refreshes when the global Computer Use master switch changes", async () => {
  await render({ enabled: true, globalEnabled: true, effective: true });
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
