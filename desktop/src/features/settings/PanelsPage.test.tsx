// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { PanelsPage } from "./PanelsPage";

/**
 * The panels switch in Settings.
 *
 * Off is the default and the page says only what the switch does; on, it shows
 * what enabling actually put on disk — runtime, skill, starter panels — and
 * offers the setup conversation when no runtime was found.
 */

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function render(props: Parameters<typeof PanelsPage>[0]) {
  act(() => root.render(<PanelsPage {...props} />));
}

function switchButton() {
  return container.querySelector<HTMLButtonElement>("button[role=\"switch\"]")!;
}

describe("panelsPage", () => {
  it("is off by default and shows no status rows until switched on", () => {
    const onToggle = vi.fn();
    render({ enabled: false, onToggle, setup: { status: null, busy: false, error: null, onRecheck: vi.fn(), onStartRuntimeSetup: vi.fn() } });
    expect(switchButton().getAttribute("aria-checked")).toBe("false");
    expect(container.textContent).not.toContain("Panels status");
    act(() => switchButton().click());
    expect(onToggle).toHaveBeenCalledWith(true);
  });

  it("names the runtime, the skill and the starter panels once on", () => {
    render({
      enabled: true,
      onToggle: vi.fn(),
      setup: {
        status: {
          enabled: true,
          runtime: { kind: "node", program: "/opt/homebrew/bin/node", version: "v26.3.0" },
          runtimeError: null,
          skillInstalled: true,
          panels: 2,
          defaultsInstalled: ["system-monitor", "token-usage"],
        },
        busy: false,
        error: null,
        onRecheck: vi.fn(),
        onStartRuntimeSetup: vi.fn(),
      },
    });
    const text = container.textContent ?? "";
    expect(text).toContain("Node.js v26.3.0");
    expect(text).toContain("/opt/homebrew/bin/node");
    expect(text).toContain("Installed: the agent can create and edit panels");
    expect(text).toContain("2 / 2 starter panels · 2 panels in total");
    // No install button: there is nothing to install.
    expect(text).not.toContain("Install in a new chat");
  });

  it("offers the setup conversation when no runtime is found", () => {
    const onStartRuntimeSetup = vi.fn();
    render({
      enabled: true,
      onToggle: vi.fn(),
      setup: {
        status: {
          enabled: true,
          runtime: null,
          runtimeError: null,
          skillInstalled: true,
          panels: 2,
          defaultsInstalled: ["system-monitor", "token-usage"],
        },
        busy: false,
        error: null,
        onRecheck: vi.fn(),
        onStartRuntimeSetup,
      },
    });
    expect(container.textContent).toContain("The helper that runs panels is not installed yet");
    const install = [...container.querySelectorAll("button")].find(button => button.textContent === "Install in a new chat");
    expect(install).toBeDefined();
    act(() => install!.click());
    expect(onStartRuntimeSetup).toHaveBeenCalledTimes(1);
  });

  it("reports a failed apply instead of pretending the switch worked", () => {
    render({
      enabled: true,
      onToggle: vi.fn(),
      setup: { status: null, busy: false, error: "disk is read-only", onRecheck: vi.fn(), onStartRuntimeSetup: vi.fn() },
    });
    expect(container.textContent).toContain("The panels setting did not take effect: disk is read-only");
  });
});
