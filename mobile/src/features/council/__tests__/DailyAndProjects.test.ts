import { act } from "react-test-renderer";
import { AppState, ScrollView, StyleSheet } from "react-native";
import { AppAlert } from "../../../components/appAlerts";
import { action, api, dialogs, field, flush, input, messages, more, mount, mutations, openCard, pick, press, props, response, screen, setLanguage, setResponse, tab, tree } from "./harness";
import { Action } from "../ui";

const original = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
beforeEach(() => Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" }));
afterEach(() => Object.defineProperty(AppState, "currentState", original));

function checkPressFeedback(label: string) {
  const button = tree.root.findAll(n => n.props.accessibilityLabel === label && typeof n.props.style === "function")[0]!;
  expect(StyleSheet.flatten(button.props.style({ pressed: true })).opacity).toBeLessThan(1);
}
const project = async () => { await mount(screen()); await tab(1); await openCard("Trail journal"); await flush(); };
const lastRead = () => api.mock.calls.filter(([, r]) => r.op === "snapshot").at(-1)?.[1];
const pages = () => { response.moreHistory = true; response.historyPage = 0; };
const advance = async () => {
  setResponse({ ...response, moreHistory: false, historyPage: 1, sessions: [{ ...response.sessions[1]!, id: "unloaded-id", status: "idle", title: "Older conversation" }] });
  await press("Next page"); await flush();
};

test("the daily strip separates snoozed briefs from both active kinds and excludes deliveries and accepted work", async () => {
  const cover = response.sessions[0]!;
  response.sessions.push(...["urgent", "later", "invite"].map(id => ({ ...cover, id, question: { ...cover.question!, id, title: `Task ${id}` } })));
  response.projects[0]!.sessionIds.push("invite");
  response.attention = [{ sessionId: "cover", questionId: "cover-1", untilMs: Date.now() + 9999 }, { sessionId: "later", questionId: "later", untilMs: Date.now() + 9999 }];
  response.entries.push({ ...response.entries[0]!, id: "sent", status: "accepted" });
  await mount(screen());
  expect(tree.root.findAllByType(ScrollView).find(x => x.props.testID === "council-counts")!.props.horizontal).toBe(true);
  for (const name of ["1 to decide ›", "1 invitation ›", "Snoozed 2 ›"]) expect(action(name)).toBeDefined();
  expect(action("1 result ›")).toBeUndefined();
  expect(messages()).toContain("Today’s to-dos · 2");
  await press("1 to decide ›"); expect(messages()).toContain("Task urgent"); expect(messages()).not.toContain("Task later");
  await press("Invitations"); expect(messages()).toContain("Task invite"); expect(messages()).not.toContain("Which cover");
  await press("Snoozed"); expect(messages()).toContain("Task later"); expect(messages()).toContain("Which cover"); expect(messages()).not.toContain("Task invite");
});

test("only sent auto-replies link to their original member conversation, never to a moved source or a receipt", async () => {
  const item = { id: "a", questionId: "style", title: "Layout", status: "sent" as const, projectId: "atlas", sessionId: "press", label: "Short", updatedAtMs: Date.now(), model: "reviewer" };
  response.briefReviews = [item, { ...item, id: "b", execute: true, sessionId: "detached", title: "Order" },
    ...(["answered", "queued", "unknown", "failed"] as const).map(status => ({ ...item, status, id: status, title: `Other ${status}` }))];
  response.sessions.push({ ...response.sessions[1]!, id: "detached" });
  await mount(screen()); expect(messages()).toContain("2 recent auto-replies"); expect(messages()).toContain("not proof of completion");
  expect(messages()).not.toContain("Layout · Short");
  await press("Show all"); checkPressFeedback("Source · Layout · Short"); expect(messages()).not.toContain("Other ");
  await press("Source unavailable · Order · Short"); expect(props.onOpenSession).not.toHaveBeenCalled();
  await press("Less"); await press("Show all"); await press("Source · Layout · Short"); expect(props.onOpenSession).toHaveBeenCalledWith("press");
  await press("Back to Council"); expect(messages()).toContain("Daily briefing"); expect(mutations()).toEqual([]);
});

test("a sent reply on an otherwise empty day is real activity, and long history remains reachable", async () => {
  response.entries = []; response.duties = [];
  response.sessions = Array.from({ length: 32 }, (_, n) => ({ ...response.sessions[1]!, id: `history-${n}`, title: `Archive item ${n}`, status: "idle" as const }));
  response.briefReviews = [{ id: "sent", status: "sent", projectId: "atlas", sessionId: "history-1", questionId: "length", title: "Format", updatedAtMs: Date.now(), model: "reviewer" }];
  await mount(screen()); expect(action("Hide examples")).toBeUndefined(); expect(messages()).toContain("1 recent auto-reply");
  pages(); await more("refresh"); await press("All to-dos"); await press("History"); expect(messages()).not.toContain("Archive item 31");
  await press("More conversations"); expect(messages()).toContain("Archive item 31");
});

test("All history navigates in both directions, preserves the filter and returns Today to page one", async () => {
  pages(); await mount(screen()); await press("All to-dos"); await press("History"); expect(messages()).toContain("Partial history");
  await press("Previous page"); expect(api).toHaveBeenCalledTimes(2);
  const search = "Search items or projects";
  await input(search, "older"); await advance();
  expect(lastRead()).toEqual({ op: "snapshot", scopeId: "shot", historyPage: 1 });
  expect(field(search).props.value).toBe("older"); expect(messages()).toContain("Older conversation");
  expect(action("Next page").props.disabled).toBe(true); await press("Next page"); expect(api).toHaveBeenCalledTimes(3);
  pages(); await press("Previous page"); await flush(); expect(lastRead()).not.toHaveProperty("historyPage");
  await advance(); pages(); await press("Today"); await flush(); expect(lastRead()).not.toHaveProperty("historyPage");
  expect(mutations()).toEqual([]);
});

test("Projects lists existing names first, sorts locally and keeps loose sessions behind a disclosure", async () => {
  const atlas = response.projects[0]!;
  response.projects.push({ ...atlas, name: "Alpine", id: "a", sessionIds: [] }, { ...atlas, name: "Library", id: "b", sessionIds: ["old", "off-page", "archive"] });
  response.sessions.push({ ...response.sessions[1]!, id: "guest", title: "Loose draft" });
  await mount(screen()); await tab(1);
  const names = () => messages().match(/Alpine|Trail journal|Library/g);
  expect(names()).toEqual(["Library", "Trail journal", "Alpine"]);
  expect(tree.root.findByProps({ testID: "council-sort" }).props.accessibilityValue.text).toBe("Most chats");
  expect(messages()).not.toContain(atlas.goal); expect(messages()).not.toContain("Loose draft");
  const calls = api.mock.calls.length;
  await pick("Sort projects", "recent"); expect(names()).toEqual(["Trail journal", "Alpine", "Library"]);
  expect(tree.root.findByProps({ testID: "council-sort" }).props.accessibilityValue.text).toBe("Recent");
  await pick("Sort projects", "name"); expect(names()).toEqual(["Alpine", "Library", "Trail journal"]);
  await pick("Sort projects", "size"); expect(names()).toEqual(["Library", "Trail journal", "Alpine"]);
  expect(messages()).toContain("3 chats"); expect(tree.root.findByProps({ testID: "council-sort" }).props.accessibilityValue.text).toBe("Most chats");
  await press("Unassigned conversations · 1"); expect(messages()).toContain("Loose draft");
  expect(api).toHaveBeenCalledTimes(calls); expect(response.projects.map(p => p.id)).toEqual(["atlas", "a", "b"]);
  await openCard("Library"); expect(messages()).toContain("Library"); expect(mutations()).toEqual([]);
});

test("project history stays focused across child routes, with no phantom member buttons and no loss of draft", async () => {
  pages(); response.projects[0]!.sessionIds.push("unloaded-id"); await project();
  expect(lastRead()).toMatchObject({ op: "snapshot", projectId: "atlas" });
  expect(messages()).toContain("2 of 3 conversations loaded"); expect(messages()).not.toContain("unloaded-id");
  await press("Brief and scope"); await press("Edit"); await input("Goal", "keep my edit"); await advance();
  expect(lastRead()).toMatchObject({ projectId: "atlas", historyPage: 1 });
  expect(action("Older conversation")).toBeDefined(); expect(action("cover")).toBeUndefined(); expect(action("press")).toBeUndefined();
  await press("Older conversation"); await flush(); await press("Back"); await flush();
  expect(messages()).toContain("Page 2"); expect(field("Goal").props.value).toBe("keep my edit");
  expect(lastRead()).toMatchObject({ projectId: "atlas", historyPage: 1 }); expect(mutations()).toEqual([]);
});

test("portrait sources are actual project work, not inferred from a matching name in another project", async () => {
  pages(); const entry = response.entries[0]!;
  response.entries.push({ ...entry, projectId: "other", id: "wrong", title: "Other project" });
  response.projects[0]!.portrait = { workCount: 7, delivered: 2,
    recent: [entry, { id: "wrong", title: "Other project" }, { id: "not-here", title: "Unloaded idea" }] };
  Object.assign(response.projects[0]!.portrait, { focus: ["Design", "Paper"] });
  await project(); expect(messages()).not.toContain("Design  ·  Paper"); expect(messages()).toContain("Work 7 · Delivered 2");
  expect(messages()).toContain("Source not loaded"); expect(messages()).not.toContain("not-here");
  expect(tree.root.findAllByProps({ accessibilityLabel: "Source · Other project" })).toHaveLength(0);
  checkPressFeedback("Source · Spring page proofs");
  await press("Source · Spring page proofs"); expect(action("View project")).toBeDefined(); await press("Back");
  expect(messages()).toContain("Unloaded idea"); expect(mutations()).toEqual([]);
});

test("protected filing only offers visible idle non-members and requires a live, one-shot, informed confirmation", async () => {
  const confirm = dialogs(); pages();
  response.sessions.push({ ...response.sessions[1]!, id: "guest", status: "idle", title: "New notes" }, { ...response.sessions[1]!, id: "busy", title: "Busy" });
  response.filingSuggestions = ["guest", "busy", "absent", "press"].map(sessionId => ({ sessionId, projectId: "atlas", stamp: "ticket" }));
  await project();
  expect(tree.root.findAllByType(Action).filter(row => row.props.label === "Review addition")).toHaveLength(1);
  expect(action("Busy")).toBeUndefined(); expect(messages()).not.toContain("absent"); expect(mutations()).toEqual([]);
  await press("Review addition"); await press("New notes"); await press("Back"); await confirm(); expect(mutations()).toEqual([]);
  await press("Review addition"); await more("refresh"); await confirm(); expect(mutations()).toEqual([]);
  await press("Review addition"); expect(jest.mocked(AppAlert.alert).mock.calls.at(-1)![1]).toContain("shareable project memory");
  await confirm("New notes → Trail journal"); await confirm();
  expect(mutations()).toEqual([{ op: "confirmFiling", requestId: expect.any(String), scopeId: "shot", projectId: "atlas", sessionId: "guest", stamp: "ticket" }]);
});

test("a complete host can expose a vanished membership for explicit removal, never for reassignment", async () => {
  const confirm = dialogs(); response.moreHistory = false; response.historyPage = 0;
  response.projects[0]!.sessionIds.push("vanished-id");
  response.sessions.push({ ...response.sessions[1]!, id: "no-stamp", status: "idle" });
  response.filingSuggestions = [{ sessionId: "not-loaded", projectId: "atlas", stamp: "unloaded-ticket" },
    { sessionId: "no-stamp", projectId: "atlas", stamp: "" }];
  await project(); expect(messages()).not.toContain("vanished-id"); expect(action("Review addition")).toBeUndefined();
  await pick("Assign a conversation · Choose", "not-loaded"); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press("Unavailable conversation 3"); expect(messages()).not.toContain("vanished-id");
  await pick("Project membership · Trail journal", ""); expect(mutations()).toEqual([]); await confirm();
  expect(mutations()).toEqual([expect.objectContaining({ op: "assign", sessionId: "vanished-id", projectId: null, previousProjectId: "atlas" })]);
});

test("a project-focused snapshot can still start a confirmed scoped search after closing detail", async () => {
  pages(); const confirm = dialogs();
  response.decider = { revision: 1, enabled: false };
  response.discovery = { state: "skipped", generation: "prior", total: 0, processed: 0, messages: 0, failed: 0, partial: 0, excluded: 0, page: 0, pages: 0, count: 0, stale: 0, groups: [] };
  await project(); await press("Find related conversations");
  api.mockResolvedValueOnce({ ...response, discovery: { ...response.discovery, generation: "scoped", targetId: "atlas", state: "running" } });
  await confirm(); await flush(); await flush();
  expect(api.mock.calls.at(-1)).toEqual(["mac", expect.objectContaining({ op: "discoverProjects", action: "restart", projectId: "atlas", projectRevision: 1 })]);
  expect(tree.root.findAllByProps({ testID: "council-generating" }).length).toBeGreaterThan(0);
  response.discovery = { ...response.discovery!, generation: "scoped", targetId: "atlas", state: "ready" };
  await act(async () => { jest.advanceTimersByTime(1000); }); await flush();
  expect(lastRead()?.op).toBe("snapshot"); expect(lastRead()).toMatchObject({ projectId: undefined });
});

test("a member disappearing before the next page loads cannot be silently moved or detached", async () => {
  pages(); await project(); await press("Print proof");
  setResponse({ ...response, sessions: [] }); await more("refresh");
  expect(messages()).toContain("Conversation not loaded"); expect(action("Open conversation")).toBeUndefined();
  expect(mutations()).toEqual([]);
});

test("partial older hosts keep unloaded ids out of project detail; Chinese copy remains usable without a portrait", async () => {
  response.partial = true; response.projects[0]!.sessionIds.push("off-page-id"); setLanguage("zh-CN");
  await project(); expect(messages()).toContain("已载入 2 / 3 段会话"); expect(messages()).not.toContain("off-page-id");
  expect(action("下一页")).toBeUndefined(); expect(messages()).not.toContain("项目概览");
});
