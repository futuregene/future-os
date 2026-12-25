// @vitest-environment jsdom
import type { AgentModelOption } from "../../integrations/agent/agentClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsPage } from "./ModelsPage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({ listAgentProviders: vi.fn(), codexAdapter: vi.fn(), opencodeAdapter: vi.fn(), agyAdapter: vi.fn() }));

vi.mock("../../integrations/agent/providers", () => mocks);

// Opening this page is a "show me the catalogue" moment, so it asks the agent
// for a background refresh. Pinned here so the wiring cannot be dropped
// silently; the TTL behaviour itself is covered by modelCatalogRefresh.test.ts.
const refreshMocks = vi.hoisted(() => ({ requestModelCatalogRefresh: vi.fn() }));

vi.mock("../../integrations/agent/modelCatalogRefresh", () => ({
  requestModelCatalogRefresh: refreshMocks.requestModelCatalogRefresh,
}));

const invokeMocks = vi.hoisted(() => ({ invokeCommand: vi.fn() }));

vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: invokeMocks.invokeCommand }));

const PROVIDERS_VIEW = {
  builtin: [
    { id: "future", name: "FutureOS", baseUrl: "", hasApiKey: true, modelCount: 1, requiresBaseUrl: false },
    { id: "deepseek", name: "DeepSeek", baseUrl: "", hasApiKey: false, modelCount: 1, requiresBaseUrl: false },
  ],
  custom: [{ id: "dashscope-coding", name: "DashScope", api: "openai", baseUrl: "https://x", hasApiKey: true, models: [] }],
};

function model(overrides: Partial<AgentModelOption> & Pick<AgentModelOption, "id" | "provider">): AgentModelOption {
  return { label: overrides.id, ...overrides };
}

const MODELS: AgentModelOption[] = [
  model({
    id: "deepseek-chat",
    label: "DeepSeek Chat",
    provider: "deepseek",
    supportsImages: false,
    description: "中文定位",
    descriptionEn: "   ",
  }),
  model({
    id: "gpt-5",
    label: "GPT-5",
    provider: "future",
    supportsImages: true,
    description: "未来平台说明",
    descriptionEn: "Frontier model for hard problems",
  }),
  model({ id: "qwen-max", label: "qwen-max", provider: "dashscope-coding" }),
];

const TWO_MODEL_PROVIDER = [
  model({ id: "a", label: "A", provider: "vendor" }),
  model({ id: "b", label: "B", provider: "vendor" }),
];

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  mocks.codexAdapter.mockReset().mockResolvedValue({ enabled: false, state: "disabled" });
  mocks.opencodeAdapter.mockReset().mockResolvedValue({ enabled: false, state: "disabled" });
  mocks.agyAdapter.mockReset().mockResolvedValue({ enabled: false, state: "disabled" });
  mocks.listAgentProviders.mockReset();
  mocks.listAgentProviders.mockResolvedValue(PROVIDERS_VIEW);
  refreshMocks.requestModelCatalogRefresh.mockReset();
  invokeMocks.invokeCommand.mockReset();
  invokeMocks.invokeCommand.mockResolvedValue(undefined);
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
});

interface PageProps {
  enabledModels?: string[];
  hiddenModels?: string[];
  entitledModels?: string[];
  modelOptions?: AgentModelOption[];
  onChangeVisibility?: (next: { hiddenModels: string[]; enabledModels: string[] }) => void;
  onModelsChanged?: () => void;
}

/** Mount and wait for the provider-name lookup, so sections show display names. */
async function renderPage(props: PageProps = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  await act(async () => {
    root.render(
      <ModelsPage
        enabledModels={props.enabledModels ?? []}
        hiddenModels={props.hiddenModels ?? []}
        entitledModels={props.entitledModels}
        modelOptions={props.modelOptions ?? MODELS}
        onChangeVisibility={props.onChangeVisibility ?? (() => {})}
        onModelsChanged={props.onModelsChanged}
      />,
    );
  });
  return container;
}

function switches(container: HTMLElement) {
  return [...container.querySelectorAll<HTMLButtonElement>("[role=switch]")];
}

function sectionTitles(container: HTMLElement) {
  return [...container.querySelectorAll("h3 button[aria-expanded]")].map(node => node.getAttribute("aria-label"));
}

function type(container: HTMLElement, value: string) {
  const input = container.querySelector<HTMLInputElement>("input")!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

describe("host CLI models", () => {
  const rows = [
    { id: "opencode-go/bar-free", label: "Foo", free: true, supportsImages: true, supportsAudio: true, supportsVideo: true },
    { id: "opencode-go/bar", label: "Bar", free: false },
  ];

  it("replaces picker rows with the host catalogue and preserves an explicit selection across searches", async () => {
    let selection: string[] | undefined = [rows[1]!.id];
    mocks.opencodeAdapter.mockImplementation(async (action, ids) => {
      if (action === "all_models" || action === "set_models")
        selection = ids;
      return {
        enabled: true,
        state: "ready",
        allModels: !selection,
        models: rows.map(row => ({ ...row, enabled: selection?.includes(row.id) ?? true })),
      };
    });
    const onChangeVisibility = vi.fn();
    const onModelsChanged = vi.fn();
    const container = await renderPage({
      hiddenModels: ["opencode-cli/opencode-go/bar"],
      modelOptions: [model({ provider: "opencode-cli", id: "opencode-go/bar", label: "Bar" }), model({ provider: "codex-cli", id: "stale" })],
      onChangeVisibility,
      onModelsChanged,
    });
    const toggle = (label: string) => switches(container).find(node => node.getAttribute("aria-label") === label)!;
    const click = (label: string) => act(async () => toggle(label).click());
    expect(sectionTitles(container)).toEqual(["OpenCode CLI"]);
    expect(switches(container)).toHaveLength(3);
    expect(toggle("OpenCode CLI").getAttribute("aria-checked")).toBe("mixed");
    expect(toggle("Bar").getAttribute("aria-checked")).toBe("true");
    expect(toggle("Foo").getAttribute("aria-checked")).toBe("false");
    expect(container.textContent).toContain("Free");
    expect(container.textContent).toContain("opencode-go/bar-free · Text Image Audio Video");
    expect(container.querySelector("option[value='opencode-cli/opencode-go/bar-free']")).toBeNull();
    type(container, "bar-free");
    await click("OpenCode CLI");
    expect(mocks.opencodeAdapter).toHaveBeenCalledWith("set_models", [rows[0]!.id, rows[1]!.id]);
    expect(toggle("Foo").getAttribute("aria-checked")).toBe("true");
    type(container, "");
    await click("OpenCode CLI");
    expect(mocks.opencodeAdapter).toHaveBeenCalledWith("set_models", []);
    await click("OpenCode CLI");
    expect(mocks.opencodeAdapter).toHaveBeenCalledWith("all_models");
    expect(container.textContent).toContain("New models are enabled automatically");
    await click("Bar");
    expect(mocks.opencodeAdapter).toHaveBeenCalledWith("set_models", [rows[0]!.id]);
    expect(onModelsChanged).toHaveBeenCalledTimes(4);
    expect(onChangeVisibility).not.toHaveBeenCalled();
    expect(mocks.codexAdapter.mock.calls).toEqual([["status"]]);
  });

  it("keeps Antigravity selection independent when another adapter has the same model ID", async () => {
    mocks.agyAdapter.mockResolvedValue({ enabled: true, state: "ready", models: [
      { id: "shared", label: "Gemini", enabled: false, supportsImages: true, supportsAudio: true, supportsVideo: true },
      { id: "other", label: "Flash", enabled: true, supportsImages: true },
    ] });
    mocks.opencodeAdapter.mockResolvedValue({ enabled: true, state: "ready", models: [{ id: "shared", label: "Other", enabled: true }] });
    const onChangeVisibility = vi.fn();
    const container = await renderPage({ modelOptions: [model({ provider: "agy-cli", id: "other", supportsVideo: true })], onChangeVisibility });
    expect(sectionTitles(container)).toContain("Antigravity CLI");
    expect(switches(container)).toHaveLength(5);
    expect(container.querySelector("[title='Gemini']")?.nextElementSibling?.textContent).toBe("shared · Text Image Audio MP4 video");
    expect(container.querySelector("[title='Flash']")?.nextElementSibling?.textContent).toBe("other · Text Image");
    expect(container.querySelector("[title='Other']")?.nextElementSibling?.textContent).toBe("shared · Text");
    await act(async () => switches(container).find(node => node.getAttribute("aria-label") === "Gemini")!.click());
    expect(mocks.agyAdapter).toHaveBeenCalledWith("set_models", ["shared", "other"]);
    expect(mocks.opencodeAdapter.mock.calls).toEqual([["status"]]);
    expect(onChangeVisibility).not.toHaveBeenCalled();
  });

  it("can enable the last disabled model without opting into future models, and reconciles a failed write", async () => {
    mocks.codexAdapter.mockResolvedValue({ enabled: true, state: "ready", models: [{ id: "gpt", label: "GPT", enabled: false }] });
    mocks.opencodeAdapter.mockRejectedValueOnce(new Error("private details"));
    const container = await renderPage({ modelOptions: [] });
    expect(container.textContent).not.toContain("private details");
    expect(container.textContent).toContain("Could not read");
    expect(switches(container)).toHaveLength(2);
    mocks.codexAdapter.mockRejectedValueOnce(new Error("private details"));
    await act(async () => switches(container)[1]!.click());
    expect(mocks.codexAdapter.mock.calls).toEqual([["status"], ["set_models", ["gpt"]], ["status"]]);
    expect(container.textContent).toContain("Could not apply");
    expect(container.textContent).not.toContain("private details");
    expect(switches(container)[1]!.getAttribute("aria-checked")).toBe("false");
  });
});

describe("modelsPage default model", () => {
  it("shows the agent's effective default model as the one dropdown", async () => {
    const container = await renderPage({ modelOptions: TWO_MODEL_PROVIDER });
    const select = container.querySelector<HTMLSelectElement>("[data-testid='default-model-select']");

    expect(select?.value).toBe("vendor/a");
    expect(container.querySelector("select option[value='']")).toBeNull();
    expect(container.textContent).not.toContain("platform default");
  });

  it("writes the choice through the agent's set_default_model and refreshes the list", async () => {
    const onModelsChanged = vi.fn();
    const container = await renderPage({ modelOptions: TWO_MODEL_PROVIDER, onModelsChanged });
    const select = container.querySelector<HTMLSelectElement>("[data-testid='default-model-select']")!;

    await act(async () => {
      select.value = "vendor/b";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
    });

    expect(invokeMocks.invokeCommand).toHaveBeenCalledWith("set_default_model", { modelId: "vendor/b" });
    expect(onModelsChanged).toHaveBeenCalledTimes(1);
  });

  it("puts the selection back and shows the error when saving fails", async () => {
    invokeMocks.invokeCommand.mockRejectedValueOnce(new Error("agent offline"));
    const onModelsChanged = vi.fn();
    const container = await renderPage({ modelOptions: TWO_MODEL_PROVIDER, onModelsChanged });
    const select = container.querySelector<HTMLSelectElement>("[data-testid='default-model-select']")!;

    await act(async () => {
      select.value = "vendor/b";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
    });

    expect(select.value).toBe("vendor/a");
    expect(container.textContent).toContain("agent offline");
    expect(onModelsChanged).not.toHaveBeenCalled();
  });
});

describe("modelsPage layout", () => {
  it("switches on a model the account's plan pays for", async () => {
    // Not a recommended model (the fixture's GPT-5 is not), so without the plan
    // its switch reads off — the state that made a bought model look missing.
    const before = await renderPage();
    const off = switches(before).find(node => node.getAttribute("aria-label") === "GPT-5");
    expect(off?.getAttribute("aria-checked")).toBe("false");

    const after = await renderPage({ entitledModels: ["gpt-5"] });
    const on = switches(after).find(node => node.getAttribute("aria-label") === "GPT-5");
    expect(on?.getAttribute("aria-checked")).toBe("true");
  });

  it("asks for a background catalogue refresh when the page opens", async () => {
    await renderPage();

    expect(refreshMocks.requestModelCatalogRefresh).toHaveBeenCalledTimes(1);
  });

  it("explains what turning a model on does, above the list", async () => {
    const container = await renderPage();

    expect(container.textContent).toContain("Turn a model on and it appears in the picker");
    // The old sentence sent readers looking for a "recommended only" rule the
    // page no longer describes; the copy now says only what the switch does.
    expect(container.textContent).not.toContain("recommended models only");
  });

  it("groups models by provider display name", async () => {
    const container = await renderPage();

    expect(sectionTitles(container)).toEqual(["DashScope", "DeepSeek", "FutureOS"]);
  });

  it("falls back to the provider id when the agent does not name it", async () => {
    mocks.listAgentProviders.mockResolvedValue({ builtin: [], custom: [] });
    const container = await renderPage();

    expect(sectionTitles(container)).toEqual(["dashscope-coding", "deepseek", "future"]);
  });

  it("shows the curated description for the active language, falling back when it is blank", async () => {
    const container = await renderPage();

    // English UI: descriptionEn wins; a whitespace-only English blurb falls back
    // to the Chinese one instead of leaving the row blank.
    expect(container.textContent).toContain("中文定位");
    expect(container.textContent).toContain("Frontier model for hard problems");
  });

  it("renders the model id only when it differs from the label, plus the modality", async () => {
    const container = await renderPage();

    const rows = [...container.querySelectorAll("div")].map(node => node.textContent ?? "");
    // GPT-5: labelled "GPT-5" but keyed "gpt-5" ⇒ id shown before the modality.
    expect(rows.some(text => text.includes("gpt-5 · Text Image"))).toBe(true);
    expect(rows.some(text => text.includes("deepseek-chat · Text"))).toBe(true);
    // qwen-max's label equals its id, so only the modality remains.
    expect(rows.includes("Text")).toBe(true);
  });

  it("omits the description block entirely when neither variant is present", async () => {
    const container = await renderPage({ modelOptions: [model({ id: "bare", label: "Bare", provider: "vendor" })] });

    expect(container.textContent).toContain("Bare");
    expect(container.querySelector(".line-clamp-3")).toBeNull();
  });

  it("shows the empty state when the agent reports no models", async () => {
    const container = await renderPage({ modelOptions: [] });

    expect(container.textContent).toContain("No models loaded from the Agent");
    expect(sectionTitles(container)).toEqual([]);
  });

  it("restores collapsed groups after a search without changing model visibility", async () => {
    const container = await renderPage();
    const collapse = [...container.querySelectorAll("button")].find(node => node.textContent === "Collapse all")!;
    act(() => collapse.click());
    expect(switches(container)).toHaveLength(3);
    type(container, "gpt");
    expect(switches(container).some(node => node.ariaLabel === "GPT-5")).toBe(true);
    type(container, "");
    expect(switches(container)).toHaveLength(3);
    act(() => collapse.click());
    expect(switches(container).some(node => node.ariaLabel === "GPT-5")).toBe(true);
  });

  it("shows the no-match state when a search filters everything out", async () => {
    const container = await renderPage();

    type(container, "gpt");
    expect(sectionTitles(container)).toEqual(["FutureOS"]);

    type(container, "zzzz");
    expect(container.textContent).toContain("No matching models.");
    expect(sectionTitles(container)).toEqual([]);
  });

  it.each([
    ["gpt", ["FutureOS"]], // model id / label
    ["GPT-5", ["FutureOS"]], // case-insensitive label
    ["deepseek", ["DeepSeek"]], // provider id and display name
    ["dashscope", ["DashScope"]], // provider id of a custom provider
    ["  QWEN  ", ["DashScope"]], // trimmed needle, id match
    ["", ["DashScope", "DeepSeek", "FutureOS"]], // empty needle ⇒ everything
    ["   ", ["DashScope", "DeepSeek", "FutureOS"]], // blank needle is not a filter
  ] as const)("filters on %j across label/id/provider/display-name", async (needle, expected) => {
    const container = await renderPage();

    type(container, needle);

    expect(sectionTitles(container)).toEqual([...expected]);
  });

  it("does not search the localized description", async () => {
    const container = await renderPage();

    type(container, "中文");

    expect(container.textContent).toContain("No matching models.");
  });
});

describe("modelsPage visibility", () => {
  it("turns a recommended platform model off by recording it as hidden", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      modelOptions: [model({ id: "kimi-k3.1-pro", provider: "future", recommended: true })],
      onChangeVisibility,
    });
    const modelSwitch = switches(container)[1]!;

    expect(modelSwitch.getAttribute("aria-checked")).toBe("true");
    act(() => modelSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["future/kimi-k3.1-pro"],
      enabledModels: [],
    });
  });

  it("keeps a non-recommended platform model off until it is enabled", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      modelOptions: [model({ id: "qwen4-max", provider: "future" })],
      onChangeVisibility,
    });
    // Provider switch first, then the model.
    const modelSwitch = switches(container)[1]!;

    expect(modelSwitch.getAttribute("aria-checked")).toBe("false");
    act(() => modelSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: [],
      enabledModels: ["future/qwen4-max"],
    });
  });

  it("shows a platform model the user enabled earlier", async () => {
    const container = await renderPage({
      enabledModels: ["future/qwen4-max"],
      modelOptions: [model({ id: "qwen4-max", provider: "future" })],
    });

    expect(switches(container)[1]!.getAttribute("aria-checked")).toBe("true");
  });

  it("hides a user model by appending its provider/id key", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({ onChangeVisibility });
    // Switch order per section: the provider switch first, then its models, and
    // sections are sorted by display name (DashScope, DeepSeek, FutureOS).
    const modelSwitch = switches(container)[3]!;

    expect(modelSwitch.getAttribute("aria-label")).toBe("DeepSeek Chat");
    expect(modelSwitch.getAttribute("aria-checked")).toBe("true");
    act(() => modelSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["deepseek/deepseek-chat"],
      enabledModels: [],
    });
  });

  it("shows a hidden model again without touching the other keys", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      hiddenModels: ["deepseek/deepseek-chat", "future/gpt-5"],
      onChangeVisibility,
    });
    const modelSwitch = switches(container)[3]!;

    expect(modelSwitch.getAttribute("aria-checked")).toBe("false");
    act(() => modelSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["future/gpt-5"],
      enabledModels: [],
    });
  });

  it("drops the key from enabledModels when a model is turned off", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      enabledModels: ["future/qwen4-max"],
      modelOptions: [model({ id: "qwen4-max", provider: "future" })],
      onChangeVisibility,
    });

    act(() => switches(container)[1]!.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["future/qwen4-max"],
      enabledModels: [],
    });
  });

  it("uses the bare model id as the key when the model has no provider", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      modelOptions: [model({ id: "orphan", label: "Orphan", provider: "" })],
      onChangeVisibility,
    });

    act(() => switches(container)[1]!.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["orphan"],
      enabledModels: [],
    });
  });

  it("hides every model of a provider in one patch", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({ modelOptions: TWO_MODEL_PROVIDER, onChangeVisibility });
    const providerSwitch = switches(container)[0]!;

    expect(providerSwitch.getAttribute("aria-label")).toBe("vendor");
    expect(providerSwitch.getAttribute("aria-checked")).toBe("true");
    act(() => providerSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["vendor/a", "vendor/b"],
      enabledModels: [],
    });
  });

  it("appends only the provider's missing keys, leaving other providers alone", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      hiddenModels: ["other/x"],
      modelOptions: TWO_MODEL_PROVIDER,
      onChangeVisibility,
    });
    const providerSwitch = switches(container)[0]!;

    expect(providerSwitch.getAttribute("aria-checked")).toBe("true");
    act(() => providerSwitch.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["other/x", "vendor/a", "vendor/b"],
      enabledModels: [],
    });
  });

  it("shows every model of a provider in one patch, dropping only its keys", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      hiddenModels: ["vendor/a", "vendor/b", "other/x"],
      modelOptions: TWO_MODEL_PROVIDER,
      onChangeVisibility,
    });

    act(() => switches(container)[0]!.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["other/x"],
      enabledModels: [],
    });
  });

  // A partly hidden provider is neither on nor off. Reporting it as "off"
  // (checked={every(visible)}) told the user the whole group was unavailable;
  // a Terra visual rerun caught exactly that on a two-model provider with one
  // model hidden, so the third state is pinned here.
  it("reports a partly hidden provider as mixed, not off", async () => {
    const container = await renderPage({ hiddenModels: ["vendor/a"], modelOptions: TWO_MODEL_PROVIDER });
    const providerSwitch = switches(container)[0]!;

    expect(providerSwitch.getAttribute("aria-label")).toBe("vendor");
    expect(providerSwitch.getAttribute("aria-checked")).toBe("mixed");
  });

  it("turns a mixed provider fully on instead of flipping it to off", async () => {
    const onChangeVisibility = vi.fn();
    const container = await renderPage({
      hiddenModels: ["vendor/a"],
      modelOptions: TWO_MODEL_PROVIDER,
      onChangeVisibility,
    });

    act(() => switches(container)[0]!.click());

    expect(onChangeVisibility).toHaveBeenCalledExactlyOnceWith({ hiddenModels: [], enabledModels: [] });
  });

  it("stays true when every model of the provider is visible", async () => {
    const container = await renderPage({ modelOptions: TWO_MODEL_PROVIDER });

    expect(switches(container)[0]!.getAttribute("aria-checked")).toBe("true");
  });

  it("stays false when no model of the provider is visible", async () => {
    const container = await renderPage({ hiddenModels: ["vendor/a", "vendor/b"], modelOptions: TWO_MODEL_PROVIDER });

    expect(switches(container)[0]!.getAttribute("aria-checked")).toBe("false");
  });

  it("labels every switch with its model or provider name for assistive tech", async () => {
    const container = await renderPage();

    const labels = switches(container).map(item => item.getAttribute("aria-label"));
    expect(labels).toEqual(["DashScope", "qwen-max", "DeepSeek", "DeepSeek Chat", "FutureOS", "GPT-5"]);
  });

  it("survives a very large model list (50 providers × 4 models)", async () => {
    const big: AgentModelOption[] = [];
    for (let p = 0; p < 50; p++) {
      for (let m = 0; m < 4; m++)
        big.push(model({ id: `m${m}`, label: `Model ${m}`, provider: `p${p}` }));
    }
    const container = await renderPage({ modelOptions: big });

    expect(sectionTitles(container)).toHaveLength(50);
    expect(switches(container)).toHaveLength(50 + 200);
  });
});
