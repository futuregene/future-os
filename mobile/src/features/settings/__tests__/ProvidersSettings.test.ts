import * as Clipboard from "expo-clipboard";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Switch, Text, TextInput } from "react-native";
import { Button } from "../../../components/Button";
import { SettingsLink, SettingsSection, SettingsSwitch } from "../SettingsPrimitives";
import { SettingsScreen } from "../SettingsScreen";
import { ActionMenu } from "../../../components/ActionMenu";
import type { ProvidersView, RemoteModel } from "../../../remote/types";

let providers: ProvidersView;
const desktopSettings = {
  autoTitleFirstTurn: true,
  autoUpgradeSkills: true,
  autoConnectRemote: false,
  hiddenModels: [] as string[],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(yes => { resolve = yes; });
  return { promise, resolve };
}

const mockRemote = {
  credentials: { pairId: "pair", expectedDesktopId: "desktop" },
  desktops: [{ pairId: "pair", desktopId: "desktop", name: "Work computer" }],
  desktopOnline: true,
  // The control plane's own rule: a machine that is online but driven by another
  // device refuses reads, so a page gates on both.
  get desktopReadable() { return this.desktopOnline; },
  capabilities: new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]),
  desktopSettingsRevision: 0,
  skillsRevision: 0,
  approvalTier: "manual",
  sandboxAvailable: true,
  getDesktopSettings: jest.fn(async () => desktopSettings),
  updateDesktopSettings: jest.fn(async () => providers),
  setApprovalTier: jest.fn(async () => {}),
  listSettingsModels: jest.fn(async (): Promise<RemoteModel[]> => []),
  listInstalledSkills: jest.fn(async () => []),
  listAvailableSkills: jest.fn(async () => []),
  installSkill: jest.fn(async () => {}),
  uninstallSkill: jest.fn(async () => true),
  refreshModels: jest.fn(async () => {}),
  agyAdapter: jest.fn(async (_action: string, _modelIds?: string[]) => ({ enabled: false, state: "disabled", modelCount: 0 })),
  opencodeAdapter: jest.fn(async (_action: string, _modelIds?: string[]) => ({ enabled: false, state: "disabled", modelCount: 0 })),
  codexAdapter: jest.fn(async (_action: string) => ({ enabled: false, state: "disabled", modelCount: 0 })),
  listProviders: jest.fn(async () => providers),
  updateBuiltinProvider: jest.fn(async () => providers),
  upsertCustomProvider: jest.fn(async () => providers),
  deleteCustomProvider: jest.fn(async () => providers),
  probeThinkingLevel: jest.fn(async (
    probe: { api: string; apiKey?: string | null; baseUrl: string; level?: string; modelId: string; providerId?: string; skipTlsVerify?: boolean | null },
  ) => ({ level: probe.level || "default", ok: true, error: undefined as string | undefined })),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote }));
jest.mock("../../../i18n/LanguageSettings", () => ({ LanguageSettings: () => null }));
jest.mock("lucide-react-native", () => ({
  Check: "Check",
  Square: "Square",
  Archive: "Archive", Blocks: "Blocks", Boxes: "Boxes", CalendarClock: "CalendarClock", KeyRound: "KeyRound", MessageSquare: "MessageSquare", MessagesSquare: "MessagesSquare", Mountain: "Mountain", ShieldCheck: "ShieldCheck",
  ArrowLeft: "ArrowLeft",
  Monitor: "Monitor",
  ChevronRight: "ChevronRight",
  ChevronDown: "ChevronDown",
  Trash2: "Trash2",
  // ActionMenu (the API-type picker and the delete confirmation) needs these.
  Search: "Search",
  X: "X",
}));
jest.mock("react-native-safe-area-context", () => ({ SafeAreaView: "SafeAreaView", useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }) }));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) => {
      const value = options?.name ?? options?.percent ?? options?.time;
      return value ? `${key}: ${value}` : key;
    },
    i18n: { language: "en" },
  }),
}));

let tree: ReactTestRenderer;
const props = { onClose: jest.fn(), onCheckUpdate: jest.fn(), checkingUpdate: false };
/**
 * The provider pages are desktop-scoped: they are reached through a paired
 * desktop's own page, so the stack is opened for one here.
 */
const deviceProps = { ...props, deviceId: "desktop" };
const link = (label: string) => tree.root.findAllByType(SettingsLink).find(node => node.props.label === label)!;
const button = (label: string) => tree.root.findAllByType(Button).find(node => node.props.label === label)!;
const input = (label: string) => tree.root.findAllByType(TextInput).find(node => node.props.accessibilityLabel === label)!;
const pressable = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0]!;
/** The last custom-provider payload the page submitted. */
const lastUpsert = () => {
  const calls = mockRemote.upsertCustomProvider.mock.calls as unknown as [unknown][];
  return calls.at(-1)![0] as {
    models: { thinkingLevels?: string[]; reasoning?: boolean }[];
  };
};
/** One thinking-level toggle, by the wire value it toggles. */
const levelToggle = (level: string) => tree.root
  .findAll(node => node.props.accessibilityRole === "checkbox" && node.props.accessibilityLabel === level)[0];
const back = () => tree.root.findAll(node => node.props.accessibilityLabel === "common.back" && typeof node.props.onPress === "function")[0]!;
const section = (title: string) => tree.root.findAllByType(SettingsSection).find(node => node.props.title === title)!;
const sectionTitles = () => tree.root.findAllByType(SettingsSection).map(node => node.props.title);
/** Row names of the built-in section, in render order (descriptions are i18n keys). */
const builtinNames = () => section("desktopSettings.builtinProviders").findAllByType(Text)
  .map(node => node.props.children)
  .filter((text): text is string => typeof text === "string" && !text.startsWith("desktopSettings."));
const rendered = () => tree.root.findAllByType(Text).map(node => node.props.children);
const type = async (label: string, text: string) => act(async () => input(label).props.onChangeText(text));

async function openProviders() {
  await act(async () => link("desktopSettings.providers").props.onPress());
  await act(async () => { await Promise.resolve(); });
}

beforeEach(async () => {
  jest.clearAllMocks();
  mockRemote.desktopOnline = true;
  mockRemote.desktopSettingsRevision = 0;
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  providers = {
    builtin: [
      { id: "future", name: "Future", baseUrl: "https://future-os.cn/api/v1", hasApiKey: true, modelCount: 9, requiresBaseUrl: false },
      { id: "deepseek", name: "DeepSeek", baseUrl: "https://api.deepseek.com/v1", hasApiKey: true, modelCount: 3, requiresBaseUrl: false },
      { id: "azure", name: "Azure OpenAI", baseUrl: "https://YOUR_RESOURCE.openai.azure.com/openai", hasApiKey: false, modelCount: 1, requiresBaseUrl: true },
    ],
    custom: [{
      id: "acme",
      name: "Acme Gateway",
      api: "openai-completions",
      baseUrl: "https://gateway.acme.example.com/v1",
      hasApiKey: true,
      models: [{ id: "acme-large", name: "Acme Large", supportsImages: true, reasoning: true, thinkingLevels: ["off", "low", "high"], contextWindow: 128000, maxTokens: 16384, inputCost: 1.5, outputCost: 6, cacheReadCost: 0, cacheWriteCost: 0 }],
    }],
  };
  await act(async () => { tree = create(createElement(SettingsScreen, deviceProps)); });
});
afterEach(() => act(() => tree.unmount()));

test("lists the desktop's built-in and custom providers, with the account provider read-only", async () => {
  await openProviders();
  expect(mockRemote.listProviders).toHaveBeenCalledTimes(1);
  expect(mockRemote.agyAdapter).not.toHaveBeenCalled();
  expect(mockRemote.codexAdapter).not.toHaveBeenCalled();
  expect(mockRemote.opencodeAdapter).not.toHaveBeenCalled();
  expect(link("DeepSeek").props.description).toContain("desktopSettings.providerKeySet");
  expect(link("Acme Gateway").props.description).toContain("desktopSettings.providerKeySet");
  // The sign-in provider has no editor: it renders as a plain, unpressable row.
  expect(link("Future")).toBeUndefined();
  expect(rendered()).toContain("desktopSettings.providerManaged");
});

test("leads with custom providers, puts keyed built-ins first, and folds the tail", async () => {
  const provider = (id: string, name: string, hasApiKey: boolean) =>
    ({ id, name, baseUrl: `https://${id}.example.com/v1`, hasApiKey, modelCount: 2, requiresBaseUrl: false });
  providers = {
    // Catalog order deliberately unlike the expected render order.
    builtin: [
      provider("anthropic", "Anthropic", false),
      provider("deepseek", "DeepSeek", true),
      provider("google", "Google", false),
      provider("future", "Future", true),
      provider("kimi-coding", "Kimi", true),
      provider("moonshotai", "Moonshot", false),
      provider("openai", "OpenAI", false),
      provider("zhipuai", "Zhipu", false),
    ],
    custom: [{ id: "acme", name: "Acme Gateway", api: "openai-completions", baseUrl: "https://gateway.acme.example.com/v1", hasApiKey: true, models: [] }],
  };
  await openProviders();

  expect(sectionTitles()).toEqual(["desktopSettings.customProviders", "desktopSettings.builtinProviders"]);
  // Future first, then the keyed providers, then the rest in catalog order.
  expect(builtinNames()).toEqual(["Future", "DeepSeek", "Kimi", "Anthropic", "Google"]);
  expect(button("desktopSettings.showMoreBuiltin")).toBeDefined();

  await act(async () => button("desktopSettings.showMoreBuiltin").props.onPress());
  expect(builtinNames()).toEqual(["Future", "DeepSeek", "Kimi", "Anthropic", "Google", "Moonshot", "OpenAI", "Zhipu"]);
  expect(button("desktopSettings.showMoreBuiltin")).toBeUndefined();

  await act(async () => button("desktopSettings.hideMoreBuiltin").props.onPress());
  expect(builtinNames()).toEqual(["Future", "DeepSeek", "Kimi", "Anthropic", "Google"]);
});

test("a short built-in list has nothing to fold", async () => {
  await openProviders();
  expect(builtinNames()).toEqual(["Future", "DeepSeek", "Azure OpenAI"]);
  expect(button("desktopSettings.showMoreBuiltin")).toBeUndefined();
  expect(button("desktopSettings.hideMoreBuiltin")).toBeUndefined();
});

test("writes a built-in key atomically and returns to the list", async () => {
  await openProviders();
  await act(async () => link("DeepSeek").props.onPress());
  expect(input("desktopSettings.apiKey")).toBeDefined();
  await type("desktopSettings.apiKey", "  sk-live  ");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledWith({ id: "deepseek", apiKey: "sk-live", updateApiKey: true });
  // Back on the list, which re-read the desktop's view.
  expect(mockRemote.listProviders).toHaveBeenCalledTimes(2);
});

test("a second built-in key save cannot overlap the write already in flight", async () => {
  await openProviders();
  await act(async () => link("DeepSeek").props.onPress());
  await type("desktopSettings.apiKey", "sk-live");
  const write = deferred<ProvidersView>();
  mockRemote.updateBuiltinProvider.mockReturnValueOnce(write.promise);
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledTimes(1);
  // The button is disabled while busy, but a tap already in the pipe must not
  // start a second write of the same key while the first is unresolved.
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledTimes(1);
  await act(async () => { write.resolve(providers); await Promise.resolve(); });
  // The page only pops once the write lands.
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledTimes(1);
});

test("a refused key write shows the desktop's own reason and does not pop the page", async () => {
  await openProviders();
  await act(async () => link("DeepSeek").props.onPress());
  // A non-Error rejection still has to reach the user as text: the desktop can
  // reject with a bare string.
  mockRemote.updateBuiltinProvider.mockRejectedValueOnce("catalog rejected the key");
  await type("desktopSettings.apiKey", "sk-bad");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("catalog rejected the key");
  // A failed write must not report success, so the page stays put: the key
  // field is still the visible surface rather than the provider list.
  expect(input("desktopSettings.apiKey")).toBeDefined();
  expect(link("DeepSeek")).toBeUndefined();
  // A second attempt is allowed once the failure has been reported.
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledTimes(2);
});

test("a failed provider read offers a retry that re-reads the desktop", async () => {
  mockRemote.listProviders.mockRejectedValueOnce(new Error("offline"));
  await openProviders();
  expect(rendered()).toContain("desktopSettings.loadFailed");
  mockRemote.listProviders.mockClear();
  await act(async () => { button("common.retry").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.listProviders).toHaveBeenCalledTimes(1);
  expect(rendered()).not.toContain("desktopSettings.loadFailed");
  expect(link("DeepSeek")).toBeDefined();
});

test("clears a stored key and refuses an empty key where one is required", async () => {
  await openProviders();
  await act(async () => link("DeepSeek").props.onPress());
  await act(async () => { button("desktopSettings.clearApiKey").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledWith({ id: "deepseek", apiKey: null, updateApiKey: true });

  await act(async () => link("DeepSeek").props.onPress());
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.apiKeyRequired");
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledTimes(1);
});

test("a placeholder provider requires its Base URL and keeps an untouched key", async () => {
  await openProviders();
  await act(async () => link("Azure OpenAI").props.onPress());
  expect(input("desktopSettings.baseUrl").props.value).toBe("");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.baseUrlRequired");

  await type("desktopSettings.baseUrl", "https://acme.openai.azure.com/openai");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.updateBuiltinProvider).toHaveBeenCalledWith({
    id: "azure",
    baseUrl: "https://acme.openai.azure.com/openai",
    updateApiKey: false,
  });
});

test("adds a custom provider with models and prices", async () => {
  await openProviders();
  await act(async () => button("desktopSettings.addProvider").props.onPress());
  await type("desktopSettings.providerId", "Acme!");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.providerIdPattern");
  expect(mockRemote.upsertCustomProvider).not.toHaveBeenCalled();

  await type("desktopSettings.providerId", "newco");
  await type("desktopSettings.providerName", "New Co");
  await type("desktopSettings.baseUrl", "https://api.newco.example.com/v1");
  await type("desktopSettings.apiKey", "sk-new");
  await act(async () => pressable("desktopSettings.addModel").props.onPress());
  await type("desktopSettings.modelId", "newco-large");
  await type("desktopSettings.modelPriceInput", "2");
  await type("desktopSettings.modelPriceOutput", "8");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });

  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledWith(expect.objectContaining({
    id: "newco",
    name: "New Co",
    api: "openai-completions",
    baseUrl: "https://api.newco.example.com/v1",
    apiKey: "sk-new",
    create: true,
    models: [expect.objectContaining({
      id: "newco-large",
      contextWindow: 128000,
      maxTokens: 16384,
      inputCost: 2,
      outputCost: 8,
      cacheReadCost: 0,
      // A new model starts on the levels the desktop's own form seeds, with the
      // implicit "default" always available on top.
      thinkingLevels: ["off", "low", "medium", "high"],
      reasoning: true,
    })],
  }));
});

test("editing keeps the provider id locked and deleting needs confirmation", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  expect(input("desktopSettings.providerId").props.editable).toBe(false);
  expect(input("desktopSettings.providerId").props.value).toBe("acme");
  expect(input("desktopSettings.apiKey").props.value).toBe("");

  await act(async () => button("desktopSettings.deleteProvider").props.onPress());
  expect(mockRemote.deleteCustomProvider).not.toHaveBeenCalled();
  await act(async () => { button("desktopSettings.deleteProvider").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.deleteCustomProvider).toHaveBeenCalledWith("acme");
  expect(mockRemote.listProviders).toHaveBeenCalledTimes(2);
});

test("editing a model rejects limits and prices the desktop would refuse", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
  await type("desktopSettings.modelMaxTokens", "200000");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelMaxTokensExceedsContext");

  await type("desktopSettings.modelMaxTokens", "4096");
  await type("desktopSettings.modelPriceInput", "-1");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelPriceInvalid");
  expect(mockRemote.upsertCustomProvider).not.toHaveBeenCalled();
});

test("the new-provider form refuses each shape the desktop would reject", async () => {
  await openProviders();
  await act(async () => button("desktopSettings.addProvider").props.onPress());
  // No id at all, then an id outside the desktop's 2..40 character window.
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.providerIdRequired");
  await type("desktopSettings.providerId", "a");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.providerIdLength");
  // A syntactically valid id with an address the desktop cannot parse.
  await type("desktopSettings.providerId", "newco");
  await type("desktopSettings.baseUrl", "not-a-url");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.baseUrlInvalid");
  expect(mockRemote.upsertCustomProvider).not.toHaveBeenCalled();
  // A model with no id, then two models sharing one id.
  await type("desktopSettings.baseUrl", "https://api.newco.example.com/v1");
  await act(async () => pressable("desktopSettings.addModel").props.onPress());
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelIdRequired");
  await type("desktopSettings.modelId", "shared");
  await act(async () => pressable("desktopSettings.addModel").props.onPress());
  await type("desktopSettings.modelId", "shared");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelIdDuplicate");
  // Give the second model a distinct id but limits the desktop would refuse.
  await type("desktopSettings.modelId", "other");
  await type("desktopSettings.modelContextWindow", "0");
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelLimitsInvalid");
  expect(mockRemote.upsertCustomProvider).not.toHaveBeenCalled();
});

test("the model editor writes every field and can drop a model again", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  // The stored provider's model starts collapsed; opening it is what makes the
  // fields reachable at all.
  expect(input("desktopSettings.modelName")).toBeUndefined();
  await act(async () => pressable("Acme Large").props.onPress());
  await type("desktopSettings.modelName", "Acme Large v2");
  await type("desktopSettings.modelContextWindow", "200000");
  await type("desktopSettings.modelMaxTokens", "8192");
  const capability = (label: string) =>
    tree.root.findAll(node => node.props.label === label && typeof node.props.onChange === "function")[0]!;
  await act(async () => capability("desktopSettings.modelSupportsImages").props.onChange(true));
  // The single "thinking" switch is gone: the host declares the exact levels a
  // model accepts, so they are a multi-select of wire values.
  expect(tree.root.findAll(node => node.props.label === "desktopSettings.modelReasoning")).toHaveLength(0);
  await act(async () => levelToggle("high")!.props.onPress());
  await act(async () => levelToggle("max")!.props.onPress());
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledWith(expect.objectContaining({
    id: "acme",
    create: false,
    models: [expect.objectContaining({
      id: "acme-large",
      name: "Acme Large v2",
      contextWindow: 200000,
      maxTokens: 8192,
      supportsImages: true,
      // Round-tripped even though the phone has no switch for it any more.
      reasoning: true,
      thinkingLevels: ["off", "low", "max"],
    })],
  }));
});

test("the TLS switch reads the desktop's stored value and writes it back", async () => {
  // A self-hosted gateway on a self-signed certificate: the decision lives on
  // the paired desktop, which is where the request is made.
  providers = {
    ...providers,
    custom: [{ ...providers.custom[0]!, skipTlsVerify: true }],
  };
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());

  const toggle = () => tree.root.findAll(
    node => node.props.label === "desktopSettings.skipTlsVerify" && typeof node.props.onChange === "function",
  )[0]!;
  // The host's answer fills the form, so the phone cannot show one thing and
  // save another.
  expect(toggle().props.value).toBe(true);
  // The consequence is on screen next to it, not only in the docs.
  expect(rendered()).toContain("desktopSettings.skipTlsVerifyHint");

  await act(async () => toggle().props.onChange(false));
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });

  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledWith(expect.objectContaining({
    id: "acme",
    skipTlsVerify: false,
  }));
});

test("a desktop that predates the field is shown as verifying", async () => {
  // `undefined`, not `false`: an older desktop simply never sends it, and the
  // safe reading of "nothing said" is that verification is on.
  providers = {
    ...providers,
    custom: [{ ...providers.custom[0]!, skipTlsVerify: undefined }],
  };
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());

  const toggle = tree.root.findAll(
    node => node.props.label === "desktopSettings.skipTlsVerify" && typeof node.props.onChange === "function",
  )[0]!;
  expect(toggle.props.value).toBe(false);
});

test("a new provider sends the switch state even when it is off", async () => {
  await openProviders();
  await act(async () => button("desktopSettings.addProvider").props.onPress());
  await type("desktopSettings.providerId", "newco");
  await type("desktopSettings.baseUrl", "https://api.newco.example.com/v1");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });

  // Stated, never omitted: an absent value means "keep whatever is stored",
  // which for a provider being created is not what the switch showed.
  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledWith(expect.objectContaining({
    id: "newco",
    skipTlsVerify: false,
  }));
});

test("detection runs with the TLS decision the save will use", async () => {
  providers = {
    ...providers,
    custom: [{ ...providers.custom[0]!, skipTlsVerify: true }],
  };
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
  await act(async () => {
    pressable("desktopSettings.probeThinkingLevels").props.onPress();
    await Promise.resolve();
  });

  const probes = mockRemote.probeThinkingLevel.mock.calls as unknown as [{ skipTlsVerify?: boolean }][];
  expect(probes.length).toBeGreaterThan(0);
  // Without this the probe would verify a certificate the save will skip, and a
  // self-signed endpoint would be reported as a bad key.
  for (const [probe] of probes)
    expect(probe.skipTlsVerify).toBe(true);
});

test("adding a model then removing it leaves the provider as it was", async () => {  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("desktopSettings.addModel").props.onPress());
  await type("desktopSettings.modelId", "scratch");
  expect(pressable("scratch")).toBeDefined();
  await type("desktopSettings.modelContextWindow", "8192");
  await type("desktopSettings.modelMaxTokens", "8192");
  await act(async () => button("desktopSettings.removeModel").props.onPress());
  expect(pressable("scratch")).toBeUndefined();
  // With the scratch model gone the stored one is all that is submitted, so an
  // abandoned draft cannot leak into the saved provider.
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledWith(expect.objectContaining({
    models: [expect.objectContaining({ id: "acme-large" })],
  }));
});

test("a model's thinking levels are a multi-select and default stays implicit", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());

  // Every offered wire value is a toggle; "default" is always accepted, so it is
  // not one — the list only carries the extras.
  expect(levelToggle("default")).toBeUndefined();
  for (const level of ["off", "minimal", "low", "medium", "high", "xhigh", "max"])
    expect(levelToggle(level)).toBeDefined();
  expect(levelToggle("off")!.props.accessibilityState.checked).toBe(true);
  expect(levelToggle("medium")!.props.accessibilityState.checked).toBe(false);

  // Clearing every level leaves the host with "default" alone, which is a
  // legitimate choice (an empty list = implicit default only).
  for (const level of ["off", "low", "high"])
    await act(async () => levelToggle(level)!.props.onPress());
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  const payload = lastUpsert();
  expect(payload.models[0]!.thinkingLevels).toEqual([]);
});

/** Let an async detection run (one round trip per level) finish. */
const flushProbes = async () => {
  for (let i = 0; i < 12; i++)
    await act(async () => { await Promise.resolve(); });
};

test("detecting thinking levels keeps only the levels the host accepts", async () => {
  const accepted = new Set(["default", "low", "high"]);
  mockRemote.probeThinkingLevel.mockImplementation(async probe => ({
    level: probe.level || "default",
    ok: accepted.has(probe.level || "default"),
    error: undefined as string | undefined,
  }));
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
  await act(async () => button("desktopSettings.probeThinkingLevels").props.onPress());
  await flushProbes();

  const probes = (mockRemote.probeThinkingLevel.mock.calls as unknown as [Record<string, unknown>][])
    .map(([probe]) => probe);
  // The calibration call comes first and sends no thinking parameter, against
  // the form's own values: nothing is saved before a probe.
  expect(probes[0]).toEqual({
    api: "openai-completions",
    apiKey: null,
    baseUrl: "https://gateway.acme.example.com/v1",
    level: "default",
    modelId: "acme-large",
    providerId: "acme",
    skipTlsVerify: false,
  });
  // Then every offered wire value exactly once.
  expect(probes).toHaveLength(8);
  expect(probes.slice(1).map(probe => probe.level))
    .toEqual(["off", "minimal", "low", "medium", "high", "xhigh", "max"]);

  // The accepted levels replaced the row's selection.
  expect(levelToggle("low")!.props.accessibilityState.checked).toBe(true);
  expect(levelToggle("off")!.props.accessibilityState.checked).toBe(false);
  expect(levelToggle("minimal")!.props.accessibilityState.checked).toBe(false);
  expect(rendered()).toContain("desktopSettings.probeAccepted");
});

test("a refused calibration stops the detection and keeps the selection", async () => {
  mockRemote.probeThinkingLevel.mockResolvedValue({
    level: "default",
    ok: false,
    error: "invalid api key",
  });
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
  await act(async () => button("desktopSettings.probeThinkingLevels").props.onPress());
  await flushProbes();

  // One call only: without a working calibration no level verdict would mean
  // anything, so the levels are left as they were and the reason is shown.
  expect(mockRemote.probeThinkingLevel).toHaveBeenCalledTimes(1);
  expect(levelToggle("off")!.props.accessibilityState.checked).toBe(true);
  expect(rendered()).toContain("desktopSettings.probeCalibrationFailed");
});

test("a stored level this build has no label for round-trips", async () => {
  // `thinkingLevels` is an open vocabulary: a token hand-written into
  // `models.json` must survive a phone edit, not be silently dropped.
  providers.custom[0]!.models[0]!.thinkingLevels = ["off", "turbo"];
  mockRemote.listProviders.mockResolvedValueOnce(providers);
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
  expect(levelToggle("turbo")!.props.accessibilityState.checked).toBe(true);
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  const payload = lastUpsert();
  expect(payload.models[0]!.thinkingLevels).toEqual(["off", "turbo"]);
});

test("the API-type menu writes the chosen protocol and closes", async () => {
  await openProviders();
  await act(async () => button("desktopSettings.addProvider").props.onPress());
  await act(async () => pressable("desktopSettings.apiType").props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  expect(menu.props.visible).toBe(true);
  const chosen = menu.props.actions[1].label as string;
  await act(async () => menu.props.actions[1].onPress());
  await act(async () => menu.props.onClose());
  expect(tree.root.findByType(ActionMenu).props.visible).toBe(false);
  // The row now shows the chosen protocol, so the menu wrote through to state.
  const row = tree.root.findAll(node =>
    node.props.accessibilityLabel === "desktopSettings.apiType"
    && node.props.accessibilityRole === "button")[0]!;
  expect(row.findAllByType(Text).map(node => node.props.children)).toContain(chosen);
});

test("deleting a provider is a two-step action that can be backed out of", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => button("desktopSettings.deleteProvider").props.onPress());
  expect(rendered()).toContain("desktopSettings.deleteProviderConfirm: Acme Gateway");
  await act(async () => button("chat.cancel").props.onPress());
  expect(mockRemote.deleteCustomProvider).not.toHaveBeenCalled();
  // Backing out arms nothing: the next tap only re-opens the confirmation.
  await act(async () => button("desktopSettings.deleteProvider").props.onPress());
  expect(rendered()).toContain("desktopSettings.deleteProviderConfirm: Acme Gateway");
  expect(mockRemote.deleteCustomProvider).not.toHaveBeenCalled();
  await act(async () => { button("desktopSettings.deleteProvider").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.deleteCustomProvider).toHaveBeenCalledWith("acme");
});

test("a second delete cannot overlap the removal already in flight", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  const removal = deferred<ProvidersView>();
  mockRemote.deleteCustomProvider.mockReturnValueOnce(removal.promise);
  await act(async () => button("desktopSettings.deleteProvider").props.onPress());
  await act(async () => { button("desktopSettings.deleteProvider").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.deleteCustomProvider).toHaveBeenCalledTimes(1);
  // A tap that still reaches the confirm action while the removal is unresolved
  // must not ask the desktop to delete the same provider twice.
  await act(async () => { button("desktopSettings.deleteProvider").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.deleteCustomProvider).toHaveBeenCalledTimes(1);
  await act(async () => { removal.resolve(providers); await Promise.resolve(); });
});

test("a refused save or delete shows the desktop's own reason and stays on the page", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  mockRemote.upsertCustomProvider.mockRejectedValueOnce("catalog says no");
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("catalog says no");
  // A refused save must not pop the page: its own fields are still on screen,
  // and the provider list (the level underneath) is not.
  expect(input("desktopSettings.providerId")).toBeDefined();
  expect(link("Acme Gateway")).toBeUndefined();
  mockRemote.deleteCustomProvider.mockRejectedValueOnce(new Error("provider still referenced"));
  await act(async () => button("desktopSettings.deleteProvider").props.onPress());
  await act(async () => { button("desktopSettings.deleteProvider").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("provider still referenced");
});

test("a second save cannot overlap the write already in flight", async () => {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  const write = deferred<ProvidersView>();
  mockRemote.upsertCustomProvider.mockReturnValueOnce(write.promise);
  await act(async () => { button("desktopSettings.save").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledTimes(1);
  // The save button is disabled while busy; a tap that still reaches the
  // handler must not enqueue a second write of the same provider.
  await act(async () => button("desktopSettings.save").props.onPress());
  expect(mockRemote.upsertCustomProvider).toHaveBeenCalledTimes(1);
  await act(async () => { write.resolve(providers); await Promise.resolve(); });
});

test("an older desktop hides the provider pages and an offline one disables them", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(link("desktopSettings.providers").props.disabled).toBe(true);

  mockRemote.desktopOnline = false;
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(link("desktopSettings.providers").props.disabled).toBe(true);
  expect(mockRemote.listProviders).not.toHaveBeenCalled();
});

test("provider editors keep the desktop name in their header and pop one level", async () => {
  await openProviders();
  expect(rendered()).toContain("desktopSettings.boundDesktop: Work computer");
  await act(async () => link("Acme Gateway").props.onPress());
  expect(rendered()).toContain("desktopSettings.providerForm");
  expect(rendered()).toContain("desktopSettings.boundDesktop: Work computer");
  await act(async () => { back().props.onPress(); await Promise.resolve(); });
  expect(link("Acme Gateway")).toBeDefined();
  expect(props.onClose).not.toHaveBeenCalled();
});

// The host caps a model's level list (it is metadata the desktop's own form
// writes), so a list past that cap has to be refused here rather than sent and
// bounced — the phone is the only place the user can still see it.
test("refuses a model carrying more thinking levels than the host accepts", async () => {
  providers.custom[0]!.models[0]!.thinkingLevels = Array.from({ length: 17 }, (_, index) => `lvl-${index}`);
  mockRemote.listProviders.mockResolvedValueOnce(providers);
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());

  await act(async () => button("desktopSettings.save").props.onPress());
  expect(rendered()).toContain("desktopSettings.modelThinkingLevelsMax");
  expect(mockRemote.upsertCustomProvider).not.toHaveBeenCalled();
});

async function openAcmeModel() {
  await openProviders();
  await act(async () => link("Acme Gateway").props.onPress());
  await act(async () => pressable("Acme Large").props.onPress());
}

test("detection refuses to run without a model id, then without a usable base URL", async () => {
  await openAcmeModel();
  await type("desktopSettings.modelId", "");
  await act(async () => { button("desktopSettings.probeThinkingLevels").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("desktopSettings.probeNeedModelId");
  expect(mockRemote.probeThinkingLevel).not.toHaveBeenCalled();

  await type("desktopSettings.modelId", "acme-large");
  await type("desktopSettings.baseUrl", "gateway.acme.example.com");
  await act(async () => { button("desktopSettings.probeThinkingLevels").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("desktopSettings.probeNeedBaseUrl");
  expect(mockRemote.probeThinkingLevel).not.toHaveBeenCalled();
});

test("detection reports a refused calibration call and a refused calibration answer", async () => {
  await openAcmeModel();
  mockRemote.probeThinkingLevel.mockRejectedValueOnce(new Error("desktop_unreachable"));
  await act(async () => { button("desktopSettings.probeThinkingLevels").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("desktopSettings.probeFailed");

  mockRemote.probeThinkingLevel.mockResolvedValueOnce({ level: "default", ok: false, error: "bad key" });
  await act(async () => { button("desktopSettings.probeThinkingLevels").props.onPress(); await Promise.resolve(); });
  expect(rendered()).toContain("desktopSettings.probeCalibrationFailed");
});

test("a level probe that fails mid-run keeps the levels already accepted", async () => {
  await openAcmeModel();
  mockRemote.probeThinkingLevel
    .mockResolvedValueOnce({ level: "default", ok: true, error: undefined })
    .mockResolvedValueOnce({ level: "off", ok: true, error: undefined })
    .mockRejectedValueOnce(new Error("connection reset"));
  await act(async () => { button("desktopSettings.probeThinkingLevels").props.onPress(); await Promise.resolve(); await Promise.resolve(); });

  expect(rendered()).toContain("desktopSettings.probeFailed");
  // Only the level proven before the failed call survives: `off` stays checked,
  // the seeded `low`/`high` are replaced by the measured list.
  expect(levelToggle("off")!.props.accessibilityState.checked).toBe(true);
  expect(levelToggle("low")!.props.accessibilityState.checked).toBe(false);
});

test("the paired desktop owns Codex status and a successful change refreshes the model list", async () => {
  mockRemote.capabilities.add("codex_adapter_v1");
  let state = "disabled";
  mockRemote.codexAdapter.mockImplementation(async action => {
    if (action !== "status") state = action === "enable" ? "login_required" : action === "disable" ? "disabled" : "ready";
    return { enabled: state !== "disabled", state, modelCount: state === "ready" ? 3 : 0 };
  });
  await openProviders();
  const toggle = () => tree.root.findByType(SettingsSwitch);
  expect(toggle().props.value).toBe(false);
  await act(async () => toggle().props.onChange(true));
  expect(toggle().props.value).toBe(true);
  expect(rendered().join(" ")).toContain("desktopSettings.codex.state.login_required");
  expect(rendered()).toContain("codex login");
  await act(async () => button("desktopSettings.codex.recheck").props.onPress());
  expect(rendered().join(" ")).toContain("desktopSettings.codex.state.ready");
  expect(button("desktopSettings.adapterModels.choose")).toBeUndefined();
  await act(async () => toggle().props.onChange(false));
  expect(toggle().props.value).toBe(false);
  expect(mockRemote.refreshModels).toHaveBeenCalledTimes(3);
});

const modelSwitch = (label: string) => tree.root.findAllByType(SettingsSwitch).find(node => node.props.label === label)!;
const bulkSwitch = (adapter: string) => tree.root.findAllByType(Switch)
  .find(node => node.props.accessibilityLabel === `desktopSettings.toggleProvider: desktopSettings.${adapter}.title`)!;
const openModels = () => act(async () => link("desktopSettings.models").props.onPress());

test("Antigravity keeps quota details out of the provider row even after recheck", async () => {
  mockRemote.capabilities.add("agy_adapter_v1");
  const ready = { enabled: true, state: "ready", modelCount: 2 };
  const limits = [
    { group: "gemini", remainingFraction: 0, resetAtMs: Date.now() + 60_000 },
    { group: "claude", remainingFraction: 0.75, resetAtMs: Date.now() - 1000 },
  ];
  mockRemote.agyAdapter.mockImplementation(async () => ({ ...ready, agyQuota: { state: "reported", limits } }));
  await openProviders();
  expect(rendered().join(" ")).not.toMatch(/desktopSettings\.agy\.quota|0%/);
  expect(rendered().join(" ")).not.toContain("75%");
  for (const state of ["api_key", "unavailable"]) {
    mockRemote.agyAdapter.mockImplementation(async () => ({ ...ready, agyQuota: { state } }));
    await act(async () => button("desktopSettings.agy.recheck").props.onPress());
    expect(mockRemote.agyAdapter).toHaveBeenCalledWith("recheck");
    expect(rendered().join(" ")).not.toContain("desktopSettings.agy.quota");
    expect(rendered().join(" ")).not.toContain("0%");
  }
  mockRemote.agyAdapter.mockImplementation(async () => ({ enabled: false, state: "disabled", modelCount: 0, agyQuota: { state: "reported", limits } }));
  await act(async () => modelSwitch("desktopSettings.agy.title").props.onChange(false));
  expect(rendered().join(" ")).not.toContain("desktopSettings.agy.quota");
});

test("Antigravity uses its own provider switch and model selection without OpenCode support", async () => {
  mockRemote.capabilities.add("agy_adapter_v1");
  let enabled = false;
  let selected: string[] = [];
  mockRemote.agyAdapter.mockImplementation(async (action, ids) => {
    if (action === "enable") enabled = true;
    if (action === "set_models") selected = ids!;
    return {
      enabled, state: enabled ? "ready" : "disabled", modelCount: selected.length,
      models: [
        { id: "gemini-4-neon-high", label: "Gemini", enabled: selected.includes("gemini-4-neon-high"), supportsImages: true, supportsAudio: true, supportsVideo: true, free: false },
        { id: "legacy", label: "Legacy", enabled: false, supportsImages: true, free: false },
        { id: "audio", label: "Audio", enabled: false, supportsAudio: true, free: false },
      ],
    };
  });
  await openProviders();
  await act(async () => pressable("desktopSettings.showDetails: desktopSettings.agy.title").props.onPress());
  expect(rendered()).toContain("desktopSettings.agy.hint");
  await act(async () => modelSwitch("desktopSettings.agy.title").props.onChange(true));
  expect(mockRemote.agyAdapter).toHaveBeenCalledWith("enable");
  expect(button("desktopSettings.agy.recheck")).toBeDefined();
  expect(rendered()).not.toContain("Gemini");
  await act(async () => back().props.onPress());
  mockRemote.listSettingsModels.mockResolvedValueOnce([{ provider: "agy-cli", id: "legacy", supportsVideo: true }]);
  await openModels();
  expect(tree.root.findAllByType(SettingsSwitch)).toHaveLength(3);
  expect(modelSwitch("Gemini").props.value).toBe(false);
  expect(modelSwitch("Gemini").props.description).toBe("gemini-4-neon-high · desktopSettings.adapterModels.images desktopSettings.adapterModels.audio desktopSettings.adapterModels.mp4");
  expect(modelSwitch("Legacy").props.description).toBe("legacy · desktopSettings.adapterModels.images");
  expect(modelSwitch("Audio").props.description).toBe("audio · desktopSettings.adapterModels.audio");
  await act(async () => modelSwitch("Gemini").props.onChange(true));
  expect(mockRemote.agyAdapter).toHaveBeenCalledWith("set_models", ["gemini-4-neon-high"]);
  expect(modelSwitch("Gemini").props.value).toBe(true);
  expect(mockRemote.codexAdapter).not.toHaveBeenCalled();
  expect(mockRemote.opencodeAdapter).not.toHaveBeenCalled();
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("OpenCode selection lives only in Models, including disabled rows and raw slash IDs", async () => {
  mockRemote.capabilities.add("opencode_adapter_v1");
  let selected: string[] | undefined = ["opencode-go/bar-free"];
  mockRemote.opencodeAdapter.mockImplementation(async (action, ids) => {
    if (action === "set_models") selected = ids;
    if (action === "all_models") selected = undefined;
    return {
      enabled: true, state: "ready", allModels: !selected, modelCount: selected?.length ?? 2,
      models: [
        { id: "opencode-go/bar-free", label: "Foo", free: true, enabled: selected?.includes("opencode-go/bar-free") ?? true },
        { id: "opencode-go/glm-5.4", label: "Bar", free: false, enabled: selected?.includes("opencode-go/glm-5.4") ?? true },
      ],
    };
  });
  await openProviders();
  expect(button("desktopSettings.adapterModels.choose")).toBeUndefined();
  expect(rendered()).not.toContain("Foo");
  expect(button("desktopSettings.opencode.recheck")).toBeDefined();
  await act(async () => back().props.onPress());
  mockRemote.listSettingsModels.mockResolvedValueOnce([{ provider: "opencode-cli", id: "opencode-go/bar-free", label: "Foo" }]);
  await openModels();
  expect(mockRemote.codexAdapter).not.toHaveBeenCalled();
  expect(tree.root.findAllByType(SettingsSwitch).map(row => [row.props.label, row.props.value]))
    .toEqual([["Foo", true], ["Bar", false]]);
  expect(modelSwitch("Foo").props.description).toContain("desktopSettings.adapterModels.free");
  await type("desktopSettings.searchModels", "glm");
  expect(modelSwitch("Foo")).toBeUndefined();
  await act(async () => bulkSwitch("opencode").props.onValueChange(true));
  expect(mockRemote.opencodeAdapter).toHaveBeenCalledWith("set_models", ["opencode-go/bar-free", "opencode-go/glm-5.4"]);
  await type("desktopSettings.searchModels", "");
  await act(async () => modelSwitch("Foo").props.onChange(false));
  expect(mockRemote.opencodeAdapter).toHaveBeenCalledWith("set_models", ["opencode-go/glm-5.4"]);
  await act(async () => modelSwitch("Bar").props.onChange(false));
  expect(mockRemote.opencodeAdapter).toHaveBeenCalledWith("set_models", []);
  expect(modelSwitch("Bar").props.value).toBe(false);
  await act(async () => bulkSwitch("opencode").props.onValueChange(true));
  expect(mockRemote.opencodeAdapter).toHaveBeenCalledWith("all_models");
  expect(bulkSwitch("opencode").props.value).toBe(true);
  await act(async () => bulkSwitch("opencode").props.onValueChange(false));
  expect(selected).toEqual([]);
  expect(mockRemote.refreshModels).toHaveBeenCalledTimes(5);
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("CLI status wins over stale visibility and disabled adapters never leak into Models", async () => {
  mockRemote.capabilities.add("codex_adapter_v1");
  mockRemote.capabilities.add("opencode_adapter_v1");
  mockRemote.opencodeAdapter.mockResolvedValueOnce({ enabled: false, state: "disabled", modelCount: 0 });
  const status = {
    enabled: true, state: "ready", modelCount: 1,
    models: [{ id: "shared", label: "Codex model", enabled: true, free: false, supportsImages: true }],
  };
  mockRemote.codexAdapter.mockResolvedValue(status);
  mockRemote.getDesktopSettings.mockResolvedValueOnce({ ...desktopSettings, hiddenModels: ["codex-cli/shared"] });
  mockRemote.desktopSettingsRevision++;
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  mockRemote.listSettingsModels.mockResolvedValueOnce([
    { provider: "opencode-cli", id: "shared" }, { provider: "codex-cli", id: "shared" },
    { provider: "acme", id: "shared", label: "Ordinary" },
  ]);
  await openModels();
  expect(mockRemote.opencodeAdapter).toHaveBeenCalledWith("status");
  expect(mockRemote.codexAdapter).toHaveBeenCalledWith("status");
  expect(tree.root.findAllByType(SettingsSwitch)).toHaveLength(2);
  expect(modelSwitch("Codex model").props.value).toBe(true);
  expect(modelSwitch("Ordinary").props.value).toBe(true);
  expect(bulkSwitch("opencode")).toBeUndefined();
  mockRemote.codexAdapter.mockRejectedValueOnce(new Error("refused"));
  await act(async () => modelSwitch("Codex model").props.onChange(false));
  expect(mockRemote.codexAdapter).toHaveBeenCalledWith("set_models", []);
  expect(modelSwitch("Codex model").props.value).toBe(true);
  expect(rendered()).toContain("desktopSettings.codex.saveFailed");
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("legacy hosts keep catalogue switches when adapter selection is unavailable", async () => {
  mockRemote.capabilities.add("codex_adapter_v1");
  mockRemote.codexAdapter.mockResolvedValueOnce({ enabled: true, state: "ready", modelCount: 1 });
  mockRemote.listSettingsModels.mockResolvedValueOnce([
    { provider: "codex-cli", id: "old" }, { provider: "opencode-cli", id: "ordinary" },
  ]);
  await openModels();
  expect(mockRemote.opencodeAdapter).not.toHaveBeenCalled();
  expect(modelSwitch("ordinary")).toBeDefined();
  await act(async () => modelSwitch("old").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenCalledWith({ hiddenModels: ["codex-cli/old"] });
});

test("a failed adapter read can be retried without exposing ordinary switches for CLI rows", async () => {
  mockRemote.capabilities.add("codex_adapter_v1");
  const status = {
    enabled: true, state: "ready", modelCount: 0,
    models: [{ id: "gpt", label: "GPT", enabled: false, free: false }],
  };
  mockRemote.codexAdapter.mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce(status);
  mockRemote.listSettingsModels.mockResolvedValueOnce([
    { provider: "codex-cli", id: "gpt", label: "GPT" }, { provider: "acme", id: "ordinary" },
  ]);
  await openModels();
  expect(modelSwitch("GPT")).toBeUndefined();
  expect(modelSwitch("ordinary").props.disabled).toBe(false);
  await act(async () => button("common.retry").props.onPress());
  expect(modelSwitch("GPT").props.value).toBe(false);
  expect(mockRemote.listSettingsModels).toHaveBeenCalledTimes(1);
});

test("AGY instructions target the paired desktop and disappear after a successful recheck", async () => {
  mockRemote.capabilities.add("agy_adapter_v1");
  mockRemote.agyAdapter.mockResolvedValue({ enabled: true, state: "login_required", modelCount: 0 });
  await openProviders();
  expect(rendered()).toContain("desktopSettings.agy.setup.paired");
  expect(rendered()).toContain("agy login");
  const copied = jest.spyOn(Clipboard, "setStringAsync").mockResolvedValue(true);
  await act(async () => button("desktopSettings.agy.setup.copy").props.onPress());
  expect(copied).toHaveBeenCalledWith("agy login");
  copied.mockRestore();
  mockRemote.agyAdapter.mockResolvedValue({ enabled: true, state: "ready", modelCount: 1 });
  await act(async () => button("desktopSettings.agy.recheck").props.onPress());
  expect(rendered()).not.toContain("agy login");
});

test("OpenCode prompts to connect on the paired computer and hides the command on recheck", async () => {
  mockRemote.capabilities.add("opencode_adapter_v1");
  mockRemote.opencodeAdapter.mockImplementation(async () => ({ enabled: true, state: "login_required", modelCount: 0 }));
  await openProviders();
  expect(rendered()).toContain("desktopSettings.opencode.state.login_required");
  expect(rendered()).toContain("opencode auth login opencode");
  mockRemote.opencodeAdapter.mockResolvedValue({ enabled: true, state: "ready", modelCount: 3 });
  await act(async () => button("desktopSettings.opencode.recheck").props.onPress());
  expect(rendered()).not.toContain("opencode auth login opencode");
});
