import type { AppSummary, LiteApp } from "./appsClient";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { openApp } from "./appsClient";
import { fetchLiteSources, liteSources, parseLiteSession, resolveLitePath } from "./liteData";

vi.mock("./appsClient", () => ({
  openApp: vi.fn(),
}));

const openAppMock = vi.mocked(openApp);

const SESSION_URL = "http://127.0.0.1:4321/a/quick-reference/#__token=tok-1&__theme=light";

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

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

beforeEach(() => {
  openAppMock.mockReset();
});

describe("liteSources", () => {
  it("collects each distinct source route once, in declaration order", () => {
    const lite: LiteApp = {
      components: [
        { type: "metric", label: "A", source: { api: "/api/stats", path: "summary.today" } },
        { type: "text", title: "B", text: "inline" },
        { type: "list", title: "C", source: { api: "/api/notes" } },
        { type: "metric", label: "D", source: { api: "/api/stats", path: "summary.week" } },
      ],
    };
    expect(liteSources(lite)).toEqual(["/api/stats", "/api/notes"]);
  });

  it("is empty for inline-only or missing lite declarations", () => {
    expect(liteSources(null)).toEqual([]);
    expect(liteSources({ components: [{ type: "text", text: "hi" }] })).toEqual([]);
  });
});

describe("parseLiteSession", () => {
  it("reads the loopback origin and session token from the open URL", () => {
    expect(parseLiteSession(SESSION_URL)).toEqual({ origin: "http://127.0.0.1:4321", token: "tok-1" });
  });

  it("rejects a URL without a session token", () => {
    expect(() => parseLiteSession("http://127.0.0.1:4321/a/quick-reference/")).toThrow(/token/);
  });
});

describe("resolveLitePath", () => {
  const data = { summary: { today: { tokens: 1200 }, days: [{ count: 3 }, { count: 7 }] } };

  it("returns the whole payload without a path", () => {
    expect(resolveLitePath(data, null)).toBe(data);
    expect(resolveLitePath(data)).toBe(data);
  });

  it("walks object keys and numeric array indexes", () => {
    expect(resolveLitePath(data, "summary.today.tokens")).toBe(1200);
    expect(resolveLitePath(data, "summary.days.1.count")).toBe(7);
  });

  it("is undefined for missing, non-numeric or inherited properties", () => {
    expect(resolveLitePath(data, "summary.days.2.count")).toBeUndefined();
    expect(resolveLitePath(data, "summary.days.first")).toBeUndefined();
    expect(resolveLitePath(data, "summary.today.toString")).toBeUndefined();
    expect(resolveLitePath(null, "summary")).toBeUndefined();
  });
});

describe("fetchLiteSources", () => {
  it("skips the session altogether when no component reads a route", async () => {
    const fetchImpl = vi.fn<typeof fetch>();
    const results = await fetchLiteSources(
      appWith({ components: [{ type: "text", text: "inline" }] }),
      "dark",
      fetchImpl,
    );
    expect(results).toEqual({});
    expect(openAppMock).not.toHaveBeenCalled();
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("mints one session and fetches each route with the bearer token", async () => {
    openAppMock.mockResolvedValue(SESSION_URL);
    const fetchImpl = vi.fn<typeof fetch>(async (input, init) => {
      expect(String(input)).toBe("http://127.0.0.1:4321/a/quick-reference/api/stats");
      expect((init?.headers as Record<string, string>)?.Authorization).toBe("Bearer tok-1");
      return jsonResponse({ summary: { today: 42 } });
    });
    const results = await fetchLiteSources(appWith({
      components: [
        { type: "metric", label: "A", source: { api: "/api/stats", path: "summary.today" } },
        { type: "metric", label: "B", source: { api: "/api/stats", path: "summary.week" } },
      ],
    }), "dark", fetchImpl);

    expect(openAppMock).toHaveBeenCalledTimes(1);
    expect(openAppMock).toHaveBeenCalledWith("quick-reference", "dark");
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    expect(results).toEqual({ "/api/stats": { status: "ok", data: { summary: { today: 42 } } } });
  });

  it("keeps other routes usable when one route fails", async () => {
    openAppMock.mockResolvedValue(SESSION_URL);
    const fetchImpl = vi.fn<typeof fetch>(async (input) => {
      if (String(input).endsWith("/api/broken"))
        return jsonResponse({ error: "database is locked" }, 500);
      if (String(input).endsWith("/api/text"))
        return new Response("not json", { status: 200 });
      return jsonResponse({ ok: true });
    });
    const results = await fetchLiteSources(appWith({
      components: [
        { type: "metric", label: "A", source: { api: "/api/stats" } },
        { type: "metric", label: "B", source: { api: "/api/broken" } },
        { type: "text", title: "C", source: { api: "/api/text" } },
      ],
    }), "light", fetchImpl);

    expect(results["/api/stats"]).toEqual({ status: "ok", data: { ok: true } });
    expect(results["/api/broken"]).toEqual({ status: "error", error: "database is locked" });
    expect(results["/api/text"]).toEqual({ status: "error", error: "Response was not JSON" });
  });

  it("marks every route failed when the app session cannot be minted", async () => {
    openAppMock.mockRejectedValue(new Error("app service is not running"));
    const fetchImpl = vi.fn<typeof fetch>();
    const results = await fetchLiteSources(appWith({
      components: [
        { type: "metric", label: "A", source: { api: "/api/stats" } },
        { type: "list", title: "B", source: { api: "/api/notes" } },
      ],
    }), "dark", fetchImpl);

    expect(fetchImpl).not.toHaveBeenCalled();
    expect(results).toEqual({
      "/api/stats": { status: "error", error: "app service is not running" },
      "/api/notes": { status: "error", error: "app service is not running" },
    });
  });
});
