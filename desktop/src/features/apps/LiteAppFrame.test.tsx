// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import type { AppHistoryAdapter } from "./AppHistoryDialog";
import type { AppCommit, AppSummary, LiteApp, LiteComponent, RollbackReport } from "./appsClient";
import type { LiteSourceResults } from "./liteData";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { LiteAppFrame } from "./LiteAppFrame";

const savePastedImage = vi.hoisted(() => vi.fn());
const deleteTempAttachment = vi.hoisted(() => vi.fn(async () => {}));
const readNativeClipboardImage = vi.hoisted(() => vi.fn(async () => null));
vi.mock("../../integrations/storage/files", () => ({
  deleteTempAttachment,
  openExternalUrl: vi.fn(async () => {}),
  readNativeClipboardImage,
  savePastedImage,
}));
vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (path: string) => `asset://${path}` }));

const fetchLiteSourcesMock = vi.hoisted(() => vi.fn());
vi.mock("./liteData", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./liteData")>();
  return {
    ...actual,
    fetchLiteSources: (...args: Parameters<typeof actual.fetchLiteSources>) => fetchLiteSourcesMock(...args),
  };
});
const themeState = vi.hoisted(() => ({ resolved: "light" as "dark" | "light" }));
vi.mock("../../lib/theme", () => ({ useResolvedTheme: () => themeState.resolved }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function app(lite: LiteApp, over: Partial<AppSummary> = {}): AppSummary {
  return {
    id: "quick-reference",
    title: "Quick reference",
    description: "Handy numbers",
    icon: "book",
    hasBackend: false,
    pinned: false,
    status: "ok",
    lite,
    ...over,
  };
}

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  fetchLiteSourcesMock.mockReset().mockResolvedValue({});
  themeState.resolved = "light";
  savePastedImage.mockReset().mockImplementation(async () => ({ name: "pasted.png", path: "/tmp/pasted.png" }));
  deleteTempAttachment.mockClear();
  readNativeClipboardImage.mockReset().mockResolvedValue(null);
});

afterEach(() => {
  vi.useRealTimers();
  act(() => root.unmount());
  container.remove();
});

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

function render(appValue: AppSummary, over: Partial<{
  active: boolean;
  fullscreen: boolean;
  onFullscreenChange: (value: boolean) => void;
  onBack: () => void;
  onSendModify: (appId: string, prompt: string, attachments?: unknown[]) => void | Promise<void>;
  historyAdapter: AppHistoryAdapter | null;
  onAfterRollback: () => void;
}> = {}) {
  const props = {
    active: true,
    fullscreen: false,
    onFullscreenChange: vi.fn(),
    onBack: vi.fn(),
    ...over,
  };
  act(() => root.render(<LiteAppFrame app={appValue} {...props} />));
  return props;
}

function typeLiteTextarea(value: string) {
  const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='lite-modify-input']")!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(textarea, value);
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

const COMMITS: AppCommit[] = [
  {
    sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    shortSha: "bbbbbbb",
    time: "2026-12-20T10:30:00Z",
    author: "FutureOS",
    subject: "app(quick-reference): v2",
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

function historyAdapter() {
  const rollback = vi.fn(async (_id: string, sha: string, apply = true): Promise<RollbackReport> => {
    const target = COMMITS.find(commit => commit.sha === sha) ?? COMMITS[0]!;
    return {
      appId: "quick-reference",
      target: target.sha,
      targetShort: target.shortSha,
      targetSubject: target.subject,
      targetTime: target.time,
      current: COMMITS[0]!.sha,
      commit: apply ? "dddddddddddddddddddddddddddddddddddddddd" : null,
      files: [{ path: "quick-reference/app.json", status: "modified" }],
      applied: apply,
    };
  });
  return {
    load: vi.fn(async () => COMMITS),
    rollback,
  };
}

async function click(element: HTMLElement) {
  await act(async () => {
    element.click();
    await Promise.resolve();
  });
}

describe("inline lite apps", () => {
  it("renders every read-only component natively with no iframe or kept-alive state", async () => {
    const components: LiteComponent[] = [
      { type: "metric", label: "Tokens", value: 1234, unit: "tokens", hint: "Today" },
      { type: "text", title: "Notes", text: "Line one\nLine two" },
      { type: "list", title: "Checklist", items: ["Alpha", "Beta"] },
      { type: "table", title: "Rows", columns: ["Key", "Value"], rows: [["a", 1], ["b", true]] },
      { type: "bar", title: "By kind", items: [{ label: "A", value: 4 }, { label: "B", value: 2 }] },
      { type: "line", title: "Trend", points: [1, 4, 2] },
    ];
    render(app({ title: "Quick reference", components }));
    await flush();

    expect(container.querySelector("iframe")).toBeNull();
    const frame = container.querySelector<HTMLElement>("[data-testid='lite-app-frame']")!;
    expect(frame.className).toContain("bg-surface");
    expect(frame.className).toContain("text-ink");
    const gridClass = container.querySelector("[data-testid='lite-grid']")!.className;
    expect(gridClass).toContain("grid-cols-1");
    expect(gridClass).toContain("sm:grid-cols-2");
    expect(gridClass).toContain("lg:grid-cols-3");
    expect(container.querySelector("[data-testid='lite-loading']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("1234");
    expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("tokens");
    expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("Today");
    expect(container.querySelector("[data-testid='lite-component-text']")!.textContent).toContain("Line one\nLine two");
    expect([...container.querySelectorAll("[data-testid='lite-list'] li")].map(li => li.textContent))
      .toEqual(["Alpha", "Beta"]);
    expect([...container.querySelectorAll("[data-testid='lite-table'] th")].map(th => th.textContent))
      .toEqual(["Key", "Value"]);
    expect([...container.querySelectorAll("[data-testid='lite-table'] td")].map(td => td.textContent))
      .toEqual(["a", "1", "b", "true"]);
    const bars = [...container.querySelectorAll<HTMLElement>("[data-testid='lite-bar'] li")];
    expect(bars.map(bar => bar.textContent)).toEqual(["A4", "B2"]);
    expect(bars[0]!.querySelector<HTMLElement>("div > div")?.style.width).toBe("100%");
    expect(bars[1]!.querySelector<HTMLElement>("div > div")?.style.width).toBe("50%");
    expect(container.querySelector("[data-testid='lite-line'] polyline")).not.toBeNull();
    expect(fetchLiteSourcesMock).not.toHaveBeenCalled();
  });

  it("wires back and fullscreen, and drops the header in fullscreen", async () => {
    const props = render(app({ components: [{ type: "text", text: "hi" }] }));
    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Back to the list']")!);
    expect(props.onBack).toHaveBeenCalledTimes(1);
    expect(props.onFullscreenChange).toHaveBeenCalledWith(false);

    await click(container.querySelector<HTMLButtonElement>("button[aria-label='Fullscreen']")!);
    expect(props.onFullscreenChange).toHaveBeenCalledWith(true);

    render(app({ components: [{ type: "text", text: "hi" }] }), { fullscreen: true });
    await flush();
    expect(container.querySelector("header")).toBeNull();
    expect(container.querySelector("[data-testid='lite-app-frame']")!.getAttribute("data-fullscreen")).toBe("true");
  });

  it("shows the building state instead of components until the draft flag clears", async () => {
    const draft = app({ components: [{ type: "text", text: "hi" }] }, { draft: true });
    const props = {
      active: true,
      fullscreen: false,
      onFullscreenChange: vi.fn(),
      onBack: vi.fn(),
      onSendModify: vi.fn(),
    };
    act(() => root.render(<LiteAppFrame app={draft} {...props} />));
    await flush();
    expect(container.querySelector("[data-testid='lite-building']")).not.toBeNull();
    expect(container.querySelector("[data-testid='lite-refresh']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-modify-button']")).toBeNull();
    expect(container.querySelector("[data-testid='app-history-button']")).toBeNull();
    expect(fetchLiteSourcesMock).not.toHaveBeenCalled();

    act(() => root.render(<LiteAppFrame app={{ ...draft, draft: false }} {...props} />));
    await flush();
    expect(container.querySelector("[data-testid='lite-building']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-refresh']")).not.toBeNull();
    expect(container.querySelector("[data-testid='lite-modify-button']")).not.toBeNull();
    expect(container.querySelector("[data-testid='app-history-button']")).not.toBeNull();
    expect(container.textContent).toContain("hi");
  });
});

describe("lite modify and history", () => {
  it("sends a plain-text modification request and closes the composer", async () => {
    const onSendModify = vi.fn();
    render(app({ components: [{ type: "text", text: "hi" }] }), { onSendModify });
    await flush();
    const modify = container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-button']")!;
    expect(modify.textContent).toBe("Modify");
    await click(modify);
    expect(container.querySelector("[data-testid='lite-modify-app']")).not.toBeNull();
    expect(container.textContent).toContain("agent updates this lite app");
    const send = container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-send']")!;
    expect(send.disabled).toBe(true);

    typeLiteTextarea("Make the metric show yesterday too");
    expect(send.disabled).toBe(false);
    await click(send);
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(onSendModify.mock.calls[0]?.[0]).toBe("quick-reference");
    expect(String(onSendModify.mock.calls[0]?.[1])).toContain("Modify the app \"Quick reference\" (subdirectory `quick-reference/`):");
    expect(String(onSendModify.mock.calls[0]?.[1])).toContain("General:");
    expect(String(onSendModify.mock.calls[0]?.[1])).toContain("Make the metric show yesterday too");
    expect(onSendModify.mock.calls[0]?.[2]).toBeUndefined();
    expect(container.querySelector("[data-testid='lite-modify-app']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-grid']")).not.toBeNull();
  });

  it("pastes a screenshot attachment into the lite modifier and sends it", async () => {
    const onSendModify = vi.fn();
    render(app({ components: [{ type: "text", text: "hi" }] }), { onSendModify });
    await flush();
    await click(container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-button']")!);
    const textarea = container.querySelector<HTMLTextAreaElement>("[data-testid='lite-modify-input']")!;
    const file = {
      type: "image/png",
      size: 4,
      arrayBuffer: async () => new Uint8Array([1, 2, 3, 4]).buffer,
    } as File;
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", {
      value: {
        getData: () => "",
        items: [{ kind: "file", getAsFile: () => file }],
      },
    });
    await act(async () => {
      textarea.dispatchEvent(event);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(savePastedImage).toHaveBeenCalledWith({ bytes: [1, 2, 3, 4], extension: "png" });
    expect(container.querySelectorAll("[data-testid='lite-attachment']")).toHaveLength(1);
    expect(container.querySelector<HTMLImageElement>("[data-testid='lite-attachment'] img")?.getAttribute("src"))
      .toBe("asset:///tmp/pasted.png");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='lite-modify-send']")!);
    expect(onSendModify).toHaveBeenCalledTimes(1);
    expect(String(onSendModify.mock.calls[0]?.[1])).toContain("Apply the change shown in the attached image(s).");
    expect(onSendModify.mock.calls[0]?.[2]).toEqual([
      { kind: "image", name: "pasted.png", path: "/tmp/pasted.png", temporary: true },
    ]);
  });

  it("opens version history, previews a rollback, applies it and refreshes the lite data", async () => {
    const adapter = historyAdapter();
    const onAfterRollback = vi.fn();
    const sourced = app({
      components: [{ type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } }],
    });
    render(sourced, { historyAdapter: adapter, onAfterRollback });
    await flush();
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(1);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-button']")!);
    await flush();
    expect(adapter.load).toHaveBeenCalledWith("quick-reference");
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(2);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();
    expect(adapter.rollback).toHaveBeenCalledWith("quick-reference", COMMITS[1]!.sha, false);
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent).toContain("aaaaaaa");
    expect(container.querySelector("[data-testid='app-history-preview-file']")?.textContent)
      .toContain("quick-reference/app.json");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();
    expect(adapter.rollback).toHaveBeenCalledWith("quick-reference", COMMITS[1]!.sha, true);
    expect(onAfterRollback).toHaveBeenCalledTimes(1);
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(2);
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent).toContain("aaaaaaa");
  });

  it("undoes the last change straight from the toolbar and refreshes the lite data", async () => {
    const adapter = historyAdapter();
    const onAfterRollback = vi.fn();
    const sourced = app({
      components: [{ type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } }],
    });
    render(sourced, { historyAdapter: adapter, onAfterRollback });
    await flush();

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-undo-button']")!);
    await flush();
    expect(adapter.rollback).toHaveBeenCalledWith("quick-reference", COMMITS[1]!.sha, false);
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent).toContain("aaaaaaa");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();
    expect(adapter.rollback).toHaveBeenCalledWith("quick-reference", COMMITS[1]!.sha, true);
    expect(onAfterRollback).toHaveBeenCalledTimes(1);
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(2);
  });

  it("hides history and modify controls when the host does not provide them", async () => {
    render(app({ components: [{ type: "text", text: "hi" }] }), { historyAdapter: null });
    await flush();
    expect(container.querySelector("[data-testid='app-history-button']")).toBeNull();
    expect(container.querySelector("[data-testid='app-undo-button']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-modify-button']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-refresh']")).not.toBeNull();
    expect(container.querySelector("[data-testid='lite-fullscreen']") ?? container.querySelector("button[aria-label='Fullscreen']")).not.toBeNull();
  });
});

describe("sourced lite apps", () => {
  const sourced = app({
    components: [
      { type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } },
    ],
  });

  it("shows a loading state until the app route answers, then selects the path", async () => {
    let resolve: (results: LiteSourceResults) => void = () => {};
    fetchLiteSourcesMock.mockReturnValue(new Promise<LiteSourceResults>((done) => {
      resolve = done;
    }));
    themeState.resolved = "dark";
    render(sourced);
    await flush();
    expect(container.querySelector("[data-testid='lite-loading']")).not.toBeNull();
    expect(container.querySelector("[data-testid='lite-grid']")).toBeNull();
    expect(fetchLiteSourcesMock).toHaveBeenCalledWith(sourced, "dark");

    await act(async () => {
      resolve({ "/api/stats": { status: "ok", data: { summary: { today: 42 } } } });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector("[data-testid='lite-loading']")).toBeNull();
    expect(container.querySelector("[data-testid='lite-component-metric']")!.textContent).toContain("42");
  });

  it("renders empty, invalid and per-route error states in place", async () => {
    const mixed = app({
      components: [
        { type: "metric", label: "Missing", source: { api: "/api/empty", path: "summary.today" } },
        { type: "list", title: "Bad shape", source: { api: "/api/bad" } },
        { type: "text", title: "Failed", source: { api: "/api/fail" } },
      ],
    });
    fetchLiteSourcesMock.mockResolvedValue({
      "/api/empty": { status: "ok", data: { summary: {} } },
      "/api/bad": { status: "ok", data: "not an array" },
      "/api/fail": { status: "error", error: "boom" },
    } satisfies LiteSourceResults);
    render(mixed);
    await flush();
    const text = container.textContent ?? "";
    expect(text).toContain("No data yet");
    expect(text).toContain("The app returned data in an unexpected shape");
    expect(text).toContain("Could not read data: boom");
    expect(container.querySelector("[data-testid='lite-grid']")).not.toBeNull();
  });

  it("refreshes on demand and disables the button while reloading", async () => {
    let resolveSecond: (results: LiteSourceResults) => void = () => {};
    fetchLiteSourcesMock
      .mockResolvedValueOnce({ "/api/stats": { status: "ok", data: { summary: { today: 42 } } } })
      .mockReturnValueOnce(new Promise<LiteSourceResults>((done) => {
        resolveSecond = done;
      }));
    render(sourced);
    await flush();
    expect(container.textContent).toContain("42");

    const refresh = container.querySelector<HTMLButtonElement>("[data-testid='lite-refresh']")!;
    await click(refresh);
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(2);
    expect(refresh.disabled).toBe(true);
    expect(container.textContent).toContain("42");

    await act(async () => {
      resolveSecond({ "/api/stats": { status: "ok", data: { summary: { today: 99 } } } });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(refresh.disabled).toBe(false);
    expect(container.textContent).toContain("99");
    expect(container.textContent).not.toContain("42");
  });

  it("shows a frame-level error with retry when the data loader throws", async () => {
    fetchLiteSourcesMock
      .mockRejectedValueOnce(new Error("network down"))
      .mockResolvedValueOnce({ "/api/stats": { status: "ok", data: { summary: { today: 7 } } } });
    render(sourced);
    await flush();
    expect(container.querySelector("[data-testid='lite-error']")!.textContent).toContain("network down");
    const retry = [...container.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => button.textContent?.trim() === "Retry")!;
    await click(retry);
    await flush();
    expect(container.querySelector("[data-testid='lite-error']")).toBeNull();
    expect(container.textContent).toContain("7");
  });

  it("auto-refreshes only while the frame is active", async () => {
    vi.useFakeTimers();
    fetchLiteSourcesMock.mockResolvedValue({
      "/api/stats": { status: "ok", data: { summary: { today: 1 } } },
    });
    const timed = app({
      refreshSeconds: 5,
      components: [
        { type: "metric", label: "Today", source: { api: "/api/stats", path: "summary.today" } },
      ],
    });
    const props = {
      active: false,
      fullscreen: false,
      onFullscreenChange: vi.fn(),
      onBack: vi.fn(),
    };
    act(() => root.render(<LiteAppFrame app={timed} {...props} />));
    await flush();
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(1);

    act(() => root.render(<LiteAppFrame app={timed} {...props} active />));
    await flush();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(fetchLiteSourcesMock).toHaveBeenCalledTimes(2);
  });
});
