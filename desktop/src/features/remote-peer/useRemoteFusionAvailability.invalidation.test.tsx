// @vitest-environment jsdom
import type { RemotePeer } from "./remotePeerClient";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, expect, it, vi } from "vitest";
import { useRemoteFusionAvailability } from "./useRemoteFusionAvailability";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/**
 * A host that turns fusion on while the conversation is open has to become
 * available here without a reconnect: the host's settings read is cached, so the
 * availability only moves if the invalidation event reloads it.
 */

const invoke = vi.hoisted(() => vi.fn());
const listeners = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());

vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  },
}));

let enabled = false;

beforeEach(() => {
  invoke.mockReset();
  listeners.clear();
  enabled = false;
  invoke.mockImplementation(async () => ({ enabled, configuration: {}, revision: 1 }));
});

const peer = {
  desktopId: "desk-1",
  bridgeInstanceId: "bridge-1",
  connected: true,
  features: ["fusion_v1", "fusion_settings_v1"],
} as unknown as RemotePeer;

async function mountProbe() {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const settle = () => act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  });
  await act(async () => {
    root.render(createElement(() => {
      return createElement("span", { "data-value": String(useRemoteFusionAvailability(peer)) });
    }));
  });
  await settle();
  return {
    value: () => container.querySelector("span")!.dataset.value,
    settle,
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

it("reloads the host's fusion settings when the host says its settings changed", async () => {
  const view = await mountProbe();
  expect(view.value()).toBe("false");

  enabled = true;
  act(() => {
    listeners.get("remote-peer-event")!({
      payload: { desktopId: "desk-1", kind: "event", payload: { type: "app_settings_changed" } },
    });
  });
  await view.settle();
  expect(view.value()).toBe("true");
  view.unmount();
});
