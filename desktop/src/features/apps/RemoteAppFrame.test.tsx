// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import type { AppSummary } from "./appsClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { RemoteAppFrame } from "./RemoteAppFrame";

const openRemoteApp = vi.fn();
const renewRemoteAppToken = vi.fn();
const requestRemoteAppHttp = vi.fn();
vi.mock("../remote-peer/remotePeerClient", () => ({
  openRemoteApp: (...args: unknown[]) => openRemoteApp(...args),
  renewRemoteAppToken: (...args: unknown[]) => renewRemoteAppToken(...args),
  requestRemoteAppHttp: (...args: unknown[]) => requestRemoteAppHttp(...args),
}));
vi.mock("../../lib/theme", () => ({ useResolvedTheme: () => "dark", useThemePalette: () => "futureos" }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const APP = {
  id: "token-usage",
  title: "Token usage",
  description: null,
  icon: null,
  hasBackend: true,
  pinned: false,
  status: "ok" as const,
  error: null,
  lastOpened: null,
  draft: false,
};

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  openRemoteApp.mockReset().mockResolvedValue({
    appId: APP.id,
    title: APP.title,
    token: "tok-1",
    html: "<!doctype html><html><body>app</body></html>",
  });
  renewRemoteAppToken.mockReset().mockResolvedValue("tok-2");
  requestRemoteAppHttp.mockReset();
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function renderFrame() {
  act(() => root.render(
    <RemoteAppFrame
      desktopId="desktop_studio"
      app={APP}
      active
      fullscreen={false}
      onFullscreenChange={vi.fn()}
      onBack={vi.fn()}
    />,
  ));
  await flush();
  const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='remote-app-frame']")!;
  expect(frame).not.toBeNull();
  return frame;
}

describe("remote app frame draft state", () => {
  it("shows a draft app as building and opens it once the flag clears", async () => {
    const draft = { ...APP, draft: true };
    const props = {
      desktopId: "desktop_studio",
      active: true,
      fullscreen: false,
      onFullscreenChange: vi.fn(),
      onBack: vi.fn(),
    };
    act(() => root.render(<RemoteAppFrame {...props} app={draft} />));
    await flush();
    expect(container.querySelector("[data-testid='remote-app-building']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(openRemoteApp).not.toHaveBeenCalled();

    act(() => root.render(<RemoteAppFrame {...props} app={{ ...draft, draft: false }} />));
    await flush();
    expect(container.querySelector("[data-testid='remote-app-building']")).toBeNull();
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).not.toBeNull();
    expect(openRemoteApp).toHaveBeenCalledWith("desktop_studio", APP.id, "dark");
  });
});

describe("remote app frame history seam", () => {
  it("uses an injected history adapter to roll back and reload the remote bundle", async () => {
    const commits = [
      {
        sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        shortSha: "bbbbbbb",
        time: "2026-12-20T10:30:00Z",
        author: "FutureOS",
        subject: "app(token-usage): v2",
        body: "",
      },
      {
        sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        shortSha: "aaaaaaa",
        time: "2026-12-19T09:15:00Z",
        author: "FutureOS",
        subject: "Create app",
        body: "",
      },
    ];
    const adapter = {
      load: vi.fn(async () => commits),
      rollback: vi.fn(async (_id: string, sha: string, apply = true) => ({
        appId: APP.id,
        target: sha,
        targetShort: commits[1]!.shortSha,
        targetSubject: commits[1]!.subject,
        targetTime: commits[1]!.time,
        current: commits[0]!.sha,
        commit: apply ? "dddddddddddddddddddddddddddddddddddddddd" : null,
        files: [{ path: `${APP.id}/index.html`, status: "modified" }],
        applied: apply,
      })),
    };
    act(() => root.render(
      <RemoteAppFrame
        desktopId="desktop_studio"
        app={APP}
        active
        fullscreen={false}
        historyAdapter={adapter}
        onFullscreenChange={vi.fn()}
        onBack={vi.fn()}
      />,
    ));
    await flush();
    expect(container.querySelector("[data-testid='remote-app-frame']")).not.toBeNull();

    const button = container.querySelector<HTMLButtonElement>("[data-testid='app-history-button']")!;
    expect(button).not.toBeNull();
    await act(async () => {
      button.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(adapter.load).toHaveBeenCalledWith(APP.id);

    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!.click();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(adapter.rollback).toHaveBeenCalledWith(APP.id, commits[1]!.sha, false);
    expect(container.querySelector("[data-testid='app-history-preview-file']")?.textContent)
      .toContain(`${APP.id}/index.html`);
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!.click();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(adapter.rollback).toHaveBeenCalledWith(APP.id, commits[1]!.sha, true);
    expect(openRemoteApp).toHaveBeenCalledTimes(2);
  });
});

describe("remote app modification", () => {
  it("hides the Modify control when the host does not offer modification", async () => {
    await renderFrame();
    expect(container.querySelector("[data-testid='remote-app-modify-button']")).toBeNull();
  });

  it("collects element comments and sends them through the injected modify handler", async () => {
    const onSendModify = vi.fn();
    act(() => root.render(
      <RemoteAppFrame
        desktopId="desktop_studio"
        app={APP}
        active
        fullscreen={false}
        onFullscreenChange={vi.fn()}
        onBack={vi.fn()}
        onSendModify={onSendModify}
      />,
    ));
    await flush();
    const frame = container.querySelector<HTMLIFrameElement>("iframe[data-testid='remote-app-frame']")!;
    expect(frame).not.toBeNull();

    const button = container.querySelector<HTMLButtonElement>("[data-testid='remote-app-modify-button']")!;
    expect(button).not.toBeNull();
    await act(async () => {
      button.click();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='app-modify-app']")).not.toBeNull();

    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:comment", selector: "main > h1", text: "Token usage", comment: "Make the title larger" },
        origin: "null",
        source: frame.contentWindow,
      }));
      await Promise.resolve();
    });
    expect(container.querySelectorAll("[data-testid='app-annotation']")).toHaveLength(1);

    const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='app-annotation-input']")!;
    const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    await act(async () => {
      setValue.call(textarea, "Use a lighter palette");
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
      await Promise.resolve();
    });
    const send = container.querySelector<HTMLButtonElement>("[data-testid='app-modify-send']")!;
    await act(async () => {
      send.click();
      await Promise.resolve();
    });

    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe(APP.id);
    const prompt = String(onSendModify.mock.calls[0]?.[1] ?? "");
    expect(prompt).toContain("Modify the app \"Token usage\" (subdirectory `token-usage/`):");
    expect(prompt).toContain("Element `main > h1` (text: Token usage):");
    expect(prompt).toContain("Make the title larger");
    expect(prompt).toContain("General:");
    expect(prompt).toContain("Use a lighter palette");
    expect(container.querySelector("[data-testid='app-modify-app']")).toBeNull();
  });

  it("ignores element comments that did not come from the remote app frame", async () => {
    const onSendModify = vi.fn();
    act(() => root.render(
      <RemoteAppFrame
        desktopId="desktop_studio"
        app={APP}
        active
        fullscreen={false}
        onFullscreenChange={vi.fn()}
        onBack={vi.fn()}
        onSendModify={onSendModify}
      />,
    ));
    await flush();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-testid='remote-app-modify-button']")!.click();
      await Promise.resolve();
    });
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:comment", selector: "body", text: "forged", comment: "forged" },
        origin: "null",
        source: window,
      }));
      await Promise.resolve();
    });
    expect(container.querySelectorAll("[data-testid='app-annotation']")).toHaveLength(0);
  });

  it("passes the modify handler to a remote lite app", async () => {
    const onSendModify = vi.fn();
    const inlineLite: AppSummary = {
      ...APP,
      id: "quick-reference",
      title: "Quick reference",
      hasBackend: false,
      lite: { title: "Around here", components: [{ type: "text", title: "Cheat sheet", text: "First step" }] },
    };
    act(() => root.render(
      <RemoteAppFrame
        active
        app={inlineLite}
        desktopId="desktop_studio"
        fullscreen={false}
        onBack={vi.fn()}
        onFullscreenChange={vi.fn()}
        onSendModify={onSendModify}
      />,
    ));
    await flush();
    expect(container.querySelector("[data-testid='lite-modify-button']")).not.toBeNull();
  });
});

function encodeBody(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes)
    binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

describe("remote lite app frame", () => {
  const inlineLite: AppSummary = {
    ...APP,
    id: "quick-reference",
    title: "Quick reference",
    hasBackend: false,
    lite: {
      title: "Around here",
      components: [
        { type: "metric", label: "Tokens", value: 1200, unit: "today" },
        { type: "text", title: "Cheat sheet", text: "First step" },
      ],
    },
  };

  it("renders a static remote lite app natively without opening a bundle or iframe", async () => {
    act(() => root.render(
      <RemoteAppFrame
        active
        app={inlineLite}
        desktopId="desktop_studio"
        fullscreen={false}
        onBack={vi.fn()}
        onFullscreenChange={vi.fn()}
      />,
    ));
    await flush();

    expect(container.querySelector("[data-testid='lite-app-frame']")).not.toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(container.textContent).toContain("Around here");
    expect(container.textContent).toContain("1200");
    expect(container.textContent).toContain("First step");
    expect(openRemoteApp).not.toHaveBeenCalled();
    expect(renewRemoteAppToken).not.toHaveBeenCalled();
    expect(requestRemoteAppHttp).not.toHaveBeenCalled();
  });

  it("reads remote lite sources through the host session and renders the selected path", async () => {
    renewRemoteAppToken.mockReset().mockResolvedValue("tok-1");
    requestRemoteAppHttp.mockReset().mockResolvedValue({
      status: 200,
      headers: {},
      body: encodeBody(JSON.stringify({ summary: { today: 42 } })),
    });
    const sourced: AppSummary = {
      ...APP,
      id: "quick-reference",
      title: "Quick reference",
      lite: {
        components: [
          { type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } },
        ],
      },
    };
    act(() => root.render(
      <RemoteAppFrame
        active
        app={sourced}
        desktopId="desktop_studio"
        fullscreen={false}
        onBack={vi.fn()}
        onFullscreenChange={vi.fn()}
      />,
    ));
    await flush();
    await flush();

    expect(renewRemoteAppToken).toHaveBeenCalledWith("desktop_studio", "quick-reference");
    expect(requestRemoteAppHttp).toHaveBeenCalledWith(
      "desktop_studio",
      "quick-reference",
      "tok-1",
      { method: "GET", path: "/api/stats" },
    );
    expect(container.querySelector("iframe")).toBeNull();
    expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("42");
  });

  it("shows empty and per-source error states without falling back to an iframe", async () => {
    renewRemoteAppToken.mockReset().mockResolvedValue("tok-1");
    requestRemoteAppHttp.mockReset().mockImplementation(async (_desktopId: string, _appId: string, _token: string, request: { path: string }) => {
      if (request.path === "/api/empty")
        return { status: 200, headers: {}, body: encodeBody(JSON.stringify({ summary: {} })) };
      return { status: 500, headers: {}, body: encodeBody(JSON.stringify({ error: "backend down" })) };
    });
    const sourced: AppSummary = {
      ...APP,
      id: "quick-reference",
      title: "Quick reference",
      lite: {
        components: [
          { type: "metric", label: "Empty", source: { api: "/api/empty", path: "summary.today" } },
          { type: "text", title: "Failed", source: { api: "/api/fail" } },
        ],
      },
    };
    act(() => root.render(
      <RemoteAppFrame
        active
        app={sourced}
        desktopId="desktop_studio"
        fullscreen={false}
        onBack={vi.fn()}
        onFullscreenChange={vi.fn()}
      />,
    ));
    await flush();
    await flush();

    const text = container.textContent ?? "";
    expect(text).toContain("No data yet");
    expect(text).toContain("Could not read data: backend down");
    expect(container.querySelector("iframe")).toBeNull();
  });
});

describe("remote app frame token renewal", () => {
  it("renews only the token and keeps the loaded iframe mounted", async () => {
    const frame = await renderFrame();
    const post = vi.fn();
    Object.defineProperty(frame.contentWindow!, "postMessage", { value: post, configurable: true });

    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:unauthorized" },
        source: frame.contentWindow,
      }));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(renewRemoteAppToken).toHaveBeenCalledWith("desktop_studio", APP.id);
    expect(openRemoteApp).toHaveBeenCalledTimes(1);
    expect(post).toHaveBeenCalledWith({ type: "future-app:token", token: "tok-2" }, "*");
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).toBe(frame);
  });

  it("falls back to reopening the bundle against a host without token renewal", async () => {
    renewRemoteAppToken.mockRejectedValue(new Error("Unsupported app command: renew_app_token"));
    openRemoteApp
      .mockResolvedValueOnce({
        appId: APP.id,
        title: APP.title,
        token: "tok-1",
        html: "<!doctype html><html><body>app</body></html>",
      })
      .mockResolvedValueOnce({
        appId: APP.id,
        title: APP.title,
        token: "tok-2",
        html: "<!doctype html><html><body>app</body></html>",
      });
    const frame = await renderFrame();
    const post = vi.fn();
    Object.defineProperty(frame.contentWindow!, "postMessage", { value: post, configurable: true });

    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", {
        data: { type: "future-app:unauthorized" },
        source: frame.contentWindow,
      }));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(openRemoteApp).toHaveBeenCalledTimes(2);
    expect(post).toHaveBeenCalledWith({ type: "future-app:token", token: "tok-2" }, "*");
    expect(container.querySelector("iframe[data-testid='remote-app-frame']")).toBe(frame);
  });
});
