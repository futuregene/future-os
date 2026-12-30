import {
  mockRemote, mockDimensions, response, setResponse, setLanguage, tree, api,
  messages, action, field, flush, mount, props, press,
  openCard, pick, screen, update, input, tab,
  more, dialogs, mutations, layoutTour,
} from "./harness";
import { createElement, type ComponentRef } from "react";
import { act } from "react-test-renderer";
import { AccessibilityInfo, Animated, AppState, BackHandler, Keyboard, KeyboardAvoidingView, Platform, ScrollView, StyleSheet, Switch, View } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTour, councilTourKey, type CouncilSnapshot } from "@future-os/remote-protocol";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { councilScene } from "../../../../shot/mock/council";
import { CouncilEntryPoint, CouncilSettings } from "../Gate";
import { StatusCard } from "../StatusCard";
import { answerKey, questions } from "../routes";
import { readJournal, storageKey } from "../journal";

const styleOf = (id: string) => StyleSheet.flatten(tree.root.findAllByType(View).find(node => node.props.testID === id)!.props.style);

test("first visit highlights six live controls on a narrow phone; dismissal survives entry and replay", async () => {
  await AsyncStorage.removeItem(councilTourKey);
  const back = jest.spyOn(BackHandler, "addEventListener");
  const dismiss = jest.spyOn(Keyboard, "dismiss");
  const announce = jest.spyOn(AccessibilityInfo, "announceForAccessibility");
  await mount(screen());
  const { anchors, layer } = layoutTour();
  const steps = councilTour(false, true);
  expect(layer.props.accessibilityViewIsModal).toBe(true);
  expect(tree.root.findByType(KeyboardAvoidingView).props).toMatchObject({
    pointerEvents: "none", accessibilityElementsHidden: true, importantForAccessibility: "no-hide-descendants",
  });
  expect(dismiss).toHaveBeenCalled();
  expect(announce).toHaveBeenCalledWith(expect.stringContaining(steps[0].title));
  expect(anchors.more.current.props.accessibilityLabel).toBe("More");
  expect([anchors.brief, anchors.project, anchors.watch].map(anchor => anchor.current.props.accessibilityRole)).toEqual(["tab", "tab", "tab"]);
  expect(messages()).toContain("Which cover fits the spring issue?");
  await act(async () => jest.advanceTimersByTime(7000));
  const targets = [[50, 35, 102], [8, 487, 304], [8, 547, 100], [110, 547, 100], [212, 547, 100], [262, 25, 56]];
  for (const [i, step] of steps.entries()) {
    expect(messages()).toContain(step.title);
    expect(messages()).toContain(step.body);
    const spot = styleOf("tour-spotlight"); const tip = styleOf("tour-tip");
    expect([spot.left, spot.top, spot.width]).toEqual(targets[i]);
    expect(tip.left).toBeGreaterThanOrEqual(12);
    expect(tip.left + tip.width).toBeLessThanOrEqual(308);
    if (step.key === "start" || step.key === "more") expect(tip.top).toBeGreaterThan(spot.top + spot.height);
    else expect(640 - tip.bottom).toBeLessThan(spot.top);
    if (step.key !== "more") await press("Next");
  }
  await act(async () => action("Back").props.onPress());
  // Hardware back in the guide moves a single step, not the hidden workspace.
  await act(async () => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
  expect(messages()).toContain(steps[3].title);
  await press("Next"); await press("Next"); await press("Done");
  expect(await AsyncStorage.getItem(councilTourKey)).toBe("1");
  act(() => tree.unmount()); await mount(screen());
  expect(messages()).not.toContain(steps[0].title);
  await more("guide"); layoutTour();
  expect(messages()).toContain(steps[0].title);
  await press("Skip");
  expect(messages()).not.toContain(steps[0].title);
  expect(mutations()).toEqual([]);
});

test("web replay blocks focus behind the tip, remeasures on rotation, and discards late and empty measurements", async () => {
  const platform = Platform.OS;
  Platform.OS = "web";
  try {
    await mount(screen()); await tab(1); await input("Local draft", "saved on Projects");
    const content = tree.root.findByType(KeyboardAvoidingView).props.children.props.ref.current;
    const board = tree.root.findAllByType(ScrollView)[0];
    await more("guide");
    const { layer, start, resize } = layoutTour();
    expect(content.inert).toBe(true);
    let delayed!: Parameters<ComponentRef<typeof View>["measureInWindow"]>[0];
    start.mockImplementationOnce(done => { delayed = done; }); resize();
    start.mockImplementationOnce(done => done(0, 0, 0, 0)); resize();
    expect(styleOf("tour-spotlight").left).toBe(50);
    await press("Next"); layoutTour(640, 320);
    act(() => { delayed(20, 20, 90, 40); });
    expect(styleOf("tour-spotlight")).toMatchObject({ left: 8, width: 624, top: 167 });
    expect(styleOf("tour-tip")).toMatchObject({ width: 324, left: 158, maxHeight: 121 });
    await act(async () => layer.props.onAccessibilityEscape());
    expect(content.inert).toBe(false);
    expect(tree.root.findAllByType(ScrollView)[0]).toBe(board);
    expect(messages()).not.toContain("Start new work");
    expect(messages()).toContain("Trail journal");
    expect(field("Local draft").props.value).toBe("saved on Projects");
    expect(mutations()).toEqual([]);
  } finally { Platform.OS = platform; }
});

test("replaying over a brief retains its scroll, answer, and draft without a submission", async () => {
  await mount(screen()); await press("Review →");
  await press("Dusk. Warmer and more saturated."); await input("Add a note (optional)", "hold for review");
  const brief = () => tree.root.findAllByType(ScrollView).find(x => x.props.testID === "council-brief")!;
  const original = brief();
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 123 } } }));
  await more("guide"); layoutTour(); await press("Next");
  expect(messages()).toContain(councilTour(false, true)[1].body);
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 0 } } }));
  await press("Skip");
  expect(brief()).toBe(original);
  expect(original.instance.scrollTo).toHaveBeenCalledWith({ y: 123, animated: false });
  expect(field("Add a note (optional)").props.value).toBe("hold for review");
  expect(action("Submit answer").props.disabled).toBeFalsy();
  expect(mutations()).toEqual([]);
});

test("Chinese guide uses no animation and supports hardware dismissal even after a failed preference write", async () => {
  setLanguage("zh-CN");
  await AsyncStorage.removeItem(councilTourKey);
  const back = jest.spyOn(BackHandler, "addEventListener");
  const animate = jest.spyOn(Animated, "timing");
  await mount(screen()); layoutTour();
  expect(messages()).toContain(councilTour(true, true)[0].title);
  await press("下一步"); expect(messages()).toContain(councilTour(true, true)[1].body);
  await press("上一步");
  expect(animate).not.toHaveBeenCalled();
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("full"));
  await act(async () => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
  expect(messages()).not.toContain(councilTour(true, true)[0].title);
  expect(messages()).toContain("今日待办");
  expect(mutations()).toEqual([]);
});

test("only the same run contributes background and acceptance; returning from chat restores the exact batch item, scroll, estimate and draft", async () => {
  const cover = response.sessions[0]!;
  cover.runId = "cover-run";
  const q = cover.question!;
  response.sessions.unshift({ ...cover, id: "another", question: { ...q, id: "other", title: "First question" } });
  response.entries.push({ ...response.entries[0]!, id: "request", sessionId: "cover", runId: cover.runId, status: "accepted", text: "Compare the actual offers", accept: "Stay under 3000" });
  const chat = jest.fn();
  props.onOpenSession.mockImplementation(async (id: string) => { mockRemote.selectedSessionId = id; });
  props.renderChat.mockImplementation(action => { chat(); return action; });
  await mount(screen()); await press("Review →");
  await input("Add a note (optional)", "not for the second question");
  await press("Skip this time");
  expect(field("Add a note (optional)").props.value).toBe("");
  expect(messages()).toContain("Compare the actual offers");
  expect(messages()).not.toContain(q.background!);
  expect(messages()).toContain("Stay under 3000");
  await press("Background and project details"); expect(messages()).toContain(q.background!);
  await press("600"); await press("Source and calculations");
  await press("Dusk. Warmer and more saturated.");
  await input("Add a note (optional)", "keep the margins");
  const brief = () => tree.root.findAllByType(ScrollView).find(x => x.props.testID === "council-brief")!;
  const original = brief();
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 187.75 } } }));
  const open = action("Open conversation").props.onPress;
  await act(async () => { open(); open(); });
  expect(props.onOpenSession).toHaveBeenCalledTimes(1);
  expect(props.onOpenSession).toHaveBeenCalledWith("cover");
  expect(chat).toHaveBeenCalled();
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 0 } } }));
  await press("Back to question");
  expect(brief()).toBe(original);
  expect(original.instance.scrollTo).toHaveBeenCalledWith({ y: 187.75, animated: false });
  expect(mockRemote.closeConversation).toHaveBeenCalledTimes(1);
  expect(messages()).toContain("2,400 CNY");
  expect(messages()).toContain("Printer quote");
  expect(messages()).toContain(response.projects[0]!.goal);
  expect(field("Add a note (optional)").props.value).toBe("keep the margins");
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "snapshot", scopeId: "shot" }]);
  expect(mutations()).toEqual([]);
  await press("Submit answer");
  expect(mutations()).toEqual([expect.objectContaining({ op: "answer", questionId: "cover-1", selectedIds: ["dusk"], text: "keep the margins" })]);
  expect(messages()).toContain("1 reply delivered");
  expect(messages()).toContain("Skipped 1");
  expect(messages()).not.toMatch(/Unconfirmed 0|Snoozed 0/);
});

test("an answer on another device during a visit invalidates old controls without replacing the old draft", async () => {
  props.onOpenSession.mockImplementation(async (id: string) => { mockRemote.selectedSessionId = id; });
  await mount(screen()); await press("Review →");
  await press("Pine mist. Quiet hills in the morning mist."); await input("Add a note (optional)", "old");
  const submit = action("Submit answer").props.onPress;
  const key = answerKey(questions(response)[0]!);
  await press("Open conversation");
  const old = response.sessions[0]!;
  setResponse({ ...response, sessions: [{ ...old, question: { ...old.question!, id: "replacement", title: "New" } }] });
  mockRemote.selectedSessionId = ""; // Chat's own back arrow or Android back.
  await update();
  expect(action("Back to question")).toBeUndefined();
  expect(action("Submit answer").props.disabled).toBeTruthy();
  expect(messages()).toContain("Your draft stays here");
  await act(async () => submit());
  expect(mutations()).toEqual([]);
  expect((await readJournal(storageKey("mac", "shot"))).drafts[key]).toMatchObject({ selected: ["pine"], text: "old" });
  await press("Back"); await press("Review →");
  expect(field("Add a note (optional)").props.value).toBe("");
  expect(action("Submit answer").props.disabled).toBeTruthy();
});

test("source opening cannot show a mismatched timeline, expose another pairing or switch chats after cancellation or failure", async () => {
  const back = jest.spyOn(BackHandler, "addEventListener");
  await mount(screen()); await press("Review →");
  mockRemote.activeDesktopId = "elsewhere";
  mockRemote.selectedSessionId = "cover";
  await press("Open conversation");
  mockRemote.activeDesktopId = "mac";
  mockRemote.credentials.pairId = "other-pair"; await update();
  mockRemote.credentials.pairId = "pair"; mockRemote.credentials.expectedDesktopId = "other"; await update();
  mockRemote.credentials.expectedDesktopId = "mac"; mockRemote.draft = true; await update();
  mockRemote.draft = false; mockRemote.connectionPresentation.level = "disconnected"; await update();
  expect(props.renderChat).not.toHaveBeenCalled();
  await act(async () => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
  mockRemote.connectionPresentation.level = "connected"; await update();
  expect(props.renderChat).not.toHaveBeenCalled();
  mockRemote.selectedSessionId = "someone else";
  await press("Open conversation");
  await act(async () => jest.advanceTimersByTime(15_001));
  expect(messages()).toContain("Could not open");
  await press("Close");
  props.onOpenSession.mockRejectedValueOnce(new Error("unavailable"));
  await press("Open conversation");
  expect(messages()).toContain("Could not open");
  expect(mockRemote.closeConversation).not.toHaveBeenCalled();
  expect(props.renderChat).not.toHaveBeenCalled();
  expect(mutations()).toEqual([]);
});

test("incomplete snapshots are not an all-clear, including when no session or activity is listed", async () => {
  setResponse({ ...response, partial: true, sessions: [], projects: [], entries: [], duties: [] });
  await mount(screen());
  expect(messages()).toContain("Only some records");
  expect(messages()).not.toContain("0 to decide");
  await press("Running");
  expect(messages()).not.toContain("Nothing is running right now");
  await press("Details and receipts");
  expect(messages()).not.toContain("No new progress");
  setResponse({ ...response, partial: false });
  await press("Check");
  expect(messages()).toContain("No new progress");
  await press("Back");
  expect(messages()).toContain("Nothing needs your decision");
});

test("narrow multi-select stays vertical across rotation and malformed estimates never replace the native options", async () => {
  mockDimensions.width = 320; mockDimensions.fontScale = 1.6;
  response.sessions[0]!.question!.mode = "multi";
  await mount(screen()); await openCard("Which cover fits the spring issue?");
  expect(messages()).not.toContain("Compare estimates");
  expect(action("Expand")).toBeUndefined();
  await press("Pine mist. Quiet hills in the morning mist."); await press("Dusk. Warmer and more saturated.");
  mockDimensions.width = 640; mockDimensions.fontScale = 1; await update();
  await press("Expand"); await press("Side by side");
  await press("Pine mist. Quiet hills in the morning mist.");
  await press("Submit answer");
  expect(mutations()).toEqual([expect.objectContaining({ op: "answer", selectedIds: ["dusk"] })]);
});

test("lifecycle events recheck sign-in and invalidate old reads and confirmations", async () => {
  const events = jest.spyOn(AppState, "addEventListener").mockClear();
  const keyboard = jest.spyOn(Keyboard, "addListener").mockClear();
  await mount(screen());
  const fire = async (stage: "background" | "active") => {
    await act(async () => {
      for (const [event, fn] of events.mock.calls) if (event === "change") (fn as (s: string) => void)(stage);
    });
  };
  const notify = (name: string) => act(() => { keyboard.mock.calls.find(([event]) => event === name)![1]({ endCoordinates: { height: 200 } } as never); });
  notify("keyboardDidShow"); expect(tree.root.findAllByProps({ accessibilityRole: "tab" })).toHaveLength(0);
  notify("keyboardDidHide"); expect(tree.root.findAllByProps({ accessibilityRole: "tab" }).length).toBeGreaterThan(0);
  await press("Review →"); await input("Add a note (optional)", "keep this");
  await fire("background"); expect(action("Submit answer").props.disabled).toBeTruthy();
  await fire("active"); expect(api.mock.calls.slice(-2).map(([, req]) => req.op).sort()).toEqual(["snapshot", "status"]);
  expect(field("Add a note (optional)").props.value).toBe("keep this");
  await act(async () => jest.advanceTimersByTime(61_000)); expect(messages()).toContain("Last synced");
  setResponse({ ...response, scopeId: "other-account" });
  await more("refresh"); await flush();
  expect(action("Submit answer")).toBeUndefined();
  await press("Review →"); expect(field("Add a note (optional)").props.value).toBe("");
  expect(mutations()).toEqual([]);
});

test("rejected takeover, connection failure, unsupported hosts and account gates stay actionable without loading data", async () => {
  const confirm = dialogs(); const back = jest.spyOn(BackHandler, "addEventListener");
  mockRemote.presence.control = "standby";
  mockRemote.takeControl.mockRejectedValueOnce(new Error("offline"));
  await mount(screen()); await press("Take over"); await confirm();
  expect(messages()).toContain("Action failed");
  mockRemote.presence.control = "active"; mockRemote.desktopReadable = mockRemote.desktopOnline = false;
  await update(); await press("Reconnect"); expect(mockRemote.reconnect).toHaveBeenCalledWith("mac");
  mockRemote.desktopReadable = mockRemote.desktopOnline = true; mockRemote.capabilities.clear();
  await update(); expect(messages()).toContain("needs an update");
  expect(api).not.toHaveBeenCalled();
  mockRemote.capabilities.add("council_v1");
  api.mockRejectedValueOnce(new Error("unavailable")); await update(); await flush();
  expect(messages()).toContain("Cannot verify");
  response.enabled = false; await press("Refresh"); expect(messages()).toContain("Council is off");
  response.signedIn = false; await press("Refresh"); expect(messages()).toContain("Sign in");
  act(() => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
  expect(props.onBack).toHaveBeenCalled();
  expect(api.mock.calls.every(([, req]) => req.op === "status")).toBe(true);
});

test("settings never infer success from a missing receipt and serialize duplicate taps", async () => {
  await mount(createElement(CouncilSettings, { desktopId: "mac" }));
  const toggle = tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.onValueChange;
  api.mockRejectedValueOnce(new Error("offline"));
  await act(async () => { toggle(false); toggle(false); });
  expect(mutations()).toHaveLength(1);
  expect(messages()).toContain("Receipt unavailable");
  api.mockResolvedValueOnce({ ...response, receipt: { requestId: "another", status: "saved" } });
  await act(async () => toggle(false)); expect(messages()).toContain("Receipt unavailable");
  mockRemote.capabilities.clear();
  await act(async () => tree.update(createElement(CouncilSettings, { desktopId: "mac" })));
  expect(tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.disabled).toBe(true);
  expect(messages()).toContain("Update the host");
});

test("device action, entry and exit name their machine; a failed reconnect does not drop the mounted workspace", async () => {
  const open = jest.fn();
  await mount(createElement(CouncilEntryPoint, { desktopId: "mac", onOpen: open }));
  act(() => tree.root.findAllByProps({ testID: "open-council" })[0]!.props.onPress());
  expect(open).toHaveBeenCalledWith("mac");
  act(() => tree.unmount()); await mount(screen());
  await pick("Work computer · Studio", "mac"); expect(props.onSwitch).not.toHaveBeenCalled();
  mockRemote.desktops.push({ desktopId: "other", pairId: "other-pair", name: "Other" });
  try {
    await press("Work computer · Studio");
    const options = () => tree.root.findByType(SelectionSheet).props;
    expect(options().options).toEqual([{ label: "Studio", value: "mac" }]);
    await flush();
    expect(options().options).toContainEqual({ label: "Other", value: "other" });
    await act(async () => { options().onSelect("other"); options().onClose(); });
    expect(props.onSwitch).toHaveBeenCalledWith("other");
  } finally { mockRemote.desktops.pop(); }
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  mockRemote.reconnect.mockRejectedValueOnce(new Error("offline"));
  await update(); await flush(); await press("Reconnect"); expect(messages()).toContain("Reconnect failed");
  await more("exit"); expect(props.onBack).toHaveBeenCalled();
});

test("an unanswered batch reports pending sends, refuses snooze and reconciles without sending again", async () => {
  response.projects[0]!.participation = "decisions";
  await mount(screen()); expect(messages()).not.toContain("Daily briefing"); await press("All to-dos"); await press("Decisions"); await press("Review →");
  await press("Submit answer"); expect(mutations()).toEqual([]);
  await press("Pine mist. Quiet hills in the morning mist.");
  api.mockResolvedValueOnce(response);
  await press("Submit answer");
  expect(action("Unconfirmed").props.disabled).toBeTruthy();
  await press("Snooze for 1 hour"); await press("Skip this time");
  expect(messages()).toContain("Unconfirmed 1");
  await more("receipts");
  const requestId = mutations()[0]!.requestId;
  expect(messages()).not.toContain(requestId);
  await press("Delivery details");
  expect(messages()).toContain(requestId);
  response.receipts = [{ requestId, status: "pending", sessionId: "cover", runId: "run-1" }, { requestId: "other", status: "saved", entryId: "proof" }];
  await press("Refresh"); expect(messages()).not.toContain("run-1");
  await press("Delivery details"); expect(messages()).toContain("run-1");
  await press("Conversation"); expect(props.onOpenSession).toHaveBeenCalledWith("cover");
  await press("Back to Council"); expect(mockRemote.closeConversation).not.toHaveBeenCalled();
  expect(mutations()).toHaveLength(1);
});

test("a refused reminder leaves both the single answer and its draft available after refresh", async () => {
  response.projects[0]!.participation = "decisions";
  await mount(screen()); await tab(1); await openCard("Trail journal"); await press("Decisions 1");
  await input("Add a note (optional)", "keep"); await press("Dusk. Warmer and more saturated.");
  api.mockImplementationOnce(async (_, req) => {
    if (req.op !== "snooze") throw new Error("expected snooze");
    return { ...response, agentAvailable: false, sessions: [], receipt: { status: "rejected", requestId: req.requestId, detail: "COUNCIL_AGENT_UNAVAILABLE" } };
  });
  await press("Snooze for 1 hour");
  expect(mutations()[0]).toMatchObject({ op: "snooze", kind: "decision" });
  expect(action("Submit answer").props.disabled).toBeTruthy();
  await press("Close"); await press("Check");
  expect(field("Add a note (optional)").props.value).toBe("keep");
  expect(action("Submit answer").props.disabled).toBeFalsy();
  await press("Submit answer"); expect(mutations()[1]).toMatchObject({ op: "answer", selectedIds: ["dusk"], text: "keep" });
});

test("the board keeps approvals separate, filters by project and background, and finds folded work without changing it", async () => {
  const q = response.sessions[0]!;
  response.sessions.push({ ...q, id: "native", title: "Read files?", status: "approval" });
  response.entries.push({ ...response.entries[0]!, id: "old", title: "Earlier proof", folded: true }, { ...response.entries[0]!, id: "seen", title: "Read proof", pinned: true, seen: true });
  await mount(screen()); await press("1 permission ›");
  expect(messages()).not.toContain(q.question!.title);
  await openCard("Read files?"); await press("Review permission in chat");
  expect(props.onOpenSession).toHaveBeenCalledWith("native"); await press("Back to Council"); await press("Back");
  await press("All"); await press("Grid"); await press("List");
  await pick("Project · All projects", "atlas");
  await input("Search items or projects", "COSTS LESS");
  expect(messages()).toContain(q.question!.title); expect(messages()).not.toContain("Read proof");
  await input("Search items or projects", ""); await press("Read records");
  expect(messages()).toContain("Read proof"); expect(messages()).not.toContain("Earlier proof");
  await pick("Folded 1", "old"); await press("Manage record"); expect(action("Unfold")).toBeDefined(); await press("Back");
  await press("Today"); await press("1 invitation ›"); expect(messages()).toContain(q.question!.title);
  await press("Today"); expect(action("2 results ›")).toBeUndefined(); await tab(2); expect(messages()).not.toContain(q.question!.title);
  expect(mutations()).toEqual([]);
});

test("long lists reveal more items and activity avoids duplicating a running work item", async () => {
  const session = response.sessions[0]!;
  response.sessions.push(...Array.from({ length: 32 }, (_, i) => ({ ...session, status: i < 4 ? "waiting" as const : "idle" as const, id: `s${i}`, title: `Page ${i}`, question: i < 4 ? { ...session.question!, id: `q${i}` } : undefined })));
  response.sessions[1]!.runId = "work-run";
  response.entries.push(...Array.from({ length: 32 }, (_, i) => ({ ...response.entries[0]!, status: "accepted" as const, title: `Task ${i}`, id: `work${i}`, runId: i ? `run${i}` : "work-run", sourceId: "old" })));
  await mount(screen()); await press("2 more items"); await press("History"); await press("Show more");
  expect(messages()).toContain("Task 31"); await tab(1);
  await press("Unassigned conversations · 32");
  expect(messages()).not.toContain("Page 31"); await press("Show more"); expect(messages()).toContain("Page 31");
  await tab(0); await press("Today"); await press("Running"); await press("Details and receipts");
  expect(tree.root.findAllByType(StatusCard).filter(row => row.props.status === "running")).toHaveLength(0); expect(messages()).toContain("Task 0");
  await press("Receipts"); expect(messages()).toContain("No receipts");
});

test("home speaks only about confirmed events, snoozes and the selected project", async () => {
  setResponse({ ...response, sessions: [] });
  await mount(screen()); expect(messages()).not.toContain("Latest results"); expect(messages()).toContain("Nothing needs your decision right now."); expect(messages()).not.toContain("duty");
  setResponse({ ...response, entries: [] }); await more("refresh"); expect(messages()).toContain("Nothing needs your decision right now."); expect(messages()).not.toContain("duty");
  const { sessions } = councilScene(false);
  setResponse({ ...response, sessions, attention: [{ sessionId: "cover", questionId: "cover-1", untilMs: Date.now() + 1000 }] });
  await more("refresh"); expect(messages()).toContain("Snoozed 1 ›");
  response.attention![0]!.dueMs = Date.now() + 900;
  await act(async () => jest.advanceTimersByTime(1001)); expect(messages()).not.toContain("Check deadlines first");
  expect(messages()).toContain("Due ");
  expect(messages()).not.toContain("Snoozed 1 ›");
  response.projects[0]!.paused = true;
  await press("Review →"); expect(messages()).toContain("Resume this project");
  await press("Back"); await tab(1); await openCard("Trail journal"); await press("Memory");
  response.memories = [{ id: "m", projectId: "atlas", revision: 2, kind: "fact", source: "original", text: "Press", required: false, access: "shareable", state: "active", phases: ["plan"], validUntil: Date.now() + 1000 }];
  await flush(); expect(messages()).toContain("Plan");
});

test("a cancelled source visit cannot close a later visit, even when the first open fails late", async () => {
  let fail!: (error: Error) => void;
  props.onOpenSession.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  await mount(screen()); await press("Review →"); await press("Open conversation");
  const oldBack = action("Back to question").props.onPress;
  await press("Back to question");
  mockRemote.selectedSessionId = "cover";
  await press("Open conversation");
  await act(async () => { oldBack(); fail(new Error("late")); });
  expect(mockRemote.closeConversation).not.toHaveBeenCalled();
  expect(messages()).not.toContain("Could not open");
  await press("Back to question"); expect(mockRemote.closeConversation).toHaveBeenCalledTimes(1);
});

test("status probes discard late responses and settings do not attribute a confirmed change to a different account", async () => {
  let resolve!: (snapshot: CouncilSnapshot) => void;
  api.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await mount(createElement(CouncilSettings, { desktopId: "mac" }));
  await press("Refresh");
  await act(async () => { resolve({ ...response, enabled: false }); });
  expect(tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.value).toBe(true);
  response.enabled = false;
  await act(async () => tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.onValueChange(false));
  expect(messages()).toContain("Saved on host");
  response.scopeId = "other-account"; await press("Refresh"); expect(messages()).not.toContain("Saved on host");
  api.mockRejectedValueOnce(new Error("offline")); await press("Refresh");
  expect(messages()).toContain("Cannot verify host");
});

test("hardware back leaves the current route once and then exits the paused workspace", async () => {
  const back = jest.spyOn(BackHandler, "addEventListener");
  const go = () => act(() => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
  response.agentAvailable = false;
  response.projects[0]!.paused = true;
  await mount(screen()); expect(messages()).toContain("The assistant is offline. New work and replies are paused.");
  await tab(1); await openCard("Trail journal"); go();
  expect(props.onBack).not.toHaveBeenCalled(); go(); expect(props.onBack).toHaveBeenCalledTimes(1);
  expect(mutations()).toEqual([]);
});

test("returning to a device without a display name uses its ID, and a late failed probe cannot hide a newer success", async () => {
  let fail!: (error: Error) => void;
  mockRemote.desktops[0]!.name = "";
  try {
    api.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
    await mount(createElement(CouncilSettings, { desktopId: "mac" }));
    await press("Refresh"); await act(async () => { fail(new Error("interrupted")); });
    expect(messages()).toContain("mac");
    expect(tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === "Enable Council")!.props.disabled).toBe(false);
  } finally { mockRemote.desktops[0]!.name = "Studio"; }
});

test("a delayed tip preference is ignored after leaving; the next visit waits for a fresh result", async () => {
  const read = AsyncStorage.getItem.bind(AsyncStorage);
  let resolve!: (v: string | null) => void;
  let reject!: (e: Error) => void;
  jest.spyOn(AsyncStorage, "getItem").mockImplementation(key => key === councilTourKey
    ? new Promise((yes, no) => { resolve = yes; reject = no; }) : read(key));
  await mount(screen()); act(() => tree.unmount());
  await act(async () => { resolve(null); });
  await mount(screen()); act(() => tree.unmount());
  await act(async () => { reject(new Error("offline")); });
  await mount(screen());
  expect(tree.root.findAllByProps({ testID: "council-tour" })).toHaveLength(0);
  await act(async () => { resolve(null); }); layoutTour();
  expect(messages()).toContain(councilTour(false, true)[0].title);
});

test("a deadline becoming urgent blocks snooze without a refresh, even in a mixed invitation and permission queue", async () => {
  const cover = response.sessions[0]!;
  response.projects[0]!.sessionIds.push("other");
  response.sessions.push({ ...cover, id: "other" }, { ...cover, status: "approval", id: "one" }, { ...cover, status: "approval", id: "two" });
  response.attention = [{ sessionId: "cover", questionId: "cover-1", untilMs: 0, dueMs: Date.now() + 3_601_000 }];
  await mount(screen());
  expect(messages()).toContain("2 invitations"); expect(messages()).toContain("2 permissions");
  await press("Review →"); expect(action("Snooze for 1 hour").props.disabled).toBeFalsy();
  await act(async () => jest.advanceTimersByTime(1001));
  expect(action("Snooze for 1 hour").props.disabled).toBe(true);
  expect(mutations()).toHaveLength(0);
});

test("a stale tray option and unknown navigation keys never open a different record or trigger a write", async () => {
  response.entries[0]!.folded = true;
  await mount(screen()); await press("All to-dos"); await pick("Folded 1", "vanished");
  expect(action("Unfold")).toBeUndefined();
  await more("expired");
  expect(tree.root.findAllByType(SelectionSheet)).toHaveLength(0);
  expect(mutations()).toHaveLength(0);
});

test("Android uses the measured keyboard inset once, while large lists offer search and unnamed computers show their ID", async () => {
  const platform = Platform.OS;
  const keyboard = jest.spyOn(Keyboard, "addListener").mockClear();
  Platform.OS = "android";
  mockRemote.desktops.push({ desktopId: "tablet", pairId: "second", name: "" });
  try {
    response.projects.push(...Array.from({ length: 7 }, (_, i) => ({ ...response.projects[0]!, id: `pr${i}`, sessionIds: [] })));
    await mount(screen());
    const surface = tree.root.findByType(KeyboardAvoidingView);
    expect(surface.props.behavior).toBeUndefined();
    act(() => { for (const [name, fn] of keyboard.mock.calls) if (name === "keyboardDidShow") fn({ endCoordinates: { height: 280 } } as never); });
    expect(StyleSheet.flatten(surface.props.children.props.style).paddingBottom).toBe(280);
    act(() => { for (const [name, fn] of keyboard.mock.calls) if (name === "keyboardDidHide") fn({} as never); });
    expect(StyleSheet.flatten(surface.props.children.props.style).paddingBottom).toBe(34);
    await press("Work computer · Studio"); await flush(); const sheet = tree.root.findByType(SelectionSheet);
    expect(sheet.props.options.at(-1)).toMatchObject({ label: "tablet" }); act(() => sheet.props.onClose());
    await pick("Choose intent", "expired"); expect(action("Send")).toBeUndefined();
    await press("All to-dos"); await press("Project · All projects");
    expect(tree.root.findByType(SelectionSheet).props.searchPlaceholder).toBe("Search");
  } finally { Platform.OS = platform; mockRemote.desktops.pop(); }
});

test("the entry, action and board card show native press feedback without starting work", async () => {
  const feedback = () => tree.root.findAll(n => n.props.accessibilityRole === "button" && typeof n.props.style === "function").map(n => StyleSheet.flatten(n.props.style({ pressed: true })));
  await mount(createElement(CouncilEntryPoint, { desktopId: "mac", onOpen: jest.fn() }));
  expect(feedback()).toContainEqual(expect.objectContaining({ minHeight: 48, opacity: expect.any(Number) }));
  act(() => tree.unmount()); await mount(screen());
  expect(feedback()).toContainEqual(expect.objectContaining({ minHeight: 48, borderWidth: 1, opacity: expect.any(Number) }));
  expect(feedback()).toContainEqual(expect.objectContaining({ minHeight: 48, minWidth: 48, opacity: expect.any(Number) }));
  expect(mutations()).toEqual([]);
});
