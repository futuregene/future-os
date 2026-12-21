import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { AppState } from "react-native";
import type { AppWidgetEntry, AppWidgetSummary, RemoteAppSummary } from "../appTypes";
import {
  clearAppWidgetCache,
  useAppWidgets,
  WIDGET_BATCH_SIZE,
  WIDGET_REFRESH_MS,
  widgetAppIds,
  type AppWidgetOptions,
  type AppWidgetsResult,
} from "../useAppWidgets";

interface HookProps {
  enabled: boolean;
  active: boolean;
  ids: string[];
  options?: AppWidgetOptions;
}

function summary(appId: string, cpu: number): AppWidgetSummary {
  return {
    appId,
    metrics: [{ label: "CPU", value: `${cpu}%` }],
    text: null,
    updatedAt: 1_700_000_000_000,
    fetchedAt: 1_700_000_000_000,
  };
}

function mountWidgets(initial: HookProps) {
  let latest!: AppWidgetsResult;
  let props = initial;
  function Host(): null {
    latest = useAppWidgets(props.enabled, props.active, props.ids, props.options);
    return null;
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Host)); });
  return {
    get current(): AppWidgetsResult {
      return latest;
    },
    rerender(next: Partial<HookProps>) {
      props = { ...props, ...next };
      act(() => { tree.update(createElement(Host)); });
    },
    unmount() {
      act(() => { tree.unmount(); });
    },
  };
}

async function drain(times = 30): Promise<void> {
  for (let index = 0; index < times; index += 1) await Promise.resolve();
}

async function flush(): Promise<void> {
  await act(async () => { await drain(); });
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(ms);
    await drain();
  });
}

const originalActivity = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
function setActivity(value: string) {
  Object.defineProperty(AppState, "currentState", { configurable: true, value });
}

function appStateListeners(): ((state: string) => void)[] {
  return (AppState.addEventListener as unknown as jest.Mock).mock.calls
    .filter(([type]) => type === "change")
    .map(([, listener]) => listener as (state: string) => void);
}

async function dispatchActivity(state: "active" | "background"): Promise<void> {
  setActivity(state);
  await act(async () => {
    for (const listener of appStateListeners()) listener(state);
    await drain();
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  jest.spyOn(AppState, "addEventListener").mockImplementation((_event, listener) => {
    void listener;
    return { remove: jest.fn() } as never;
  });
  setActivity("active");
  clearAppWidgetCache();
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.useRealTimers();
  Object.defineProperty(AppState, "currentState", originalActivity);
});

test("widgetAppIds selects only healthy, non-draft apps that declare a widget", () => {
  const base: RemoteAppSummary = {
    id: "a",
    title: "A",
    description: null,
    icon: null,
    hasBackend: true,
    hasWidget: false,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: null,
    draft: false,
  };
  expect(widgetAppIds([
    { ...base, id: "ok", hasWidget: true },
    { ...base, id: "plain" },
    { ...base, id: "broken", hasWidget: true, status: "backendError" },
    { ...base, id: "draft", hasWidget: true, draft: true },
  ])).toEqual(["ok"]);
});

test("batch-loads unique widget ids in 32-id chunks, polls slowly and stops with no ids", async () => {
  jest.useFakeTimers();
  const fetch = jest.fn(async (ids: string[]): Promise<AppWidgetEntry[]> =>
    ids.map(id => ({ appId: id, summary: summary(id, 12) })));
  const hook = mountWidgets({
    enabled: true,
    active: true,
    ids: ["monitor", "monitor", "trade"],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(fetch).toHaveBeenLastCalledWith(["monitor", "trade"]);
  expect(hook.current.widgets.monitor?.summary?.metrics[0]).toEqual({ label: "CPU", value: "12%" });

  await advance(WIDGET_REFRESH_MS - 1_000);
  expect(fetch).toHaveBeenCalledTimes(1);
  await advance(1_000);
  expect(fetch).toHaveBeenCalledTimes(2);
  hook.unmount();

  fetch.mockClear();
  const many = Array.from({ length: WIDGET_BATCH_SIZE + 1 }, (_, index) => `app-${index}`);
  const chunked = mountWidgets({
    enabled: true,
    active: true,
    ids: many,
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(fetch.mock.calls.map(call => (call[0] as string[]).length)).toEqual([32, 1]);
  expect(fetch.mock.calls.flatMap(call => call[0] as string[]).sort()).toEqual([...many].sort());
  chunked.unmount();

  fetch.mockClear();
  const empty = mountWidgets({
    enabled: true,
    active: true,
    ids: [],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  await advance(WIDGET_REFRESH_MS * 3);
  expect(fetch).not.toHaveBeenCalled();
  empty.unmount();
});

test("pauses while the page is hidden or backgrounded and refreshes on foreground", async () => {
  jest.useFakeTimers();
  const fetch = jest.fn(async (ids: string[]): Promise<AppWidgetEntry[]> =>
    ids.map(id => ({ appId: id, summary: summary(id, 7) })));
  const hook = mountWidgets({
    enabled: true,
    active: false,
    ids: ["monitor"],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(fetch).not.toHaveBeenCalled();

  hook.rerender({ active: true });
  await flush();
  expect(fetch).toHaveBeenCalledTimes(1);

  await dispatchActivity("background");
  expect(fetch).toHaveBeenCalledTimes(1);
  await advance(WIDGET_REFRESH_MS * 3);
  expect(fetch).toHaveBeenCalledTimes(1);

  await dispatchActivity("active");
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(hook.current.widgets.monitor?.summary?.metrics[0]?.value).toBe("7%");
  hook.unmount();
});

test("keeps the last summary on failure and preserves per-entry errors", async () => {
  jest.useFakeTimers();
  const fetch = jest.fn(async (ids: string[]): Promise<AppWidgetEntry[]> =>
    ids.map(id => ({ appId: id, summary: summary(id, 12) })));
  const hook = mountWidgets({
    enabled: true,
    active: true,
    ids: ["a"],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(hook.current.widgets.a?.summary?.metrics[0]?.value).toBe("12%");

  fetch.mockRejectedValueOnce(new Error("host down"));
  await act(async () => {
    hook.current.refresh();
    await drain();
  });
  expect(hook.current.widgets.a?.summary?.metrics[0]?.value).toBe("12%");
  expect(hook.current.widgets.a?.error).toBe("host down");
  hook.unmount();

  clearAppWidgetCache();
  fetch.mockResolvedValueOnce([{ appId: "b", summary: null, error: "widget route returned 500" }]);
  const failed = mountWidgets({
    enabled: true,
    active: true,
    ids: ["b"],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(failed.current.widgets.b?.summary).toBeUndefined();
  expect(failed.current.widgets.b?.error).toBe("widget route returned 500");
  expect(failed.current.widgets.b?.loading).toBe(false);
  failed.unmount();
});

test("isolates last-good summaries per paired desktop across remounts", async () => {
  jest.useFakeTimers();
  const fetchOne = jest.fn(async (ids: string[]): Promise<AppWidgetEntry[]> =>
    ids.map(id => ({ appId: id, summary: summary(id, 12) })));
  const fetchTwo = jest.fn(async (ids: string[]): Promise<AppWidgetEntry[]> =>
    ids.map(id => ({ appId: id, summary: summary(id, 37) })));
  const first = mountWidgets({
    enabled: true,
    active: true,
    ids: ["monitor"],
    options: { scope: "desk-1", fetch: fetchOne },
  });
  const second = mountWidgets({
    enabled: true,
    active: true,
    ids: ["monitor"],
    options: { scope: "desk-2", fetch: fetchTwo },
  });
  await flush();
  expect(first.current.widgets.monitor?.summary?.metrics[0]?.value).toBe("12%");
  expect(second.current.widgets.monitor?.summary?.metrics[0]?.value).toBe("37%");
  first.unmount();
  second.unmount();

  const pending = jest.fn(() => new Promise<AppWidgetEntry[]>(() => undefined));
  const again = mountWidgets({
    enabled: true,
    active: true,
    ids: ["monitor"],
    options: { scope: "desk-1", fetch: pending },
  });
  expect(again.current.widgets.monitor?.summary?.metrics[0]?.value).toBe("12%");
  await flush();
  expect(again.current.widgets.monitor?.summary?.metrics[0]?.value).toBe("12%");
  again.unmount();
});

test("dedupes the same in-flight batch across hook instances", async () => {
  jest.useFakeTimers();
  let release!: (entries: AppWidgetEntry[]) => void;
  const fetch = jest.fn(() => new Promise<AppWidgetEntry[]>((resolve) => {
    release = resolve;
  }));
  const first = mountWidgets({
    enabled: true,
    active: true,
    ids: ["a"],
    options: { scope: "desk-1", fetch },
  });
  const second = mountWidgets({
    enabled: true,
    active: true,
    ids: ["a"],
    options: { scope: "desk-1", fetch },
  });
  await flush();
  expect(fetch).toHaveBeenCalledTimes(1);
  await act(async () => {
    release([{ appId: "a", summary: summary("a", 5) }]);
    await drain();
  });
  expect(first.current.widgets.a?.summary?.metrics[0]?.value).toBe("5%");
  expect(second.current.widgets.a?.summary?.metrics[0]?.value).toBe("5%");
  first.unmount();
  second.unmount();
});
