// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import type { RemotePeer } from "./remotePeerClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { requestRemotePeer } from "./remotePeerClient";
import { RemoteSessionModesControl } from "./RemoteSessionModesControl";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string>) =>
      values ? `${key}:${Object.values(values).join("/")}` : key,
  }),
}));
vi.mock("./remotePeerClient", () => ({ requestRemotePeer: vi.fn() }));

const request = vi.mocked(requestRemotePeer);
(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const peer = { connected: true, features: ["persistent_v1", "computer_use_v1"] } as unknown as RemotePeer;

function persistentSnapshot(phase: "active" | "paused" | "done", enabled: boolean, overrides: Record<string, unknown> = {}) {
  return {
    enabled,
    task: {
      revision: 9,
      phase,
      enabled,
      objective: "整理发布说明",
      progress: "已写完 2 节",
      rounds: 2,
      spentMicros: 3_000_000,
      limits: { maxRounds: 10, maxDurationMs: 1_800_000 },
      ...overrides,
    },
  };
}

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  request.mockReset();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function render({
  cua = { enabled: false, globalEnabled: true, effective: false },
  features = peer.features,
  draft = "整理发布说明",
  persistent = persistentSnapshot("active", true),
  control = persistentSnapshot("paused", true),
}: {
  cua?: { enabled: boolean; globalEnabled: boolean; effective: boolean };
  features?: string[];
  draft?: string;
  persistent?: unknown;
  control?: unknown;
} = {}) {
  const activePeer = { connected: true, features } as unknown as RemotePeer;
  request.mockImplementation(async (_desktopId, command) => {
    if (command.type === "get_persistent")
      return persistent;
    if (command.type === "get_session_computer_use")
      return cua;
    if (command.type === "set_session_computer_use") {
      return {
        enabled: command.enabled === true,
        globalEnabled: cua.globalEnabled,
        effective: command.enabled === true && cua.globalEnabled,
      };
    }
    if (command.type === "persistent_control")
      return control;
    return {};
  });
  await act(async () => {
    root.render(
      <RemoteSessionModesControl
        desktopId="d1"
        getDraft={() => draft}
        peer={activePeer}
        sessionId="s1"
      />,
    );
    await Promise.resolve();
  });
  return activePeer;
}

function trigger() {
  return container.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!;
}

it("puts Persistent Mode and Computer Use behind one icon on the remote composer", async () => {
  await render();
  expect(container.querySelectorAll("button[aria-haspopup='menu']")).toHaveLength(1);
  await act(async () => trigger().click());
  expect(container.textContent).toContain("sessionModes");
  expect(container.textContent).toContain("persistentTitle");
  expect(container.textContent).toContain("computerUse");
  expect(container.querySelector("button[role='switch']")).toBeTruthy();
});

it("toggles the remote session Computer Use switch through the new command", async () => {
  await render({ cua: { enabled: false, globalEnabled: true, effective: false } });
  await act(async () => trigger().click());
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch']")!;
  await act(async () => toggle.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    { type: "set_session_computer_use", sessionId: "s1", enabled: true },
    "list",
  );
  expect(toggle.getAttribute("aria-checked")).toBe("true");
});

it("controls the remote persistent task from the same menu", async () => {
  await render();
  await act(async () => trigger().click());
  const pause = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim() === "persistentPause")!;
  await act(async () => pause.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    { type: "persistent_control", sessionId: "s1", persistent: { action: "pause", reason: "user_pause", expectedRevision: 9 } },
    "list",
  );
});

it("starts a remote persistent task from an empty draft without an objective", async () => {
  await render({
    draft: "",
    persistent: persistentSnapshot("done", false),
    control: persistentSnapshot("active", true, { objective: "整理发布说明" }),
  });
  await act(async () => trigger().click());
  const start = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.includes("persistentStart"));
  expect(start).toBeTruthy();
  await act(async () => start!.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    {
      type: "persistent_control",
      sessionId: "s1",
      persistent: { action: "start", rootUserEntryId: "composer", expectedRevision: 9 },
    },
    "list",
  );
});

it("answers a remote clarification question before starting", async () => {
  await render({
    draft: "",
    persistent: persistentSnapshot("active", true, { objective: "", clarification: "你想先处理哪个模块？" }),
    control: persistentSnapshot("active", true, { objective: "修复桌面设置页" }),
  });
  await act(async () => trigger().click());
  expect(container.textContent).toContain("你想先处理哪个模块？");
  const input = container.querySelector<HTMLInputElement>("input[aria-label='persistentAnswerPlaceholder']")!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(input, "修复桌面设置页");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const submit = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent?.trim() === "persistentAnswerSubmit");
  expect(submit).toBeTruthy();
  await act(async () => submit!.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    {
      type: "persistent_control",
      sessionId: "s1",
      persistent: { action: "start", answer: "修复桌面设置页", rootUserEntryId: "composer", expectedRevision: 9 },
    },
    "list",
  );
});

it("refreshes both modes when the menu opens and hides Computer Use on an older host", async () => {
  await render({ features: ["persistent_v1"] });
  expect(request.mock.calls.filter(([, command]) => command.type === "get_session_computer_use")).toHaveLength(0);
  await act(async () => trigger().click());
  expect(container.querySelector("button[role='switch']")).toBeNull();
  expect(request.mock.calls.filter(([, command]) => command.type === "get_persistent")).toHaveLength(2);
});
