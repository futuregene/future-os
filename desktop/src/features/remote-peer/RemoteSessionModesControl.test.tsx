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
  persistent = persistentSnapshot("active", true),
  control = persistentSnapshot("paused", true),
}: {
  cua?: { enabled: boolean; globalEnabled: boolean; effective: boolean; modelSupportsImages?: boolean };
  features?: string[];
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
  expect(container.textContent).toContain("persistentTip");
  expect(container.textContent).toContain("computerUse");
  expect(container.textContent).toContain("computerUseHint");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(2);
});

it("toggles the remote session Computer Use switch through the new command", async () => {
  await render({ cua: { enabled: false, globalEnabled: true, effective: false } });
  await act(async () => trigger().click());
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='computerUse']")!;
  await act(async () => toggle.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    { type: "set_session_computer_use", sessionId: "s1", enabled: true },
    "list",
  );
  expect(toggle.getAttribute("aria-checked")).toBe("true");
});

it("controls the remote persistent task from the same switch without pause or stop actions", async () => {
  await render();
  await act(async () => trigger().click());
  const labels = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .map(button => button.textContent?.trim());
  expect(labels).not.toContain("persistentPause");
  expect(labels).not.toContain("persistentStop");
  const toggle = container.querySelector<HTMLButtonElement>("button[role='switch'][aria-label*='persistentOff']")!;
  await act(async () => toggle.click());
  expect(request).toHaveBeenCalledWith(
    "d1",
    { type: "persistent_control", sessionId: "s1", persistent: { action: "off", expectedRevision: 9 } },
    "list",
  );
});

it("starts a remote persistent task with a single toggle without an objective", async () => {
  await render({
    persistent: persistentSnapshot("done", false),
    control: persistentSnapshot("active", true, { objective: "整理发布说明" }),
  });
  await act(async () => trigger().click());
  const start = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.getAttribute("aria-label")?.includes("persistentStart"));
  expect(start?.getAttribute("aria-checked")).toBe("false");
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

it("shows a remote clarification as a chat state, not a menu input", async () => {
  await render({
    persistent: persistentSnapshot("active", true, { objective: "", clarification: "你想先处理哪个模块？" }),
    control: persistentSnapshot("active", true, { objective: "修复桌面设置页" }),
  });
  await act(async () => trigger().click());
  expect(container.textContent).toContain("persistentNeedsAnswer");
  expect(container.textContent).toContain("persistentClarifyChatHint");
  expect(container.querySelector("input")).toBeNull();
});

it("refreshes both modes when the menu opens and hides Computer Use on an older host", async () => {
  await render({ features: ["persistent_v1"] });
  expect(request.mock.calls.filter(([, command]) => command.type === "get_session_computer_use")).toHaveLength(0);
  await act(async () => trigger().click());
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(request.mock.calls.filter(([, command]) => command.type === "get_persistent")).toHaveLength(2);
});

it("hides remote Computer Use while the global setting is off", async () => {
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(trigger().getAttribute("aria-label")).toContain("sessionModesTriggerPersistent");
  await act(async () => trigger().click());
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(container.textContent).not.toContain("computerUse");
});

it("hides remote Computer Use when the model does not accept images", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } });
  await act(async () => trigger().click());
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(container.textContent).not.toContain("computerUse");
});
