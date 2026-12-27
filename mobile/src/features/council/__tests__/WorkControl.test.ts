import { act } from "react-test-renderer";
import { Switch } from "react-native";
import { councilShotRequest } from "../../../../shot/mock/council";
import { action, api, compose, dialogs, field, input, messages, more, mount, mutations, pick, press, props, response, screen, setLanguage, setResponse, settings, tree } from "./harness";
import { readJournal, storageKey, writeJournal } from "../journal";
import { Action } from "../ui";

const journal = storageKey("mac", "shot");
const demo = async (zh = false) => {
  const request = councilShotRequest(zh, "?council=1&single=1&controls=1");
  setResponse(await request("mac", { op: "snapshot", scopeId: "shot" }));
  return response.entries[1]!.control!;
};
async function activity(label = "Running") { await mount(screen()); await press(label); await press(label === "Running" ? "Details and receipts" : "详情与发送记录"); }
const latest = async (label: string) => {
  const button = tree.root.findAllByType(Action).filter(node => node.props.label === label).at(-1)!;
  await act(async () => button.props.onPress());
};
const identity = { op: "controlWork", scopeId: "shot", id: "check", projectId: "atlas", sessionId: "press", runId: "check-pages", version: 1, revision: 1, requestId: expect.any(String) };
const note = "Add after this run";
const redirect = "Request stop and redirect";
const history = "Recent auto-replies · 1 ›";

test("new assignments carry the chosen role but never grant tools in lead, and legacy hosts cannot drop a restriction", async () => {
  await demo(); await compose("Check the proof");
  expect(field("What counts as done? (optional)")).toBeUndefined();
  expect(messages()).not.toContain("My role"); await press("More options");
  await pick("My role · Follow settings", "unknown", "lead");
  expect(messages()).toContain("No tools or automatic review");
  await input("What counts as done? (optional)", "All pages checked");
  await press("More options"); expect(messages()).toContain("All pages checked"); expect(messages()).toContain("No tools or automatic review");
  expect(mutations()).toEqual([]);
  setResponse({ ...response, workControl: undefined }); await more("refresh");
  expect(action("Send").props.disabled).toBe(true); expect(messages()).toContain("honor the role");
  setResponse({ ...response, workControl: true }); await more("refresh"); await press("Send");
  expect(mutations()[0]).toMatchObject({ op: "submit", text: "Check the proof", involvement: "lead", accept: "All pages checked" });
});

test("supplement confirmation is exact and one-shot, and saved means recorded only", async () => {
  const confirm = dialogs(); await demo(); await activity(); await press("Add detail");
  await press(note); expect(mutations()).toHaveLength(0);
  await input("Add detail", "Pages 1–8"); await press(note);
  await input("Add detail", " Pages 1–9 "); await confirm("Pages 1–8"); expect(mutations()).toHaveLength(0);
  await press(note); await confirm("Pages 1–9"); await confirm();
  expect(mutations()).toEqual([{ ...identity, action: "supplement", text: "Pages 1–9" }]);
  expect((await readJournal(journal)).drafts).toEqual({}); expect(messages()).toContain("Request recorded");
  await latest("Redirect"); await input("Redirect", "Check captions instead"); await press(redirect); await confirm("Request a stop first");
  expect(mutations()[1]).toEqual({ ...identity, action: "redirect", text: "Check captions instead" });
});

test("refresh cannot retarget a correction; old drafts remain readable but cannot resend", async () => {
  const confirm = dialogs(); const control = await demo(); await activity(); await press("Redirect");
  await input("Redirect", "First change"); await press("Back"); await more("drafts"); await press("Continue editing");
  expect(field("Redirect").props.value).toBe("First change"); await press(redirect);
  response.entries[1] = { ...response.entries[1]!, control: { ...control, version: 2 } };
  await press("Refresh"); await confirm(); expect(mutations()).toHaveLength(0); expect(messages()).toContain("Work changed");
  expect(messages()).toContain("First change"); await press("View latest progress"); await latest("Redirect"); expect(field("Redirect").props.value).toBe("");
  await press("Back"); expect(messages()).toContain("View only"); await press("Delete draft"); await confirm(); expect((await readJournal(journal)).drafts).toEqual({});
});

test("a missing receipt locks the entire work across versions, including after remount", async () => {
  const confirm = dialogs(); const control = await demo(); await activity(); await press("Redirect");
  await input("Redirect", "New scope"); await press(redirect); api.mockResolvedValueOnce(response); await confirm();
  const active = await readJournal(journal); expect(active.pending[0]).toMatchObject({ expected: "saved" });
  await press("Back"); await more("drafts");
  expect(action("Delete draft").props.disabled).toBe(true);
  expect(messages()).toContain("New scope");
  act(() => tree.unmount()); control.version++;
  await activity(); await press("More actions"); expect(action("Take over").props.disabled).toBe(true);
  await press("Take over"); await press("Refresh"); expect(mutations()).toHaveLength(1);
  response.receipts = [{ requestId: active.pending[0]!.requestId, status: "saved" }]; await press("Refresh");
  expect(action("Take over").props.disabled).toBe(false); expect((await readJournal(journal)).drafts).toEqual({});
});

test.each([
  ["Pause automation", "pause", "Running tools won’t stop"], ["Resume automation", "resume", "Nothing will be resent"],
  ["Request stop", "stop", "Wait for confirmation"], ["Take over", "lead", "No automatic review"],
  ["Hand back under existing settings", "delegate", "No new permissions"], ["Ask before replying", "decisions", "only you reply"],
])("%s is scoped to the host's work and exact run, not a session-wide command", async (label, action, effect) => {
  const confirm = dialogs(); const control = await demo(); control.paused = action === "resume"; if (action === "delegate") control.mode = "lead";
  await activity(); await press("More actions"); await press(label); await confirm(effect);
  expect(mutations()).toEqual([{ ...identity, action }]); expect(messages()).not.toContain("Run ended");
});

test("the process shows actual timestamps, stop uncertainty and a cancellable blocked note; sending is not cancellable", async () => {
  const confirm = dialogs(); const control = await demo(); control.stop = "unknown"; control.paused = true;
  control.events.push({ atMs: 100, kind: "newEvent", text: "Host note" });
  control.pending = { kind: "redirect", state: "blocked", text: "Keep the index", atMs: 99 };
  await activity(); await press("Progress"); expect(messages()).toContain("Stop unconfirmed"); expect(messages()).toContain("Host note");
  expect(messages()).toContain(new Date(100).toLocaleString()); expect(messages()).toContain("Not forwarded");
  await press("Cancel pending note"); await confirm("won’t recall"); expect(mutations()).toEqual([{ ...identity, action: "cancelPending" }]);
  control.pending = { ...control.pending, kind: "supplement", state: "sending" }; control.stop = "requested";
  await press("Refresh"); expect(action("Cancel pending note")).toBeUndefined(); expect(messages()).toContain("Stop requested, not confirmed");
  await press("Delivery and verification"); await latest("Progress"); expect(messages()).toContain("Forwarding");
});

test("source and corrections cannot follow a moved or ambiguously owned session", async () => {
  await demo(); response.projects.push({ ...response.projects[0]!, id: "other" }); await activity(); await press("Source");
  expect(props.onOpenSession).not.toHaveBeenCalled(); expect(messages()).toContain("Work changed");
  await press("Back"); response.projects.pop(); response.sessions[1]!.runId = "other"; await press("Source"); expect(props.onOpenSession).not.toHaveBeenCalled();
  await press("Back"); response.sessions[1]!.runId = "check-pages"; await press("Source"); expect(props.onOpenSession).toHaveBeenCalledWith("press");
  await press("Back to Council"); await latest("Source"); expect(props.onOpenSession).toHaveBeenCalledTimes(2);
});

test("a live permission prompt blocks corrections; a legacy host cannot enable controls by returning an orphan entry", async () => {
  const control = await demo(); control.readOnly = true; response.sessions[1]!.status = "approval";
  await activity(); await press("Add detail"); await input("Add detail", "Wait"); expect(messages()).toContain("Handle the question or permission");
  expect(action(note).props.disabled).toBe(true); await press(note); expect(mutations()).toEqual([]);
  await press("Back"); setResponse({ ...response, workControl: undefined }); await more("refresh"); expect(action("Add detail")).toBeUndefined();
  await writeJournal(journal, { pending: [], drafts: { '["compose"]': { text: "x", involvement: "unsafe" as "lead" } } });
  await expect(readJournal(journal)).rejects.toThrow("invalid_journal");
});

test("sent decisions show evidence, local feedback, exact project ask/reset and a linked follow-up", async () => {
  const confirm = dialogs(); await demo(); await activity(); await press(history);
  const item = response.briefReviews![0]!;
  expect(messages()).toContain(item.reason); expect(messages()).toContain(item.basis);
  await press("Good fit"); await press("Ask me next time"); await confirm("Studio · Trail journal · Layout");
  setResponse({ ...response, briefReviews: [{ ...item, preference: "ask" }] }); await more("refresh");
  await press("Restore settings"); await confirm("may allow automatic replies");
  expect(mutations()).toMatchObject([{ op: "reviewFeedback", id: item.id, feedback: "good" }, { op: "reviewPreference", id: item.id, action: "ask" }, { op: "reviewPreference", id: item.id, action: "reset" }]);
  await press("Follow-up work"); expect(messages()).toContain("Record delivery and verification"); await press("Back");
  await latest("Source"); expect(props.onOpenSession).toHaveBeenCalledWith("press"); await press("Back to Council");
  setResponse({ ...response, briefReviews: [] }); await more("refresh"); expect(messages()).toContain("Record unavailable");
});

test("advice is opt-in, does not imply automatic permission, and insights are read only", async () => {
  const confirm = dialogs(); await demo();
  response.reviewPolicy!.insights!.push({ category: "unrecognized", projectId: "other", compared: 3, agreed: 1, repeated: 1, ask: true });
  const item = response.briefReviews![0]!;
  response.briefReviews = [{ ...item, status: "answered", shadow: "agreed" }, { ...item, status: "answered", id: "other", shadow: "different" }];
  await mount(settings()); await press("Review details and comparison"); await press("Recurring decisions");
  expect(messages()).toContain("5 of 6 matched suggestions"); expect(messages()).toContain("4 repeats"); expect(messages()).toContain("Other");
  const toggle = tree.root.findAllByType(Switch).find(node => node.props.accessibilityLabel === "Suggest answers to non-standard questions")!;
  expect(toggle.props.value).toBe(false); await act(async () => toggle.props.onValueChange(true)); await press("Save review settings");
  expect(mutations()).toEqual([]); await confirm("No additional automatic replies or tool permissions");
  expect(mutations()[0]).toMatchObject({ op: "setReviewPolicy", semantic: true }); expect(mutations()[0]).not.toHaveProperty("insights");
  await press("Recent reviews"); expect(messages()).toContain("Your choice matched"); expect(messages()).toContain("Your choice differed");
});

test("corrections for a concluded run need the original stamp, and only start a tool-free review", async () => {
  const confirm = dialogs(); const control = await demo(); control.active = false; control.stop = "ended";
  response.entries[1]!.accept = "";
  const session = response.sessions[1]!; session.status = "completed"; session.submitStamp = "stamp-a";
  const item = response.briefReviews![0]!;
  response.briefReviews!.push({ ...item, nextWorkId: undefined, id: "older", sessionId: "absent", updatedAtMs: item.updatedAtMs - 100 });
  await activity(); await press("Recent auto-replies · 2 ›");
  await latest("Source"); expect(props.onOpenSession).not.toHaveBeenCalled();
  const title = "Correct this reply"; await press(title); await input(title, "Check dates instead"); await press("Send correction");
  session.submitStamp = "stamp-b"; await more("refresh"); await confirm(); await press("Send correction");
  expect(messages()).toContain("Conversation changed"); expect(mutations()).toHaveLength(0);
  await press("Close draft"); await press(title); expect(field(title).props.value).toBe("");
  await input(title, "Review page 2"); await press("Send correction"); await confirm("without tools");
  expect(mutations()).toEqual([{ op: "submit", scopeId: "shot", requestId: expect.any(String), projectId: "atlas", sessionId: "press", sessionStamp: "stamp-b", text: "Review page 2", accept: "", phase: "review", involvement: "lead", intent: "explore" }]);
  expect(Object.values((await readJournal(journal)).drafts)[0]!.text).toBe("Check dates instead");
});

test("an unconfirmed correction remains reserved and keeps its exact draft", async () => {
  const confirm = dialogs(); const control = await demo(); control.active = false;
  const session = response.sessions[1]!; session.status = "idle"; session.submitStamp = "original";
  await activity(); await press(history); await press("Correct this reply"); await input("Correct this reply", "Keep all pages");
  await press("Send correction"); api.mockResolvedValueOnce(response); await confirm();
  expect(action("Send correction").props.disabled).toBe(true); expect(field("Correct this reply").props.value).toBe("Keep all pages");
});

test("a waiting note is held on pause and a vanished record never reopens from drafts", async () => {
  const confirm = dialogs(); const control = await demo(); await activity(); await press("Add detail"); await input("Add detail", "Keep this"); await press("Back");
  control.pending = { kind: "supplement", state: "waiting", text: "Old note", atMs: 123 }; await more("refresh");
  await press("More actions"); await press("Pause automation"); await confirm("pending note will also be held");
  control.pending.state = "unknown"; await press("Refresh"); await latest("More actions"); expect(action("Take over").props.disabled).toBe(true);
  await press("Take over"); expect(mutations()).toHaveLength(1); await latest("Progress");
  control.pending.state = "blocked"; await press("Refresh"); await press("Cancel pending note"); await confirm();
  setResponse({ ...response, entries: [] }); await press("Refresh"); expect(messages()).toContain("Work changed");
  await press("Back"); await more("drafts"); expect(messages()).toContain("View only"); expect(messages()).toContain("Keep this");
});

test("project participation can narrow a delegation without changing the selected work mode", async () => {
  await demo(); response.phasePreferences = [{ projectId: "atlas", phase: "implement", participation: "lead", revision: 1 }];
  await compose("Write up options"); await press("More options"); await pick("Project · Create a new project", "atlas");
  expect(messages()).toContain("Project settings limit this stage to discussion without tools");
});

test("Chinese demo shows work, real acceptance criteria and advice on the same computer", async () => {
  setLanguage("zh"); await demo(true); await activity("运行中"); await press("看进展"); expect(messages()).toContain("逐页列出缺图和错页");
  await press("返回"); await press("最近自动答复 · 1 ›"); expect(messages()).toContain("分点列出"); expect(action("下次先问我")).toBeDefined();
});
