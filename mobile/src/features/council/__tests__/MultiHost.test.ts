import { action, dialogs, field, flush, input, messages, mockDimensions, mockRemote, mount, press, props, tab, tree } from "./harness";
import { createContext, createElement, useContext } from "react";
import { act } from "react-test-renderer";
import { AppState, BackHandler, Pressable } from "react-native";
import type { CouncilSnapshot, CouncilRequest } from "@future-os/remote-protocol";

import { SelectionSheet } from "../../../components/SelectionSheet";
import { CouncilScreen } from "../CouncilScreen";
import { FleetBoard } from "../FleetBoard";
import { WorkCard } from "../WorkControl";
import { Action } from "../ui";
import { deviceKey } from "../FleetFeed";
import { projectKey } from "../fleet";
import { councilScene, councilShotRequest } from "../../../../shot/mock/council";

const reader = jest.requireActual<typeof import("../reader")>("../reader");
const remote = jest.requireMock<typeof import("../../../remote/RemoteContext")>("../../../remote/RemoteContext");
const scope = createContext("A");
const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const devices = ["A", "B", "C", "D", "E"].map(desktopId => ({ desktopId, pairId: `pair-${desktopId}`, name: `Studio ${desktopId}` }));
const screen = () => createElement(CouncilScreen, { ...props, desktopId: "A", all: true });
const rerender = async () => { await act(async () => tree.update(screen())); };
const load = async () => { await flush(); await flush(); await flush(); };
const byId = (id: string) => tree.root.findAll(x => x.props.testID === id && typeof x.props.onPress === "function")[0];
const enter = async () => { await mount(screen()); await load(); };
const desk = (id: string) => {
  const data = councilScene(false);
  data.scopeId = `account-${id}`;
  data.projects[0]!.participation = "decisions";
  data.sessions[0]!.runId = "shared-run";
  data.sessions[0]!.briefKey = "same-key";
  data.sessions[0]!.question!.title = `Decision ${id}`;
  data.briefKeys = ["same-key"];
  const request = jest.fn<Promise<CouncilSnapshot>, [string, CouncilRequest]>().mockImplementation(async (target, req) => {
    if (target !== id || (req.op !== "status" && req.scopeId !== data.scopeId)) throw new Error("COUNCIL_SCOPE");
    if (req.op === "answer" || req.op === "snooze" || req.op === "submit" || req.op === "saveEntry") return { ...data, receipt: { requestId: req.requestId, status: req.op === "answer" || req.op === "submit" ? "accepted" : "saved" } };
    return data;
  });
  return { ...mockRemote, data, desktops: devices, activeDesktopId: "A", presence: { control: "active" }, credentials: { expectedDesktopId: "A", pairId: "pair-A" }, councilRequest: request };
};
let machines: Record<string, ReturnType<typeof desk>>;
const host = (id: string) => machines[id]!;
const writes = () => Object.values(machines).flatMap(m => m.councilRequest.mock.calls.filter(([, req]) => "requestId" in req));
const pick = async (value: string) => {
  const sheet = tree.root.findByType(SelectionSheet).props;
  await act(async () => { sheet.onClose(); sheet.onSelect(value); });
};
const newWork = async () => {
  await press("More");
  expect(tree.root.findByType(SelectionSheet).props.options).toContainEqual(expect.objectContaining({ value: "new" }));
  await pick("new"); await load();
};
const openComputer = async (index: number) => {
  await press("More"); await pick("computer"); await pick(deviceKey(devices[index]!)); await load();
};
const combine = async () => { await press("More"); await pick("combined"); await load(); };
const enterCombined = async () => { await enter(); await combine(); };
const jump = async (label: string) => { await press(label); await load(); };
const advance = async (ms: number) => { await act(async () => jest.advanceTimersByTime(ms)); await load(); };

beforeEach(() => {
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  machines = Object.fromEntries(devices.map(({ desktopId }) => [desktopId, desk(desktopId)]));
  jest.spyOn(remote, "DesktopScope").mockImplementation(({ desktopId, children }) => createElement(scope.Provider, { value: desktopId }, children));
  jest.spyOn(remote, "useRemoteControls").mockImplementation(function useScoped() { return host(useContext(scope)) as unknown as ReturnType<typeof remote.useRemoteControls>; });
});
afterEach(() => Object.defineProperty(AppState, "currentState", initial));

test("the header remembers a ready pairing and the picker contains only available Council computers", async () => {
  host("C").desktopOnline = false;
  host("D").data.enabled = false;
  host("E").data.signedIn = false;
  const title = () => byId("fleet-filter")!.props.accessibilityValue.text;
  await enter();
  expect(title()).toBe("Studio A");
  expect(messages()).not.toMatch(/All computers|synced|Offline|Studio [CDE]/);
  await press("Choose computer");
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([
    { value: deviceKey(devices[0]!), label: "Studio A" },
    { value: deviceKey(devices[1]!), label: "Studio B" },
  ]);
  await pick(deviceKey(devices[1]!));
  expect(title()).toBe("Studio B");
  act(() => tree.unmount()); await enter();
  expect(title()).toBe("Studio B");
  expect(messages()).toContain("Decision B");
  expect(messages()).not.toContain("Decision A");
  act(() => tree.unmount()); host("B").desktopOnline = false; await enter();
  expect(title()).toBe("Studio A");
  expect(writes()).toEqual([]);
});

test("a slow remembered computer cannot steal the selection after a fallback or manual switch", async () => {
  reader.rememberComputer(deviceKey(devices[1]!));
  let release!: (data: CouncilSnapshot) => void;
  host("B").councilRequest.mockImplementation(async (_, req) => req.op === "status" ? host("B").data : new Promise(resolve => { release = resolve; }));
  await enter();
  await advance(1500);
  expect(byId("fleet-filter")!.props.accessibilityValue.text).toBe("Studio A");
  await press("Choose computer"); await pick(deviceKey(devices[2]!));
  await act(async () => release(host("B").data));
  expect(byId("fleet-filter")!.props.accessibilityValue.text).toBe("Studio C");
  expect(writes()).toEqual([]);
});

test("when no computer is available the picker stays empty and shows no device names", async () => {
  for (const machine of Object.values(machines)) machine.desktopOnline = machine.desktopReadable = false;
  await enter();
  await press("Choose computer");
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([]);
  expect(messages()).not.toMatch(/Studio |Offline|All computers|synced/);
  expect(writes()).toEqual([]);
});

test("work controls and reply preferences use the tapped computer, even when work and review IDs collide", async () => {
  const confirm = dialogs();
  for (const id of ["A", "B"]) {
    const data = host(id).data;
    const shot = await councilShotRequest(false, "?council=1&controls=1")("mac", { op: "snapshot", scopeId: "shot" });
    Object.assign(data, shot, { scopeId: data.scopeId });
  }
  await enterCombined(); await jump("Running"); await jump("Details and receipts");
  const card = tree.root.findAllByType(WorkCard).find(row => row.props.host === "Studio B")!;
  const add = card.findAllByType(Action).find(button => button.props.label === "Add detail")!;
  await act(async () => add.props.onPress()); await load();
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  await input("Add detail", "Check dates"); await press("Add after this run"); await confirm("Studio B"); await jump("Back");
  await jump("Studio B · Which layout for the checklist? → Bullet list"); await press("Ask me next time"); await confirm("Studio B");
  expect(writes()).toEqual([
    ["B", expect.objectContaining({ op: "controlWork", action: "supplement", text: "Check dates", scopeId: "account-B", id: "check", runId: "check-pages" })],
    ["B", expect.objectContaining({ op: "reviewPreference", id: "check-layout", action: "ask", scopeId: "account-B" })],
  ]);
});

test("Results resolves continuation and excerpt IDs within one host and keeps feedback on its exact pairing", async () => {
  host("A").desktops = devices.slice(0, 2);
  const a = host("A").data, b = host("B").data;
  const proof = a.entries[0]!;
  a.entries.push({ ...proof, id: "new", title: "Superseding work", sourceId: proof.id, status: "accepted" },
    { ...proof, id: "partial", title: "Only an excerpt", sourceId: "new", kind: "result", status: "saved", text: "First page only" });
  b.entries[0]!.seen = true;
  await enterCombined(); await jump("Running"); await jump("Back"); expect(props.onBack).not.toHaveBeenCalled();
  await tab(2); expect(messages()).toContain("First page only");
  expect(tree.root.findAllByProps({ accessibilityLabel: "Studio A · Spring page proofs" })).toHaveLength(0);
  await jump("Studio A · Only an excerpt"); expect(messages()).toContain("Run excerpt · not delivered"); await jump("Back");
  await jump("Studio B · Spring page proofs");
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  await press("Leave feedback"); await input("Feedback · r3", "Keep this layout"); await jump("Record feedback only");
  expect(writes()).toEqual([["B", expect.objectContaining({ op: "feedback", sourceId: "proof", scopeId: "account-B", buildId: "r3" })]]);
  await jump("Back"); expect(tree.root.findByType(FleetBoard).props.tab).toBe("results");
});

test("Running uses only visible readers, retains the tapped host and distinguishes no access from zero", async () => {
  host("A").desktops = devices.slice(0, 3);
  host("C").desktopOnline = false;
  const count = () => tree.root.findByProps({ testID: "council-running-count" }).props.accessibilityValue.text;
  await enterCombined(); await jump("Running"); expect(count()).toBe("Loaded: 2");
  await jump("Studio B · Print proof");
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  await jump("Back"); await press("Choose computer"); await pick(deviceKey(devices[0]!)); expect(count()).toBe("1");
  await press("Choose computer"); await pick(deviceKey(devices[2]!)); expect(count()).toBe("1");
  host("A").desktopOnline = false; await rerender(); expect(count()).toBe("Unavailable");
  expect(messages()).toContain("Running status unavailable"); expect(messages()).not.toContain("Offline"); expect(writes()).toEqual([]);
});

test("five independent hosts with colliding IDs: sequential decisions go to the originating scope, never the active chat", async () => {
  await enterCombined();
  expect(tree.root.findByType(FleetBoard).props.feeds).toHaveLength(5);
  expect(writes()).toEqual([]);
  for (const machine of Object.values(machines)) expect(machine.councilRequest.mock.calls.map(([, r]) => r.op)).toEqual(["status", "snapshot"]);
  await jump("Review →");
  for (const [i, { desktopId: id }] of devices.entries()) {
    expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe(`Studio ${id}`);
    expect(field("Add a note (optional)").props.value).toBe("");
    await input("Add a note (optional)", `only-${id}`);
    await press("Dusk. Warmer and more saturated.");
    const handle = byId("answer-council")!.props.onPress;
    await act(async () => { handle(); handle(); }); await load();
    expect(writes()).toHaveLength(i + 1);
    expect(writes()[i]).toEqual([id, expect.objectContaining({ op: "answer", sessionId: "cover", questionId: "cover-1", scopeId: `account-${id}`, selectedIds: ["dusk"], text: `only-${id}` })]);
  }
  expect(messages()).toContain("5 replies delivered");
  await jump("Back to overview"); expect(messages()).toContain("Today’s to-dos · 5");
  expect(props.onSwitch).not.toHaveBeenCalled();
});

test("opening B's chat and returning keeps its draft, selected option, estimate and position; no cross-host operation", async () => {
  await enterCombined(); await jump("Review →"); await jump("Skip this time");
  await input("Add a note (optional)", "only B"); await press("600"); await press("Dusk. Warmer and more saturated.");
  props.onOpenSession.mockImplementation(async (id: string) => {
    const b = host("B"); b.activeDesktopId = "B"; b.credentials = { expectedDesktopId: "B", pairId: "pair-B" }; b.selectedSessionId = id;
  });
  await press("Open conversation");
  expect(props.onOpenSession).toHaveBeenCalledWith("cover", { desktopId: "B", pairId: "pair-B" }, expect.any(Function));
  expect(props.renderChat).toHaveBeenCalled(); await jump("Back to question");
  expect(field("Add a note (optional)").props.value).toBe("only B");expect(messages()).toContain("2,400 CNY");
  await jump("Submit & next →");
  expect(writes()).toEqual([["B", expect.objectContaining({ text: "only B", selectedIds: ["dusk"] })]]);
  await jump("Snooze for 1 hour");expect(writes()[1]).toEqual(["C", expect.objectContaining({ op: "snooze" })]);
  await jump("Back"); expect(tree.root.findAllByProps({ testID: "fleet-destination" })).toHaveLength(0);
});

test("a revoked pairing cannot inherit a pending batch slot or redirect to the anchor", async () => {
  await enterCombined(); await jump("Review →");
  const a = host("A"); const stale = action("Submit & next →").props.onPress;
  a.desktops = devices.slice(1); await rerender();
  expect(messages()).toContain("Nothing was redirected");
  await act(async () => stale()); await jump("Skip this item");
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  expect(writes()).toEqual([]);
});

test("the selected name stays on one line without a connection tally at narrow widths and large text sizes", async () => {
  mockDimensions.width = 320;
  await enter();
  const filter = () => byId("fleet-filter")!.props.accessibilityValue.text;
  expect(filter()).toBe("Studio A");
  await press("Choose computer"); await pick(deviceKey(devices[1]!));
  expect(filter()).toBe("Studio B");
  mockDimensions.width = 390; mockDimensions.fontScale = 1.5; await rerender();
  expect(filter()).toBe("Studio B");
  expect(messages()).not.toMatch(/5\/5|synced|All computers/);
  expect(writes()).toEqual([]);
});

test("filtering is local, settings target one named pairing, and work requires an explicit destination", async () => {
  await enterCombined();
  const feeds = tree.root.findByType(FleetBoard).props.feeds;
  expect(projectKey(feeds[0], "atlas")).not.toBe(projectKey(feeds[1], "atlas"));
  await tab(1); await jump("Studio B · Trail journal"); expect(messages()).toContain("Memory"); await jump("Back");
  await press("Choose computer"); await pick(deviceKey(devices[1]!));
  expect(tree.root.findByType(FleetBoard).props.feeds).toHaveLength(1);
  await newWork(); expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B"); await jump("Back");
  await combine(); await newWork(); await pick(deviceKey(devices[2]!)); await load();
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio C"); await jump("Back");
  await press("More"); await pick("settings"); await pick(deviceKey(devices[3]!));
  expect(props.onSettings).toHaveBeenCalledWith("D", "pair-D");
  await press("More"); await pick("refresh"); await load();
  await press("More"); await pick("computer"); await pick(deviceKey(devices[0]!)); await load();
  expect(messages()).toContain("Decision A"); expect(messages()).not.toContain("Daily briefing"); await jump("Back");
  await openComputer(2); await jump("Back");
  expect(writes()).toEqual([]);
});

test("offline, standby, disabled and slow hosts cannot block others or publish a late reply", async () => {
  host("A").desktopOnline = false;host("A").desktopReadable = false;
  host("B").presence.control = "standby"; host("C").data.enabled = false;
  let release!: (value: CouncilSnapshot) => void;
  host("D").councilRequest.mockImplementation(async (_, req) => req.op === "status" ? host("D").data : new Promise(resolve => { release = resolve; }));
  await enter(); expect(byId("fleet-filter")!.props.accessibilityValue.text).toBe("Studio E");expect(messages()).toContain("Decision E");
  expect(host("A").councilRequest).not.toHaveBeenCalled();expect(host("B").councilRequest).not.toHaveBeenCalled();
  expect(host("C").councilRequest).toHaveBeenCalledTimes(1);
  await advance(26_000); await act(async () => release(host("D").data));expect(messages()).not.toContain("Decision D");
  await press("Choose computer");
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([{ value: deviceKey(devices[4]!), label: "Studio E" }]);
  await pick(deviceKey(devices[1]!)); expect(messages()).not.toContain("No control");
  await jump("Studio E · Decision E"); await jump("Skip this time");expect(messages()).toContain("Skipped 1 · No reply sent");
  expect(writes()).toEqual([]);
});

test("failed gates, malformed or mismatched snapshots, expired controls and account transitions fail closed", async () => {
  host("A").councilRequest.mockRejectedValue(new Error("unavailable"));host("B").capabilities = new Set();
  host("C").councilRequest.mockImplementation(async (_, req) => req.op === "status" ? host("C").data : { ...host("C").data, scopeId: "other" });
  host("D").councilRequest.mockImplementation(async (_, req) => { if (req.op === "status") return host("D").data; throw new Error("gone"); });
  host("E").desktops = host("A").desktops = devices.map(d => ({ ...d, name: "Studio" }));
  await enter(); expect(tree.root.findByType(FleetBoard).props.feeds.map((f: {desktopId: string}) => f.desktopId)).toEqual(["E"]);
  const board = tree.root.findByType(FleetBoard).props;
  const old = board.feeds[0];
  host("E").data.scopeId = "changed"; await advance(45_000);
  act(() => { board.open(old, { page: "project", projectId: "atlas" }); board.review([]); board.review([{ feed: old }]); });
  expect(tree.root.findAllByProps({ testID: "fleet-destination" })).toHaveLength(0);
  expect(writes()).toEqual([]);
});

test("foreground refresh ignores superseded reads; Android Back, press feedback and offline focus are isolated", async () => {
  const change = jest.spyOn(AppState, "addEventListener"); const back = jest.spyOn(BackHandler, "addEventListener");
  await enterCombined(); const onState = () => change.mock.calls.map(c => c[1]);
  const rootBack = back.mock.calls.at(-1)![1];act(() => { rootBack({} as never); });expect(props.onBack).toHaveBeenCalled();
  tree.root.findAllByType(Pressable).forEach(p => { if (typeof p.props.style === "function") p.props.style({ pressed: true }); });
  await act(async () => { for (const fn of onState()) fn("background"); });
  expect(messages()).not.toContain("Decision A");
  await act(async () => { for (const fn of onState()) fn("active"); });await load();
  expect(messages()).toContain("Decision A");
  await press("Review →");await load();host("A").desktopReadable = false;await rerender();
  expect(messages()).toContain("Nothing was redirected");
  act(() => { back.mock.calls.at(-1)![1]({} as never); }); await load();expect(messages()).toContain("Decision B");
});

test.each(["matched", "changed", "unpaired"])("aggregate startup can only follow the opted-in account: %s", async state => {
  const startup = { pairId: state === "unpaired" ? "old" : "pair-A", scopeId: state === "changed" ? "old-scope" : "account-A" };
  await mount(createElement(CouncilScreen, { ...props, all: true, desktopId: "A", startup })); await load();
  if (state === "matched") expect(tree.root.findByType(FleetBoard).props.feeds).toHaveLength(5);
  else {
    expect(messages()).toContain("Pairing unavailable");
    expect(host("B").councilRequest).not.toHaveBeenCalled();
    expect(host("A").councilRequest.mock.calls.every(([, r]) => r.op === "status")).toBe(true);
  }
});

test("scope rotation invalidates a live batch and old account results are never submitted", async () => {
  await enterCombined(); await jump("Review →"); await press("Dusk. Warmer and more saturated.");
  const old = byId("answer-council")!.props.onPress;
  host("A").data.scopeId = "another"; await advance(45_000);
  expect(messages()).toContain("Nothing was redirected");
  await act(async () => old());expect(writes()).toEqual([]);
  await jump("Skip this item"); expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
});

test("when B drops and returns during A's review, the same pairing rechecks B, no replay", async () => {
  await enterCombined(); await jump("Review →");
  host("B").desktopReadable = false; await rerender();
  host("B").desktopReadable = true; await rerender(); await load();
  await jump("Skip this time");
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  expect(writes()).toEqual([]);
});

test("an interrupted answer is not resent by a batch advance or another host", async () => {
  await enterCombined();await jump("Review →");await press("Dusk. Warmer and more saturated.");
  host("A").councilRequest.mockRejectedValueOnce(new Error("delivery unknown"));
  await press("Submit & next →");expect(action("Unconfirmed").props.disabled).toBe(true);
  await jump("Skip this time");expect(field("Add a note (optional)").props.value).toBe("");
  expect(writes()).toHaveLength(1);
  await jump("Back");await advance(30_000);expect(writes()).toHaveLength(1);
});

test("settings in an individual view keep the host binding and do not apply across the fleet", async () => {
  await enterCombined();await openComputer(2);await press("More");await pick("policy");
  expect(props.onSettings).toHaveBeenCalledWith("C", "pair-C");expect(writes()).toEqual([]);
});


test("a duplicate skip cannot advance twice and a missing reader acknowledgement never authorizes work", async () => {
  const mark = jest.spyOn(reader, "acknowledgeBriefs").mockRejectedValue(new Error("storage full"));
  await enterCombined();await jump("Review →");
  expect(mark).toHaveBeenCalledWith(reader.readerKey("A", "pair-A", "account-A"), ["same-key"]);
  const skip = action("Skip this time").props.onPress;
  await act(async () => { skip(); skip(); }); await load();
  expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Studio B");
  expect(writes()).toHaveLength(0);
});

test("a sleeping item stays unseen, and a removed destination in an open picker cannot be used", async () => {
  const mark = jest.spyOn(reader, "acknowledgeBriefs");
  host("A").data.attention = [{ sessionId: "cover", questionId: "cover-1", untilMs: Date.now() + 90_000 }];
  host("A").data.briefKeys = [];
  host("A").desktops = devices.map(d => d.desktopId === "D" ? { ...d, name: "" } : d);
  await enterCombined(); await jump("Studio A · Decision A");
  expect(mark).not.toHaveBeenCalled();await jump("Back");
  await newWork();await pick("absent");
  expect(tree.root.findAllByProps({ testID: "fleet-destination" })).toHaveLength(0);
  host("E").desktopOnline = false; await rerender(); await press("Choose computer");
  expect(tree.root.findByType(SelectionSheet).props.options).toHaveLength(4); await pick(deviceKey(devices[4]!));
  expect(messages()).not.toContain("Offline");
  expect(writes()).toEqual([]);
});

test("paused app never initiates snapshot downloads and rechecks on resume", async () => {
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "background" });
  const change = jest.spyOn(AppState, "addEventListener");
  await enter(); expect(host("A").councilRequest.mock.calls.map(([, r]) => r.op)).toEqual(["status"]);
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  await act(async () => { for (const [, fn] of change.mock.calls) fn("active"); });await load();
  expect(byId("fleet-filter")!.props.accessibilityValue.text).toBe("Studio A");
});


test.each(["work", "idea"])("the overview confirms a delivered %s on the chosen computer, never the currently open computer", async kind => {
  await enterCombined(); await newWork(); await pick(deviceKey(devices[1]!)); await load();
  const idea = kind === "idea";
  await input("What do you need?", "Packing list");
  await press("More options"); await press("How to help · Auto"); await pick(idea ? "idea" : "bad-option");
  expect(writes()).toEqual([]);
  await jump(idea ? "Save idea" : "Send");
  expect(writes()).toEqual([["B", expect.objectContaining({ op: idea ? "saveEntry" : "submit", text: "Packing list" })]]);
  expect(messages()).toContain(idea ? "Idea saved on Studio B" : "Studio B received your request");
  await jump("Dismiss");
  expect(messages()).not.toMatch(/received your request|Idea saved on/);
});

test("an automatic suggestion belongs only to the chosen computer and expires with its pairing", async () => {
  for (const id of ["A", "B"]) {
    host(id).data.decider = { enabled: true, revision: 3 };
    host(id).data.autoIntent = true;
  }
  await enterCombined(); await newWork(); await pick(deviceKey(devices[1]!)); await load();
  await input("What do you need?", "Only for B");
  const b = host("B");
  let resolve!: (reply: CouncilSnapshot) => void;
  b.councilRequest.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await press("Send");
  expect(b.councilRequest.mock.calls.at(-1)).toEqual(["B", expect.objectContaining({ op: "suggest", automatic: true, scopeId: "account-B", text: "Only for B" })]);
  expect(host("A").councilRequest.mock.calls.some(([, request]) => request.op === "suggest")).toBe(false);
  host("A").desktops = devices.filter(d => d.desktopId !== "B"); await rerender();
  await act(async () => resolve({ ...b.data, suggestion: { intent: "delegate", reason: "none", alternatives: [], decider: true } }));
  expect(writes()).toEqual([]);
});

test("a missing receipt keeps the draft open without claiming delivery", async () => {
  await enterCombined(); await newWork(); await pick(deviceKey(devices[1]!)); await load();
  await input("What do you need?", "Packing list");
  host("B").councilRequest.mockResolvedValueOnce(host("B").data);
  await jump("Send");
  expect(messages()).not.toContain("received your request");
  expect(field("What do you need?").props.value).toBe("Packing list");
  expect(action("Send").props.disabled).toBe(true);
});


test("a single question also has a clear next step and a shortcut to the activity list", async () => {
  host("A").desktops = devices.slice(0, 1);
  await enter(); expect(messages()).toContain("Today’s to-dos · 1");
  expect(byId("council-fleet-review")).toBeUndefined();
  await jump("Studio A · Decision A"); await press("Dusk. Warmer and more saturated."); await jump("Submit answer");
  expect(messages()).toContain("1 reply delivered");
  expect(messages()).not.toMatch(/Skipped|Unconfirmed|Snoozed/);
  await jump("View progress"); expect(tree.root.findAllByType(FleetBoard)[0]!.props.tab).toBe("activity");
  expect(writes()).toHaveLength(1);
});
