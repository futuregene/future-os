// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { SessionModesControl } from "./SessionModesControl";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ i18n: { language: "zh" } }) }));
vi.mock("../../../integrations/tauri/invoke", () => ({ invokeCommand: vi.fn() }));

const mocks = vi.hoisted(() => ({
  buildInfo: { version: "0.0.2-130+nightly", isRelease: false } as { version: string; isRelease: boolean } | null,
}));

vi.mock("../../../integrations/tauri/useBuildInfo", () => ({
  useBuildInfo: () => ({ data: mocks.buildInfo }),
}));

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
  mocks.buildInfo = { version: "0.0.2-130+nightly", isRelease: false };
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
    if (command === "session_multi_agent")
      return { enabled: (args as { enabled?: boolean }).enabled ?? false, available: true };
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

it("offers Computer Use without collaboration or a Persistent Mode entry on a test build", async () => {
  await render();
  const group = container.querySelector("[data-testid='session-modes']")!;
  expect(group.querySelectorAll("button[aria-haspopup='menu']")).toHaveLength(1);
  expect(group.querySelector("button[role='switch']")).toBeNull();
  await openMenu();
  expect(container.textContent).toContain("会话模式");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(container.querySelector("[role=switch]")?.textContent).toContain("Computer Use");
  expect(container.textContent).not.toContain("多智能体协作");
  expect(container.textContent).not.toContain("持续执行");
  expect(invoke.mock.calls.filter(([command]) => command === "session_multi_agent")).toHaveLength(0);
  expect(invoke.mock.calls.filter(([command]) => command === "persistent_get")).toHaveLength(0);
  expect(invoke.mock.calls.filter(([command]) => command === "persistent_control")).toHaveLength(0);
});

it("hides collaboration on a release build and never probes the session for it", async () => {
  mocks.buildInfo = { version: "2.3.0", isRelease: true };
  await render();
  await openMenu();
  expect(container.textContent).not.toContain("多智能体协作");
  expect(container.textContent).toContain("Computer Use");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(trigger().getAttribute("aria-label")).not.toContain("多智能体协作");
  expect(invoke.mock.calls.filter(([command]) => command === "session_multi_agent")).toHaveLength(0);
});

it("hides collaboration until the build info resolves", async () => {
  mocks.buildInfo = null;
  await render();
  await openMenu();
  expect(container.textContent).not.toContain("多智能体协作");
  expect(invoke.mock.calls.filter(([command]) => command === "session_multi_agent")).toHaveLength(0);
});

it("renders nothing on a release build when Computer Use is also unavailable", async () => {
  mocks.buildInfo = { version: "2.3.0", isRelease: true };
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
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
  expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
  expect(invoke.mock.calls.filter(([command]) => command === "get_session_computer_use")).toHaveLength(1);
});

it("hides the Computer Use switch when the model does not accept images", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } });
  expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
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

describe("new conversation draft mode", () => {
  async function renderDraft({
    enabled = false,
    globalEnabled = true,
    modelSupportsImages = true,
  }: {
    enabled?: boolean;
    globalEnabled?: boolean;
    modelSupportsImages?: boolean;
  } = {}) {
    const onChange = vi.fn();
    invoke.mockImplementation(async (command: string) => {
      if (command === "get_computer_use_setting")
        return { enabled: globalEnabled };
      throw new Error(`unexpected command ${command}`);
    });
    const onMultiAgentChange = vi.fn();
    const draft = { enabled, modelSupportsImages, onChange, onMultiAgentChange };
    await act(async () => {
      root.render(<SessionModesControl draft={draft} />);
      await Promise.resolve();
    });
    return {
      onChange,
      onMultiAgentChange,
      rerender: async (next: { enabled?: boolean; globalEnabled?: boolean; modelSupportsImages?: boolean }) => {
        if (next.globalEnabled !== undefined) {
          invoke.mockImplementationOnce(async () => ({ enabled: next.globalEnabled }));
        }
        await act(async () => {
          root.render(
            <SessionModesControl
              draft={{
                ...draft,
                enabled: next.enabled ?? enabled,
                modelSupportsImages: next.modelSupportsImages ?? modelSupportsImages,
                onChange,
              }}
            />,
          );
          await Promise.resolve();
        });
      },
    };
  }

  it("reads only the saved master switch and never touches a session or the helper", async () => {
    await renderDraft();
    expect(trigger().getAttribute("aria-label")).toContain("Computer Use 已关闭");
    expect(invoke.mock.calls.map(([command]) => command)).not.toContain("get_session_computer_use");
    expect(invoke.mock.calls.map(([command]) => command)).not.toContain("get_computer_use_status");
    expect(invoke.mock.calls.filter(([command]) => command === "get_computer_use_setting")).toHaveLength(1);
  });

  it("toggles the draft opt-in instead of a session", async () => {
    const { onChange } = await renderDraft();
    await openMenu();
    expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
    const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='Computer Use']")!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await act(async () => toggle.click());
    expect(onChange).toHaveBeenCalledWith(true);
    expect(invoke.mock.calls.map(([command]) => command)).not.toContain("set_session_computer_use");
  });

  it("shows the draft switch lit when the opt-in and the master switch are both on", async () => {
    await renderDraft({ enabled: true });
    expect(trigger().getAttribute("aria-label")).toContain("Computer Use 已开启");
  });

  it("hides the draft switch while the master switch is off", async () => {
    await renderDraft({ globalEnabled: false });
    expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
  });

  it("withdraws the first-send opt-in when switching to a text-only model", async () => {
    const { onChange, rerender } = await renderDraft({ enabled: true });
    expect(onChange).not.toHaveBeenCalled();
    await rerender({ modelSupportsImages: false });
    expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
    expect(onChange).toHaveBeenCalledWith(false);
  });

  it("withdraws the draft when the master switch turns off and ignores a stale focus read", async () => {
    const { onChange } = await renderDraft({ enabled: true });
    let release!: (value: { enabled: boolean }) => void;
    invoke.mockReturnValueOnce(new Promise<{ enabled: boolean }>((resolve) => {
      release = resolve;
    })).mockResolvedValueOnce({ enabled: false });
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await act(async () => {
      window.dispatchEvent(new CustomEvent("future:computer-use-changed", { detail: { enabled: false } }));
    });
    expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
    await act(async () => release({ enabled: true }));
    expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
    expect(onChange).toHaveBeenCalledWith(false);
  });

  it("hides the draft switch when the chosen model cannot see images", async () => {
    await renderDraft({ modelSupportsImages: false });
    expect(container.querySelector("[data-testid='session-modes']")).toBeNull();
  });

  it("hides collaboration on a release build and withdraws a hidden draft opt-in", async () => {
    mocks.buildInfo = { version: "2.3.0", isRelease: true };
    const { onMultiAgentChange } = await renderDraft();
    await openMenu();
    expect(container.textContent).not.toContain("多智能体协作");
    expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);

    const onClear = vi.fn();
    invoke.mockImplementation(async (command: string) => {
      if (command === "get_computer_use_setting")
        return { enabled: true };
      throw new Error(`unexpected command ${command}`);
    });
    await act(async () => {
      root.render(
        <SessionModesControl
          draft={{ enabled: false, modelSupportsImages: true, multiAgentEnabled: true, onChange: vi.fn(), onMultiAgentChange: onClear }}
        />,
      );
      await Promise.resolve();
    });
    expect(onClear).toHaveBeenCalledWith(false);
    expect(onMultiAgentChange).not.toHaveBeenCalled();
  });
});

it("never probes or withdraws collaboration on a test build", async () => {
  await render();
  await openMenu();
  expect(container.textContent).not.toContain("多智能体协作");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(invoke.mock.calls.filter(([command]) => command === "session_multi_agent")).toHaveLength(0);

  const onClear = vi.fn();
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_computer_use_setting")
      return { enabled: true };
    throw new Error(`unexpected command ${command}`);
  });
  await act(async () => {
    root.render(
      <SessionModesControl
        draft={{ enabled: false, modelSupportsImages: true, multiAgentEnabled: true, onChange: vi.fn(), onMultiAgentChange: onClear }}
      />,
    );
    await Promise.resolve();
  });
  expect(onClear).toHaveBeenCalledWith(false);
});
