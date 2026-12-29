import { act } from "react-test-renderer";
import { AppState, ScrollView, TextInput } from "react-native";
import type { CouncilChatMessage, CouncilChatCard, CouncilWorkReturn } from "@future-os/remote-protocol";
import { api, field, input, messages, more, mount, mutations, pick, press, props, response, screen, settings, tab, tree, flush, mockRemote, update, setLanguage } from "./harness";
import { destination } from "../ChatDestination";
import { ChatRow } from "../ChatRow";
import { readJournal, slot, storageKey } from "../journal";
import { councilShotRequest } from "../../../../shot/mock/council";

const user: CouncilChatMessage = { id: "u", text: "List the missing pages", projectId: "atlas", role: "user", revision: 4, atMs: 1 };
const reply: CouncilChatMessage = { id: "a", text: "Pages 8 and 9 are missing", projectId: "atlas", role: "assistant", revision: 2, atMs: 2, replyTo: "u" };
function seed(...rows: CouncilChatMessage[]) {
  response.chat = { model: "", messages: rows, revision: 7, more: false };
}
async function tap(id: string) {
  const target = tree.root.findAll(p => p.props.testID === id && typeof p.props.onPress === "function")[0];
  if (!target) throw new Error(`Missing button: ${id}`);
  await act(async () => target.props.onPress());
}
const chat = "Chat message";
const send = "Send message";
const confirm = "Confirm and start work";
const rows = () => tree.root.findAllByType(ChatRow).map(x => x.props.message.id);

test("the first chat page allows drafting but only a full snapshot enables sending", async () => {
  seed(user);
  const status: typeof response = { ...response, chat: undefined, chatHome: true, agentAvailable: false, sessions: [], projects: [], entries: [] };
  let finish!: (value: typeof response) => void;
  const full = new Promise<typeof response>(resolve => { finish = resolve; });
  api.mockImplementation(async (_, request) => {
    if (request.op === "status") return status;
    if (request.op === "chatHistory") return { ...status, chat: response.chat };
    return full;
  });
  await mount(screen());
  expect(rows()).toEqual(["u"]);
  expect(messages()).not.toContain("The assistant is offline");
  await input(chat, "Keep typing");
  await press(send);
  expect(mutations()).toHaveLength(0);
  seed(user, reply);
  await act(async () => finish(response));
  expect(rows()).toEqual(["u", "a"]);
  expect(field(chat).props.value).toBe("Keep typing");
  await more("refresh");
  expect(api.mock.calls.filter(([, req]) => req.op === "chatHistory")).toHaveLength(1);
});

test("chat is first only on a capable computer, retains a multi-quote draft across board and orbit visits", async () => {
  seed(user, reply); await mount(screen());
  expect(rows()).toEqual(["u", "a"]);
  expect(tree.root.findAll(p => p.props.accessibilityRole === "tab" && typeof p.props.onPress === "function").map(p => p.props.testID)).toEqual([
    "council-tab-chat", "council-tab-today", "council-tab-projects", "council-tab-results",
  ]);
  await input(chat, "Double check"); await tap("chat-quote-u");
  const longPress = tree.root.findAllByType(ChatRow)[1]!.findAll(p => typeof p.props.onLongPress === "function")[0]!;
  await act(async () => longPress.props.onLongPress());
  await tap("chat-edit-a"); await input("Quoted text", "not an excerpt"); await press("Use excerpt");
  expect(field("Quoted text")).toBeDefined(); await input("Quoted text", "8 and 9"); await press("Use excerpt");
  await more("activity"); expect(messages()).toContain("Details and receipts"); await press("Back");
  await tab(1); expect(messages()).toContain("Which cover fits the spring issue?"); await tab(0);
  expect(field(chat).props.value).toBe("Double check");
  await press(send);
  expect(mutations()).toEqual([expect.objectContaining({ op: "chat", revision: 7, projectId: "atlas", text: "Double check", quotes: [
    { id: "u", revision: 4 }, { id: "a", revision: 2, excerpt: "8 and 9" },
  ] })]);
  expect(field(chat).props.value).toBe("");
});

test("historical search and around reads do not replace the live board; jump back, then quote by exact revision", async () => {
  seed(reply); response.chat!.more = true; response.chat!.before = 101;
  await mount(screen()); await input(chat, "Check the index too"); await press("Search history");
  await input("Keywords", "missing"); await input("Date", "2026-12-25"); await pick("Project · All projects", "atlas");
  const history = { ...response, projects: [], entries: [], chat: { ...response.chat!, automatic: true as const, routing: true as const, revision: 1, messages: [user], more: false } };
  api.mockResolvedValueOnce(history); await press("Search");
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "chatHistory", day: "2026-12-25", query: "missing", projectId: "atlas", scopeId: "shot" });
  api.mockResolvedValueOnce(history); await press("View in chat");
  expect(api.mock.calls.at(-1)?.[1]).toEqual({ op: "chatHistory", scopeId: "shot", around: "u" });
  expect(rows()).toEqual(["u"]); await tap("chat-quote-u"); await press("Return to previous position");
  expect(field("Keywords").props.value).toBe("missing"); await press("Close");
  expect(rows()).toEqual(["a"]); api.mockResolvedValueOnce(history); await press("Earlier messages");
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "chatHistory", before: 101 });
  expect(rows()).toEqual(["u", "a"]);
  await tap("chat-jump-a-u"); expect(tree.root.findAllByType(ChatRow)[0]!.props.highlighted).toBe(true);
  await press("Back"); expect(props.onBack).not.toHaveBeenCalled(); await press(send);
  expect(mutations()[0]).toMatchObject({ op: "chat", revision: 7, quotes: [{ id: "u", revision: 4 }], text: "Check the index too" });
  expect(mutations()[0]).not.toHaveProperty("automatic");
  expect(mutations()[0]).not.toHaveProperty("routing");
});

test("routing needs both capabilities on the live writer, even after drafting", async () => {
  seed(); response.chat = { ...response.chat!, automatic: true, routing: true };
  await mount(screen());
  expect(messages()).toContain("work records"); expect(messages()).toContain("excerpts");
  await input(chat, "Continue the index"); await press(send);
  expect(mutations()[0]).toMatchObject({ op: "chat", automatic: true, routing: true, revision: 7 });
  await input(chat, "One more"); seed(); response.chat!.routing = true; await more("refresh");
  expect(messages()).not.toContain("work records"); await press(send);
  expect(mutations()[1]).not.toHaveProperty("routing"); expect(mutations()[1]).not.toHaveProperty("automatic");
});

const work = (phase: CouncilWorkReturn["phase"]): CouncilWorkReturn => ({ workId: "proof", phase, deliveryRegistered: false, verified: false });
test("renders chat message Markdown instead of raw markers", async () => {
  seed(
    { ...user, text: "**Compare** `both` covers" },
    { ...reply, replyTo: undefined, text: "现在时间是 **21:43**。\n\n### 小标题" },
  );
  await mount(screen());
  expect(messages()).toContain("Compare");
  expect(messages()).toContain("21:43");
  expect(messages()).toContain("小标题");
  expect(messages()).not.toContain("**");
  expect(messages()).not.toContain("`");
  expect(messages()).not.toContain("###");
});
test("a queued task keeps polling through running and stops at an unverified end without resending", async () => {
  const before = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  try {
    seed({ ...user, workReturn: work("queued") }); await mount(screen());
    expect(messages()).toContain("Queued");
    for (const phase of ["running", "ended"] as const) {
      seed({ ...user, state: "pending", workReturn: work(phase) });
      await act(async () => { jest.advanceTimersByTime(4100); });
      expect(messages()).toContain(phase === "running" ? "Running" : "Ended · Not verified");
    }
    const reads = api.mock.calls.length;
    await act(async () => { jest.advanceTimersByTime(4100); });
    expect(api.mock.calls).toHaveLength(reads); expect(mutations()).toEqual([]);
  } finally { Object.defineProperty(AppState, "currentState", before); }
});

test("a receipt or inconsistent delivery flags never count as verified work", async () => {
  response.receipts = [{ requestId: "submit", status: "accepted", entryId: "proof" }];
  seed(user); await mount(screen());
  for (const [phase, deliveryRegistered, verified, label] of [
    ["verified", false, true, "Ended · Not verified"], ["delivered", false, false, "Ended · Not verified"],
    ["verified", true, false, "Delivered"], ["verified", true, true, "Verified"],
    ["rework", false, false, "Rework"], ["failed", false, false, "Failed"],
    ["cancelled", false, false, "Cancelled"], ["blocked", false, false, "Blocked"],
  ] as const) {
    seed({ ...user, workReturn: { ...work(phase), deliveryRegistered, verified } }); await more("refresh");
    expect(messages()).toContain(label);
    if (label !== "Verified") expect(messages()).not.toContain("Verified");
  }
  expect(mutations()).toEqual([]);
});

test("only the original turn reports committed choices and plain file names; delivery is not verification", async () => {
  const workReturn = { ...work("delivered"), deliveryRegistered: true, decisions: [{ title: "Edition", selected: ["Web", "Print"] }],
    files: [{ name: "/private/alpha.pdf", digest: "secret-digest" }, { name: "C:\\private\\beta.pdf" }] };
  seed({ ...user, workReturn, cards: [{ kind: "work", id: "proof", title: "Details" }] }, { ...reply, workReturn: { ...work("verified"), deliveryRegistered: true, verified: true } });
  await mount(screen());
  expect(messages()).toContain("Delivered"); expect(messages()).not.toContain("Verified");
  expect(messages()).not.toContain("alpha.pdf"); expect(messages()).not.toContain("Details");
  await tap("chat-work-details-u");
  for (const text of ["Edition", "Web", "Print", "alpha.pdf", "beta.pdf", "Details"]) expect(messages()).toContain(text);
  expect(messages()).not.toMatch(/private|secret-digest/); expect(mutations()).toEqual([]);
  await tap("chat-card-work-proof"); expect(messages()).toContain("Spring page proofs");
});

test("a live question remains directly actionable while the work link stays folded", async () => {
  seed({ ...user, workReturn: work("waiting"), cards: [
    { kind: "brief", id: "cover-1", sessionId: "cover", title: "Which cover?" },
    { kind: "work", id: "proof", title: "Other link" },
  ] });
  await mount(screen()); expect(messages()).toContain("Which cover?"); expect(messages()).not.toContain("Other link");
  await tap("chat-card-brief-cover-1"); expect(messages()).toContain("Submit answer"); expect(mutations()).toEqual([]);
});

test("a permission request opens only its host card, not an inferred destination or an approval", async () => {
  response.sessions[1]!.status = "approval";
  seed({ ...user, workReturn: work("approval"), cards: [{ kind: "session", id: "press", sessionId: "press", projectId: "atlas", title: "Print proof" }] });
  await mount(screen()); expect(messages()).toContain("Needs permission");
  await tap("chat-card-session-press"); expect(props.onOpenSession).toHaveBeenCalledWith("press"); expect(mutations()).toEqual([]);
});

test("an outstanding model turn does not block the next; refresh polls for independent replies without replay", async () => {
  const before = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  try {
    seed({ ...user, state: "pending" }); await mount(screen());
    await input(chat, "A second task"); await press(send);
    expect(mutations()).toHaveLength(1);
    seed(user, reply); await act(async () => { jest.advanceTimersByTime(4100); });
    expect(rows()).toEqual(["u", "a"]); expect(mutations()).toHaveLength(1);
  } finally { Object.defineProperty(AppState, "currentState", before); }
});

test("an uncertain receipt keeps text and references on this pairing and never replays", async () => {
  seed(user); await mount(screen()); await tap("chat-quote-u"); await input(chat, "Do not lose");
  api.mockRejectedValueOnce(new Error("timeout")); await press(send);
  expect(messages()).toContain("Will not resend"); await more("refresh");
  expect(field(chat).props.value).toBe("Do not lose"); await press(send);
  const journal = await readJournal(storageKey("mac", "shot"));
  expect(journal.drafts[slot("chat", "pair")]).toMatchObject({ text: "Do not lose", chatQuotes: [{ id: "u", revision: 4 }] });
  expect(journal.pending).toHaveLength(1); expect(mutations()).toHaveLength(1);
  const old = mockRemote.desktops;
  try {
    mockRemote.desktops = [{ ...old[0]!, pairId: "new" }]; await update(); await flush(); await flush();
    expect(field(chat).props.value).toBe("");
  } finally { mockRemote.desktops = old; }
});

test("main model setting writes only the host chat revision and can revert to default", async () => {
  seed(); response.models = ["future/main"]; await mount(settings());
  response.chat = { ...response.chat!, model: "future/main", revision: 8 };
  await pick("Main model · Computer default", "future/main");
  expect(mutations()).toEqual([{ op: "setChatModel", scopeId: "shot", model: "future/main", revision: 7, requestId: expect.any(String) }]);
  await pick("Main model · future/main", "");
  expect(mutations()[1]).toMatchObject({ op: "setChatModel", scopeId: "shot", model: "", revision: 8 });
  expect(response.policy.coordinatorModel).toBe("");
});

test("delegate card uses the original request and its original quotes, never the AI text or the newer draft", async () => {
  const card: CouncilChatCard = { id: user.id, kind: "delegate", title: "Untrusted model text" };
  const original = { ...user, quotes: [{ id: "before", revision: 5, excerpt: "No print" }] };
  seed(original, { ...reply, cards: [card] }); response.chat!.automatic = true;
  await mount(screen()); await input(chat, "Different task");
  await tap("chat-card-delegate-u"); expect(mutations()).toEqual([]); await press("Back");
  await tap("chat-card-delegate-u"); expect(mutations()).toEqual([]); await press(confirm);
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", chatSource: user.id, projectId: "atlas", text: user.text, chatQuotes: original.quotes, intent: "delegate" })]);
  expect(field(chat).props.value).toBe("Different task");
});

test("historical proposal checks its original and complete quote before allowing one explicit handoff", async () => {
  const card: CouncilChatCard = { kind: "delegate", id: user.id, title: "Proposal" };
  seed({ ...reply, cards: [card] }); await mount(screen());
  const original = { ...user, quotes: [{ id: "q", revision: 3 }] };
  api.mockResolvedValueOnce({ ...response, chat: { ...response.chat!, messages: [original] } });
  api.mockResolvedValueOnce({ ...response, chat: { ...response.chat!, messages: [{ ...user, id: "q", revision: 3, text: "Only compare" }] } });
  await tap("chat-card-delegate-u");
  expect(messages()).toContain("Only compare");
  expect(api.mock.calls.slice(-2).map(([, req]) => req)).toEqual(["u", "q"].map(around => ({ op: "chatHistory", scopeId: "shot", around })));
  expect(mutations()).toEqual([]); await press(confirm);
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", chatSource: "u", chatQuotes: original.quotes })]);
});

test("quotes may not cross a project boundary; a foreign history result cannot populate the thread", async () => {
  seed(user, { ...reply, projectId: "other" }); await mount(screen());
  await tap("chat-quote-u"); await tap("chat-quote-a");
  expect(messages()).toContain("Use quotes from one project only");
  const journal = await readJournal(storageKey("mac", "shot"));
  expect(journal.drafts[slot("chat", "pair")]?.chatQuotes).toEqual([{ id: "u", revision: 4 }]);
  await press("Search history"); await input("Keywords", "outside");
  api.mockResolvedValueOnce({ ...response, scopeId: "other", chat: { ...response.chat!, messages: [{ ...user, text: "Wrong computer" }] } });
  await press("Search"); expect(messages()).not.toContain("Wrong computer"); expect(mutations()).toEqual([]);
});

test("one arrow sends both questions and work through automatic chat, with an optional project and exact quotes", async () => {
  seed(user, reply); response.chat!.automatic = true; await mount(screen());
  expect(field(chat).props.placeholder).toContain("Get answers or start a task");
  const controls = () => tree.root.findAll(n => typeof n.props.onPress === "function").map(n => n.props.accessibilityLabel);
  expect(controls()).not.toContain("Change project");
  await input(chat, "What is missing?"); await press(send);
  expect(mutations()).toEqual([{ op: "chat", automatic: true, text: "What is missing?", revision: 7, scopeId: "shot", requestId: expect.any(String) }]);
  await pick("Choose project", "atlas"); expect(controls()).toContain("Change project");
  await tap("chat-quote-a"); await input(chat, "Prepare an index");
  expect(controls()).not.toContain("Delegate directly"); expect(controls()).not.toContain("Choose intent");
  await press(send);
  expect(mutations()).toHaveLength(2);
  expect(mutations()[1]).toMatchObject({ op: "chat", automatic: true, revision: 7, projectId: "atlas", text: "Prepare an index", quotes: [{ id: "a", revision: 2 }] });
  expect(field(chat).props.value).toBe(""); expect(controls()).not.toContain("Change project");
});

test("the empty chat explains work only when this host advertises it, and a refresh can withdraw it", async () => {
  setLanguage("zh"); seed(); response.chat!.automatic = true; await mount(screen());
  expect(field("对话消息").props.placeholder).toContain("开工"); expect(messages()).toContain("帮我写周报");
  await input("对话消息", "帮我写周报"); seed(); await pick("更多", "refresh");
  expect(messages()).toContain("确认后才会开工"); expect(field("对话消息").props.placeholder).not.toContain("开工");
  await press("发送消息");
  expect(mutations()).toEqual([expect.objectContaining({ op: "chat", text: "帮我写周报" })]);
  expect(mutations()[0]).not.toHaveProperty("automatic");
});

test("demo opens the exact brief and verified artifact, back preserves draft and scroll container without mutations", async () => {
  api.mockImplementation(councilShotRequest(false, "?council=1&chatDemo=1")); await mount(screen());
  const thread = () => tree.root.findAllByType(ScrollView).find(node => node.props.testID === "chat-thread");
  const original = thread(); await input(chat, "Continue here"); await tap("chat-card-brief-cover-1");
  expect(messages()).toContain("Submit answer"); await press("Back"); await tap("chat-card-result-proof");
  expect(messages()).toContain("As the mist lifts"); await press("Back");
  expect(thread()).toBe(original); expect(field(chat).props.value).toBe("Continue here"); expect(mutations()).toEqual([]);
});

test("session cards open only that conversation; returning restores the thread offset, draft, and permission reminder", async () => {
  response.sessions[1]!.status = "approval";
  seed(user, { ...reply, cards: [{ kind: "session", id: "press", sessionId: "press", projectId: "atlas", title: "Original" }] });
  props.onOpenSession.mockImplementation(async (id: string) => { mockRemote.selectedSessionId = id; });
  await mount(screen()); await input(chat, "Keep my place");
  const scroll = tree.root.findAllByType(ScrollView).find(item => item.props.testID === "chat-thread")!;
  act(() => scroll.props.onScroll({ nativeEvent: { contentOffset: { y: 187 }, layoutMeasurement: { height: 200 }, contentSize: { height: 900 } } }));
  await tap("chat-card-session-press"); expect(props.onOpenSession).toHaveBeenCalledWith("press");
  await press("Back to Council"); await act(async () => { jest.advanceTimersByTime(32); });
  expect(scroll.instance.scrollTo).toHaveBeenCalledWith({ y: 187, animated: false });
  expect(field(chat).props.value).toBe("Keep my place"); expect(messages()).toContain("need permission. Review in To-dos");
  expect(mutations()).toEqual([]);
});

test("stale or ambiguous links never redirect to another object, session, question, or revision", async () => {
  seed(user); const live = { kind: "brief", id: "cover-1", sessionId: "cover", title: "Title", projectId: "atlas" } as const;
  const result = { ...live, kind: "result", id: "proof", sessionId: "press", revision: 2, runId: "proof-run", buildId: "r3" } as const;
  expect(destination(response, live)?.page).toBe("focus"); expect(destination(response, result)?.page).toBe("entry");
  for (const card of [{ ...live, runId: "old" }, { ...live, id: "missing" }, { ...live, projectId: "other" }, { ...result, artifactId: "stale" },
    { ...result, buildId: "r1" }, { ...result, revision: 1 }, { ...result, sessionId: "cover" }, { ...result, runId: "old" }]) expect(destination(response, card)).toBeUndefined();
  response.sessions.push(response.sessions[0]!); expect(destination(response, live)).toBeUndefined();
  seed({ ...reply, cards: [live] }); setLanguage("zh"); await mount(screen()); await tap("chat-card-brief-cover-1");
  expect(messages()).toContain("无法打开这个版本"); expect(tree.root.findAllByType(TextInput).some(x => x.props.accessibilityLabel === "补充说明（可不填）")).toBe(false);
  expect(mutations()).toEqual([]);
});
