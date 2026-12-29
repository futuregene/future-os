import {
  response, setResponse, tree, api, messages, action, field,
  flush, mount, press, openCard, pick, compose, proof,
  a, b, setupProof, screen, settings, input, tab, more,
  dialogs, mutations, rasterProof,
} from "./harness";
import { act } from "react-test-renderer";
import { Image } from "react-native";
import { type CouncilSnapshot } from "@future-os/remote-protocol";
import { checkedPreview } from "../Preview";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { answerKey, composeKey, questions } from "../routes";
import { readJournal, slot, storageKey, writeJournal } from "../journal";

test("improvements require confirmation, use the original revision and can be withdrawn while frozen", async () => {
  const confirm = dialogs();
  response.policy.learning = "propose";
  const item = { id: "tip", kind: "verification" as const, state: "suggested" as const, sampleCount: 5, problemCount: 2, revision: 7, projectId: "atlas", phase: "review" as const };
  response.improvements = [item];
  await mount(settings()); await press("Advanced settings");
  expect(action("Use suggestion")).toBeUndefined(); await press("How to improve");
  expect(messages()).toContain("5 records, 2 with problems");
  expect(messages()).toContain("Check each original requirement");
  expect(messages()).not.toContain("Add to model pool");
  await press("Use suggestion");
  expect(mutations()).toEqual([]);
  setResponse({ ...response, improvements: [{ ...item, state: "active", revision: 8 }], policy: { ...response.policy, frozen: true } });
  await confirm("Studio · Trail journal · Review");
  expect(mutations()[0]).toEqual({ requestId: expect.any(String), scopeId: "shot", op: "improvement", id: "tip", revision: 7, action: "adopt" });
  expect(messages()).toContain("Changes paused");
  await press("Undo change");
  response.improvements = [{ ...item, state: "withdrawn", revision: 9 }, { ...item, id: "other", kind: "handoff", projectId: "gone" }];
  await confirm("no longer include");
  expect(mutations()[1]).toMatchObject({ op: "improvement", revision: 8, action: "withdraw" });
  expect(messages()).toContain("Withdrawn");
  expect(messages()).toContain("Project unavailable");
  expect(action("Use suggestion").props.disabled).toBeTruthy();
  await press("Use suggestion");
  expect(mutations()).toHaveLength(2);
  await press("Resume improvements"); await confirm();
  expect(mutations()[2]).toMatchObject({ op: "savePolicy", policy: { frozen: false } });
});

test("role edits remain drafts, empty role selections block automatic routing and trials use separate confirmations", async () => {
  const confirm = dialogs();
  response.models = ["local/a", "local/b"];
  response.trials = [{ id: "trial", projectId: "atlas", status: "candidate", title: "Check print", evidence: "Measured", revision: 9 }];
  await mount(settings()); await press("Advanced settings");
  await press("Advanced: models and roles"); await press("Automatic");
  expect(action("Save settings").props.disabled).toBeTruthy();
  await pick("Coordinator model · Computer default", "local/a");
  await pick("Add to model pool · Choose", "local/b");
  await press("Plan"); expect(action("Save settings").props.disabled).toBeTruthy();
  await press("Review"); await press("Run only on this computer");
  await press("How to improve"); await press("Suggest improvements"); await press("Save settings");
  expect(mutations()).toEqual([]); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "savePolicy", policy: { mode: "auto", learning: "propose", coordinatorModel: "local/a", profiles: [{ model: "local/b", phases: ["review"], localOnly: true }] } });
  await pick("Add to model pool · Choose", "local/b"); await press("Remove"); await press("Discard changes");
  await press("Trials and evidence"); expect(messages()).toContain("Measured");
  await press("Compare only"); await confirm();
  expect(mutations()[1]).toMatchObject({ op: "trialControl", id: "trial", revision: 9, action: "shadow" });
});

test("project edits keep the original revision and session moves ask before changing membership", async () => {
  const confirm = dialogs();
  response.sessions.push({ ...response.sessions[1]!, id: "guest", title: "Notes" });
  await mount(screen()); await tab(1); await press("Start new work"); await press("Back");
  await openCard("Trail journal"); await press("Edit"); await press("Cancel"); await press("Edit");
  await input("Name", "Journal"); await input("Description", "Print"); await input("Goal", "Spring"); await input("Brief", "No release"); await press("Save");
  expect(mutations()[0]).toMatchObject({ op: "saveProject", id: "atlas", revision: 1, name: "Journal", description: "Print", goal: "Spring", brief: "No release" });
  await press("Pause"); await confirm(); expect(mutations()[1]).toMatchObject({ op: "saveProject", paused: true });
  await pick("Assign a conversation · Choose", "guest"); await confirm();
  expect(mutations()[2]).toMatchObject({ op: "assign", projectId: "atlas", previousProjectId: null, sessionId: "guest" });
  await press("Invitations 1"); expect(messages()).toContain("Compare estimates"); await press("Back");
  await press("Cover design"); await press("Review question"); await press("Back");
  await pick("Project membership · Trail journal", "atlas");
  await pick("Project membership · Trail journal", ""); await confirm();
  expect(mutations()[3]).toMatchObject({ op: "assign", projectId: null, previousProjectId: "atlas", sessionId: "cover" });
  await press("Back"); await press("Print proof"); await press("Continue here");
  expect(messages()).toContain("Print proof"); await press("Back"); await press("Back");
  await press("New work"); expect(messages()).toContain("Trail journal");
});

test("empty projects can be removed only after confirmation; a project disappearing mid-edit clears the view", async () => {
  const confirm = dialogs();
  const project = response.projects[0]!;
  response.projects.push({ ...project, id: "empty", name: "Empty", paused: true, sessionIds: [] });
  await mount(screen()); await tab(1); await openCard("Empty");
  await press("Resume"); await confirm(); expect(mutations()[0]).toMatchObject({ op: "saveProject", id: "empty", paused: false });
  await press("Project settings"); await press("Remove empty project"); await confirm(); expect(mutations()[1]).toMatchObject({ op: "removeProject", projectId: "empty", revision: 1 });
  await openCard("Trail journal"); await press("Edit");
  setResponse({ ...response, projects: [{ ...project, revision: 2 }] }); await more("refresh");
  expect(action("Save").props.disabled).toBeTruthy();
  setResponse({ ...response, projects: [] }); await more("refresh");
  expect(messages()).toContain("Project no longer available");
});

test("project memory corrections keep the original source and revision and never expose local-only items", async () => {
  const confirm = dialogs();
  const memory = { id: "rule", projectId: "atlas", revision: 5, kind: "decision" as const, text: "Check margins", source: "sample", access: "shareable" as const, state: "active" as const, required: true };
  response.memories = [memory, { ...memory, id: "private", access: "localOnly", text: "private note" }];
  await mount(screen()); await tab(1); await openCard("Trail journal"); await press("Memory"); await flush();
  expect(messages()).not.toContain("private note");
  await press("Correct"); await press("Cancel"); await press("Correct"); await press("Preference");
  await press("Topic and build"); await input("Topic (optional)", "Design"); await input("Build (optional)", "r3");
  await press("Topic and build"); expect(messages()).toContain("Design · r3");
  await press("Topic and build"); expect(field("Build (optional)").props.value).toBe("r3");
  expect(mutations()).toEqual([]);
  await pick("Work scope · Whole project", "proof"); await press("Required before dispatch");
  await press("Plan"); await press("Plan"); await press("Review");
  await pick("Validity · No expiry", "7"); await press("Save shareable memory");
  expect(mutations()[0]).toMatchObject({ op: "saveMemory", memory: { id: "rule", revision: 5, source: "sample", workId: "proof", build: "r3", topic: "Design", required: false, phases: ["review"], kind: "preference", validUntil: Date.now() + 7 * 86400000 } });
  await press("Forget"); await confirm();
  expect(mutations()[1]).toMatchObject({ op: "forgetMemory", id: "rule", projectId: "atlas", revision: 5 });
});

test("an ambiguous resume locks just this duty until the exact expiry rejection, even after reopening", async () => {
  const confirm = dialogs();
  const old = { ...response.duties[0]!, id: "old", state: "paused" as const, title: "Archive" };
  response.duties.push(old);
  await mount(screen()); await more("duties"); await openCard("Archive");
  api.mockResolvedValueOnce({ ...response, receipt: { requestId: "other", status: "rejected", detail: "COUNCIL_EXPIRED" } });
  await press("Resume"); await confirm();
  const id = mutations()[0]!.requestId;
  expect(action("End duty").props.disabled).toBeTruthy();
  expect(messages()).not.toContain("This duty has expired");
  await act(async () => tree.unmount());
  old.revision++;
  response.receipts = [{ requestId: id, status: "unknown", detail: "COUNCIL_EXPIRED" }];
  await mount(screen()); await more("duties"); await openCard("Preflight check");
  expect(action("Pause").props.disabled).toBeFalsy();
  await press("Pause"); await confirm();
  await press("Back"); await openCard("Archive");
  expect(action("End duty").props.disabled).toBeTruthy();
  response.receipts = [{ requestId: id, status: "rejected", detail: "COUNCIL_EXPIRED" }];
  await more("refresh"); await flush();
  expect(messages()).toContain("This duty has expired");
  expect(action("End duty").props.disabled).toBeFalsy();
  await press("End duty"); await confirm();
  await more("receipts");
  expect(messages()).toContain("This duty has expired");
  expect(mutations()).toMatchObject([{ id: "old", action: "resume" }, { id: "watch", action: "pause" }, { id: "old", action: "end" }]);
});

test("a legacy duty control retains its unknown scope until a matching terminal receipt", async () => {
  const key = storageKey("mac", "shot");
  await writeJournal(key, { drafts: {}, pending: [{ requestId: "legacy", slot: "controlDuty" }] });
  response.receipts = [{ requestId: "another", status: "rejected", detail: "COUNCIL_EXPIRED" }, { requestId: "legacy", status: "accepted" }];
  await mount(screen()); await more("duties"); await openCard("Preflight check");
  expect(action("Pause").props.disabled).toBeTruthy();
  response.receipts = [{ requestId: "legacy", status: "saved" }];
  await more("refresh"); await flush();
  expect(action("Pause").props.disabled).toBeFalsy();
  expect(mutations()).toEqual([]);
});

test("a question arriving in Activity invalidates an open rework confirmation on the accepted run", async () => {
  const confirm = dialogs();
  const work = setupProof(false);
  work.sessionId = "cover";
  await mount(screen()); await press("Running"); await press("Details and receipts"); await openCard("Spring page proofs");
  await press("Record delivery and verification (optional)"); await press("Rework"); await input("Build ID", "draft"); await input("Evidence and environment", "Missing appendix");
  await press("Record outcome");
  response.sessions[0]!.runId = work.runId;
  await more("refresh"); await flush();
  expect(action("Record outcome")).toBeUndefined();
  await confirm();
  expect(mutations()).toEqual([]);
  await press("Open question");
  expect(messages()).toContain("Which cover fits the spring issue?");
  expect(action("600")).toBeDefined();
});

test("a question replaces all outcome controls only on its own work and keeps feedback and conversation access", async () => {
  const work = response.entries[0]!;
  work.sessionId = "cover";
  response.sessions[0]!.runId = work.runId;
  await mount(screen()); await openCard("Spring page proofs");
  expect(action("Record outcome")).toBeUndefined();
  expect(action("Rework")).toBeUndefined();
  expect(action("Open source conversation and files").props.disabled).toBeFalsy();
  await input("Feedback · r3", "Keep this opinion");
  await press("Open question");
  expect(messages()).toContain("Which cover fits the spring issue?");
  await press("Pine mist. Quiet hills in the morning mist."); await input("Add a note (optional)", "Check margins");
  await press("Back");
  expect(field("Feedback · r3").props.value).toBe("Keep this opinion");
  await press("Open question");
  expect(field("Add a note (optional)").props.value).toBe("Check margins");
  expect(mutations()).toEqual([]);
  await press("Submit answer");
  expect(mutations()).toMatchObject([{ op: "answer", sessionId: "cover", questionId: "cover-1", text: "Check margins" }]);
});

test.each(["project", "run", "session", "unassigned", "ambiguous"])("an unrelated question does not block outcome reporting: %s", async reason => {
  const entry = response.entries[0]!;
  entry.sessionId = "cover";
  response.sessions[0]!.runId = entry.runId;
  if (reason === "project") entry.projectId = "other";
  if (reason === "run") entry.runId = "earlier";
  if (reason === "session") entry.sessionId = "press";
  if (reason === "unassigned") { delete entry.projectId; response.projects[0]!.sessionIds = []; }
  if (reason === "ambiguous") response.projects.push({ ...response.projects[0]!, id: "duplicate" });
  await mount(screen()); await openCard("Spring page proofs");
  await press("Record delivery and verification (optional)"); expect(action("Record outcome")).toBeDefined();
  expect(action("Open question")).toBeUndefined();
});

test("existing dispatch carries the viewed stamp, never falls back to a new conversation after it disappears", async () => {
  response.sessions[1]!.submitStamp = "seen-press";
  await mount(screen()); await tab(1); await openCard("Trail journal"); await press("Print proof"); await press("Continue here");
  await input("What do you need?", "Check the proof");
  api.mockRejectedValueOnce(new Error("COUNCIL_STALE")); await press("Send");
  expect(mutations()).toMatchObject([{ op: "submit", sessionId: "press", sessionStamp: "seen-press" }]);
  expect(messages()).toContain("Check for a new question");
  expect(field("What do you need?").props.value).toBe("Check the proof");
  response.sessions.pop(); await more("refresh"); await flush();
  expect(action("Send").props.disabled).toBeTruthy(); await press("Send");
  expect(mutations()).toHaveLength(1);
});

test("duty drafts need a source, exact build, criteria and renewed expiry; revisions never turn monitoring on", async () => {
  response.incidents = [{ id: "gap", dutyId: "watch", openedAtMs: 1, evidence: "Late report" }, { id: "closed", dutyId: "watch", openedAtMs: 1, closedAtMs: 2, evidence: "Restored" }];
  response.duties.push({ ...response.duties[0]!, id: "old", state: "paused", title: "Archive" });
  await mount(screen()); await press("2 duties · check 1 ›"); await openCard("Preflight check");
  expect(messages()).toContain("Restored"); expect(messages()).toContain("Late report");
  await press("Revise as draft"); expect(action("Save draft").props.disabled).toBe(true);
  await input("What to protect", "Press"); await pick("Evidence conversation · Print proof", "cover");
  await input("Version to watch (exact build ID)", "v4"); await input("Check criteria", "Test bleed");
  await input("Report valid for (hours)", "2"); await input("Days until expiry from save", "7");
  await press("Save draft");
  expect(mutations()).toEqual([expect.objectContaining({ op: "saveDuty", duty: { id: "watch", revision: 1, title: "Press", projectId: "atlas", sourceId: "cover", check: "Test bleed", target: "v4", freshnessMs: 7200000, expiresAtMs: Date.now() + 7 * 86400000 } })]);
  await press("Back"); await press("Back"); await tab(1); await openCard("Trail journal"); await press("+ Draft ongoing duty");
  expect(field("What to protect").props.value).toBe(""); expect(action("Save draft").props.disabled).toBeTruthy();
});

test("local drafts recover the correct editor, version, selections and duty; only explicit deletion removes one", async () => {
  const confirm = dialogs();
  const key = storageKey("mac", "shot");
  const slotA = answerKey(questions(response)[0]!);
  const drafts = {
    [slotA]: { text: "Note", selected: ["pine"] },
    [slot("answer", "other", "vanished", "old")]: { text: "Stale", selected: ["old-option"] },
    [composeKey({})]: { text: "Idea", intent: "idea" as const },
    [slot("duty", "atlas")]: { text: "Margin check", target: "v2" },
    [slot("feedback", "atlas", "proof", "r3")]: { text: "Adjust" },
  };
  await writeJournal(key, { drafts, pending: [] });
  await mount(screen()); await more("drafts");
  expect(messages()).toContain("old-option"); expect(messages()).toContain("Pine mist");
  await press("Resume question"); expect(field("Add a note (optional)").props.value).toBe("Note"); await press("Back");
  await press("Continue editing"); expect(field("What do you need?").props.value).toBe("Idea"); await press("Back");
  await press("Continue duty"); expect(field("What to protect").props.value).toBe("Margin check"); await press("Back");
  await press("View record"); expect(field("Feedback · r3").props.value).toBe("Adjust"); await press("Back");
  await press("Delete draft"); await confirm();
  const saved = await readJournal(key);
  expect(saved.drafts[slotA]).toBeUndefined(); expect(Object.keys(saved.drafts)).toHaveLength(4);
  expect(mutations()).toEqual([]);
});

test("drafting a duty from the intent menu never starts it; occupied slots are not overwritten", async () => {
  await mount(screen()); await pick("Choose intent", "duty");
  await input("What do you need?", "Preflight"); await press("More options"); await pick("Project · Unassigned", "atlas"); await press("Continue");
  expect(field("What to protect").props.value).toBe("Preflight");
  await press("Back"); await press("More options"); await pick("How to help · Auto", "duty"); await input("What do you need?", "Different check"); await pick("Project · Unassigned", "atlas"); await press("Continue");
  expect(messages()).toContain("already has a draft");
  const drafts = (await readJournal(storageKey("mac", "shot"))).drafts;
  expect(drafts[slot("duty", "atlas")]?.text).toBe("Preflight");
  expect(drafts[composeKey({ projectId: "atlas" })]?.text).toBe("Different check");
  expect(mutations()).toHaveLength(0);
});

test("explicit workspace and model are scoped to new work; notes, references and idea-only saves stay distinct", async () => {
  const confirm = dialogs();
  response.models = ["local/model"];
  await compose("Try a proof"); await press("More options");
  await pick("Project · Create a new project", "atlas");
  await pick("Workspace on host · Fresh private workspace", "editorial"); await confirm();
  await pick("Model · Computer default", "local/model"); await press("Review");
  await pick("References · 0", "proof"); await press("Remove"); await press("Send");
  expect(mutations()[0]).toMatchObject({ op: "submit", projectId: "atlas", cwd: "editorial", phase: "review", model: "local/model", text: "Try a proof" });
  await pick("Choose intent", "idea"); await input("What do you need?", "Not a request"); await press("Save idea");
  expect(mutations()[1]).toEqual({ requestId: expect.any(String), scopeId: "shot", op: "saveEntry", kind: "idea", text: "Not a request" });
});

test("changed references and unknown models invalidate suggestions without replacing a local draft", async () => {
  const dest = composeKey({ projectId: "atlas" });
  await writeJournal(storageKey("mac", "shot"), { drafts: { [dest]: { text: "protected" } }, pending: [] });
  await compose("Request"); await press("More options");
  await pick("References · 0", "proof");
  const suggestion = { reason: "reference" as const, projectId: "atlas", alternatives: [] };
  api.mockResolvedValueOnce({ ...response, entries: [], suggestion });
  await press("Suggest project and model"); expect(action("Confirm suggestion")).toBeUndefined();
  api.mockResolvedValueOnce({ ...response, suggestion: { ...suggestion, model: "missing" } });
  await press("Suggest project and model"); expect(action("Confirm suggestion")).toBeUndefined();
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model"); await press("Confirm suggestion");
  expect(messages()).toContain("Your draft was not moved");
  expect((await readJournal(storageKey("mac", "shot"))).drafts[dest]?.text).toBe("protected");
  expect(mutations()).toEqual([]);
});

test("marking and forgetting records never verify the result; manual delivery does not bind a preview", async () => {
  const confirm = dialogs(); setupProof(false); await mount(screen()); await press("All items"); await openCard("Spring page proofs");
  await press("View project"); await press("Back");
  await press("Record delivery and verification (optional)"); await press("Rework"); await press("Delivered"); await press("Manual delivery without a preview");
  await input("Build ID", "r4"); await input("Evidence and environment", "Saw the proof");
  await press("Record delivery and verification (optional)"); expect(field("Build ID")).toBeUndefined();
  await press("Record delivery and verification (optional)"); expect(field("Build ID").props.value).toBe("r4");
  expect(field("Evidence and environment").props.value).toBe("Saw the proof"); expect(mutations()).toEqual([]);
  await press("Record outcome"); await confirm(); expect(mutations()[0]).not.toHaveProperty("artifactId");
  await openCard("Spring page proofs");
  expect(action("Mark read")).toBeUndefined(); expect(action("Forget record")).toBeUndefined(); expect(messages()).not.toContain("proof-run");
  await press("Manage record"); expect(messages()).toContain("proof-run"); await press("Mark read"); await press("Pin"); await press("Fold");
  expect(mutations().slice(1)).toEqual(["seen", "pinned", "folded"].map(flag => expect.objectContaining({ op: "mark", id: "proof", [flag]: true })));
  await press("Forget record"); await confirm(); expect(mutations().at(-1)).toMatchObject({ op: "forgetEntry", id: "proof", projectId: "atlas" });
});

test("JPEG parsing stops at malformed markers, incomplete headers and oversized dimensions; a decoder error fails closed", () => {
  const entry = setupProof(false);
  const check = (suffix: number[]) => checkedPreview({ ...response, preview: rasterProof(Buffer.from([255, 216, ...suffix]), "image/jpeg") }, "shot", entry, a.id);
  const frame = [255, 192, 0, 8, 8, 0, 1, 0, 1, 0];
  expect(check([255, 224, 0, 2, ...frame])).toBeDefined();
  expect(check([255, 194, ...frame.slice(2)])).toBeDefined();
  for (const bytes of [[], [0, ...frame], Array(11).fill(255), [255, 218, ...frame.slice(2)], [255, 217, ...frame.slice(2)], [255, 193, ...frame.slice(2)], [255, 192, 0, 1, ...frame], [255, 192, 0, 99, ...frame], [255, 192, 0, 8, 8, 255, 255, 0, 2, 0]]) {
    expect(check(bytes)).toBeUndefined();
  }
  const decode = globalThis.atob;
  try {
    globalThis.atob = () => { throw new Error("invalid"); };
    expect(check(frame)).toBeUndefined();
  } finally { globalThis.atob = decode; }
});

test("image delivery waits for the native decoder, discards failing images and ignores late load events", async () => {
  setupProof(false);
  const png = rasterProof(Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64"), "image/png");
  await mount(screen()); await press("All items"); await openCard("Spring page proofs");
  api.mockResolvedValueOnce({ ...response, preview: png }).mockResolvedValueOnce({ ...response, preview: b }).mockResolvedValueOnce({ ...response, preview: png });
  await press("Preview 1 · First");
  expect(checkedPreview({ ...response, preview: png }, "shot", response.entries[0]!, a.id)).toEqual(png);
  expect(messages()).not.toContain("Preview missing");
  expect(action("Select this version").props.disabled).toBe(true);
  const first = tree.root.findByType(Image).props.onLoad;
  act(() => first()); expect(action("Selected")).toBeDefined();
  await press("Preview 2 · Second"); await press("Preview 1 · First");
  const selectEarlier = action("Select this version").props.onPress;
  act(() => tree.root.findByType(Image).props.onError()); act(() => first());
  act(() => selectEarlier());
  expect(action("Selected")).toBeUndefined(); expect(messages()).toContain("Preview missing");
});

test("assignment reads the previous project at confirmation; references preserve limits and a named existing receiver", async () => {
  const confirm = dialogs();
  response.projects.push({ ...response.projects[0]!, id: "art", name: "Design", sessionIds: ["photo"] });
  response.sessions.push({ ...response.sessions[1]!, id: "photo", title: "Editorial photos", runId: "r1" });
  await mount(screen()); await tab(1); await openCard("Trail journal");
  await pick("Assign a conversation · Choose", "photo"); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "assign", previousProjectId: "art", projectId: "atlas" });
  await press("Print proof"); await press("Continue here"); await input("What do you need?", "Make one");
  const suggestion = { reason: "explicit" as const, projectId: "atlas", alternatives: [] };
  api.mockResolvedValueOnce({ ...response, suggestion: { ...suggestion, sessionId: "photo" } });
  await press("More options");
  await press("Suggest project and model"); expect(action("Confirm suggestion")).toBeUndefined();
  api.mockResolvedValueOnce({ ...response, suggestion: { ...suggestion, projectId: "art" } });
  await press("Suggest project and model"); expect(action("Confirm suggestion")).toBeUndefined();
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model");
  expect(messages()).toContain("Existing conversation keeps its model");
  await press("Confirm suggestion"); expect(field("What do you need?").props.value).toBe("Make one");
});

test("only an explicit same-project suggestion changes the new-session model; stale confirmations are ignored", async () => {
  response.models = ["models/A"];
  await compose("Find a destination"); await press("More options");
  await pick("Project · Create a new project", "atlas");
  await pick("Project · Trail journal", "atlas");
  await press("Suggest project and model"); expect(messages()).toContain("Suggestion unavailable");
  const suggestion = { reason: "name" as const, model: "models/A", alternatives: [] };
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model");
  const stale = action("Confirm suggestion").props.onPress;
  await more("refresh"); await act(async () => stale());
  expect(messages()).toContain("Computer default");
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model"); await press("Confirm suggestion");
  expect(messages()).toContain("models/A");
  response.models = []; await more("refresh"); await press("Send"); expect(mutations()).toEqual([]);
});

test("the reference picker caps selected IDs at 32 without truncating or silently sending", async () => {
  response.entries = Array.from({ length: 33 }, (_, i) => ({ ...response.entries[0]!, id: `e${i}`, projectId: undefined, buildId: undefined }));
  const key = composeKey({});
  const references = response.entries.slice(0, 32).map(({ id, title }) => ({ id, title }));
  await writeJournal(storageKey("mac", "shot"), { drafts: { [key]: { text: "Notes", references } }, pending: [] });
  await mount(screen()); await press("Review target and content"); await press("More options");
  await press("References · 32");
  const sheet = tree.root.findByType(SelectionSheet);
  expect(sheet.props.options.at(-1).disabled).toBe(true);
  act(() => sheet.props.onSelect("e32"));
  expect(sheet.props.selectedValues).toHaveLength(32);
  expect(sheet.props.selectedValues).not.toContain("e32");
  expect(mutations()).toHaveLength(0);
});

test("project details keep origin and restrictions visible without exposing technical IDs or another project's memory source", async () => {
  response.projects[0]!.description = "A paper journal";
  response.sessions[1]!.model = "studio/print";
  response.entries.push({ ...response.entries[0]!, id: "foreign-id", projectId: "other", title: "Private work elsewhere" });
  response.memories = [{ id: "memo", revision: 3, projectId: "atlas", kind: "decision", text: "Ask before printing", source: "Editorial",
    workId: "foreign-id", state: "stale", access: "shareable", required: true }];
  await mount(screen()); await tab(1); await openCard("Trail journal");
  expect(messages()).toContain("A paper journal"); expect(action("Remove empty project")).toBeUndefined();
  await press("Print proof"); expect(messages()).toContain("Trail journal"); expect(messages()).not.toContain("studio/print");
  await press("Conversation details"); expect(messages()).toContain("studio/print");
  await press("Back"); await press("Memory"); await flush();
  expect(messages()).toContain("Work not loaded"); expect(messages()).toContain("Stale"); expect(messages()).toContain("Required");
  expect(messages()).not.toContain("Private work elsewhere"); expect(messages()).not.toContain("foreign-id");
  expect(mutations()).toEqual([]);
});

test("a duty without project membership stays a draft; removal is blocked by a live duty even with no conversations", async () => {
  response.projects[0]!.sessionIds = [];
  response.projects[0]!.goal = ""; response.projects[0]!.description = "Print a journal";
  response.entries = [];
  await mount(screen()); await tab(1); await openCard("Trail journal");
  await press("Project settings"); expect(action("Remove empty project").props.disabled).toBe(true);
  await press("+ Draft ongoing duty"); expect(messages()).toContain("Assign a source");
  expect(action("Save draft").props.disabled).toBeTruthy();
  setResponse({ ...response, projects: [], duties: [] }); await more("refresh");
  expect(action("Save draft").props.disabled).toBeTruthy(); await more("duties");
  expect(messages()).toContain("Nothing starts");
});

test("disabled checks and previews cannot act during a refresh or authorize a changed record", async () => {
  const entry = setupProof(false);
  const blank = proof(a.id, a.title, " ");
  expect(checkedPreview({ ...response, preview: blank }, "shot", entry, a.id)).toBeUndefined();
  await mount(screen()); await press("All items"); await openCard("Spring page proofs");
  await press("Record delivery and verification (optional)"); await press("Record outcome"); expect(mutations()).toEqual([]);
  let resolve!: (value: CouncilSnapshot) => void;
  api.mockImplementationOnce(async () => response).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await more("refresh");
  expect(action("Preview 1 · First").props.disabled).toBeTruthy();
  await press("Preview 1 · First"); expect(api.mock.calls.filter(([, req]) => req.op === "preview")).toHaveLength(0);
  await act(async () => { resolve({ ...response, entries: [] }); });
  expect(messages()).toContain("Version or status changed");
});

test("reference changes during an inspection are blocked, and an old receiver confirmation never moves newer text", async () => {
  const confirm = dialogs();
  await mount(screen()); await press("Review target and content");
  await press("More options");
  await press("Suggest project and model"); expect(api).toHaveBeenCalledTimes(2);
  await input("What do you need?", "First"); await pick("Project · Create a new project", "atlas");
  await pick("Conversation · New conversation", "press");
  await input("What do you need?", "Changed"); await confirm();
  expect(field("What do you need?").props.value).toBe("Changed"); expect(messages()).toContain("Your draft was not moved");
  await pick("References · 0", "proof");
  let resolve!: (value: CouncilSnapshot) => void;
  api.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await press("Suggest project and model");
  expect(action("Remove").props.disabled).toBeTruthy(); await press("Remove");
  await act(async () => { resolve(response); });
  expect(action("References · 1")).toBeDefined(); expect(mutations()).toHaveLength(0);
});

test("failed project, memory and duty edits keep forms intact for review; phase and build restrictions can be cleared", async () => {
  const refuse = () => api.mockRejectedValueOnce(new Error("COUNCIL_INVALID"));
  const until = Date.now() + 30 * 86400000;
  response.projects[0]!.sessionIds.push("unlisted");
  response.memories = [{ id: "memo", revision: 2, projectId: "atlas", kind: "decision", text: "No prints", source: "brief", topic: "Spring", build: "r1", workId: "proof", state: "active", access: "shareable", required: false, validUntil: until }];
  await mount(screen()); await tab(1); await openCard("Trail journal");
  await press("Project settings"); await pick("Plan · Project default · Explore together", ""); expect(mutations()).toHaveLength(0);
  await press("Edit"); await input("Name", "Keep this"); refuse(); await press("Save");
  expect(field("Name").props.value).toBe("Keep this"); await press("Cancel");
  await press("Memory"); await flush(); await press("Correct");
  await press("Topic and build"); await input("Topic (optional)", ""); await input("Build (optional)", "");
  await pick("Work scope · Spring page proofs", "");
  const validity = `Validity · ${new Date(until).toLocaleString()}`;
  await pick(validity, String(until)); await pick(validity, "");
  refuse(); await press("Save shareable memory"); expect(field("Content").props.value).toBe("No prints");
  expect(mutations()[1]).toMatchObject({ op: "saveMemory", memory: { topic: undefined, build: undefined, validUntil: undefined, workId: undefined } });
  await press("Back"); await flush(); await press("+ Draft ongoing duty");
  await input("What to protect", "Layout"); await pick("Evidence conversation · Choose", "press");
  await input("Version to watch (exact build ID)", "v4"); await input("Check criteria", "Bleed");
  refuse(); await press("Save draft"); expect(field("What to protect").props.value).toBe("Layout");
});

test("session and project controls keep an unavailable session distinct from another session in the same folder", async () => {
  const confirm = dialogs();
  response.projects[0]!.sessionIds.push("missing"); response.sessions[1]!.runId = "r42";
  response.sessions.push({ ...response.sessions[1]!, id: "unassigned", title: "No home" });
  await mount(screen()); await tab(1); await openCard("Trail journal");
  await press("missing"); expect(action("Open conversation")).toBeUndefined();
  await pick("Project membership · Trail journal", ""); await confirm("missing");
  expect(mutations()[0]).toMatchObject({ op: "assign", sessionId: "missing", previousProjectId: "atlas", projectId: null });
  await press("Back"); await press("Back"); await press("Unassigned conversations · 1"); await openCard("No home");
  expect(messages()).not.toContain("r42"); await press("Conversation details"); expect(messages()).toContain("r42");
  await pick("Project membership · Unassigned", "atlas"); await confirm();
  expect(mutations()[1]).toMatchObject({ op: "assign", previousProjectId: null, sessionId: "unassigned" });
});

test("frozen trials offer revocation but not promotion and conflicting policy edits require another review", async () => {
  const confirm = dialogs();
  response.trials = [{ id: "trial", revision: 5, status: "trial", evidence: "print log", title: "Proof", projectId: "atlas" }];
  response.models = ["local/a", "local/b"];
  response.policy = { ...response.policy, frozen: true, profiles: response.models.map(model => ({ model, phases: ["plan"], localOnly: false })) };
  await mount(settings()); await press("Advanced settings"); await press("Trials and evidence");
  expect(action("Promote").props.disabled).toBe(true); expect(action("Revoke").props.disabled).toBeFalsy();
  await press("Advanced: models and roles"); await press("Review"); await press("Save settings");
  api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await confirm();
  expect(action("Discard changes")).toBeDefined();
  response.policy = { ...response.policy, revision: 8 }; await press("Refresh");
  expect(messages()).toContain("Policy changed"); expect(action("Save settings").props.disabled).toBeTruthy();
});

test("exploration defaults to planning and changing destinations never forwards to a blocked or missing session", async () => {
  const confirm = dialogs();
  await mount(screen()); await pick("Choose intent", "explore");
  await press("More options");
  expect(action("Plan").props.selected).toBe(true);
  await pick("Project · Create a new project", "atlas"); await pick("Conversation · New conversation", "cover");
  expect(messages()).toContain("pending question"); await pick("Conversation · Cover design", "");
  await pick("Project · Trail journal", ""); await pick("Workspace on host · Fresh private workspace", "editorial");
  await input("What do you need?", "Use these materials");
  await pick("Workspace on host · Studio files", ""); await confirm();
  await pick("Project · Create a new project", "atlas"); await pick("Conversation · New conversation", "press"); await confirm();
  await pick("References · 0", "proof");
  response.entries = []; response.sessions = []; response.projects[0]!.paused = true; await more("refresh");
  expect(messages()).toContain("A reference changed"); expect(messages()).toContain("Project paused"); expect(messages()).toContain("Original target changed");
  expect(action("Discuss").props.disabled).toBeTruthy(); await press("Discuss"); expect(mutations()).toHaveLength(0);
});

test("a rejected delivery or deletion cannot clear evidence, and reselecting a preview request never overwrites edits", async () => {
  const confirm = dialogs(); const entry = setupProof(true);
  Object.assign(entry, { accept: "Match dimensions", seen: true, pinned: true });
  await mount(screen()); await openCard(entry.title);
  await press("Manage record"); expect(messages()).toContain("Match dimensions"); expect(action("Unpin")).toBeDefined(); expect(action("Mark unread")).toBeDefined();
  await press("Draft a preview request"); await input("What do you need?", "my request"); await press("Back");
  await press("Draft a preview request"); expect(field("What do you need?").props.value).toBe("my request"); await press("Back");
  await press("Record delivery and verification (optional)"); await press("Delivered"); await input("Evidence and environment", "tested"); expect(action("Record outcome").props.disabled).toBeTruthy();
  await press("Rework"); await press("Record outcome"); api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await confirm();
  expect(field("Evidence and environment").props.value).toBe("tested");
  await press("Manage record"); await press("Forget record"); api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await confirm();
  expect(action("Forget record")).toBeDefined();
  setResponse({ ...response, entries: [{ ...entry, revision: 13 }] }); await more("refresh");
  expect(messages()).toContain("Version or status changed");
  expect(action("Record outcome")).toBeUndefined();
});

test("unassigned results and an empty project remain visible after rejected deletions", async () => {
  const confirm = dialogs();
  response.entries[0] = { ...response.entries[0]!, kind: "result", projectId: undefined };
  response.projects.push({ ...response.projects[0]!, id: "empty", name: "Empty", sessionIds: [] });
  await mount(screen()); await openCard("Spring page proofs");
  expect(action("Draft a preview request").props.disabled).toBe(true);
  await press("Manage record"); await press("Forget record"); api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "forgetEntry", projectId: "" });
  await press("Back"); await tab(1); await openCard("Empty");
  await press("Project settings"); await press("Remove empty project"); api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await confirm();
  expect(action("Remove empty project")).toBeDefined();
});

test("an unbound delivered version cannot silently acquire an unrelated preview on a second record", async () => {
  const entry = setupProof(false); entry.status = "delivered"; entry.buildId = "v3";
  await mount(screen()); await openCard(entry.title); await press("Record delivery and verification (optional)"); await press("Delivered");
  expect(action("Manual delivery without a preview")).toBeUndefined();
  expect(messages()).toContain("Manual evidence only");
});

test("consent can be withdrawn, failed sends leave the draft, and no suggestion may bypass the chosen destination", async () => {
  response.projects.push({ ...response.projects[0]!, name: "New", id: "new", sessionIds: [] });
  await compose("Compare"); await press("More options");
  await pick("References · 0", "proof"); await pick("Project · Create a new project", "new");
  await press("Allow cross-project references once"); await press("Withdraw cross-project consent"); expect(action("Send").props.disabled).toBeTruthy();
  await press("Allow cross-project references once"); api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await press("Send");
  expect(action("Send").props.disabled).toBeTruthy(); expect(field("What do you need?").props.value).toBe("Compare");
  expect(mutations()).toHaveLength(1);
});

test("a suggestion without an explicit project must keep the existing session in its chosen project", async () => {
  await mount(screen()); await tab(1); await openCard("Trail journal"); await press("Print proof"); await press("Continue here");
  await input("What do you need?", "Check");
  api.mockResolvedValueOnce({ ...response, suggestion: { reason: "none", alternatives: [] } }); await press("More options");
  await press("Suggest project and model");
  expect(messages()).toContain("No project matched"); expect(action("Confirm suggestion")).toBeUndefined();
  expect(mutations()).toEqual([]);
});
