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

const peer = { connected: true, features: ["computer_use_v1"] } as unknown as RemotePeer;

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
}: {
  cua?: { enabled: boolean; globalEnabled: boolean; effective: boolean; modelSupportsImages?: boolean };
  features?: string[];
} = {}) {
  const activePeer = { connected: true, features } as unknown as RemotePeer;
  request.mockImplementation(async (_desktopId, command) => {
    if (command.type === "get_session_computer_use")
      return cua;
    if (command.type === "set_session_computer_use") {
      return {
        enabled: command.enabled === true,
        globalEnabled: cua.globalEnabled,
        effective: command.enabled === true && cua.globalEnabled,
      };
    }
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

it("offers only the Computer Use switch and no Persistent Mode entry", async () => {
  await render();
  expect(container.querySelectorAll("button[aria-haspopup='menu']")).toHaveLength(1);
  await act(async () => trigger().click());
  expect(container.textContent).toContain("sessionModes");
  expect(container.textContent).toContain("computerUse");
  expect(container.textContent).toContain("computerUseHint");
  expect(container.textContent).not.toContain("persistentTitle");
  expect(container.querySelectorAll("button[role='switch']")).toHaveLength(1);
  expect(request.mock.calls.filter(([, command]) => command.type === "get_persistent")).toHaveLength(0);
  expect(request.mock.calls.filter(([, command]) => command.type === "persistent_control")).toHaveLength(0);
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

it("refreshes Computer Use on focus", async () => {
  await render();
  expect(request.mock.calls.filter(([, command]) => command.type === "get_session_computer_use")).toHaveLength(1);
  await act(async () => {
    window.dispatchEvent(new Event("focus"));
    await Promise.resolve();
  });
  expect(request.mock.calls.filter(([, command]) => command.type === "get_session_computer_use")).toHaveLength(2);
});

it("hides the control on a host without the Computer Use capability", async () => {
  await render({ features: ["persistent_v1"] });
  expect(container.querySelector("button")).toBeNull();
  expect(request).not.toHaveBeenCalled();
});

it("hides remote Computer Use while the global setting is off", async () => {
  await render({ cua: { enabled: true, globalEnabled: false, effective: false } });
  expect(container.querySelector("button")).toBeNull();
});

it("hides remote Computer Use when the model does not accept images", async () => {
  await render({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } });
  expect(container.querySelector("button")).toBeNull();
});
