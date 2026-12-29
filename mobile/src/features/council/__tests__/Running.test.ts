import { action, api, messages, more, mount, mutations, press, response, screen, setResponse, tab, tree } from "./harness";
import { act } from "react-test-renderer";
import { AccessibilityInfo, Animated, AppState, Platform } from "react-native";
import { Running } from "../Running";
import { councilShotRequest } from "../../../../shot/mock/council";

const original = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const platform = Platform.OS;
const count = () => tree.root.findByProps({ testID: "council-running-count" }).props.accessibilityValue.text;
const snapshots = () => api.mock.calls.filter(([, req]) => req.op === "snapshot").length;
const advance = async () => { await act(async () => jest.advanceTimersByTime(30_001)); };
beforeEach(() => Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" }));
afterEach(() => { Object.defineProperty(AppState, "currentState", original); Platform.OS = platform; });

test("a bounded orbit shows identities only, opens the chosen conversation, and refreshes only when uncovered", async () => {
  const live = response.sessions[1]!;
  live.summary = "Details stay behind the shortcut";
  response.sessions.push(...Array.from({ length: 5 }, (_, i) => ({ ...live, id: `s${i}`, title: i ? `Proof ${i}` : "" })));
  await mount(screen()); await press("Running");
  expect(count()).toBe("6"); expect(messages()).toContain("2 more in details");
  const buttons = tree.root.findByType(Running).findAll(x => !!x.props.onFocus && !!x.props.onPress && !!x.props.accessibilityLabel);
  expect(buttons).toHaveLength(4); expect(buttons[1]!.props.accessibilityLabel).toBe("Studio · s0");
  expect(messages()).not.toContain(live.summary);
  act(() => buttons[0]!.props.onFocus()); act(() => buttons[0]!.props.onBlur());
  await press("Pause motion"); await press("Resume motion");
  await press("Studio · Print proof"); expect(messages()).toContain(live.summary);
  expect(action("Open conversation")).toBeDefined();
  await advance(); expect(snapshots()).toBe(1); await press("Back");
  await press("Details and receipts"); expect(messages()).toContain("Proof 4");
  await press("Back to running");
  setResponse({ ...response, sessions: [] }); await advance(); expect(snapshots()).toBe(2); expect(count()).toBe("0");
  await tab(0); await advance(); expect(snapshots()).toBe(2); expect(mutations()).toEqual([]);
});

test("a running control is not a result, preview or brief; unknown/offline is never an idle report", async () => {
  const data = await councilShotRequest(false, "?council=1&controls=1")("mac", { op: "snapshot", scopeId: "shot" });
  const work = data.entries.find(e => e.control?.active)!;
  work.title = "Work still in flight";
  work.artifacts = [{ id: "a".repeat(64), title: "Still uploading" }];
  data.moreHistory = false;
  data.receipts = [{ requestId: "r1", status: "rejected" }, { requestId: "r2", status: "unknown" }];
  data.sessions.push({ ...data.sessions[1]!, status: "unknown", id: "uncertain", title: "Check status" },
    { ...data.sessions[1]!, status: "unknown", id: "uncertain-2", title: "Also uncertain" });
  setResponse(data); await mount(screen());
  expect(messages()).toContain("Check status"); await press("All to-dos");
  expect(messages()).not.toContain(work.title); expect(messages()).not.toContain("Still uploading");
  await tab(2); expect(messages()).not.toContain(work.title); expect(messages()).not.toContain("Still uploading");
  await tab(3); expect(count()).toBe("Loaded: 1");
  expect(messages()).toContain("Unconfirmed"); expect(messages()).toContain("Check receipts");
  expect(tree.root.findByProps({ testID: "council-running-attention" })).toBeDefined();
  await press("Details and receipts"); expect(messages()).toContain(work.title); await press("Back to running");
  setResponse({ ...data, agentAvailable: false }); await more("refresh");
  expect(count()).toBe("Unavailable"); expect(messages()).not.toContain("Nothing is running");
  expect(mutations()).toEqual([]);
});

test("the host's confirmed conversation roots override child and stale session flags", async () => {
  const child = response.sessions[1]!;
  const parent = { ...child, id: "root", title: "Spring issue", status: "completed" as const };
  setResponse({ ...response, sessions: [child, parent], runningSessionIds: [parent.id] });
  await mount(screen()); await tab(3);
  expect(count()).toBe("1");
  await press("Studio · Spring issue");
  expect(action("Open conversation")).toBeDefined();
  await press("Back");
  setResponse({ ...response, runningSessionIds: [] });
  await advance(); expect(count()).toBe("0");
  setResponse({ ...response, runningSessionIds: [], runningIncomplete: true });
  await advance(); expect(count()).toBe("Unavailable");
  expect(messages()).not.toContain("Nothing is running");
});

test("motion preference changes stop the native loop; Android blur or background stops tracking", async () => {
  Platform.OS = "android";
  const state = jest.spyOn(AppState, "addEventListener");
  const settings = jest.spyOn(AccessibilityInfo, "addEventListener");
  const loop = { start: jest.fn(), reset: jest.fn(), stop: jest.fn() };
  jest.spyOn(Animated, "loop").mockReturnValue(loop);
  jest.spyOn(AccessibilityInfo, "isReduceMotionEnabled").mockResolvedValue(true);
  await mount(screen()); await tab(3);
  const change = (reduced: boolean) => {
    for (const [name, fn] of settings.mock.calls) if (name === "reduceMotionChanged") (fn as (v: boolean) => void)(reduced);
  };
  expect(loop.start).not.toHaveBeenCalled();
  act(() => change(false)); expect(loop.start).toHaveBeenCalledTimes(1);
  loop.stop.mockClear(); act(() => change(true)); expect(loop.stop).toHaveBeenCalled();
  const send = (event: string, value?: string) => act(() => {
    const listener = state.mock.calls.filter(([name]) => name === event).at(-1)![1];
    (listener as (value?: string) => void)(value);
  });
  send("blur"); await advance(); expect(snapshots()).toBe(1);
  send("focus"); send("change", "background"); await advance(); expect(snapshots()).toBe(1);
  send("change", "active"); await advance(); expect(snapshots()).toBe(2);
});

test("a blurred web window and a late preference result cannot restart the orbit", async () => {
  Platform.OS = "web";
  const events = new Map<string, () => void>();
  const originalDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  const add = Object.getOwnPropertyDescriptor(window, "addEventListener"), remove = Object.getOwnPropertyDescriptor(window, "removeEventListener");
  Object.defineProperty(globalThis, "document", { configurable: true, value: { hasFocus: () => false } });
  Object.defineProperty(window, "addEventListener", { configurable: true, value: (name: string, fn: () => void) => events.set(name, fn) });
  Object.defineProperty(window, "removeEventListener", { configurable: true, value: (name: string) => events.delete(name) });
  const loop = { start: jest.fn(), reset: jest.fn(), stop: jest.fn() };
  jest.spyOn(Animated, "loop").mockReturnValue(loop);
  let resolve!: (value: boolean) => void;
  const motion = jest.spyOn(AccessibilityInfo, "isReduceMotionEnabled").mockReturnValue(new Promise(done => { resolve = done; }));
  try {
    await mount(screen()); await tab(3); await advance(); expect(snapshots()).toBe(1);
    act(() => events.get("focus")!()); act(() => events.get("blur")!());
    await act(async () => resolve(false)); expect(loop.start).not.toHaveBeenCalled();
    motion.mockRejectedValue(new Error("unsupported"));
    await act(async () => events.get("focus")!()); expect(loop.start).not.toHaveBeenCalled();
    await tab(0); expect(events.has("focus")).toBe(false);
  } finally {
    for (const [key, descriptor] of [["document", originalDocument], ["addEventListener", add], ["removeEventListener", remove]] as const) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor); else Reflect.deleteProperty(globalThis, key);
    }
  }
});
