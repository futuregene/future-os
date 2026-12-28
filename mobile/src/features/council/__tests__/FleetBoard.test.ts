import { action, api, messages, mount, press, setLanguage, tree } from "./harness";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { AppState, ScrollView, StyleSheet, Text, View } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import type { CouncilBriefReview, CouncilSession } from "@future-os/remote-protocol";
import { councilScene } from "../../../../shot/mock/council";
import { FleetBoard, fleetTipsKey } from "../FleetBoard";
import { readerKey } from "../reader";
import { Card } from "../ui";
import { StatusCard } from "../StatusCard";
import * as theme from "../../../theme/ThemeContext";
import { darkTheme, lightTheme } from "../../../theme/theme";
import type { Feed } from "../fleet";
import type { Tab } from "../routes";

const open = jest.fn(), browse = jest.fn(), review = jest.fn();
const board = (feeds: Feed[], tab: Tab = "today", covered = false) => createElement(FleetBoard, { feeds, tab, covered, open, browse, review, unavailable: false });
const update = async (...args: Parameters<typeof board>) => { await act(async () => tree.update(board(...args))); };
function feed(name: string, pairId = "pair"): Feed {
  const data = councilScene(false);
  data.sessions[0]!.briefKey = "opaque";
  data.briefKeys = ["opaque", "not-loaded"];
  return { name, desktopId: name, pairId, scopeId: data.scopeId, reader: readerKey(name, pairId, data.scopeId), data, synced: Date.now() };
}
function question(f: Feed, id: string): CouncilSession {
  const src = f.data.sessions[0]!;
  const session = { ...src, id, briefKey: id, question: { ...src.question!, title: id, id, kind: "decision" as const } };
  f.data.sessions.push(session);
  f.data.briefKeys!.push(id);
  f.data.projects[0]!.sessionIds.push(id);
  return session;
}
const auto: CouncilBriefReview = { projectId: "atlas", sessionId: "auto", questionId: "auto", updatedAtMs: 100, id: "review", title: "Automatic", status: "queued", model: "model" };
const titles = () => tree.root.findAllByType(Card).map(c => c.props.label);
const original = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const foreground = (active: boolean) => Object.defineProperty(AppState, "currentState", { configurable: true, value: active ? "active" : "background" });
beforeEach(async () => {
  foreground(true); open.mockClear(); review.mockClear(); browse.mockClear();
  await AsyncStorage.setItem(fleetTipsKey, "1");
});
afterEach(() => { Object.defineProperty(AppState, "currentState", original); expect(api).not.toHaveBeenCalled(); });

test("deadline order crosses hosts but exact tickets, auto-replies, invitations, snoozes and approvals stay separate", async () => {
  const studio = feed("Studio"), lab = feed("Lab");
  const first = studio.data.sessions[0]!;
  first.question!.title = "Urgent invitation";
  first.question!.context = ""; first.question!.background = "Before the press closes";
  lab.data.sessions[0]!.question!.title = "Second invitation";
  const choice = question(lab, "Choose paper");
  const queued = question(studio, "auto");
  const later = question(lab, "Later");
  lab.data.sessions[1]!.status = "approval";
  studio.data.attention = [{ sessionId: first.id, questionId: first.question!.id, untilMs: 0, dueMs: Date.now() + 500 }];
  lab.data.attention = [{ sessionId: "Later", questionId: "Later", untilMs: Date.now() + 1500 }];
  studio.data.briefReviews = [auto, { ...auto, status: "sent", label: "Pine", title: "First edition" }, { ...auto, status: "sent", updatedAtMs: 20, title: "Old edition" }];
  lab.data.briefReviews = [{ ...auto, projectId: "elsewhere", sessionId: choice.id, questionId: choice.id }, { ...auto, status: "answered" }];
  await mount(board([lab, studio]));
  expect(messages()).toContain("Before the press closes"); expect(messages()).not.toContain("Recent auto-replies");
  expect(messages()).not.toContain("First edition"); expect(messages()).not.toContain("Old edition");
  for (const label of ["Decisions", "Invitations", "Auto-reply pending", "Permissions", "Due", "Snoozed until", "Duties to check"]) expect(messages()).toContain(label);
  await press("Review →");
  const ticket = (feed: Feed, session: CouncilSession) => ({ feed, item: expect.objectContaining({ session, projectId: "atlas" }) });
  expect(review).toHaveBeenLastCalledWith([ticket(studio, first), ticket(lab, choice), ticket(lab, lab.data.sessions[0]!)]);
  expect(titles()).not.toContain("Studio · auto"); await press("Auto-reply pending · 1");
  await press("Studio · auto"); expect(review).toHaveBeenLastCalledWith([ticket(studio, queued)]);
  await press("Lab · Later"); expect(review).toHaveBeenLastCalledWith([ticket(lab, later)]);
  await press("Lab · Print proof"); expect(open).toHaveBeenLastCalledWith(lab, { page: "session", sessionId: "press" });
  await press("Studio · Preflight check"); expect(open).toHaveBeenLastCalledWith(studio, { page: "duty", dutyId: "watch" });
  await press("Lab · Spring page proofs"); expect(open).toHaveBeenLastCalledWith(lab, { page: "entry", entry: lab.data.entries[0] });
  await act(async () => { jest.advanceTimersByTime(1600); });
  expect(messages()).not.toContain("Snoozed"); await press("Review →");
  expect(review.mock.calls.at(-1)![0]).toHaveLength(4);
});

test("fleet project sorting is global but computes activity and sizes on the original device", async () => {
  const desk = feed("Desk"), lab = feed("Lab"), phone = feed("Phone");
  desk.data.projects[0]!.name = "Orchid"; lab.data.projects[0]!.name = "Aster";
  desk.data.projects[0]!.sessionIds.push("extra");
  phone.data.sessions[0]!.updatedAtMs += 90_000;
  await mount(board([desk, lab, phone], "projects"));
  expect(titles()).toEqual(["Phone · Trail journal", "Lab · Aster", "Desk · Orchid"]);
  await press("Name"); expect(titles()).toEqual(["Lab · Aster", "Desk · Orchid", "Phone · Trail journal"]);
  await press("Most chats"); expect(titles()[0]).toBe("Desk · Orchid");
  await press("Lab · Aster"); expect(open).toHaveBeenCalledWith(lab, { page: "project", projectId: "atlas" });
  await press("Recent"); expect(titles()[0]).toBe("Phone · Trail journal");
});

test("large project lists sort the entire set before paging, independently of unassigned conversations", async () => {
  const desk = feed("Desk");
  const project = desk.data.projects[0]!;
  for (let i = 0; i < 11; i++) {
    desk.data.projects.push({ ...project, name: `Archive ${i}`, id: `${i}`, sessionIds: [] });
    desk.data.sessions.push({ ...desk.data.sessions[1]!, title: `Loose ${i}`, id: `${i}` });
  }
  await mount(board([desk], "projects"));
  expect(titles()).toHaveLength(10); expect(titles()[0]).toBe("Desk · Trail journal");
  await press("Name"); expect(titles()).not.toContain("Desk · Trail journal");
  await press("Show more · Projects"); expect(titles()).toHaveLength(12);
  expect(titles().at(-1)).toBe("Desk · Trail journal");
  await press("Unassigned conversations · 11"); expect(titles()).toHaveLength(16);
  await press("Show more · Unassigned conversations"); expect(titles()).toHaveLength(23);
  await press("Desk · Loose 10"); expect(open).toHaveBeenCalledWith(desk, { page: "session", sessionId: "10" });
});

test("identical project names and ids remain separate; counts and navigation come only from the original machine", async () => {
  const a = feed("Desk"), b = feed("Laptop");
  const project = b.data.projects[0]!;
  project.paused = true; project.goal = ""; project.description = "Description";
  project.portrait = { recent: [], focus: [], delivered: 9, workCount: 12 };
  b.data.duties[0]!.state = "ended"; b.data.moreHistory = true;
  b.data.sessions.push({ ...b.data.sessions[0]!, id: "unfiled", title: "Unfiled", status: "idle" });
  await mount(board([a, b], "projects"));
  expect(titles()).toEqual(["Desk · Trail journal", "Laptop · Trail journal"]);
  expect(messages()).toContain("Loaded records only"); expect(messages()).not.toContain("Description");
  expect(messages()).not.toContain("Results 1 · Duties 1"); expect(messages()).not.toContain("Results 9"); expect(messages()).not.toContain("Duties 0");
  expect(tree.root.findAllByType(Card).map(c => c.props.value)).toEqual(["2 chats", "Paused · 2 chats"]);
  await press("Unassigned conversations · 1");
  expect(titles()).toEqual(["Desk · Trail journal", "Laptop · Trail journal", "Laptop · Unfiled"]);
  await press("Laptop · Trail journal"); expect(open).toHaveBeenLastCalledWith(b, { page: "project", projectId: "atlas" });
  await press("Desk · Trail journal"); expect(open).toHaveBeenLastCalledWith(a, { page: "project", projectId: "atlas" });
  await press("Laptop · Unfiled"); expect(open).toHaveBeenLastCalledWith(b, { page: "session", sessionId: "unfiled" });
  await press("Open · Laptop"); expect(browse).toHaveBeenCalledWith(b);
  project.description = ""; setLanguage("zh-CN"); await update([b], "projects");
  expect(messages()).toContain("已暂停"); expect(messages()).not.toContain(project.brief);
  expect(messages()).not.toContain("Desk"); await press("打开 · Laptop");
});

test("activity attributes overlapping runs, superseded work, receipts, duties and deliveries to the correct source", async () => {
  const desk = feed("Desk"), lab = feed("Lab");
  const entry = desk.data.entries[0]!;
  const work = { ...entry, id: "rework", status: "accepted" as const, title: "Retouch", pinned: true, seen: true, sourceId: "v1", evidence: "" };
  desk.data.entries.push({ ...work, id: "v1", title: "Superseded" }, work, { ...work, id: "other", title: "Retouch v2", folded: true });
  lab.data.entries.push({ ...work, id: "v1", sourceId: undefined, title: "Separate", sessionId: "alternate" });
  lab.data.entries[0]!.seen = true;
  desk.data.entries.push({ ...entry, title: "Pinned", id: "pin", pinned: true }, { ...entry, id: "excerpt", title: "Only an excerpt", kind: "result", status: "saved" });
  for (const f of [desk, lab]) f.data.sessions[1]!.runId = entry.runId;
  lab.data.sessions.push({ ...lab.data.sessions[1]!, id: "failed", title: "Failed job", status: "failed" });
  desk.data.sessions[0]!.status = "approval";
  desk.data.receipts = [{ requestId: "same", status: "accepted", entryId: "proof" }, { requestId: "unconfirmed", status: "unknown" }];
  lab.data.receipts = [{ requestId: "same", status: "rejected", sessionId: "press" }];
  desk.data.duties[0]!.state = "paused";
  lab.data.duties[0]!.lastCheckMs = 100;
  await mount(board([desk, lab], "activity"));
  expect(tree.root.findByProps({ testID: "council-running-count" }).props.accessibilityValue.text).toBe("2");
  expect(titles()).toHaveLength(0);
  await press("Lab · Print proof"); expect(open).toHaveBeenLastCalledWith(lab, { page: "session", sessionId: "press" });
  await press("Details and receipts");
  expect(titles()).toEqual(expect.arrayContaining(["Desk · Cover design", "Lab · Failed job", "Lab · Cover design", "Desk · Retouch", "Lab · Separate", "Desk · Receipt"]));
  expect(titles().filter(title => title === "Lab · Print proof")).toHaveLength(2); // Live and receipt, not hidden by Desk's work
  expect(titles()).not.toContain("Desk · Print proof"); expect(messages()).not.toContain("Superseded"); expect(messages()).not.toContain("Retouch v2");
  expect(titles().slice(-2)).toEqual(["Lab · Preflight check", "Desk · Preflight check"]);
  for (const label of ["Paused", "Check needed", "Rejected", "Unconfirmed", "Received"]) expect(messages()).toContain(label);
  await press("Receipts · Lab"); expect(open).toHaveBeenLastCalledWith(lab, { page: "receipts" });
  await press("Desk · Receipt"); expect(open).toHaveBeenLastCalledWith(desk, { page: "receipts" });
  await press("Desk · Retouch"); expect(open).toHaveBeenLastCalledWith(desk, { page: "entry", entry: work });
  await update([desk, lab], "results"); expect(titles()).toEqual(["Desk · Spring page proofs", "Desk · Pinned", "Lab · Spring page proofs"]); expect(messages()).toContain("Read");
  await update([desk, lab]); expect(messages()).not.toContain("Paused"); expect(messages()).not.toContain("Only an excerpt");
});

test("no feeds is left to the parent; empty and partial snapshots never claim a global all clear", async () => {
  const a = feed("Desk");
  await mount(board([])); expect(tree.toJSON()).toBeNull();
  Object.assign(a.data, { agentAvailable: false, projects: [], sessions: [], entries: [], duties: [] });
  await update([a]); expect(messages()).not.toContain("Nothing needs your decision");
  expect(messages()).toContain("Loaded records only"); expect(action("Review →")).toBeUndefined();
  await update([a], "activity"); expect(messages()).toContain("Running status unavailable");
  await press("Details and receipts"); expect(messages()).not.toContain("No active work in the loaded records");
  await update([a], "projects"); expect(messages()).toContain("No projects in the loaded records");
  await update([a], "results"); expect(messages()).toContain("No deliveries in the loaded records");
  a.data.agentAvailable = true; await update([a]); expect(messages()).toContain("Nothing needs your decision");
  await update([a], "activity"); expect(messages()).toContain("Nothing is running right now");
  await press("Details and receipts"); expect(messages()).toContain("No active work in the loaded records");
  a.data.sessions.push({ id: "held", status: "waiting", title: "Waiting for a reply", cwd: "Studio", updatedAtMs: 20 });
  await update([a]); expect(messages()).not.toContain("Nothing needs your decision");
  await press("Desk · Waiting for a reply"); expect(open).toHaveBeenLastCalledWith(a, { page: "session", sessionId: "held" });
  a.data.sessions[0]!.status = "unknown";
  await update([a]); expect(messages()).toContain("Unconfirmed"); expect(messages()).not.toContain("Nothing needs your decision");
  a.data.partial = true; await update([a]); expect(messages()).toContain("Loaded records only");
});

const scrollView = () => tree.root.findByType(ScrollView);
test("combined Results reveals the rest of the loaded deliveries on scroll", async () => {
  const a = feed("Desk");
  const proof = a.data.entries[0]!;
  a.data.entries = Array.from({ length: 14 }, (_, i) => ({ ...proof, id: `proof-${i}`, title: `Proof ${i}` }));
  await mount(board([a], "results"));
  expect(titles()).toHaveLength(12);
  expect(action("Show more · Results")).toBeUndefined();
  act(() => scrollView().props.onScroll({ nativeEvent: { contentOffset: { y: 900 }, layoutMeasurement: { height: 500 }, contentSize: { height: 1500 } } }));
  expect(titles()).toHaveLength(14);
});

const cards = () => tree.root.findAllByType(View).filter(n => n.props.testID === "council-fleet-brief-card");
const event = (y: number, height: number) => ({ nativeEvent: { layout: { y, height } } });
const scroll = (y: number, height = 200) => act(() => scrollView().props.onScroll({ nativeEvent: { contentOffset: { y }, layoutMeasurement: { height } } }));
const measure = (height = 200, cardHeight = 100) => act(() => {
  scrollView().props.onLayout(event(50, height));
  cards().forEach((card, i) => card.props.onLayout?.(event(i * 150 + 60, cardHeight)));
});
const frame = async () => { await act(async () => { jest.advanceTimersByTime(32); }); };
const seen = async (f: Feed) => JSON.parse(await AsyncStorage.getItem(f.reader) ?? "[]");

test("first-visit tips never navigate or mark cards seen, and replay invalidates old coordinates", async () => {
  const a = feed("Desk");
  await AsyncStorage.removeItem(fleetTipsKey);
  await mount(board([a]));
  expect(messages()).toContain("Only Submit"); expect(action("Review →")).toBeDefined();
  const stale = cards()[0]!.props.onLayout;
  measure(); await frame(); expect(await seen(a)).toEqual([]);
  await press("Hide tips"); expect(await AsyncStorage.getItem(fleetTipsKey)).toBe("1");
  act(() => stale(event(60, 100))); await frame(); expect(await seen(a)).toEqual([]);
  measure(); await press("Show tips"); await frame(); expect(await seen(a)).toEqual([]);
  expect(open).not.toHaveBeenCalled(); expect(review).not.toHaveBeenCalled(); expect(browse).not.toHaveBeenCalled();
  await press("Hide tips"); await update([a], "activity"); await update([a]);
  expect(messages()).not.toContain("Only Submit");
  measure(); await frame(); expect(await seen(a)).toEqual(["opaque"]);
});

test("measure clipped cards in content coordinates and isolate even identical keys across readers, covers and late replacement events", async () => {
  const a = feed("Desk"), b = feed("Lab"), next = feed("Desk", "new-pair");
  await mount(board([a, b])); await frame(); expect(await seen(a)).toEqual([]);
  measure(); await update([a, b], "today", true); await frame(); expect(await seen(a)).toEqual([]);
  measure(); await update([a, b]); await frame(); expect(await seen(a)).toEqual(["opaque"]); expect(await seen(b)).toEqual([]);
  scroll(59); await frame(); expect(await seen(b)).toEqual([]);
  foreground(false); scroll(60); await frame(); expect(await seen(b)).toEqual([]);
  foreground(true); scroll(60); await frame(); expect(await seen(b)).toEqual(["opaque"]);
  const stale = cards()[0]!.props.onLayout;
  await update([next]); act(() => stale(event(60, 100))); await frame(); expect(await seen(next)).toEqual([]);
  measure(0); await frame(); measure(300, 0); await frame(); expect(await seen(next)).toEqual([]);
  measure(80, 500); await frame(); expect(await seen(next)).toEqual(["opaque"]);
  await update([next], "activity"); await frame(); expect(cards()).toHaveLength(0);
});

test("a reordered feed cannot inherit on-screen coordinates, even with matching local identities", async () => {
  const a = feed("Desk"), b = feed("Lab");
  await mount(board([a, b])); measure();
  await update([b, a]); await frame();
  expect(await seen(a)).toEqual([]); expect(await seen(b)).toEqual([]);
  measure(); await frame();
  expect(await seen(a)).toEqual([]); expect(await seen(b)).toEqual(["opaque"]);
});

test("legacy batches, unmatched and malformed keys, removed mappings and snoozed questions never count as seen", async () => {
  const legacy = feed("Legacy"), missing = feed("Missing"), unknown = feed("Unknown"), bad = feed("Bad"), later = feed("Later");
  delete legacy.data.sessions[0]!.briefKey;
  delete missing.data.briefKeys; unknown.data.briefKeys = ["different"]; bad.data.briefKeys!.push("");
  later.data.attention = [{ sessionId: "cover", questionId: "cover-1", untilMs: Date.now() + 20000 }];
  const feeds = [legacy, missing, unknown, bad, later];
  await mount(board(feeds)); measure(1200); await frame();
  for (const f of feeds) expect(await seen(f)).toEqual([]);
  unknown.data.briefKeys = ["opaque"]; await update([unknown]); measure();
  unknown.data.briefKeys = []; await update([unknown]); await frame(); expect(await seen(unknown)).toEqual([]);
});

test("page limits never trim the manual queue, write offscreen keys or block retry after a failed local write", async () => {
  const a = feed("Desk");
  for (let i = 0; i < 6; i++) question(a, `task${i}`);
  a.data.projects = [];
  a.data.sessions[0]!.question!.kind = "invitation";
  await mount(board([a])); expect(cards()).toHaveLength(5);
  await press("Review →"); expect(review.mock.calls[0]![0]).toHaveLength(7);
  const save = jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("disk"));
  measure(1200); await frame(); expect(await seen(a)).toEqual([]);
  scroll(0, 1200); await frame(); expect(await seen(a)).toEqual(["task0", "task1", "task2", "task3", "opaque"]);
  measure(1200); await frame(); expect(save).toHaveBeenCalledTimes(2);
  await press("Show more · Decisions"); await frame(); expect(cards()).toHaveLength(7); expect(await seen(a)).not.toContain("task5");
  measure(1200); await frame(); expect(await seen(a)).toHaveLength(7);
});

test.each(["light", "dark"])("the %s fleet uses transparent cards on the app surface; markers keep decisions and warnings distinguishable", async scheme => {
  if (scheme === "dark") jest.spyOn(theme, "useTheme").mockReturnValue(darkTheme);
  const studio = feed("Studio");
  question(studio, "Pick paper");
  studio.data.sessions[1]!.status = "approval";
  await mount(board([studio]));
  const cards = tree.root.findAllByType(StatusCard);
  expect(cards.map(row => row.props.status)).toEqual(expect.arrayContaining(["decision", "invitation", "approval", "check", "delivered"]));
  const surfaces = cards.map(row => row.findByType(Card).props.surface);
  const colors = (scheme === "dark" ? darkTheme : lightTheme).colors;
  expect(new Set(surfaces.map(s => s?.backgroundColor))).toEqual(new Set(["transparent"]));
  expect(new Set(surfaces.map(s => s?.borderColor))).toEqual(new Set([colors.line]));
  const daily = tree.root.findByProps({ testID: "council-fleet-daily" });
  expect(StyleSheet.flatten(daily.props.style)).toMatchObject({ backgroundColor: "transparent", borderColor: colors.line });
  const marker = (status: string) => tree.root.findByProps({ testID: `council-status-${status}` });
  const fill = (status: string) => StyleSheet.flatten(marker(status).props.style).backgroundColor;
  const ink = (status: string) => StyleSheet.flatten(marker(status).findByType(Text).props.style).color;
  expect(fill("decision")).not.toBe(fill("invitation"));
  expect(ink("approval")).not.toBe(ink("invitation"));
  expect(ink("delivered")).toBe(ink("invitation"));
  expect(marker("decision").findByType(Text).props.children).toBe("Decision");
  expect(marker("approval").findByType(Text).props.children).toBe("Needs permission");
  for (const tab of ["projects", "activity"] as const) {
    await update([studio], tab);
    if (tab === "activity") await press("Details and receipts");
    const rows = tree.root.findAllByType(Card);
    expect(rows.length).toBeGreaterThan(0);
    for (const row of rows) {
      expect(row.props.surface).toMatchObject({ backgroundColor: "transparent", borderColor: colors.line });
      if (tab === "projects") expect(row.props.surface).toMatchObject({ borderWidth: 0, borderRadius: 0, borderBottomWidth: StyleSheet.hairlineWidth });
    }
  }
});

test("available previews with the same IDs open on the original computer only", async () => {
  const a = feed("Desk"), b = feed("Lab");
  for (const f of [a, b]) f.data.entries = [{ ...f.data.entries[0]!, status: "accepted", buildId: undefined, evidence: undefined,
    artifacts: [{ id: "2".repeat(64), title: "Trail map" }] }];
  await mount(board([a, b], "results"));
  expect(messages().replace(/\s+/g, " ")).toContain("Available previews · Not delivered · 2");
  await press("Lab · Spring page proofs");
  expect(open).toHaveBeenCalledWith(b, { page: "entry", entry: b.data.entries[0] });
  expect(open).toHaveBeenCalledTimes(1);
});
