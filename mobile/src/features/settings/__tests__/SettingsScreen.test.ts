import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { Linking, Modal, ScrollView, SectionList, StyleSheet, Switch, Text, TextInput } from "react-native";
import * as Clipboard from "expo-clipboard";
import { Button } from "../../../components/Button";
import { SettingsScreen, TITLED_SETTINGS_PAGES, type SettingsScreenHandle } from "../SettingsScreen";
import { loadDeviceId } from "../../../remote/storage";
import { resources } from "../../../i18n/locales";
import { SettingsLink, SettingsSwitch, useSettingsStyles } from "../SettingsPrimitives";
import { getTaskFinishedReminders, setTaskFinishedReminders } from "../../../notifications/preferences";
import { lightTheme } from "../../../theme/theme";
import type { DesktopSettings, InstalledSkill, PairedDesktop, ProvidersView } from "../../../remote/types";
import { peerIconId, PEER_ICONS } from "../../../remote/peerIcons";

// These settings tests exercise the Council shortcut and page as if it were visible.
jest.mock("../../council/availability", () => {
  const actual = jest.requireActual("../../council/availability");
  return {
    ...actual,
    COUNCIL_HIDDEN: false,
    COUNCIL_VISIBLE: true,
    councilSupported: (capabilities?: { has(feature: string): boolean } | null) => actual.councilCapable(capabilities),
  };
});

let stored: DesktopSettings;
let installed: InstalledSkill[];
/** UI language the mocked `useTranslation` reports; flipped by language tests. */
let mockLanguage = "en";
/**
 * The paired desktops the mocked context reports, in their stored order.
 */
const pairedDesktops = (): PairedDesktop[] => [
  { pairId: "other", desktopId: "other-desktop", name: "Other computer" },
  { pairId: "pair", desktopId: "desktop", name: "Work computer" },
];
const mockRemote = {
  activeDesktopId: "desktop",
  councilRequest: jest.fn(async () => ({ enabled: false, signedIn: true, scopeId: "bound" })),
  credentials: { pairId: "pair", expectedDesktopId: "desktop" },
  // Typed as the real thing: a device page's banner names the machine and draws
  // its mark, so an untyped literal here silently loses the right to set them.
  desktops: pairedDesktops(),
  desktopOnline: true,
  // The provider's own rule: reads need the machine to be online *and* to be
  // this phone's to drive.
  get desktopReadable() {
    return this.desktopOnline && (this.presence?.control ?? "active") !== "standby";
  },
  presence: null as { control?: "active" | "standby"; holder?: { name?: string } | null } | null,
  takeControl: jest.fn(async () => {}),
  capabilities: new Set(["desktop_settings_v1", "skill_management_v1", "tasks_v1", "apps_v1"]),
  desktopSettingsRevision: 0,
  skillsRevision: 0,
  approvalTier: "manual",
  sandboxAvailable: true,
  sandboxCode: undefined as string | undefined,
  getDesktopSettings: jest.fn(async () => ({ ...stored })),
  updateDesktopSettings: jest.fn(async (patch: Partial<DesktopSettings>) => { stored = { ...stored, ...patch }; return stored; }),
  getComputerUseStatus: jest.fn(async () => ({
    enabled: false,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/helper",
    socketPath: "/socket",
    running: false,
    permissions: { screenRecording: false, accessibility: false },
    helperVersion: "1.0.0",
  })),
  setComputerUseEnabled: jest.fn(async (enabled: boolean) => ({
    enabled,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/helper",
    socketPath: "/socket",
    running: false,
    permissions: { screenRecording: false, accessibility: false },
    helperVersion: "1.0.0",
  })),
  requestComputerUsePermissions: jest.fn(async () => ({
    enabled: true,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/helper",
    socketPath: "/socket",
    running: false,
    permissions: { screenRecording: false, accessibility: false },
    helperVersion: "1.0.0",
  })),
  openComputerUseSettings: jest.fn(async () => ({
    enabled: true,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/helper",
    socketPath: "/socket",
    running: false,
    permissions: { screenRecording: false, accessibility: false },
    helperVersion: "1.0.0",
  })),
  setApprovalTier: jest.fn(async () => {}),
  switchDesktop: jest.fn(async () => {}),
  listSettingsModels: jest.fn(async () => [{ id: "same", provider: "one" }, { id: "same", provider: "two" }]),
  listProviders: jest.fn(async () => providers),
  getFusionSettings: jest.fn(async () => ({
    revision: 1,
    enabled: false,
    configuration: {
      version: 3,
      panel: [],
      moderator: { model: "future/default", thinking_level: "default" },
      step_timeout_secs: 120,
      run_timeout_secs: 600,
    },
  })),
  listInstalledSkills: jest.fn(async () => [...installed]),
  listAvailableSkills: jest.fn(async () => [{ id: "skill", name: "Skill", description: "", latestVersion: "1.2.0" }, { id: "new", name: "New", description: "", latestVersion: "1.0" }]),
  installSkill: jest.fn(async () => {}),
  uninstallSkill: jest.fn(async () => true),
  listApps: jest.fn(async () => ({ apps: [], serverRunning: true })),
  openApp: jest.fn(async (appId: string) => ({ appId, title: appId, token: "t", html: "<html></html>" })),
  renewAppToken: jest.fn(async () => "t2"),
  requestAppHttp: jest.fn(async () => ({ status: 200, headers: {}, body: "" })),
  setAppPinned: jest.fn(async () => undefined),
  moveApp: jest.fn(async () => undefined),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote }));
// The phone's own id: minted at pairing and kept in the system keychain, so a
// test pins what the row reads rather than touching a real store.
jest.mock("../../../remote/storage", () => ({
  __esModule: true,
  loadDeviceId: jest.fn(async () => null),
}));
jest.mock("expo-clipboard", () => ({ __esModule: true, setStringAsync: jest.fn(async () => {}) }));
const mockedLoadDeviceId = loadDeviceId as jest.Mock;
jest.mock("../../../i18n/LanguageSettings", () => ({ LanguageSettings: () => null }));
jest.mock("../TasksSettingsPage", () => ({ TasksSettingsPage: (props: { desktopOnline: boolean; settings: unknown }) => { tasksPageProps = props as never; return null; } }));
jest.mock("lucide-react-native", () => ({ Archive: "Archive", Blocks: "Blocks", Boxes: "Boxes", CalendarClock: "CalendarClock", KeyRound: "KeyRound", MessageSquare: "MessageSquare", MessagesSquare: "MessagesSquare", Mountain: "Mountain", ShieldCheck: "ShieldCheck", ArrowLeft: "ArrowLeft", Monitor: "Monitor", Check: "Check", ChevronDown: "ChevronDown", ChevronRight: "ChevronRight" }));
// The machine mark comes from the shared peer-icon set (see `peerIcons`); these
// tests are about which id a surface draws, so the glyph itself is one named stub.
jest.mock("../../../remote/PeerIconGlyph", () => ({ PeerIconGlyph: "PeerIconGlyph" }));
jest.mock("react-native-safe-area-context", () => ({ SafeAreaView: "SafeAreaView", useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }) }));
jest.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, options?: { name?: string }) => options?.name ? `${key}: ${options.name}` : key, i18n: { get language() { return mockLanguage; } } }) }));

let tree: ReactTestRenderer;
let providers: ProvidersView;
let tasksPageProps: {
  desktopOnline: boolean;
  settings: unknown;
  onBackLevel?(handle: { goBack(): boolean } | null): void;
  onOpenConversation?(sessionId: string): void;
} | null = null;
const props = { onClose: jest.fn(), onCheckUpdate: jest.fn(), checkingUpdate: false };
/**
 * The same stack opened for one paired desktop.
 *
 * Every desktop-scoped level (permission, reply, storage, models, providers,
 * skills, tasks)
 * now lives under a device page, so this is the surface most of this file
 * drives; `props` without a `deviceId` is the phone's own screen.
 */
const deviceProps = { ...props, deviceId: "desktop" };
const link = (label: string) => tree.root.findAllByType(SettingsLink).find(node => node.props.label === label)!;
const button = (label: string) => tree.root.findAllByType(Button).find(node => node.props.label === label)!;
const toggle = (label: string) => tree.root.findAllByType(SettingsSwitch).find(node => node.props.label === label)!;
const input = (label: string) => tree.root.findAllByType(TextInput).find(node => node.props.accessibilityLabel === label)!;
const type = async (label: string, text: string) => act(async () => input(label).props.onChangeText(text));
/** Provider headings on the model-visibility page, in render order (the
 * Pressable and the view it renders both carry the props, so de-duplicate). */
const headings = () => [...new Set(tree.root
  .findAll(node => node.props.accessibilityRole === "button" && node.props.accessibilityState?.expanded !== undefined)
  .map(node => node.props.accessibilityLabel as string))];
/** A provider heading: the pressable that folds its models. */
const group = (title: string) => tree.root.findAll(node => node.props.accessibilityLabel === title && node.props.accessibilityRole === "button")[0]!;
const modelSwitches = () => tree.root.findAllByType(SettingsSwitch).filter(node => node.props.description === "same");
async function openPermission() { await act(async () => link("desktopSettings.permission").props.onPress()); }
async function openReply() { await act(async () => link("desktopSettings.reply").props.onPress()); }
async function openStorage() { await act(async () => link("desktopSettings.storage").props.onPress()); }
async function openSkills() { await act(async () => link("desktopSettings.skills").props.onPress()); }
async function flush() { await act(async () => { await Promise.resolve(); }); }

beforeEach(async () => {
  // `clearAllMocks` clears calls but keeps implementations, and the cases below
  // pin their own catalogue, a rejected read or a refused removal. Every default
  // is therefore rebuilt here (`mockImplementation` replaces whatever the last
  // test pinned), so each test starts where the module factory left off.
  jest.clearAllMocks();
  stored = { autoTitleFirstTurn: true, autoUpgradeSkills: true, autoConnectRemote: false, hiddenModels: ["one/same", "other/hidden"], enabledModels: [] };
  installed = [{ id: "skill", name: "Skill", description: "", version: "1.0.0" }];
  mockLanguage = "en";
  // An unpaired phone: the device-id row exists only once pairing minted one.
  mockedLoadDeviceId.mockResolvedValue(null);
  mockRemote.desktops = pairedDesktops();
  mockRemote.credentials = { pairId: "pair", expectedDesktopId: "desktop" };
  mockRemote.desktopOnline = true;
  mockRemote.sandboxAvailable = true;
  mockRemote.sandboxCode = undefined;
  mockRemote.presence = null;
  mockRemote.takeControl = jest.fn(async () => {});
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "tasks_v1", "apps_v1"]);
  tasksPageProps = null;
  mockRemote.desktopSettingsRevision = 0;
  mockRemote.skillsRevision = 0;
  mockRemote.getDesktopSettings.mockImplementation(async () => ({ ...stored }));
  mockRemote.updateDesktopSettings.mockImplementation(async (patch: Partial<DesktopSettings>) => {
    stored = { ...stored, ...patch };
    return stored;
  });
  mockRemote.setApprovalTier.mockImplementation(async () => {});
  mockRemote.switchDesktop.mockImplementation(async () => {});
  mockRemote.listSettingsModels.mockImplementation(async () => [{ id: "same", provider: "one" }, { id: "same", provider: "two" }]);
  mockRemote.listInstalledSkills.mockImplementation(async () => [...installed]);
  mockRemote.listAvailableSkills.mockImplementation(async () => [
    { id: "skill", name: "Skill", description: "", latestVersion: "1.2.0" },
    { id: "new", name: "New", description: "", latestVersion: "1.0" },
  ]);
  mockRemote.installSkill.mockImplementation(async () => {});
  mockRemote.uninstallSkill.mockImplementation(async () => true);
  mockRemote.listProviders.mockImplementation(async () => providers);
  providers = {
    // `one` is deliberately keyless: the page must list it anyway.
    builtin: [
      { id: "one", name: "One", baseUrl: "https://one.example.com/v1", hasApiKey: false, modelCount: 1, requiresBaseUrl: false },
      { id: "two", name: "Two", baseUrl: "https://two.example.com/v1", hasApiKey: true, modelCount: 1, requiresBaseUrl: false },
    ],
    custom: [],
  };
  await act(async () => { tree = create(createElement(SettingsScreen, deviceProps)); });
});
afterEach(() => act(() => tree.unmount()));

test("a Council shortcut opens the same device settings page and closes in one step", async () => {
  mockRemote.capabilities.add("council_v1");
  await act(async () => tree.update(createElement(SettingsScreen, { ...deviceProps, key: "shortcut", initialPage: "council" })));
  expect(tree.root.findAllByProps({ testID: "council-device-settings" }).length).toBeGreaterThan(0);
  await act(async () => back().props.onPress());
  expect(props.onClose).toHaveBeenCalledTimes(1);
});

// A machine another device is driving refuses every read, so the page used to
// answer "无法读取桌面端数据，请重试" over a desktop that was working perfectly — just
// not for this phone. It says what is happening and offers the one action that
// changes it, and it does not ask for data it knows will be refused.
test("a taken-over desktop says so and offers the takeover instead of a read failure", async () => {
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  mockRemote.desktopOnline = true;
  mockRemote.getDesktopSettings.mockClear();

  await act(async () => { tree = create(createElement(SettingsScreen, deviceProps)); });
  await flush();

  expect(strings()).toContain("connection.controlHeldBy: Studio laptop");
  expect(strings()).toContain("connection.standbyPageHint");
  // No read was attempted against a machine that would refuse it, so there is
  // no "could not read the desktop" banner to explain away.
  expect(mockRemote.getDesktopSettings).not.toHaveBeenCalled();
  expect(strings()).not.toContain("desktopSettings.loadFailed");

  await act(async () => button("connection.takeControl").props.onPress());
  expect(mockRemote.takeControl).toHaveBeenCalledTimes(1);
});

test("a refused takeover is reported beside the button, not swallowed", async () => {
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  mockRemote.takeControl = jest.fn(async () => { throw new Error("device_offline"); });
  await act(async () => { tree = create(createElement(SettingsScreen, deviceProps)); });
  await flush();

  await act(async () => button("connection.takeControl").props.onPress());
  await flush();
  expect(strings()).toContain("connection.takeControlFailed");
});

// The stack behind the device page was the last way in: every row on it opened a
// page whose reads that desktop refuses while another device drives it, and the
// approval radios were not even disabled — a tap wrote into a refusal. None of
// that is offered now: the banner is what the page keeps, and it carries the one
// action that changes the state.
test("a taken-over desktop offers no way into its settings", async () => {
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  await mountDevice("other-desktop");

  const labels = tree.root.findAllByType(SettingsLink).map(node => node.props.label);
  for (const page of ["permission", "reply", "storage", "computerUse", "models", "providers", "skills", "tasks"])
    expect(labels).not.toContain(`desktopSettings.${page}`);

  // The machine's settings are not offered while somebody else is driving it,
  // and the one action that changes that state is the banner's.
  await act(async () => button("connection.takeControl").props.onPress());
  expect(mockRemote.takeControl).toHaveBeenCalledTimes(1);
});

// Control can move while a level is open — another device takes the machine
// mid-edit. Its data is the last thing that read returned and every write from
// it would be refused, so the level gives way to the banner and comes back with
// the machine.
test("a settings page gives way to the banner when the machine is taken over", async () => {
  await mountDevice("other-desktop");
  await openPermission();
  expect(tree.root.findAllByProps({ accessibilityLabel: "approvalTier.manual" }).length).toBeGreaterThan(0);

  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  await act(async () => { tree.update(createElement(SettingsScreen, { ...props, deviceId: "other-desktop" })); });
  await flush();

  expect(tree.root.findAllByProps({ accessibilityLabel: "approvalTier.manual" })).toHaveLength(0);
  expect(strings()).toContain("connection.standbyPageHint");
});

test("the device page configures the desktop, and keeps the phone's own rows out", async () => {
  expect(tree.root.findAllByType(ScrollView).length).toBeGreaterThan(0);
  const keys = () => tree.root.findAllByType(Text).map(node => node.props.children);
  // This page is one subject: what the machine answers. Its name and icon are
  // this phone's own record and are edited from the paired list's row instead.
  expect(keys()).not.toContain("desktops.identity");
  expect(keys()).toContain("desktops.deviceSettings");
  expect(keys()).toEqual(expect.arrayContaining(["desktopSettings.modelsAndSkills", "desktopSettings.conversationsAndTasks", "desktopSettings.accessAndControl"]));
  expect(link("desktopSettings.permission").props.detail).toBe("approvalTier.manual");
  // The phone's own settings are a different screen now: device settings must
  // not smuggle in rows that write locally.
  expect(link("language.title")).toBeUndefined();
  expect(link("update.check")).toBeUndefined();
  expect(tree.root.findAllByType(SettingsSwitch)).toHaveLength(0);
  expect(tree.root.findAllByType(Button)).toHaveLength(0);
  await openReply();
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.value).toBe(true);
  await act(async () => toggle("desktopSettings.autoTitleFirstTurn").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenCalledWith({ autoTitleFirstTurn: false });
  expect(stored.autoTitleFirstTurn).toBe(false);
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.value).toBe(false);
});

test("the reply page writes the choice-card switch the desktop's agent reads", async () => {
  await openReply();
  // Unset means off: a phone that drew the switch as on would teach the agent a
  // fence the desktop is not drawing.
  expect(toggle("desktopSettings.choiceCards").props.value).toBe(false);
  await act(async () => toggle("desktopSettings.choiceCards").props.onChange(true));
  expect(mockRemote.updateDesktopSettings).toHaveBeenCalledWith({ choiceCards: true });
  expect(stored.choiceCards).toBe(true);
  expect(toggle("desktopSettings.choiceCards").props.value).toBe(true);
});

test("the Computer Use page opens on a desktop that advertises its settings capability", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await flush();
  const capped = link("desktopSettings.computerUse");
  expect(capped.props.disabled).toBe(true);
  expect(capped.props.description).toBe("desktopSettings.updateDesktop");

  mockRemote.capabilities = new Set(["desktop_settings_v1", "computer_use_settings_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await flush();
  expect(link("desktopSettings.computerUse").props.disabled).toBe(false);

  await act(async () => link("desktopSettings.computerUse").props.onPress());
  await flush();
  expect(link("desktopSettings.storage")).toBeUndefined();
  expect(toggle("desktopSettings.computerUse").props.value).toBe(false);
});

test("the fusion editor opens on a desktop that advertises it, and is named for an older one", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await flush();
  // Without the capability the row still exists but says why it is inert: a
  // missing row would read as "this desktop has no such page".
  const capped = link("desktopSettings.fusion");
  expect(capped.props.disabled).toBe(true);
  expect(capped.props.description).toBe("desktopSettings.updateDesktop");

  mockRemote.capabilities = new Set(["desktop_settings_v1", "fusion_settings_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await flush();
  expect(link("desktopSettings.fusion").props.disabled).toBe(false);
  await act(async () => link("desktopSettings.fusion").props.onPress());
  await flush();
  // The editor replaced the index: the other device pages are no longer listed.
  expect(link("desktopSettings.storage")).toBeUndefined();
});

test("reloads a desktop-originated change", async () => {
  await openSkills();
  stored.autoUpgradeSkills = false;
  mockRemote.desktopSettingsRevision++;
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(toggle("desktopSettings.autoUpgradeSkills").props.value).toBe(false);
});

/**
 * The remote desktop switch is not the phone's to offer.
 *
 * On that machine the Remote page's switch *is* the whole preference, and this
 * page would write the value the host reads at launch — so its own switch keeps
 * showing the old answer until a restart, and one state would read two ways.
 * The preference stays entirely on the desktop; the phone only shows the
 * preferences that take effect at once.
 */
test("does not offer the remote desktop switch", async () => {  await openReply();
  expect(toggle("desktopSettings.autoConnectRemote")).toBeUndefined();
  expect(strings()).not.toContain("desktopSettings.autoConnectRemote");
  // The reply page holds what a reply does: a choice card, and a title after the
  // first answer. The desktop's own remote switch is missing, which is the point.
  expect(tree.root.findAllByType(SettingsSwitch)).toHaveLength(2);
});

test("offline and old desktops cannot write new preferences", async () => {  mockRemote.desktopOnline = false;
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(link("desktopSettings.models").props.disabled).toBe(true);
  await openReply();
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(true);
  mockRemote.desktopOnline = true;
  mockRemote.capabilities.clear();
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(true);
  act(() => tree.root.findAll(node => node.props.accessibilityLabel === "common.back" && typeof node.props.onPress === "function")[0]!.props.onPress());
  expect(link("desktopSettings.skills").props.disabled).toBe(true);
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("visibility groups models under a foldable provider heading", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await act(async () => link("desktopSettings.models").props.onPress());
  expect(tree.root.findAllByType(SectionList)).toHaveLength(1);
  expect(mockRemote.listSettingsModels).toHaveBeenCalled();
  expect(mockRemote.listProviders).toHaveBeenCalled();
  // Every provider the desktop offers is grouped, key or no key, under the
  // desktop's display name — the models are already the desktop's scoped list.
  expect(headings()).toEqual(["One", "Two"]);
  expect(group("Two").props.accessibilityState.expanded).toBe(true);
  expect(modelSwitches().map(node => node.props.value)).toEqual([false, true]);

  await act(async () => group("Two").props.onPress());
  expect(group("Two").props.accessibilityState.expanded).toBe(false);
  expect(modelSwitches().map(node => node.props.value)).toEqual([false]);
  expect(group("One").props.accessibilityState.expanded).toBe(true);
  // The bulk switch stays on the heading and hides every model it covers.
  const bulk = tree.root.findAllByType(Switch).find(node => node.props.accessibilityLabel === "desktopSettings.toggleProvider: Two")!;
  await act(async () => bulk.props.onValueChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenCalledWith({ hiddenModels: ["one/same", "other/hidden", "two/same"], enabledModels: [] });
});

test("collapse all is local, preserves search results and never writes model visibility", async () => {
  await act(async () => link("desktopSettings.models").props.onPress());
  await act(async () => button("desktopSettings.collapseAll").props.onPress());
  expect(modelSwitches()).toHaveLength(0);
  await type("desktopSettings.searchModels", "one");
  expect(modelSwitches()).toHaveLength(1);
  expect(button("desktopSettings.collapseAll").props.disabled).toBe(true);
  await type("desktopSettings.searchModels", "");
  expect(modelSwitches()).toHaveLength(0);
  await act(async () => button("desktopSettings.expandAll").props.onPress());
  expect(modelSwitches()).toHaveLength(2);
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("a keyless provider stays listed: the desktop already scoped the model list", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // A local endpoint the agent can call without a key is reported as-is, and a
  // keyless built-in stays whatever the desktop decided to report.
  providers = {
    builtin: [{ id: "one", name: "One", baseUrl: "https://one.example.com/v1", hasApiKey: false, modelCount: 2, requiresBaseUrl: false }],
    custom: [{ id: "local", name: "Local Ollama", api: "openai-completions", baseUrl: "http://127.0.0.1:11434/v1", hasApiKey: false, models: [] }],
  };
  mockRemote.listSettingsModels.mockImplementation(async () => [
    { id: "same", provider: "one" },
    { id: "llama", provider: "local" },
  ]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await act(async () => link("desktopSettings.models").props.onPress());
  await flush();
  expect(headings()).toEqual(["Local Ollama", "One"]);
  // Both groups are open and both models are switchable, with the stored
  // visibility applied per provider-qualified reference.
  expect(tree.root.findAllByType(SettingsSwitch).map(node => [node.props.description, node.props.value]))
    .toEqual([["llama", true], ["same", false]]);
});

test("a search narrows to matching providers, opens them, and reports no match", async () => {
  await act(async () => link("desktopSettings.models").props.onPress());
  // Without the capability the names fall back to provider ids.
  expect(headings()).toEqual(["one", "two"]);
  await type("desktopSettings.searchModels", "one");
  // Only matching providers are left, and a match is always shown: folding is
  // suspended while a query is active.
  expect(headings()).toEqual(["one"]);
  expect(group("one").props.accessibilityState).toMatchObject({ disabled: true, expanded: true });
  expect(modelSwitches()).toHaveLength(1);
  await type("desktopSettings.searchModels", "nothing-matches");
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("desktopSettings.noModels");
});

test("skill operations target desktop and removal needs confirmation", async () => {
  await act(async () => link("desktopSettings.skills").props.onPress());
  expect(mockRemote.listInstalledSkills).toHaveBeenCalled();
  await act(async () => button("desktopSettings.upgrade").props.onPress());
  expect(mockRemote.installSkill).toHaveBeenCalledWith("skill", "1.2.0");
  act(() => button("desktopSettings.uninstall").props.onPress());
  expect(mockRemote.uninstallSkill).not.toHaveBeenCalled();
  await act(async () => button("desktopSettings.remove").props.onPress());
  expect(mockRemote.uninstallSkill).toHaveBeenCalledWith("skill");
  await act(async () => button("desktopSettings.available").props.onPress());
  await act(async () => button("desktopSettings.install").props.onPress());
  expect(mockRemote.installSkill).toHaveBeenCalledWith("new", "1.0");
});

test("skill text follows the system language, borrowing the catalogue's translation", async () => {
  // Installed skills come from SKILL.md and usually ship English text only, so
  // the zh row falls back to the catalogue's pair for the same id; a skill that
  // carries its own zh text (or has no catalogue entry) keeps what it has.
  installed = [
    { id: "future-image", name: "future-image", description: "Generate and edit images.", version: "1.2.0" },
    { id: "side-loaded", name: "side-loaded", description: "Local skill.", descriptionZh: "本地技能", version: null },
  ];
  mockRemote.listAvailableSkills.mockImplementation(async () => [
    { id: "future-image", name: "future-image", description: "Generate and edit images.", nameZh: "图像生成与编辑", descriptionZh: "生成、编辑与分析图像", latestVersion: "1.2.0" },
  ]);
  const text = () => tree.root.findAllByType(Text).map(node => node.props.children);
  mockLanguage = "zh";
  await act(async () => link("desktopSettings.skills").props.onPress());
  expect(text()).toEqual(expect.arrayContaining(["图像生成与编辑", "生成、编辑与分析图像", "side-loaded", "本地技能"]));
  expect(text()).not.toContain("Generate and edit images.");
  // The page stays open, so a re-render is enough to read the new language.
  mockLanguage = "en";
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(text()).toEqual(expect.arrayContaining(["future-image", "Generate and edit images.", "Local skill."]));
  expect(text()).not.toContain("生成、编辑与分析图像");
  expect(text()).not.toContain("本地技能");
});

test("failed reads leave mutations disabled instead of inventing mobile defaults", async () => {
  await openReply();
  mockRemote.getDesktopSettings.mockRejectedValueOnce(new Error("offline"));
  mockRemote.desktopSettingsRevision++;
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await flush();
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(true);
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("desktopSettings.loadFailed");
  await act(async () => button("common.retry").props.onPress());
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(false);
  expect(tree.root.findAllByType(Button)).toHaveLength(0);
});

test("the device page names the machine it configures, and offers no unpair action", async () => {
  const labels = tree.root.findAllByType(SettingsLink).map(node => node.props.label);
  expect(labels).not.toContain("desktops.title");
  expect(labels).not.toContain("sessions.unpair");
  // The page *is* this machine, so its header says which one — truncated rather
  // than wrapped, because a long label must not push the levels down.
  const heading = () => tree.root.findAllByType(Text).find(node => node.props.children === "Work computer");
  expect(heading()).toBeDefined();
  expect(heading()!.props.numberOfLines).toBe(1);
  // One level down the header names the level instead, so the machine comes
  // back as the banner above it.
  await openReply();
  expect(heading()).toBeUndefined();
  expect(strings()).toContain("desktopSettings.boundDesktop: Work computer");
});

/**
 * The banner names the machine these pages write to, so it wears that machine's
 * own icon: the fixed monitor glyph here was the same gap the device list had,
 * where picking an icon had no visible effect anywhere.
 */
test("the scoped banner wears the bound desktop's own icon", async () => {
  await openReply();
  expect(glyphIds()).toEqual([PEER_ICONS[0]!.id]);
  mockRemote.desktops = [
    { pairId: "other", desktopId: "other-desktop", name: "Other computer" },
    { pairId: "pair", desktopId: "desktop", name: "Work computer", icon: "rocket" },
  ];
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(glyphIds()).toEqual(["rocket"]);
});

test("the global Council shortcut names the active computer and never silently retargets another pairing", async () => {
  mockRemote.capabilities.add("council_v1");
  await remountPhone();
  expect(link("desktopSettings.council").props.detail).toBe("Work computer");
  expect(mockRemote.councilRequest).not.toHaveBeenCalled();
  await act(async () => link("desktopSettings.council").props.onPress());
  expect(tree.root.findAllByProps({ testID: "council-device-settings" }).length).toBeGreaterThan(0);
  mockRemote.credentials = { pairId: "other", expectedDesktopId: "other-desktop" };
  await act(async () => tree.update(createElement(SettingsScreen, props)));
  expect(tree.root.findAllByProps({ testID: "council-device-settings" })).toHaveLength(0);
});

test("the phone's own screen holds no device settings", async () => {
  await remountPhone();
  // Every machine-scoped row moved to that machine's page: this screen must
  // stay usable with nothing paired.
  expect(link("desktopSettings.permission")).toBeUndefined();
  expect(link("desktopSettings.reply")).toBeUndefined();
  expect(link("desktopSettings.storage")).toBeUndefined();
  expect(link("desktopSettings.models")).toBeUndefined();
  expect(link("desktopSettings.providers")).toBeUndefined();
  expect(link("desktopSettings.skills")).toBeUndefined();
  expect(link("desktopSettings.tasks")).toBeUndefined();
  act(() => link("update.check").props.onPress());
  expect(props.onCheckUpdate).toHaveBeenCalledTimes(1);
  await act(async () => tree.update(createElement(SettingsScreen, { ...props, checkingUpdate: true })));
  expect(link("update.check").props.disabled).toBe(true);
  expect(link("update.check").props.loading).toBe(true);
  act(() => link("language.title").props.onPress());
  const text = tree.root.findAllByType(Text).map(node => node.props.children);
  expect(text).toContain("desktopSettings.language");
  expect(text).toContain("desktopSettings.thisPhone");
  expect(text).not.toContain("desktopSettings.boundDesktop: Work computer");
});

test("the phone's own screen names its device id in the short form a desktop prints", async () => {
  // The machine's device list names a connected phone by the id it declared,
  // and prints the same eight characters. That agreement is the whole point of
  // the row: it is what lets a person match the two screens.
  mockedLoadDeviceId.mockResolvedValue("dev_1a2b3c4d5e6f7a8b");
  await remountPhone();
  expect(link("desktopSettings.thisDeviceId").props.description).toBe("dev_1a2b3c4d");
});

test("tapping the device id shows the whole value, and the copy button copies it", async () => {
  mockedLoadDeviceId.mockResolvedValue("dev_1a2b3c4d5e6f7a8b");
  await remountPhone();
  // The row prints the short form; the full id is only behind the tap.
  expect(texts()).not.toContain("dev_1a2b3c4d5e6f7a8b");
  act(() => link("desktopSettings.thisDeviceId").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  expect(modal.findAllByType(Text).map(node => node.props.children)).toContain("dev_1a2b3c4d5e6f7a8b");
  act(() => modal.findAllByType(Button)
    .find(node => node.props.label === "desktopSettings.thisDeviceIdCopy")!.props.onPress());
  // The dialog dismisses first, and the copy runs after it — the same order the
  // confirmations on the paired list use.
  await act(async () => { modal.props.onDismiss(); });
  expect(Clipboard.setStringAsync).toHaveBeenCalledWith("dev_1a2b3c4d5e6f7a8b");
});

test("no device id is shown before a pairing minted one, and an unreadable keychain does not fail the page", async () => {
  await remountPhone();
  expect(link("desktopSettings.thisDeviceId")).toBeUndefined();
  mockedLoadDeviceId.mockRejectedValue(new Error("no keychain access"));
  await remountPhone();
  expect(link("desktopSettings.thisDeviceId")).toBeUndefined();
  // The rest of the phone's own screen still works: a store that cannot be read
  // costs this one row, not the settings page.
  expect(link("desktopSettings.followAccount")).toBeDefined();
});

test("every titled settings level has a header in both languages", () => {
  // A level whose title key is missing does not fail loudly: the header renders
  // the key itself (`desktopSettings.appearance`), which is how the appearance
  // page first shipped. The header is built from `desktopSettings.<name>`, so
  // hold that key to the shipped translations rather than to a mock's echo.
  for (const page of TITLED_SETTINGS_PAGES) {
    for (const language of ["en", "zh"] as const) {
      const title = translations(language)[`desktopSettings.${page}`];
      expect({ page, language, title }).toEqual({ page, language, title: expect.any(String) });
      expect(title).not.toBe(`desktopSettings.${page}`);
      expect(title).not.toBe("");
    }
  }
});

function translations(language: "en" | "zh"): Record<string, string> {
  const flat: Record<string, string> = {};
  const walk = (value: object, prefix = "") => {
    for (const [key, entry] of Object.entries(value)) {
      const path = prefix ? `${prefix}.${key}` : key;
      if (typeof entry === "string") flat[path] = entry;
      else if (entry && typeof entry === "object") walk(entry, path);
    }
  };
  walk(resources[language].translation);
  return flat;
}

test("the appearance level is reachable from the phone's own screen", async () => {
  await remountPhone();
  await act(async () => link("appearance.title").props.onPress());
  const radioLabels = tree.root
    .findAll(node => node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function")
    .map(node => node.props.accessibilityLabel);
  // Every level here is phone-local, so they live on the phone's own screen —
  // and all of them are one tap from it, not buried under the device's page.
  expect(radioLabels).toEqual([
    "appearance.themeMode.system", "appearance.themeMode.light", "appearance.themeMode.dark",
    "appearance.fontSizeName.small", "appearance.fontSizeName.medium", "appearance.fontSizeName.large", "appearance.fontSizeName.xlarge",
  ]);
  expect(radioLabels).not.toContain("desktopSettings.boundDesktop: Work computer");
});

test("subpages use the shared back control and rounded card styling", async () => {
  await remountPhone();
  const back = () => tree.root.findAll(node => node.props.accessibilityLabel === "common.back" && typeof node.props.onPress === "function")[0]!;
  const title = tree.root.findAllByType(Text).find(node => node.props.children === "sessions.settings")!;
  expect(StyleSheet.flatten(title.props.style)).toMatchObject({ fontSize: 22, fontWeight: "700" });
  expect(useSettingsStyles.forTheme(lightTheme).row).toMatchObject({ borderRadius: 16, minHeight: 52 });
  await act(async () => link("language.title").props.onPress());
  act(() => back().props.onPress());
  expect(link("desktopSettings.followAccount")).toBeDefined();
  expect(props.onClose).not.toHaveBeenCalled();
  act(() => back().props.onPress());
  expect(props.onClose).toHaveBeenCalledTimes(1);
});

test("a settings page auto-loads without a persistent refresh button", async () => {
  await openStorage();
  expect(mockRemote.getDesktopSettings).toHaveBeenCalledTimes(1);
  // Run-log cleanup and automatic archiving; the idle-days input is a field, not
  // a switch, and the remote desktop switch is the desktop's own (its Remote
  // page), so the phone does not offer it.
  expect(tree.root.findAllByType(SettingsSwitch)).toHaveLength(2);
  expect(tree.root.findAllByType(Button)).toHaveLength(0);
});

test("offers the archiving settings and writes each one to the paired desktop", async () => {
  stored = { ...stored, archiveRunLogCleanup: true, autoArchiveEnabled: false, autoArchiveIdleDays: 30 };
  await openStorage();

  await act(async () => toggle("desktopSettings.archiveRunLogCleanup").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ archiveRunLogCleanup: false });

  await act(async () => toggle("desktopSettings.autoArchive").props.onChange(true));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ autoArchiveEnabled: true });

  await type("desktopSettings.autoArchiveIdleDays", "45");
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ autoArchiveIdleDays: 45 });
});

test("reads an omitted cleanup switch as on, matching the desktop's default", async () => {
  // An older desktop omits the key entirely; it still clears logs on archive.
  stored = { autoTitleFirstTurn: true, autoUpgradeSkills: true, autoConnectRemote: false, hiddenModels: [] };
  await openStorage();

  expect(toggle("desktopSettings.archiveRunLogCleanup").props.value).toBe(true);
  expect(toggle("desktopSettings.autoArchive").props.value).toBe(false);
  expect(input("desktopSettings.autoArchiveIdleDays").props.value).toBe("30");
});

test("the idle period is only editable once automatic archiving is on", async () => {
  stored = { ...stored, autoArchiveEnabled: false };
  await openStorage();
  expect(input("desktopSettings.autoArchiveIdleDays").props.editable).toBe(false);

  await act(async () => toggle("desktopSettings.autoArchive").props.onChange(true));
  expect(input("desktopSettings.autoArchiveIdleDays").props.editable).toBe(true);
});

test("an out-of-range idle period is not written", async () => {
  stored = { ...stored, autoArchiveEnabled: true, autoArchiveIdleDays: 30 };
  await openStorage();

  await type("desktopSettings.autoArchiveIdleDays", "0");
  await type("desktopSettings.autoArchiveIdleDays", "400");
  // Neither is a value the desktop would store, so the phone forwards neither.
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();

  await type("desktopSettings.autoArchiveIdleDays", "365");
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ autoArchiveIdleDays: 365 });
});

test("the phone's own screen offers the task-finished reminder, on by default", async () => {
  await setTaskFinishedReminders(true);
  await remountPhone();
  const row = () => toggle("notifications.taskFinished");
  // Delivered on: a task is the thing the user walked away from.
  expect(row().props.value).toBe(true);
  await act(async () => row().props.onChange(false));
  // The store is what the reminder path reads, and the row follows it.
  expect(getTaskFinishedReminders()).toBe(false);
  expect(row().props.value).toBe(false);
  await act(async () => row().props.onChange(true));
  expect(getTaskFinishedReminders()).toBe(true);
  expect(row().props.value).toBe(true);
});

test("a reminder setting that cannot be saved is reported, and the row stays in effect", async () => {
  await setTaskFinishedReminders(true);
  await remountPhone();
  const setItem = jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("storage full"));
  await act(async () => toggle("notifications.taskFinished").props.onChange(false));
  // The switch must never show a value the store does not hold.
  expect(getTaskFinishedReminders()).toBe(true);
  expect(toggle("notifications.taskFinished").props.value).toBe(true);
  expect(strings()).toContain("notifications.saveFailed");
  setItem.mockRestore();
});

test("the official-account entry stays reachable while the desktop is offline", async () => {
  // Following an account needs no connection, so a regression that adds a
  // `disabled` here would strand the entry exactly when the user has no desktop
  // at hand. Inspect the Pressable the row renders — that is what decides
  // whether a tap goes through — rather than the SettingsLink element's props.
  await remountPhone();
  const row = () => tree.root.findAll(node =>
    node.props.accessibilityLabel === "desktopSettings.followAccount"
    && node.props.accessibilityRole === "button")[0]!;
  expect(row().props.disabled).toBe(false);
  expect(row().props.accessibilityState.disabled).toBe(false);

  act(() => link("desktopSettings.followAccount").props.onPress());
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("desktopSettings.followAccount");

  // Now take the desktop away and confirm the row is still usable.
  mockRemote.desktopOnline = false;
  await act(async () => { tree = create(createElement(SettingsScreen, props)); });
  expect(row().props.disabled).toBe(false);
  expect(row().props.accessibilityState.disabled).toBe(false);
});

const texts = () => tree.root.findAllByType(Text).map(node => node.props.children);
/** The string children only: a text node may hold an interpolated element. */
const strings = () => texts().filter((child): child is string => typeof child === "string");
/**
 * The machine mark each surface draws.
 *
 * Resolved through `peerIconId`, because that is what the glyph draws: a
 * machine with no icon of its own is handed `undefined` and draws the default.
 */
const glyphIds = () => tree.root.findAll(node => String(node.type) === "PeerIconGlyph").map(node => peerIconId(node.props.id));
const radio = (tier: string) => tree.root.findAll(node =>
  node.props.accessibilityRole === "radio" && node.props.accessibilityLabel === tier)[0]!;
/** Fresh mount: `useDesktopResource` only re-reads when its inputs change, so a
 * test that needs a *failed* read has to remount rather than `update`. */
async function remount() {
  act(() => tree.unmount());
  await act(async () => { tree = create(createElement(SettingsScreen, deviceProps)); });
}
/** Fresh mount of the phone's own screen, which is what `props` describes. */
async function remountPhone() {
  act(() => tree.unmount());
  await act(async () => { tree = create(createElement(SettingsScreen, props)); });
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(yes => { resolve = yes; });
  return { promise, resolve };
}

test("each preference switch writes its own field and nothing else", async () => {
  await openSkills();
  await act(async () => toggle("desktopSettings.autoUpgradeSkills").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ autoUpgradeSkills: false });
  await act(async () => toggle("desktopSettings.skillRecommend").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ skillRecommend: false });
  // Each write re-read the desktop, so the switches show the stored values.
  expect(mockRemote.getDesktopSettings).toHaveBeenCalledTimes(3);
  expect(stored).toMatchObject({ autoUpgradeSkills: false, skillRecommend: false });
});

test("a refused preference write is reported, and the page still re-reads the desktop", async () => {
  await openReply();
  mockRemote.updateDesktopSettings.mockRejectedValueOnce(new Error("desktop busy"));
  await act(async () => toggle("desktopSettings.autoTitleFirstTurn").props.onChange(false));
  expect(texts()).toContain("desktopSettings.saveFailed");
  // The read-back is deliberate: a lost reply can still follow a successful
  // save, so the page must not guess which side failed.
  expect(mockRemote.getDesktopSettings).toHaveBeenCalledTimes(2);
  // A later successful write clears the notice.
  await act(async () => toggle("desktopSettings.autoTitleFirstTurn").props.onChange(true));
  expect(texts()).not.toContain("desktopSettings.saveFailed");
});

test("a preference switch cannot write while the desktop is unreachable", async () => {
  await openReply();
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(false);
  mockRemote.desktopOnline = false;
  // The page is already mounted; a disconnect re-renders it rather than
  // remounting, which is the state a tap racing the disconnect sees.
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  expect(toggle("desktopSettings.autoTitleFirstTurn").props.disabled).toBe(true);
  // A tap that races the disconnect must not queue a write the desktop will
  // apply once it reconnects.
  await act(async () => toggle("desktopSettings.autoTitleFirstTurn").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("an approval tier cannot be written while the desktop is unreachable", async () => {
  await openPermission();
  mockRemote.desktopOnline = false;
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  // The tier radios stay tappable (the page explains the offline state), so
  // the guard — not a disabled prop — is what stops the write.
  await act(async () => radio("approvalTier.sandbox").props.onPress());
  expect(mockRemote.setApprovalTier).not.toHaveBeenCalled();
});

test("a second tier tap while the first write is in flight writes once", async () => {
  await openPermission();
  const pending = deferred<void>();
  mockRemote.setApprovalTier.mockReturnValueOnce(pending.promise);
  await act(async () => { void radio("approvalTier.sandbox").props.onPress(); });
  expect(mockRemote.setApprovalTier).toHaveBeenCalledTimes(1);
  // The row is still pressable until the reply lands; a second tap must not
  // queue another write, or the desktop ends up with the tier of the last tap
  // while the UI shows the first.
  await act(async () => radio("approvalTier.off").props.onPress());
  expect(mockRemote.setApprovalTier).toHaveBeenCalledTimes(1);
  expect(mockRemote.setApprovalTier).toHaveBeenCalledWith("sandbox");
  await act(async () => { pending.resolve(); });
});

test("choosing an approval tier writes it and reports a refusal", async () => {
  await openPermission();
  expect(radio("approvalTier.manual").props.accessibilityState.checked).toBe(true);
  await act(async () => radio("approvalTier.sandbox").props.onPress());
  expect(mockRemote.setApprovalTier).toHaveBeenCalledWith("sandbox");
  expect(mockRemote.setApprovalTier).toHaveBeenCalledTimes(1);
  mockRemote.setApprovalTier.mockRejectedValueOnce(new Error("denied"));
  await act(async () => radio("approvalTier.off").props.onPress());
  expect(texts()).toContain("desktopSettings.saveFailed");
});

test("the models page retries its own read from its notice", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // Both reads the page depends on fail: the settings snapshot it edits and the
  // model catalogue it lists.
  mockRemote.getDesktopSettings.mockRejectedValueOnce(new Error("offline"));
  mockRemote.listSettingsModels.mockRejectedValueOnce(new Error("offline"));
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  expect(texts()).toContain("desktopSettings.loadFailed");
  mockRemote.getDesktopSettings.mockClear();
  mockRemote.listSettingsModels.mockClear();
  // The page notice and the list header each own one of those reads.
  const retries = tree.root.findAllByType(Button).filter(node => node.props.label === "common.retry");
  expect(retries).toHaveLength(2);
  await act(async () => { for (const retry of retries) retry.props.onPress(); await Promise.resolve(); });
  expect(mockRemote.getDesktopSettings).toHaveBeenCalledTimes(1);
  expect(mockRemote.listSettingsModels).toHaveBeenCalledTimes(1);
  expect(texts()).not.toContain("desktopSettings.loadFailed");
});

test("a per-model switch and a folded group both write the desktop's hidden set", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  // "one/same" is stored hidden; switching it back on removes just that one, and
  // leaves the enabled list as it was (this model was never a platform model).
  await act(async () => modelSwitches()[0]!.props.onChange(true));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ hiddenModels: ["other/hidden"], enabledModels: [] });
  await act(async () => group("One").props.onPress());
  expect(group("One").props.accessibilityState.expanded).toBe(false);
  // Folding a group twice is idempotent in the end state: the second tap opens
  // it again rather than leaving a stale "folded" entry behind.
  await act(async () => group("One").props.onPress());
  expect(group("One").props.accessibilityState.expanded).toBe(true);
});

test("a platform model the catalogue does not recommend reads off until it is turned on", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // The shortened picker lists a platform model when it is recommended (or the
  // account's default); everything else waits for an explicit on.
  mockRemote.listSettingsModels.mockImplementation(async () => [
    { id: "kimi-k3.1-pro", provider: "future", label: "Kimi", recommended: true, isDefault: true },
    { id: "deepseek-v4-pro", provider: "future", label: "DeepSeek V4 Pro" },
  ]);
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  const byLabel = (label: string) => tree.root.findAllByType(SettingsSwitch)
    .find(node => node.props.label === label)!;
  expect(byLabel("Kimi").props.value).toBe(true);
  expect(byLabel("DeepSeek V4 Pro").props.value).toBe(false);

  // Turning it on is two writes in one patch: out of `hiddenModels`, and into
  // `enabledModels` — which is what makes the desktop's picker list it too.
  await act(async () => byLabel("DeepSeek V4 Pro").props.onChange(true));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({
    hiddenModels: ["one/same", "other/hidden"],
    enabledModels: ["future/deepseek-v4-pro"],
  });
  expect(byLabel("DeepSeek V4 Pro").props.value).toBe(true);
});

test("a desktop that predates the shortened picker is never sent its enabled list", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // The released v2.1.2 host answers without `enabledModels` and its settings
  // patch refuses unknown fields, so a write that carried the key failed whole
  // ("unknown field `enabledModels`", measured 2026-12-11). The snapshot's shape
  // is the contract: no key, no field.
  stored = { autoTitleFirstTurn: true, autoUpgradeSkills: true, autoConnectRemote: false, hiddenModels: ["other/hidden"] };
  mockRemote.listSettingsModels.mockImplementation(async () => [
    { id: "same", provider: "one" },
    { id: "deepseek-v4-pro", provider: "future", label: "DeepSeek V4 Pro" },
  ]);
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  const byLabel = (label: string) => tree.root.findAllByType(SettingsSwitch)
    .find(node => node.props.label === label)!;
  await act(async () => byLabel("DeepSeek V4 Pro").props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ hiddenModels: ["other/hidden", "future/deepseek-v4-pro"] });
});

test("an older desktop's rule lists a platform model it does not recommend", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // With no `enabledModels` in the snapshot the desktop predates the shortened
  // picker, and that picker listed every model it was given unless hidden. The
  // switch must say so instead of claiming a setting that desktop cannot store.
  stored = { autoTitleFirstTurn: true, autoUpgradeSkills: true, autoConnectRemote: false, hiddenModels: [] };
  mockRemote.listSettingsModels.mockImplementation(async () => [
    { id: "kimi-k3.1-pro", provider: "future", label: "Kimi", recommended: true, isDefault: true },
    { id: "deepseek-v4-pro", provider: "future", label: "DeepSeek V4 Pro" },
  ]);
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  const byLabel = (label: string) => tree.root.findAllByType(SettingsSwitch)
    .find(node => node.props.label === label)!;
  expect(byLabel("Kimi").props.value).toBe(true);
  expect(byLabel("DeepSeek V4 Pro").props.value).toBe(true);
});

test("a model the account's plan pays for reads on without being enabled", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // `future-free` is neither recommended nor enabled: only the plan puts it in
  // the picker, so the switch must not claim the reader turned it off.
  stored = { ...stored, hiddenModels: [], entitledModels: ["future-free"] };
  mockRemote.listSettingsModels.mockImplementation(async () => [
    { id: "future-free", provider: "future", label: "Future Free" },
  ]);
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  const row = tree.root.findAllByType(SettingsSwitch).find(node => node.props.label === "Future Free")!;
  expect(row.props.value).toBe(true);
  // And an explicit off still wins over the plan.
  await act(async () => row.props.onChange(false));
  expect(mockRemote.updateDesktopSettings).toHaveBeenLastCalledWith({ hiddenModels: ["future/future-free"], enabledModels: [] });
  expect(row.props.value).toBe(false);
});

test("a model switch cannot write before the desktop's settings have loaded", async () => {
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "provider_management_v1"]);
  // The model list arrives, but the settings snapshot it edits does not: the
  // rows are visible and the switch must refuse rather than write a partial set.
  mockRemote.getDesktopSettings.mockRejectedValue(new Error("offline"));
  await remount();
  await act(async () => link("desktopSettings.models").props.onPress());
  expect(modelSwitches()).toHaveLength(2);
  await act(async () => modelSwitches()[0]!.props.onChange(false));
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

test("upgrading every skill installs each upgrade exactly once, in catalogue order", async () => {
  installed = [
    { id: "skill", name: "Skill", description: "", version: "1.0.0" },
    { id: "other", name: "Other", description: "", version: "1.0.0" },
  ];
  mockRemote.listAvailableSkills.mockImplementation(async () => [
    { id: "skill", name: "Skill", description: "", latestVersion: "1.2.0" },
    { id: "other", name: "Other", description: "", latestVersion: "2.0.0" },
  ]);
  await act(async () => link("desktopSettings.skills").props.onPress());
  await flush();
  // Two installed skills are behind the catalogue; a skill with no installed
  // version is a fresh install, not an upgrade, so it is not in this batch.
  expect(button("desktopSettings.upgradeAll").props.disabled).toBe(false);
  await act(async () => { button("desktopSettings.upgradeAll").props.onPress(); await Promise.resolve(); });
  expect(jest.mocked(mockRemote.installSkill).mock.calls).toEqual([
    ["skill", "1.2.0"],
    ["other", "2.0.0"],
  ]);
  // The installed list is re-read once for the batch, not once per skill.
  expect(mockRemote.listInstalledSkills).toHaveBeenCalledTimes(2);
});

test("a second skill mutation during the upgrade batch is ignored", async () => {
  installed = [
    { id: "skill", name: "Skill", description: "", version: "1.0.0" },
    { id: "other", name: "Other", description: "", version: "1.0.0" },
  ];
  mockRemote.listAvailableSkills.mockImplementation(async () => [
    { id: "skill", name: "Skill", description: "", latestVersion: "1.2.0" },
    { id: "other", name: "Other", description: "", latestVersion: "2.0.0" },
  ]);
  await act(async () => link("desktopSettings.skills").props.onPress());
  await flush();
  const first = deferred<void>();
  mockRemote.installSkill.mockReturnValueOnce(first.promise);
  // The batch is running and its first install is unresolved; a single-skill
  // action tapped now must not start a second mutation against the same page.
  const upgrade = button("desktopSettings.upgrade").props.onPress;
  await act(async () => {
    button("desktopSettings.upgradeAll").props.onPress();
    // The page's single-skill action is tapped while the batch's first install
    // is still unresolved: it must not start a second mutation on the page.
    upgrade();
    await Promise.resolve();
  });
  expect(mockRemote.installSkill.mock.calls).toEqual([["skill", "1.2.0"]]);
  await act(async () => { first.resolve(); await Promise.resolve(); });
  // The batch then continues on its own to the second skill; the ignored tap is
  // still not a call of its own, so "skill" is installed exactly once.
  expect(mockRemote.installSkill.mock.calls).toEqual([
    ["skill", "1.2.0"],
    ["other", "2.0.0"],
  ]);
});

test("closing the skills page stops the remaining upgrade batch", async () => {
  installed = [
    { id: "skill", name: "Skill", description: "", version: "1.0.0" },
    { id: "other", name: "Other", description: "", version: "1.0.0" },
  ];
  mockRemote.listAvailableSkills.mockImplementation(async () => [
    { id: "skill", name: "Skill", description: "", latestVersion: "1.2.0" },
    { id: "other", name: "Other", description: "", latestVersion: "2.0.0" },
  ]);
  await act(async () => link("desktopSettings.skills").props.onPress());
  await flush();
  const first = deferred<void>();
  mockRemote.installSkill.mockReturnValueOnce(first.promise);
  await act(async () => { button("desktopSettings.upgradeAll").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.installSkill).toHaveBeenCalledTimes(1);
  // The page closes while the first install is still in flight; the operations
  // authorized for it must not carry over to whatever the user opens next.
  act(() => tree.unmount());
  await act(async () => { first.resolve(); await Promise.resolve(); });
  expect(mockRemote.installSkill).toHaveBeenCalledTimes(1);
});

test("the skills page retries both reads and reports a refused removal", async () => {
  mockRemote.listInstalledSkills.mockRejectedValueOnce(new Error("offline"));
  await act(async () => link("desktopSettings.skills").props.onPress());
  await flush();
  expect(texts()).toContain("desktopSettings.loadFailed");
  mockRemote.listInstalledSkills.mockClear();
  mockRemote.listAvailableSkills.mockClear();
  await act(async () => { button("common.retry").props.onPress(); await Promise.resolve(); });
  expect(mockRemote.listInstalledSkills).toHaveBeenCalledTimes(1);
  expect(mockRemote.listAvailableSkills).toHaveBeenCalledTimes(1);
  expect(texts()).not.toContain("desktopSettings.loadFailed");
  // A desktop that declines the removal must not be reported as removed.
  mockRemote.uninstallSkill.mockResolvedValueOnce(false);
  act(() => button("desktopSettings.uninstall").props.onPress());
  await act(async () => { button("desktopSettings.remove").props.onPress(); await Promise.resolve(); });
  expect(texts()).toContain("desktopSettings.skillFailed");
  // Backing out of the confirmation arms nothing.
  mockRemote.uninstallSkill.mockClear();
  act(() => button("desktopSettings.uninstall").props.onPress());
  await act(async () => button("chat.cancel").props.onPress());
  expect(texts()).not.toContain("desktopSettings.confirmRemove: Skill");
  expect(mockRemote.uninstallSkill).not.toHaveBeenCalled();
});

test("switching to the installed tab keeps the catalogue rows reachable", async () => {
  await act(async () => link("desktopSettings.skills").props.onPress());
  await flush();
  await act(async () => button("desktopSettings.available").props.onPress());
  await flush();
  expect(button("desktopSettings.install")).toBeDefined();
  await act(async () => button("desktopSettings.installed").props.onPress());
  await flush();
  expect(button("desktopSettings.upgrade")).toBeDefined();
  expect(button("desktopSettings.install")).toBeUndefined();
});

test("task management is gated by the desktop's capability and opens the page", async () => {
  expect(link("desktopSettings.tasks").props.disabled).toBe(false);

  // An older desktop that never declared tasks_v1 cannot open the page.
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(link("desktopSettings.tasks").props.disabled).toBe(true);
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("desktopSettings.updateDesktop");

  // Once the desktop declares it, the entry opens the page and hands it the
  // connection state and the desktop's settings (the task form's model list is
  // the user's enabled models) it needs.
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "tasks_v1"]);
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  await act(async () => link("desktopSettings.tasks").props.onPress());
  expect(tasksPageProps).toMatchObject({ desktopOnline: true });
  expect(tasksPageProps!.settings).toBeDefined();
});

// The system back gesture and the header arrow both call the stack's `goBack`.
// A page with levels of its own registers one, and it must consume the step
// first: swiping out of an open task returns to the task list, not to the
// settings home.
test("asks the open page to leave a level before popping the route", async () => {
  mockRemote.desktopOnline = true;
  mockRemote.capabilities = new Set(["desktop_settings_v1", "skill_management_v1", "tasks_v1"]);
  // The stack's `goBack` is the handle the modal's back gesture calls, so the
  // test drives the same entry point the phone does.
  const handle: { current: SettingsScreenHandle | null } = { current: null };
  await act(async () => tree.update(createElement(SettingsScreen, { ...deviceProps, ref: handle })));
  await act(async () => link("desktopSettings.tasks").props.onPress());

  // The page registers how to leave its own level; here it reports that it
  // consumed the step (as it does while a task is open).
  let asked = 0;
  await act(async () => tasksPageProps!.onBackLevel!({ goBack: () => { asked += 1; return true; } }));
  await act(async () => handle.current!.goBack());
  expect(asked).toBe(1);
  // Still on Tasks: the route was not popped.
  expect(tasksPageProps).not.toBeNull();

  // With nothing open the page declines, and the stack pops to the settings home.
  await act(async () => tasksPageProps!.onBackLevel!({ goBack: () => false }));
  await act(async () => handle.current!.goBack());
  expect(asked).toBe(1);
  expect(link("desktopSettings.tasks")).toBeDefined();
});

test("task management is unavailable while the desktop is offline", async () => {
  mockRemote.desktopOnline = false;
  await act(async () => tree.update(createElement(SettingsScreen, deviceProps)));
  expect(link("desktopSettings.tasks").props.disabled).toBe(true);
});

/** Fresh mount of one paired device's page. */
async function mountDevice(deviceId: string) {
  act(() => tree.unmount());
  await act(async () => { tree = create(createElement(SettingsScreen, { ...props, deviceId })); });
}

/**
 * A machine's settings are read and written over that machine's own connection,
 * which it keeps while the phone reads another one (see `DesktopScope`). So a
 * device page has no connection step to perform: the rows are there when it
 * opens, whichever machine is the one the phone happens to be reading, and
 * nothing about opening it moves the phone.
 */
test("a device page reads the machine it names, with no connection step", async () => {
  await mountDevice("other-desktop");
  expect(link("desktopSettings.permission")).toBeDefined();
  expect(link("desktopSettings.models")).toBeDefined();
  expect(link("desktops.connect")).toBeUndefined();
  expect(texts()).not.toContain("desktops.connectHint");
  // Reading a machine is not choosing it: which machine the phone is reading
  // changes where a conversation is opened, not on a settings page.
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
  expect(mockRemote.updateDesktopSettings).not.toHaveBeenCalled();
});

/**
 * A machine that is not answering cannot be configured — its settings are read
 * from it, not from a local copy — and the page says which machine and why,
 * rather than drawing rows that would write somewhere else.
 */
test("a machine that is not answering disables its rows and says so", async () => {
  mockRemote.desktopOnline = false;
  mockRemote.getDesktopSettings.mockClear();
  await mountDevice("other-desktop");
  expect(texts()).toContain("desktopSettings.offline");
  expect(link("desktopSettings.models").props.disabled).toBe(true);
  expect(link("desktopSettings.providers").props.disabled).toBe(true);
  expect(mockRemote.getDesktopSettings).not.toHaveBeenCalled();
});

test("automatic review is offered only by capable desktops with a working sandbox", async () => {
  await openPermission();
  expect(tree.root.findAllByProps({ accessibilityLabel: "approvalTier.auto" })).toHaveLength(0);
  mockRemote.capabilities.add("auto_approval_v1");
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  await act(async () => radio("approvalTier.auto").props.onPress());
  expect(mockRemote.setApprovalTier).toHaveBeenCalledWith("auto");
  mockRemote.sandboxAvailable = false;
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  expect(tree.root.findAllByProps({ accessibilityLabel: "approvalTier.auto" })).toHaveLength(0);
});

test("limited protection keeps the usual approval choices and only adds the upgrade hint", async () => {
  mockRemote.sandboxCode = "available_write_only";
  mockRemote.capabilities.add("auto_approval_v1");
  await openPermission();
  expect(texts()).toContain("approvalTier.upgrade");
  // React Native forwards these props through multiple wrapper nodes. Select
  // the actual radio control, then verify that limited protection stays usable.
  expect(radio("approvalTier.sandbox").props.disabled).toBe(false);
  expect(radio("approvalTier.auto").props.disabled).toBe(false);
  await act(async () => radio("approvalTier.sandbox").props.onPress());
  expect(mockRemote.setApprovalTier).toHaveBeenLastCalledWith("sandbox");
  await act(async () => radio("approvalTier.auto").props.onPress());
  expect(mockRemote.setApprovalTier).toHaveBeenLastCalledWith("auto");
  mockRemote.sandboxAvailable = false;
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  expect(texts()).not.toContain("approvalTier.upgrade");
});

// The policy link sits on the phone's own page — the one screen that is there
// before any desktop is paired — so it is reachable whatever the machines are
// doing, and it opens in the app's current language.
test("opens the privacy policy from the phone's own page", async () => {
  const open = jest.spyOn(Linking, "openURL").mockResolvedValue(undefined);
  try {
    mockLanguage = "zh-Hans";
    await act(async () => { tree = create(createElement(SettingsScreen, props)); });
    await flush();
    const link = tree.root.findAll(node => node.props.accessibilityRole === "link"
      && node.props.accessibilityLabel === "common.privacyPolicy"
      && typeof node.props.onPress === "function");
    expect(link.length).toBeGreaterThan(0);
    await act(async () => link[0]!.props.onPress());
    // 双语页面，按 App 当前语言打开对应那一半。
    expect(open).toHaveBeenCalledWith("https://future-os.cn/privacy-mobile.html?lang=zh");
  } finally {
    open.mockRestore();
  }
});

// The home's search: a filter over the level it sits on. Typing narrows the
// list in place, and a result is the row the reader would have tapped anyway —
// so it must open the page *and* name it, and it must never reach past its own
// level (a phone query cannot offer a paired machine's page).
const searchBox = () => input("desktopSettings.search");
const search = async (text: string) => act(async () => searchBox().props.onChangeText(text));
const back = () => tree.root.findAll(node => node.props.accessibilityLabel === "common.back" && typeof node.props.onPress === "function")[0]!;

test("a device search finds a row inside a page and opens that page", async () => {
  await search("desktopSettings.archiveRunLogCleanup");

  // The result carries the page it lives on, so two rows with the same wording
  // stay apart.
  const result = link("desktopSettings.archiveRunLogCleanup");
  expect(result.props.description).toBe("desktopSettings.storage");
  // The sections give way to the results while a query is live.
  expect(link("desktopSettings.permission")).toBeUndefined();

  await act(async () => result.props.onPress());
  // On the page itself: its switches, and its header.
  expect(toggle("desktopSettings.archiveRunLogCleanup")).toBeDefined();
  expect(strings()).toContain("desktopSettings.storage");

  // Coming back shows the home again, not the filter it was left with.
  act(() => back().props.onPress());
  expect(searchBox().props.value).toBe("");
  expect(link("desktopSettings.permission")).toBeDefined();
});

test("a page name is answered with the page, once", async () => {
  await search("desktopSettings.storage");
  // One row, and no page name repeated under it.
  expect(link("desktopSettings.storage").props.description).toBeUndefined();
  expect(link("desktopSettings.archiveRunLogCleanup")).toBeUndefined();
  await act(async () => link("desktopSettings.storage").props.onPress());
  expect(toggle("desktopSettings.autoArchive")).toBeDefined();
});

test("a query with no match says so instead of showing an empty list", async () => {
  await search("desktopSettings.nothingLikeThis");
  expect(strings()).toContain("desktopSettings.searchEmpty");
  expect(link("desktopSettings.permission")).toBeUndefined();
});

test("the phone's own search offers only the phone's own pages", async () => {
  await remountPhone();
  await search("approvalTier.title");
  expect(strings()).toContain("desktopSettings.searchEmpty");

  await search("appearance.theme");
  expect(link("appearance.theme").props.description).toBe("desktopSettings.appearance");
  await act(async () => link("appearance.theme").props.onPress());
  expect(strings()).toContain("appearance.theme");
});

test("a machine with nothing openable offers no search box at all", async () => {
  mockRemote.desktopOnline = false;
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  expect(searchBox()).toBeUndefined();

  // Another device driving it: the home keeps the takeover and nothing else.
  mockRemote.desktopOnline = true;
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  await act(async () => { tree.update(createElement(SettingsScreen, deviceProps)); });
  expect(searchBox()).toBeUndefined();
});
