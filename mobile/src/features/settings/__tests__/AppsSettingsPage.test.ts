import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Text } from "react-native";
import { AppsSettingsPage } from "../AppsSettingsPage";

const mockRemote = {
  listApps: jest.fn(async () => ({
    apps: [
      { id: "watchlist", title: "Watchlist", description: "Stocks", pinned: false, hasBackend: true, status: "ok" },
      { id: "notes", title: "Notes", description: null, pinned: false, hasBackend: false, status: "ok" },
    ],
    serverRunning: true,
  })),
  openApp: jest.fn(async (appId: string) => ({
    appId,
    title: "Watchlist",
    token: "tok-1",
    html: "<!doctype html><p>app</p>",
  })),
  requestAppHttp: jest.fn(async () => ({
    status: 200,
    headers: { "content-type": "application/json" },
    body: "e30",
  })),
};
let mockRemoteView = mockRemote;
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemoteView }));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string, options?: { name?: string }) => options?.name ? `${key}: ${options.name}` : key }),
}));
jest.mock("lucide-react-native", () => ({ ArrowLeft: "ArrowLeft", RefreshCw: "RefreshCw", TriangleAlert: "TriangleAlert" }));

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
async function flush() { await act(async () => { await Promise.resolve(); }); }

beforeEach(() => {
  jest.clearAllMocks();
  mockRemoteView = mockRemote;
  mockInjected = [];
  mockWebViewProps = null;
  mockRemote.listApps.mockImplementation(async () => ({
    apps: [
      { id: "watchlist", title: "Watchlist", description: "Stocks", pinned: false, hasBackend: true, status: "ok" },
      { id: "notes", title: "Notes", description: null, pinned: false, hasBackend: false, status: "ok" },
    ],
    serverRunning: true,
  }));
  mockRemote.openApp.mockImplementation(async (appId: string) => ({
    appId,
    title: "Watchlist",
    token: "tok-1",
    html: "<!doctype html><p>app</p>",
  }));
  mockRemote.requestAppHttp.mockImplementation(async () => ({
    status: 200,
    headers: { "content-type": "application/json" },
    body: "e30",
  }));
});
afterEach(() => act(() => tree.unmount()));

test("lists the desktop's apps and opens one as a bridge-backed WebView", async () => {
  await act(async () => { tree = create(createElement(AppsSettingsPage, {})); });
  await flush();

  expect(mockRemote.listApps).toHaveBeenCalledTimes(1);
  const card = tree.root.findAll(node => node.props.accessibilityLabel === "desktopSettings.appsOpenHint: Watchlist")[0]!;
  expect(card).toBeDefined();

  await act(async () => card.props.onPress());
  await flush();

  expect(mockRemote.openApp).toHaveBeenCalledWith("watchlist", "light");
  expect(mockWebViewProps).not.toBeNull();
  const view = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>app</p>")[0]!;
  expect(view.props.source.baseUrl).toBe("http://future-app.local/a/watchlist/");

  // The bridge asks for an API call; the page proxies it and resolves the promise.
  await act(async () => {
    mockWebViewProps!.onMessage({
      nativeEvent: { data: JSON.stringify({ type: "future-remote-app:request", requestId: "1", request: { method: "GET", path: "/api/items" } }) },
    });
  });
  await flush();
  expect(mockRemote.requestAppHttp).toHaveBeenCalledWith("watchlist", "tok-1", {
    method: "GET",
    path: "/api/items",
    headers: {},
  });
  expect(mockInjected.some(script => script.includes("__futureRemoteApp") && script.includes("resolve(\"1\""))).toBe(true);
});

test("back leaves an open app before leaving the settings page", async () => {  let handle: { goBack(): boolean } | null = null;
  await act(async () => {
    tree = create(createElement(AppsSettingsPage, { onBackLevel: (next: { goBack(): boolean } | null) => { handle = next; } }));
  });
  await flush();
  expect(handle).not.toBeNull();
  expect(handle!.goBack()).toBe(false);

  const card = tree.root.findAll(node => node.props.accessibilityLabel === "desktopSettings.appsOpenHint: Watchlist")[0]!;
  await act(async () => card.props.onPress());
  await flush();

  await act(async () => { expect(handle!.goBack()).toBe(true); });
  await flush();
  expect(tree.root.findAllByType(Text).map(node => node.props.children)).toContain("desktopSettings.appsHint");
  expect(mockWebViewProps).not.toBeNull();
});

test("a context value change does not restart the list or reload the open app", async () => {
  await act(async () => { tree = create(createElement(AppsSettingsPage, {})); });
  await flush();
  const card = tree.root.findAll(node => node.props.accessibilityLabel === "desktopSettings.appsOpenHint: Watchlist")[0]!;
  await act(async () => card.props.onPress());
  await flush();
  const firstSource = tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>app</p>")[0]!.props.source;

  mockRemoteView = { ...mockRemote };
  await act(async () => { tree.update(createElement(AppsSettingsPage, {})); });
  await flush();

  expect(mockRemote.listApps).toHaveBeenCalledTimes(1);
  expect(mockRemote.openApp).toHaveBeenCalledTimes(1);
  expect(tree.root.findAll(node => node.props.source?.html === "<!doctype html><p>app</p>")[0]!.props.source).toBe(firstSource);
});

test("a failed open shows the error with a retry", async () => {
  mockRemote.openApp.mockImplementation(async () => { throw new Error("desktop_offline"); });
  await act(async () => { tree = create(createElement(AppsSettingsPage, {})); });
  await flush();
  const card = tree.root.findAll(node => node.props.accessibilityLabel === "desktopSettings.appsOpenHint: Watchlist")[0]!;
  await act(async () => card.props.onPress());
  await flush();

  const text = tree.root.findAllByType(Text).map(node => node.props.children);
  expect(text).toContain("desktopSettings.appsOpenFailed");
  expect(text).toContain("desktop_offline");
});
