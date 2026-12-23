import type { AppSummary, LiteApp } from "./appsClient";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fetchRemoteLiteSources } from "./remoteLiteData";

const renewRemoteAppToken = vi.fn();
const openRemoteApp = vi.fn();
const requestRemoteAppHttp = vi.fn();
vi.mock("../remote-peer/remotePeerClient", () => ({
  renewRemoteAppToken: (...args: unknown[]) => renewRemoteAppToken(...args),
  openRemoteApp: (...args: unknown[]) => openRemoteApp(...args),
  requestRemoteAppHttp: (...args: unknown[]) => requestRemoteAppHttp(...args),
}));

function appWith(lite: LiteApp): AppSummary {
  return {
    id: "quick-reference",
    title: "Quick reference",
    description: null,
    icon: null,
    hasBackend: true,
    pinned: false,
    status: "ok",
    lite,
  };
}

function encodeBody(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes)
    binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function httpBody(value: unknown, status = 200) {
  return { status, headers: {}, body: encodeBody(JSON.stringify(value)) };
}

beforeEach(() => {
  renewRemoteAppToken.mockReset().mockResolvedValue("tok-1");
  openRemoteApp.mockReset().mockResolvedValue({ appId: "quick-reference", title: "Quick reference", token: "tok-2", html: "<!doctype html>" });
  requestRemoteAppHttp.mockReset();
});

describe("fetchRemoteLiteSources", () => {
  it("does not mint a session when every component is inline", async () => {
    const results = await fetchRemoteLiteSources(
      "desktop_studio",
      appWith({ components: [{ type: "text", text: "inline" }] }),
      "dark",
    );
    expect(results).toEqual({});
    expect(renewRemoteAppToken).not.toHaveBeenCalled();
    expect(openRemoteApp).not.toHaveBeenCalled();
    expect(requestRemoteAppHttp).not.toHaveBeenCalled();
  });

  it("mints one host session and reads each distinct route through app_http", async () => {
    requestRemoteAppHttp.mockImplementation(async (_desktopId: string, _appId: string, _token: string, request: { path: string }) => {
      if (request.path === "/api/stats")
        return httpBody({ summary: { today: 42 } });
      return httpBody({ items: ["a", "b"] });
    });
    const results = await fetchRemoteLiteSources(
      "desktop_studio",
      appWith({
        components: [
          { type: "metric", label: "A", source: { api: "/api/stats", path: "summary.today" } },
          { type: "list", title: "B", source: { api: "/api/notes" } },
          { type: "metric", label: "C", source: { api: "/api/stats", path: "summary.week" } },
        ],
      }),
      "light",
    );

    expect(renewRemoteAppToken).toHaveBeenCalledTimes(1);
    expect(renewRemoteAppToken).toHaveBeenCalledWith("desktop_studio", "quick-reference");
    expect(openRemoteApp).not.toHaveBeenCalled();
    expect(requestRemoteAppHttp.mock.calls.map(([, , , request]) => request)).toEqual([
      { method: "GET", path: "/api/stats" },
      { method: "GET", path: "/api/notes" },
    ]);
    for (const [desktopId, appId, token] of requestRemoteAppHttp.mock.calls)
      expect([desktopId, appId, token]).toEqual(["desktop_studio", "quick-reference", "tok-1"]);
    expect(results).toEqual({
      "/api/stats": { status: "ok", data: { summary: { today: 42 } } },
      "/api/notes": { status: "ok", data: { items: ["a", "b"] } },
    });
  });

  it("falls back to the full bundle token when the host has no token renewal", async () => {
    renewRemoteAppToken.mockRejectedValue(new Error("Unsupported app command: renew_app_token"));
    requestRemoteAppHttp.mockResolvedValue(httpBody({ ok: true }));
    const results = await fetchRemoteLiteSources(
      "desktop_studio",
      appWith({ components: [{ type: "text", title: "X", source: { api: "/api/value" } }] }),
      "dark",
    );
    expect(openRemoteApp).toHaveBeenCalledWith("desktop_studio", "quick-reference", "dark");
    expect(requestRemoteAppHttp).toHaveBeenCalledWith(
      "desktop_studio",
      "quick-reference",
      "tok-2",
      { method: "GET", path: "/api/value" },
    );
    expect(results["/api/value"]).toEqual({ status: "ok", data: { ok: true } });
  });

  it("marks every route failed when the session cannot be minted", async () => {
    renewRemoteAppToken.mockRejectedValue(new Error("renew failed"));
    openRemoteApp.mockRejectedValue(new Error("desktop is offline"));
    const results = await fetchRemoteLiteSources(
      "desktop_studio",
      appWith({
        components: [
          { type: "metric", label: "A", source: { api: "/api/stats" } },
          { type: "list", title: "B", source: { api: "/api/notes" } },
        ],
      }),
      "dark",
    );
    expect(requestRemoteAppHttp).not.toHaveBeenCalled();
    expect(results).toEqual({
      "/api/stats": { status: "error", error: "desktop is offline" },
      "/api/notes": { status: "error", error: "desktop is offline" },
    });
  });

  it("isolates each route's HTTP, JSON and base64 failures", async () => {
    requestRemoteAppHttp.mockImplementation(async (_desktopId: string, _appId: string, _token: string, request: { path: string }) => {
      switch (request.path) {
        case "/api/stats":
          return httpBody({ summary: 1 });
        case "/api/broken":
          return httpBody({ error: "database is locked" }, 500);
        case "/api/text":
          return { status: 200, headers: {}, body: encodeBody("not json") };
        case "/api/base64":
          return { status: 200, headers: {}, body: "!!!not-base64!!!" };
        case "/api/fail":
          throw new Error("lane dropped");
        default:
          throw new Error("unexpected route");
      }
    });
    const results = await fetchRemoteLiteSources(
      "desktop_studio",
      appWith({
        components: [
          { type: "metric", label: "A", source: { api: "/api/stats" } },
          { type: "metric", label: "B", source: { api: "/api/broken" } },
          { type: "text", title: "C", source: { api: "/api/text" } },
          { type: "text", title: "D", source: { api: "/api/base64" } },
          { type: "text", title: "E", source: { api: "/api/fail" } },
        ],
      }),
      "dark",
    );
    expect(results["/api/stats"]).toEqual({ status: "ok", data: { summary: 1 } });
    expect(results["/api/broken"]).toEqual({ status: "error", error: "database is locked" });
    expect(results["/api/text"]).toEqual({ status: "error", error: "Response was not JSON" });
    expect(results["/api/base64"]).toEqual({ status: "error", error: "Remote app response was not valid base64" });
    expect(results["/api/fail"]).toEqual({ status: "error", error: "lane dropped" });
  });
});
