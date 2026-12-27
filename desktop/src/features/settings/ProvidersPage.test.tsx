// @vitest-environment jsdom
import type { BuiltinProvider, CustomProvider, ProvidersView } from "../../integrations/agent/providers";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onFutureEvent } from "../../lib/futureEvents";
import { ProvidersPage } from "./ProvidersPage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  agyAdapter: vi.fn(),
  signInAgy: vi.fn(),
  signInCodex: vi.fn(),
  openExternalUrl: vi.fn(),
  copyText: vi.fn(),
  codexAdapter: vi.fn(),
  opencodeAdapter: vi.fn(),
  deleteCustomProvider: vi.fn(),
  listAgentProviders: vi.fn(),
  logoutFutureProvider: vi.fn(),
  peekAgentProviders: vi.fn(),
  probeThinkingLevel: vi.fn(),
  syncFutureModels: vi.fn(),
  updateBuiltinProvider: vi.fn(),
  upsertCustomProvider: vi.fn(),
}));

vi.mock("../../integrations/agent/providers", () => ({
  agyAdapter: mocks.agyAdapter,
  signInAgy: mocks.signInAgy,
  signInCodex: mocks.signInCodex,
  codexAdapter: mocks.codexAdapter,
  opencodeAdapter: mocks.opencodeAdapter,
  deleteCustomProvider: mocks.deleteCustomProvider,
  listAgentProviders: mocks.listAgentProviders,
  logoutFutureProvider: mocks.logoutFutureProvider,
  peekAgentProviders: mocks.peekAgentProviders,
  probeThinkingLevel: mocks.probeThinkingLevel,
  updateBuiltinProvider: mocks.updateBuiltinProvider,
  upsertCustomProvider: mocks.upsertCustomProvider,
}));

vi.mock("../../integrations/storage/files", () => ({ openExternalUrl: mocks.openExternalUrl }));
vi.mock("../../lib/clipboard", () => ({ copyText: mocks.copyText }));
vi.mock("../../integrations/agent/agentClient", () => ({ syncFutureModels: mocks.syncFutureModels }));

// The two dialogs are exercised by their own suites; here they are stubs that
// report the props the page handed them and let the test drive onSubmit with a
// known payload.
vi.mock("./BuiltinProviderKeyDialog", () => ({
  BuiltinProviderKeyDialog: (props: {
    onClose: () => void;
    onSubmit: (payload: { apiKey?: string | null; baseUrl?: string }) => Promise<void>;
    open: boolean;
    provider: BuiltinProvider | null;
  }) => (
    <div data-testid="key-dialog" data-open={String(props.open)} data-provider={props.provider?.id ?? ""}>
      <button
        data-testid="key-submit"
        onClick={() => void props.onSubmit({ apiKey: "sk-typed", baseUrl: "https://typed.example/v1" })}
      >
        key-submit
      </button>
      <button data-testid="key-clear" onClick={() => void props.onSubmit({ apiKey: null })}>key-clear</button>
      <button data-testid="key-close" onClick={props.onClose}>key-close</button>
    </div>
  ),
}));

vi.mock("./CustomProviderDialog", () => ({
  CustomProviderDialog: (props: {
    existing: { id: string }[];
    initial: CustomProvider | null;
    onClose: () => void;
    onSubmit: (input: unknown) => Promise<void>;
    open: boolean;
  }) => (
    <div
      data-testid="custom-dialog"
      data-existing={props.existing.map(item => item.id).join(",")}
      data-initial={props.initial?.id ?? "none"}
      data-open={String(props.open)}
    >
      <button
        data-testid="custom-submit"
        onClick={() => void props.onSubmit({ id: "newp", name: "New P", api: "openai", baseUrl: "https://x.test", models: [], create: true })}
      >
        custom-submit
      </button>
      <button data-testid="custom-close" onClick={props.onClose}>custom-close</button>
    </div>
  ),
}));

const FUTURE: BuiltinProvider = { id: "future", name: "FutureOS", baseUrl: "", hasApiKey: true, modelCount: 5, requiresBaseUrl: false };
const ANTHROPIC: BuiltinProvider = { id: "anthropic", name: "Anthropic", baseUrl: "", hasApiKey: false, modelCount: 3, requiresBaseUrl: false };
const AZURE: BuiltinProvider = {
  id: "azure-openai",
  name: "Azure OpenAI",
  baseUrl: "https://YOUR_RESOURCE.openai.azure.com",
  hasApiKey: true,
  modelCount: 2,
  requiresBaseUrl: true,
};

const CUSTOM: CustomProvider = {
  id: "dashscope-coding",
  name: "DashScope",
  api: "openai",
  baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
  hasApiKey: true,
  models: [
    { id: "qwen", name: "Qwen", supportsImages: false, reasoning: true, contextWindow: 128000, maxTokens: 8192, inputCost: 0, outputCost: 0, cacheReadCost: 0, cacheWriteCost: 0 },
  ],
};

const VIEW: ProvidersView = { builtin: [FUTURE, ANTHROPIC, AZURE], custom: [] };
const EMPTY: ProvidersView = { builtin: [], custom: [] };

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  for (const key of Object.keys(mocks) as (keyof typeof mocks)[]) mocks[key].mockReset();
  mocks.agyAdapter.mockResolvedValue({ state: "disabled", enabled: false });
  mocks.opencodeAdapter.mockResolvedValue({ state: "disabled", enabled: false });
  mocks.codexAdapter.mockResolvedValue({ state: "disabled", enabled: false });
  mocks.peekAgentProviders.mockReturnValue(VIEW);
  mocks.listAgentProviders.mockResolvedValue(VIEW);
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
});

function button(container: HTMLElement, text: string) {
  return [...container.querySelectorAll("button")].find(item => item.textContent === text);
}

function testId(container: HTMLElement, id: string) {
  return container.querySelector<HTMLElement>(`[data-testid=${id}]`)!;
}

interface PageProps {
  communityEdition?: boolean;
  futureSessionStatus?: "signed_out" | "authenticated" | "invalid" | "unavailable" | "checking";
  onOpenAccount?: () => void;
  onProvidersChanged?: () => void;
  onRefreshFutureAuth?: () => void;
  onStartCliSetup?: (adapter: "codex" | "opencode" | "agy") => void;
}

async function renderPage(props: PageProps = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  await act(async () => {
    root.render(
      <ProvidersPage
        futureSessionStatus={props.futureSessionStatus ?? "signed_out"}
        onOpenAccount={props.onOpenAccount}
        onProvidersChanged={props.onProvidersChanged}
        onRefreshFutureAuth={props.onRefreshFutureAuth ?? (() => {})}
        onStartCliSetup={props.onStartCliSetup}
        communityEdition={props.communityEdition}
      />,
    );
  });
  return container;
}

describe("providersPage loading and errors", () => {
  it("renders nothing while the very first load is still in flight", async () => {
    mocks.peekAgentProviders.mockReturnValue(null);
    mocks.listAgentProviders.mockReturnValue(new Promise(() => {}));
    const container = await renderPage();

    expect(container.textContent).toBe("");
  });

  it("keeps rendering the cached view when the refetch rejects, and shows the error", async () => {
    mocks.listAgentProviders.mockRejectedValue(new Error("agent offline"));
    const container = await renderPage();

    expect(container.textContent).toContain("agent offline");
    // The cached view is still on screen — a failed poll must not blank it.
    expect(container.textContent).toContain("FutureOS");
    expect(container.textContent).toContain("Anthropic");
  });

  it("stringifies a non-Error load rejection", async () => {
    mocks.listAgentProviders.mockRejectedValue("plain failure");
    const container = await renderPage();

    expect(container.textContent).toContain("plain failure");
  });
});

describe("providersPage built-in catalogue", () => {
  it("hides non-default providers behind a count and toggles them", async () => {
    const container = await renderPage();

    expect(container.textContent).toContain("FutureOS");
    expect(container.textContent).toContain("Anthropic");
    expect(container.textContent).not.toContain("Azure OpenAI");

    act(() => button(container, "More providers (1)")!.click());
    expect(container.textContent).toContain("Azure OpenAI");

    act(() => button(container, "Hide providers")!.click());
    expect(container.textContent).not.toContain("Azure OpenAI");
  });

  it("renders an empty catalogue with no expand affordance", async () => {
    mocks.peekAgentProviders.mockReturnValue(EMPTY);
    mocks.listAgentProviders.mockResolvedValue(EMPTY);
    const container = await renderPage();

    expect(button(container, "More providers (1)")).toBeUndefined();
    expect(container.textContent).toContain("No custom providers yet.");
  });

  it("shows each built-in provider's model count, singular and plural", async () => {
    const single: ProvidersView = {
      builtin: [{ ...ANTHROPIC, id: "deepseek", name: "DeepSeek", modelCount: 1 }],
      custom: [],
    };
    mocks.peekAgentProviders.mockReturnValue(single);
    mocks.listAgentProviders.mockResolvedValue(single);
    const container = await renderPage();

    expect(container.textContent).toContain("1 model");
    expect(container.textContent).not.toContain("1 models");
  });

  it("labels configured and unconfigured providers", async () => {
    const view: ProvidersView = {
      builtin: [
        { ...ANTHROPIC, hasApiKey: true },
        { ...ANTHROPIC, id: "deepseek", name: "DeepSeek", hasApiKey: false },
      ],
      custom: [],
    };
    mocks.peekAgentProviders.mockReturnValue(view);
    mocks.listAgentProviders.mockResolvedValue(view);
    const container = await renderPage();

    expect(container.textContent).toContain("Configured");
    expect(container.textContent).toContain("Not configured");
  });
});

describe("providersPage Future account row", () => {
  it.each([
    ["authenticated", "Signed in"],
    ["invalid", "Sign-in expired"],
    ["unavailable", "Account temporarily unavailable"],
    ["checking", "Checking sign-in…"],
    ["signed_out", "Not signed in"],
  ] as const)("labels the %s session as %s", async (status, label) => {
    const container = await renderPage({ futureSessionStatus: status });

    expect(container.textContent).toContain(label);
  });

  it("offers the account page instead of a second sign-in button for a signed-out account", async () => {
    const onOpenAccount = vi.fn();
    const container = await renderPage({ futureSessionStatus: "signed_out", onOpenAccount });
    expect(button(container, "Update model list")).toBeUndefined();

    act(() => button(container, "Sign in on the Account page")!.click());
    expect(onOpenAccount).toHaveBeenCalledTimes(1);
  });

  it("points an invalid session at the account page too, and never signs out from here", async () => {
    const onOpenAccount = vi.fn();
    const container = await renderPage({ futureSessionStatus: "invalid", onOpenAccount });

    expect(container.textContent).toContain("Sign-in expired");
    expect(button(container, "Sign in on the Account page")).toBeTruthy();
    expect(button(container, "Sign out")).toBeUndefined();
    expect(button(container, "Update model list")).toBeUndefined();
  });

  it("offers retry (not model sync) while the session check is unavailable", async () => {
    const onRefreshFutureAuth = vi.fn();
    const container = await renderPage({ futureSessionStatus: "unavailable", onRefreshFutureAuth });

    expect(button(container, "Update model list")).toBeUndefined();
    act(() => button(container, "Retry")!.click());
    expect(onRefreshFutureAuth).toHaveBeenCalledTimes(1);
  });

  it("disables model sync while the session is only being checked", async () => {
    const container = await renderPage({ futureSessionStatus: "checking" });

    const sync = button(container, "Update model list") as HTMLButtonElement;
    expect(sync.disabled).toBe(true);
  });
});

describe("providersPage model sync", () => {
  it("refreshes the catalogue, announces the sync and toasts the count", async () => {
    const onProvidersChanged = vi.fn();
    let resolveSync!: (value: { synced: boolean; modelCount: number }) => void;
    mocks.syncFutureModels.mockReturnValue(new Promise((resolve) => {
      resolveSync = resolve;
    }));
    const toasts: unknown[] = [];
    const syncs: unknown[] = [];
    const offToast = onFutureEvent("toast", detail => toasts.push(detail));
    const offSync = onFutureEvent("future-models-synced", () => syncs.push("synced"));

    try {
      const container = await renderPage({ futureSessionStatus: "authenticated", onProvidersChanged });
      const refreshed: ProvidersView = { builtin: [{ ...FUTURE, modelCount: 7 }], custom: [] };
      mocks.listAgentProviders.mockResolvedValue(refreshed);

      act(() => button(container, "Update model list")!.click());
      const busy = button(container, "Updating…") as HTMLButtonElement;
      expect(busy).toBeTruthy();
      expect(busy.disabled).toBe(true);

      await act(async () => {
        resolveSync({ synced: true, modelCount: 2 });
      });

      expect(mocks.listAgentProviders).toHaveBeenCalledTimes(2);
      expect(syncs).toEqual(["synced"]);
      expect(toasts).toEqual([{ message: "Updated 2 Future models.", tone: "info" }]);
      expect(onProvidersChanged).toHaveBeenCalledTimes(1);
      expect(container.textContent).toContain("7 models");
      expect(button(container, "Update model list")).toBeTruthy();
    }
    finally {
      offToast();
      offSync();
    }
  });

  it("treats a refused sync as an error and skips the catalogue refetch", async () => {
    mocks.syncFutureModels.mockResolvedValue({ synced: false, modelCount: 0 });
    const onProvidersChanged = vi.fn();
    const syncs: unknown[] = [];
    const offSync = onFutureEvent("future-models-synced", () => syncs.push("synced"));
    try {
      const container = await renderPage({ futureSessionStatus: "authenticated", onProvidersChanged });

      await act(async () => {
        button(container, "Update model list")!.click();
      });

      expect(container.textContent).toContain("Couldn't update the Future model list");
      expect(mocks.listAgentProviders).toHaveBeenCalledTimes(1);
      expect(syncs).toEqual([]);
      expect(onProvidersChanged).not.toHaveBeenCalled();
    }
    finally {
      offSync();
    }
  });

  it("reports a throwing sync and re-enables the button", async () => {
    mocks.syncFutureModels.mockRejectedValue(new Error("network down"));
    const container = await renderPage({ futureSessionStatus: "authenticated" });

    await act(async () => {
      button(container, "Update model list")!.click();
    });

    expect(container.textContent).toContain("network down");
    expect((button(container, "Update model list") as HTMLButtonElement).disabled).toBe(false);
  });
});

describe("providersPage account controls", () => {
  it("keeps only the model-list action on a signed-in account, leaving sign-out to the account page", async () => {
    const container = await renderPage({ futureSessionStatus: "authenticated" });

    expect(button(container, "Update model list")).toBeTruthy();
    // One credential, one pair of buttons: the account page owns signing in and
    // out, so this page never grows a second copy of them.
    expect(button(container, "Sign out")).toBeUndefined();
    expect(button(container, "Sign in on the Account page")).toBeUndefined();
  });

  it("shows retry instead of the model-list action while the account is unreachable", async () => {
    const onRefreshFutureAuth = vi.fn();
    const container = await renderPage({ futureSessionStatus: "unavailable", onRefreshFutureAuth });

    expect(button(container, "Update model list")).toBeUndefined();
    act(() => button(container, "Retry")!.click());
    expect(onRefreshFutureAuth).toHaveBeenCalledTimes(1);
  });
});

describe("providersPage custom providers", () => {
  it("opens the add dialog with every known id and applies the upserted view", async () => {
    const onProvidersChanged = vi.fn();
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.upsertCustomProvider.mockResolvedValue(withCustom);
    const container = await renderPage({ onProvidersChanged });

    expect(testId(container, "custom-dialog").dataset.open).toBe("false");
    expect(testId(container, "custom-dialog").dataset.initial).toBe("none");

    act(() => button(container, "+ Add custom provider")!.click());
    expect(testId(container, "custom-dialog").dataset.open).toBe("true");
    expect(testId(container, "custom-dialog").dataset.existing).toBe("future,anthropic,azure-openai");

    await act(async () => {
      testId(container, "custom-submit").click();
    });

    expect(mocks.upsertCustomProvider).toHaveBeenCalledWith({
      id: "newp",
      name: "New P",
      api: "openai",
      baseUrl: "https://x.test",
      models: [],
      create: true,
    });
    expect(onProvidersChanged).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("DashScope");
    expect(container.textContent).toContain("1 model");
  });

  it("closes the custom dialog without saving", async () => {
    const container = await renderPage();

    act(() => button(container, "+ Add custom provider")!.click());
    expect(testId(container, "custom-dialog").dataset.open).toBe("true");

    act(() => testId(container, "custom-close").click());
    expect(testId(container, "custom-dialog").dataset.open).toBe("false");
    expect(mocks.upsertCustomProvider).not.toHaveBeenCalled();
  });

  it("lists a custom provider's base URL and models count", async () => {
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.peekAgentProviders.mockReturnValue(withCustom);
    mocks.listAgentProviders.mockResolvedValue(withCustom);
    const container = await renderPage();

    expect(container.textContent).toContain("https://dashscope.aliyuncs.com/compatible-mode/v1");
    expect(container.textContent).not.toContain("No custom providers yet.");
  });

  it("opens the edit dialog with the row as initial value", async () => {
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.peekAgentProviders.mockReturnValue(withCustom);
    mocks.listAgentProviders.mockResolvedValue(withCustom);
    const container = await renderPage();

    act(() => button(container, "Edit")!.click());
    expect(testId(container, "custom-dialog").dataset.open).toBe("true");
    expect(testId(container, "custom-dialog").dataset.initial).toBe("dashscope-coding");
  });

  it("removes a custom provider only after confirmation", async () => {
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.peekAgentProviders.mockReturnValue(withCustom);
    mocks.listAgentProviders.mockResolvedValue(withCustom);
    mocks.deleteCustomProvider.mockResolvedValue(VIEW);
    const onProvidersChanged = vi.fn();
    const container = await renderPage({ onProvidersChanged });

    act(() => button(container, "Remove")!.click());
    expect(container.textContent).toContain("Remove?");
    expect(mocks.deleteCustomProvider).not.toHaveBeenCalled();

    await act(async () => {
      // The confirm row's button is the only "Remove" still rendered.
      button(container, "Remove")!.click();
    });

    expect(mocks.deleteCustomProvider).toHaveBeenCalledWith("dashscope-coding");
    expect(onProvidersChanged).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("No custom providers yet.");
  });

  it("cancels a pending delete without touching the provider", async () => {
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.peekAgentProviders.mockReturnValue(withCustom);
    mocks.listAgentProviders.mockResolvedValue(withCustom);
    const container = await renderPage();

    act(() => button(container, "Remove")!.click());
    expect(container.textContent).toContain("Remove?");

    act(() => button(container, "Cancel")!.click());
    expect(container.textContent).not.toContain("Remove?");
    expect(button(container, "Edit")).toBeTruthy();
    expect(mocks.deleteCustomProvider).not.toHaveBeenCalled();
  });

  it("keeps the confirmation row and reports a failed delete", async () => {
    const withCustom: ProvidersView = { builtin: VIEW.builtin, custom: [CUSTOM] };
    mocks.peekAgentProviders.mockReturnValue(withCustom);
    mocks.listAgentProviders.mockResolvedValue(withCustom);
    mocks.deleteCustomProvider.mockRejectedValue(new Error("provider in use"));
    const container = await renderPage();

    act(() => button(container, "Remove")!.click());
    await act(async () => {
      button(container, "Remove")!.click();
    });

    expect(container.textContent).toContain("provider in use");
    expect(container.textContent).toContain("Remove?");
    expect(container.textContent).toContain("DashScope");
  });
});

describe("providersPage built-in keys", () => {
  it("saves a typed key and reports it by provider name", async () => {
    mocks.updateBuiltinProvider.mockResolvedValue(VIEW);
    const onProvidersChanged = vi.fn();
    const container = await renderPage({ onProvidersChanged });

    act(() => button(container, "Configure")!.click());
    expect(testId(container, "key-dialog").dataset.provider).toBe("anthropic");

    await act(async () => {
      testId(container, "key-submit").click();
    });

    expect(mocks.updateBuiltinProvider).toHaveBeenCalledWith({
      apiKey: "sk-typed",
      baseUrl: "https://typed.example/v1",
      id: "anthropic",
      updateApiKey: true,
    });
    expect(onProvidersChanged).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("Saved the Anthropic key. It takes effect immediately.");
    expect(testId(container, "key-dialog").dataset.open).toBe("false");
  });

  it("clears a stored key and reports the clear", async () => {
    mocks.updateBuiltinProvider.mockResolvedValue(VIEW);
    const container = await renderPage();

    act(() => button(container, "Configure")!.click());
    await act(async () => {
      testId(container, "key-clear").click();
    });

    expect(mocks.updateBuiltinProvider).toHaveBeenCalledWith({
      apiKey: null,
      baseUrl: undefined,
      id: "anthropic",
      updateApiKey: true,
    });
    expect(container.textContent).toContain("Cleared the Anthropic key.");
  });

  it("closes the key dialog without saving", async () => {
    const container = await renderPage();

    act(() => button(container, "Configure")!.click());
    act(() => testId(container, "key-close").click());

    expect(testId(container, "key-dialog").dataset.open).toBe("false");
    expect(mocks.updateBuiltinProvider).not.toHaveBeenCalled();
  });

  it("uses the same key flow for Future in the community edition", async () => {
    mocks.updateBuiltinProvider.mockResolvedValue(VIEW);
    const container = await renderPage({ communityEdition: true, futureSessionStatus: "authenticated" });

    // No account controls in community edition.
    expect(button(container, "Update model list")).toBeUndefined();
    expect(button(container, "Sign out")).toBeUndefined();
    const configure = [...container.querySelectorAll("button")].filter(item => item.textContent === "Configure");
    expect(configure).toHaveLength(2); // future + anthropic

    act(() => configure[0]!.click());
    expect(testId(container, "key-dialog").dataset.provider).toBe("future");

    await act(async () => {
      testId(container, "key-submit").click();
    });
    expect(mocks.updateBuiltinProvider).toHaveBeenCalledWith(expect.objectContaining({ id: "future" }));
  });

  it("offers the base-URL flow for a placeholder provider", async () => {
    mocks.updateBuiltinProvider.mockResolvedValue(VIEW);
    const container = await renderPage();

    act(() => button(container, "More providers (1)")!.click());
    const configure = [...container.querySelectorAll("button")].filter(item => item.textContent === "Configure");
    expect(configure).toHaveLength(2);

    act(() => configure[1]!.click());
    expect(testId(container, "key-dialog").dataset.provider).toBe("azure-openai");
  });
});

describe("providersPage catalogue reloads", () => {
  it("refetches when the agent reports a provider change", async () => {
    const container = await renderPage();
    expect(mocks.listAgentProviders).toHaveBeenCalledTimes(1);

    const updated: ProvidersView = { builtin: [FUTURE], custom: [] };
    mocks.listAgentProviders.mockResolvedValue(updated);
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:providers-changed", { detail: { revision: 1, providerId: "future", operation: "update", authChanged: false, modelsChanged: true } }));
    });

    expect(mocks.listAgentProviders).toHaveBeenCalledTimes(2);
    expect(container.textContent).not.toContain("Anthropic");
  });
});

it("keeps an enabled but signed-out adapter switchable, rechecks and refreshes the model picker", async () => {
  let state = "disabled";
  mocks.codexAdapter.mockImplementation(async (action) => {
    if (action !== "status")
      state = action === "enable" ? "login_required" : action === "disable" ? "disabled" : "ready";
    return { enabled: state !== "disabled", state, modelCount: state === "ready" ? 2 : 0, version: "0.179.0", checkedAtMs: 1234567890 };
  });
  const changed = vi.fn();
  const container = await renderPage({ onProvidersChanged: changed });
  const toggle = container.querySelector<HTMLButtonElement>("[role=\"switch\"][aria-label=\"Codex CLI\"]")!;
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(button(container, "Recheck")).toBeUndefined();
  await act(async () => toggle.click());
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("codex login");
  await act(async () => button(container, "Recheck")!.click());
  await act(async () => container.querySelector<HTMLButtonElement>("[aria-label='About Codex CLI']")!.click());
  expect(document.body.textContent).toContain("0.179.0");
  expect(button(container, "Choose models")).toBeUndefined();
  await act(async () => toggle.click());
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  expect(changed).toHaveBeenCalledTimes(3);
});

it("explains Antigravity media input, tool approval and the separate title model, then enables only agy", async () => {
  const container = await renderPage();
  await act(async () => container.querySelector<HTMLButtonElement>("[aria-label='About Antigravity CLI']")!.click());
  expect(document.body.textContent).toContain("Install agy");
  expect(document.body.textContent).toContain("Verified Gemini models accept images, audio and MP4 video");
  expect(document.body.textContent).toContain("FutureOS controls tool approval");
  expect(document.body.textContent).toContain("Use AI Credits");
  expect(document.body.textContent).toContain("In ACP mode, the CLI may automatically send your input, including media, to a separate model to generate a title");
  expect(document.body.textContent).toContain("Estimates exclude these title requests");
  expect(document.body.textContent).toContain("time and model metadata");
  expect(document.body.textContent).toContain("may save conversation history on the host");
  mocks.agyAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  await act(async () => container.querySelector<HTMLButtonElement>("[role=switch][aria-label='Antigravity CLI']")!.click());
  expect(mocks.agyAdapter.mock.calls).toEqual([["status"], ["enable"], ["status"]]);
  expect(container.textContent).toContain("Sign in to Antigravity CLI");
  expect(mocks.signInAgy).not.toHaveBeenCalled();
  expect(button(container, "Sign in with Google")).toBeDefined();
  expect(mocks.codexAdapter.mock.calls).toEqual([["status"]]);
  expect(mocks.opencodeAdapter.mock.calls).toEqual([["status"]]);
});

it("keeps AGY usage out of the provider row while preserving recheck and login guidance", async () => {
  const ready = { enabled: true, state: "ready" };
  const limits = [{ group: "gemini-weekly", remainingFraction: 0.72, resetAtMs: Date.now() + 60_000 }];
  mocks.agyAdapter.mockResolvedValue({ ...ready, agyQuota: { state: "reported", limits } });
  const container = await renderPage();
  expect(container.textContent).toContain("Ready");
  expect(container.textContent).not.toMatch(/72%|Resets |Gemini weekly/);
  for (const state of ["api_key", "unavailable"]) {
    mocks.agyAdapter.mockResolvedValue({ ...ready, agyQuota: { state } });
    await act(async () => button(container, "Recheck")!.click());
    expect(container.textContent).not.toContain("Quota");
  }
  mocks.agyAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  await act(async () => button(container, "Recheck")!.click());
  expect(button(container, "Sign in with Google")).toBeDefined();
});

it("reports a rejected adapter read without leaking the host error or enabling a blind write", async () => {
  mocks.codexAdapter.mockRejectedValueOnce(new Error("host private details"));
  const container = await renderPage();
  expect(container.textContent).not.toContain("host private details");
  expect(container.querySelector<HTMLButtonElement>("[role=\"switch\"]")!.disabled).toBe(true);
  await act(async () => button(container, "Retry")!.click());
  expect(container.querySelector<HTMLButtonElement>("[role=\"switch\"]")!.disabled).toBe(false);
});

it("keeps model controls off Providers even when OpenCode has discovered models", async () => {
  const models = [
    { id: "opencode-go/bar-free", label: "Foo", enabled: false, free: true },
    { id: "opencode-go/bar", label: "Bar", enabled: true, free: false },
  ];
  mocks.opencodeAdapter.mockResolvedValue({ state: "ready", enabled: true, modelCount: 1, models, allModels: false });
  const container = await renderPage();
  expect(button(container, "Choose models")).toBeUndefined();
  expect(container.textContent).not.toContain("Foo");
  expect(container.querySelector("input[type=checkbox]")).toBeNull();
  expect(button(container, "Recheck")).toBeDefined();
});

it("offers a local browser action only on explicit click and refreshes after the native login check", async () => {
  mocks.agyAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  const changed = vi.fn();
  const container = await renderPage({ onProvidersChanged: changed });
  mocks.signInAgy.mockRejectedValueOnce(new Error("sensitive diagnostic"));
  await act(async () => button(container, "Sign in with Google")!.click());
  expect(container.textContent).toContain("Sign-in was not confirmed");
  expect(container.textContent).not.toContain("sensitive diagnostic");
  expect(changed).not.toHaveBeenCalled();
  await act(async () => button(container, "agy loginCopy command")!.click());
  expect(mocks.copyText).toHaveBeenCalledWith("agy login");
  let done!: (value: boolean) => void;
  mocks.signInAgy.mockReturnValueOnce(new Promise<boolean>((resolve) => {
    done = resolve;
  }));
  await act(async () => button(container, "Sign in with Google")!.click());
  expect(button(container, "Waiting for Google…")!.disabled).toBe(true);
  mocks.agyAdapter.mockResolvedValue({ enabled: true, state: "ready" });
  await act(async () => done(true));
  expect(mocks.agyAdapter.mock.calls).toEqual([["status"], ["status"]]);
  expect(changed).toHaveBeenCalledOnce();
  expect(container.textContent).not.toContain("agy login");
  expect(container.textContent).toContain("Ready");
});

it.each(["not_installed", "incompatible"])("links to the CLI installer for %s without launching login", async (state) => {
  mocks.agyAdapter.mockResolvedValue({ enabled: true, state });
  const container = await renderPage();
  expect(button(container, "Sign in with Google")).toBeUndefined();
  await act(async () => button(container, "Installation guide")!.click());
  expect(mocks.openExternalUrl).toHaveBeenCalledWith("https://antigravity.google/docs/install?tab=cli");
  expect(mocks.signInAgy).not.toHaveBeenCalled();
});

it("starts Codex login only on request, then refreshes the local model list", async () => {
  mocks.codexAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  const changed = vi.fn();
  const container = await renderPage({ onProvidersChanged: changed });
  expect(mocks.signInCodex).not.toHaveBeenCalled();
  mocks.signInCodex.mockResolvedValue(true);
  mocks.codexAdapter.mockResolvedValue({ enabled: true, state: "ready" });
  await act(async () => button(container, "Sign in to Codex")!.click());
  expect(mocks.signInCodex).toHaveBeenCalledOnce();
  expect(mocks.signInAgy).not.toHaveBeenCalled();
  expect(changed).toHaveBeenCalledOnce();
  expect(container.textContent).not.toContain("codex login");
});

it("guides OpenCode setup while signed out without invoking a different login", async () => {
  mocks.opencodeAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  const container = await renderPage();
  expect(container.textContent).toContain("Connect your account in OpenCode");
  await act(async () => button(container, "opencode auth login opencodeCopy command")!.click());
  expect(mocks.copyText).toHaveBeenCalledWith("opencode auth login opencode");
  expect(mocks.signInCodex).not.toHaveBeenCalled();
  expect(mocks.signInAgy).not.toHaveBeenCalled();
  mocks.opencodeAdapter.mockResolvedValue({ enabled: true, state: "ready" });
  await act(async () => button(container, "Recheck")!.click());
  expect(container.textContent).not.toContain("opencode auth login");
});

it.each([
  ["codex", ["not_installed", "login_required", "incompatible"]],
  ["opencode", ["not_installed", "login_required", "incompatible"]],
  ["agy", ["not_installed", "login_required", "incompatible"]],
] as const)("offers the assistant setup action for %s whenever setup is needed", async (adapter, states) => {
  for (const state of states) {
    mocks[`${adapter}Adapter`].mockReset();
    mocks[`${adapter}Adapter`].mockResolvedValue({ enabled: true, state });
    const onStartCliSetup = vi.fn();
    const container = await renderPage({ onStartCliSetup });
    const setup = button(container, "Install and sign in with the assistant");
    expect(setup, `${adapter}:${state}`).toBeDefined();
    act(() => setup!.click());
    expect(onStartCliSetup).toHaveBeenCalledWith(adapter);
    act(() => roots.pop()!.root.unmount());
    container.remove();
    mocks.codexAdapter.mockResolvedValue({ state: "disabled", enabled: false });
    mocks.opencodeAdapter.mockResolvedValue({ state: "disabled", enabled: false });
    mocks.agyAdapter.mockResolvedValue({ state: "disabled", enabled: false });
  }
});

it("shows only the assistant action on local CLI rows, without the manual sign-in or copy-command controls", async () => {
  for (const adapter of ["codex", "opencode", "agy"] as const) {
    mocks[`${adapter}Adapter`].mockReset();
    mocks[`${adapter}Adapter`].mockResolvedValue({ enabled: true, state: "login_required" });
    const onStartCliSetup = vi.fn();
    const container = await renderPage({ onStartCliSetup });
    const buttons = [...container.querySelectorAll("button")].map(item => item.textContent?.trim());
    expect(buttons).toContain("Install and sign in with the assistant");
    expect(buttons).not.toContain("Sign in with Google");
    expect(buttons).not.toContain("Sign in to Codex");
    expect(buttons).not.toContain("agy loginCopy command");
    expect(buttons).not.toContain("opencode auth login opencodeCopy command");
    expect(buttons).not.toContain("codex loginCopy command");
    expect(buttons).not.toContain("Installation guide");
    act(() => roots.pop()!.root.unmount());
    container.remove();
    mocks.codexAdapter.mockResolvedValue({ state: "disabled", enabled: false });
    mocks.opencodeAdapter.mockResolvedValue({ state: "disabled", enabled: false });
    mocks.agyAdapter.mockResolvedValue({ state: "disabled", enabled: false });
  }
});

it("hides the assistant setup action when no handler is supplied or the adapter is ready", async () => {
  mocks.opencodeAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  const withoutHandler = await renderPage();
  expect(button(withoutHandler, "Install and sign in with the assistant")).toBeUndefined();

  mocks.opencodeAdapter.mockResolvedValue({ enabled: true, state: "ready" });
  const onStartCliSetup = vi.fn();
  const ready = await renderPage({ onStartCliSetup });
  expect(button(ready, "Install and sign in with the assistant")).toBeUndefined();
});

it("keeps the paired-host row free of the local assistant action", async () => {
  mocks.codexAdapter.mockResolvedValue({ enabled: true, state: "login_required" });
  const container = await renderPage();
  // The local row still offers it when a handler exists; only its own local
  // copy is rendered here, so the paired host's button is covered by the
  // RemoteProvidersPanel suite.
  expect(button(container, "Install and sign in with the assistant")).toBeUndefined();
});
