// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, expect, it, vi } from "vitest";
import { ChoiceCardsProvider } from "../markdown/ChoiceCardsContext";
import { useRemoteChoiceCards } from "./useRemoteChoiceCards";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/**
 * The host's own settings change is what makes this hook read again.
 *
 * The read behind the value is cached per connection, so a machine that turns
 * cards on while the conversation is open would keep drawing them off for as long
 * as the window lives — unless the host's `app_settings_changed` event drops the
 * cache and the hook reads it a second time.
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

/** What the host currently answers for its settings. */
let choiceCards = true;

beforeEach(() => {
  invoke.mockReset();
  listeners.clear();
  choiceCards = true;
  invoke.mockImplementation(async (name: string) => {
    if (name === "remote_peer_request")
      return { choiceCards, skillRecommend: false };
    return {};
  });
});

async function mountProbe(local: boolean) {
  function Probe() {
    return createElement("span", { "data-value": String(useRemoteChoiceCards("desk-1")) });
  }
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const settle = () => act(async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  });
  await act(async () => {
    root.render(createElement(ChoiceCardsProvider, { value: local }, createElement(Probe)));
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

it("re-reads the host's switch when the host says its settings changed", async () => {
  const view = await mountProbe(false);
  expect(view.value()).toBe("true");

  choiceCards = false;
  act(() => {
    listeners.get("remote-peer-event")!({
      payload: { desktopId: "desk-1", kind: "event", payload: { type: "app_settings_changed" } },
    });
  });
  await view.settle();
  expect(view.value()).toBe("false");
  view.unmount();
});
