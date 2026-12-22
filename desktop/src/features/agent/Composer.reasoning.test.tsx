// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { Composer } from "./Composer";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: async () => () => {} }),
}));
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: vi.fn(async (command: string) => command === "list_agent_providers" ? { builtin: [], custom: [] } : []),
}));
(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

it("disables the picker for a single-level model, and enables it once the agent publishes more", async () => {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const onThinkingLevelChange = vi.fn();
  // The agent's effective list for a model without thinking controls: just the
  // implicit default. No client-side `reasoning` reading is involved.
  const model = {
    id: "m",
    provider: "custom",
    label: "Model",
    thinkingLevels: ["default"],
    defaultThinkingLevel: "default",
  };
  const render = async () => {
    await act(async () => root.render(<Composer onSend={vi.fn()} modelId="custom/m" modelOptions={[{ ...model }]} thinkingLevel="high" onThinkingLevelChange={onThinkingLevelChange} />));
  };
  try {
    await render();
    const button = container.querySelector<HTMLButtonElement>("button[title=\"Model and thinking level\"]")!;
    expect(button).not.toBeNull();
    expect(button.disabled).toBe(false);
    expect(button.textContent).toContain("default");
    act(() => button.click());
    const trigger = container.querySelector<HTMLButtonElement>("[data-thinking-trigger]")!;
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    act(() => trigger.click());
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const thinkingRows = () => [...container.querySelectorAll<HTMLButtonElement>("[data-thinking-options] button")];
    expect(thinkingRows()).toHaveLength(1);
    expect(thinkingRows()[0]!.disabled).toBe(true);
    expect(onThinkingLevelChange).not.toHaveBeenCalled();

    model.thinkingLevels = ["default", "off", "low", "high"];
    await render();
    expect(button.textContent).toContain("high");
    expect(thinkingRows()).toHaveLength(4);
    expect(thinkingRows().every(row => !row.disabled)).toBe(true);
    const low = thinkingRows().find(item => item.textContent?.includes("low"));
    expect(low).toBeTruthy();
    act(() => low!.click());
    expect(onThinkingLevelChange).toHaveBeenCalledWith("low");
  }
  finally {
    act(() => root.unmount());
    container.remove();
  }
});
