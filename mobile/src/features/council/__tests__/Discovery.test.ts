import {
  action, api, dialogs, field, flush, messages, mockRemote, more, mount, mutations, openCard, press,
  response, screen, setLanguage, setResponse, settings, tab, tree, update,
} from "./harness";
import { act } from "react-test-renderer";
import { AppState, Switch } from "react-native";
import { councilShotRequest } from "../../../../shot/mock/council";
import { AppAlert } from "../../../components/appAlerts";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTourKey, type CouncilDiscovery, type CouncilSnapshot } from "@future-os/remote-protocol";

const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
beforeEach(() => Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" }));
afterEach(() => Object.defineProperty(AppState, "currentState", initial));
function scan(state: CouncilDiscovery["state"], patch: Partial<CouncilDiscovery> = {}): CouncilDiscovery {
  return { state, generation: state === "new" ? "" : "g1", total: 20, processed: 7, messages: 103,
    failed: 2, partial: 1, excluded: 3, page: 0, pages: 0, count: 0, stale: 0, groups: [], ...patch };
}
const group = (name: string) => ({ name, sessions: [
  { id: name, title: `Notes for ${name}`, submitStamp: `s-${name}`, updatedAtMs: 1, cwd: "/", status: "idle" as const },
  { id: `busy-${name}`, title: `Live ${name}`, updatedAtMs: 2, cwd: "/", status: "running" as const },
] });
const ready = scan("ready", { count: 6, pages: 2, processed: 20, groups: ["Iris", "Ink", "Stone", "Linen"].map(group) });
const requests = () => api.mock.calls.flatMap(([, r]) => r.op === "discoverProjects" ? [r] : []);
const next = (discovery?: CouncilDiscovery) => api.mockResolvedValueOnce({ ...response, projects: [], discovery });
const tick = async (n = 1000) => { await act(async () => { jest.advanceTimersByTime(n); }); };
const has = (testID: string) => tree.root.findAllByProps({ testID }).length > 0;
function pending() {
  let resolve!: (value: CouncilSnapshot) => void;
  let reject!: (e: Error) => void;
  api.mockReturnValueOnce(new Promise((yes, no) => { resolve = yes; reject = no; }));
  return { resolve, reject };
}

async function flashDemo(scene: "1" | "ready", zh = false) {
  const shot = councilShotRequest(zh, `?council=1&flashScan=${scene}`);
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  response.decider!.revision = 12;
  return shot;
}
const flashStart = { op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0, flashRevision: 12 };
const disclosure = ["one paid DeepSeek Flash call via Future", "across your history", "sanitized workspace short names", "chat titles", "excerpts from your first one or two messages", "Only suggestions change"];

test("one disclosed Flash start is not replayed on poll, page or local fallback", async () => {
  await flashDemo("1"); await mount(screen()); await tick(5000);
  for (const fact of disclosure) expect(messages()).toContain(fact);
  expect(messages()).not.toContain("Decider sends"); expect(requests()).toEqual([]);
  const start = action("Start with Flash").props.onPress;
  next(scan("running")); await act(async () => { start(); start(); });
  expect(requests()).toEqual([flashStart]);
  next({ ...ready, method: "localFallback" }); await tick();
  expect(messages()).toContain("Flash was unavailable or returned an invalid result");
  expect(messages()).toContain("local suggestions"); expect(messages()).toContain("won’t retry automatically");
  next({ ...ready, method: "localFallback", page: 1 }); await press("Next"); await tick(5000);
  expect(requests()).toEqual([flashStart, ...[0, 1].map(page => ({ op: "discoverProjects", scopeId: "shot", action: "poll", generation: "g1", page }))]);
});

test("existing suggestions require a fresh, single-use confirmation for Flash rescans", async () => {
  const shot = await flashDemo("ready"); const confirm = dialogs();
  await mount(screen()); await tab(1); api.mockImplementationOnce(shot); await flush();
  expect(messages()).toContain("DeepSeek Flash generated these suggestions");
  await press("Rescan with Flash");
  const [title, text, buttons] = jest.mocked(AppAlert.alert).mock.calls.at(-1)!;
  expect(title).toBe("Rescan with Flash"); expect(buttons![1]!.text).toBe(title);
  for (const fact of ["replace previous suggestions", ...disclosure]) expect(text).toContain(fact);
  expect(requests()).toEqual([{ op: "discoverProjects", action: "poll", scopeId: "shot", generation: "sample", page: 0 }]);
  next(scan("ready", { method: "local" })); await confirm(); await confirm();
  expect(requests()).toHaveLength(2);
  expect(requests()[1]).toEqual({ ...flashStart, generation: "sample", action: "restart" });
  expect(messages()).toContain("Not enough usable evidence"); expect(messages()).toContain("without calling Flash");
  expect(messages()).not.toContain("invalid result");
});

test("revoking Decider invalidates a pending Flash approval; subsequent local rescans have no grant", async () => {
  await flashDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await flush();
  await press("Rescan with Flash");
  setResponse({ ...response, decider: { enabled: false, revision: 13 }, discovery: scan("ready") });
  await more("refresh"); await confirm(); await flush();
  expect(requests().every(r => r.action === "poll")).toBe(true);
  expect(action("Rescan with Flash")).toBeUndefined();
  await press("Rescan");
  expect(requests().at(-1)).toEqual({ op: "discoverProjects", scopeId: "shot", action: "restart", generation: "g1", page: 0 });
});

test.each(["COUNCIL_PERMISSION", "COUNCIL_STALE", "timeout"])("%s after a Flash start rechecks authority without silently retrying", async code => {
  await flashDemo("1"); await mount(screen()); const oldStart = action("Start with Flash").props.onPress;
  api.mockRejectedValueOnce(new Error(code));
  setResponse({ ...response, decider: { enabled: true, revision: 13 } });
  await press("Start with Flash"); await tick(5000);
  expect(api.mock.calls.at(-1)![1].op).toBe("snapshot"); expect(requests()).toEqual([flashStart]);
  expect(messages()).toContain("one paid DeepSeek Flash call"); expect(action("Retry")).toBeUndefined();
  await act(async () => oldStart()); expect(requests()).toEqual([flashStart]);
  next(scan("error")); await press("Start with Flash");
  expect(requests()[1]).toEqual({ ...flashStart, flashRevision: 13 });
  expect(messages()).toContain("one paid DeepSeek Flash call"); expect(action("Retry")).toBeUndefined();
  next(scan("ready")); await press("Rescan with Flash");
  expect(requests()[2]).toEqual({ ...flashStart, action: "restart", generation: "g1", flashRevision: 13 });
});

test("a lost Flash reply reconciles a running scan with an unpaid poll, never a second start", async () => {
  await flashDemo("1"); await mount(screen());
  api.mockRejectedValueOnce(new Error("timeout"));
  setResponse({ ...response, discovery: scan("running") });
  await press("Start with Flash"); await tick(5000);
  expect(requests()).toEqual([flashStart]); expect(action("Start with Flash")).toBeUndefined();
  next(scan("ready", { method: "flash" })); await press("Retry");
  expect(requests()).toEqual([flashStart, { op: "discoverProjects", scopeId: "shot", action: "poll", page: 0, generation: "g1" }]);
});

test("revoked access cancels an open Flash confirmation even if the dialog resolves late", async () => {
  await flashDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await flush();
  await press("Rescan with Flash"); mockRemote.phase = "revoked"; await update(); await confirm(); await flush();
  expect(requests().map(r => r.action)).toEqual(["poll"]);
});

test("the Flash capability alone still starts locally when Decider is off", async () => {
  await flashDemo("1"); response.decider!.enabled = false; await mount(screen());
  next(scan("running")); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", page: 0, generation: "" }]);
  expect(messages()).toContain("organizes suggestions locally"); expect(messages()).not.toContain("Flash");
});

test("Chinese first-use disclosure allows skipping without a Flash call", async () => {
  setLanguage("zh"); await flashDemo("1", true); await mount(screen());
  for (const fact of ["通过 Future 付费调用一次 DeepSeek Flash", "全部会话", "只更新建议", "脱敏后的工作区简称、会话标题", "消息摘录", "最多取前两条"]) expect(messages()).toContain(fact);
  expect(action("用 Flash 开始整理")).toBeDefined();
  next(scan("skipped")); await press("跳过"); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "skip", generation: "", page: 0 }]);
});

test("a Flash-capable host keeps targeted find and its retry scoped; only Rescan all offers Flash", async () => {
  await flashDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await openCard("Trail journal");
  await press("Find related conversations");
  expect(jest.mocked(AppAlert.alert).mock.calls.at(-1)![1]).not.toContain("Flash");
  next(scan("error", { targetId: "atlas" })); await confirm("Decider sends"); await flush();
  next(scan("ready", { targetId: "atlas" })); await press("Retry");
  const scoped = { op: "discoverProjects", scopeId: "shot", action: "restart", projectId: "atlas", projectRevision: 1, page: 0 };
  expect(requests()).toEqual([{ ...scoped, generation: "sample" }, { ...scoped, generation: "g1" }]);
  await press("Rescan all with Flash"); next(scan("ready")); await confirm("one paid DeepSeek Flash call");
  expect(requests()[2]).toEqual({ ...flashStart, action: "restart", generation: "g1" });
});

test("only Council entry starts history analysis; results precede the guide and do not replace the board", async () => {
  await AsyncStorage.removeItem(councilTourKey);
  response.discovery = scan("new", { total: 0, processed: 0 });
  await mount(settings()); await tick();
  expect(tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.value).toBe(true);
  expect(has("council-settings")).toBe(true);
  expect(requests()).toEqual([]);
  act(() => tree.unmount()); await mount(screen());
  expect(has("council-generating")).toBe(true);
  expect(messages()).toContain("workspace, title and up to two");
  expect(messages()).toContain("never assistant replies");
  expect(has("council-tour")).toBe(false);
  expect(messages()).not.toContain("Trail journal");
  next(scan("running")); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0 }]);
  expect(messages()).toContain("7 / 20 conversations · 103 messages");
  expect(messages()).toContain("1 sampled · 2 unreadable · 3 excluded");
  const poll = pending(); await tick(); await tick(4000);
  expect(requests()).toHaveLength(2);
  expect(requests()[1]).toMatchObject({ action: "poll", generation: "g1" });
  await act(async () => poll.resolve({ ...response, projects: [], discovery: ready }));
  expect(messages()).toContain("Trail journal");
  await press("New · Linen · 2 chats"); expect(messages()).toContain("Notes for Linen");
  expect(has("council-tour")).toBe(false);
  await more("guide"); expect(has("council-tour")).toBe(true);
  await press("Skip"); await tick(5000); expect(requests()).toHaveLength(2);
  await tab(0); expect(messages()).toContain("Today");
});

test("ready visits start on Today; page navigation hides the previous page, explains stale groups, and imports only stamped IDs", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready", { count: 6, pages: 2 });
  await mount(screen()); await tick(); expect(requests()).toEqual([]);
  await tab(1); next(ready); await flush();
  expect(requests()[0]).toMatchObject({ action: "poll", generation: "g1", page: 0 });
  await press("New · Iris · 2 chats"); expect(field("Project name").props.value).toBe("Iris");
  expect(messages()).toContain("Read only");
  expect(action("Previous").props.disabled).toBe(true);
  const load = pending(); await press("Next");
  expect(requests()[1]).toMatchObject({ action: "poll", page: 1 });
  expect(messages()).not.toContain("Notes for Iris");
  await act(async () => load.resolve({ ...response, discovery: { ...ready, page: 1, stale: 1, groups: [group("Violet")] } }));
  expect(messages()).toContain("Rescan to update");
  expect(action("Next").props.disabled).toBe(true);
  next(ready); await press("Previous");
  expect(requests().at(-1)).toMatchObject({ page: 0 });
  await press("New · Iris · 2 chats");
  await press("Notes for Iris"); expect(action("Create project").props.disabled).toBe(true);
  await press("Notes for Iris"); await press("Create project"); await confirm("Iris\n• Notes for Iris");
  expect(mutations()).toEqual([expect.objectContaining({ op: "createFromSessions", sessions: [{ id: "Iris", stamp: "s-Iris" }] })]);
  expect(messages()).not.toContain("Notes for Iris");
  next(scan("ready")); await flush(); expect(messages()).toContain("No new projects found");
  await tab(0); await tab(1); next(ready); await flush(); await press("New · Iris · 2 chats"); expect(field("Project name").props.value).toBe("Iris");
  next(scan("running", { generation: "g2" }));
  const rescan = action("Rescan").props.onPress;
  await act(async () => { rescan(); rescan(); });
  expect(requests().filter(r => r.action === "restart")).toHaveLength(1);
  expect(requests().at(-1)).toMatchObject({ action: "restart", generation: "g1" });
  expect(has("council-generating")).toBe(true);
  next(scan("skipped")); await press("Skip"); await flush();
  expect(requests().at(-1)).toMatchObject({ action: "skip", generation: "g2" });
  expect(has("council-generating")).toBe(false);
  await tab(1); expect(action("Rescan")).toBeDefined(); expect(field("Project name")).toBeUndefined();
});

test("ready scans explain sampling, unassigned counts and the initial minimum without implying a read error", async () => {
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  next(scan("ready", { minNewSessions: 3, processed: 20, eligible: 2, partial: 7, failed: 0 })); await flush();
  for (const fact of ["20 / 20 conversations", "103 messages", "7 sampled", "2 eligible unassigned", "at least 3 related conversations"]) expect(messages()).toContain(fact);
  expect(messages()).not.toContain("unreadable"); expect(has("council-discovery-read-failure")).toBe(false);
  next(scan("ready", { partial: 0, failed: 0, excluded: 0, eligible: 0, minNewSessions: 3 })); await press("Rescan");
  expect(messages()).toContain("0 eligible unassigned");
  next(scan("ready", { partial: 0, failed: 0, excluded: 0 })); await press("Rescan");
  expect(messages()).toContain("7 / 20 conversations"); expect(messages()).not.toContain("eligible unassigned");
  expect(messages()).not.toContain("at least 3");
});

test("unreadable conversations warrant a retry, but stale suggestions are not an empty search", async () => {
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  next(scan("ready", { failed: 2, stale: 1, minNewSessions: 3 })); await flush();
  expect(has("council-discovery-read-failure")).toBe(true);
  expect(messages()).toContain("2 unreadable"); expect(messages()).toContain("Rescan to retry");
  expect(messages()).toContain("Rescan to update"); expect(messages()).not.toContain("No new projects found");
  expect(messages()).not.toContain("at least 3"); expect(requests()).toHaveLength(1);
});

test("conflicting stamps stay read-only and closing a suggestion invalidates pending confirmation", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  const iris = group("Iris");
  const ink = group("Ink").sessions[0]!;
  next(scan("ready", { count: 1, groups: [{ ...iris, sessions: [...iris.sessions, ink, { ...ink, submitStamp: "other" }] }] }));
  await flush(); await press("New · Iris · 3 chats");
  expect(messages().match(/Notes for Ink/g)).toHaveLength(1);
  await press("Notes for Iris"); expect(action("Create project").props.disabled).toBe(true);
  await press("Notes for Iris"); await press("Create project");
  await press("New · Iris · 3 chats"); expect(field("Project name")).toBeUndefined();
  await confirm("Iris\n• Notes for Iris"); expect(mutations()).toEqual([]);
});

test("the initial minimum applies to distinct checked, stamped sessions, never to existing projects", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready", { minNewSessions: 3 }); await mount(screen()); await tab(1);
  const iris = group("Iris");
  const sessions = [...iris.sessions, iris.sessions[0]!, group("Ink").sessions[0]!, group("Map").sessions[0]!];
  next(scan("ready", { minNewSessions: 3, count: 2, groups: [{ ...iris, sessions }, { ...group("Spring"), projectId: "atlas", projectRevision: 1 }] }));
  await flush();
  expect(field("Project name")).toBeUndefined(); expect(messages()).not.toContain("Notes for Iris");
  expect(messages().indexOf("Trail journal")).toBeLessThan(messages().indexOf("Project suggestions"));
  await press("Add to Trail journal · 2 chats"); expect(action("Add to Trail journal").props.disabled).toBe(false);
  await press("New · Iris · 4 chats"); expect(action("Add to Trail journal")).toBeUndefined();
  expect(messages()).toContain("at least 3"); expect(action("Create project").props.disabled).toBe(false);
  await press("Notes for Map"); expect(action("Create project").props.disabled).toBe(true);
  await press("Create project"); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press("Notes for Map"); await press("Create project"); expect(mutations()).toEqual([]);
  await confirm("Studio\nIris\n• Notes for Iris\n• Notes for Ink\n• Notes for Map");
  expect(mutations()).toEqual([expect.objectContaining({ op: "createFromSessions", sessions: [
    { id: "Iris", stamp: "s-Iris" }, { id: "Ink", stamp: "s-Ink" }, { id: "Map", stamp: "s-Map" },
  ] })]);
});

test("an existing project gets a named, non-editable addition with exact scope and no workstream metadata in the write", async () => {
  const confirm = dialogs();
  const shot = councilShotRequest(false, "?councilDiscovery=1");
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  await mount(screen()); await tab(1);
  api.mockResolvedValueOnce(await shot("mac", { op: "discoverProjects", action: "poll", generation: "sample", scopeId: "shot" }));
  await flush();
  await press("Add to Trail journal · 1 chat");
  expect(messages()).toMatch(/Suggested workstreams\s+·\s+Print/);
  expect(field("Project name")).toBeUndefined(); expect(action("Create project")).toBeUndefined();
  expect(action("Add to Trail journal").props.disabled).toBe(false);
  await press("Add to Trail journal"); expect(mutations()).toEqual([]);
  expect(AppAlert.alert).toHaveBeenCalledWith("Add these conversations to Trail journal?", expect.any(String), expect.any(Array));
  await confirm("Studio\nTrail journal\n• Spring paper stock");
  expect(mutations()).toEqual([{ op: "createFromSessions", requestId: expect.any(String), scopeId: "shot", generation: "sample",
    projectId: "atlas", projectRevision: 1, name: "Trail journal", sessions: [{ id: "paper", stamp: "sample-paper" }] }]);
});

test.each([
  { projectId: "missing", projectRevision: 1, paused: false }, { projectId: "atlas", projectRevision: 2, paused: false },
  { projectId: "atlas", projectRevision: undefined, paused: false }, { projectId: "atlas", projectRevision: 1, paused: true },
])("declines missing, stale or paused targets: $projectId revision $projectRevision paused $paused", async ({ projectId, projectRevision, paused }) => {
  response.projects[0]!.paused = paused;
  response.discovery = scan("ready");
  await mount(screen()); await tab(1);
  next(scan("ready", { count: 1, groups: [{ ...group("Trail journal"), projectId, projectRevision, generation: "g1" }] })); await flush();
  await press("Add to Trail journal · 2 chats");
  expect(messages()).toContain("Project changed or paused"); expect(action("Add to Trail journal").props.disabled).toBe(true);
  await press("Add to Trail journal"); expect(mutations()).toEqual([]);
});

test("a confirmation cannot outlive its generation, even when every session id is reused", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  const row = { ...group("Spring"), generation: "g1" };
  next(scan("ready", { count: 1, groups: [row] })); await flush();
  await press("New · Spring · 2 chats"); await press("Create project");
  next(scan("ready", { generation: "g2", count: 1, groups: [{ ...row, generation: "g2", projectId: "atlas", projectRevision: 1 }] }));
  await press("Rescan"); await confirm();
  await press("Add to Trail journal · 2 chats");
  expect(mutations()).toEqual([]); expect(action("Add to Trail journal")).toBeDefined();
});

test("a new project retains the group generation and still rejects duplicate names", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  next(scan("ready", { count: 1, groups: [{ ...group("Spring"), generation: "g1" }] })); await flush();
  await press("New · Spring · 2 chats");
  await act(async () => field("Project name").props.onChangeText("Trail journal"));
  expect(action("Create project").props.disabled).toBe(true);
  await act(async () => field("Project name").props.onChangeText("  Page layout  "));
  await press("Create project"); await confirm("Page layout");
  expect(mutations()).toEqual([{ op: "createFromSessions", name: "Page layout", generation: "g1", sessions: [{ id: "Spring", stamp: "s-Spring" }],
    requestId: expect.any(String), scopeId: "shot" }]);
});

test("skip queues behind the active start and uses the returned token, never the empty seed", async () => {
  setLanguage("zh"); response.discovery = scan("new"); await mount(screen());
  const start = pending(); await flush();
  expect(messages()).toContain("正在整理历史会话");
  await press("跳过"); await tick(); expect(requests()).toHaveLength(1);
  await act(async () => start.resolve({ ...response, discovery: scan("running") }));
  next(scan("skipped")); await flush();
  expect(requests()[1]).toMatchObject({ action: "skip", generation: "g1" });
  expect(has("council-generating")).toBe(false);
});

test("retry reuses a failed start or poll; only a reported scan error needs a restart", async () => {
  response.discovery = scan("new"); await mount(screen());
  next(); await flush(); expect(messages()).toContain("Could not check progress");
  next(scan("running")); await press("Retry");
  api.mockRejectedValueOnce(new Error("transport")); await tick(); await tick(5000);
  expect(requests()).toHaveLength(3);
  next(scan("error")); await press("Retry"); expect(messages()).toContain("stopped before it finished");
  next(ready); await press("Retry");
  expect(requests().map(r => r.action)).toEqual(["start", "start", "poll", "poll", "restart"]);
  await press("New · Linen · 2 chats"); expect(messages()).toContain("Notes for Linen");
});

test("an offline scan lets the user read Today; no timer or late poll can force navigation", async () => {
  response.discovery = scan("running"); await mount(screen());
  const poll = pending(); await tick();
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  await update(); await flush(); await press("Go to Today");
  await act(async () => poll.resolve({ ...response, discovery: ready })); await tick(3000);
  expect(messages()).not.toContain("New · Iris"); expect(messages()).not.toContain("Notes for Iris"); expect(requests()).toHaveLength(1);
  expect(has("council-generating")).toBe(false);
});

test("a background workspace waits for a checked foreground snapshot and a refreshed ready summary still needs a poll", async () => {
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "background" });
  const events = jest.spyOn(AppState, "addEventListener").mockClear();
  response.discovery = scan("new"); await mount(screen()); await tick(); expect(requests()).toEqual([]);
  setResponse({ ...response, discovery: scan("ready") });
  await act(async () => { for (const [key, fn] of events.mock.calls) if (key === "change") (fn as (s: string) => void)("active"); });
  expect(has("council-generating")).toBe(true);
  next(ready); await flush(); expect(requests()[0]).toMatchObject({ action: "poll" });
  await press("New · Iris · 2 chats"); expect(field("Project name").props.value).toBe("Iris");
});

test("mismatched scopes and rejected late pages never leak suggestions", async () => {
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  api.mockResolvedValueOnce({ ...response, scopeId: "another", discovery: ready }); await flush();
  expect(field("Project name")).toBeUndefined(); expect(messages()).not.toContain("New · Iris");
  const load = pending(); await press("Retry"); await tab(0);
  await act(async () => load.reject(new Error("offline")));
  await tab(1); next(ready); await flush(); await press("New · Iris · 2 chats"); expect(field("Project name").props.value).toBe("Iris");
});

test("authorization loss triggers a fresh board check; stale content disappears", async () => {
  response.discovery = scan("running"); await mount(screen());
  api.mockRejectedValueOnce(new Error("COUNCIL_SCOPE"));
  setResponse({ ...response, signedIn: false }); await tick();
  expect(messages()).toContain("Sign in to FutureOS");
  expect(has("council-generating")).toBe(false);
});

test("device settings can recover from storage failure without initiating a scan", async () => {
  jest.spyOn(AsyncStorage, "getItem").mockRejectedValueOnce(new Error("storage"));
  response.discovery = scan("new"); await mount(settings());
  await press("Retry storage"); await flush(); expect(has("council-settings")).toBe(true);
  expect(requests()).toEqual([]);
});

test("a long first scan refreshes an expired board before allowing a project confirmation", async () => {
  response.discovery = scan("running");
  await mount(screen());
  const slow = pending(); await tick();
  await tick(60_001);
  setResponse({ ...response, discovery: scan("ready") });
  await act(async () => slow.resolve({ ...response, discovery: ready }));
  next(ready); await flush();
  expect(api.mock.calls.filter(([, request]) => request.op === "snapshot").length).toBeGreaterThan(1);
  await press("New · Iris · 2 chats"); expect(action("Create project").props.disabled).toBe(false);
  expect(mutations()).toEqual([]);
});
