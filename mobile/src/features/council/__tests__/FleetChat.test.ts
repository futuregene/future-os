import { field, flush, input, messages, mockRemote, mount, press, props, tree } from "./harness";
import { createContext, createElement, useContext } from "react";
import { AppState, Keyboard } from "react-native";
import { act } from "react-test-renderer";
import type { CouncilChatMessage, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { councilScene } from "../../../../shot/mock/council";
import { CouncilScreen } from "../CouncilScreen";
import { ChatRow } from "../ChatRow";
import { readerKey } from "../reader";

const remote = jest.requireMock<typeof import("../../../remote/RemoteContext")>("../../../remote/RemoteContext");
const context = createContext("A");
const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const devices = ["A", "B"].map(desktopId => ({ desktopId, name: `Desk ${desktopId}`, pairId: `pair-${desktopId}` }));
const screen = () => createElement(CouncilScreen, { ...props, all: true, desktopId: "A" });
const load = async () => { await flush(); await flush(); await flush(); };
const enter = async () => {
  await mount(screen()); await load();
  await press("More"); await pick("combined");
};
const rerender = async () => { await act(async () => tree.update(screen())); await load(); };
const click = async (label: string) => { await press(label); await load(); };
const pick = async (value: string) => {
  const sheet = tree.root.findByType(SelectionSheet).props;
  await act(async () => { sheet.onClose(); sheet.onSelect(value); }); await load();
};
const recipient = async (id: string) => { await press("Choose a computer"); await pick(readerKey(id, `pair-${id}`, `account-${id}`)); };
const rows = () => tree.root.findAllByType(ChatRow);
const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0]!;
function desk(id: string) {
  const data = councilScene(false);
  data.scopeId = `account-${id}`;
  data.projects[0]!.name = `Garden ${id}`;
  const start = id === "A" ? 10 : 5;
  const old: CouncilChatMessage = { id: "old", revision: 4, role: "user", atMs: start - 5, text: `Earlier ${id}` };
  data.chat = { revision: 3, model: "", more: true, before: start, messages: [
    { id: "one", revision: 1, role: "user", atMs: start, text: `Question ${id}` },
    { id: "two", revision: 2, role: "assistant", atMs: start + 8, text: `Answer ${id}`, replyTo: "one", quotes: [{ id: old.id, revision: old.revision }],
      cards: [{ kind: "project", id: "atlas", title: `Garden ${id}` }, { kind: "delegate", id: "one", title: `Untrusted ${id}` }] },
  ] };
  const respond = async (target: string, req: CouncilRequest): Promise<CouncilSnapshot> => {
    if (target !== id || (req.op !== "status" && req.scopeId !== data.scopeId)) throw new Error("COUNCIL_SCOPE");
    if (req.op === "chatHistory") return { ...data, chat: { ...data.chat!, messages: [old], more: false } };
    if (req.op === "chat" || req.op === "submit") return { ...data, receipt: { requestId: req.requestId, status: req.op === "chat" ? "saved" : "accepted" } };
    return data;
  };
  return { ...mockRemote, data, desktops: devices, activeDesktopId: "A", councilRequest: jest.fn(respond), respond };
}
let machines: Record<string, ReturnType<typeof desk>>;
const host = (id: string) => machines[id]!;
const writes = () => Object.values(machines).flatMap(m => m.councilRequest.mock.calls.filter(([, req]) => "requestId" in req));
const reads = (id: string) => host(id).councilRequest.mock.calls.filter(([, r]) => r.op === "chatHistory");
beforeEach(() => {
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  machines = { A: desk("A"), B: desk("B") };
  jest.spyOn(remote, "DesktopScope").mockImplementation(({ desktopId, children }) => createElement(context.Provider, { value: desktopId }, children));
  jest.spyOn(remote, "useRemoteControls").mockImplementation(function useScoped() { return host(useContext(context)) as unknown as ReturnType<typeof remote.useRemoteControls>; });
});
afterEach(() => Object.defineProperty(AppState, "currentState", initial));

test("a focused phone chat has one host label, no second toolbar, and search in More", async () => {
  await mount(screen()); await load();
  expect(messages().match(/Desk A/g)).toHaveLength(1);
  expect(button("Search messages")).toBeUndefined();
  expect(button("Choose a computer")).toBeUndefined();
  await press("More");
  expect(tree.root.findByType(SelectionSheet).props.options).toContainEqual(expect.objectContaining({ value: "search" }));
  await pick("search");
  expect(field("Search history")).toBeDefined();
  expect(writes()).toEqual([]);
});

test("the keyboard gives chat the tab bar space without resetting the active draft", async () => {
  const keyboard = jest.spyOn(Keyboard, "addListener");
  const tabs = () => tree.root.findAll(node => node.props.accessibilityRole === "tab" && typeof node.props.onPress === "function");
  await mount(screen()); await load();
  await input("Chat message", "Keep this");
  expect(tabs()).toHaveLength(4);
  act(() => { for (const [name, fn] of keyboard.mock.calls) if (name === "keyboardDidShow") fn({ endCoordinates: { height: 275 } } as never); });
  expect(tabs()).toHaveLength(0);
  expect(field("Chat message").props.value).toBe("Keep this");
  act(() => { for (const [name, fn] of keyboard.mock.calls) if (name === "keyboardDidHide") fn({} as never); });
  expect(tabs()).toHaveLength(4);
  expect(writes()).toEqual([]);
});

test("by default the header, chat and send target use the same computer, even after changing it", async () => {
  await mount(screen()); await load();
  expect(rows().map(r => r.props.host)).toEqual(["Desk A", "Desk A"]);
  expect(field("Chat message").props.placeholder).toBe("Message Desk A");
  expect(button("Choose a computer")).toBeUndefined();
  await input("Chat message", "Only on A");
  const send = button("Send to Desk A").props.onPress;
  await press("Choose computer"); await pick(JSON.stringify(["B", "pair-B"]));
  expect(rows().map(r => r.props.host)).toEqual(["Desk B", "Desk B"]);
  expect(field("Chat message").props.value).toBe("");
  await act(async () => send()); expect(writes()).toEqual([]);
  await input("Chat message", "Only on B"); await click("Send to Desk B");
  expect(writes()).toEqual([["B", expect.objectContaining({ text: "Only on B" })]]);
});

test("the merged timeline is chronological, targets are explicit and a quote cannot cross computers", async () => {
  await enter();
  expect(rows().map(r => r.props.message.text)).toEqual(["Question B", "Question A", "Answer B", "Answer A"]);
  expect(field("Chat message")).toBeUndefined();
  await click("Quote · Question B"); await click("Quote · Answer B");
  expect(rows().map(r => r.props.selected)).toEqual([true, false, true, false]);
  await click("Quote · Answer A"); expect(messages()).toContain("Quotes stay on one computer");
  await click("Edit quote 2"); await input("Quoted text", "Answer"); await click("Use excerpt");
  await input("Chat message", "Only for B");
  await recipient("A"); expect(field("Chat message").props.value).toBe("");
  await recipient("B"); expect(field("Chat message").props.value).toBe("Only for B");
  const send = button("Send to Desk B").props.onPress;
  await act(async () => { send(); send(); }); await load();
  expect(writes()).toEqual([["B", expect.objectContaining({ op: "chat", revision: 3, scopeId: "account-B", text: "Only for B",
    quotes: [{ id: "one", revision: 1 }, { id: "two", revision: 2, excerpt: "Answer" }] })]]);
  expect(field("Chat message").props.value).toBe("");
  await input("Chat message", "Second turn"); await click("Send to Desk B");
  expect(writes()).toHaveLength(2);
});

test("per-reader cursors, original jump and return keep colliding links on the source", async () => {
  await enter(); await click("Jump to original · Question B");
  expect(rows().filter(r => r.props.highlighted).map(r => r.props.message.text)).toEqual(["Question B"]);
  await click("Return"); await click("Earlier messages");
  expect(reads("A")).toEqual([["A", expect.objectContaining({ before: 10 })]]);
  expect(reads("B")).toEqual([["B", expect.objectContaining({ before: 5 })]]);
  expect(rows().slice(0, 2).map(r => r.props.message.text)).toEqual(["Earlier B", "Earlier A"]);
  await click("Jump to original · Earlier B"); await click("Return");
  await click("Quote · Earlier A"); await click("Go to quote 1");
  expect(rows().filter(r => r.props.highlighted).map(r => r.props.message.text)).toEqual(["Earlier A"]);
  await click("Back"); await click("Edit quote 1"); await click("Back");
  expect(props.onBack).not.toHaveBeenCalled();
  await input("Chat message", "Reply"); await click("Send to Desk A");
  expect(writes()).toEqual([["A", expect.objectContaining({ quotes: [{ id: "old", revision: 4 }] })]]);
});

test("search text goes to one computer only; an around-window can be quoted without losing the search", async () => {
  await enter(); await press("More"); await pick("search"); await pick(readerKey("B", "pair-B", "account-B"));
  await input("Search history", "Earlier"); await click("Search"); await click("Earlier B");
  expect(reads("A")).toEqual([]);
  expect(reads("B")).toEqual([["B", expect.objectContaining({ query: "Earlier" })], ["B", expect.objectContaining({ around: "old" })]]);
  await click("Quote · Earlier B"); await click("Return");
  expect(field("Search history").props.value).toBe("Earlier"); await click("Back to chat");
  await input("Chat message", "Look here"); await click("Send to Desk B");
  expect(writes()).toEqual([["B", expect.objectContaining({ quotes: [{ id: "old", revision: 4 }] })]]);
});

test("uncertain delivery survives remount; a re-pair cannot inherit it or use old send handlers", async () => {
  await enter(); await recipient("B"); await input("Chat message", "Keep draft");
  const stale = button("Send to Desk B").props.onPress;
  host("B").councilRequest.mockRejectedValueOnce(new Error("offline"));
  await click("Send to Desk B"); await recipient("A"); await recipient("B");
  expect(field("Chat message").props.value).toBe("Keep draft");
  expect(button("Send to Desk B").props.disabled).toBe(true);
  host("A").desktops = host("B").desktops = [devices[0]!, { ...devices[1]!, pairId: "replacement" }];
  await rerender(); await act(async () => stale());
  await press("Choose a computer"); await pick(readerKey("B", "replacement", "account-B"));
  expect(field("Chat message").props.value).toBe("");
  expect(writes()).toHaveLength(1);
});

test("a remote bound to a replacement pairing cannot supply messages or receive a write for the old pairing", async () => {
  host("B").desktops = [devices[0]!, { ...devices[1]!, pairId: "replacement" }];
  await mount(screen()); await load();
  expect(rows().map(r => r.props.host)).toEqual(["Desk A", "Desk A"]);
  await press("Choose computer"); await pick(JSON.stringify(["B", "pair-B"]));
  expect(field("Chat message").props.placeholder).toBe("Message Desk A"); expect(writes()).toEqual([]);
  expect(host("B").councilRequest.mock.calls.every(([, req]) => req.op === "status")).toBe(true);
});

test("old controls and a late history reply are inert after a settings epoch change", async () => {
  await enter(); await recipient("B"); await input("Chat message", "Private");
  const oldSend = button("Send to Desk B").props.onPress, oldQuote = button("Quote · Answer B").props.onPress;
  let resolve!: (view: CouncilSnapshot) => void;
  host("B").councilRequest.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await press("Earlier messages");
  const prior = await host("B").respond("B", { op: "chatHistory", scopeId: "account-B" });
  host("B").data.scopeId = "another"; host("B").desktopSettingsRevision++;
  await rerender(); await act(async () => { resolve(prior); oldSend(); oldQuote(); }); await load();
  expect(messages()).not.toContain("Earlier B"); expect(field("Chat message")).toBeUndefined();
  expect(writes()).toEqual([]);
});

test("cards visit the actual pairing without automatic actions and return to the same chat draft", async () => {
  await enter(); await recipient("A"); await input("Chat message", "Still A");
  await click("Project · Garden B"); expect(tree.root.findByProps({ testID: "fleet-destination" }).props.children).toBe("Desk B");
  expect(messages()).toContain("Memory"); await click("Back");
  expect(field("Chat message").props.value).toBe("Still A");
  await click("Review delegation · Untrusted B"); expect(writes()).toEqual([]);
  expect(messages()).toContain("Question B"); await click("Confirm and start work");
  expect(writes()).toEqual([["B", expect.objectContaining({ op: "submit", text: "Question B" })]]);
});

test("automatic chat follows the recipient, not the active computer, the previous writer or a stored draft", async () => {
  host("B").data.chat!.automatic = true;
  host("B").data.chat!.messages[1]!.projectId = "atlas";
  await enter(); expect(button("New work")).toBeUndefined();
  await recipient("B"); expect(field("Chat message").props.placeholder).toContain("start a task");
  await press("Choose project");
  expect(tree.root.findByType(SelectionSheet).props.options.map((o: { value: string }) => o.value)).toEqual(["", "atlas"]);
  await pick("atlas"); expect(button("Change project").props.accessibilityValue.text).toBe("Garden B");
  await click("Quote · Question B"); expect(messages()).toContain("Choose messages from one project");
  await click("Quote · Answer B"); await input("Chat message", "Prepare an index");
  const previous = button("Send to Desk B").props.onPress;
  await recipient("A"); expect(field("Chat message").props.placeholder).toBe("Message Desk A");
  expect(button("Change project")).toBeUndefined();
  await act(async () => previous()); expect(writes()).toEqual([]);
  await input("Chat message", "Is it ready?"); await click("Send to Desk A");
  expect(writes()).toEqual([["A", expect.objectContaining({ op: "chat", scopeId: "account-A", text: "Is it ready?" })]]);
  expect(writes()[0]![1]).not.toHaveProperty("automatic");
  await recipient("B"); await click("Send to Desk B");
  expect(writes()).toHaveLength(2);
  expect(writes()[1]).toEqual(["B", expect.objectContaining({ op: "chat", automatic: true, scopeId: "account-B", revision: 3,
    projectId: "atlas", text: "Prepare an index", quotes: [{ id: "two", revision: 2 }] })]);
});

test("routing and fast work polls stay on the capable recipient despite colliding message IDs", async () => {
  const a = host("A").data.chat!, b = host("B").data.chat!;
  a.automatic = b.automatic = true; b.routing = true;
  b.messages[0]!.workReturn = { workId: "proof", phase: "running", verified: false, deliveryRegistered: false };
  await enter(); await recipient("B");
  const snapshots = (id: string) => host(id).councilRequest.mock.calls.filter(([, req]) => req.op === "snapshot").length;
  const countA = snapshots("A"), countB = snapshots("B");
  await act(async () => { jest.advanceTimersByTime(3500); }); await load();
  expect(snapshots("A")).toBe(countA); expect(snapshots("B")).toBe(countB + 1);
  await input("Chat message", "Continue"); await click("Send to Desk B");
  expect(writes()).toEqual([["B", expect.objectContaining({ op: "chat", automatic: true, routing: true, scopeId: "account-B" })]]);
  await recipient("A"); await input("Chat message", "New request"); await click("Send to Desk A");
  const request = writes().find(([id]) => id === "A")![1];
  expect(request).toMatchObject({ op: "chat", automatic: true, scopeId: "account-A" }); expect(request).not.toHaveProperty("routing");
});

test("a pending answer never blocks a separate turn; only its own computer polls for replies", async () => {
  const chat = host("B").data.chat!;
  chat.messages[0]!.state = "pending";
  await enter(); await recipient("B"); await input("Chat message", "Another topic"); await click("Send to Desk B");
  expect(writes()).toHaveLength(1);
  const snapshots = (id: string) => host(id).councilRequest.mock.calls.filter(([, req]) => req.op === "snapshot").length;
  const a = snapshots("A"), b = snapshots("B");
  host("B").councilRequest.mockResolvedValueOnce({ ...host("B").data, chat: {
    ...chat, messages: [...chat.messages.slice(1), { id: "third", role: "assistant", atMs: 35, text: "Earlier answer", revision: 1 }],
  } });
  await act(async () => { jest.advanceTimersByTime(3_500); }); await load();
  expect(snapshots("A")).toBe(a); expect(snapshots("B")).toBeGreaterThan(b);
  expect(messages()).toContain("Earlier answer"); expect(writes()).toHaveLength(1);
});

test("a mixed fleet keeps the old wall and Running, but a legacy machine cannot receive chats", async () => {
  delete host("B").data.chat;
  host("B").data.sessions[1]!.status = "approval";
  await enter(); expect(rows().map(r => r.props.host)).toEqual(["Desk A", "Desk A"]);
  expect(messages()).toContain("Permission needed: 1");
  await press("Choose a computer");
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([{ value: readerKey("A", "pair-A", "account-A"), label: "Desk A" }]);
  await pick(readerKey("B", "pair-B", "account-B")); expect(field("Chat message")).toBeUndefined();
  await press("More"); await pick("activity"); expect(messages()).toContain("Details and receipts"); await click("Back");
  expect(rows()).toHaveLength(2);
  await press("Choose computer"); await pick(JSON.stringify(["B", "pair-B"]));
  expect(rows()).toHaveLength(0);
  expect(messages()).toContain("Needs permission");
  expect(button("Desk B · Which cover fits the spring issue?")).toBeDefined();
  expect(writes()).toEqual([]);
});

test("a removed recipient cannot silently redirect or reuse an open search on the only remaining computer", async () => {
  await enter(); await recipient("B"); await press("More"); await pick("search"); await input("Search history", "Only B");
  const search = button("Search").props.onPress;
  host("A").desktops = [devices[0]!]; await rerender(); await act(async () => search());
  expect(field("Chat message")).toBeUndefined(); expect(reads("B")).toEqual([]); expect(reads("A")).toEqual([]);
  expect(rows().map(r => r.props.host)).toEqual(["Desk A", "Desk A"]);
});

test("a stored quote whose source changed blocks send until removed", async () => {
  await enter(); await click("Quote · Question B"); await input("Chat message", "Hold");
  host("B").data.chat!.messages[0]!.revision++;
  await press("More"); await pick("refresh");
  expect(button("Send to Desk B").props.disabled).toBe(true);
  await click("Remove quote 1"); expect(button("Send to Desk B").props.disabled).toBe(false);
  expect(writes()).toEqual([]);
});
