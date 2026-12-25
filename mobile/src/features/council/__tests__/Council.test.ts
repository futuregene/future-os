import { createElement, useEffect } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Switch, Text, TextInput } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { councilScene } from "../../../../shot/mock/council";
import { CouncilScreen } from "../CouncilScreen";
import { CouncilEntryPoint, CouncilSettings } from "../Gate";
import { Action, Card } from "../ui";
import { AppAlert } from "../../../components/appAlerts";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { answerKey, currentQuestion, questions } from "../routes";
import { readJournal, reconcile, storageKey, type Journal } from "../journal";
import { needsAttention } from "../Duties";
import { useCouncil } from "../useCouncil";

let mockLanguage = "en";
let response: CouncilSnapshot;
let mockId = 0;
const mockRemote = {
  desktops: [{ desktopId: "mac", pairId: "pair", name: "Studio" }],
  workspaces: [], phase: "ready", desktopReadable: true, desktopOnline: true, desktopSettingsRevision: 1,
  capabilities: new Set<string>(), presence: { control: "active" },
  councilRequest: jest.fn<Promise<CouncilSnapshot>, [string, CouncilRequest]>(),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote, DesktopScope: ({ children }: { children: unknown }) => children }));
jest.mock("../../../remote/codec", () => ({ randomId: () => `id-${++mockId}` }));
jest.mock("react-i18next", () => ({ useTranslation: () => ({ i18n: { get language() { return mockLanguage; } } }) }));
jest.mock("react-native-safe-area-context", () => ({ useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }) }));
jest.mock("lucide-react-native", () => Object.fromEntries("ChevronDown ChevronRight ChevronLeft Ellipsis X Activity ArrowUp Folder Plus ScrollText RefreshCw Archive Mountain PackageOpen".split(" ").map(name => [name, name])));
let tree: ReactTestRenderer;
const api = mockRemote.councilRequest;
const messages = () => tree.root.findAllByType(Text).map(node => node.props.children).flat().join(" ");
const action = (label: string) => tree.root.findAllByType(Action).find(row => row.props.label === label)!;
const field = (label: string) => tree.root.findAllByType(TextInput).find(row => row.props.accessibilityLabel === label)!;
const flush = async () => { await act(async () => { jest.advanceTimersByTime(1); }); };
const mount = async (component: ReturnType<typeof createElement>) => {
  await act(async () => { tree = create(component); });
  await flush(); await flush();
};
const props = { desktopId: "mac", onBack: jest.fn(), onOpenSession: jest.fn(), onSwitch: jest.fn() };
beforeEach(async () => {
  jest.useFakeTimers();
  await AsyncStorage.clear();
  response = councilScene(false);
  mockLanguage = "en";
  mockRemote.capabilities = new Set(["council_v1"]);
  mockRemote.desktopOnline = mockRemote.desktopReadable = true;
  mockRemote.presence.control = "active";
  mockRemote.phase = "ready";
  api.mockReset().mockImplementation(async (_, request) => {
    if ("requestId" in request) return { ...response, receipt: { requestId: request.requestId, status: request.op === "answer" || request.op === "submit" ? "accepted" : "saved" } };
    return response;
  });
});
afterEach(() => {
  if (tree) act(() => tree.unmount());
  jest.restoreAllMocks();
  jest.useRealTimers();
});

test("old hosts, signed-out accounts and disabled accounts offer no navigation; the entry only probes status", async () => {
  mockRemote.capabilities.clear();
  const component = () => createElement(CouncilEntryPoint, { desktopId: "mac", onOpen: jest.fn() });
  await mount(component());
  expect(api).not.toHaveBeenCalled();
  mockRemote.capabilities.add("council_v1");
  for (const [signedIn, enabled, visible] of [[false, true, false], [true, false, false], [true, true, true]] as const) {
    response = { ...response, signedIn, enabled };
    mockRemote.desktopSettingsRevision++;
    await act(async () => tree.update(component()));
    await flush();
    expect(tree.root.findAllByProps({ testID: "open-council" }).length > 0).toBe(visible);
  }
  expect(api.mock.calls).toEqual(Array(3).fill(["mac", { op: "status" }]));
});

test("device settings explain sign-in in Chinese and only write an explicit scoped change", async () => {
  mockLanguage = "zh";
  response = { ...response, signedIn: false, enabled: false };
  await mount(createElement(CouncilSettings, { desktopId: "mac" }));
  expect(messages()).toContain("登录 FutureOS");
  expect(tree.root.findByType(Switch).props.disabled).toBe(true);
  response = { ...response, signedIn: true };
  await act(async () => action("刷新").props.onPress());
  await act(async () => tree.root.findByType(Switch).props.onValueChange(true));
  expect(api.mock.calls[2]).toEqual(["mac", { op: "enable", enabled: true, scopeId: "shot", requestId: expect.any(String) }]);
});

test("choosing does not send; explicit submit preserves the authoritative question, receiver, supplement and one receipt", async () => {
  await mount(createElement(CouncilScreen, props));
  expect(messages()).toContain("Which cover");
  await act(async () => action("Review →").props.onPress());
  const choice = tree.root.findAll(x => x.props.accessibilityRole === "radio" && typeof x.props.onPress === "function")[1]!;
  await act(async () => choice.props.onPress());
  await act(async () => field("Add a note").props.onChangeText("keep the title"));
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot"]);
  await act(async () => {
    const submit = action("Submit answer");
    expect(submit.props.disabled).toBeFalsy();
    submit.props.onPress(); submit.props.onPress();
  });
  expect(api.mock.calls.slice(2)).toEqual([["mac", { op: "answer", scopeId: "shot", requestId: expect.any(String), sessionId: "cover", questionId: "cover-1", selectedIds: ["dusk"], text: "keep the title" }]]);
  expect(messages()).toContain("Received 1");
  expect((await readJournal(storageKey("mac", "shot"))).drafts).toEqual({});
});

test("a version-bound feedback record is not a work request or verification", async () => {
  await mount(createElement(CouncilScreen, props));
  const result = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === "Spring page proofs"))!;
  await act(async () => result.props.onPress());
  await act(async () => field("Feedback · r3").props.onChangeText("page two"));
  await act(async () => action("Record feedback only").props.onPress());
  expect(api.mock.calls.slice(2)).toEqual([["mac", { op: "feedback", scopeId: "shot", requestId: expect.any(String), sourceId: "proof", revision: 2, buildId: "r3", text: "page two" }]]);
});

const press = async (label: string) => {
  const row = tree.root.findAll(x => x.props.accessibilityLabel === label && typeof x.props.onPress === "function")[0];
  if (!row) throw new Error(`Missing control: ${label}`);
  await act(async () => row.props.onPress());
};
test("the global input is only a local draft until a reviewed one-time assignment", async () => {
  await mount(createElement(CouncilScreen, props));
  await act(async () => field("Local draft").props.onChangeText("Plan a proof"));
  await press("Review target and content");
  await act(async () => field("Acceptance and limits (defaults to your instructions)").props.onChangeText("No printing"));
  expect(api.mock.calls).toHaveLength(2);
  await press("Send");
  expect(api.mock.calls[2]).toEqual(["mac", {
    scopeId: "shot", requestId: expect.any(String), op: "submit", intent: "delegate", phase: "implement", accept: "No printing", text: "Plan a proof",
  }]);
});

test("a missing preview can be requested from the original conversation without claiming a verification", async () => {
  await mount(createElement(CouncilScreen, props));
  const result = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === "Spring page proofs"))!;
  await act(async () => result.props.onPress());
  await press("Draft a preview request");
  expect(field("Explore together").props.value).toContain("build r3");
  expect(api.mock.calls).toHaveLength(2);
  await press("Send");
  expect(api.mock.calls[2]?.[1]).toMatchObject({ op: "submit", intent: "explore", sessionId: "press", projectId: "atlas", phase: "review", text: expect.stringContaining("r3") });
});

test("project preferences and shareable memory carry the explicit project and revision", async () => {
  await mount(createElement(CouncilScreen, props));
  await act(async () => tree.root.findAll(x => x.props.accessibilityRole === "tab" && typeof x.props.onPress === "function")[1]!.props.onPress());
  const project = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === "Trail journal"))!;
  await act(async () => project.props.onPress());
  await press("I lead");
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "participation", id: "atlas", revision: 1, participation: "lead" });
  await press("Memory");
  await flush();
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "snapshot", scopeId: "shot", projectId: "atlas" }]);
  await press("Add memory");
  await act(async () => field("Content").props.onChangeText("No automatic printing"));
  await act(async () => field("Source").props.onChangeText("review #1"));
  await press("Save shareable memory");
  // Mutations return an unscoped snapshot. Re-read just the named project's memory.
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "snapshot", scopeId: "shot", projectId: "atlas" }]);
  expect(api.mock.calls.at(-2)?.[1]).toMatchObject({ op: "saveMemory", memory: { projectId: "atlas", access: "shareable", text: "No automatic printing", source: "review #1", required: false } });
});

test("duty pause and freeze require a host-named confirmation before a versioned write", async () => {
  const alert = jest.spyOn(AppAlert, "alert").mockImplementation(() => {});
  await mount(createElement(CouncilScreen, props));
  const duty = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === "Preflight check"))!;
  await act(async () => duty.props.onPress());
  await press("Pause");
  expect(alert.mock.calls[0]?.[1]).toContain("Studio");
  expect(api.mock.calls).toHaveLength(2);
  await act(async () => alert.mock.calls[0]?.[2]?.[1]?.onPress?.());
  expect(api.mock.calls[2]?.[1]).toMatchObject({ op: "controlDuty", id: "watch", revision: 1, action: "pause" });
  await press("More");
  await act(async () => { const sheet = tree.root.findByType(SelectionSheet); sheet.props.onClose(); sheet.props.onSelect("policy"); });
  await press("Freeze policy");
  expect(alert.mock.calls[1]?.[1]).toBe("Studio");
  await act(async () => alert.mock.calls[1]?.[2]?.[1]?.onPress?.());
  expect(api.mock.calls[3]?.[1]).toMatchObject({ op: "savePolicy", policy: { ...response.policy, frozen: true } });
});

test("disconnect never enables a stale answer and revocation removes the entire cached view", async () => {
  await mount(createElement(CouncilScreen, props));
  await press("Review →");
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  await act(async () => tree.update(createElement(CouncilScreen, props)));
  await flush();
  expect(messages()).toContain("Offline");
  expect(action("Submit answer").props.disabled).toBeTruthy();
  await act(async () => field("Add a note").props.onChangeText("offline"));
  expect(api.mock.calls).toHaveLength(2);
  mockRemote.phase = "revoked";
  await act(async () => tree.update(createElement(CouncilScreen, props)));
  expect(messages()).toContain("Access revoked");
  expect(messages()).not.toContain("Which cover");
  expect((await readJournal(storageKey("mac", "shot"))).drafts[answerKey(questions(response)[0]!)]?.text).toBe("offline");
});

let controller: ReturnType<typeof useCouncil>;
const check = async () => {};
function Harness({ online = true }: { online?: boolean }) {
  const current = useCouncil("mac", "shot", online, api, undefined, check);
  useEffect(() => { controller = current; }, [current]);
  return null;
}
const answer = { op: "answer" as const, sessionId: "cover", questionId: "cover-1", selectedIds: ["pine"], text: "hold" };
test("lost reply survives restart: reconcile by original request ID, never retransmit or delete later edits", async () => {
  await mount(createElement(Harness));
  const key = answerKey(questions(response)[0]!);
  await act(async () => controller.edit(key, { text: "hold" }));
  api.mockRejectedValueOnce(new Error("timeout"));
  await act(async () => { await controller.send(answer, key); });
  const { requestId } = controller.journal!.pending[0]!;
  act(() => tree.unmount());
  await mount(createElement(Harness));
  expect(controller.blocked(key)).toBe(true);
  await act(async () => { controller.edit(key, { text: "new note" }); await controller.send(answer, key); });
  response.receipts.push({ requestId, status: "accepted" });
  await act(async () => controller.refresh());
  expect(controller.journal!.pending).toHaveLength(0);
  expect(controller.journal!.drafts[key]?.text).toBe("new note");
  expect(api.mock.calls.filter(([, req]) => req.op === "answer")).toHaveLength(1);
});

test("offline mode keeps the original draft local and blocked; an old read cannot overwrite another scope", async () => {
  await mount(createElement(Harness));
  await act(async () => tree.update(createElement(Harness, { online: false })));
  const key = answerKey(questions(response)[0]!);
  await act(async () => { controller.edit(key, { text: "private" }); await controller.send(answer, key); });
  expect(api).toHaveBeenCalledTimes(1);
  expect((await readJournal(storageKey("other", "shot"))).drafts).toEqual({});
  expect((await readJournal(storageKey("mac", "other"))).drafts).toEqual({});
  response = { ...response, scopeId: "other" };
  await act(async () => tree.update(createElement(Harness, { online: true })));
  await flush();
  expect(controller.data).toBeUndefined();
  expect(controller.locked).toBe(true);
});

test("an ambiguous post-write failure stays blocked, while a known rejection preserves a fresh editable draft", async () => {
  await mount(createElement(Harness));
  const key = answerKey(questions(response)[0]!);
  await act(async () => controller.edit(key, { text: "hold" }));
  api.mockRejectedValueOnce(new Error("COUNCIL_CONFLICT"));
  await act(async () => { await controller.send(answer, key); });
  expect(controller.notice).toContain("already handled");
  expect(controller.journal!.pending).toEqual([]);
  expect(controller.journal!.drafts[key]?.text).toEqual("hold");
  api.mockRejectedValueOnce(new Error("COUNCIL_STORAGE"));
  await act(async () => { await controller.send(answer, key); });
  await act(async () => controller.refresh());
  expect(controller.journal!.pending).toHaveLength(1);
  expect(controller.blocked(key)).toBe(true);
});

test("a corrupt local reservation fails closed and cannot be overwritten", async () => {
  await AsyncStorage.setItem(storageKey("mac", "shot"), "invalid");
  await mount(createElement(Harness));
  expect(controller.storageError).toBe(true);
  await act(async () => { await controller.send(answer); });
  expect(api).not.toHaveBeenCalled();
});

test("pending is not accepted; rejected retains text; changed project, expired question or native approval never reuse an answer", () => {
  const j: Journal = { drafts: { a: { text: "keep", version: "v" } }, pending: [{ requestId: "mine", slot: "a", version: "v" }] };
  expect(reconcile(j, [{ requestId: "mine", status: "pending" }])).toBe(j);
  expect(reconcile(j, [{ requestId: "other", status: "accepted" }])).toBe(j);
  expect(reconcile(j, [{ requestId: "mine", status: "rejected" }])).toEqual({ ...j, pending: [] });
  const item = questions(response)[0]!;
  const session = response.sessions[0]!;
  expect(currentQuestion({ ...response, projects: [] }, item)).toBe(false);
  expect(currentQuestion({ ...response, sessions: [{ ...session, question: { ...session.question!, id: "new" } }] }, item)).toBe(false);
  expect(questions({ ...response, sessions: [{ ...session, status: "approval" }] })).toEqual([]);
  expect(needsAttention(response.duties[0]!)).toBe(true);
  expect(needsAttention({ ...response.duties[0]!, health: "healthy", coverage: "missing" })).toBe(true);
});
