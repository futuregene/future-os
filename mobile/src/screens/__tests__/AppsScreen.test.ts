import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { BackHandler, Text } from "react-native";
import { AppsScreen } from "../AppsScreen";
import { ActionMenu } from "../../components/ActionMenu";
import type { RemoteAppSummary } from "../../remote/appTypes";

const app = (id: string, title: string): RemoteAppSummary => ({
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
});

function remoteWithApps(apps: RemoteAppSummary[]) {
  return {
    capabilities: new Set(["apps_v1"]),
    desktopOnline: true,
    readable: true,
    listApps: jest.fn(async () => ({ apps, serverRunning: true })),
    openApp: jest.fn(async (appId: string) => ({
      appId,
      title: apps.find(item => item.id === appId)?.title ?? appId,
      token: "tok-1",
      html: `<!doctype html><p>${appId}</p>`,
    })),
    requestAppHttp: jest.fn(async () => ({
      status: 200,
      headers: { "content-type": "application/json" },
      body: "e30",
    })),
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
    t: (key: string, options?: { name?: string }) =>
      options?.name ? `${key}: ${options.name}` : key,
  }),
}));
jest.mock("lucide-react-native", () => ({
  ArrowLeft: "ArrowLeft",
  Check: "Check",
  ChevronDown: "ChevronDown",
  RefreshCw: "RefreshCw",
  Search: "Search",
  TriangleAlert: "TriangleAlert",
  X: "X",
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
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
}
const button = (label: string) => tree.root.findAll(node =>
  node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
)[0]!;
const appHint = (name: string) => `desktopSettings.appsOpenHint: ${name}`;
const deviceMenu = () => tree.root.findAllByType(ActionMenu)
  .find(node => node.props.title === "apps.deviceMenuTitle")!;

beforeEach(() => {
  jest.clearAllMocks();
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

test("auto-selects the only desktop with apps and shows its app list immediately", async () => {
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  // Every paired desktop was probed through its own runtime.
  expect(mockScoped.get("d1")!.listApps).toHaveBeenCalledTimes(1);
  expect(mockScoped.get("d2")!.listApps).toHaveBeenCalledTimes(1);

  // The active desktop has apps and is chosen without another tap; the empty
  // desktop is absent from the dropdown.
  expect(button("apps.chooseDesktop: 书房电视")).toBeDefined();
  expect(tree.root.findAll(node => node.props.accessibilityLabel === appHint("Watchlist")).length)
    .toBeGreaterThan(0);
  act(() => button("apps.chooseDesktop: 书房电视").props.onPress());
  expect(deviceMenu().props.actions.map((action: { label: string }) => action.label))
    .toEqual(["书房电视"]);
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

test("shows the empty state when no paired desktop has apps", async () => {
  mockScoped = new Map([
    ["d1", remoteWithApps([])],
    ["d2", remoteWithApps([])],
  ]);
  await act(async () => { tree = create(createElement(AppsScreen, { onBack })); });
  await flush();

  expect(tree.root.findAllByType(Text).map(node => node.props.children))
    .toContain("apps.noDesktopApps");
  expect(tree.root.findAll(node =>
    String(node.props.accessibilityLabel ?? "").startsWith("apps.chooseDesktop"),
  )[0]).toBeUndefined();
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
