import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Modal, Text, TextInput } from "react-native";
import { SessionsScreen } from "../SessionsScreen";
import { SessionList } from "../SessionList";
import { ActionMenu } from "../../components/ActionMenu";
import type { MachineSummary } from "../../remote/desktopStatus";
import type { RemoteSession } from "../../remote/types";

/**
 * The header's two page tools, wired to the list they act on.
 *
 * `SessionsScreen.test.ts` draws the screen with the list stubbed out, which is
 * how its own chrome is tested — but the tools in that header are only half a
 * feature without the list: search and batch selection open *there*. So this
 * file keeps the real list and asks the one question the other file cannot:
 * does the header's menu item actually reach it?
 */

let mockApps = [{
  id: "watchlist",
  title: "Watchlist",
  description: null,
  icon: null,
  hasBackend: false,
  hasWidget: false,
  pinned: false,
  status: "ok" as const,
  error: null,
  lastOpened: null,
  draft: false,
}];
const mockRemote = {
  desktops: [{ desktopId: "desktop_1", pairId: "p1", name: "Studio" }],
  credentials: { pairId: "p1", expectedDesktopId: "desktop_1" },
  workspaces: [] as { id: string; name: string; path: string }[],
  sessions: [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
  ] as RemoteSession[],
  unreadSessions: new Set<string>(),
  connectionPresentation: {
    level: "connected",
    titleKey: "connection.connected",
    hintKey: "connection.offlineHint",
  },
  desktopOnline: true,
  capabilities: new Set<string>(["apps_v1"]),
  listApps: jest.fn(async () => ({ apps: mockApps, serverRunning: true })),
  desktopSettingsRevision: 0,
  skillsRevision: 0,
  phase: "connected",
  hasConnectedContent: true,
  error: null,
  presence: null,
  catalogs: {
    catalogs: [],
    machines: [] as MachineSummary[],
    refresh: async () => {},
    reconnect: () => {},
    commandsFor: () => null,
    takeControlFor: async () => undefined,
    readWorkspaces: async () => [],
  },
  newConversation: jest.fn(),
  newConversationOn: jest.fn(async () => {}),
  reconnect: jest.fn(),
  takeControl: jest.fn(async () => {}),
  clearError: jest.fn(),
  selectSession: jest.fn(),
  switchDesktop: jest.fn(async () => {}),
  selectSessionOnDesktop: jest.fn(async () => {}),
  openSessionOnDesktop: jest.fn(async () => {}),
  deleteSession: jest.fn(async () => {}),
  rename: jest.fn(async () => {}),
  generateTitle: jest.fn(async () => "Generated"),
  setSessionPinned: jest.fn(async () => {}),
  unpair: jest.fn(async () => {}),
  renameWorkspace: jest.fn(async () => {}),
  setWorkspacePinned: jest.fn(async () => {}),
  deleteWorkspace: jest.fn(async () => {}),
  createWorkspace: jest.fn(async () => ({ id: "w9", name: "New", path: "/host/new" })),
  refreshWorkspaces: jest.fn(async () => {}),
  refreshModels: jest.fn(async () => {}),
  getDesktopSettings: jest.fn(async () => ({})),
  listSettingsModels: jest.fn(async () => []),
  listInstalledSkills: jest.fn(async () => []),
  listAvailableSkills: jest.fn(async () => []),
};
jest.mock("../../remote/RemoteContext", () => {
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const React = require("react");
  return {
    DesktopScope: ({ children }: { children?: unknown }) => React.createElement(React.Fragment, null, children),
    useRemoteControls: () => mockRemote,
    useRemote: () => mockRemote,
  };
});
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { name?: string; title?: string; count?: number }) =>
      options?.title
        ? `${key}:${options.title}`
        : options?.count !== undefined
          ? `${key}:${options.count}`
          : options?.name
            ? `${key}:${options.name}`
            : key,
    i18n: { language: "en" },
  }),
}));
jest.mock("lucide-react-native", () => Object.fromEntries(
  [
    "Archive", "ArrowLeft", "Check", "CheckCheck", "ChevronDown", "ChevronLeft", "ChevronRight",
    "CircleAlert", "Folder", "Layers", "LayoutGrid", "ListChecks", "LogOut", "MessageCircle", "Minus",
    "Monitor", "MonitorOff", "MoreHorizontal", "Pencil", "Pin", "Plus", "Search",
    "Settings", "Trash2", "Unplug", "X",
  ].map(name => [name, name]),
));
jest.mock("react-native-safe-area-context", () => ({
  SafeAreaView: "SafeAreaView",
  useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }),
}));
jest.mock("../../i18n/LanguageSettings", () => ({ LanguageSettings: () => null }));
jest.mock("../../update/prompt", () => ({ promptUpgrade: jest.fn() }));
jest.mock("../../update/update", () => ({ checkForUpdate: jest.fn() }));
jest.mock("../../remote/PeerIconGlyph", () => ({ PeerIconGlyph: "PeerIconGlyph" }));
const mockStorage = new Map<string, string>();
jest.mock("@react-native-async-storage/async-storage", () => ({
  __esModule: true,
  default: {
    getItem: jest.fn(async (key: string) => mockStorage.get(key) ?? null),
    setItem: jest.fn(async (key: string, value: string) => {
      mockStorage.set(key, value);
    }),
    removeItem: jest.fn(async (key: string) => {
      mockStorage.delete(key);
    }),
  },
}));

let tree: ReactTestRenderer;
const onManageDesktops = jest.fn();
const onOpenApps = jest.fn();
const button = (label: string) => tree.root.findAll(node =>
  node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
)[0]!;
/** The header's own sheet, which is the one this file is about. */
const headerMenu = () => tree.root
  .findAllByType(ActionMenu)
  .find(node => node.props.title === "sessions.listActions")!;

beforeEach(async () => {
  jest.clearAllMocks();
  mockApps = [{
    id: "watchlist",
    title: "Watchlist",
    description: null,
    icon: null,
    hasBackend: false,
    hasWidget: false,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: null,
    draft: false,
  }];
  mockRemote.capabilities = new Set<string>(["apps_v1"]);
  act(() => {
    tree = create(createElement(SessionsScreen, { onManageDesktops, onOpenApps }));
  });
  // The folds read the store on mount and the paired desktop's apps are probed;
  // let both land inside act().
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
});
afterEach(() => act(() => tree.unmount()));

const openHeaderMenu = () => act(() => button("sessions.listActions").props.onPress());
const item = (label: string) => headerMenu().findAll(node =>
  node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
)[0]!;
/**
 * Take one action from the header's sheet.
 *
 * A sheet's item only *queues* its action — the sheet has to come down first —
 * so the dismissal is the other half of the tap, exactly as on a device.
 */
const pressItem = (label: string) => {
  const action = item(label);
  act(() => action.props.onPress());
  act(() => { headerMenu().findByType(Modal).props.onDismiss(); });
};

test("the list opens on the recency page", () => {
  // The first question a phone answers is "what was I doing", and that page
  // holds the runs still going above everything else by how recently it moved.
  expect(tree.root.findByType(SessionList).props.tab).toBe("recent");
});

test("the header's More menu opens the apps destination", () => {
  openHeaderMenu();
  pressItem("desktopSettings.apps");
  expect(onOpenApps).toHaveBeenCalledTimes(1);
});

test("the header keeps the apps destination on an app-capable desktop with no apps", async () => {
  act(() => tree.unmount());
  mockApps = [];
  act(() => {
    tree = create(createElement(SessionsScreen, { onManageDesktops, onOpenApps }));
  });
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });

  openHeaderMenu();
  expect(headerMenu().props.actions.map((action: { label: string }) => action.label))
    .toContain("desktopSettings.apps");
});

test("the header hides the apps destination when no paired desktop advertises apps", async () => {
  act(() => tree.unmount());
  mockApps = [];
  mockRemote.capabilities = new Set<string>();
  act(() => {
    tree = create(createElement(SessionsScreen, { onManageDesktops, onOpenApps }));
  });
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });

  openHeaderMenu();
  expect(headerMenu().props.actions.map((action: { label: string }) => action.label))
    .not.toContain("desktopSettings.apps");
  expect(headerMenu().props.actions.map((action: { label: string }) => action.label))
    .toContain("sessions.search");
});

test("the header's search item opens the list's search field", () => {
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  openHeaderMenu();
  pressItem("sessions.search");
  // The field replaces the page bar, and the header — machine, status dots,
  // settings — stays where it was, which is why the field lives in the list.
  const input = tree.root.findByType(TextInput);
  expect(input.props.autoFocus).toBe(true);
  expect(tree.root.findAll(node => node.props.accessibilityRole === "tab")).toHaveLength(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "sessions.settings").length)
    .toBeGreaterThan(0);
});

test("the header's selection item enters a batch on the catalogued rows", () => {
  // The real list, not a stub: this is the wiring the stubbed screen cannot see.
  expect(tree.root.findAllByType(SessionList)).toHaveLength(1);
  openHeaderMenu();
  pressItem("sessions.select");
  // The batch bar is up and holds nothing until rows are ticked; the page bar is
  // gone with it, so no swipe can change page unseen.
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "sessions.selectVisible").length)
    .toBeGreaterThan(0);
  expect(tree.root.findAll(node => node.props.accessibilityRole === "tab")).toHaveLength(0);
  // And it is the real list's own bar: its rows are tickable.
  const row = tree.root.findAll(node =>
    node.props.accessibilityRole === "button" && typeof node.props.onLongPress === "function",
  ).find(node => node.findAllByType(Text).some(text => text.props.children === "First"))!;
  act(() => row.props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length)
    .toBeGreaterThan(0);
});

test("a pinned catalogue can be selected from every page", () => {
  // A pin lifts a row above the groups, and out of its workspace's contents; it
  // does not take the row out of the list, so a catalogue of nothing but pins is
  // a catalogue a batch may hold — on the tree pages exactly as on the recency
  // page. Read from the catalogue rather than from the rows on screen, as the
  // list's own entry is.
  mockRemote.sessions = mockRemote.sessions.map(session => ({ ...session, pinned: true }));
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));

  for (const page of ["recent", "workspace", "chat"] as const) {
    act(() => tree.root.findByType(SessionList).props.onTabChange(page));
    openHeaderMenu();
    expect(item("sessions.select").props.disabled).toBe(false);
    act(() => headerMenu().findByType(Modal).props.onDismiss());
  }

  // The tab is remembered for the life of the app, so put back the one this
  // screen opens on rather than leave the rest of the file on another page.
  act(() => tree.root.findByType(SessionList).props.onTabChange("recent"));

  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
  ];
});

test("a machine that cannot answer offers no batch to hold", () => {
  mockRemote.desktopOnline = false;
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));
  openHeaderMenu();
  expect(item("sessions.select").props.disabled).toBe(true);
  mockRemote.desktopOnline = true;
});

/**
 * The archived shelf is a place the header leads to, and it takes the batch with
 * it.
 *
 * The shelf draws the other half of the catalogue, where nothing can be restored
 * or archived from the phone, so a batch entry offered there would enter a mode
 * whose only action the view refuses. And the list has to be told it is the
 * shelf at all: the header owns the mode, the rows are the list's.
 */
test("the header's archived item puts the list on the shelf, where no batch may open", () => {
  mockRemote.sessions = [
    { sessionId: "a1", threadId: "ta1", title: "Shelved", streaming: false, archived: true },
  ];
  mockRemote.workspaces = [];
  act(() => tree.update(createElement(SessionsScreen, { onManageDesktops })));

  openHeaderMenu();
  pressItem("sessions.archived");
  expect(tree.root.findByType(SessionList).props.archived).toBe(true);

  // The batch entry is gone rather than merely disabled: the shelf has no batch.
  openHeaderMenu();
  expect(item("sessions.select").props.disabled).toBe(true);

  // And the same item says which way the switch now goes.
  expect(headerMenu().findAll(node => node.props.accessibilityLabel === "sessions.backToActive").length)
    .toBeGreaterThan(0);
  act(() => headerMenu().findByType(Modal).props.onDismiss());

  openHeaderMenu();
  pressItem("sessions.backToActive");
  expect(tree.root.findByType(SessionList).props.archived).toBe(false);

  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
  ];
});
