// @vitest-environment jsdom
import type { ProvidersView } from "../../integrations/agent/providers";
import type { RemotePeer } from "./remotePeerClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, expect, it, vi } from "vitest";
import { RemoteProvidersPanel } from "./RemoteProvidersPanel";

/**
 * Another computer's providers and keys.
 *
 * What matters here is **where a write lands and what shape it has**: a key is a
 * credential, and a write that clears one by accident locks that machine out of
 * its models. The two dialogs are this app's own and are covered where they
 * live; the panel supplies the writes they call.
 *
 * Tested against the Tauri boundary rather than a stubbed helper, so the wire
 * shape below is the shape that actually leaves the app.
 */

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: invoke }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function hostView(overrides: Partial<ProvidersView> = {}): ProvidersView {
  return {
    builtin: [
      { baseUrl: "", hasApiKey: true, id: "future", modelCount: 5, name: "Future", requiresBaseUrl: false },
      { baseUrl: "", hasApiKey: true, id: "openai", modelCount: 4, name: "OpenAI", requiresBaseUrl: false },
      { baseUrl: "", hasApiKey: false, id: "deepseek", modelCount: 3, name: "DeepSeek", requiresBaseUrl: false },
    ],
    custom: [{
      api: "openai-completions",
      baseUrl: "https://example.test",
      hasApiKey: true,
      id: "mine",
      models: [{
        id: "m",
        name: "M",
        supportsImages: false,
        reasoning: true,
        contextWindow: 1,
        maxTokens: 1,
        inputCost: 0,
        outputCost: 0,
        cacheReadCost: 0,
        cacheWriteCost: 0,
      }],
      name: "Mine",
    }],
    ...overrides,
  };
}

function peer(overrides: Partial<RemotePeer> = {}): RemotePeer {
  return {
    agentAvailable: true,
    bridgeInstanceId: "b",
    connected: true,
    stopped: false,
    desktopId: "desktop_a",
    error: null,
    features: ["provider_management_v1"],
    icon: "laptop",
    name: "Studio iMac",
    pairId: "pair_1",
    ...overrides,
  };
}

/** The command that reached the backend, whichever helper sent it. */
function sent(type: string) {
  return invoke.mock.calls
    .map(([, args]) => args as { command?: Record<string, unknown> })
    .filter(args => args?.command?.type === type);
}

async function mount(props: { available?: boolean; peer?: RemotePeer } = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(
      <RemoteProvidersPanel
        available={props.available ?? true}
        peer={props.peer ?? peer()}
      />,
    );
  });
  await settle();
  return {
    container,
    button: (text: string) =>
      [...container.querySelectorAll("button")].find(node => node.textContent === text),
    text: () => container.textContent ?? "",
    unmount: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 8; i += 1)
      await Promise.resolve();
  });
}

async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(() => {
  document.body.innerHTML = "";
  invoke.mockReset();
  invoke.mockImplementation(async (_command, args) => {
    const type = (args as { command?: { type?: string } })?.command?.type;
    if (type === "list_providers")
      return hostView();
    if (type === "update_builtin_provider" || type === "upsert_custom_provider" || type === "delete_custom_provider")
      return hostView();
    return undefined;
  });
});

/** The host's own view, read from it rather than from this app's cache. */
it("reads that host's providers", async () => {
  const panel = await mount();

  expect(sent("list_providers")[0]).toEqual({
    desktopId: "desktop_a",
    command: { type: "list_providers" },
    lane: "list",
  });
  expect(panel.text()).not.toContain("Codex CLI");
  expect(panel.text()).toContain("Mine");
  expect(panel.text()).toContain("DeepSeek");
  await panel.unmount();
});

/**
 * The account provider is signed in on that computer, and the host refuses to
 * edit it — so it is shown rather than offered.
 */
it("shows the account provider without offering to edit it", async () => {
  const panel = await mount();

  expect(panel.text()).toContain("Signed in on that computer");
  // The row for it carries no action of its own, while another built-in that
  // holds a key does.
  const builtins = [...panel.container.querySelectorAll("h3")].find(node => node.textContent === "Built-in providers")!.closest("section")!;
  const futureRow = [...builtins.querySelectorAll("div")].find(row => row.textContent?.startsWith("Future") && !row.textContent.includes("OpenAI"))!;
  expect(futureRow.querySelector("button")).toBeNull();
  expect(panel.button("Change key")).toBeTruthy();
  await panel.unmount();
});

/** A built-in key write goes to that host, with the host's own field names. */
it("writes a built-in key to that host", async () => {
  const panel = await mount();
  await act(async () => panel.button("Configure")!.click());
  await settle();

  await type(panel.container.querySelector<HTMLInputElement>("input")!, "sk-123");
  await act(async () => panel.button("Save")!.click());
  await settle();

  expect(sent("update_builtin_provider")[0]).toEqual({
    desktopId: "desktop_a",
    command: {
      type: "update_builtin_provider",
      provider: { apiKey: "sk-123", baseUrl: undefined, id: "deepseek", updateApiKey: true },
    },
    lane: "list",
  });
  await panel.unmount();
});

/**
 * Clearing a key has to say so.
 *
 * The host reads an absent key as "leave it", so a clear that sent nothing would
 * silently keep the old key — while the page reported it cleared.
 */
it("clears a key explicitly rather than by omission", async () => {
  const panel = await mount();
  await act(async () => panel.button("Change key")!.click());
  await settle();

  await act(async () => panel.button("Clear key")!.click());
  await settle();

  expect(sent("update_builtin_provider")[0]!.command).toEqual({
    type: "update_builtin_provider",
    // `null` is "clear it"; the same write with the key absent would keep it.
    provider: { apiKey: null, baseUrl: undefined, id: "openai", updateApiKey: true },
  });
  await panel.unmount();
});

/** Adding a custom provider writes through the dialog's own shape. */
it("adds a custom provider on that host", async () => {
  const panel = await mount();
  await act(async () => panel.button("+ Add custom provider")!.click());
  await settle();

  const fields = [...panel.container.querySelectorAll<HTMLInputElement>("input")];
  await type(fields[0]!, "newone");
  await type(fields[1]!, "New One");
  await type(fields[2]!, "https://new.test");
  await act(async () => panel.button("Save")!.click());
  await settle();

  expect(sent("upsert_custom_provider")[0]!.command).toMatchObject({
    type: "upsert_custom_provider",
    provider: { id: "newone", name: "New One", baseUrl: "https://new.test", create: true },
  });
  await panel.unmount();
});

/** Editing an existing custom provider writes the same shape with `create: false`. */
it("edits an existing custom provider in place", async () => {
  const panel = await mount();
  await act(async () => panel.button("Edit")!.click());
  await settle();

  // The dialog opens on that provider, not on an empty form.
  const fields = [...panel.container.querySelectorAll<HTMLInputElement>("input")];
  expect(fields[0]!.value).toBe("mine");
  expect(fields[1]!.value).toBe("Mine");

  await type(fields[1]!, "Mine Renamed");
  await act(async () => panel.button("Save")!.click());
  await settle();

  const upsert = sent("upsert_custom_provider")[0]!.command as { provider: Record<string, unknown> };
  expect(upsert.provider).toMatchObject({ id: "mine", name: "Mine Renamed", create: false });
  await panel.unmount();
});

/**
 * Detection runs on the host, not here.
 *
 * The dialog's probe is the one thing that has to cross the connection: the
 * answer is about the request that host will send after a save, and the panel
 * supplies it through the dedicated probe command (which has the longer
 * deadline a probe needs).
 */
it("detects thinking levels on that host", async () => {
  invoke.mockImplementation(async (_command, args) => {
    const payload = args as { command?: { type?: string }; probe?: { level?: string } };
    if (payload.command?.type === "list_providers")
      return hostView();
    if (payload.probe)
      return { level: payload.probe.level || "default", ok: true };
    return undefined;
  });
  const panel = await mount();
  await act(async () => panel.button("Edit")!.click());
  await settle();

  await act(async () => panel.button("Detect")!.click());
  await settle();

  const probes = invoke.mock.calls
    .filter(([command]) => command === "remote_peer_probe_thinking_level")
    .map(([, args]) => (args as { probe: Record<string, unknown> }).probe);
  // The form's own values, addressed to that host; the calibration call comes
  // first and sends no thinking parameter at all.
  expect(probes[0]).toMatchObject({
    api: "openai-completions",
    baseUrl: "https://example.test",
    level: "default",
    modelId: "m",
    providerId: "mine",
  });
  expect(probes.length).toBeGreaterThan(1);
  await panel.unmount();
});

/**
 * The TLS switch crosses the connection in both directions: the host's stored
 * value fills the form, and the form's answer goes back on save.
 *
 * This is why the field is in the wire payload rather than only in this app's
 * settings: the endpoint belongs to the *other* computer, so that computer is
 * where the certificate is (not) verified, and a value that did not travel
 * would leave the phone or the paired desktop able to show a switch that does
 * nothing.
 */
it("carries the TLS decision to and from that host", async () => {
  const withInsecure = hostView({
    custom: [{
      api: "openai-completions",
      baseUrl: "https://gateway.internal/v1",
      hasApiKey: true,
      id: "gateway",
      models: [],
      name: "Gateway",
      skipTlsVerify: true,
    }],
  });
  invoke.mockImplementation(async (_command, args) => {
    const type = (args as { command?: { type?: string } })?.command?.type;
    if (type === "list_providers")
      return withInsecure;
    return withInsecure;
  });

  const panel = await mount();
  await act(async () => panel.button("Edit")!.click());
  await settle();

  // The host said the switch is on, so the form opens on it.
  const toggle = panel.container.querySelector<HTMLButtonElement>(
    "button[role=\"switch\"][aria-label=\"Skip TLS certificate verification\"]",
  )!;
  expect(toggle.getAttribute("aria-checked")).toBe("true");

  await act(async () => toggle.click());
  await act(async () => panel.button("Save")!.click());
  await settle();

  const upsert = sent("upsert_custom_provider")[0]!.command as { provider: Record<string, unknown> };
  expect(upsert.provider).toMatchObject({ id: "gateway", skipTlsVerify: false });
  await panel.unmount();
});

/** Closing the key dialog without saving writes nothing. */
it("writes nothing when the key dialog is dismissed", async () => {
  const panel = await mount();
  await act(async () => panel.button("Change key")!.click());
  await settle();

  await act(async () => panel.button("Cancel")!.click());
  await settle();

  expect(sent("update_builtin_provider")).toEqual([]);
  await panel.unmount();
});

/** Removing a custom provider asks first, then removes it there. */
it("removes a custom provider after confirming", async () => {
  const panel = await mount();
  await act(async () => panel.button("Remove")!.click());
  await settle();

  expect(panel.text()).toContain("Remove “Mine” from Studio iMac?");
  expect(panel.button("Remove?")!.closest("section")!.querySelector("h3")!.textContent).toBe("Custom providers");
  await act(async () => panel.button("Remove?")!.click());
  await settle();

  expect(sent("delete_custom_provider")[0]!.command).toEqual({
    type: "delete_custom_provider",
    providerId: "mine",
  });
  await panel.unmount();
});

/** Backing out of the confirmation writes nothing. */
it("writes nothing when a removal is cancelled", async () => {
  const panel = await mount();
  await act(async () => panel.button("Remove")!.click());
  await settle();

  await act(async () => panel.button("Cancel")!.click());
  await settle();

  expect(sent("delete_custom_provider")).toEqual([]);
  await panel.unmount();
});

/** A host the user is not connected to cannot be asked or told anything. */
it("closes every action while the host is unreachable", async () => {
  const panel = await mount({ available: false, peer: peer({ connected: false }) });

  for (const node of panel.container.querySelectorAll<HTMLButtonElement>("button"))
    expect(node.disabled).toBe(true);
  await panel.unmount();
});

/** A refused write is reported, and the page is not left looking as if it worked. */
it("surfaces a refused write", async () => {
  invoke.mockImplementation(async (_command, args) => {
    const type = (args as { command?: { type?: string } })?.command?.type;
    if (type === "list_providers")
      return hostView();
    throw new Error("invalid api key");
  });
  const panel = await mount();
  await act(async () => panel.button("Configure")!.click());
  await settle();

  await type(panel.container.querySelector<HTMLInputElement>("input")!, "bad");
  await act(async () => panel.button("Save")!.click());
  await settle();

  expect(panel.text()).toContain("invalid api key");
  expect(panel.container.querySelector("[role=\"status\"]")).toBeNull();
  await panel.unmount();
});

/** A failed read is a page-level error, not a silently empty list. */
it("reports a failed read", async () => {
  invoke.mockRejectedValue(new Error("peer_not_connected"));
  const panel = await mount();

  expect(panel.text()).toContain("peer_not_connected");
  await panel.unmount();
});

it.each([
  ["codex", "Codex CLI", "remote_peer_codex_adapter"],
  ["agy", "Antigravity CLI", "remote_agy_adapter"],
])("addresses the paired Agent for %s and refreshes only that host’s models", async (adapter, title, commandName) => {
  let enabled = false;
  invoke.mockImplementation(async (command, args) => {
    if (command === commandName) {
      if (args.action === "enable")
        enabled = true;
      return {
        enabled,
        state: enabled ? "ready" : "disabled",
        modelCount: 2,
        version: null,
        checkedAtMs: null,
        agyQuota: { state: "reported", limits: [{ group: "gemini", remainingFraction: 0.72 }] },
      };
    }
    return args.command.type === "list_models" ? { models: [] } : hostView();
  });
  const panel = await mount({ peer: peer({ features: ["provider_management_v1", `${adapter}_adapter_v1`] }) });
  expect(invoke).toHaveBeenCalledWith(commandName, { action: "status", desktopId: "desktop_a" });
  await act(async () => panel.container.querySelector<HTMLButtonElement>("[role=\"switch\"]")!.click());
  expect(invoke).toHaveBeenCalledWith(commandName, { action: "enable", desktopId: "desktop_a" });
  expect(sent("list_models")[0]).toMatchObject({ desktopId: "desktop_a" });
  expect(panel.text()).toContain(title);
  expect(panel.text()).toContain("Ready");
  expect(panel.text().includes("72% left")).toBe(adapter === "agy");
  expect(panel.button("Choose models")).toBeUndefined();
  expect(panel.text()).not.toContain("OpenCode CLI");
  await panel.unmount();
});

it("gates OpenCode independently and leaves individual switches to Models", async () => {
  invoke.mockImplementation(async (command, args) => {
    if (command === "remote_peer_opencode_adapter") {
      const models = [{ id: "opencode-go/foo", label: "Foo", enabled: false, free: false }];
      return { enabled: true, state: "ready", models, allModels: false, modelCount: 0 };
    }
    return args.command.type === "list_models" ? { models: [] } : hostView();
  });
  const panel = await mount({ peer: peer({ features: ["provider_management_v1", "opencode_adapter_v1"] }) });
  expect(panel.text()).not.toContain("Codex CLI");
  expect(panel.text()).toContain("OpenCode CLI");
  expect(panel.button("Choose models")).toBeUndefined();
  expect(panel.text()).not.toContain("Foo");
  expect(panel.button("Recheck")).toBeDefined();
  await panel.unmount();
});

it("guides AGY login on the paired desktop and never signs in locally", async () => {
  invoke.mockImplementation(async (command, args) => {
    if (command === "remote_agy_adapter")
      return { enabled: true, state: "login_required" };
    return args.command.type === "list_models" ? { models: [] } : hostView();
  });
  const panel = await mount({ peer: peer({ features: ["provider_management_v1", "agy_adapter_v1"] }) });
  expect(panel.text()).toContain("paired computer");
  expect(panel.text()).toContain("agy login");
  expect(panel.button("Sign in with Google")).toBeUndefined();
  await act(async () => panel.button("Recheck")!.click());
  expect(invoke).toHaveBeenCalledWith("remote_agy_adapter", { action: "recheck", desktopId: "desktop_a" });
  expect(invoke.mock.calls.some(([command]) => command === "sign_in_agy")).toBe(false);
  await panel.unmount();
});
