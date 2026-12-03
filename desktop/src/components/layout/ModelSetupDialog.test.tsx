// @vitest-environment jsdom
import type { AgentConnectionState } from "./hooks/useAgentConnection";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ModelSetupDialog } from "./ModelSetupDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const connected: AgentConnectionState = { readiness: "needs_login", status: "connected" };

let root: ReturnType<typeof createRoot>;
let container: HTMLDivElement;
let props: Parameters<typeof ModelSetupDialog>[0];

beforeEach(() => {
  props = {
    communityEdition: false,
    connection: connected,
    loggedIn: false,
    onClose: vi.fn(),
    onOpenModels: vi.fn(),
    onOpenProviders: vi.fn(),
    onRetry: vi.fn(),
    onSignIn: vi.fn(),
    open: true,
    reason: "needs_login",
  };
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function render(over: Partial<Parameters<typeof ModelSetupDialog>[0]> = {}) {
  act(() => root.render(<ModelSetupDialog {...props} {...over} />));
}

function buttons() {
  // The overlay renders its own full-bleed dismiss control; the dialog's actions
  // are the labelled ones.
  return [...container.querySelectorAll<HTMLButtonElement>("button")]
    .filter(candidate => (candidate.textContent ?? "").trim().length > 0);
}

function button(label: string) {
  return buttons().find(candidate => candidate.textContent?.trim() === label);
}

describe("modelSetupDialog", () => {
  it("recommends the account first and offers the user's own model second", async () => {
    // The reported state: signed out, nothing configured, so nothing is coming
    // and the reader needs a way forward. Signing in is the strong
    // recommendation — it is what unlocks the platform's own models.
    render();

    expect(container.textContent).toContain("Sign in, or configure your own model");
    expect(container.textContent).toContain("Your message is still in the box");
    const labels = buttons().map(candidate => candidate.textContent?.trim());
    expect(labels).toEqual([
      "Cancel",
      "Sign in to FutureOS (recommended)",
      "Configure your own model",
    ]);

    act(() => button("Sign in to FutureOS (recommended)")!.click());
    expect(props.onSignIn).toHaveBeenCalledTimes(1);
    act(() => button("Configure your own model")!.click());
    expect(props.onOpenProviders).toHaveBeenCalledTimes(1);
  });

  it("points at model settings when models exist but are all turned off", () => {
    render({ loggedIn: true, reason: "all_disabled", connection: { readiness: "all_disabled", status: "connected" } });

    expect(container.textContent).toContain("Every model is turned off");
    // Signed in: the account has nothing to answer here, so it is not offered.
    expect(buttons().map(candidate => candidate.textContent?.trim())).toEqual([
      "Cancel",
      "Model settings",
      "Configure your own model",
    ]);
    act(() => button("Model settings")!.click());
    expect(props.onOpenModels).toHaveBeenCalledTimes(1);
  });

  it("keeps the account reachable when the empty catalogue has another cause", () => {
    // A provider key exists but exposes no model: the fix is model settings, yet
    // a signed-out user must still be able to take the recommendation instead of
    // hunting for it.
    render({ loggedIn: false, reason: "no_models", connection: { readiness: "no_models", status: "connected" } });

    expect(buttons().map(candidate => candidate.textContent?.trim())).toEqual([
      "Cancel",
      "Model settings",
      "Configure your own model",
      "Sign in to FutureOS",
    ]);
    act(() => button("Sign in to FutureOS")!.click());
    expect(props.onSignIn).toHaveBeenCalledTimes(1);
  });

  it("offers a retry when the backend is unreachable, not a model to configure", () => {
    // error-path: nothing can be configured while the list cannot be read, so the
    // one action that can help is asking again.
    render({
      connection: { error: "Unable to connect to Future Agent", kind: "agent_unavailable", status: "disconnected" },
      reason: "no_models",
    });

    expect(container.textContent).toContain("Can't reach the backend");
    expect(container.textContent).toContain("Unable to connect to Future Agent");
    act(() => button("Retry")!.click());
    expect(props.onRetry).toHaveBeenCalledTimes(1);
    expect(props.onOpenProviders).not.toHaveBeenCalled();
  });

  it("leads with the user's own model in a community build", () => {
    // Community builds do not advertise account sign-in (`OnboardingGate`), so
    // the recommendation is theirs to make and no account row appears at all.
    render({ communityEdition: true });

    expect(container.textContent).toContain("Enter your model service's address and API key");
    expect(buttons().map(candidate => candidate.textContent?.trim())).toEqual([
      "Cancel",
      "Configure your own model",
      "Model settings",
    ]);
  });

  it("closes on cancel", () => {
    render();
    act(() => button("Cancel")!.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });
});
