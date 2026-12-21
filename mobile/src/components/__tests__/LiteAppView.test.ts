import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Text } from "react-native";
import { LiteAppView } from "../LiteAppView";
import type {
  LiteApp,
  RemoteAppHttpRequest,
  RemoteAppHttpResponse,
  RemoteAppSummary,
} from "../../remote/appTypes";
import type { LiteLoader } from "../../remote/liteApp";

jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { error?: string }) =>
      options?.error ? `${key}: ${options.error}` : key,
  }),
}));

function jsonBody(payload: unknown): string {
  return Buffer.from(JSON.stringify(payload), "utf8").toString("base64url");
}

function appWith(lite: LiteApp): RemoteAppSummary {
  return {
    id: "demo",
    title: "Demo",
    description: null,
    icon: null,
    hasBackend: false,
    hasWidget: false,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: null,
    draft: false,
    lite,
  };
}

function fakeLoader() {
  return {
    renewToken: jest.fn(async (_appId: string): Promise<string> => "tok-1"),
    requestHttp: jest.fn(async (_appId: string, _token: string, _request: RemoteAppHttpRequest): Promise<RemoteAppHttpResponse> => ({
      status: 200,
      headers: { "content-type": "application/json" },
      body: jsonBody({ issues: { open: 4 } }),
    })),
  };
}

let tree: ReactTestRenderer | undefined;
afterEach(() => { act(() => { tree?.unmount(); }); });

function render(app: RemoteAppSummary, loader: LiteLoader, props: Partial<{
  active: boolean;
  reloadNonce: number;
}> = {}) {
  act(() => {
    tree = create(createElement(LiteAppView, { app, loader, ...props }));
  });
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await new Promise(resolve => setTimeout(resolve, 0));
    await Promise.resolve();
  });
}

/** Every string painted by a text node, in render order. */
function painted(): string {
  return tree!.root
    .findAllByType(Text)
    .map(node => Array.isArray(node.props.children)
      ? node.props.children.filter((part: unknown) => typeof part === "string").join("")
      : typeof node.props.children === "string" ? node.props.children : "")
    .join("\n");
}

function hostById(id: string) {
  return tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === id);
}

const allTypesLite: LiteApp = {
  title: "At a glance",
  components: [
    { type: "metric", label: "Open issues", unit: "items", hint: "Updated today", value: 3 },
    { type: "text", title: "Note", text: "Reads the app backend" },
    { type: "list", title: "Steps", items: ["Check logs", "Ship it"] },
    { type: "table", title: "Rows", columns: ["Key", "Value"], rows: [["a", 1], ["b", true]] },
    { type: "bar", title: "Counts", items: [{ label: "Alpha", value: 3 }, { label: "Beta", value: 1.5 }] },
    { type: "line", title: "Trend", points: [1, 3, 2] },
  ],
};

test("renders all six inline component types natively without fetching or a WebView", () => {
  const loader = fakeLoader();
  render(appWith(allTypesLite), loader);

  expect(hostById("apps-lite-view")).toHaveLength(1);
  for (const type of ["metric", "text", "list", "table", "bar", "line"]) {
    expect(hostById(`apps-lite-component-${type}`)).toHaveLength(1);
  }
  expect(hostById("apps-lite-list")).toHaveLength(1);
  expect(hostById("apps-lite-table")).toHaveLength(1);
  expect(hostById("apps-lite-bar")).toHaveLength(1);
  expect(hostById("apps-lite-line")).toHaveLength(1);

  const text = painted();
  expect(text).toContain("At a glance");
  expect(text).toContain("Open issues");
  expect(text).toContain("3");
  expect(text).toContain("items");
  expect(text).toContain("Updated today");
  expect(text).toContain("Reads the app backend");
  expect(text).toContain("Check logs");
  expect(text).toContain("Ship it");
  expect(text).toContain("Key");
  expect(text).toContain("true");
  expect(text).toContain("Alpha");
  expect(text).toContain("1.5");
  expect(text).toContain("Trend");

  expect(loader.renewToken).not.toHaveBeenCalled();
  expect(loader.requestHttp).not.toHaveBeenCalled();
});

test("a sourced component waits for the app session and app_http, then paints the selected path", async () => {
  const lite: LiteApp = {
    components: [
      { type: "metric", label: "Open issues", source: { api: "/api/summary", path: "issues.open" } },
      { type: "text", title: "Inline", text: "Shown immediately" },
    ],
  };
  let resolveToken!: (token: string) => void;
  const loader = fakeLoader();
  loader.renewToken.mockImplementationOnce(() => new Promise(resolve => { resolveToken = resolve; }));
  render(appWith(lite), loader);

  expect(hostById("apps-lite-loading")).toHaveLength(1);
  expect(loader.renewToken).toHaveBeenCalledWith("demo");
  expect(loader.requestHttp).not.toHaveBeenCalled();

  await act(async () => { resolveToken("tok-7"); });
  await flush();

  expect(loader.requestHttp).toHaveBeenCalledWith("demo", "tok-7", {
    method: "GET",
    path: "/api/summary",
    headers: {},
  });
  expect(hostById("apps-lite-loading")).toHaveLength(0);
  const text = painted();
  expect(text).toContain("4");
  expect(text).toContain("Shown immediately");
});

test("a source error is isolated to its component and a missing path renders the empty state", async () => {
  const lite: LiteApp = {
    components: [
      { type: "metric", label: "Broken", source: { api: "/api/summary" } },
      { type: "metric", label: "Missing", source: { api: "/api/other", path: "issues.missing" } },
      { type: "text", text: "Still visible" },
    ],
  };
  const loader = fakeLoader();
  loader.requestHttp.mockImplementation(async (_appId: string, _token: string, request: RemoteAppHttpRequest) => {
    if (request.path === "/api/summary") {
      return { status: 500, headers: {}, body: jsonBody({ error: "backend down" }) };
    }
    return { status: 200, headers: {}, body: jsonBody({ issues: { open: 1 } }) };
  });
  render(appWith(lite), loader);
  await flush();

  const text = painted();
  expect(text).toContain("apps.lite.sourceError: backend down");
  expect(text).toContain("apps.lite.empty");
  expect(text).toContain("Still visible");
});

test("invalid data shapes render the invalid-data note instead of crashing", async () => {
  const lite: LiteApp = {
    components: [
      { type: "bar", items: [{ label: "A", value: 1 }], source: { api: "/api/bar" } },
    ],
  };
  const loader = fakeLoader();
  loader.requestHttp.mockResolvedValueOnce({
    status: 200,
    headers: {},
    body: jsonBody({ wrong: "shape" }),
  });
  render(appWith(lite), loader);
  await flush();
  expect(painted()).toContain("apps.lite.invalidData");
});

test("the header refresh nonce re-reads sourced data", async () => {
  const lite: LiteApp = {
    components: [
      { type: "metric", label: "Open", source: { api: "/api/summary", path: "issues.open" } },
    ],
  };
  const loader = fakeLoader();
  render(appWith(lite), loader, { reloadNonce: 0 });
  await flush();
  expect(loader.renewToken).toHaveBeenCalledTimes(1);
  expect(loader.requestHttp).toHaveBeenCalledTimes(1);

  act(() => {
    tree!.update(createElement(LiteAppView, {
      app: appWith(lite),
      loader,
      reloadNonce: 1,
    }));
  });
  await flush();
  expect(loader.renewToken).toHaveBeenCalledTimes(2);
  expect(loader.requestHttp).toHaveBeenCalledTimes(2);
});

test("a failed session shows the source error inside the component", async () => {
  const lite: LiteApp = {
    components: [{ type: "text", source: { api: "/api/note" } }],
  };
  const loader = fakeLoader();
  let rejectFirst!: (error: Error) => void;
  loader.renewToken.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectFirst = reject; }));
  render(appWith(lite), loader);
  await act(async () => { rejectFirst(new Error("offline")); });
  await flush();
  // Per-source session failures are shown inside the component and the view
  // still renders its retryable error box.
  expect(painted()).toContain("apps.lite.sourceError: offline");
});
