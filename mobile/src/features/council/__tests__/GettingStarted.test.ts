import {
  action, api, dialogs, field, flush, input, messages, mockRemote, more, mount, mutations, pick, press,
  response, screen, settings, props, setLanguage, setResponse, tab, tree, update,
} from "./harness";
import { act } from "react-test-renderer";
import { councilExamples } from "@future-os/remote-protocol";
import { readJournal, storageKey } from "../journal";
import { SelectionSheet } from "../../../components/SelectionSheet";

function emptyToday() {
  setResponse({ ...response, sessions: [], projects: [], entries: [], duties: [] });
}
function suggestions() {
  emptyToday();
  response.sessions = ["Cover", "Index"].map((title, i) => ({
    title, id: `page-${i}`, updatedAtMs: 20 - i, cwd: "/studio/Book", status: "idle", submitStamp: `stamp-${i}`,
  }));
}

test("three practice briefs handle choices and estimates locally, without adding decisions, drafts or receipts", async () => {
  emptyToday();
  await mount(screen());
  const examples = councilExamples(false);
  const calls = api.mock.calls.length;
  expect(messages()).toContain("Nothing needs your decision");
  expect(action("Review →")).toBeUndefined();
  expect(examples).toHaveLength(3);
  for (const [i, q] of examples.entries()) {
    expect(messages()).toContain(q.title);
    await press(`Example ${i + 1} · ${q.title}`);
    await press(q.options[0]!.label);
    expect(messages()).toContain(q.options[0]!.note);
    await press(q.options[1]!.label);
    expect(messages()).not.toContain(q.options[0]!.note);
    expect(messages()).toContain(q.options[1]!.note);
  }
  await press("300");
  expect(messages()).toContain("1,500 CNY");
  expect(messages()).not.toContain("add it to your note");
  await press("Hide examples");
  await tab(2); await tab(0);
  expect(messages()).not.toContain(examples[0]!.title);
  await press("Show examples");
  expect(messages()).toContain(examples[0]!.title);
  expect(api.mock.calls).toHaveLength(calls);
  expect(await readJournal(storageKey("mac", "shot"))).toEqual({ drafts: {}, pending: [] });
  await press("All to-dos");
  expect(messages()).not.toContain(examples[0]!.title);
  expect(messages()).toContain("No matching records");
});

test("actual questions, permission requests and results each take precedence over examples", async () => {
  const [question, session] = response.sessions;
  const result = response.entries[0]!;
  emptyToday();
  response.sessions = [question!];
  await mount(screen());
  expect(action("Hide examples")).toBeUndefined();
  setResponse({ ...response, sessions: [{ ...session!, status: "approval" }] }); await more("refresh");
  expect(action("Hide examples")).toBeUndefined();
  setResponse({ ...response, sessions: [], entries: [result] }); await more("refresh");
  expect(action("Hide examples")).toBeUndefined();
  setResponse({ ...response, sessions: [], entries: [{ ...result, kind: "result", status: "saved" }] }); await more("refresh");
  expect(action("Hide examples")).toBeUndefined();
  setLanguage("zh-CN"); emptyToday(); await more("refresh");
  expect(messages()).toContain(councilExamples(true)[0]!.title);
  await press("前往项目 →");
  expect(action("开始一件新工作")).toBeUndefined();
  await press("更多");
  expect(tree.root.findByType(SelectionSheet).props.options).toContainEqual({ value: "new", label: "开始一件新工作" });
});

test("project preview confirms only the renamed selection and submits stamped IDs to the connected account", async () => {
  const confirm = dialogs();
  suggestions();
  await mount(screen()); await press("See suggested projects →"); await press("New · Book · 2 chats");
  expect(field("Project name").props.value).toBe("Book");
  await input("Project name", "  ");
  expect(action("Create project").props.disabled).toBe(true);
  await input("Project name", "  Spring  ");
  await press("Cover"); await press("Index");
  expect(action("Create project").props.disabled).toBe(true);
  await press("Create project"); await press("Cover");
  expect(action("Create project").props.disabled).toBe(false);
  await press("Create project");
  expect(mutations()).toEqual([]);
  response.projects = [{ id: "spring", name: "Spring", description: "", goal: "", brief: "", participation: "delegate", paused: false, revision: 1, sessionIds: ["page-0"] }];
  await confirm("Studio\nSpring\n• Cover");
  expect(mutations()).toEqual([{ op: "createFromSessions", scopeId: "shot", requestId: expect.any(String), name: "Spring", sessions: [{ id: "page-0", stamp: "stamp-0" }] }]);
  expect(messages()).toContain("Saved");
  expect(messages()).toContain("Spring");
  await press("New · Book · 1 chat"); await input("Project name", " spring ");
  expect(action("Create project").props.disabled).toBe(true);
  expect(messages()).toContain("already in use");
  expect(await readJournal(storageKey("mac", "shot"))).toEqual({ drafts: {}, pending: [] });
});

test("expired, superseded and offline project confirmations cannot create a project", async () => {
  const confirm = dialogs();
  suggestions();
  await mount(screen()); await tab(1); await press("New · Book · 2 chats"); await press("Create project");
  await act(async () => { jest.advanceTimersByTime(60_001); });
  expect(action("Create project").props.disabled).toBe(true);
  await confirm();
  await press("Check");
  await press("Create project"); await more("refresh"); await confirm();
  await press("Create project");
  mockRemote.desktopOnline = mockRemote.desktopReadable = false;
  await update(); await flush(); await confirm();
  expect(action("Create project").props.disabled).toBe(true);
  expect(mutations()).toEqual([]);
});

test("a stale suggestion refreshes and requires a new confirmation, while an uncertain write stays reserved", async () => {
  const confirm = dialogs();
  suggestions();
  await mount(screen()); await tab(1); await press("New · Book · 2 chats"); await press("Create project");
  api.mockRejectedValueOnce(new Error("COUNCIL_STALE"));
  await confirm();
  expect(messages()).toContain("Check the name and selection again");
  expect(api.mock.calls.at(-1)![1].op).toBe("snapshot");
  expect(action("Create project").props.disabled).toBe(false);
  await press("Create project"); api.mockRejectedValueOnce(new Error("transport")); await confirm();
  await press("Check");
  expect(action("Create project").props.disabled).toBe(true);
  expect(mutations()).toHaveLength(2);
  expect((await readJournal(storageKey("mac", "shot"))).pending).toEqual([{ requestId: expect.any(String), slot: "createFromSessions", expected: "saved" }]);
});

test("Council settings expose defaults and phase picks before the advanced pool, preserving local-only restrictions", async () => {
  const confirm = dialogs();
  response.models = ["provider/main", "local/check"];
  response.policy.profiles = [{ model: "local/check", phases: ["review"], localOnly: true }];
  await mount(screen()); await press("More");
  const sheet = tree.root.findByType(SelectionSheet);
  expect(sheet.props.options).toContainEqual({ value: "policy", label: "Council settings" });
  await act(async () => { sheet.props.onClose(); sheet.props.onSelect("policy"); });
  expect(props.onSettings).toHaveBeenCalled();
  act(() => tree.unmount()); await mount(settings());
  expect(messages()).toContain("Existing ones keep their model");
  await pick("Coordinator model · Computer default", "provider/main"); await press("Advanced settings"); await press("Suggest");
  expect(messages()).toContain("Suggest a model by phase");
  await pick("Plan · Unassigned", "local/check");
  expect(action("Automatic").props.selected).toBe(true);
  expect(messages()).toContain("Unassigned phases");
  await pick("Implement · Unassigned", "provider/main");
  expect(messages()).not.toContain("Unassigned phases");
  await pick("Review · local/check · Local only", "");
  expect(action("Pause improvements").props.disabled).toBe(true);
  await press("Save settings"); expect(mutations()).toEqual([]); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "savePolicy", scopeId: "shot", policy: { coordinatorModel: "provider/main", mode: "auto", profiles: [
    { model: "local/check", phases: ["plan"], localOnly: true }, { model: "provider/main", phases: ["implement"], localOnly: false },
  ] } });
  setResponse({ ...response, models: [] }); await press("Refresh"); await press("Suggest");
  expect(action("Save settings").props.disabled).toBe(true);
  expect(messages()).toContain("Check model availability");
});
