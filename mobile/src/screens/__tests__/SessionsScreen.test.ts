import { Children, createElement, type ComponentProps, type MutableRefObject, type ReactElement, type ReactNode } from "react";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";
import {
  ActivityIndicator,
  Modal,
  Platform,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";
import { ChevronRight } from "lucide-react-native";
import { Button } from "../../components/Button";
import { DialogSurface } from "../../components/DialogSurface";
import { SessionsScreen } from "../SessionsScreen";
import { CouncilHomeEntry } from "../../features/council/HomeEntry";
import { useSessionCatalog } from "../../remote/useSessionCatalog";
import type { RemoteClient } from "../../remote/client";
import { SessionList } from "../SessionList";
import { SessionListActions } from "../SessionListActions";
import { DesktopPicker } from "../DesktopPicker";
import { ActionMenu } from "../../components/ActionMenu";
import type { MachineStatus, MachineSummary } from "../../remote/desktopStatus";
import { RenameModal } from "../../features/chat/components/RenameModal";
import { DisconnectedScreen } from "../DisconnectedScreen";
import { connectionPresentation } from "../../remote/connectionPresentation";
import { StandbyScreen } from "../StandbyScreen";
import { SettingsLink } from "../../features/settings/SettingsPrimitives";
import { SettingsScreen } from "../../features/settings/SettingsScreen";
import { checkForUpdate } from "../../update/update";
import { promptUpgrade } from "../../update/prompt";

let mockDimensions = { width: 320, height: 640, scale: 1, fontScale: 1 };
const mockRemote = {
  desktops: [
    { desktopId: "desktop_1", pairId: "p1", name: "A very long desktop name" },
    { desktopId: "desktop_2", pairId: "p2" },
  ],
  credentials: { pairId: "p1", expectedDesktopId: "desktop_1" },
  workspaces: [] as { id: string; name: string; path?: string; archived?: boolean }[],
  // The active machine's catalogue. The header's batch entry reads it to decide
  // whether a selection has anything to hold, so it is part of the screen's
  // contract with the provider even when nothing is paired yet.
  sessions: [] as {
    sessionId: string;
    threadId: string;
    title: string;
    mode?: "chat" | "workspace";
    workspaceId?: string;
    pinned?: boolean;
    streaming: boolean;
  }[],
  connectionPresentation: { level: "connected", titleKey: "connection.connected", hintKey: "connection.offlineHint" },
  desktopOnline: true,
  capabilities: new Set(["desktop_settings_v1", "skill_management_v1", "workspace_create_v1"]),
  desktopSettingsRevision: 0,
  skillsRevision: 0,
  getDesktopSettings: jest.fn(async () => ({
    autoUpgradeSkills: true, autoTitleFirstTurn: true, autoConnectRemote: true, hiddenModels: [],
    // The archiving notice counts as answered by default, so a case that is not
    // about it archives straight through as it did before the notice existed.
    archiveRunLogCleanup: true, archiveRunLogNoticeSeen: true,
  })),
  listSettingsModels: jest.fn(async () => []),
  listInstalledSkills: jest.fn(async () => []),
  listAvailableSkills: jest.fn(async () => []),
  sandboxAvailable: true,
  approvalTier: "manual",
  newConversation: jest.fn(),
  // Opening a run's conversation from the settings stack lands back here as a
  // selection on the current machine.
  selectSession: jest.fn(async (_sessionId: string) => {}),
  newConversationOn: jest.fn(async (_desktopId: string, _mode?: string, _workspaceId?: string) => {}),
  reconnect: jest.fn(),
  takeControl: jest.fn(async () => {}),
  setSessionPinned: jest.fn(async (_sessionId: string, _threadId: string, _pinned: boolean) => {}),
  archiveSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
  restoreSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
  archiveWorkspace: jest.fn(async (_workspaceId: string) => {}),
  restoreWorkspace: jest.fn(async (_workspaceId: string) => {}),
  unpair: jest.fn(async () => {}),
  rename: jest.fn(async () => {}),
  generateTitle: jest.fn(async () => {}),
  deleteSession: jest.fn(async () => {}),
  setWorkspacePinned: jest.fn(async () => {}),
  renameWorkspace: jest.fn(async () => {}),
  deleteWorkspace: jest.fn(async () => {}),
  createWorkspace: jest.fn(async (_path: string, _name: string) => ({ id: "w9", name: "New", path: "/host/new" })),
  switchDesktop: jest.fn(async (_desktopId: string) => {}),
  refreshWorkspaces: jest.fn(async () => {}),
  refreshModels: jest.fn(async () => {}),
  clearError: jest.fn(),
  // The archive notice records its answer on the owning machine, so the
  // screen needs the write even in the cases that never answer it.
  updateDesktopSettings: jest.fn(async (_patch: Record<string, unknown>) => {}),
  phase: "connected" as string,
  hasConnectedContent: true,
  error: null as string | null,
  presence: null as {
    reason?: string;
    control?: "active" | "standby";
    holder?: { name?: string } | null;
  } | null,
  catalogs: null as unknown,
};
jest.mock("react-native", () => {
  const actual = jest.requireActual("react-native");
  return new Proxy(actual, {
    get: (target, key) => key === "useWindowDimensions" ? () => mockDimensions : Reflect.get(target, key),
  });
});
jest.mock("../../remote/RemoteContext", () => {
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const React = require("react");
  return {
    DesktopScope: ({ children }: { children?: unknown }) => React.createElement(React.Fragment, null, children),
    useRemoteControls: () => mockRemote,
    useRemote: () => mockRemote,
  };
});
const mockCatalogs = {
  // A machine's catalogue as the merged list reads it: rows with the machine
  // that owns them, so the tests can say which machine's rows are on screen.
  catalogs: [] as {
    desktopId: string;
    label: string;
    status: MachineStatus;
    sessions: { sessionId: string; threadId: string; title: string; streaming: boolean }[];
  }[],
  machines: [] as MachineSummary[],
  refresh: jest.fn(async () => {}),
  reconnect: jest.fn(async () => {}),
  commandsFor: jest.fn(() => null) as jest.Mock,
  takeControlFor: jest.fn(async (_desktopId: string) => {}),
  readWorkspaces: jest.fn(async (_desktopId: string) => [] as { id: string; name: string; path: string }[]),
};
// The reader of every other machine's catalogue now comes from the provider,
// where each machine's runtime lives, rather than from a hook of this screen.
mockRemote.catalogs = mockCatalogs;
jest.mock("../SessionList", () => ({ SessionList: () => null }));
jest.mock("../../i18n/LanguageSettings", () => ({ LanguageSettings: () => null }));
jest.mock("../../update/prompt", () => ({ promptUpgrade: jest.fn() }));
jest.mock("../../update/update", () => ({ checkForUpdate: jest.fn() }));
jest.mock("lucide-react-native", () => Object.fromEntries(
  ["Archive", "ArrowLeft", "ChevronLeft", "ChevronRight", "ChevronDown", "Check", "Folder", "Layers", "LayoutGrid", "ListChecks", "LogOut", "MessageCircle", "Monitor", "MonitorOff", "MoreHorizontal", "Plus", "Pin", "Pencil", "Search", "Trash2", "Settings", "Unplug", "X"].map(name => [name, name]),
));
jest.mock("react-native-safe-area-context", () => ({
  SafeAreaView: "SafeAreaView",
  useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }),
}));
// The machine a string names is one of the options it is given — an action
// sheet's heading, the new-conversation step's title — so the mock keeps it:
// naming the wrong machine must fail an expectation rather than read as a bare
// key.
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { name?: string }) =>
      options?.name ? `${key}:${options.name}` : key,
    i18n: { language: "en" },
  }),
}));

let tree: ReactTestRenderer;
const onManageDesktops = jest.fn();
const button = (label: string) => tree.root.findAll(node =>
  node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
)[0]!;
/**
 * The device trigger above the list.
 *
 * Its accessible name now carries what the list is showing and how the phone
 * stands — the dot it wears is the only other way to learn the last part, and a
 * screen reader cannot read a colour — so it is found by the label's beginning
 * rather than by equality.
 */
const pickerButton = () => tree.root.findAll(node =>
  typeof node.props.onPress === "function"
  && String(node.props.accessibilityLabel ?? "").startsWith("desktops.pickerLabel"),
)[0]!;
/**
 * The action sheet that is actually up.
 *
 * The header carries one of its own now (the list's tools), and a closed sheet
 * is still in the tree — so "the sheet" has to mean the visible one rather than
 * whichever was rendered first.
 */
const visibleMenu = () => {
  // Both sheets are always in the tree; a tapped item closes its own before the
  // test can read it, so the open one is preferred and the conversation's own
  // sheet (rendered first, above the header) is the fallback.
  const menus = tree.root.findAllByType(ActionMenu);
  return menus.find(node => node.props.visible) ?? menus[0]!;
};
beforeEach(() => {
  jest.clearAllMocks();
  mockDimensions = { width: 320, height: 640, scale: 1, fontScale: 1 };
  mockRemote.workspaces = [];
  act(() => { tree = create(createElement(SessionsScreen, { onManageDesktops })); });
});
afterEach(() => act(() => tree.unmount()));

/**
 * The device header keeps its two guarantees from before the picker became a
 * dropdown: a real touch target on a small phone, and real gutters so the
 * selector does not collide with the connection badge beside it.
 */
test("device header has real gutters and a non-shrinking touch target on a small phone", () => {
  const selector = pickerButton();
  const style = StyleSheet.flatten(selector.props.style({ pressed: false }));
  expect(style.minHeight).toBeGreaterThanOrEqual(44);
  expect(style.minWidth).toBe(0);
  // The picker renders its own modal alongside the trigger, so the header is
  // found by walking up to the nearest ancestor that actually defines gutters —
  // asserting on a fixed number of parents would break the next time the
  // picker grows a wrapper.
  let header = selector.parent;
  while (header && StyleSheet.flatten(header.props?.style)?.paddingHorizontal === undefined) {
    header = header.parent;
  }
  expect(StyleSheet.flatten(header?.props.style).paddingHorizontal).toBe(16);
  // The status dot is part of this trigger now, not a control beside it: the
  // header gives up one touch target over what it had, and there is one thing to
  // tap when the dot says something is wrong. It is the picker's own child, so
  // the two cannot drift apart again.
  expect(tree.root.findByType(DesktopPicker).findAll(node =>
    typeof node.type === "string" && node.props.testID === "connection-dot")).toHaveLength(1);
  expect(tree.root.findByType(DesktopPicker).props.active).toBe(true);
  // Opening the picker is the selector's own action now; managing pairings moved
  // into the picker's list, which is where someone looking for another desktop
  // will be. Rendering it must not throw (the mocked icon set is the reason a
  // missing export would show up here rather than in the app).
  act(() => selector.props.onPress());
  expect(onManageDesktops).not.toHaveBeenCalled();
  expect(tree.root.findAllByType(DesktopPicker).length).toBe(1);
});

test("the picker offers every paired desktop plus the merged option", () => {
  const picker = tree.root.findByType(DesktopPicker);
  expect(picker.props.desktops.map((desktop: { desktopId: string }) => desktop.desktopId))
    .toEqual(["desktop_1", "desktop_2"]);
  // Defaults to the merged list so a user with several pairings sees them all
  // without having to discover the picker first.
  expect(picker.props.filter).toEqual({ kind: "all" });
  act(() => picker.props.onChange({ kind: "desktop", desktopId: "desktop_2" }));
  expect(tree.root.findByType(DesktopPicker).props.filter)
    .toEqual({ kind: "desktop", desktopId: "desktop_2" });
});

test("Council is only in More, but its startup check runs before opening the menu", async () => {
  const onOpenCouncil = jest.fn();
  const onCouncilStartup = jest.fn();
  const request = jest.fn(async () => ({ signedIn: true, enabled: true, scopeId: "account", briefKeys: ["item"] }));
  const desktops = mockRemote.desktops;
  const entry = () => tree.root.findAllByProps({ testID: "open-council" });
  jest.useFakeTimers();
  try {
    mockRemote.desktops = desktops.slice(0, 1);
    Object.assign(mockRemote, { desktopReadable: true, councilRequest: request });
    mockRemote.capabilities.add("council_v1");
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops, onOpenCouncil, onCouncilStartup })));
    await act(async () => { jest.advanceTimersByTime(1); });
    expect(onCouncilStartup).toHaveBeenCalledTimes(1);
    expect(entry()).toHaveLength(0);
    act(() => button("sessions.listActions").props.onPress());
    expect(visibleMenu().findAllByProps({ testID: "council-menu-label" })[0]!.props.children).toBe("Council");
    expect(visibleMenu().findAllByProps({ testID: "council-waiting" })).toHaveLength(0);
    expect(visibleMenu().findAllByProps({ testID: "council-startup-shortcut" }).length).toBeGreaterThan(0);
    act(() => entry()[0]!.props.onPress());
    expect(onOpenCouncil).toHaveBeenCalledWith("desktop_1");
    expect(tree.root.findAllByType(ActionMenu).every(menu => !menu.props.visible)).toBe(true);
    expect(request).toHaveBeenCalledTimes(1);
  } finally {
    mockRemote.desktops = desktops;
    mockRemote.capabilities.delete("council_v1");
    Reflect.deleteProperty(mockRemote, "desktopReadable");
    Reflect.deleteProperty(mockRemote, "councilRequest");
    jest.useRealTimers();
  }
});

test("the Council shortcut follows the list filter, never offers a peer for launch and leaves covered screens alone", () => {
  const onOpenCouncil = jest.fn();
  const onCouncilStartup = jest.fn();
  const onInteract = jest.fn();
  const render = (active: boolean) => act(() => tree.update(createElement(SessionsScreen, {
    onManageDesktops, active, onOpenCouncil, onCouncilStartup, onInteract,
  })));
  const entries = () => tree.root.findAllByType(CouncilHomeEntry);
  expect(entries()).toHaveLength(0);
  render(true);
  expect(entries()[0]!.props).toMatchObject({ desktopId: "desktop_1", all: true, onStartup: onCouncilStartup, onInteract });
  expect(tree.root.findByType(SessionListActions).props.council.onOpen).toBe(onOpenCouncil);
  act(() => tree.root.findByType(DesktopPicker).props.onChange({ kind: "desktop", desktopId: "desktop_2" }));
  expect(onInteract).toHaveBeenCalledTimes(1);
  expect(entries()[0]!.props).toMatchObject({ desktopId: "desktop_2", all: false, onStartup: undefined });
  render(false);
  expect(entries()).toHaveLength(0);
  render(true);
  expect(entries()[0]!.props.desktopId).toBe("desktop_2");
  act(() => button("sessions.settings").props.onPress());
  expect(entries()).toHaveLength(0);
  act(() => tree.root.findByType(SettingsScreen).props.onClose());
  expect(entries()[0]!.props.desktopId).toBe("desktop_2");
  act(() => tree.root.findByType(DesktopPicker).props.onChange({ kind: "desktop", desktopId: "desktop_1" }));
  expect(entries()[0]!.props).toMatchObject({ desktopId: "desktop_1", all: false, onStartup: onCouncilStartup });
  act(() => tree.root.findByType(DesktopPicker).props.onChange({ kind: "all" }));
  expect(entries()[0]!.props.all).toBe(true);
  const desktops = mockRemote.desktops;
  try {
    mockRemote.desktops = desktops.slice(0, 1);
    render(true);
    expect(entries()[0]!.props).toMatchObject({ desktopId: "desktop_1", all: false, onStartup: onCouncilStartup });
  } finally { mockRemote.desktops = desktops; }
  expect(onOpenCouncil).not.toHaveBeenCalled();
  expect(onCouncilStartup).not.toHaveBeenCalled();
});

test("the picker can be dismissed without choosing a desktop", () => {
  const pickerModal = () => tree.root.findByType(DesktopPicker).findAllByType(Modal)[0]!;
  // Nothing to dismiss while the list is shut, so the close button the user
  // reaches for only exists once the picker is open.
  expect(pickerModal().props.visible).toBe(false);
  act(() => pickerButton().props.onPress());
  const open = pickerModal();
  expect(open.props.visible).toBe(true);
  const close = open.findAll(node =>
    node.props.accessibilityLabel === "common.close" && typeof node.props.onPress === "function",
  )[0]!;
  act(() => close.props.onPress());
  expect(pickerModal().props.visible).toBe(false);
  // Backing out is not a choice: the list still shows every desktop.
  expect(tree.root.findByType(DesktopPicker).props.filter).toEqual({ kind: "all" });
});

/**
 * The picker's rows are the interaction. Each one commits a choice and closes
 * the sheet; driving `onChange` directly is what the screen does with a choice,
 * not what a user does to make one.
 */
test("each picker row commits its own choice and closes the sheet", () => {
  const picker = () => tree.root.findByType(DesktopPicker);
  const pickerModal = () => picker().findAllByType(Modal)[0]!;
  // The rows carry RADIO semantics (`accessibilityState.checked`), which is what a
  // single-choice list should expose; `selected` is the tab/toggle idiom and matches
  // nothing here.
  const rows = () => tree.root.findAll(node =>
    typeof node.props.onPress === "function" &&
    node.props.accessibilityState?.checked !== undefined);
  const labelOf = (row: ReactTestInstance) =>
    row.findAllByType(Text).flatMap(text => text.props.children as string[]).join("");
  const openPicker = () => act(() => pickerButton().props.onPress());

  // The merged option is a row like any other, and picking it is what closes the
  // sheet — the sheet is not a mode the user has to leave separately.
  openPicker();
  const all = rows().find(row => labelOf(row) === "desktops.filterAll")!;
  act(() => all.props.onPress());
  expect(picker().props.filter).toEqual({ kind: "all" });
  expect(pickerModal().props.visible).toBe(false);

  // A machine's row names that machine, and it is the choice that closes the
  // sheet.
  openPicker();
  const peer = rows().find(row => labelOf(row).includes("desktop_2"))!;
  act(() => peer.props.onPress());
  expect(tree.root.findByType(DesktopPicker).props.filter)
    .toEqual({ kind: "desktop", desktopId: "desktop_2" });
  expect(pickerModal().props.visible).toBe(false);

  // The system's own dismissal is the sheet's request-close, not a choice.
  openPicker();
  act(() => pickerModal().props.onRequestClose());
  expect(pickerModal().props.visible).toBe(false);
  expect(tree.root.findByType(DesktopPicker).props.filter)
    .toEqual({ kind: "desktop", desktopId: "desktop_2" });

  // Managing pairings is the sheet's last row: it closes the sheet and leaves
  // the screen, and it is a row rather than a tap outside the list.
  openPicker();
  const manage = tree.root.findAll(node =>
    typeof node.props.onPress === "function").find(node => {
    const texts = node.findAllByType(Text);
    return texts.length > 0 && texts.flatMap(text => text.props.children as string[])
      .join("") === "desktops.manage";
  })!;
  act(() => manage.props.onPress());
  expect(onManageDesktops).toHaveBeenCalledTimes(1);
  expect(pickerModal().props.visible).toBe(false);
});

/**
 * An empty list under a broken link still offers the one action that can fix it.
 *
 * The retry lives in the empty state the screen hands the list, and it is built
 * from the phone's own connection rather than the list's: a machine that is
 * answering keeps the list on screen, so this is the state a reader sees when
 * their own link is down while another machine still answers.
 */
test("the list's disconnected empty state carries a retry that reaches the connection", () => {
  const connected = mockRemote.connectionPresentation;
  const machines = mockCatalogs.machines;
  mockRemote.connectionPresentation = {
    level: "disconnected",
    titleKey: "connection.disconnected",
    hintKey: "connection.offlineHint",
  };
  // Another machine still answers, so the list stays on screen; the machine the
  // list is reading is the phone's own, and that one is down.
  mockCatalogs.machines = [{ desktopId: "desktop_2", label: "Office", active: false, status: "connected" }];
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    act(() => tree.root.findByType(DesktopPicker).props.onChange({
      kind: "desktop", desktopId: "desktop_1",
    }));

    // `findByType` types `props` loosely, so name both real types: the empty
    // slot is a rendered node (`SessionList`'s `empty: ReactNode`), and the
    // children drawn inside it are elements, the retry among them a `Button`.
    const empty = tree.root.findByType(SessionList).props.empty as ReactElement<{ children?: ReactNode }>;
    const children = Children.toArray(empty.props.children) as ReactElement<ComponentProps<typeof Button>>[];
    const retry = children.find((child) => child.props.label === "connection.retry")!;
    expect(retry.type).toBe(Button);
    act(() => retry.props.onPress());
    expect(mockRemote.reconnect).toHaveBeenCalled();
  } finally {
    mockRemote.connectionPresentation = connected;
    mockCatalogs.machines = machines;
  }
});

/**
 * One pairing, taken over: the list is not a list this phone can use.
 *
 * A taken-over machine answers every command with a refusal and blocks sending,
 * so drawing its conversations first asked the user to browse a page they could
 * not act on. The one thing that changes it is the takeover, so the page asks for
 * it directly — and the list's own "new conversation" affordance goes with it.
 */
test("a lone taken-over desktop replaces the list with the takeover", async () => {
  const desktops = mockRemote.desktops;
  const presence = mockRemote.presence;
  mockRemote.desktops = [desktops[0]!];
  mockRemote.presence = { control: "standby", holder: { name: "Lab MacBook Air" } };
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(tree.root.findAllByType(SessionList)).toHaveLength(0);
    const standby = tree.root.findByType(StandbyScreen);
    expect(standby.props.holder).toEqual({ name: "Lab MacBook Air" });
    expect(tree.root.findAll(node =>
      node.props.accessibilityLabel === "sessions.new" && typeof node.props.onPress === "function",
    )).toHaveLength(0);
    await act(async () => { await standby.props.onTakeControl(); });
    expect(mockRemote.takeControl).toHaveBeenCalledTimes(1);
  } finally {
    mockRemote.desktops = desktops;
    mockRemote.presence = presence;
  }
});

/**
 * A second pairing keeps the ordinary list: its rows are still this phone's,
 * and the badge already names the open machine's standby.
 */
test("a second paired desktop keeps the list while the open one is held", () => {
  const presence = mockRemote.presence;
  const machines = mockCatalogs.machines;
  mockRemote.presence = { control: "standby", holder: { name: "Office" } };
  // The other pairing answers, and nothing is driving it: its rows are what the
  // list has to draw, so the list stays.
  mockCatalogs.machines = [{
    desktopId: "desktop_2", label: "Lab", active: false, status: "connected", control: "active",
  }];
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(tree.root.findAllByType(StandbyScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(SessionList)).toHaveLength(1);
  } finally {
    mockRemote.presence = presence;
    mockCatalogs.machines = machines;
  }
});

/**
 * Every machine that answers is somebody else's, so there is nothing to draw.
 *
 * The merged list used to say "还没有对话" here — a machine full of conversations
 * reported as an empty one — and the settings pages said the desktop could not
 * be read. Both read as a broken phone when the truth is a waiting takeover.
 */
test("every answering machine taken over asks for the takeover instead of an empty list", () => {
  const presence = mockRemote.presence;
  const machines = mockCatalogs.machines;
  const catalogs = mockCatalogs.catalogs;
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  mockCatalogs.machines = [
    { desktopId: "desktop_2", label: "Lab", active: false, status: "connected", control: "standby" },
    { desktopId: "desktop_3", label: "Attic", active: false, status: "offline" },
  ];
  mockCatalogs.catalogs = [];
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(tree.root.findAllByType(SessionList)).toHaveLength(0);
    const standby = tree.root.findByType(StandbyScreen);
    expect(standby.props.holder).toEqual({ name: "Studio laptop" });
  } finally {
    mockRemote.presence = presence;
    mockCatalogs.machines = machines;
    mockCatalogs.catalogs = catalogs;
  }
});

/**
 * A machine someone else is driving has no rows of its own, so naming it must
 * not read as "this machine has no conversations".
 *
 * The rows left when control did — the host refuses this client every read and
 * sends it no snapshot — and the only way back is the takeover, on that
 * machine's own connection.
 */
test("naming a taken-over machine asks for the takeover instead of drawing an empty list", async () => {
  const machines = mockCatalogs.machines;
  mockCatalogs.machines = [
    {
      desktopId: "desktop_2",
      label: "Office",
      active: false,
      status: "connected",
      control: "standby",
      holder: { name: "Lab iPad" },
    },
  ];
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    act(() => tree.root.findByType(DesktopPicker).props.onChange({
      kind: "desktop", desktopId: "desktop_2",
    }));

    const empty = tree.root.findByType(SessionList).props.empty as ReactElement<
      ComponentProps<typeof StandbyScreen>
    >;
    expect(empty.type).toBe(StandbyScreen);
    expect(empty.props.holder).toEqual({ name: "Lab iPad" });

    await act(async () => { await empty.props.onTakeControl(); });
    expect(mockCatalogs.takeControlFor).toHaveBeenCalledWith("desktop_2");
  } finally {
    mockCatalogs.machines = machines;
  }
});

test("a lone desktop that still has control keeps the list", () => {
  const desktops = mockRemote.desktops;
  const presence = mockRemote.presence;
  mockRemote.desktops = [desktops[0]!];
  mockRemote.presence = { control: "active" };
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(tree.root.findAllByType(StandbyScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(SessionList)).toHaveLength(1);
  } finally {
    mockRemote.desktops = desktops;
    mockRemote.presence = presence;
  }
});

/**
 * A link that is down is not a machine someone else holds: the reconnect page
 * is the one that can get the phone anywhere at all, so it wins.
 */
test("a disconnected lone desktop keeps the reconnect page rather than the takeover", () => {
  const connected = mockRemote.connectionPresentation;
  const desktops = mockRemote.desktops;
  const presence = mockRemote.presence;
  mockRemote.connectionPresentation = {
    level: "disconnected",
    titleKey: "connection.disconnected",
    hintKey: "connection.offlineHint",
  };
  mockRemote.desktops = [desktops[0]!];
  mockRemote.presence = { control: "standby" };
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(tree.root.findAllByType(StandbyScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(DisconnectedScreen)).toHaveLength(1);
  } finally {
    mockRemote.connectionPresentation = connected;
    mockRemote.desktops = desktops;
    mockRemote.presence = presence;
  }
});

/**
 * The reported case, at the screen that decides which page is drawn.
 *
 * A phone that has never reached this desktop has no list to keep and nothing
 * running behind the page: the yellow "connecting" page it used to sit on was
 * describing work that was not happening. It now gets the red page, with the
 * silence as its stated cause.
 */
test("a desktop that has never answered gets the terminal page, not the wait", () => {
  const presentation = mockRemote.connectionPresentation;
  const hasContent = mockRemote.hasConnectedContent;
  const phase = mockRemote.phase;
  mockRemote.connectionPresentation = connectionPresentation({
    phase: "reconnecting",
    desktopOnline: false,
    desktopUnanswered: true,
  }) as unknown as typeof mockRemote.connectionPresentation;
  mockRemote.phase = "reconnecting";
  mockRemote.hasConnectedContent = false;
  try {
    act(() => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    const page = tree.root.findAllByType(DisconnectedScreen);
    expect(page).toHaveLength(1);
    // Not the reconnecting variant: that one draws a spinner and "正在连接".
    expect(page[0]!.props.reconnecting).toBe(false);
  } finally {
    mockRemote.connectionPresentation = presentation;
    mockRemote.hasConnectedContent = hasContent;
    mockRemote.phase = phase;
  }
});

test("a picker row is the desktop's name, and its state only where nothing above says it", () => {
  act(() => pickerButton().props.onPress());
  // Host nodes only: a composite and its host both carry the row's props.
  // Rows are radios — one of them is the answer in force, which is not a
  // navigation the way the trigger above the list is.
  const rows = tree.root.findAll(node =>
    typeof node.type === "string" &&
    node.props.accessibilityRole === "radio" &&
    node.props.accessibilityState?.checked !== undefined);
  // The mark sits in its own column and is drawn rather than typed, so the row's
  // copy is the texts it holds — the machine's name.
  const labels = rows.map(row =>
    row.findAllByType(Text).flatMap(text => text.props.children as string[]).join(" "));
  // One machine, so the sheet used to leave its block to speak for it and the
  // row stayed silent. The block is not drawn while the set is green
  // (`showStatus` in the picker), which would leave the sheet naming no
  // machine's state at all — so the row takes that line over. A peer no runtime
  // has reported yet keeps its name and stays selectable, because missing data
  // is not evidence of a fault.
  expect(labels).toEqual([
    "desktops.filterAll",
    "A very long desktop name connection.machine.connected",
    "desktop_2",
  ]);
});

test("the status dot answers for every machine, and reconnect reaches them all", () => {
  // The merged list holds several machines, so the dot's own answer is whether
  // all of them are up — not the state of whichever one is active.
  mockCatalogs.machines = [
    { desktopId: "desktop_2", label: "Office", active: false, status: "offline" },
  ];
  try {
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    // The trigger *is* the dot now, so these are the machines it paints for.
    const picker = tree.root.findByType(DesktopPicker);
    expect(picker.props.machines.map((machine: MachineSummary) => machine.desktopId))
      .toEqual(["desktop_1", "desktop_2"]);
    expect(picker.props.machines[0].active).toBe(true);
    expect(picker.props.machines[0].label).toBe("A very long desktop name");

    // ...and its sheet is where the manual reconnect lives, still reaching every
    // machine rather than only the one the phone happens to be reading.
    act(() => picker.props.connection.onReconnect());
    expect(mockRemote.reconnect).toHaveBeenCalledTimes(1);
    expect(mockCatalogs.reconnect).toHaveBeenCalledTimes(1);
  } finally {
    mockCatalogs.machines = [];
  }
});

/**
 * The device sheet takes over the row's machine, not the open one.
 *
 * Its rows list the machines other than the open one too, and a peer in somebody
 * else's hands is the ordinary reason the dot is yellow at all. Asking the open
 * machine instead is granted and changes nothing — a desktop this phone already
 * drives answers `changed: false` — so the sheet closed, the held machine stayed
 * held, and the tap read as one that did not work. The row's own connection is
 * the one that can move control.
 */
test("a peer's takeover in the device sheet reaches that peer", async () => {
  mockCatalogs.machines = [
    { desktopId: "desktop_2", label: "Office", active: false, status: "connected", control: "standby" },
  ];
  try {
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    const picker = tree.root.findByType(DesktopPicker);
    await act(async () => { await picker.props.onTakeControl("desktop_2"); });
    expect(mockCatalogs.takeControlFor).toHaveBeenCalledWith("desktop_2");
    expect(mockRemote.takeControl).not.toHaveBeenCalled();
  } finally {
    mockCatalogs.machines = [];
  }
});

test("category switching is delegated to the list toolbar, without a separate tab row", () => {
  expect(tree.root.findAll(node => node.props.accessibilityRole === "tab")).toHaveLength(0);
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  expect(tree.root.findByType(SessionList).props.tab).toBe("workspace");
  act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
  expect(tree.root.findByType(SessionList).props.tab).toBe("chat");
});

test("tablet and large-text layouts keep the header's dot, losing nothing to a second control", () => {
  const dotOnTrigger = () => tree.root.findByType(DesktopPicker)
    .findAll(node => typeof node.type === "string" && node.props.testID === "connection-dot");
  mockDimensions = { width: 820, height: 1180, scale: 1, fontScale: 1 };
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  expect(dotOnTrigger()).toHaveLength(1);
  expect(tree.root.findAllByType(View).some(node => {
    const style = StyleSheet.flatten(node.props.style);
    return style?.maxWidth === 760 && style.alignSelf === "center";
  })).toBe(true);
  mockDimensions = { ...mockDimensions, fontScale: 1.6 };
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  expect(dotOnTrigger()).toHaveLength(1);
});

test("settings uses a full-screen scrollable page and can be dismissed", () => {
  act(() => button("sessions.settings").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  expect(modal.props.presentationStyle).toBe("fullScreen");
  expect(modal.findAllByType(ScrollView).length).toBeGreaterThan(0);
  act(() => modal.props.onRequestClose());
  expect(tree.root.findAllByType(Modal).some(node => node.props.visible)).toBe(false);
});

test.each(["desktopSettings.followAccount", "language.title"])(
  "system back from %s returns to settings before closing the modal", async label => {
    await act(async () => button("sessions.settings").props.onPress());
    const modal = () => tree.root.findAllByType(Modal).find(node => node.props.visible)!;
    const link = () => modal().findAllByType(SettingsLink).find(node => node.props.label === label);
    await act(async () => link()!.props.onPress());
    expect(link()).toBeUndefined();
    await act(async () => modal().props.onRequestClose());
    expect(link()).toBeDefined();
    expect(onManageDesktops).not.toHaveBeenCalled();
    act(() => modal().props.onRequestClose());
    expect(tree.root.findAllByType(Modal).some(node => node.props.visible)).toBe(false);
    await act(async () => button("sessions.settings").props.onPress());
    expect(link()).toBeDefined();
  },
);

test("iOS update checking waits until the settings modal has dismissed", async () => {
  jest.mocked(checkForUpdate).mockRejectedValueOnce(new Error("offline"));
  act(() => button("sessions.settings").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  const links = modal.findAllByType(SettingsLink);
  expect(links.some(node => node.props.label === "desktops.title" || node.props.label === "sessions.unpair")).toBe(false);
  const update = links.find(node => node.props.label === "update.check")!;
  act(() => update.props.onPress());
  expect(checkForUpdate).not.toHaveBeenCalled();
  await act(async () => modal.props.onDismiss());
  expect(checkForUpdate).toHaveBeenCalledTimes(1);
  act(() => modal.props.onDismiss());
  expect(checkForUpdate).toHaveBeenCalledTimes(1);
  expect(onManageDesktops).not.toHaveBeenCalled();
});

test("session ellipsis and long-press callback use the shared app action sheet", async () => {
  const session = { sessionId: "s", threadId: "t", title: "Reply", streaming: false };
  act(() => tree.root.findByType(SessionList).props.onMenu(session));
  const menu = visibleMenu();
  expect(menu.props.visible).toBe(true);
  expect(menu.props.actions.map((action: { label: string }) => action.label)).toEqual(["sessions.pin", "chat.rename", "sessions.delete"]);
  const modal = menu.findByType(Modal);
  act(() => button("sessions.pin").props.onPress());
  expect(mockRemote.setSessionPinned).not.toHaveBeenCalled();
  await act(async () => { modal.props.onDismiss(); });
  expect(mockRemote.setSessionPinned).toHaveBeenCalledWith("s", "t", true);
});

test.each([
  { width: 320, height: 480, scale: 1, fontScale: 1.6 },
  { width: 820, height: 1180, scale: 1, fontScale: 1 },
])("new workspace list uses the dialog viewport instead of a nested 180-point scroll (%s)", dimensions => {
  mockDimensions = dimensions;
  mockRemote.workspaces = Array.from({ length: 25 }, (_, index) => ({ id: `w${index}`, name: `Workspace ${index}` }));
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  const surface = modal.findByType(DialogSurface);
  expect(surface.props.footer).toBeDefined();
  expect(surface.findAllByType(ScrollView)).toHaveLength(1);
  const scroll = surface.findByType(ScrollView);
  expect(scroll.findAllByType(Button)).toHaveLength(0);
  expect(surface.findAllByType(View).some(node => StyleSheet.flatten(node.props.style)?.maxHeight === 180)).toBe(false);
  const names = scroll.findAllByType(Text).filter(node => typeof node.props.children === "string" && node.props.children.startsWith("Workspace "));
  expect(names).toHaveLength(25);
  expect(names.every(node => node.props.numberOfLines === 1)).toBe(true);
  const radio = scroll.findAll(node => node.props.accessibilityRole === "radio" && node.props.onPress);
  act(() => radio[radio.length - 1]!.props.onPress());
  act(() => surface.findByType(Button).props.onPress());
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
  act(() => modal.props.onDismiss());
  // The machine is the one the phone is on — named like any other, so the
  // provider is the only place that decides whether a move is needed.
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "workspace", "w24");
});

test("empty workspace list keeps creation disabled", () => {
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  expect(modal.findByType(Button).props.disabled).toBe(true);
  expect(modal.findAllByType(Text).some(node => node.props.children === "sessions.noWorkspaces")).toBe(true);
});

/**
 * The recency page lists both kinds of conversation, so its "new conversation"
 * cannot answer "which kind" for the reader.
 *
 * It used to create a chat on the spot. That made the same button open a picker
 * on the workspaces page and skip it on the page beside it, and left no way to
 * start a *workspace* conversation from the one list that holds every
 * workspace's conversations — this is the behaviour the workspaces page has.
 */
test("the recency page asks which kind of conversation before creating one", () => {
  mockRemote.workspaces = [{ id: "w1", name: "Project" }];
  act(() => tree.root.findByType(SessionList).props.onTabChange("recent"));
  act(() => button("sessions.new").props.onPress());

  // Nothing is created until the reader picks a kind and confirms.
  expect(mockRemote.newConversation).not.toHaveBeenCalled();
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
  const modes = visibleModal()!.findAll(node =>
    node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function");
  // Workspace first and in force, exactly as on the workspaces page — and its
  // list is behind that answer, so the workspace can be chosen.
  expect(modes.slice(0, 2).map(mode => mode.props.accessibilityState.checked)).toEqual([true, false]);
  expect(modes.length).toBe(3);
  expect(visibleModal()!.findAllByType(Text).some(text => text.props.children === "Project"))
    .toBe(true);
});

test("the recency page's workspace answer creates a workspace conversation", async () => {
  mockRemote.workspaces = [
    { id: "w1", name: "Project" },
    { id: "w2", name: "Second" },
  ];
  act(() => tree.root.findByType(SessionList).props.onTabChange("recent"));
  act(() => button("sessions.new").props.onPress());
  const dialog = visibleModal()!;
  // Pick the second workspace, then confirm: the draft is built in the
  // workspace the reader chose, not in the first one offered.
  const workspaces = dialog.findAll(node =>
    node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function").slice(2);
  act(() => workspaces[1]!.props.onPress());
  act(() => footerButton("sessions.new").props.onPress());
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
  act(() => dialog.props.onDismiss());
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "workspace", "w2");
});

test("the recency page can still start a plain chat", async () => {
  mockRemote.workspaces = [{ id: "w1", name: "Project" }];
  act(() => tree.root.findByType(SessionList).props.onTabChange("recent"));
  act(() => button("sessions.new").props.onPress());
  const dialog = visibleModal()!;
  const modes = dialog.findAll(node =>
    node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function");
  // The second answer is the chat: it hides the workspace list and creates a
  // conversation with no workspace of its own.
  act(() => modes[1]!.props.onPress());
  act(() => footerButton("sessions.new").props.onPress());
  act(() => dialog.props.onDismiss());
  // A chat belongs to no workspace, and the selection made for the *workspace*
  // answer must not ride along with it.
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "chat", "");
});

test("new chat opens immediately, without an extra creation dialog", () => {
  act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
  act(() => button("sessions.new").props.onPress());
  // One machine can take it, so there is nothing to name and nothing to move:
  // the open machine's own verb is what the shortcut has always used.
  expect(mockRemote.newConversation).toHaveBeenCalledWith("chat");
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
});

/**
 * A shelved workspace is not a place to start a conversation.
 *
 * Archiving hides a workspace from every list on the desktop, and its
 * conversations leave with it; the phone's own pages agree. The new-conversation
 * dialog was the one place it came back — the catalogue keeps the shelved rows
 * (the archived view draws them from the same read), so the picker has to filter
 * them out itself, exactly as the list pages filter their own.
 */
test("a shelved workspace is not offered when starting a conversation", () => {
  mockRemote.workspaces = [
    { id: "w-shelved", name: "Shelved project", path: "/tmp/shelved", archived: true },
    { id: "w-open", name: "Open project", path: "/tmp/open" },
  ];
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());

  const names = modalText();
  expect(names).toContain("Open project");
  expect(names).not.toContain("Shelved project");
  // The pre-selection is a workspace the reader can actually see: had the
  // shelved row been first and still chosen, the footer would create a
  // conversation in a folder the dialog never drew.
  const dialog = visibleModal()!;
  act(() => footerButton("sessions.new").props.onPress());
  act(() => dialog.props.onDismiss());
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "workspace", "w-open");

  mockRemote.workspaces = [];
});

test("a machine whose every workspace is shelved says so instead of claiming none", () => {
  mockRemote.workspaces = [
    { id: "w-shelved", name: "Shelved project", path: "/tmp/shelved", archived: true },
  ];
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());

  const names = modalText();
  expect(names).toContain("sessions.noActiveWorkspaces");
  expect(names).not.toContain("sessions.noWorkspaces");
  // Nothing to create: the footer stays off rather than sending an empty
  // workspace id.
  expect(footerButton("sessions.new").props.disabled).toBe(true);

  act(() => visibleModal()!.props.onDismiss());
  mockRemote.workspaces = [];
});

const createWorkspaceRow = () =>
  tree.root.findAll(node =>
    node.props.accessibilityLabel === "sessions.createWorkspace"
    && typeof node.props.onPress === "function",
  )[0]!;
const formInput = (label: string) =>
  visibleModal()!.findAllByType(TextInput).find(node => node.props.accessibilityLabel === label);
const footerButton = (label: string) =>
  visibleModal()!.findAllByType(Button).find(node => node.props.label === label)!;

test("the create-workspace row opens a form that registers a typed desktop path", async () => {
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  act(() => createWorkspaceRow().props.onPress());
  // The form replaces the picker, and its action stays disabled until a path
  // is typed — an empty path names no directory on the desktop.
  expect(formInput("sessions.workspacePath")).toBeDefined();
  expect(footerButton("sessions.createWorkspaceAction").props.disabled).toBe(true);
  act(() => formInput("sessions.workspaceName")!.props.onChangeText("New"));
  act(() => formInput("sessions.workspacePath")!.props.onChangeText("  /host/new  "));
  expect(footerButton("sessions.createWorkspaceAction").props.disabled).toBe(false);
  await act(async () => { footerButton("sessions.createWorkspaceAction").props.onPress(); });
  // The path is trimmed before it reaches the desktop; the name is optional.
  expect(mockRemote.createWorkspace).toHaveBeenCalledWith("/host/new", "New");
  // Back on the picker with the created workspace selected, so the ordinary
  // "new conversation" action starts a conversation against it.
  expect(formInput("sessions.workspacePath")).toBeUndefined();
  const dialog = visibleModal()!;
  act(() => footerButton("sessions.new").props.onPress());
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
  act(() => dialog.props.onDismiss());
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "workspace", "w9");
});

test("an empty workspace list still offers the create row", () => {
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  expect(createWorkspaceRow()).toBeDefined();
});

test("the create-workspace row leads the workspace list", () => {
  mockRemote.workspaces = Array.from({ length: 25 }, (_, index) => ({ id: `w${index}`, name: `Workspace ${index}` }));
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  // The dialog body scrolls while the footer stays pinned, so a row trailing
  // the workspaces is only reachable below the fold; creation has to come
  // first, ahead of the workspaces it can add to.
  const rows = createWorkspaceRow().parent!.children.filter(
    (child): child is ReactTestInstance => typeof child !== "string",
  );
  expect(rows[0]!.props.accessibilityLabel).toBe("sessions.createWorkspace");
  expect(rows.slice(1).map(row => row.props.accessibilityRole)).toEqual(
    Array.from({ length: 25 }, () => "radio"),
  );
});

test("a desktop that does not advertise the capability hides the create row", () => {
  const advertised = mockRemote.capabilities;
  mockRemote.capabilities = new Set(["desktop_settings_v1"]);
  try {
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    act(() => button("sessions.new").props.onPress());
    // An older desktop answers `create_workspace` with "Unsupported command",
    // so the action must not be offered at all.
    expect(createWorkspaceRow()).toBeUndefined();
  } finally {
    mockRemote.capabilities = advertised;
  }
});

test("a refused workspace creation is reported and keeps the path on screen", async () => {
  jest.mocked(mockRemote.createWorkspace).mockRejectedValueOnce(new Error("no such directory"));
  act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
  act(() => button("sessions.new").props.onPress());
  act(() => createWorkspaceRow().props.onPress());
  act(() => formInput("sessions.workspacePath")!.props.onChangeText("/host/missing"));
  await act(async () => { footerButton("sessions.createWorkspaceAction").props.onPress(); });
  expect(modalText()).toContain("sessions.createWorkspaceFailed");
  // The form stays open with the path, so the user corrects it instead of
  // retyping from the picker.
  expect(formInput("sessions.workspacePath")!.props.value).toBe("/host/missing");
});

const visibleModal = () =>
  tree.root.findAllByType(Modal).find(node => node.props.visible);
const modalText = () =>
  visibleModal()!.findAllByType(Text)
    .map(node => node.props.children)
    .filter((child): child is string => typeof child === "string");
const session = { sessionId: "s", threadId: "t", title: "Reply", streaming: false };

describe("screen-owned surfaces", () => {
  const platform = Platform.OS;

  beforeEach(() => {
    mockRemote.connectionPresentation = { level: "connected", titleKey: "connection.connected", hintKey: "connection.offlineHint" };
    mockRemote.phase = "connected";
    mockRemote.hasConnectedContent = true;
    mockRemote.error = null;
    mockRemote.desktopOnline = true;
  });
  afterEach(() => {
    act(() => jest.runOnlyPendingTimers());
    Platform.OS = platform;
  });

  test("deactivating the screen drops every surface it owns", () => {
    act(() => button("sessions.settings").props.onPress());
    expect(visibleModal()).toBeDefined();
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops, active: false })));
    expect(visibleModal()).toBeUndefined();
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops, active: true })));
    expect(visibleModal()).toBeUndefined();
  });

  test("unpairing asks first and only then disconnects", () => {
    act(() => tree.root.findByType(DesktopPicker).props.connection.onUnpair());
    // `sessions.unpairConfirm` carries a `{{name}}` placeholder (en and zh both),
    // so the dialog has to name the machine it is about to drop: without the
    // option i18next leaves the raw placeholder in the sentence.
    expect(modalText()).toContain("sessions.unpairConfirm:A very long desktop name");
    const dialog = visibleModal()!;
    const confirm = dialog.findAllByType(Button)
      .find(node => node.props.label === "sessions.unpair")!;
    act(() => { confirm.props.onPress(); });
    expect(mockRemote.unpair).not.toHaveBeenCalled();
    act(() => dialog.props.onDismiss());
    expect(mockRemote.unpair).toHaveBeenCalledTimes(1);
  });

  test("a session rename trims, submits once and reports failure", async () => {
    act(() => tree.root.findByType(SessionList).props.onMenu(session));
    const menu = visibleMenu();
    act(() => button("chat.rename").props.onPress());
    await act(async () => { menu.findByType(Modal).props.onDismiss(); });
    expect(tree.root.findByType(RenameModal).props.renameOpen).toBe(true);
    expect(tree.root.findByType(RenameModal).props.renameValue).toBe("Reply");
    // The title generator is wired to the desktop command in the UI language.
    await act(async () => { await tree.root.findByType(RenameModal).props.onGenerate(); });
    expect(mockRemote.generateTitle).toHaveBeenCalledWith("s", "en");
    // An empty (or whitespace-only) name must not reach the desktop.
    act(() => tree.root.findByType(RenameModal).props.setRenameValue("   "));
    expect(tree.root.findByType(RenameModal).props.renameValue).toBe("   ");
    await act(async () => { await tree.root.findByType(RenameModal).props.submitRename(); });
    expect(mockRemote.rename).not.toHaveBeenCalled();
    act(() => tree.root.findByType(RenameModal).props.setRenameValue("  New name  "));
    await act(async () => { await tree.root.findByType(RenameModal).props.submitRename(); });
    expect(mockRemote.rename).toHaveBeenCalledWith("s", "New name");
    expect(tree.root.findByType(RenameModal).props.renameOpen).toBe(false);
    act(() => tree.root.findByType(RenameModal).props.onClose());
    // A refused rename is reported rather than silently dropped.
    jest.mocked(mockRemote.rename).mockRejectedValueOnce(new Error("desktop busy"));
    act(() => tree.root.findByType(SessionList).props.onMenu(session));
    act(() => button("chat.rename").props.onPress());
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    act(() => tree.root.findByType(RenameModal).props.setRenameValue("Again"));
    await act(async () => { await tree.root.findByType(RenameModal).props.submitRename(); });
    expect(modalText()).toContain("common.error");
  });

  test("a failed pin toggle surfaces an error instead of a stuck row", async () => {
    jest.mocked(mockRemote.setSessionPinned).mockRejectedValueOnce(new Error("offline"));
    act(() => tree.root.findByType(SessionList).props.onMenu(session));
    const menu = visibleMenu();
    act(() => button("sessions.pin").props.onPress());
    await act(async () => { menu.findByType(Modal).props.onDismiss(); });
    expect(modalText()).toContain("common.error");
  });

  /**
   * The end of the same road, with both real halves: the catalogue's own
   * `setSessionPinned` (which refuses a row it cannot address) answers the
   * screen's tap. Asserting the promise alone would pass while the screen still
   * swallowed it — and swallowing is exactly what the reader saw: the sheet
   * closes, the row does not move, and nothing says why.
   */
  test("a pin the catalogue cannot address reaches the reader as common.error", async () => {
    act(() => tree.unmount());
    const live = { current: null as ReturnType<typeof useSessionCatalog> | null };
    // Held by a null client: the shape a phone holds while the machine's runtime
    // is gone, which is the state the silent return used to hide.
    function CatalogScreen(): ReactElement {
      live.current = useSessionCatalog(
        { current: null } as MutableRefObject<RemoteClient | null>,
        { current: "" },
      );
      return createElement(SessionsScreen, { onManageDesktops });
    }
    // The screen reads its commands from the provider at render, so the
    // delegate is what it captures; the hook behind it is the one under test.
    const original = mockRemote.setSessionPinned;
    jest.mocked(mockRemote.setSessionPinned).mockImplementation(
      async (sessionId, threadId, pinned) =>
        live.current!.setSessionPinned(sessionId, threadId, pinned),
    );
    try {
      act(() => { tree = create(createElement(CatalogScreen)); });
      expect(live.current).not.toBeNull();
      act(() => tree.root.findByType(SessionList).props.onMenu(session));
      const menu = visibleMenu();
      act(() => button("sessions.pin").props.onPress());
      await act(async () => { menu.findByType(Modal).props.onDismiss(); });
      expect(modalText()).toContain("common.error");
    } finally {
      mockRemote.setSessionPinned = original;
    }
  });

  test("deleting a session confirms with the title and reports a failed delete", async () => {
    act(() => tree.root.findByType(SessionList).props.onMenu(session));
    const menu = visibleMenu();
    act(() => button("sessions.delete").props.onPress());
    await act(async () => { menu.findByType(Modal).props.onDismiss(); });
    expect(modalText()).toContain("sessions.deleteConfirm");
    const dialog = visibleModal()!;
    const confirm = dialog.findAllByType(Button)
      .find(node => node.props.label === "sessions.delete")!;
    act(() => { confirm.props.onPress(); });
    await act(async () => { dialog.props.onDismiss(); });
    expect(mockRemote.deleteSession).toHaveBeenCalledWith("s", "t");
    // A refused delete is reported instead of leaving the row in place silently.
    jest.mocked(mockRemote.deleteSession).mockRejectedValueOnce(new Error("file is open"));
    act(() => tree.root.findByType(SessionList).props.onMenu(session));
    const again = visibleMenu();
    act(() => button("sessions.delete").props.onPress());
    await act(async () => { again.findByType(Modal).props.onDismiss(); });
    const second = visibleModal()!;
    act(() => second.findAllByType(Button).find(node => node.props.label === "sessions.delete")!
      .props.onPress());
    await act(async () => { second.props.onDismiss(); });
    expect(modalText()).toContain("common.error");
  });

  test("the Android new-conversation dialog defers the start until the sheet is gone", async () => {
    Platform.OS = "android";
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    act(() => button("sessions.new").props.onPress());
    // Switching back to chat keeps whatever workspace was selected.
    const modes = visibleModal()!.findAll(node =>
      node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function");
    act(() => modes[1]!.props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    act(() => visibleModal()!.findAllByType(Button).find(node => node.props.label === "sessions.new")!
      .props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "chat", "");
  });

  test("Android's dismissal event is not a second flush point", async () => {
    Platform.OS = "android";
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    act(() => button("sessions.new").props.onPress());
    // Switching back to chat keeps whatever workspace was selected.
    const modes = visibleModal()!.findAll(node =>
      node.props.accessibilityRole === "radio" && typeof node.props.onPress === "function");
    act(() => modes[1]!.props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    const dialog = visibleModal()!;
    act(() => dialog.findAllByType(Button).find(node => node.props.label === "sessions.new")!
      .props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(mockRemote.newConversationOn).toHaveBeenCalledTimes(1);
    // Off iOS the deferred start is the only flush point; the dismissal event
    // that follows must not start the conversation a second time.
    act(() => dialog.props.onDismiss());
    expect(mockRemote.newConversationOn).toHaveBeenCalledTimes(1);
  });

  test("an empty workspace list keeps the dialog open and creates nothing", () => {
    Platform.OS = "android";
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    act(() => button("sessions.new").props.onPress());
    const dialog = visibleModal()!;
    // Re-picking the workspace mode with no workspaces must not fabricate an id.
    act(() => dialog.findAll(node => node.props.accessibilityRole === "radio")[0]!.props.onPress());
    act(() => dialog.findAllByType(Button).find(node => node.props.label === "sessions.new")!.props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    act(() => dialog.findAll(node => node.props.accessibilityLabel === "common.close"
      && node.props.onPress)[0]!.props.onPress());
    expect(visibleModal()).toBeUndefined();
  });

  test("iOS starts the conversation only after the sheet reports its dismissal", async () => {
    Platform.OS = "ios";
    mockRemote.workspaces = [{ id: "w1", name: "One" }];
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    act(() => button("sessions.new").props.onPress());
    const dialog = visibleModal()!;
    act(() => dialog.findAllByType(Button).find(node => node.props.label === "sessions.new")!
      .props.onPress());
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    act(() => dialog.props.onDismiss());
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "workspace", "w1");
    expect(visibleModal()).toBeUndefined();
  });

  test("an update check reports both an available and an up-to-date release", async () => {
    Platform.OS = "android";
    const checkFromSettings = async () => {
      await act(async () => { button("sessions.settings").props.onPress(); });
      const link = visibleModal()!.findAllByType(SettingsLink)
        .find(node => node.props.label === "update.check")!;
      act(() => link.props.onPress());
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    };
    jest.mocked(checkForUpdate).mockResolvedValueOnce({ hasUpdate: true } as never);
    await checkFromSettings();
    expect(promptUpgrade).toHaveBeenCalledTimes(1);
    await act(async () => { button("sessions.settings").props.onPress(); });
    const again = visibleModal()!.findAllByType(SettingsLink)
      .find(node => node.props.label === "update.check")!;
    jest.mocked(checkForUpdate).mockResolvedValueOnce({ hasUpdate: false } as never);
    act(() => again.props.onPress());
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(modalText()).toContain("update.upToDate");
    expect(promptUpgrade).toHaveBeenCalledTimes(1);
  });

  test("reconnecting from a disconnected screen tracks the retry lifecycle", async () => {
    mockRemote.connectionPresentation = { level: "disconnected", titleKey: "connection.disconnected", hintKey: "connection.offlineHint" };
    await act(async () => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(moduleDisconnected()).toBeDefined();
    await act(async () => { moduleDisconnected()!.props.onReconnect(); });
    expect(mockRemote.reconnect).toHaveBeenCalledTimes(1);
    // The transport starts working: the screen holds the standalone status.
    mockRemote.phase = "connecting";
    await act(async () => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(moduleDisconnected()).toBeDefined();
    // ...and only a settled connection ends the standalone view.
    mockRemote.phase = "connected";
    mockRemote.connectionPresentation = { level: "connected", titleKey: "connection.connected", hintKey: "connection.offlineHint" };
    await act(async () => { tree.update(createElement(SessionsScreen, { onManageDesktops })); });
    expect(moduleDisconnected()).toBeUndefined();
  });
});

const moduleDisconnected = () => tree.root.findAllByType(DisconnectedScreen)[0];

/**
 * A conversation merged in from another machine.
 *
 * Its actions are commands to *that* desktop, so they go down that machine's
 * own connection — the phone's active connection has never heard of the
 * session — and they are offered only while that machine can take one.
 */
describe("conversations on other machines", () => {
  const session = { sessionId: "elsewhere", threadId: "t-elsewhere", title: "Elsewhere", streaming: false };
  const peerCommands = {
    capabilities: new Set<string>(),
    renameSession: jest.fn(async (_sessionId: string, _name: string) => {}),
    generateTitle: jest.fn(async (_sessionId: string, _language: string) => "Generated"),
    setSessionPinned: jest.fn(async (_sessionId: string, _threadId: string, _pinned: boolean) => {}),
    deleteSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    archiveSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    restoreSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    renameWorkspace: jest.fn(async (_workspaceId: string, _name: string) => {}),
    setWorkspacePinned: jest.fn(async (_workspaceId: string, _pinned: boolean) => {}),
    archiveWorkspace: jest.fn(async (_workspaceId: string) => {}),
    restoreWorkspace: jest.fn(async (_workspaceId: string) => {}),
    deleteWorkspace: jest.fn(async (_workspaceId: string) => {}),
  };

  beforeEach(() => {
    for (const command of Object.values(peerCommands)) {
      if (typeof command === "function") command.mockClear();
    }
    peerCommands.capabilities = new Set<string>();
    mockCatalogs.commandsFor = jest.fn(() => peerCommands);
  });

  afterEach(() => {
    mockCatalogs.machines = [];
    mockCatalogs.commandsFor = jest.fn(() => null);
    // Restore the case-wide settings snapshot: a per-case override of the
    // archiving notice would otherwise follow the reader into the next case.
    mockRemote.getDesktopSettings.mockImplementation(async () => ({
      autoUpgradeSkills: true, autoTitleFirstTurn: true, autoConnectRemote: true, hiddenModels: [],
      archiveRunLogCleanup: true, archiveRunLogNoticeSeen: true,
    }));
  });

  const openMenu = () =>
    act(() => tree.root.findByType(SessionList).props.onMenu(session, "desktop_2"));
  const actions = () => visibleMenu().props.actions;

  test("the menu names the machine its actions are addressed to", () => {
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "connected" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openMenu();

    // The sheet says where the commands land before the first destructive item:
    // a delete that runs on another machine without saying so is the one action
    // a reader cannot take back.
    expect(actions()[0]).toMatchObject({ heading: true, label: "sessions.actionsOnDesktop:Office" });
    expect(actions().map((action: { label: string }) => action.label))
      .toEqual(["sessions.actionsOnDesktop:Office", "sessions.pin", "chat.rename", "sessions.delete"]);
    // Every one of them can run: the machine it addresses is connected.
    expect(actions().filter((action: { onPress?: unknown }) => action.onPress)
      .every((action: { disabled?: boolean }) => !action.disabled)).toBe(true);
  });

  test("a pin and a rename go to the machine that owns the conversation", async () => {
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "connected" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openMenu();

    act(() => button("sessions.pin").props.onPress());
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    expect(peerCommands.setSessionPinned).toHaveBeenCalledWith("elsewhere", "t-elsewhere", true);
    expect(mockRemote.setSessionPinned).not.toHaveBeenCalled();

    openMenu();
    act(() => button("chat.rename").props.onPress());
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    // The title generator is the owning machine's too, not the active one's.
    expect(tree.root.findByType(RenameModal).props.generationKey).toBe("elsewhere");
    await act(async () => { await tree.root.findByType(RenameModal).props.onGenerate(); });
    expect(peerCommands.generateTitle).toHaveBeenCalledWith("elsewhere", "en");
    expect(mockRemote.generateTitle).not.toHaveBeenCalled();
    act(() => tree.root.findByType(RenameModal).props.setRenameValue("New name"));
    await act(async () => { await tree.root.findByType(RenameModal).props.submitRename(); });
    expect(peerCommands.renameSession).toHaveBeenCalledWith("elsewhere", "New name");
    expect(mockRemote.rename).not.toHaveBeenCalled();
  });

  test("the first archive from the phone asks about clearing run logs", async () => {
    // A desktop whose cleanup switch is on but whose notice has not been shown:
    // archiving from the phone is exactly the path the notice exists for.
    peerCommands.capabilities = new Set(["archive_v1"]);
    mockRemote.getDesktopSettings.mockImplementation(async () => ({
      autoUpgradeSkills: true, autoTitleFirstTurn: true, autoConnectRemote: true, hiddenModels: [],
      archiveRunLogCleanup: true, archiveRunLogNoticeSeen: false,
    }));
    try {
      mockCatalogs.machines = [
        { desktopId: "desktop_2", label: "Office", active: false, status: "connected" },
      ];
      // Re-mount with the override already in place: the case's own tree was
      // built from the default snapshot in `beforeEach`.
      act(() => { tree.unmount(); });
      act(() => { tree = create(createElement(SessionsScreen, { onManageDesktops })); });
      // The archiving settings arrive from the paired machine asynchronously;
      // the notice is decided from that snapshot, so let it land first.
      await act(async () => { await Promise.resolve(); });
      openMenu();
      act(() => { button("sessions.archive").props.onPress(); });
      await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });

      // Nothing is shelved until the reader answers the notice, and the dialog
      // says what the archiving clears. The answer itself, and writing the flag
      // that stops the desktop asking again, are covered where the prompt is:
      // `archiveAction.test.ts` drives them without a dismissal timer in the way.
      expect(peerCommands.archiveSession).not.toHaveBeenCalled();
      expect(modalText().join(" ")).toContain("sessions.archiveCleanupNotice");
    }
    finally {
      // Nothing to unwind here: the group's afterEach restores the shared
      // settings snapshot.
    }
  });

  test("a conversation is shelved and restored through the machine that owns it", async () => {
    peerCommands.capabilities = new Set(["archive_v1"]);
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "connected" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    // Let the archiving settings snapshot land: the notice is decided from it,
    // and the default mock already counts it as answered.
    await act(async () => { await Promise.resolve(); });
    // The archiving settings arrive asynchronously, and an unseen notice would
    // put its own question in front of the menu item; this case is about which
    // machine the shelving goes to, so let the snapshot land first.
    await act(async () => { await Promise.resolve(); });
    openMenu();
    act(() => { button("sessions.archive").props.onPress(); });
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
    expect(peerCommands.archiveSession).toHaveBeenCalledWith("elsewhere", "t-elsewhere");
    expect(mockRemote.archiveSession).not.toHaveBeenCalled();

    // The row the host has since shelved flips the item, and the pin goes: the
    // host clears it when it shelves, so offering one would present a state the
    // machine cannot be in.
    act(() => tree.root.findByType(SessionList).props.onMenu({ ...session, archived: true }, "desktop_2"));
    const labels = actions().map((action: { label: string }) => action.label);
    expect(labels).toContain("sessions.restore");
    expect(labels).not.toContain("sessions.pin");
    act(() => { button("sessions.restore").props.onPress(); });
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    expect(peerCommands.restoreSession).toHaveBeenCalledWith("elsewhere", "t-elsewhere");
  });

  test("a machine that cannot answer offers no menu at all", () => {
    // `connecting`, `preparing` and `offline` are all states in which the host
    // refuses or parks a command, so the row's action is not offered.
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "offline" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openMenu();

    expect(visibleMenu().props.visible).toBe(false);
    expect(mockCatalogs.commandsFor).not.toHaveBeenCalled();
  });

  test("a command whose machine went away is reported instead of lost", async () => {
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "connected" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openMenu();
    // The machine drops while the sheet is already up, so the item is what has
    // to say the command could not run: a tap that silently does nothing reads
    // as a pin that worked.
    mockCatalogs.commandsFor = jest.fn(() => null);

    act(() => button("sessions.pin").props.onPress());
    await act(async () => {
      visibleMenu().findByType(Modal).props.onDismiss();
    });

    expect(peerCommands.setSessionPinned).not.toHaveBeenCalled();
    expect(modalText()).toContain("common.error");
  });
});

/**
 * A conversation of the phone's *own* machine names it too.
 *
 * The merged list is one list of several machines, so a row's sheet says which
 * machine its commands are addressed to wherever the conversation lives. Naming
 * only a peer's row left the shape of a sheet depending on which machine the
 * phone happened to be reading — the same conversation gained and lost the line
 * as the reader moved between machines.
 */
test("a conversation on the machine the phone is reading names it too", () => {
  const local = { sessionId: "here", threadId: "t-here", title: "Here", streaming: false };
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  act(() => tree.root.findByType(SessionList).props.onMenu(local, "desktop_1"));

  const actions = visibleMenu().props.actions;
  // The machine as this phone labels it — the name, not the id, because the
  // reader has given it one.
  expect(actions[0]).toMatchObject({
    heading: true,
    label: "sessions.actionsOnDesktop:A very long desktop name",
  });
  expect(actions.map((action: { label: string }) => action.label)).toEqual([
    "sessions.actionsOnDesktop:A very long desktop name",
    "sessions.pin",
    "chat.rename",
    "sessions.delete",
  ]);
});

/**
 * Creating a conversation when more than one machine could take it.
 *
 * The phone holds several pairings and renders one merged list, so "New
 * conversation" used to create the conversation on whichever machine happened
 * to be *connected* — not the one the list may have been filtered to, and not
 * necessarily the one the user meant. The machine is now the first thing the
 * dialog asks, and the conversation is created on the machine it names.
 */
describe("creating on the machine the user picks", () => {
  const platform = Platform.OS;
  const peerWorkspaces = [{ id: "pw1", name: "Peer project", path: "/host/peer" }];
  const creatablePeer = {
    desktopId: "desktop_2",
    label: "Office",
    active: false,
    status: "connected" as const,
  };

  beforeEach(() => {
    Platform.OS = "ios";
    mockRemote.desktopOnline = true;
    mockRemote.connectionPresentation = {
      level: "connected",
      titleKey: "connection.connected",
      hintKey: "connection.offlineHint",
    };
    mockCatalogs.machines = [creatablePeer];
    mockCatalogs.commandsFor = jest.fn(() => ({ capabilities: new Set<string>() }));
    jest.mocked(mockCatalogs.readWorkspaces).mockResolvedValue(peerWorkspaces);
    // The machine list is read while rendering, so it has to be in place before
    // the tree is told to render it.
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  });

  afterEach(() => {
    Platform.OS = platform;
    mockCatalogs.machines = [];
    mockCatalogs.commandsFor = jest.fn(() => null);
    mockCatalogs.readWorkspaces = jest.fn(async (_desktopId: string) => []);
  });

  const openDialog = (tab: "chat" | "workspace") => {
    act(() => tree.root.findByType(SessionList).props.onTabChange(tab));
    act(() => button("sessions.new").props.onPress());
  };
  /** A machine's row in the picker, addressed by the name the user sees. */
  const deviceRow = (label: string) =>
    tree.root.findAll(node =>
      node.props.accessibilityLabel === label
      && node.props.accessibilityRole === "button"
      && typeof node.props.onPress === "function",
    )[0]!;
  const footer = (label: string) =>
    visibleModal()!.findAllByType(Button).find(node => node.props.label === label)!;

  test("a chat asks which machine, and is created on the one it names", async () => {
    openDialog("chat");
    expect(modalText()).toContain("sessions.chooseDevice");
    // Nothing has been created yet: the machine is the user's to name.
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    // Every row is a machine to go into, so the row the phone is already on
    // reads like any other — the chevron that says the tap opens something,
    // and no mark claiming it is the picked one. A tick there read as a
    // selection to confirm when the tap is the confirmation.
    const mine = deviceRow("A very long desktop name");
    const peer = deviceRow("Office");
    expect(mine.props.accessibilityState).toMatchObject({ disabled: false });
    expect(mine.props.accessibilityState.selected).toBeUndefined();
    expect(peer.props.accessibilityState.selected).toBeUndefined();
    expect(mine.findAllByType(ChevronRight)).toHaveLength(1);
    expect(peer.findAllByType(ChevronRight)).toHaveLength(1);

    const dialog = visibleModal()!;
    await act(async () => { deviceRow("Office").props.onPress(); });
    // The chat has no workspace to choose, so the machine was the whole
    // question: it is created *on that machine*, named outright rather than
    // reached by moving the phone first. `newConversation` cannot say that — it
    // is the open machine's verb, and this dialog's copy of it was built from
    // the render that drew the dialog, so calling it after a move would build
    // the draft on the machine the phone had just left.
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    await act(async () => { dialog.props.onDismiss(); });
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_2", "chat", "");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("a chat on the machine the phone is already on is created on it", async () => {
    openDialog("chat");
    const dialog = visibleModal()!;
    await act(async () => { deviceRow("A very long desktop name").props.onPress(); });
    await act(async () => { dialog.props.onDismiss(); });
    // Named like any other machine: the provider decides that this one needs no
    // move, and the screen does not keep a second opinion about which machine.
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_1", "chat", "");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("a workspace list on another machine is that machine's, read from it", async () => {
    mockRemote.workspaces = [{ id: "w1", name: "Connected project" }];
    openDialog("workspace");
    await act(async () => { deviceRow("Office").props.onPress(); });
    // The list is read down the other machine's own connection: the connected
    // machine's workspaces name workspaces the other machine has never heard of.
    expect(mockCatalogs.readWorkspaces).toHaveBeenCalledWith("desktop_2");
    // The header names the machine the step is about — the mock keeps the name
    // the string was given, so this is that machine and not just any.
    expect(modalText()).toContain("sessions.newOnDevice:Office");
    expect(modalText()).toContain("Peer project");
    expect(modalText()).not.toContain("Connected project");
    // Registering a folder writes through the *active* connection, so a machine
    // the phone is not on does not offer it here.
    expect(createWorkspaceRow()).toBeUndefined();
    // ...and creating names that machine, with the workspace read from it.
    const dialog = visibleModal()!;
    act(() => footer("sessions.new").props.onPress());
    await act(async () => { await Promise.resolve(); });
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    await act(async () => { dialog.props.onDismiss(); });
    // The selection moved with the machine: the workspace named is the other
    // machine's own, not the one the connected machine had selected.
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_2", "workspace", "pw1");
  });

  test("a workspace step on the machine the phone is on reads that machine's own list", async () => {
    mockRemote.workspaces = [{ id: "w1", name: "Connected project" }];
    openDialog("workspace");
    await act(async () => { deviceRow("A very long desktop name").props.onPress(); });
    // Nothing was read down another connection: this machine's workspaces are
    // already in hand, and re-reading them would be a round trip for a list the
    // phone is holding.
    expect(mockCatalogs.readWorkspaces).not.toHaveBeenCalled();
    expect(modalText()).toContain("Connected project");
    expect(modalText()).not.toContain("Peer project");
  });

  test("a machine whose workspaces cannot be read reports it instead of waiting on it", async () => {
    jest.mocked(mockCatalogs.readWorkspaces).mockRejectedValueOnce(new Error("offline"));
    openDialog("workspace");
    await act(async () => { deviceRow("Office").props.onPress(); });
    await act(async () => { await Promise.resolve(); });
    // The step cannot exist without that machine's workspaces, so the read's
    // failure is the reader's answer rather than an empty step that looks like
    // the machine has no projects.
    expect(modalText()).toContain("common.error");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("a machine that cannot take the conversation is listed, with why", () => {
    mockCatalogs.machines = [
      creatablePeer,
      { desktopId: "desktop_3", label: "Studio", active: false, status: "offline" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openDialog("workspace");
    // Paired but silent is still a machine the reader is looking for, so it is
    // shown and says which state it is in rather than being quietly absent.
    const offline = deviceRow("Studio");
    expect(offline.props.accessibilityState).toMatchObject({ disabled: true });
    expect(offline.findAllByType(Text).some(node => node.props.children === "connection.machine.offline"))
      .toBe(true);
    expect(offline.findAllByType(ChevronRight)).toHaveLength(0);
    expect(offline.findAllByType(ActivityIndicator)).toHaveLength(0);
  });

  test("the machine list is reachable again from the machine it named", async () => {
    openDialog("workspace");
    await act(async () => { deviceRow("Office").props.onPress(); });
    expect(modalText()).toContain("sessions.newOnDevice:Office");
    act(() => visibleModal()!.findAll(node =>
      node.props.accessibilityLabel === "common.back" && typeof node.props.onPress === "function",
    )[0]!.props.onPress());
    expect(modalText()).toContain("sessions.chooseDevice");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("a machine that cannot take the conversation says so, and creates nothing", async () => {
    jest.mocked(mockRemote.newConversationOn)
      .mockRejectedValueOnce(new Error("desktop_unavailable"));
    openDialog("chat");
    const dialog = visibleModal()!;
    await act(async () => { deviceRow("Office").props.onPress(); });
    await act(async () => { dialog.props.onDismiss(); });
    await act(async () => { await Promise.resolve(); });
    // The machine is named outright, so the machine — not the draft — is what
    // fails when it cannot be reached, and the alert holds the same wording the
    // open machine's own failures have always used.
    expect(modalText()).toContain("desktops.switchFailed");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("backing out while another machine's workspaces are being read advances nothing", async () => {
    // Reading a peer's workspaces is the one await left in the dialog, so an
    // abandoned choice is observable: it must neither step the dialog on nor
    // create a conversation.
    let finishRead: (workspaces: { id: string; name: string; path: string }[]) => void = () => {};
    jest.mocked(mockCatalogs.readWorkspaces).mockImplementationOnce(
      () => new Promise(resolve => { finishRead = resolve; }),
    );
    openDialog("workspace");
    act(() => { deviceRow("Office").props.onPress(); });
    act(() => visibleModal()!.findAll(node =>
      node.props.accessibilityLabel === "common.close" && typeof node.props.onPress === "function",
    )[0]!.props.onPress());
    await act(async () => { finishRead([{ id: "pw1", name: "Peer project", path: "/host/peer" }]); });
    await act(async () => { await Promise.resolve(); });
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    expect(visibleModal()).toBeUndefined();
  });

  test("one machine keeps the dialog it always had", () => {
    mockCatalogs.machines = [];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    openDialog("workspace");
    // Nothing to choose between, so the machine step never appears.
    expect(modalText()).not.toContain("sessions.chooseDevice");
    expect(modalText()).toContain("sessions.new");
  });
});

/**
 * The picker names a machine, and the list under it belongs to that machine.
 *
 * The list can only draw the machine the phone is reading and the machines that
 * answer, so a machine with nothing to draw is exactly where a screen is tempted
 * to fall back to something else — and one machine's conversations under another
 * machine's name is what made choosing an offline desktop look like the tap had
 * been ignored.
 */
describe("the machine the picker names", () => {
  const peer = {
    desktopId: "desktop_2",
    label: "Office",
    active: false,
    status: "offline" as "offline" | "connected",
  };

  beforeEach(() => {
    mockRemote.connectionPresentation = {
      level: "connected",
      titleKey: "connection.connected",
      hintKey: "connection.offlineHint",
    };
    mockRemote.desktopOnline = true;
  });

  afterEach(() => {
    mockCatalogs.machines = [];
    mockCatalogs.catalogs = [];
    mockCatalogs.commandsFor = jest.fn(() => null);
  });

  /** Name a machine in the picker, which is what tapping its row does. */
  const nameDesktop = (desktopId: string) =>
    act(() => tree.root.findByType(DesktopPicker).props.onChange({ kind: "desktop", desktopId }));
  /** The props the session list was drawn with, for the scope under test. */
  const list = () => tree.root.findByType(SessionList).props;
  /** Render the empty state the list was handed, so its own copy can be read. */
  const emptyState = () => {
    let renderer: ReactTestRenderer | null = null;
    act(() => { renderer = create(list().empty as ReactElement); });
    const rendered = renderer as unknown as ReactTestRenderer;
    return {
      /** The copy on screen, as the reader sees it: our mocked `t` is the key. */
      texts: rendered.root.findAllByType(Text).map(node => String(node.props.children)),
      root: rendered.root,
      unmount: () => act(() => rendered.unmount()),
    };
  };
  /** A machine's row in a dialog, addressed by the name the user sees. */
  const dialogRow = (label: string) =>
    tree.root.findAll(node =>
      node.props.accessibilityLabel === label
      && node.props.accessibilityRole === "button"
      && typeof node.props.onPress === "function",
    )[0]!;

  test.each(["offline", "connecting", "preparing"] as const)(
    "a machine that is %s is described in its own state, on its own connection",
    (status) => {
      mockCatalogs.machines = [{ ...peer, status }];
      act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
      nameDesktop("desktop_2");

      // An empty array of rows rather than none at all: the rows below belong to
      // the machine the picker names, of which there are none — not to the machine
      // the phone happens to be reading.
      expect(list().merged).toEqual([]);
      const empty = emptyState();
      expect(empty.texts.some(text => text.includes("Office"))).toBe(true);
      expect(empty.texts).toContain(`connection.machine.${status}`);
      expect(empty.texts).toContain("desktops.unreachableHint");
      // ...and the one action that can change that is on that machine, not on the
      // machine the phone is talking to.
      const reconnect = empty.root.findAllByType(Button)[0]!;
      expect(reconnect.props.label).toBe("connection.reconnect");
      // Braced so `act` never receives the handler's promise: an unawaited
    // thenable leaves the act scope open and every later render empty.
    act(() => { reconnect.props.onPress(); });
      expect(mockRemote.reconnect).toHaveBeenCalledWith("desktop_2");
      empty.unmount();
    },
  );

  test("a machine that is answering keeps the ordinary empty list, addressed to it", () => {
    mockCatalogs.machines = [{ ...peer, status: "connected" }];
    mockCatalogs.commandsFor = jest.fn(() => ({ capabilities: new Set<string>() }));
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
    nameDesktop("desktop_2");

    expect(list().merged).toEqual([]);
    const empty = emptyState();
    expect(empty.texts).toContain("sessions.emptyConnectedTitle");
    // Starting one from this list names the machine the list is showing, rather
    // than the machine the phone reads, which is what the button's words say.
    act(() => empty.root.findAllByType(Button)[0]!.props.onPress());
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_2", "chat", "");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
    empty.unmount();
  });

  test("no new-conversation button is offered for a machine that cannot take one", () => {
    mockCatalogs.machines = [peer];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    nameDesktop("desktop_2");
    // The machine is named and unreachable: the list says so and offers to reach
    // it, and nothing on the screen offers to create on it.
    expect(button("sessions.new")).toBeUndefined();
    // The machine the phone is reading is not the one named, so its own button
    // is untouched.
    nameDesktop("desktop_1");
    expect(button("sessions.new")).toBeDefined();
  });

  test("a conversation started while another machine is named is created on it", () => {
    mockCatalogs.machines = [{ ...peer, status: "connected" }];
    mockCatalogs.commandsFor = jest.fn(() => ({ capabilities: new Set<string>() }));
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
    nameDesktop("desktop_2");

    act(() => button("sessions.new").props.onPress());
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_2", "chat", "");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });

  test("a workspace list for a named machine starts on the machine list", async () => {
    mockCatalogs.machines = [{ ...peer, status: "connected" }];
    mockCatalogs.commandsFor = jest.fn(() => ({ capabilities: new Set<string>() }));
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    act(() => tree.root.findByType(SessionList).props.onTabChange("workspace"));
    nameDesktop("desktop_2");

    act(() => button("sessions.new").props.onPress());
    // A workspace list is that machine's, and the step that reads it is the one
    // that names the machine — so the dialog opens on the machine list, where
    // the machine the list names is one tap away.
    expect(modalText()).toContain("sessions.chooseDevice");
    // It is not pre-marked as picked: a tick on it read as a chosen option
    // waiting to be confirmed, when tapping its row is itself what goes into
    // that machine, and the header that follows is where it gets named.
    expect(dialogRow("Office").props.accessibilityState.selected).toBeUndefined();
    expect(dialogRow("A very long desktop name").props.accessibilityState.selected).toBeUndefined();
    await act(async () => { dialogRow("Office").props.onPress(); });
    expect(modalText()).toContain("sessions.newOnDevice:Office");
  });

  test("a scope on a machine that is no longer paired goes back to every desktop", () => {
    const paired = [...mockRemote.desktops];
    try {
      nameDesktop("desktop_2");
      expect(tree.root.findByType(DesktopPicker).props.filter)
        .toEqual({ kind: "desktop", desktopId: "desktop_2" });
      mockRemote.desktops = [paired[0]!];
      act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
      // Nothing to show and nothing to reach: the list stands on every desktop
      // rather than on a machine the picker no longer offers.
      expect(tree.root.findByType(DesktopPicker).props.filter).toEqual({ kind: "all" });
    } finally {
      mockRemote.desktops = paired;
      act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    }
  });
});

/**
 * The phone holds several desktops and only some of them answer.
 *
 * The machine whose conversation is open being one of the ones that are down
 * must not become the *phone's* own state: with another machine answering there
 * is a merged list to draw and a conversation to start, and the reader who
 * picked a desktop — or picked none — is looking for what those machines have.
 * Writing the whole-page state from that one machine is how a reader with two of
 * three desktops up was handed a red "no connection" page.
 */
describe("several desktops, only some answering", () => {
  const peer = {
    desktopId: "desktop_2",
    label: "Office",
    active: false,
    status: "connected" as const,
  };
  const elsewhere = {
    sessionId: "elsewhere",
    threadId: "t-elsewhere",
    title: "Elsewhere",
    streaming: false,
  };
  const platform = Platform.OS;

  beforeEach(() => {
    mockRemote.connectionPresentation = {
      level: "disconnected",
      titleKey: "connection.disconnected",
      hintKey: "connection.failedHint",
    };
    mockRemote.phase = "failed";
    mockRemote.error = "whatever the transport said";
    mockRemote.desktopOnline = false;
    mockCatalogs.machines = [peer];
    mockCatalogs.commandsFor = jest.fn(() => ({ capabilities: new Set<string>() }));
  });
  afterEach(() => {
    Platform.OS = platform;
    mockCatalogs.machines = [];
    mockCatalogs.catalogs = [];
    mockCatalogs.commandsFor = jest.fn(() => null);
    mockRemote.connectionPresentation = {
      level: "connected",
      titleKey: "connection.connected",
      hintKey: "connection.offlineHint",
    };
    mockRemote.phase = "connected";
    mockRemote.error = null;
    mockRemote.desktopOnline = true;
  });

  const rerender = () =>
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  const nameDesktop = (desktopId: string) =>
    act(() => tree.root.findByType(DesktopPicker).props.onChange({ kind: "desktop", desktopId }));
  const rows = () =>
    tree.root.findByType(SessionList).props.merged.map((row: { desktopId: string }) => row.desktopId);
  /** Render the empty state the list was handed, so its own copy can be read. */
  const renderEmpty = () => {
    let renderer: ReactTestRenderer | null = null;
    act(() => { renderer = create(tree.root.findByType(SessionList).props.empty as ReactElement); });
    const rendered = renderer as unknown as ReactTestRenderer;
    return {
      texts: rendered.root.findAllByType(Text).map(node => String(node.props.children)),
      root: rendered.root,
      unmount: () => act(() => rendered.unmount()),
    };
  };
  /** A machine's row in the new-conversation dialog, by the name it carries. */
  const dialogRow = (label: string) =>
    tree.root.findAll(node =>
      node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
    )[0]!;

  test("a machine that answers keeps the list instead of the phone's red page", () => {
    mockCatalogs.catalogs = [{ desktopId: "desktop_2", label: "Office", status: "connected", sessions: [elsewhere] }];
    rerender();
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));

    // The rows are the machine that answers: the one the phone reads has none to
    // give, and it is not the phone that is down.
    expect(moduleDisconnected()).toBeUndefined();
    expect(rows()).toEqual(["desktop_2"]);
    // The badge is judged on the same two machines the list is.
    expect(tree.root.findByType(DesktopPicker).props.machines).toHaveLength(2);
  });

  test("a machine that is still connecting contributes no rows", () => {
    mockCatalogs.catalogs = [{
      desktopId: "desktop_2",
      label: "Office",
      status: "connecting",
      sessions: [elsewhere],
    }];
    rerender();
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));

    // The catalogue is the last one that machine sent, so those rows are real
    // conversations on a desktop the phone cannot open yet. The flat view has
    // nothing of that machine to merge, and the list stays the open machine's.
    expect(tree.root.findByType(SessionList).props.merged).toBeUndefined();
  });

  test("picking a machine that answers shows that machine's list, not a disconnect", () => {
    mockCatalogs.catalogs = [];
    rerender();
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
    nameDesktop("desktop_2");

    expect(moduleDisconnected()).toBeUndefined();
    expect(rows()).toEqual([]);
    // Answering and simply empty: the ordinary copy for this tab, with the
    // button that starts one on the machine the list names.
    const empty = renderEmpty();
    expect(empty.texts).toContain("sessions.emptyConnectedTitle");
    expect(empty.texts).not.toContain("desktops.unreachableHint");
    expect(empty.texts).not.toContain("connection.disconnected");
    empty.unmount();
  });

  test("picking the machine that is down describes that machine, keeping the picker", () => {
    rerender();
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
    nameDesktop("desktop_1");

    // The picker stays on screen — it is how the reader gets to a machine that
    // does answer — and the list says how the picked one stands.
    expect(moduleDisconnected()).toBeUndefined();
    expect(pickerButton()).toBeDefined();
    const empty = renderEmpty();
    expect(empty.texts).toContain("connection.disconnected");
    // ...with the action that reaches *that* machine, not the set.
    expect(empty.root.findAllByType(Button).map(node => node.props.label))
      .toContain("connection.retry");
    empty.unmount();
  });

  test("a machine that is still connecting is not one the list can read from", () => {
    // The boundary of the rule: only a machine that *answers* keeps the phone's
    // own page off, because only it has rows to give.
    mockCatalogs.machines = [{ ...peer, status: "connecting" }];
    rerender();

    expect(moduleDisconnected()).toBeDefined();
  });

  test("an open machine that is reconnecting keeps the list it already has", () => {
    // Nothing to do with a second machine: a phone whose own machine is between
    // attempts shows what it last read rather than blanking the screen.
    mockCatalogs.machines = [];
    mockRemote.connectionPresentation = {
      level: "connecting",
      titleKey: "connection.connecting",
      hintKey: "connection.offlineHint",
    };
    mockRemote.phase = "reconnecting";
    mockRemote.hasConnectedContent = true;
    mockRemote.desktopOnline = false;
    rerender();

    expect(moduleDisconnected()).toBeUndefined();
  });

  test("a conversation started from the merged list lands on the machine that answers", async () => {
    // The modal's own path (UIKit release) is what the other creation tests use,
    // and it is the one where a draft built on the wrong machine would show.
    Platform.OS = "ios";
    rerender();
    act(() => tree.root.findByType(SessionList).props.onTabChange("chat"));
    act(() => button("sessions.new").props.onPress());

    // The machine the phone reads cannot take the conversation, so which machine
    // it belongs to is the user's to say rather than the open one's by default.
    expect(modalText()).toContain("sessions.chooseDevice");
    const dialog = visibleModal()!;
    await act(async () => { dialogRow("Office").props.onPress(); });
    expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
    await act(async () => { dialog.props.onDismiss(); });
    expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desktop_2", "chat", "");
    expect(mockRemote.newConversation).not.toHaveBeenCalled();
  });
});


// A task run's "open conversation" is answered by this screen, not by the
// settings stack: the chat is a different screen here, so the selection has to
// wait until settings has closed (on iOS the modal's dismissal is the moment).
test("a run's conversation opens after the settings modal has closed", async () => {
  await act(async () => button("sessions.settings").props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  const settings = tree.root.findAllByType(SettingsScreen)[0]!;

  act(() => settings.props.onOpenConversation("sess_9"));
  // Selecting behind a full-screen modal would change the list nobody can see.
  expect(mockRemote.selectSession).not.toHaveBeenCalled();
  expect(tree.root.findAllByType(Modal).some(node => node.props.visible)).toBe(false);

  await act(async () => modal.props.onDismiss());
  expect(mockRemote.selectSession).toHaveBeenCalledWith("sess_9");
});

/**
 * The shelf on the phone's own machine, and the empty shelf that is not empty.
 *
 * A shelf draws the catalogues of the machines that are answering, so "nothing
 * archived" is only true of the machines this phone could read. When one of them
 * is silent the page names it and offers the one action that changes it. The
 * shelf items themselves are commands to the machine that owns the row, which is
 * why a host has to advertise them before they are offered at all.
 *
 * The empty state is read from the element the list is handed rather than from a
 * second render root: `SessionList` is mocked out here, so what the screen draws
 * *is* that element, and the copy belongs to it.
 */
describe("the phone's own shelf", () => {
  // The archive verbs are offered only where the machine answered `archive_v1`,
  // so these cases read the sheet a current host draws. The flag belongs to the
  // host, not to this file, so it is put back after every case.
  const capabilities = mockRemote.capabilities;
  const revision = mockRemote.desktopSettingsRevision;
  beforeEach(() => {
    mockRemote.capabilities = new Set([...capabilities, "archive_v1"]);
    mockRemote.desktopOnline = true;
  });
  afterEach(() => {
    mockRemote.capabilities = capabilities;
    mockRemote.desktopSettingsRevision = revision;
    mockCatalogs.machines = [];
    mockRemote.getDesktopSettings.mockImplementation(async () => ({
      autoUpgradeSkills: true, autoTitleFirstTurn: true, autoConnectRemote: true, hiddenModels: [],
      archiveRunLogCleanup: true, archiveRunLogNoticeSeen: true,
    }));
  });
  const list = () => tree.root.findByType(SessionList).props;
  /** Every string drawn inside an element tree, in order. */
  const textsOf = (node: ReactNode): string[] => {
    if (typeof node === "string") return [node];
    if (Array.isArray(node)) return node.flatMap(textsOf);
    if (!node || typeof node !== "object") return [];
    return textsOf((node as ReactElement<{ children?: ReactNode }>).props.children);
  };
  /** Let the settings snapshot the archive prompt reads settle. */
  const settingsRead = async () => {
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  };
  /** Run the sheet item that was just tapped: the sheet's own dismissal does. */
  const runTappedItem = async () => {
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  };

  test("names the silent machine and offers the reconnect it takes", () => {
    mockCatalogs.machines = [
      { desktopId: "desktop_2", label: "Office", active: false, status: "offline" },
    ];
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    act(() => { tree.root.findByType(SessionListActions).props.onToggleArchived(); });
    expect(list().archived).toBe(true);

    // The shelf holds nothing because nothing is archived — but the Office
    // machine could not be read, so the sentence names it instead of claiming
    // the archive is empty.
    const empty = list().empty as ReactElement<{ children?: ReactNode }>;
    expect(textsOf(empty)).toContain("sessions.archivedMachineSilent:Office");
    expect(textsOf(empty)).not.toContain("sessions.archivedEmpty");
    // ...and the one action that changes it is the header's own reconnect.
    const reconnect = (Children.toArray(empty.props.children) as ReactElement<ComponentProps<typeof Button>>[])
      .find(child => child.props.label === "connection.reconnect")!;
    expect(reconnect.type).toBe(Button);
    // Braced so `act` never receives the handler's promise: an unawaited
    // thenable leaves the act scope open and every later render empty.
    act(() => { reconnect.props.onPress(); });
    expect(mockCatalogs.reconnect).toHaveBeenCalledTimes(1);
  });

  test("the shelf is entered and left through the list it draws", () => {
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    expect(list().archived).toBe(false);
    act(() => { tree.root.findByType(SessionListActions).props.onToggleArchived(); });
    expect(list().archived).toBe(true);
    // Leaving the shelf is the list's own callback, not a second toggle: the
    // shelf's footer and the back gesture both go through it.
    act(() => { list().onExitArchived(); });
    expect(list().archived).toBe(false);
  });

  test("a restore the desktop refuses is reported instead of closing silently", async () => {
    jest.mocked(mockRemote.restoreSession).mockRejectedValueOnce(new Error("desktop busy"));
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    await settingsRead();
    act(() => { list().onMenu({ ...session, archived: true }); });
    act(() => { button("sessions.restore").props.onPress(); });
    await runTappedItem();
    expect(mockRemote.restoreSession).toHaveBeenCalledWith("s", "t");
    expect(modalText()).toContain("common.error");
    expect(modalText()).toContain("sessions.archiveFailed");
  });

  test("a shelving the desktop refuses is reported too", async () => {
    jest.mocked(mockRemote.archiveSession).mockRejectedValueOnce(new Error("desktop busy"));
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    // The notice counts as answered here, which is what makes this the plain
    // archive path: the refusal still has to reach the reader.
    await settingsRead();
    act(() => { list().onMenu(session); });
    act(() => { button("sessions.archive").props.onPress(); });
    await runTappedItem();
    expect(mockRemote.archiveSession).toHaveBeenCalledWith("s", "t");
    expect(modalText()).toContain("sessions.archiveFailed");
  });

  test("answering the cleanup notice records it on the machine that will stop asking", async () => {
    mockRemote.getDesktopSettings.mockImplementation(async () => ({
      autoUpgradeSkills: true, autoTitleFirstTurn: true, autoConnectRemote: true, hiddenModels: [],
      archiveRunLogCleanup: true, archiveRunLogNoticeSeen: false,
    }));
    // The snapshot is read on mount, so the answer this case needs arrives as a
    // refresh: bumping the revision is what makes the screen read it again.
    mockRemote.desktopSettingsRevision += 1;
    act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
    await settingsRead();

    act(() => { list().onMenu(session); });
    act(() => { button("sessions.archive").props.onPress(); });
    await act(async () => { visibleMenu().findByType(Modal).props.onDismiss(); });
    // The notice asks before anything is shelved; its confirm is what both
    // shelves the conversation and records that this reader has been told.
    expect(mockRemote.archiveSession).not.toHaveBeenCalled();
    expect(modalText()).toContain("sessions.archiveCleanupNotice");
    const dialog = visibleModal()!;
    const confirm = dialog.findAllByType(Button)
      .find(node => node.props.label === "sessions.archiveAndClear")!;
    // Recording the answer is best effort: the write failing must not turn a
    // completed archive into a reported failure.
    jest.mocked(mockRemote.updateDesktopSettings).mockRejectedValueOnce(new Error("desktop busy"));
    act(() => { confirm.props.onPress(); });
    await act(async () => { dialog.props.onDismiss(); });
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    expect(mockRemote.archiveSession).toHaveBeenCalledWith("s", "t");
    expect(mockRemote.updateDesktopSettings).toHaveBeenCalledWith({ archiveRunLogNoticeSeen: true });
    expect(visibleModal()).toBeUndefined();
  });
});
