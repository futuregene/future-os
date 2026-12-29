import { act } from "react-test-renderer";
import type { CouncilIntent, CouncilSnapshot } from "@future-os/remote-protocol";
import { readJournal, storageKey, writeJournal } from "../journal";
import { composeKey } from "../routes";
import { action, api, compose, dialogs, field, input, messages, more, mount, mutations, pick, press, response, screen, setLanguage } from "./harness";

const journal = storageKey("mac", "shot");
const suggestions = () => api.mock.calls.filter(([, r]) => r.op === "suggest");
function enable() {
  response.decider = { enabled: true, revision: 7 };
  response.autoIntent = true;
}
function reply(intent: CouncilIntent | "duty", projectId?: string): CouncilSnapshot {
  return { ...response, suggestion: { decider: true, reason: projectId ? "name" : "none", alternatives: [], intent, projectId } };
}

test("a fresh draft has one action, with project and mode out of the way", async () => {
  await compose("Make a packing list");
  expect(messages()).not.toContain("How to help");
  expect(messages()).not.toContain("Create a new project");
  expect(action("Send").props.disabled).toBe(false);
  await press("More options");
  expect(messages()).toContain("How to help");
  expect(messages()).toContain("Create a new project");
});

test("only Send asks this computer's Decider once, then ordinary work goes to a new conversation", async () => {
  enable();
  await compose("Make a packing list");
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status", "snapshot"]);
  expect(messages()).toContain("use credits");
  api.mockResolvedValueOnce(reply("delegate"));
  const send = action("Send").props.onPress;
  await act(async () => { send(); send(); });
  expect(api.mock.calls.slice(2)).toEqual([
    ["mac", { op: "suggest", automatic: true, deciderRevision: 7, scopeId: "shot", text: "Make a packing list", phase: "implement", intent: "delegate" }],
    ["mac", expect.objectContaining({ op: "submit", scopeId: "shot", text: "Make a packing list", phase: "implement", intent: "delegate" })],
  ]);
  expect(mutations()[0]).not.toHaveProperty("sessionId", expect.any(String));
});

test("local intent follows the words, not a model call on each edit, even on a legacy Decider host", async () => {
  response.decider = { enabled: true, revision: 1 };
  await compose("Just save a thought");
  expect(action("Save idea")).toBeDefined();
  await input("What do you need?", "Just discuss the cover");
  expect(action("Discuss")).toBeDefined();
  await press("Discuss");
  expect(suggestions()).toEqual([]);
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "explore", phase: "plan" })]);
});

test("the quick menu pins the user's choice, even if the draft sounds like a different intent", async () => {
  enable(); await mount(screen()); await pick("Choose intent", "idea");
  await input("What do you need?", "Make a packing list");
  await press("Save idea");
  expect(suggestions()).toEqual([]);
  expect(mutations()).toEqual([expect.objectContaining({ op: "saveEntry", kind: "idea" })]);
});

test("resuming or editing a legacy draft never opts into Decider until Auto is explicitly chosen", async () => {
  enable();
  await writeJournal(journal, { drafts: { [composeKey({})]: { text: "Existing" } }, pending: [] });
  await compose("Just save a thought");
  expect(action("Send")).toBeDefined();
  expect(messages()).not.toContain("On send, Decider");
  await press("More options"); await pick("How to help · Do the work", "auto");
  expect(messages()).toContain("On send, Decider");
  api.mockResolvedValueOnce(reply("idea")); await press("Save idea");
  expect(suggestions()).toHaveLength(1);
  expect(mutations()).toEqual([expect.objectContaining({ op: "saveEntry", kind: "idea" })]);
});

test("a suggested project needs review and cannot override model, role, stage or acceptance criteria", async () => {
  enable(); response.workControl = true; response.models = ["team/one"];
  await compose("Review the checklist"); await press("More options");
  await input("What counts as done? (optional)", "No printing");
  await pick("My role · Follow settings", "lead"); await pick("Model · Computer default", "team/one"); await press("Review");
  await press("More options");
  api.mockResolvedValueOnce(reply("delegate", "atlas")); await press("Send");
  expect(messages()).toContain("Suggested · Do the work · Trail journal");
  expect(messages()).not.toContain("How to help");
  expect(mutations()).toEqual([]);
  await press("Use suggestion");
  expect(mutations()).toEqual([]);
  expect(messages()).toContain("No tools or automatic review");
  await press("Send");
  expect(suggestions()).toEqual([["mac", { op: "suggest", automatic: true, deciderRevision: 7, text: "Review the checklist", phase: "review", intent: "delegate", scopeId: "shot" }]]);
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", projectId: "atlas", model: "team/one", involvement: "lead", phase: "review", accept: "No printing" })]);
});

test("a pending check cannot be redirected by a late project selection or lose the selected role", async () => {
  enable(); response.workControl = true;
  await compose("Make a packing list"); await press("More options");
  await pick("My role · Follow settings", "decisions");
  expect(messages()).toContain("You can get suggestions, but you reply.");
  let resolve!: (value: CouncilSnapshot) => void;
  api.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await press("Send");
  await pick("Project · Create a new project", "atlas");
  await act(async () => { resolve(reply("delegate")); });
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", involvement: "decisions", projectId: undefined })]);
});

test("a different intent stays a proposal until chosen, then follows the ordinary discussion path", async () => {
  enable(); await compose("What are my options?");
  api.mockResolvedValueOnce(reply("explore")); await press("Send");
  expect(messages()).toContain("Suggested · Discuss first");
  expect(action("Send")).toBeUndefined();
  await press("Use suggestion"); expect(mutations()).toEqual([]);
  await press("Discuss");
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "explore", phase: "plan" })]);
  expect(suggestions()).toHaveLength(1);
});

test("a legacy duty suggestion falls back to an explicit manual intent without opening a care draft", async () => {
  enable(); await compose("Check the print status each day");
  api.mockResolvedValueOnce(reply("duty", "atlas")); await press("Send");
  expect(messages()).toContain("Decider couldn’t tell what you meant");
  expect(mutations()).toEqual([]);
  await pick("Choose manually · Choose", "delegate"); await press("Send");
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "delegate", text: "Check the print status each day" })]);
  expect(suggestions()).toHaveLength(1);
});

test("monitoring wording is ordinary dispatch even on a host still offering duty", async () => {
  enable(); await compose("Keep watch for errors");
  api.mockResolvedValueOnce(reply("duty")); await press("Send");
  expect(messages()).toContain("Decider couldn’t tell what you meant");
  await pick("Choose manually · Choose", "delegate"); await press("Send");
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "delegate", text: "Keep watch for errors" })]);
  expect(suggestions()).toHaveLength(1);
});

test("a legacy duty suggestion scoped to the selected project still needs a manual choice", async () => {
  enable(); await compose("Keep watch for errors"); await press("More options"); await pick("Project · Create a new project", "atlas");
  api.mockResolvedValueOnce(reply("duty", "atlas")); await press("Send");
  expect(suggestions()[0]?.[1]).toMatchObject({ automatic: true, projectId: "atlas" });
  await pick("Choose manually · Choose", "delegate"); await press("Send");
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "delegate", projectId: "atlas", text: "Keep watch for errors" })]);
});

test("a changed project or conflicting old draft never gets replaced with the suggestion", async () => {
  enable(); const occupied = composeKey({ projectId: "atlas" });
  await writeJournal(journal, { drafts: { [occupied]: { text: "Original" } }, pending: [] });
  await compose("New note");
  api.mockResolvedValueOnce(reply("idea", "atlas")); await press("Send");
  const old = action("Use suggestion").props.onPress;
  await press("Use suggestion"); expect(messages()).toContain("Your draft was not moved");
  await more("refresh"); await act(async () => old());
  expect(action("Use suggestion")).toBeUndefined();
  const { drafts } = await readJournal(journal);
  expect(drafts[occupied]?.text).toBe("Original");
  expect(drafts[composeKey({})]?.text).toBe("New note");
  expect(mutations()).toEqual([]);
});

test.each(["timeout", "different conversation", "changed settings", "conflicting intent"])("%s requires a manual choice; never silently delegates or repeats a paid request", async reason => {
  enable(); await compose("Just discuss this");
  const result = reply("explore");
  if (reason === "different conversation") result.suggestion!.sessionId = "press";
  if (reason === "changed settings") result.decider = { enabled: true, revision: 8 };
  if (reason === "conflicting intent") result.suggestion!.intent = "delegate";
  if (reason === "timeout") api.mockRejectedValueOnce(new Error("timeout"));
  else api.mockResolvedValueOnce(result);
  const queuedPress = action("Discuss").props.onPress;
  await press("Discuss");
  await act(async () => queuedPress());
  expect(suggestions()).toHaveLength(1);
  expect(messages()).toContain("Nothing sent"); expect(action("Send")).toBeUndefined();
  expect(mutations()).toEqual([]);
  await pick("Choose manually · Choose", "explore"); await press("Discuss");
  expect(mutations()).toEqual([expect.objectContaining({ intent: "explore", phase: "plan" })]);
  expect(suggestions()).toHaveLength(1);
});

test.each(["edited", "closed", "refreshed"])("a slow decision cannot send after the draft is %s", async reason => {
  enable(); await compose("First");
  let resolve!: (value: CouncilSnapshot) => void;
  api.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await press("Send");
  expect(action("Send").props.disabled).toBe(true);
  if (reason === "edited") await input("What do you need?", "Second");
  else if (reason === "closed") await press("Back");
  else await more("refresh");
  await act(async () => { resolve(reply("delegate")); });
  expect(mutations()).toEqual([]);
  expect((await readJournal(journal)).drafts[composeKey({})]?.text).toBe(reason === "edited" ? "Second" : "First");
});

test.each(["conversation", "workspace", "references", "new project"])("a pinned %s skips the automatic request without changing a discussion to delegation", async pinned => {
  const confirm = dialogs(); enable(); await compose("Just discuss options"); await press("More options");
  if (pinned === "new project") await pick("Project · Create a new project", "");
  else if (pinned === "workspace") await pick("Workspace on host · Fresh private workspace", "editorial");
  else {
    await pick("Project · Create a new project", "atlas");
    if (pinned === "conversation") { await pick("Conversation · New conversation", "press"); await confirm(); }
    else await pick("References · 0", "proof");
  }
  await press("Discuss");
  expect(suggestions()).toEqual([]);
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "explore" })]);
});

test("Chinese wording exposes the credits notice and preserves the option to override a proposal", async () => {
  enable(); setLanguage("zh"); await mount(screen());
  await press("核对目标与内容"); await input("你想做什么？", "给我几个方案");
  expect(messages()).toContain("另扣费");
  api.mockResolvedValueOnce(reply("idea")); await press("交代工作");
  expect(messages()).toContain("建议 · 只记想法");
  await pick("手动选择 · 请选择", "explore"); await press("开始讨论");
  expect(suggestions()).toHaveLength(1);
  expect(mutations()).toEqual([expect.objectContaining({ intent: "explore" })]);
});
