import { createElement } from "react";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { BackHandler, Keyboard, KeyboardAvoidingView, Modal, Platform, StyleSheet, Text } from "react-native";
import { AppsScreen } from "../AppsScreen";
import { ActionMenu } from "../../components/ActionMenu";
import { Button } from "../../components/Button";
import type { RemoteAppSnapshot, RemoteAppSummary, LiteApp } from "../../remote/appTypes";
import { desktopDraftKey } from "../../remote/desktopDraftKey";
import { loadSessionDraft, saveSessionDraft } from "../../remote/draftStorage";
import { saveAppsCatalogCache } from "../../remote/appsCatalogCache";

const app = (id: string, title: string, overrides: Partial<RemoteAppSummary> = {}): RemoteAppSummary => ({
  id,
  title,
  description: null,
  icon: null,
  hasBackend: false,
  pinned: false,
  status: "ok",
  error: null,
  lastOpened: null,
  draft: false,
  ...overrides,
});

function remoteWithApps(apps: RemoteAppSummary[], capabilities = ["apps_v1", "apps_edit_v1", "apps_manage_v1"]) {
  return {
    capabilities: new Set(capabilities),
    desktopOnline: true,
    readable: true,
    workspaces: [{ id: "other", name: "应用", path: "/projects/apps", description: "" }],
    refreshWorkspaces: jest.fn(async () => undefined),
    listApps: jest.fn(async (): Promise<RemoteAppSnapshot> => ({ apps, serverRunning: true, workspaceId: "ws-apps" })),
    openApp: jest.fn(async (appId: string) => ({
      appId,
      title: apps.find(item => item.id === appId)?.title ?? appId,
      token: "tok-1",
      html: `<!doctype html><p>${appId}</p>`,
    })),
    renewAppToken: jest.fn(async () => "tok-2"),
    requestAppHttp: jest.fn(async () => ({
      status: 200,
      headers: { "content-type": "application/json" },
      body: "e30",
    })),
    updateAppMeta: jest.fn(async () => ({})),
    setAppPinned: jest.fn(async () => undefined),
    moveApp: jest.fn(async () => undefined),
    deleteApp: jest.fn(async () => undefined),
    prepareAppModify: jest.fn(async () => ({
      workspace: { id: "ws-watchlist", name: "Watchlist", path: "/apps/watchlist" },
      sessionId: "sess-1",
      threadId: "thread-1",
    })),
    openSessionOnDesktop: jest.fn(async () => undefined),
    newConversationOn: jest.fn(async () => undefined),
    sendMessage: jest.fn(async () => undefined),
  };
}

let mockRootRemote = {
  desktops: [
    { desktopId: "d1", pairId: "p1", name: "书房电视" },
    { desktopId: "d2", pairId: "p2", name: "公司电脑" },
  ],
  activeDesktopId: "d1" as string | null,
};
let mockScoped = new Map<string, ReturnType<typeof remoteWithApps>>();

jest.mock("../../remote/RemoteContext", () => {
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const React = require("react");
  const Scope = React.createContext(null);
  return {
    DesktopScope: ({ desktopId, children }: { desktopId: string; children?: unknown }) =>
      React.createElement(Scope.Provider, { value: desktopId }, children),
    useRemoteControls: () => {
      const desktopId = React.useContext(Scope);
      return desktopId ? mockScoped.get(desktopId) : mockRootRemote;
    },
  };
});
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { name?: string; title?: string; id?: string; selector?: string; error?: string }) => {
      if (options?.selector) return `${key}: ${options.selector}`;
      if (options?.error) return `${key}: ${options.error}`;
      const label = options?.name ?? options?.title;
      const withId = options?.id ? `${label ?? ""} (${options.id})` : label;
      return withId ? `${key}: ${withId}` : key;
    },
    i18n: { language: "en" },
  }),
}));
jest.mock("lucide-react-native", () => ({
  ArrowLeft: "ArrowLeft",
  Check: "Check",
  ChevronDown: "ChevronDown",
  GripVertical: "GripVertical",
  ImagePlus: "ImagePlus",
  Pencil: "Pencil",
  Pin: "Pin",
  PinOff: "PinOff",
  Plus: "Plus",
  RefreshCw: "RefreshCw",
  Search: "Search",
  Trash2: "Trash2",
  TriangleAlert: "TriangleAlert",
  X: "X",
}));
let mockPickerSetAttachments: ((value: unknown) => void) | null = null;
jest.mock("../../features/chat/useAttachmentPicker", () => ({
  useAttachmentPicker: (_attachments: unknown, setAttachments: (value: unknown) => void) => {
    mockPickerSetAttachments = setAttachments;
    return {
      openAttachmentMenu: jest.fn(),
      attachmentMenu: null,
      albumPicker: null,
    };
  },
}));
jest.mock("../../remote/PeerIconGlyph", () => ({ PeerIconGlyph: "PeerIconGlyph" }));
jest.mock("react-native-safe-area-context", () => ({
  SafeAreaView: "SafeAreaView",
  useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }),
}));

let mockInjected: string[] = [];
let mockWebViewProps: { onMessage(event: { nativeEvent: { data: string } }): void } | null = null;
jest.mock("react-native-webview", () => {
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const React = require("react");
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { View } = require("react-native");
  const WebView = React.forwardRef((props: Record<string, unknown>, ref: unknown) => {
    mockWebViewProps = props as never;
    React.useImperativeHandle(ref, () => ({ injectJavaScript: (script: string) => { mockInjected.push(script); } }));
    return React.createElement(View, props);
  });
  WebView.isFileUploadSupported = async () => true;
  WebView.displayName = "WebView";
  return { __esModule: true, WebView, default: WebView };
});

let tree: ReactTestRenderer;
const onBack = jest.fn();
async function flush() {
  await act(async () => {
    await Promise.resolve();
    await new Promise(resolve => setTimeout(resolve, 0));
    await Promise.resolve();
  });
}
const button = (label: string) => tree.root.findAll(node =>
  node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
)[0]!;
const appHint = (name: string) => `desktopSettings.appsOpenHint: ${name}`;
const withLite = (id: string, title: string, lite: LiteApp): RemoteAppSummary => ({
  ...app(id, title),
  lite,
});
function paintedTexts(): string[] {
  return tree.root.findAllByType(Text).map(node => Array.isArray(node.props.children)
    ? node.props.children.filter((part: unknown) => typeof part === "string").join("")
    : String(node.props.children ?? ""));
}
const deviceMenu = () => tree.root.findAllByType(ActionMenu)
  .find(node => node.props.title === "apps.deviceMenuTitle")!;

beforeEach(() => {
  jest.clearAllMocks();
  void AsyncStorage.clear();
  mockInjected = [];
  mockWebViewProps = null;
  mockRootRemote = {
    desktops: [
      { desktopId: "d1", pairId: "p1", name: "书房电视" },
      { desktopId: "d2", pairId: "p2", name: "公司电脑" },
    ],
    activeDesktopId: "d1",
  };
  mockScoped = new Map([
    ["d1", remoteWithApps([app("watchlist", "Watchlist")])],
    ["d2", remoteWithApps([])],
  ]);
});
afterEach(() => act(() => tree.unmount()));

test("auto-selects the only desktop with apps and keeps empty app-capable desktops selectable", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  // Every paired desktop was probed through its own runtime.
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(1);
  expect(mockScoped.get("d2")!.listApps).toHaveBeenCalledTimes(1);

  // The active desktop has apps and is chosen without another tap; the empty
  // desktop that advertises apps is still offered for its empty state.
  expect(button("apps.chooseDesktop: 书房电视")).toBeDefined();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);
  act(() => button("apps.chooseDesktop: 书房电视").props.onPress());
  expect(deviceMenu().props.actions.map((action: { label: string }) => action.label))
    .toEqual(["书房电视", "公司电脑"]);
});

test("prefers the active desktop among several with apps, and switches from the dropdown", async () => {
  mockRootRemote = {
    desktops: [
      { desktopId: "d1", pairId: "p1", name: "书房电视" },
      { desktopId: "d2", pairId: "p2", name: "公司电脑" },
    ],
    activeDesktopId: "d2",
  };
  mockScoped = new Map([
    ["d1", remoteWithApps([app("watchlist", "Watchlist")])],
    ["d2", remoteWithApps([app("notes", "Notes")])],
  ]);

  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  // Active desktop has apps, so it leads — but both app-capable desktops are
  // offered, and the active one is shown right away.
  expect(button("apps.chooseDesktop: 公司电脑")).toBeDefined();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Notes")).length)
    .toBeGreaterThan(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBe(0);

  act(() => button("apps.chooseDesktop: 公司电脑").props.onPress());
  expect(deviceMenu().props.actions.map((action: { label: string }) => action.label))
    .toEqual(["书房电视", "公司电脑"]);

  const switchAction = deviceMenu().props.actions.find((action: { label: string }) => action.label === "书房电视");
  act(() => switchAction.onPress());
  await flush();
  expect(button("apps.chooseDesktop: 书房电视")).toBeDefined();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);
});

test("shows a blank no-apps page when every app-capable desktop is empty", async () => {
  mockScoped = new Map([
    ["d1", remoteWithApps([])],
    ["d2", remoteWithApps([])],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  // No empty desktop is auto-selected: the page starts blank with only the
  // desktop picker, while the empty desktop stays offered in the menu.
  expect(button("apps.chooseDesktop")).toBeDefined();
  expect(tree.root.findAll(node =>
    String(node.props.accessibilityLabel ?? "").startsWith("apps.chooseDesktop: "),
  )).toHaveLength(0);
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("apps.noAppsAnywhere");
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.createApp"))
    .toHaveLength(0);

  act(() => button("apps.chooseDesktop").props.onPress());
  expect(deviceMenu().props.actions.map((action: { label: string }) => action.label))
    .toEqual(["书房电视", "公司电脑"]);
  const pick = deviceMenu().props.actions.find((action: { label: string }) => action.label === "书房电视");
  await act(async () => pick.onPress());
  await flush();

  expect(button("apps.chooseDesktop: 书房电视")).toBeDefined();
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("desktopSettings.appsEmpty");
  expect(button("apps.createApp")).toBeDefined();

  await act(async () => button("apps.createApp").props.onPress());
  await flush();
  const remote = mockScoped.get("d1")!;
  expect(remote.newConversationOn).toHaveBeenCalledWith("d1", "workspace", "ws-apps");
  expect(remote.refreshWorkspaces).toHaveBeenCalledTimes(1);
  expect(remote.sendMessage).not.toHaveBeenCalled();
  expect(onBack).toHaveBeenCalledTimes(1);
});

test("the create card opens an unsent draft in the selected desktop's shared repo", async () => {
  const remote = remoteWithApps([app("watchlist", "Watchlist")]);
  remote.listApps.mockResolvedValueOnce({
    apps: [app("watchlist", "Watchlist")], serverRunning: true, workspaceId: "ws-company",
  });
  remote.workspaces.push({ id: "ws-company", name: "Tools", path: "/custom/apps", description: "" });
  mockScoped = new Map([["d1", remoteWithApps([])], ["d2", remote]]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  const createCard = button("apps.createAppCard");
  expect(createCard).toBeDefined();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);

  await act(async () => createCard.props.onPress());
  await flush();
  expect(remote.newConversationOn).toHaveBeenCalledWith("d2", "workspace", "ws-company");
  expect(mockScoped.get("d1")!.newConversationOn).not.toHaveBeenCalled();
  expect(remote.refreshWorkspaces).not.toHaveBeenCalled();
  expect(remote.prepareAppModify).not.toHaveBeenCalled();
  expect(remote.sendMessage).not.toHaveBeenCalled();
  expect(await loadSessionDraft(desktopDraftKey("d2"))).toMatchObject({ text: "apps.createPrompt", attachments: [] });
  expect(onBack).toHaveBeenCalledTimes(1);
});

test("older hosts can identify the shared apps root, not a legacy per-app workspace", async () => {
  const remote = mockScoped.get("d1")!;
  remote.listApps.mockResolvedValueOnce({ apps: [app("notes", "Notes")], serverRunning: true });
  remote.workspaces.push(
    { id: "old", name: "Notes", path: "C:\\Future\\apps\\notes", description: "FutureOS 应用" },
    { id: "root", name: "应用", path: "C:\\Future\\apps", description: "FutureOS 应用" },
  );
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button("apps.createAppCard").props.onPress());
  await flush();
  expect(remote.newConversationOn).toHaveBeenCalledWith("d1", "workspace", "root");
});

test("a missing apps workspace preserves the draft instead of falling back to chat", async () => {
  const remote = mockScoped.get("d1")!;
  remote.listApps.mockResolvedValueOnce({ apps: [app("notes", "Notes")], serverRunning: true, workspaceId: null });
  await saveSessionDraft(desktopDraftKey("d1"), { text: "prior", attachments: [] });
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button("apps.createAppCard").props.onPress());
  await flush();
  expect(paintedTexts()).toContain("apps.workspaceUnavailable");
  expect(remote.newConversationOn).not.toHaveBeenCalled();
  expect(await loadSessionDraft(desktopDraftKey("d1"))).toMatchObject({ text: "prior" });
  expect(onBack).not.toHaveBeenCalled();
});

test("shows the blank no-apps page when the app-capable desktop went offline", async () => {
  mockScoped = new Map([
    ["d1", { ...remoteWithApps([app("watchlist", "Watchlist")]), desktopOnline: false }],
    ["d2", { ...remoteWithApps([app("notes", "Notes")]), desktopOnline: false }],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(button("apps.chooseDesktop")).toBeDefined();
  expect(tree.root.findAll(node =>
    String(node.props.accessibilityLabel ?? "").startsWith("apps.chooseDesktop: "),
  )).toHaveLength(0);
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("apps.noAppsAnywhere");
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .not.toContain("superseded");
});

test("shows cached apps offline with an offline note", async () => {
  await saveAppsCatalogCache("d1", {
    apps: [app("watchlist", "Watchlist")],
    serverRunning: true,
  });
  mockScoped = new Map([
    ["d1", {
      ...remoteWithApps([app("watchlist", "Watchlist")]),
      desktopOnline: false,
    }],
    ["d2", remoteWithApps([app("notes", "Notes")])],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("apps.offlineCached");
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);
});

test("shows the unsupported-device empty state when no paired desktop advertises apps", async () => {
  mockScoped = new Map([
    ["d1", remoteWithApps([], [])],
    ["d2", remoteWithApps([], [])],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("apps.noDesktopApps");
  expect(tree.root.findAll(node =>
    String(node.props.accessibilityLabel ?? "").startsWith("apps.chooseDesktop"),
  )[0]).toBeUndefined();
});

test("shows a draft app as building and opens it once the draft flag clears", async () => {
  const draft = { ...app("castle", "暮石堡"), draft: true };
  mockScoped.set("d1", remoteWithApps([draft]));
  const remote = mockScoped.get("d1")!;
  remote.listApps
    .mockResolvedValueOnce({ apps: [draft], serverRunning: true })
    .mockResolvedValueOnce({ apps: [{ ...draft, draft: false }], serverRunning: true });
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => button(appHint("暮石堡")).props.onPress());
  await flush();
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.testID === "apps-app-building").length)
    .toBeGreaterThan(0);
  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("desktopSettings.appsBuildingTitle");

  await act(async () => button("desktopSettings.appsReload").props.onPress());
  await flush();
  expect(remote.openApp).toHaveBeenCalledWith("castle", "light");
  expect(tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>castle</p>"))
    .not.toHaveLength(0);
});

test("opens an app as a bridge-backed WebView and back returns to the list", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  const card = button(appHint("Watchlist"));
  await act(async () => card.props.onPress());
  await flush();

  expect(mockScoped.get("d1")!.openApp).toHaveBeenCalledWith("watchlist", "light");
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  expect(view.props.source.baseUrl).toBe("http://future-app.local/a/watchlist/");
  // The app owns the screen: the list title and device dropdown are gone while
  // it is open.
  expect(tree.root.findAll(node =>
    String(node.props.accessibilityLabel ?? "").startsWith("apps.chooseDesktop"),
  )).toHaveLength(0);

  await act(async () => {
    mockWebViewProps!.onMessage({
      nativeEvent: { data: JSON.stringify({ type: "future-remote-app:request", requestId: "1", request: { method: "GET", path: "/api/items" } }) },
    });
  });
  await flush();
  expect(mockScoped.get("d1")!.requestAppHttp).toHaveBeenCalledWith("watchlist", "tok-1", {
    method: "GET",
    path: "/api/items",
    headers: {},
  });
  expect(mockInjected.some(script => script.includes("__futureRemoteApp") && script.includes("resolve(\"1\""))).toBe(true);

  // The app header's back arrow returns to this desktop's list, not all the way
  // out of the Apps screen.
  act(() => button("common.back").props.onPress());
  await flush();
  expect(onBack).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("apps.title");
});

test("Android edge-to-edge lifts the open app and its modify panel above the measured keyboard", async () => {
  const originalOS = Platform.OS;
  Platform.OS = "android";
  type Handler = (event: { endCoordinates: { height: number } }) => void;
  const handlers = new Map<string, Handler[]>();
  const addListener = jest.spyOn(Keyboard, "addListener").mockImplementation(((
    name: string,
    callback: Handler,
  ) => {
    handlers.set(name, [...(handlers.get(name) ?? []), callback]);
    return { remove: jest.fn() };
  }) as never);
  try {
    await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
    await flush();
    await act(async () => button(appHint("Watchlist")).props.onPress());
    await flush();
    act(() => button("apps.modify").props.onPress());
    await flush();

    const lift = () => StyleSheet.flatten(
      tree.root.findByType(KeyboardAvoidingView).props.style,
    ).paddingBottom;
    expect(lift()).toBeUndefined();
    expect(tree.root.findAll(node => node.props.testID === "apps-modify-panel").length)
      .toBeGreaterThan(0);

    // Android edge-to-edge never shrinks the window for the IME, so the app
    // frame (and the bottom-anchored modify panel / annotation popover inside
    // it) has to reserve the keyboard's height itself.
    expect(handlers.get("keyboardDidShow")?.length).toBeGreaterThanOrEqual(1);
    for (const handler of handlers.get("keyboardDidShow")!) {
      act(() => handler({ endCoordinates: { height: 300 } }));
    }
    expect(lift()).toBe(300);

    for (const handler of handlers.get("keyboardDidHide")!) {
      act(() => handler({ endCoordinates: { height: 0 } }));
    }
    expect(lift()).toBeUndefined();
  } finally {
    addListener.mockRestore();
    Platform.OS = originalOS;
  }
});

test("a 401 from the app WebView renews the token without reopening the bundle", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  mockInjected = [];

  await act(async () => {
    mockWebViewProps!.onMessage({
      nativeEvent: { data: JSON.stringify({ type: "future-app:unauthorized" }) },
    });
  });
  await flush();

  expect(mockScoped.get("d1")!.renewAppToken).toHaveBeenCalledWith("watchlist");
  expect(mockScoped.get("d1")!.openApp).toHaveBeenCalledTimes(1);
  expect(mockInjected.some(script => script.includes("future-app:token") && script.includes("tok-2"))).toBe(true);
});

test("the list refresh re-reads only the selected desktop's apps", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(1);

  await act(async () => button("desktopSettings.refresh").props.onPress());
  await flush();
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(2);
  expect(mockScoped.get("d2")!.listApps).toHaveBeenCalledTimes(1);
});

test("system back leaves an open app for the list before leaving the screen", async () => {
  type BackHandlerFn = Parameters<typeof BackHandler.addEventListener>[1];
  const handlers: BackHandlerFn[] = [];
  const subscribe = jest.spyOn(BackHandler, "addEventListener")
    .mockImplementation((_event, handler) => {
      handlers.push(handler);
      return { remove: jest.fn() };
    });
  try {
    await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
    await flush();

    // On the list, system back leaves the Apps destination.
    act(() => { expect(handlers.at(-1)!({} as never)).toBe(true); });
    expect(onBack).toHaveBeenCalledTimes(1);

    const card = button(appHint("Watchlist"));
    await act(async () => card.props.onPress());
    await flush();

    // Inside an app, system back closes only the app and stays on its list.
    act(() => { expect(handlers.at(-1)!({} as never)).toBe(true); });
    await flush();
    expect(onBack).toHaveBeenCalledTimes(1);
    expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
      .toBeGreaterThan(0);
    expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("apps.title");
  }
  finally {
    subscribe.mockRestore();
  }
});

test("edits an app's name and description and refreshes the list", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => button("apps.editAction: Watchlist").props.onPress());
  const nameInput = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.editName" && typeof node.props.onChangeText === "function",
  )[0]!;
  const descriptionInput = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.editDescription" && typeof node.props.onChangeText === "function",
  )[0]!;
  act(() => nameInput.props.onChangeText("My Watchlist"));
  act(() => descriptionInput.props.onChangeText("Stocks I follow"));
  await act(async () => button("apps.editSave").props.onPress());
  await flush();

  expect(mockScoped.get("d1")!.updateAppMeta).toHaveBeenCalledWith("watchlist", {
    title: "My Watchlist",
    description: "Stocks I follow",
  });
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(2);
});

test("puts the small edit button beside the app title without opening the app", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  const card = button(appHint("Watchlist"));
  const edit = button("apps.editAction: Watchlist");
  expect(card.findAll(node =>
    node.props.accessibilityLabel === "apps.editAction: Watchlist" && typeof node.props.onPress === "function",
  )).toHaveLength(1);
  expect(edit.findAll(node => node.props.size === 13)).not.toHaveLength(0);

  await act(async () => edit.props.onPress({ stopPropagation: jest.fn() }));
  expect(mockScoped.get("d1")!.openApp).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.editName").length)
    .toBeGreaterThan(0);
});

test("dragging the modify panel moves it up and down within the app frame", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  act(() => view.props.onLoadEnd());
  await act(async () => button("apps.modify").props.onPress());
  await flush();

  const frame = tree.root.findAll(node => node.props.testID === "apps-app-frame")[0]!;
  const panel = tree.root.findAll(node => node.props.testID === "apps-modify-panel")[0]!;
  act(() => {
    frame.props.onLayout({ nativeEvent: { layout: { height: 500 } } });
    panel.props.onLayout({ nativeEvent: { layout: { height: 200 } } });
  });
  const touchEvent = (currentY: number, timestamp: number) => ({
    nativeEvent: { touches: [{ pageX: 0, pageY: currentY, identifier: 1 }] },
    touchHistory: {
      numberActiveTouches: 1,
      indexOfSingleActiveTouch: 0,
      mostRecentTimeStamp: timestamp,
      touchBank: [{
        touchActive: true,
        startPageX: 0,
        startPageY: 400,
        currentPageX: 0,
        currentPageY: currentY,
        previousPageX: 0,
        previousPageY: 400,
        startTimeStamp: 1,
        currentTimeStamp: timestamp,
        previousTimeStamp: 1,
      }],
    },
  });
  act(() => {
    panel.props.onResponderGrant(touchEvent(400, 1));
    panel.props.onResponderMove(touchEvent(300, 2));
  });
  expect(StyleSheet.flatten(panel.props.style).transform).toEqual([{ translateY: -100 }]);

  // Dragging far up stops at the top of the app frame instead of hiding it.
  act(() => {
    panel.props.onResponderGrant(touchEvent(400, 3));
    panel.props.onResponderMove(touchEvent(20, 4));
  });
  expect(StyleSheet.flatten(panel.props.style).transform).toEqual([{ translateY: -284 }]);

  // Dragging back down returns the box to its bottom resting place.
  act(() => {
    panel.props.onResponderGrant(touchEvent(400, 5));
    panel.props.onResponderMove(touchEvent(700, 6));
  });
  expect(StyleSheet.flatten(panel.props.style).transform).toEqual([{ translateY: 0 }]);
});

test("annotates an element in the app and sends the modification to the reusable conversation", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  act(() => view.props.onLoadEnd());

  await act(async () => button("apps.modify").props.onPress());
  await flush();
  expect(mockInjected.some(script => script.includes("future-app:annotate") && script.includes("\"enabled\":true")))
    .toBe(true);

  await act(async () => {
    mockWebViewProps!.onMessage({
      nativeEvent: {
        data: JSON.stringify({
          type: "future-app:comment",
          selector: "h1.title",
          text: "Watchlist",
          comment: "Make this bigger",
        }),
      },
    });
  });
  await flush();
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("Make this bigger");

  await act(async () => button("apps.annotateSend").props.onPress());
  await flush();
  expect(mockScoped.get("d1")!.prepareAppModify).toHaveBeenCalledWith("watchlist");
  expect(mockScoped.get("d1")!.openSessionOnDesktop).toHaveBeenCalledWith("d1", "sess-1");
  const [prompt, files, , options] = mockScoped.get("d1")!.sendMessage.mock.calls[0] as unknown as [
    string,
    unknown,
    unknown,
    { busyPolicy?: string; appId?: string } | undefined,
  ];
  expect(prompt).toContain("apps.modifyPromptTitle");
  expect(prompt).toContain("apps.modifyElementLine");
  expect(prompt).toContain("h1.title");
  expect(prompt).toContain("Make this bigger");
  expect(files).toBeUndefined();
  // The reusable conversation may still be streaming: the edit must queue in
  // it instead of letting the host refuse the prompt with `session_busy`.
  expect(options).toEqual({ busyPolicy: "enqueue_coalescing", appId: "watchlist" });
  expect(onBack).toHaveBeenCalledTimes(1);
});

test("starts a new workspace conversation when the app has no reusable one", async () => {
  mockScoped.get("d1")!.prepareAppModify.mockResolvedValueOnce({
    workspace: { id: "ws-watchlist", name: "Watchlist", path: "/apps/watchlist" },
    sessionId: null,
    threadId: null,
  } as never);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  act(() => view.props.onLoadEnd());
  await act(async () => button("apps.modify").props.onPress());
  await flush();

  const input = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.annotatePlaceholderGeneral" && typeof node.props.onChangeText === "function",
  )[0]!;
  act(() => input.props.onChangeText("Use a blue accent"));
  await act(async () => button("apps.annotateSend").props.onPress());
  await flush();

  expect(mockScoped.get("d1")!.newConversationOn).toHaveBeenCalledWith("d1", "workspace", "ws-watchlist");
  expect(mockScoped.get("d1")!.openSessionOnDesktop).not.toHaveBeenCalled();
  expect(mockScoped.get("d1")!.sendMessage).toHaveBeenCalledWith(
    expect.stringContaining("Use a blue accent"),
    undefined,
    undefined,
    { busyPolicy: "enqueue_coalescing", appId: "watchlist", mode: "workspace", workspaceId: "ws-watchlist" },
  );
});

test("falls back to a plain new conversation when no apps workspace is available", async () => {
  mockScoped.get("d1")!.prepareAppModify.mockResolvedValueOnce({
    workspace: { id: "", name: "", path: "" },
    sessionId: null,
    threadId: null,
  } as never);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  act(() => view.props.onLoadEnd());
  await act(async () => button("apps.modify").props.onPress());
  await flush();

  const input = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.annotatePlaceholderGeneral" && typeof node.props.onChangeText === "function",
  )[0]!;
  act(() => input.props.onChangeText("Use a blue accent"));
  await act(async () => button("apps.annotateSend").props.onPress());
  await flush();

  expect(mockScoped.get("d1")!.newConversationOn).toHaveBeenCalledWith("d1", "chat", "");
  expect(mockScoped.get("d1")!.sendMessage).toHaveBeenCalledWith(
    expect.stringContaining("Use a blue accent"),
    undefined,
    undefined,
    { busyPolicy: "enqueue_coalescing", appId: "watchlist", mode: "chat" },
  );
});

test("pins and unpins a remote app and refreshes that desktop's list", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => {
    button("apps.pinAction: Watchlist").props.onPress({ stopPropagation: jest.fn() });
  });
  await flush();
  expect(mockScoped.get("d1")!.setAppPinned).toHaveBeenCalledWith("watchlist", true);
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(2);
  expect(mockScoped.get("d1")!.openApp).not.toHaveBeenCalled();
});

test("deletes a remote app after confirmation and refreshes that desktop's list", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => {
    button("apps.deleteAction: Watchlist").props.onPress({ stopPropagation: jest.fn() });
  });
  expect(paintedTexts()).toContain("apps.deleteTitle: Watchlist");
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible === true)!;
  const confirm = modal.findAllByType(Button)
    .find(node => node.props.label === "apps.deleteConfirmAction")!;
  act(() => { confirm.props.onPress(); });
  await act(async () => { modal.props.onDismiss(); });
  await flush();

  expect(mockScoped.get("d1")!.deleteApp).toHaveBeenCalledWith("watchlist");
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(2);
  expect(mockScoped.get("d1")!.openApp).not.toHaveBeenCalled();
});

test("reports a failed app delete instead of leaving it silent", async () => {
  mockScoped.get("d1")!.deleteApp.mockRejectedValueOnce(new Error("app is open"));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => {
    button("apps.deleteAction: Watchlist").props.onPress({ stopPropagation: jest.fn() });
  });
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible === true)!;
  const confirm = modal.findAllByType(Button)
    .find(node => node.props.label === "apps.deleteConfirmAction")!;
  act(() => { confirm.props.onPress(); });
  await act(async () => { modal.props.onDismiss(); });
  await flush();

  expect(paintedTexts()).toContain("apps.deleteFailed: app is open");
});

test("hides the app delete control without apps_manage_v1", async () => {
  mockScoped.set("d1", remoteWithApps([app("watchlist", "Watchlist")], ["apps_v1"]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.deleteAction: Watchlist",
  )).toHaveLength(0);
});

test("drags a remote app handle to reorder within its group", async () => {
  mockScoped.set("d1", remoteWithApps([app("watchlist", "Watchlist"), app("notes", "Notes")]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  const first = button(appHint("Watchlist"));
  const second = button(appHint("Notes"));
  act(() => {
    first.props.onLayout({ nativeEvent: { layout: { y: 0, height: 60 } } });
    second.props.onLayout({ nativeEvent: { layout: { y: 60, height: 60 } } });
  });
  const handle = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.moveAction: Watchlist"
    && typeof node.props.onResponderGrant === "function",
  )[0]!;
  act(() => {
    handle.props.onResponderGrant({ nativeEvent: { pageY: 100 } });
    handle.props.onResponderMove({ nativeEvent: { pageY: 170 } });
  });
  await act(async () => handle.props.onResponderRelease());
  await flush();

  expect(mockScoped.get("d1")!.moveApp).toHaveBeenCalledWith("watchlist", false, 1);
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(2);
});

test("opens a static lite app natively without loading a remote HTML bundle", async () => {
  mockScoped.set("d1", remoteWithApps([
    withLite("quick-reference", "Quick reference", {
      title: "At a glance",
      components: [
        { type: "metric", label: "Done", value: 7 },
        { type: "text", title: "Note", text: "Inline body" },
      ],
    }),
  ]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => button(appHint("Quick reference")).props.onPress());
  await flush();

  const remote = mockScoped.get("d1")!;
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(remote.renewAppToken).not.toHaveBeenCalled();
  expect(mockWebViewProps).toBeNull();
  expect(tree.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-lite-view")).toHaveLength(1);
  expect(tree.root.findAll(node => node.props.source?.html)).toHaveLength(0);
  const texts = paintedTexts();
  expect(texts).toContain("At a glance");
  expect(texts).toContain("7");
  expect(texts).toContain("Inline body");
  // Lite apps still offer Modify for plain-text requests, without a WebView.
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.modify")).not.toHaveLength(0);

  act(() => button("common.back").props.onPress());
  await flush();
  expect(onBack).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Quick reference")).length)
    .toBeGreaterThan(0);
});

test("an app keeps its open frame and photo while the catalog probe briefly drops", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>")[0]!;
  act(() => view.props.onLoadEnd());
  await act(async () => button("apps.modify").props.onPress());
  await flush();

  act(() => {
    mockPickerSetAttachments!((items: unknown[]) => [...items, {
      localUri: "file:///photo.jpg",
      name: "photo.jpg",
      mimeType: "image/jpeg",
      kind: "image",
      originalSize: 10,
      transferSize: 10,
    }]);
  });
  await flush();
  expect(tree.root.findAll(node => node.props.testID === "apps-modify-panel").length).toBeGreaterThan(0);

  // Returning from the system camera can leave the handshake briefly empty:
  // no capabilities, no online desktop. The open app must survive that.
  mockScoped.set("d1", {
    ...remoteWithApps([app("watchlist", "Watchlist")]),
    capabilities: new Set(),
    desktopOnline: false,
  });
  await act(async () => { tree.update(createElement(AppsScreen, { onBack })); });
  await flush();
  mockScoped.set("d1", remoteWithApps([app("watchlist", "Watchlist")]));
  await act(async () => { tree.update(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>watchlist</p>").length)
    .toBeGreaterThan(0);
  expect(tree.root.findAll(node => node.props.testID === "apps-modify-panel").length).toBeGreaterThan(0);
  expect(tree.root.findAll(node => node.props.source?.uri === "file:///photo.jpg").length).toBeGreaterThan(0);
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).not.toContain("apps.title");
});

test("sends a modification for a lite app from the plain-text composer", async () => {
  mockScoped.set("d1", remoteWithApps([
    withLite("quick-reference", "Quick reference", {
      components: [{ type: "text", text: "Inline body" }],
    }),
  ]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Quick reference")).props.onPress());
  await flush();

  await act(async () => button("apps.modify").props.onPress());
  await flush();
  const panel = tree.root.findAll(node => node.props.testID === "apps-modify-panel");
  expect(panel.length).toBeGreaterThan(0);
  // Lite has no DOM elements to annotate: plain text input, no Add button, no iframe messages.
  expect(paintedTexts()).toContain("apps.liteModifyHint");
  expect(button("apps.annotateAttach")).toBeDefined();
  expect(mockInjected).toHaveLength(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.annotateAdd")).toHaveLength(0);

  const input = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.liteModifyPlaceholder"
    && typeof node.props.onChangeText === "function",
  )[0]!;
  expect(input.props.placeholder).toBe("apps.liteModifyPlaceholder");
  expect(button("apps.annotateSend").props.disabled).toBe(true);
  act(() => input.props.onChangeText("Add a second metric"));
  expect(button("apps.annotateSend").props.disabled).toBe(false);

  await act(async () => button("apps.annotateSend").props.onPress());
  await flush();
  const remote = mockScoped.get("d1")!;
  expect(remote.prepareAppModify).toHaveBeenCalledWith("quick-reference");
  expect(remote.openSessionOnDesktop).toHaveBeenCalledWith("d1", "sess-1");
  const [prompt, files] = remote.sendMessage.mock.calls[0] as unknown as [string, unknown];
  expect(prompt).toContain("apps.modifyPromptTitle: Quick reference");
  expect(prompt).toContain("quick-reference");
  expect(prompt).toContain("apps.modifyGeneralLine");
  expect(prompt).toContain("Add a second metric");
  expect(prompt).not.toContain("apps.modifyElementLine");
  expect(files).toBeUndefined();
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(onBack).toHaveBeenCalledTimes(1);
  // The composer closes and clears its draft.
  expect(tree.root.findAll(node => node.props.testID === "apps-modify-panel")).toHaveLength(0);
  await act(async () => button("apps.modify").props.onPress());
  await flush();
  const reopened = tree.root.findAll(node =>
    node.props.accessibilityLabel === "apps.liteModifyPlaceholder"
    && typeof node.props.onChangeText === "function",
  )[0]!;
  expect(reopened.props.value).toBe("");
});

test("hides the lite Modify entry while building or without apps_edit_v1", async () => {
  const lite: LiteApp = { components: [{ type: "text", text: "Draft body" }] };
  const draft = withLite("draftlite", "Draft lite", lite);
  draft.draft = true;
  mockScoped.set("d1", remoteWithApps([draft]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Draft lite")).props.onPress());
  await flush();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.modify")).toHaveLength(0);
  await act(async () => { tree.unmount(); });

  mockScoped.set("d1", remoteWithApps([
    withLite("quick-reference", "Quick reference", lite),
  ], ["apps_v1"]));
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Quick reference")).props.onPress());
  await flush();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.modify")).toHaveLength(0);
});

test("a sourced lite app reuses the remote session and app_http with refresh and back", async () => {
  const remote = remoteWithApps([
    withLite("sourced", "Sourced", {
      components: [
        { type: "metric", label: "Open", source: { api: "/api/summary", path: "issues.open" } },
        { type: "text", title: "Static", text: "Always here" },
      ],
    }),
  ]);
  remote.requestAppHttp.mockResolvedValueOnce({
    status: 200,
    headers: { "content-type": "application/json" },
    body: Buffer.from(JSON.stringify({ issues: { open: 4 } }), "utf8").toString("base64url"),
  });
  mockScoped.set("d1", remote);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => button(appHint("Sourced")).props.onPress());
  await flush();

  expect(remote.openApp).not.toHaveBeenCalled();
  expect(remote.renewAppToken).toHaveBeenCalledWith("sourced");
  expect(remote.requestAppHttp).toHaveBeenCalledWith("sourced", "tok-2", {
    method: "GET",
    path: "/api/summary",
    headers: {},
  });
  expect(paintedTexts()).toContain("4");
  expect(paintedTexts()).toContain("Always here");

  // The header refresh re-reads the sourced route with a fresh session token.
  await act(async () => button("desktopSettings.appsReload").props.onPress());
  await flush();
  expect(remote.renewAppToken).toHaveBeenCalledTimes(2);
  expect(remote.requestAppHttp).toHaveBeenCalledTimes(2);
  expect(paintedTexts()).toContain("apps.lite.empty");

  act(() => button("common.back").props.onPress());
  await flush();
  expect(onBack).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Sourced")).length)
    .toBeGreaterThan(0);
});

test("a failed lite source paints its error inside the native view without a WebView", async () => {
  const remote = remoteWithApps([
    withLite("sourced", "Sourced", {
      components: [
        { type: "metric", label: "Open", source: { api: "/api/summary" } },
      ],
    }),
  ]);
  remote.requestAppHttp.mockResolvedValueOnce({
    status: 500,
    headers: { "content-type": "application/json" },
    body: Buffer.from(JSON.stringify({ error: "boom" }), "utf8").toString("base64url"),
  });
  mockScoped.set("d1", remote);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button(appHint("Sourced")).props.onPress());
  await flush();

  expect(mockWebViewProps).toBeNull();
  expect(paintedTexts()).toContain("apps.lite.sourceError: boom");
});

test("a draft lite app waits for the draft flag to clear before rendering natively", async () => {
  const lite: LiteApp = {
    components: [{ type: "text", text: "Ready now" }],
  };
  const draft = withLite("draftlite", "Draft lite", lite);
  draft.draft = true;
  const remote = remoteWithApps([draft]);
  remote.listApps
    .mockResolvedValueOnce({ apps: [draft], serverRunning: true })
    .mockResolvedValueOnce({
      apps: [{ ...withLite("draftlite", "Draft lite", lite), draft: false }],
      serverRunning: true,
    });
  mockScoped.set("d1", remote);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  await act(async () => button(appHint("Draft lite")).props.onPress());
  await flush();
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.testID === "apps-app-building").length)
    .toBeGreaterThan(0);

  await act(async () => button("desktopSettings.appsReload").props.onPress());
  await flush();
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-lite-view")).toHaveLength(1);
  expect(paintedTexts()).toContain("Ready now");
});

test("cards ignore widget and action metadata, even after a list refresh", async () => {
  // Older cached rows can still contain fields that the phone no longer reads.
  const monitor = {
    ...app("monitor", "Monitor", { description: "System resources" }),
    hasWidget: true,
    actions: [{ id: "refresh", title: "Refresh", method: "POST", path: "/api/refresh" }],
  };
  const remote = { ...remoteWithApps([monitor]), listAppWidgetSummaries: jest.fn(async () => []) };
  mockScoped.set("d1", remote);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  await act(async () => button("desktopSettings.refresh").props.onPress());
  await flush();

  expect(remote.listApps).toHaveBeenCalledTimes(2);
  expect(remote.listAppWidgetSummaries).not.toHaveBeenCalled();
  expect(remote.openApp).not.toHaveBeenCalled();
  expect(button("apps.runAction: Monitor")).toBeUndefined();
  const card = button(appHint("Monitor"));
  expect(card.findAllByType(Text).map(node => node.props.children)).toEqual(["Monitor", "System resources"]);
  await act(async () => card.props.onPress());
  await flush();
  expect(remote.openApp).toHaveBeenCalledWith("monitor", "light");
});

test("hides app editing and management on a desktop that only advertises apps_v1", async () => {
  mockScoped = new Map([
    ["d1", remoteWithApps([app("watchlist", "Watchlist")], ["apps_v1"])],
    ["d2", remoteWithApps([])],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.editAction: Watchlist"))
    .toHaveLength(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.pinAction: Watchlist"))
    .toHaveLength(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.moveAction: Watchlist"))
    .toHaveLength(0);

  await act(async () => button(appHint("Watchlist")).props.onPress());
  await flush();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "apps.modify")).toHaveLength(0);
});
