import type { RemoteAppHttpRequest, RemoteAppHttpResponse } from "../appTypes";
import type { LiteLoader } from "../liteApp";
import {
  fetchLiteSources,
  liteSources,
  parseRemoteLiteApp,
  resolveLiteInput,
  resolveLitePath,
} from "../liteApp";

function jsonBody(payload: unknown): string {
  return Buffer.from(JSON.stringify(payload), "utf8").toString("base64url");
}

const defaultRenew = async (_appId: string): Promise<string> => "tok-1";
const defaultRequest = async (
  _appId: string,
  _token: string,
  _request: RemoteAppHttpRequest,
): Promise<RemoteAppHttpResponse> => ({
  status: 200,
  headers: { "content-type": "application/json" },
  body: jsonBody({ issues: { open: 4 } }),
});

function loader(overrides: Partial<LiteLoader> = {}) {
  return {
    renewToken: jest.fn(overrides.renewToken ?? defaultRenew),
    requestHttp: jest.fn(overrides.requestHttp ?? defaultRequest),
  };
}

test("parseRemoteLiteApp keeps all six declarative component types", () => {
  const lite = parseRemoteLiteApp({
    title: "At a glance",
    refreshSeconds: 30,
    components: [
      { type: "metric", label: "Open", unit: "items", hint: "Today", value: 3 },
      { type: "text", title: "Note", text: "Reads the app backend" },
      { type: "list", title: "Steps", items: ["a", "b"] },
      { type: "table", title: "Rows", columns: ["Key", "Value"], rows: [["a", 1]] },
      { type: "bar", title: "Counts", items: [{ label: "A", value: 2.5 }] },
      { type: "line", title: "Trend", points: [1, 2, 3] },
      { type: "metric", label: "Remote", source: { api: "/api/summary", path: "issues.open" } },
    ],
  });
  expect(lite?.title).toBe("At a glance");
  expect(lite?.refreshSeconds).toBe(30);
  expect(lite?.components.map(component => component.type)).toEqual([
    "metric", "text", "list", "table", "bar", "line", "metric",
  ]);
  expect(lite?.components[0]).toMatchObject({ type: "metric", label: "Open", value: 3, unit: "items", hint: "Today" });
  expect(lite?.components[6]).toMatchObject({ type: "metric", source: { api: "/api/summary", path: "issues.open" } });
});

test("parseRemoteLiteApp rejects malformed lite declarations so the HTML path stays available", () => {
  expect(parseRemoteLiteApp(undefined)).toBeNull();
  expect(parseRemoteLiteApp(null)).toBeNull();
  expect(parseRemoteLiteApp({ components: [] })).toBeNull();
  expect(parseRemoteLiteApp({ components: [{ type: "unknown" }] })).toBeNull();
  expect(parseRemoteLiteApp({ components: [{ type: "table", columns: "no" }] })).toBeNull();
  expect(parseRemoteLiteApp({ components: [{ type: "list", items: ["ok"] }], refreshSeconds: 1 }))
    .toMatchObject({ refreshSeconds: null });
});

test("liteSources lists distinct source routes in declaration order", () => {
  const lite = parseRemoteLiteApp({
    components: [
      { type: "metric", label: "A", source: { api: "/api/summary", path: "a" } },
      { type: "text", source: { api: "/api/summary" } },
      { type: "list", source: { api: "/api/items" } },
      { type: "metric", label: "B", value: 1 },
    ],
  });
  expect(liteSources(lite)).toEqual(["/api/summary", "/api/items"]);
  expect(liteSources(null)).toEqual([]);
});

test("resolveLitePath selects own nested keys and array indexes only", () => {
  expect(resolveLitePath({ issues: { open: 4 } }, "issues.open")).toBe(4);
  expect(resolveLitePath({ rows: [{ value: "ok" }] }, "rows.0.value")).toBe("ok");
  expect(resolveLitePath({ issues: { open: 4 } }, "issues.missing")).toBeUndefined();
  expect(resolveLitePath({ rows: [] }, "rows.0")).toBeUndefined();
  expect(resolveLitePath({ rows: [{ value: "ok" }] }, "rows.first")).toBeUndefined();
  expect(resolveLitePath({}, "toString")).toBeUndefined();
  expect(resolveLitePath({ a: 1 }, null)).toEqual({ a: 1 });
});

test("resolveLiteInput reads inline data or a sourced path state", () => {
  const inline = parseRemoteLiteApp({ components: [{ type: "text", text: "Hello" }] })!;
  expect(resolveLiteInput(inline.components[0]!, {})).toEqual({ status: "ok", value: "Hello" });
  const sourced = parseRemoteLiteApp({
    components: [{ type: "metric", label: "Open", source: { api: "/api/summary", path: "issues.open" } }],
  })!;
  const component = sourced.components[0]!;
  expect(resolveLiteInput(component, {})).toEqual({ status: "pending" });
  expect(resolveLiteInput(component, { "/api/summary": { status: "error", error: "boom" } }))
    .toEqual({ status: "error", error: "boom" });
  expect(resolveLiteInput(component, { "/api/summary": { status: "ok", data: {} } }))
    .toEqual({ status: "empty" });
  expect(resolveLiteInput(component, { "/api/summary": { status: "ok", data: { issues: { open: 4 } } } }))
    .toEqual({ status: "ok", value: 4 });
});

test("fetchLiteSources returns nothing for an inline lite app without touching the session", async () => {
  const app = {
    id: "quick-reference",
    lite: parseRemoteLiteApp({ components: [{ type: "text", text: "Hi" }] }),
  };
  const l = loader();
  await expect(fetchLiteSources(app, l)).resolves.toEqual({});
  expect(l.renewToken).not.toHaveBeenCalled();
  expect(l.requestHttp).not.toHaveBeenCalled();
});

test("fetchLiteSources mints one session and GETs each distinct source route", async () => {
  const app = {
    id: "sourced",
    lite: parseRemoteLiteApp({
      components: [
        { type: "metric", label: "Open", source: { api: "/api/summary", path: "issues.open" } },
        { type: "metric", label: "Total", source: { api: "/api/summary", path: "issues.total" } },
        { type: "list", source: { api: "/api/items" } },
      ],
    }),
  };
  const l = loader();
  l.requestHttp.mockImplementation(async (_id: string, _token: string, request: RemoteAppHttpRequest) => ({
    status: 200,
    headers: {},
    body: jsonBody(request.path === "/api/summary" ? { issues: { open: 4 } } : ["a", "b"]),
  }));
  const results = await fetchLiteSources(app, l);
  expect(l.renewToken).toHaveBeenCalledTimes(1);
  expect(l.renewToken).toHaveBeenCalledWith("sourced");
  expect(l.requestHttp).toHaveBeenCalledTimes(2);
  expect(l.requestHttp).toHaveBeenCalledWith("sourced", "tok-1", {
    method: "GET",
    path: "/api/summary",
    headers: {},
  });
  expect(l.requestHttp).toHaveBeenCalledWith("sourced", "tok-1", {
    method: "GET",
    path: "/api/items",
    headers: {},
  });
  expect(results["/api/summary"]).toEqual({ status: "ok", data: { issues: { open: 4 } } });
  expect(results["/api/items"]).toEqual({ status: "ok", data: ["a", "b"] });
});

test("one failed source route leaves the other routes usable", async () => {
  const app = {
    id: "sourced",
    lite: parseRemoteLiteApp({
      components: [
        { type: "metric", label: "Open", source: { api: "/api/summary" } },
        { type: "text", source: { api: "/api/note" } },
      ],
    }),
  };
  const l = loader();
  l.requestHttp.mockImplementation(async (_id: string, _token: string, request: RemoteAppHttpRequest) => {
    if (request.path === "/api/summary") {
      return { status: 500, headers: {}, body: jsonBody({ error: "backend down" }) };
    }
    return { status: 200, headers: {}, body: jsonBody({ note: "ok" }) };
  });
  const results = await fetchLiteSources(app, l);
  expect(results["/api/summary"]).toEqual({ status: "error", error: "backend down" });
  expect(results["/api/note"]).toEqual({ status: "ok", data: { note: "ok" } });
});

test("a failed or empty session marks every source failed without HTTP", async () => {
  const app = {
    id: "sourced",
    lite: parseRemoteLiteApp({
      components: [
        { type: "metric", label: "A", source: { api: "/api/a" } },
        { type: "metric", label: "B", source: { api: "/api/b" } },
      ],
    }),
  };
  const failing = loader({ renewToken: jest.fn(async () => { throw new Error("not_connected"); }) });
  await expect(fetchLiteSources(app, failing)).resolves.toEqual({
    "/api/a": { status: "error", error: "not_connected" },
    "/api/b": { status: "error", error: "not_connected" },
  });
  expect(failing.requestHttp).not.toHaveBeenCalled();

  const empty = loader({ renewToken: jest.fn(async () => "") });
  await expect(fetchLiteSources(app, empty)).resolves.toEqual({
    "/api/a": { status: "error", error: "App session token was empty" },
    "/api/b": { status: "error", error: "App session token was empty" },
  });
});

test("a 2xx response that is not JSON is reported as a source error", async () => {
  const app = {
    id: "sourced",
    lite: parseRemoteLiteApp({ components: [{ type: "text", source: { api: "/api/note" } }] }),
  };
  const l = loader({
    requestHttp: jest.fn(async () => ({
      status: 200,
      headers: {},
      body: Buffer.from("<html>not json</html>").toString("base64url"),
    })),
  });
  await expect(fetchLiteSources(app, l)).resolves.toEqual({
    "/api/note": { status: "error", error: "Response was not JSON" },
  });
});
