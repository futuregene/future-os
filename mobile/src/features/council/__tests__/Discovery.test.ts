import {
  action, api, dialogs, field, flush, input, messages, mockRemote, more, mount, mutations, openCard, press,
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
const ready = scan("ready", { count: 4, pages: 1, processed: 20, groups: ["Iris", "Ink", "Stone", "Linen"].map(group) });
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

async function scanDemo(scene: "1" | "ready", zh = false) {
  const shot = councilShotRequest(zh, `?council=1&flashScan=${scene}`);
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  response.decider!.revision = 12;
  return shot;
}
const paidStart = { op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0, discoveryRevision: 12, includeProjectNames: true, includeProjectHistory: true };
const disclosure = ["Conversation summaries", "existing project names", "two conversations per project", "private information", "default model’s provider", "Charges may apply", "Only suggestions change"];
const diagnostics = /DeepSeek|Flash|Decider|Future platform|sampled|excluded|eligible unassigned|103 messages|unreadable/;
const selectedTab = () => tree.root.findAll(n => n.props.accessibilityRole === "tab" && n.props.accessibilityState?.selected)[0]?.props.testID;
function expectResultsFirst() {
  expect(selectedTab()).toBe("council-tab-projects");
  const order = tree.root.findAll(n => ["council-project-ideas", "council-project-list"].includes(n.props.testID)).map(n => n.props.testID);
  expect(order[0]).toBe("council-project-ideas"); expect(order).toContain("council-project-list");
}

test("resumed scans report reading progress, then grouping, then show empty results above existing projects even with chat", async () => {
  const shot = councilShotRequest(false, "?council=1&flashScan=running&chatDemo=1");
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  await mount(screen()); api.mockImplementationOnce(shot); await tick();
  expect(messages()).toContain("120 / 458"); expect(messages()).toContain("26%");
  const progress = () => tree.root.findAllByProps({ testID: "council-reading-progress" })[0];
  expect(progress()?.props.accessibilityValue).toMatchObject({ now: 120, max: 458 });
  next(scan("running", { processed: 457, total: 458 })); await tick(); expect(messages()).not.toContain("100%");
  next(scan("running", { processed: 458, total: 458 })); await tick();
  expect(messages()).toContain("Grouping conversations"); expect(messages()).not.toContain("100%"); expect(progress()).toBeUndefined();
  next(scan("ready", { method: "reused" })); await tick();
  expectResultsFirst(); expect(has("council-discovery-empty")).toBe(true);
  expect(messages()).toContain("Reused previous suggestions");
  expect(requests().map(r => r.action)).toEqual(["poll", "poll", "poll", "poll"]); expect(mutations()).toEqual([]);
});

test("an unknown total stays indeterminate and an explicit skip returns to chat", async () => {
  response.chat = { messages: [], revision: 1, model: "", more: false };
  response.discovery = scan("running", { total: 0, processed: 0 });
  await mount(screen()); expect(messages()).not.toMatch(/%|0 \/ 0/); expect(has("council-reading-progress")).toBe(false);
  next(scan("skipped")); await press("Skip"); await flush();
  expect(selectedTab()).toBe("council-tab-chat"); expect(requests().map(r => r.action)).toEqual(["skip"]);
});

test("a local start opens the full list above existing projects rather than the default chat", async () => {
  response.chat = { messages: [], revision: 1, model: "", more: false };
  response.discovery = scan("new"); await mount(screen()); next(ready); await flush();
  expectResultsFirst(); expect(has("council-suggestion-3")).toBe(true);
  expect(requests().map(r => r.action)).toEqual(["start"]);
});

test("one disclosed global start is not replayed on poll, page or local fallback", async () => {
  await scanDemo("1"); await mount(screen()); await tick(5000);
  for (const fact of disclosure) expect(messages()).toContain(fact);
  expect(messages()).not.toMatch(diagnostics); expect(requests()).toEqual([]);
  const start = action("Start scan").props.onPress;
  next(scan("running")); await act(async () => { start(); start(); });
  expect(requests()).toEqual([paidStart]);
  next({ ...ready, pages: 2, method: "localFallback" });
  next({ ...ready, pages: 2, page: 1, method: "localFallback", groups: [group("Violet")] });
  await tick(); await tick(5000);
  expect(messages()).not.toMatch(diagnostics);
  expectResultsFirst(); expect(messages().match(/Organized locally instead/g)).toHaveLength(1);
  expect(messages()).toContain("Violet");
  expect(requests()).toEqual([paidStart, ...[0, 1].map(page => ({ op: "discoverProjects", scopeId: "shot", action: "poll", generation: "g1", page }))]);
});

test("existing suggestions require a fresh, single-use confirmation for paid rescans", async () => {
  const shot = await scanDemo("ready"); const confirm = dialogs();
  await mount(screen()); await tab(1); api.mockImplementationOnce(shot).mockImplementationOnce(shot); await flush();
  expect(messages()).not.toMatch(diagnostics); expect(messages()).not.toContain("Charges may apply");
  await press("Rescan");
  const [title, text, buttons] = jest.mocked(AppAlert.alert).mock.calls.at(-1)!;
  expect(title).toBe("Rescan"); expect(buttons![1]!.text).toBe(title);
  for (const fact of disclosure) expect(text).toContain(fact);
  expect(text).not.toMatch(diagnostics);
  expect(requests()).toEqual([0, 1].map(page => ({ op: "discoverProjects", action: "poll", scopeId: "shot", generation: "sample", page })));
  next(scan("ready", { method: "local" })); await confirm(); await confirm();
  expectResultsFirst(); expect(has("council-discovery-empty")).toBe(true);
  expect(requests()).toHaveLength(3);
  expect(requests()[2]).toEqual({ ...paidStart, generation: "sample", action: "restart" });
  expect(messages()).not.toMatch(diagnostics);
});

test("three FutureOS batches form one editable row; Add all confirms the reviewed totals and sends just once", async () => {
  const shot = await scanDemo("ready"); const confirm = dialogs();
  await mount(screen()); await tab(1); api.mockImplementationOnce(shot).mockImplementationOnce(shot); await flush();
  expect(messages()).toMatch(/Project suggestions\s*· 5/);
  expect(messages().match(/FutureOS/g)).toHaveLength(1); expect(messages()).toContain("93 chats");
  expect(has("council-suggestion-4")).toBe(true); expect(has("council-suggestion-5")).toBe(false);
  await press("New · FutureOS · 93 chats"); await input("Project name", "  Journal  ");
  await press("FutureOS · Work notes 93"); await press("New · Weekend recipes · 3 chats");
  await press("Weekend recipes · Work notes 1"); expect(action("Add all").props.disabled).toBe(true);
  await press("Add all"); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press("Weekend recipes · Work notes 1"); await input("Project name", "journal");
  expect(action("Add all").props.disabled).toBe(true);
  await input("Project name", "Recipes"); await press("Add all"); expect(mutations()).toEqual([]);
  await input("Project name", "Menus"); await confirm("5 projects · 116 chats"); expect(mutations()).toEqual([]);
  await press("New · Journal · 92 chats"); expect(field("Project name").props.value).toBe("  Journal  ");
  await press("Add all"); await confirm("5 projects · 116 chats"); await confirm();
  expect(mutations()).toHaveLength(1);
  const write = mutations()[0]!;
  if (write.op !== "addSuggestedProjects") throw Error(write.op);
  expect(write).toMatchObject({ generation: "sample", scopeId: "shot", requestId: expect.any(String) });
  expect(write.groups.map(g => g.name)).toEqual(["Journal", "City walks", "Reading notes", "Spring exhibition", "Menus"]);
  expect(write.groups[0]!.sessions).toEqual(Array.from({ length: 92 }, (_, i) => ({ id: `FutureOS-${i + 1}`, stamp: `sample-FutureOS-${i + 1}` })));
});

test("one large project also uses one atomic mutation, including the final page", async () => {
  setLanguage("zh"); const shot = await scanDemo("ready", true); const confirm = dialogs();
  await mount(screen()); await tab(1); api.mockImplementationOnce(shot).mockImplementationOnce(shot); await flush();
  expect(messages()).toMatch(/项目建议\s*· 5/); expect(messages()).not.toMatch(/Flash|DeepSeek|模型|抽样|排除|上一页|下一页/);
  await press("全部添加"); expect(jest.mocked(AppAlert.alert).mock.calls.at(-1)![1]).toContain("5 个项目，共 117 段会话");
  await press("新建 · FutureOS · 93 段会话"); await press("创建项目"); await confirm("FutureOS · 93 段会话");
  expect(mutations()).toEqual([{ op: "addSuggestedProjects", scopeId: "shot", requestId: expect.any(String), generation: "sample",
    groups: [{ name: "FutureOS", sessions: Array.from({ length: 93 }, (_, i) => ({ id: `FutureOS-${i + 1}`, stamp: `sample-FutureOS-${i + 1}` })) }] }]);
});

test("a reviewed single-chat workspace can be added under the usual three-chat policy", async () => {
  response.discovery = scan("ready", { count: 1, pages: 1, minNewSessions: 3,
    groups: [{ name: "Cedar", sessions: [group("Cedar").sessions[0]!], generation: "g1", minNewSessions: 1 }] });
  response.addSuggestedProjects = true;
  await mount(screen()); await tab(1); await flush();
  expect(action("Add all").props.disabled).toBe(false);
});

const batch = () => scan("ready", { count: 2, minNewSessions: 3, groups: [
  { name: "Book", sessions: [...group("Book").sessions, group("Cover").sessions[0]!, group("Pages").sessions[0]!], generation: "g1" },
  { ...group("Spring"), generation: "g1", projectId: "atlas", projectRevision: 1 },
] });

test("removing a merged suggestion confirms the full original row, never its edited name or a project, then repolls", async () => {
  const shot = await scanDemo("ready"); const confirm = dialogs();
  await mount(screen()); await tab(1); api.mockImplementationOnce(shot).mockImplementationOnce(shot); await flush();
  expect(has("council-dismiss-suggestion-0")).toBe(true);
  await press("New · FutureOS · 93 chats"); expect(messages()).not.toContain("Mobile experience · Remote connections");
  await input("Project name", "Renamed"); await press("FutureOS · Work notes 93");
  await press("New · Renamed · 92 chats");
  expect(field("Project name")).toBeUndefined();
  await press("Remove suggestion: Renamed"); expect(mutations()).toEqual([]);
  expect(jest.mocked(AppAlert.alert).mock.calls.at(-1)![1]).toContain("Existing projects and conversations will be kept");
  setResponse({ ...response, discovery: scan("ready", { generation: "remaining" }) });
  await confirm("FutureOS (93 chats)"); await confirm(); await flush();
  expect(mutations()).toEqual([{ op: "dismissSuggestion", generation: "sample", name: "FutureOS", scopeId: "shot", requestId: expect.any(String) }]);
  expect(requests().at(-1)).toMatchObject({ action: "poll", generation: "remaining" });
  expect(has("council-discovery-empty")).toBe(true); expect(messages()).toContain("Trail journal");
});

test("dismissal requires a current versioned row and a fresh confirmation; a lost reply also locks adds", async () => {
  const confirm = dialogs(); response.discovery = batch(); response.addSuggestedProjects = true;
  await mount(screen()); await tab(1); await flush(); await press("New · Book · 3 chats");
  expect(has("council-dismiss-suggestion-0")).toBe(false);
  response.canDismissSuggestions = true; await more("refresh"); await flush();
  await press("Remove suggestion: Trail journal");
  await press("New · Book · 3 chats"); await confirm(); expect(mutations()).toEqual([]);
  await press("Remove suggestion: Book"); await more("refresh"); await flush(); await confirm(); expect(mutations()).toEqual([]);
  await press("Remove suggestion: Trail journal");
  api.mockRejectedValueOnce(new Error("timeout")); await confirm("Spring (2 chats)");
  expect(mutations()).toEqual([expect.objectContaining({ op: "dismissSuggestion", name: "Spring", generation: "g1" })]);
  await press("Check"); await flush(); await press("Add to Trail journal · 1 chat");
  expect(tree.root.findByProps({ accessibilityLabel: "Remove suggestion: Trail journal" }).props.disabled).toBe(true);
  for (const label of ["Add to Trail journal", "Add all"]) expect(action(label).props.disabled).toBe(true);
  await tick(20_001); expect(mutations()).toHaveLength(1);
});

test("only a detachable project can be removed with sessions, with a revision-bound warning and saved receipt", async () => {
  const confirm = dialogs(); response.discovery = batch();
  await mount(screen()); await tab(1); await flush(); await openCard("Trail journal"); await press("Project settings");
  expect(action("Delete project")).toBeUndefined(); expect(action("Remove empty project").props.disabled).toBe(true);
  const project = response.projects[0]!;
  setResponse({ ...response, projects: [{ ...project, detachable: true }] }); await more("refresh");
  expect(action("Delete project").props.disabled).toBe(false);
  await press("Delete project"); expect(mutations()).toEqual([]);
  const detail = jest.mocked(AppAlert.alert).mock.calls.at(-1)![1];
  expect(detail).toContain("grouping and project memory"); expect(detail).toContain("Conversations and files will be kept");
  setResponse({ ...response, projects: [{ ...project, revision: 2, detachable: true }] }); await more("refresh");
  await confirm(); expect(mutations()).toEqual([]);
  await press("Delete project"); setResponse({ ...response, projects: [], discovery: scan("ready") });
  await confirm("Trail journal"); await confirm(); await flush();
  expect(mutations()).toEqual([{ op: "removeFiledProject", projectId: "atlas", revision: 2, scopeId: "shot", requestId: expect.any(String) }]);
  expect(has("council-project")).toBe(false); expect(has("council-discovery-empty")).toBe(true);
  expect(requests().map(r => r.action)).toEqual(["poll", "poll"]);
});

test("Add all respects existing targets, omits read-only sessions and shares the single-add receipt lock after a timeout", async () => {
  const confirm = dialogs(); response.discovery = batch(); response.addSuggestedProjects = true;
  await mount(screen()); await tab(1); await flush(); await press("Add all");
  api.mockRejectedValueOnce(new Error("timeout")); await confirm("2 projects · 4 chats");
  expect(mutations()).toEqual([{ op: "addSuggestedProjects", generation: "g1", requestId: expect.any(String), scopeId: "shot", groups: [
    { name: "Book", sessions: [{ id: "Book", stamp: "s-Book" }, { id: "Cover", stamp: "s-Cover" }, { id: "Pages", stamp: "s-Pages" }] },
    { name: "Trail journal", projectId: "atlas", projectRevision: 1, sessions: [{ id: "Spring", stamp: "s-Spring" }] },
  ] }]);
  await press("Check"); await flush(); expect(action("Add all").props.disabled).toBe(true);
  await press("New · Book · 3 chats"); expect(action("Create project").props.disabled).toBe(true);
  await tick(20_001); await confirm(); expect(mutations()).toHaveLength(1);
});

test("Add all needs capability and versioned groups and stops on stale or paused results", async () => {
  response.discovery = batch(); await mount(screen()); await tab(1); await flush(); expect(action("Add all")).toBeUndefined();
  response.addSuggestedProjects = true; response.discovery.groups[0]!.generation = undefined;
  await more("refresh"); await flush(); expect(action("Add all")).toBeUndefined();
  response.discovery = { ...batch(), stale: 1 }; await more("refresh"); await flush(); expect(action("Add all").props.disabled).toBe(true);
  response.discovery = batch(); response.projects[0]!.paused = true;
  await more("refresh"); await flush(); expect(action("Add all").props.disabled).toBe(true);
  await press("Add all"); expect(mutations()).toEqual([]);
});

test("a bulk confirmation expires on refresh or after the snapshot window", async () => {
  const confirm = dialogs(); response.discovery = batch(); response.addSuggestedProjects = true;
  await mount(screen()); await tab(1); await flush(); await press("Add all");
  await more("refresh"); await flush(); await confirm(); expect(mutations()).toEqual([]);
  await press("New · Book · 3 chats"); await press("Notes for Cover"); expect(action("Add all").props.disabled).toBe(true);
  await press("Notes for Cover"); await press("Add all"); await tick(60_001);
  expect(action("Add all").props.disabled).toBe(true); await confirm(); expect(mutations()).toEqual([]);
});

test("a failed page after a paid start retries the acknowledged generation with a poll only", async () => {
  await scanDemo("1"); await mount(screen());
  next({ ...batch(), pages: 2 }); api.mockRejectedValueOnce(new Error("timeout")); await press("Start scan"); await tick(5000);
  expect(action("Add all")).toBeUndefined(); expect(has("council-suggestion-0")).toBe(false);
  next(batch()); await press("Retry"); expect(action("Add all")).toBeDefined();
  expect(requests()).toEqual([paidStart, ...[1, 0].map(page => ({ op: "discoverProjects", action: "poll", scopeId: "shot", generation: "g1", page }))]);
});

test.each(["scope", "generation", "tab"])("a changed %s during a later page cannot disclose or submit partial results", async change => {
  response.discovery = batch(); response.addSuggestedProjects = true; await mount(screen()); await tab(1);
  next({ ...batch(), pages: 3 }); const part = pending(); await flush();
  if (change === "tab") await tab(0);
  await act(async () => part.resolve({ ...response, scopeId: change === "scope" ? "other" : "shot",
    discovery: { ...batch(), generation: change === "generation" ? "g2" : "g1", page: 1, pages: 3 } }));
  await tick(5000); expect(requests().map(r => r.page)).toEqual([0, 1]);
  expect(has("council-suggestion-0")).toBe(false); expect(action("Add all")).toBeUndefined();
});

test("revoking Decider invalidates a pending paid approval; subsequent local rescans have no grant", async () => {
  await scanDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await flush();
  await press("Rescan");
  setResponse({ ...response, decider: { enabled: false, revision: 13 }, discovery: scan("ready") });
  await more("refresh"); await confirm(); await flush();
  expect(requests().every(r => r.action === "poll")).toBe(true);
  expect(messages()).not.toMatch(diagnostics);
  await press("Rescan");
  expect(requests().at(-1)).toEqual({ op: "discoverProjects", scopeId: "shot", action: "restart", generation: "g1", page: 0 });
});

test.each(["COUNCIL_PERMISSION", "COUNCIL_STALE", "timeout"])("%s after a paid start rechecks authority without silently retrying", async code => {
  await scanDemo("1"); await mount(screen()); const oldStart = action("Start scan").props.onPress;
  api.mockRejectedValueOnce(new Error(code));
  setResponse({ ...response, decider: { enabled: true, revision: 13 } });
  await press("Start scan"); await tick(5000);
  expect(api.mock.calls.at(-1)![1].op).toBe("snapshot"); expect(requests()).toEqual([paidStart]);
  expect(messages()).toContain("Charges may apply"); expect(action("Retry")).toBeUndefined();
  await act(async () => oldStart()); expect(requests()).toEqual([paidStart]);
  next(scan("error")); await press("Start scan");
  expect(requests()[1]).toEqual({ ...paidStart, discoveryRevision: 13 });
  expect(messages()).toContain("Charges may apply"); expect(action("Retry")).toBeUndefined();
  next(scan("ready")); await press("Rescan");
  expect(requests()[2]).toEqual({ ...paidStart, action: "restart", generation: "g1", discoveryRevision: 13 });
});

test("a lost paid reply reconciles a running scan with an unpaid poll, never a second start", async () => {
  await scanDemo("1"); await mount(screen());
  api.mockRejectedValueOnce(new Error("timeout"));
  setResponse({ ...response, discovery: scan("running") });
  await press("Start scan"); await tick(5000);
  expect(requests()).toEqual([paidStart]); expect(action("Start scan")).toBeUndefined();
  next(scan("ready", { method: "flash" })); await press("Retry");
  expect(requests()).toEqual([paidStart, { op: "discoverProjects", scopeId: "shot", action: "poll", page: 0, generation: "g1" }]);
});

test("revoked access cancels an open paid confirmation even if the dialog resolves late", async () => {
  await scanDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await flush();
  await press("Rescan"); mockRemote.phase = "revoked"; await update(); await confirm(); await flush();
  expect(requests().map(r => r.action)).toEqual(["poll", "poll"]);
});

test("an older host’s vendor-specific capability does not authorize a default-provider scan", async () => {
  await scanDemo("1"); delete response.defaultDiscovery; Object.assign(response, { flashDiscovery: true });
  await mount(screen()); expect(requests()).toEqual([]); expect(messages()).not.toMatch(diagnostics);
  expect(messages()).toContain("Charges may apply"); expect(messages()).not.toContain("default model");
  next(scan("running")); await press("Start scan");
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0 }]);
});

test("a names-only host neither advertises nor receives history permission", async () => {
  await scanDemo("1"); delete response.projectHistoryDiscovery;
  await mount(screen()); expect(messages()).toContain("existing project names");
  expect(messages()).not.toContain("two conversations per project");
  next(scan("running")); await press("Start scan");
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0, discoveryRevision: 12, includeProjectNames: true }]);
});

test("the default-provider capability alone still starts locally when Decider is off", async () => {
  await scanDemo("1"); response.decider!.enabled = false; await mount(screen());
  next(scan("running")); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", page: 0, generation: "" }]);
  expect(messages()).not.toMatch(diagnostics); expect(messages()).not.toContain("Charges may apply");
});

test("Chinese first-use disclosure allows skipping without a paid call", async () => {
  setLanguage("zh"); await scanDemo("1", true); await mount(screen());
  expect(messages()).toContain("将向默认模型的服务商发送待整理会话摘要、已有项目名称，以及每个项目最多两段会话的标题和需求摘录。可能含私密内容，使用模型可能产生费用。只更新建议。");
  expect(messages()).not.toMatch(/DeepSeek|Flash|Decider|采样|排除|消息摘录/);
  expect(action("开始整理")).toBeDefined();
  next(scan("skipped")); await press("跳过"); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "skip", generation: "", page: 0 }]);
});

test("a default-provider host keeps targeted find and its retry scoped; only global Rescan uses the grant", async () => {
  await scanDemo("ready"); const confirm = dialogs(); await mount(screen()); await tab(1); await openCard("Trail journal");
  await press("Find related conversations");
  expect(jest.mocked(AppAlert.alert).mock.calls.at(-1)![1]).not.toContain("Flash");
  next(scan("error", { targetId: "atlas" })); await confirm("Charges may apply"); await flush();
  next(scan("ready", { targetId: "atlas" })); await press("Retry");
  const scoped = { op: "discoverProjects", scopeId: "shot", action: "restart", projectId: "atlas", projectRevision: 1, page: 0 };
  expect(requests()).toEqual([{ ...scoped, generation: "sample" }, { ...scoped, generation: "g1" }]);
  await press("Rescan"); next(scan("ready")); await confirm("Charges may apply");
  expect(requests()[2]).toEqual({ ...paidStart, action: "restart", generation: "g1" });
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
  expect(messages()).not.toMatch(diagnostics);
  expect(has("council-tour")).toBe(false);
  expect(messages()).not.toContain("Trail journal");
  next(scan("running")); await flush();
  expect(requests()).toEqual([{ op: "discoverProjects", scopeId: "shot", action: "start", generation: "", page: 0 }]);
  expect(messages()).not.toMatch(diagnostics);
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

test("ready visits start on Today; suggestions wait for every page and import only stamped IDs", async () => {
  const confirm = dialogs();
  response.discovery = scan("ready", { count: 6, pages: 2 });
  await mount(screen()); await tick(); expect(requests()).toEqual([]);
  await tab(1); next({ ...ready, pages: 2, count: 6 }); const load = pending(); await flush();
  expect(requests()[0]).toMatchObject({ action: "poll", generation: "g1", page: 0 });
  expect(requests()[1]).toMatchObject({ action: "poll", page: 1 });
  expect(messages()).not.toContain("Iris");
  await act(async () => load.resolve({ ...response, discovery: { ...ready, pages: 2, count: 6, page: 1, stale: 1, groups: [group("Violet")] } }));
  expect(messages()).toContain("Rescan to update");
  expect(messages()).toContain("Violet"); expect(messages()).toContain("Iris");
  expect(action("Next")).toBeUndefined(); expect(action("Previous")).toBeUndefined(); expect(action("Add all")).toBeUndefined();
  await press("New · Iris · 2 chats"); expect(field("Project name").props.value).toBe("Iris");
  expect(messages()).toContain("Read only");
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

test("empty results show no diagnostic counts, method or eligibility rules", async () => {
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  next(scan("ready", { minNewSessions: 3, processed: 20, eligible: 2, partial: 7, failed: 0, method: "defaultModel" })); await flush();
  expect(messages()).not.toMatch(diagnostics); expect(messages()).not.toContain("at least 3");
  expect(has("council-discovery-read-failure")).toBe(false); expect(messages()).toContain("No new projects found");
});

test("unreadable conversations warrant a retry, but stale suggestions are not an empty search", async () => {
  response.discovery = scan("ready"); await mount(screen()); await tab(1);
  next(scan("ready", { failed: 2, stale: 1, minNewSessions: 3 })); await flush();
  expect(has("council-discovery-read-failure")).toBe(true);
  expect(messages()).not.toMatch(diagnostics); expect(messages()).toContain("Some conversations couldn’t be read");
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
  expect(action("Create project").props.disabled).toBe(false);
  await press("Notes for Map"); expect(action("Create project").props.disabled).toBe(true); expect(messages()).toContain("at least 3");
  await press("Create project"); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press("Notes for Map"); await press("Create project"); expect(mutations()).toEqual([]);
  await confirm("Studio\nIris\n• Notes for Iris\n• Notes for Ink\n• Notes for Map");
  expect(mutations()).toEqual([expect.objectContaining({ op: "createFromSessions", sessions: [
    { id: "Iris", stamp: "s-Iris" }, { id: "Ink", stamp: "s-Ink" }, { id: "Map", stamp: "s-Map" },
  ] })]);
});

test("an existing project gets a named, non-editable addition with exact scope", async () => {
  const confirm = dialogs();
  const shot = councilShotRequest(false, "?councilDiscovery=1");
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  await mount(screen()); await tab(1);
  api.mockResolvedValueOnce(await shot("mac", { op: "discoverProjects", action: "poll", generation: "sample", scopeId: "shot" }));
  await flush();
  await press("Add to Trail journal · 1 chat");
  expect(messages()).toContain("Spring paper stock");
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
  next(scan("error")); await press("Retry"); expect(messages()).toContain("Scan incomplete");
  next(ready); await press("Rescan");
  expect(requests().map(r => r.action)).toEqual(["start", "start", "poll", "poll", "restart"]);
  await press("New · Linen · 2 chats"); expect(messages()).toContain("Notes for Linen");
});

test("an offline scan lets the user read Today; no timer or late poll can force navigation", async () => {
  response.discovery = scan("running"); await mount(screen());
  const poll = pending(); await tick();
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  await update(); await flush(); await press("Open To-dos");
  await act(async () => poll.resolve({ ...response, discovery: ready })); await tick(3000);
  expect(messages()).not.toContain("Iris"); expect(messages()).not.toContain("Notes for Iris"); expect(requests()).toHaveLength(1);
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
  expect(field("Project name")).toBeUndefined(); expect(messages()).not.toContain("Iris");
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
