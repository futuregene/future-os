// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { ComputerUsePage } from "./ComputerUsePage";

const invokeCommand = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;

function status(overrides: Record<string, unknown> = {}) {
  return {
    enabled: false,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/Users/me/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app",
    socketPath: "/Users/me/.future/run/computer-use.sock",
    running: false,
    permissions: { screenRecording: false, accessibility: false, secureInput: false },
    helperVersion: "1.0.0",
    frontmost: null,
    error: null,
    ...overrides,
  };
}

beforeEach(async () => {
  await i18n.changeLanguage("en");
  invokeCommand.mockReset();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("computerUsePage", () => {
  it("is off by default and shows no permission rows until switched on", async () => {
    invokeCommand.mockResolvedValueOnce(status());
    act(() => root.render(<ComputerUsePage />));
    await flush();
    const toggle = container.querySelector<HTMLButtonElement>("button[role=\"switch\"]")!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(container.textContent).not.toContain("System permissions");

    // Turning the switch on starts the helper; the reply says it is running,
    // so the page goes on to ask for the missing OS permissions.
    invokeCommand.mockResolvedValueOnce(status({ enabled: true, running: true }));
    invokeCommand.mockResolvedValueOnce(status({ enabled: true, running: true }));
    act(() => toggle.click());
    await flush();
    expect(invokeCommand).toHaveBeenNthCalledWith(2, "set_computer_use_enabled", { enabled: true });
    expect(invokeCommand).toHaveBeenLastCalledWith("request_computer_use_permissions");
    expect(container.textContent).toContain("System permissions");
    expect(container.textContent).toContain("Not granted");
  });

  it("keeps the switch saved and explains a permission prompt that could not run", async () => {
    invokeCommand.mockResolvedValueOnce(status());
    act(() => root.render(<ComputerUsePage />));
    await flush();
    const toggle = container.querySelector<HTMLButtonElement>("button[role=\"switch\"]")!;
    invokeCommand.mockResolvedValueOnce(status({
      enabled: true,
      running: false,
      error: "could not launch Computer Use helper: nobody is signed in at this Mac's screen",
    }));
    act(() => toggle.click());
    await flush();
    expect(invokeCommand).toHaveBeenNthCalledWith(2, "set_computer_use_enabled", { enabled: true });
    expect(invokeCommand).not.toHaveBeenCalledWith("request_computer_use_permissions");
    expect(container.textContent).toContain("The Computer Use switch was saved");
    expect(container.textContent).toContain("nobody is signed in");
  });

  it("reports missing permissions and opens the permission pane", async () => {
    invokeCommand.mockResolvedValueOnce(status({ enabled: true, running: true }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).toContain("Screen Recording");
    expect(container.textContent).toContain("Not granted");

    invokeCommand.mockResolvedValueOnce({ pane: "accessibility" });
    invokeCommand.mockResolvedValueOnce(status({ enabled: true }));
    const buttons = [...container.querySelectorAll<HTMLButtonElement>("button")];
    const accessibilityButton = buttons.filter(button => button.textContent === "Open System Settings")[1]!;
    act(() => accessibilityButton.click());
    await flush();
    expect(invokeCommand).toHaveBeenCalledWith("open_computer_use_settings", { pane: "accessibility" });
    expect(invokeCommand).toHaveBeenLastCalledWith("get_computer_use_status");
  });

  it("explains the floating drag panel only when the helper advertises permission-drag", async () => {
    invokeCommand.mockResolvedValueOnce(status({ enabled: true, running: true }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).not.toContain("Not sure which app to add?");

    invokeCommand.mockResolvedValueOnce(status({
      enabled: true,
      running: true,
      features: ["session-isolation", "permission-drag"],
    }));
    const refresh = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => button.textContent === "Refresh")!;
    act(() => refresh.click());
    await flush();
    expect(container.textContent).toContain("Not sure which app to add?");
    expect(container.textContent).toContain("floating panel");
    expect(container.textContent).toContain("drag it into the permission list");
    // The hint rides inside the permission card, not a separate section that
    // would still show while the switch is off.
    expect(container.textContent).toContain("System permissions");
  });

  it("hides the system permission prompts on platforms that need no extra grant", async () => {
    invokeCommand.mockResolvedValueOnce(status({
      enabled: true,
      platformSupported: true,
      permissionsRequired: false,
      permissions: { screenRecording: true, accessibility: true, secureInput: false },
    }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).not.toContain("System permissions");
    expect(container.textContent).not.toContain("Request permissions");
    expect(container.textContent).toContain("Helper status");
  });

  it("shows the unsupported notice on platforms without a helper backend", async () => {
    invokeCommand.mockResolvedValueOnce(status({ platformSupported: false, helperInstalled: false }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).toContain("Not available on this platform yet");
  });

  it("shows prerequisite checks and distinguishes missing required from optional checks", async () => {
    invokeCommand.mockResolvedValueOnce(status({
      prerequisites: [
        { id: "helper", ok: false, required: true, detail: "helper not installed" },
        { id: "future_cli", ok: false, required: false, detail: "not found on PATH" },
      ],
    }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    const diagnostics = container.querySelector("details")!;
    expect(diagnostics.open).toBe(false);
    expect(container.textContent).toContain("Needs attention");
    expect([...container.querySelectorAll("div")].some(node => node.textContent === "Helper installed · helper not installed" && !node.closest("details"))).toBe(true);
    act(() => diagnostics.querySelector("summary")!.click());
    expect(diagnostics.open).toBe(true);
    expect(container.textContent).toContain("Prerequisites");
    expect(container.textContent).toContain("Helper installed");
    expect(container.textContent).toContain("helper not installed");
    expect(container.textContent).toContain("future CLI");
    expect(container.textContent).toContain("Missing");
    expect(container.textContent).toContain("Optional, not found");
  });

  it("shows backend, capabilities, degradation and last request timing from shared status", async () => {
    invokeCommand.mockResolvedValueOnce(status({
      enabled: true,
      running: true,
      backend: { name: "macos_scscreenshot", kind: "native" },
      capabilities: {
        windowTargeting: true,
        imageHandle: true,
        binaryAttachments: false,
        routes: ["background", "system"],
        maxElements: 2000,
      },
      degradation: { reason: "stream_unavailable", detail: "fallback to single capture" },
      lastRequestMs: 42.5,
    }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).toContain("Backend & diagnostics");
    expect(container.textContent).toContain("macos_scscreenshot");
    expect(container.textContent).toContain("imageHandle");
    expect(container.textContent).toContain("routes: background, system");
    expect(container.textContent).toContain("maxElements: 2000");
    expect(container.textContent).not.toContain("binaryAttachments");
    expect(container.textContent).toContain("stream_unavailable");
    expect(container.textContent).toContain("fallback to single capture");
    expect(container.textContent).toContain("42.5 ms");
  });

  it("falls back gracefully when shared diagnostics are absent and refreshes only on demand", async () => {
    const setIntervalSpy = vi.spyOn(globalThis, "setInterval");
    invokeCommand.mockResolvedValueOnce(status({ enabled: true, running: true }));
    act(() => root.render(<ComputerUsePage />));
    await flush();
    expect(container.textContent).toContain("Backend & diagnostics");
    expect(container.textContent).toContain("Default backend");
    expect(container.textContent).toContain("Not reported");
    expect(container.textContent).toContain("None");
    expect(setIntervalSpy).not.toHaveBeenCalled();

    invokeCommand.mockResolvedValueOnce(status({
      enabled: true,
      running: true,
      backend: "native-windows-dxgi",
      features: ["dxgi", "uia_cache"],
      degradation: ["uia_cache_disabled"],
      lastRequestMs: 7,
    }));
    const refreshButton = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => button.textContent === "Refresh")!;
    act(() => refreshButton.click());
    await flush();
    expect(invokeCommand).toHaveBeenCalledTimes(2);
    expect(invokeCommand).toHaveBeenLastCalledWith("get_computer_use_status");
    expect(container.textContent).toContain("native-windows-dxgi");
    expect(container.textContent).toContain("dxgi");
    expect(container.textContent).toContain("uia_cache");
    expect(container.textContent).toContain("uia_cache_disabled");
    expect(container.textContent).toContain("7 ms");
    expect(setIntervalSpy).not.toHaveBeenCalled();
    setIntervalSpy.mockRestore();
  });
});
