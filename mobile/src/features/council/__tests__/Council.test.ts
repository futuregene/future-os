import {
  mockRemote, response, setResponse, setLanguage, tree, api, messages,
  action, field, flush, mount, props, press, controller,
  Harness, answer, openCard, pick, compose, proof, a,
  b, setupProof, settings,
} from "./harness";
import { createHash } from "node:crypto";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { StyleSheet, Switch, Text } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { type CouncilPreview, type CouncilSnapshot } from "@future-os/remote-protocol";
import { councilShotRequest } from "../../../../shot/mock/council";
import { checkedPreview } from "../Preview";
import { referenceScope } from "../Routing";
import { CouncilScreen } from "../CouncilScreen";
import { CouncilEntryPoint, CouncilSettings } from "../Gate";
import { Card } from "../ui";
import { AppAlert } from "../../../components/appAlerts";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { answerKey, currentQuestion, questions } from "../routes";
import { readJournal, reconcile, storageKey, type Journal } from "../journal";
import { needsAttention } from "../Duties";

test("old hosts, signed-out accounts and disabled accounts offer no navigation; the entry only probes status", async () => {
  mockRemote.capabilities.clear();
  const component = () => createElement(CouncilEntryPoint, { desktopId: "mac", onOpen: jest.fn() });
  await mount(component());
  expect(api).not.toHaveBeenCalled();
  mockRemote.capabilities.add("council_v1");
  for (const [signedIn, enabled, visible] of [[false, true, false], [true, false, false], [true, true, true]] as const) {
    setResponse({ ...response, signedIn, enabled });
    mockRemote.desktopSettingsRevision++;
    await act(async () => tree.update(component()));
    await flush();
    expect(tree.root.findAllByProps({ testID: "open-council" }).length > 0).toBe(visible);
  }
  expect(api.mock.calls).toEqual(Array(3).fill(["mac", { op: "status" }]));
});

test("device settings explain sign-in in Chinese and only write an explicit scoped change", async () => {
  setLanguage("zh");
  setResponse({ ...response, signedIn: false, enabled: false });
  await mount(createElement(CouncilSettings, { desktopId: "mac" }));
  expect(messages()).toContain("登录 FutureOS");
  expect(tree.root.findByType(Switch).props.disabled).toBe(true);
  setResponse({ ...response, signedIn: true });
  await act(async () => action("刷新").props.onPress());
  await act(async () => tree.root.findByType(Switch).props.onValueChange(true));
  expect(api.mock.calls[2]).toEqual(["mac", { op: "enable", enabled: true, scopeId: "shot", requestId: expect.any(String) }]);
});

test("Chinese brief details have a full touch target, expose expanded state and never change the draft", async () => {
  setLanguage("zh-CN"); await mount(createElement(CouncilScreen, props));
  const question = response.sessions[0]!.question!;
  await openCard(question.title);
  const label = "背景与项目约定";
  const details = () => tree.root.findAll(node => node.props.accessibilityLabel === label && !!node.props.onPress)[0]!;
  expect(details().props.accessibilityState.expanded).toBe(false);
  expect(StyleSheet.flatten(details().props.style).minHeight).toBeGreaterThanOrEqual(48);
  expect(messages()).toContain(question.context); expect(messages()).not.toContain(question.background);
  await press(label); expect(details().props.accessibilityState.expanded).toBe(true);
  expect(messages()).toContain(question.background); await press(label);
  expect(messages()).not.toContain(question.background);
  expect((await readJournal(storageKey("mac", "shot"))).drafts).toEqual({});
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status", "snapshot"]);
});

test("a project agreement remains discoverable without a background or a goal", async () => {
  const project = response.projects[0]!;
  const question = response.sessions[0]!.question!;
  project.goal = "";
  project.brief = "Keep the trail names bilingual";
  question.background = question.context;
  await mount(createElement(CouncilScreen, props));
  await openCard(question.title);
  expect(messages()).not.toContain(project.brief);
  await press("Background and project details");
  expect(messages()).toContain(project.brief);
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status", "snapshot"]);
});

test("the estimate mounts only in focus and works locally without touching the answer", async () => {
  await mount(createElement(CouncilScreen, props));
  expect(messages()).not.toContain("Compare estimates");
  await act(async () => action("Review →").props.onPress());
  expect(messages()).toContain("620 CNY");
  await act(async () => action("600").props.onPress());
  expect(messages()).toContain("2,400 CNY");
  await press("Source and calculations");
  expect(messages()).toContain("Printer quote");
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot"]);
  expect(action("Submit answer").props.disabled).toBeTruthy();
});

test("choosing does not send; explicit submit preserves the authoritative question, receiver, supplement and one receipt", async () => {
  await mount(createElement(CouncilScreen, props));
  expect(messages()).toContain("Which cover");
  await act(async () => action("Review →").props.onPress());
  const choice = tree.root.findAll(x => x.props.accessibilityRole === "radio" && typeof x.props.onPress === "function")[1]!;
  await act(async () => choice.props.onPress());
  await act(async () => field("Add a note (optional)").props.onChangeText("keep the title"));
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot"]);
  await act(async () => {
    const submit = action("Submit answer");
    expect(submit.props.disabled).toBeFalsy();
    submit.props.onPress(); submit.props.onPress();
  });
  expect(api.mock.calls.slice(2)).toEqual([["mac", { op: "answer", scopeId: "shot", requestId: expect.any(String), sessionId: "cover", questionId: "cover-1", selectedIds: ["dusk"], text: "keep the title" }]]);
  expect(messages()).toContain("1 reply delivered");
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

test("the global input is only a local draft until a reviewed one-time assignment", async () => {
  await mount(createElement(CouncilScreen, props));
  await act(async () => field("Local draft").props.onChangeText("Plan a proof"));
  await press("Review target and content");
  await press("More options");
  await act(async () => field("What counts as done? (optional)").props.onChangeText("No printing"));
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
  expect(field("What do you need?").props.value).toContain("build r3");
  expect(api.mock.calls).toHaveLength(2);
  await press("Discuss");
  expect(api.mock.calls[2]?.[1]).toMatchObject({ op: "submit", intent: "explore", sessionId: "press", projectId: "atlas", phase: "review", text: expect.stringContaining("r3") });
});

test("project preferences and shareable memory carry the explicit project and revision", async () => {
  await mount(createElement(CouncilScreen, props));
  await act(async () => tree.root.findAll(x => x.props.accessibilityRole === "tab" && typeof x.props.onPress === "function")[1]!.props.onPress());
  const project = tree.root.findAllByType(Card).find(x => x.findAllByType(Text).some(t => t.props.children === "Trail journal"))!;
  await act(async () => project.props.onPress());
  expect(action("I lead")).toBeUndefined(); await press("Project settings");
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
  expect(props.onSettings).toHaveBeenCalled();
  expect(action("Pause improvements")).toBeUndefined();
  act(() => tree.unmount()); await mount(settings()); await press("Advanced settings");
  await press("Pause improvements");
  expect(alert.mock.calls[1]?.[1]).toBe("Studio");
  await act(async () => alert.mock.calls[1]?.[2]?.[1]?.onPress?.());
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "savePolicy", policy: { ...response.policy, frozen: true } });
});

test("disconnect never enables a stale answer and revocation removes the entire cached view", async () => {
  await mount(createElement(CouncilScreen, props));
  await press("Review →");
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  await act(async () => tree.update(createElement(CouncilScreen, props)));
  await flush();
  expect(messages()).toContain("Offline");
  expect(action("Submit answer").props.disabled).toBeTruthy();
  await act(async () => field("Add a note (optional)").props.onChangeText("offline"));
  expect(api.mock.calls).toHaveLength(2);
  mockRemote.phase = "revoked";
  await act(async () => tree.update(createElement(CouncilScreen, props)));
  expect(messages()).toContain("Access revoked");
  expect(messages()).not.toContain("Which cover");
  expect((await readJournal(storageKey("mac", "shot"))).drafts[answerKey(questions(response)[0]!)]?.text).toBe("offline");
});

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
  setResponse({ ...response, scopeId: "other" });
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

test("snoozing an invitation keeps the answer draft, finishes a fixed batch and can be undone in All", async () => {
  await mount(createElement(CouncilScreen, props));
  expect(messages()).toContain("1 invitation");
  expect(messages()).not.toContain("1 to decide");
  await press("Review →");
  await act(async () => field("Add a note (optional)").props.onChangeText("later draft"));
  const untilMs = Date.now() + 3_600_000;
  const reminder = { sessionId: "cover", questionId: "cover-1", kind: "invitation" as const, untilMs };
  const next = { ...response.sessions[0]!, id: "late", question: { ...response.sessions[0]!.question!, title: "Late arrival" } };
  setResponse({ ...response, attention: [reminder], sessions: [...response.sessions, next] });
  await press("Snooze for 1 hour");
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "snooze", scopeId: "shot", requestId: expect.any(String), ...reminder }]);
  expect(messages()).toContain("Snoozed 1");
  expect(messages()).not.toMatch(/delivered|Unconfirmed|Skipped/);
  await press("Back");
  expect(messages()).not.toContain("Which cover");
  expect(messages()).toContain("Late arrival");
  expect(messages()).toContain("1 to decide");
  await press("Snoozed 1 ›");
  expect(messages()).toContain("Which cover");
  expect(messages()).not.toContain("Late arrival");
  await press("Review →");
  expect(field("Add a note (optional)").props.value).toBe("later draft");
  setResponse({ ...response, attention: [] });
  await press("Unsnooze");
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "snooze", sessionId: "cover", questionId: "cover-1", untilMs: 0 });
  expect(api.mock.calls.some(([, r]) => r.op === "answer")).toBe(false);
});

test("snoozes use exact question versions, wake on time, and never mask native permissions or a deadline", async () => {
  const now = Date.now();
  const session = response.sessions[0]!;
  response.sessions.push({ ...session, id: "other", status: "approval", title: "Native access" });
  response.attention = [
    { sessionId: "cover", questionId: "old", untilMs: now + 4_000_000 },
    { sessionId: "other", questionId: "cover-1", untilMs: now + 4_000_000 },
    { sessionId: "cover", questionId: "cover-1", untilMs: now + 1000, dueMs: now + 100_000, kind: "decision" },
  ];
  await mount(createElement(CouncilScreen, props));
  expect(messages()).toContain("Native access");
  expect(messages()).toContain("1 permission");
  expect(messages()).not.toContain("Which cover");
  await act(async () => jest.advanceTimersByTime(1010));
  expect(messages()).toContain("Which cover");
  await press("Review →");
  expect(action("Snooze for 1 hour").props.disabled).toBe(true);
  expect(messages()).toContain("miss the deadline");
  expect(api.mock.calls).toHaveLength(2);
});

test("phase overrides use project and phase scoped CAS, never the global project revision", async () => {
  response.phasePreferences = [{ projectId: "other", phase: "plan", revision: 8, participation: "delegate" }, { projectId: "atlas", phase: "review", revision: 4, participation: "lead" }];
  await mount(createElement(CouncilScreen, props));
  await act(async () => tree.root.findAll(x => x.props.accessibilityRole === "tab" && typeof x.props.onPress === "function")[1]!.props.onPress());
  await openCard("Trail journal");
  expect(messages()).toContain("Review: I lead"); await press("Project settings");
  await pick("Plan · Project default · Explore together", "decisions");
  await pick("Review · I lead", "delegate");
  expect(api.mock.calls.slice(2)).toEqual([[
    "mac", { op: "phaseParticipation", projectId: "atlas", scopeId: "shot", phase: "plan", participation: "decisions", revision: 0, requestId: expect.any(String) },
  ], [
    "mac", { op: "phaseParticipation", projectId: "atlas", scopeId: "shot", phase: "review", participation: "delegate", revision: 4, requestId: expect.any(String) },
  ]]);
});

test("only opt-in suggest sends the current draft and reference labels; confirmation moves the text but does not dispatch", async () => {
  response.models = ["studio/model"];
  await compose("Spring page proofs");
  await press("More options");
  await pick("References · 0", "proof");
  expect(api.mock.calls).toHaveLength(2);
  expect(action("Send").props.disabled).toBe(true);
  const references = [{ id: "proof", title: "Spring page proofs" }];
  api.mockResolvedValueOnce({ ...response, suggestion: { reason: "reference", projectId: "atlas", model: "studio/model", alternatives: [] } });
  await press("Suggest project and model");
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "suggest", scopeId: "shot", phase: "implement", intent: "delegate", text: "Spring page proofs", references }]);
  expect(messages()).toContain("Create a new project");
  expect(messages()).toContain("studio/model");
  expect(action("Send").props.disabled).toBe(true);
  await press("Confirm suggestion");
  expect(field("What do you need?").props.value).toBe("Spring page proofs");
  expect(api.mock.calls).toHaveLength(3);
  expect(action("Send").props.disabled).toBeFalsy();
  await press("Send");
  expect(api.mock.calls.at(-1)).toEqual(["mac", { op: "submit", scopeId: "shot", phase: "implement", projectId: "atlas", text: "Spring page proofs", references,
    model: "studio/model", intent: "delegate", accept: "", requestId: expect.any(String) }]);
});

test("an ambiguous suggestion or an earlier draft cannot redirect a send", async () => {
  await compose("Which one?");
  api.mockResolvedValueOnce({ ...response, suggestion: { reason: "ambiguous", alternatives: ["atlas", "elsewhere"] } });
  await press("More options");
  await press("Suggest project and model");
  expect(messages()).toContain("Several matches");
  expect(action("Confirm suggestion")).toBeUndefined();
  api.mockResolvedValueOnce({ ...response, suggestion: { reason: "name", projectId: "atlas", alternatives: [] } });
  await press("Suggest project and model");
  expect(action("Confirm suggestion")).toBeDefined();
  await act(async () => field("What do you need?").props.onChangeText("Actually, somewhere else"));
  expect(action("Confirm suggestion")).toBeUndefined();
  expect(messages()).toContain("Create a new project");
  expect(api.mock.calls).toHaveLength(4);
});

test("cross-project sharing needs a named project and separate consent reset by receiver or multi-selection changes", async () => {
  response.projects.push({ ...response.projects[0]!, id: "b", name: "Photo desk", sessionIds: ["photos"] });
  response.sessions.push({ ...response.sessions[1]!, id: "photos", title: "Photo edits" });
  response.entries.push({ ...response.entries[0]!, id: "second", title: "Second", projectId: "b", text: "do not disclose" });
  await compose("Compare these");
  await press("More options");
  await pick("References · 0", "proof", "second");
  expect(action("Send").props.disabled).toBe(true);
  expect(action("Allow cross-project references once")).toBeUndefined();
  await pick("Project · Create a new project", "b");
  await press("More options");
  expect(messages()).toContain("Trail journal · Spring page proofs");
  expect(messages()).toContain("Photo desk · Second");
  expect(messages()).toContain("Only reference IDs and titles cross projects");
  expect(messages()).not.toContain("do not disclose");
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status", "snapshot"]);
  expect(action("Send").props.disabled).toBe(true);
  await press("More options"); await press("Allow cross-project references once");
  expect(action("Send").props.disabled).toBeFalsy();
  await pick("References · 2", "second", "second");
  expect(action("Send").props.disabled).toBe(true);
  await press("Allow cross-project references once");
  const alert = jest.spyOn(AppAlert, "alert").mockImplementation(() => {});
  await pick("Conversation · New conversation", "photos");
  await act(async () => alert.mock.calls[0]?.[2]?.[1]?.onPress?.());
  expect(action("Send").props.disabled).toBe(true);
  await press("Allow cross-project references once");
  await press("Send");
  expect(api.mock.calls.slice(2)).toEqual([["mac", { op: "submit", scopeId: "shot", phase: "implement", projectId: "b", sessionId: "photos", intent: "delegate", accept: "",
    text: "Compare these", crossProject: true, references: [{ id: "proof", title: "Spring page proofs" }, { id: "second", title: "Second" }], requestId: expect.any(String) }]]);
  expect(referenceScope(response, [{ id: "second", title: "Outdated", projectId: "b" }], { projectId: "b" }).stale).toBe(true);
});

test("two independent previews can be compared; only the chosen digest and ID are bound to a delivery", async () => {
  const alert = jest.spyOn(AppAlert, "alert").mockImplementation(() => {});
  setupProof(false);
  await mount(createElement(CouncilScreen, props));
  await press("All items");
  await openCard("Spring page proofs");
  expect(messages()).toContain("No build recorded");
  expect(api.mock.calls).toHaveLength(2);
  api.mockResolvedValueOnce({ ...response, preview: a }).mockResolvedValueOnce({ ...response, preview: b });
  await press("Preview 1 · First");
  await press("Preview 2 · Second");
  expect(api.mock.calls.slice(2)).toEqual([a, b].map(p => ["mac", { op: "preview", scopeId: "shot", id: "proof", revision: 2, artifactId: p.id }]));
  expect(messages()).toContain(a.content);
  expect(messages()).toContain(b.content);
  expect(messages()).not.toContain(a.digest);
  await press("File details · First");
  expect(messages()).toContain(a.digest);
  await press("Select this version");
  await press("Record delivery and verification (optional)");
  await act(async () => field("Build ID").props.onChangeText("r4"));
  await act(async () => field("Evidence and environment").props.onChangeText("Tested print margins"));
  expect(action("Record outcome").props.disabled).toBeFalsy();
  await press("Record outcome");
  expect(alert.mock.calls[0]?.[1]).toContain(a.digest);
  await act(async () => alert.mock.calls[0]?.[2]?.[1]?.onPress?.());
  expect(api.mock.calls.at(-1)?.[1]).toEqual({ op: "resolveWork", scopeId: "shot", id: "proof", revision: 2, outcome: "delivered", buildId: "r4", evidence: "Tested print margins", artifactId: a.id, artifactDigest: a.digest, requestId: expect.any(String) });
  expect(JSON.stringify(await readJournal(storageKey("mac", "shot")))).not.toContain(a.content);
});

test("a bound build needs the same preview and digest before verification; a different version or swapped bytes fails closed", async () => {
  const alert = jest.spyOn(AppAlert, "alert").mockImplementation(() => {});
  setupProof(true);
  await mount(createElement(CouncilScreen, props));
  await openCard("Spring page proofs");
  await press("Record delivery and verification (optional)");
  await act(async () => field("Evidence and environment").props.onChangeText("Proof checked"));
  expect(action("Record outcome").props.disabled).toBe(true);
  api.mockResolvedValueOnce({ ...response, preview: b }).mockResolvedValueOnce({ ...response, preview: { ...a, content: "Changed" } }).mockResolvedValueOnce({ ...response, preview: a });
  await press("Preview 2 · Second");
  expect(action("Record outcome").props.disabled).toBe(true);
  await press("Preview 1 · First · delivered version");
  expect(messages()).not.toContain("Changed");
  expect(action("Record outcome").props.disabled).toBe(true);
  await press("Preview 1 · First · delivered version");
  expect(action("Record outcome").props.disabled).toBeFalsy();
  await press("Record outcome");
  await act(async () => alert.mock.calls[0]?.[2]?.[1]?.onPress?.());
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "resolveWork", id: "proof", revision: 2, outcome: "verified", buildId: "r3", artifactId: a.id, artifactDigest: a.digest });
});

test("preview identity, account, exact run, current projection, byte digest, MIME and raster bounds are checked", () => {
  const entry = setupProof(true);
  const checkPreview = (preview: CouncilPreview, delta: Partial<CouncilSnapshot> = {}) => checkedPreview({ ...response, preview, ...delta }, "shot", entry, preview.id);
  expect(checkPreview(a)).toEqual(a);
  for (const delta of [{ workId: "other" }, { id: "other" }, { runId: "other" }, { title: "other" }, { revision: 3 }, { digest: b.digest }, { content: "other" }]) {
    expect(checkPreview({ ...a, ...delta })).toBeUndefined();
  }
  for (const delta of [{ scopeId: "other" }, { enabled: false }, { signedIn: false }, { entries: [] }, { entries: [{ ...entry, sessionId: "other" }] }, { entries: [{ ...entry, revision: 3 }] }]) {
    expect(checkPreview(a, delta)).toBeUndefined();
  }
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");
  const image = (): CouncilPreview => ({ ...b, content: png.toString("base64"), digest: createHash("sha256").update(png).digest("hex"), mime: "image/png" });
  expect(checkPreview(image())).toBeDefined();
  expect(checkPreview({ ...image(), mime: "image/jpeg" })).toBeUndefined();
  expect(checkPreview({ ...image(), content: "https://example.invalid/" })).toBeUndefined();
  png.writeUInt32BE(0x7fffffff, 16);
  expect(checkPreview(image())).toBeUndefined();
  expect(checkPreview({ ...b, mime: "text/xml" as CouncilPreview["mime"] })).toBeUndefined();
  // HTML reports are a supported UTF-8 preview, with their own 256 KiB cap.
  const html = (text: string): CouncilPreview => ({ ...proof(b.id, b.title, text), mime: "text/html" });
  const report = html("<h1>报告</h1>");
  expect(checkPreview(report)).toEqual(report);
  expect(checkPreview({ ...report, content: b.content })).toBeUndefined();
  expect(checkPreview(html(" \n "))).toBeUndefined();
  expect(checkPreview(html("字".repeat(87381)))).toBeDefined();
  expect(checkPreview(html("字".repeat(87382)))).toBeUndefined();
  expect(checkPreview(proof(b.id, b.title, "大".repeat(30000)))).toBeUndefined();
});

test("stale preview cannot revive after refresh and the shot host serves valid read-only proofs", async () => {
  const shot = councilShotRequest(true);
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  const entry = response.entries[0]!;
  const request = { op: "preview" as const, id: entry.id, revision: entry.revision, artifactId: entry.artifactId! };
  const reply = await shot("mac", { ...request, scopeId: "shot" });
  expect(checkedPreview(reply, "shot", entry, entry.artifactId!)?.digest).toBe(entry.artifactDigest);
  await mount(createElement(Harness));
  let resolve!: (value: CouncilSnapshot) => void;
  api.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  let read!: Promise<CouncilSnapshot | undefined>;
  await act(async () => { read = controller.inspect(request); });
  setResponse({ ...response, entries: [] });
  await act(async () => controller.refresh());
  await act(async () => { resolve(reply); expect(await read).toBeUndefined(); });
  expect(controller.data?.entries).toEqual([]);
  expect(controller.journal?.pending).toEqual([]);
});

test("the host selector stays single-line with separation and a 48pt target; a retained link cannot open on another host", async () => {
  await mount(createElement(CouncilScreen, props));
  const host = tree.root.findAll(x => x.props.accessibilityLabel === "Work computer · Studio" && typeof x.props.onPress === "function")[0]!;
  expect(StyleSheet.flatten(host.props.style)).toMatchObject({ minHeight: 48, minWidth: 48 });
  expect(StyleSheet.flatten(host.props.style).marginLeft).toBeGreaterThan(0);
  expect(host.findByType(Text).props.numberOfLines).toBe(1);
  await openCard("Spring page proofs");
  const link = action("Open source conversation and files").props.onPress;
  await act(async () => link());
  expect(props.onOpenSession).toHaveBeenCalledWith("press");
  await act(async () => tree.update(createElement(CouncilScreen, { ...props, desktopId: "missing" })));
  await act(async () => link());
  expect(props.onOpenSession).toHaveBeenCalledTimes(1);
});

test("a moved suggested session and a reply for a different account cannot be applied", async () => {
  await compose("A local note");
  const suggestion = { reason: "reference" as const, projectId: "atlas", sessionId: "press", alternatives: [] };
  api.mockResolvedValueOnce({ ...response, projects: [{ ...response.projects[0]!, sessionIds: [] }], suggestion });
  await press("More options");
  await press("Suggest project and model");
  expect(action("Confirm suggestion")).toBeUndefined();
  expect(messages()).toContain("Suggestion unavailable");
  api.mockResolvedValueOnce({ ...response, scopeId: "foreign", suggestion });
  await press("Suggest project and model");
  expect(action("Confirm suggestion")).toBeUndefined();
  expect(api.mock.calls.some(([, r]) => "requestId" in r)).toBe(false);
  expect((await readJournal(storageKey("mac", "foreign"))).drafts).toEqual({});
  expect(Object.values((await readJournal(storageKey("mac", "shot"))).drafts)[0]?.text).toEqual("A local note");
});

test("a saved excerpt with a missing source does not claim delivery or open a different conversation", async () => {
  const original = response.entries[0]!;
  response.entries = [{ ...original, status: "saved", kind: "result", buildId: undefined, sessionId: "missing" }];
  await mount(createElement(CouncilScreen, props));
  await press("All items"); await openCard(original.title);
  expect(messages()).toContain("Run excerpt · not delivered");
  expect(messages()).toContain("No separate preview");
  expect(action("Record outcome")).toBeUndefined();
  expect(action("Open source conversation and files").props.disabled).toBe(true);
  await press("Open source conversation and files");
  expect(props.onOpenSession).not.toHaveBeenCalled();
});
