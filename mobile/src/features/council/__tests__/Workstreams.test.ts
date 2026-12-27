import {
  action, api, dialogs, field, input, messages, more, mount, mutations, openCard, press,
  response, screen, setLanguage, setResponse, tab, tree,
} from "./harness";
import { act } from "react-test-renderer";
import { ScrollView } from "react-native";
import { councilScene, councilShotRequest } from "../../../../shot/mock/council";

async function openProject() {
  await mount(screen()); await tab(1); await openCard("Trail journal");
}
const filter = (id: string) => tree.root.findAll(n => n.props.testID === `council-workstream-${id}` && !!n.props.onPress)[0];
const base = { op: "workstream", projectId: "atlas", revision: 4, scopeId: "shot", requestId: expect.any(String) };

test("overlap is counted once per filter; untagged work stays in All and project actions stay project-wide", async () => {
  const project = response.projects[0]!;
  project.sessionIds.push("notes");
  response.sessions.push({ ...response.sessions[0]!, id: "notes", title: "Printer notes", question: { ...response.sessions[0]!.question!, id: "other", kind: "decision" } });
  project.workstreams![0]!.sessionIds.push("cover", "moved");
  project.workstreams!.push({ id: "empty", name: "Paper", sessionIds: ["moved"] });
  response.entries.push({ ...response.entries[0]!, id: "loose", sessionId: undefined, title: "Unsorted proof" });
  await openProject();
  expect(filter("all")!.props.accessibilityLabel).toBe("All 3");
  expect(filter("design")!.props.accessibilityLabel).toBe("Cover 1");
  expect(messages()).toContain("Cover · Print");
  expect(action("Decisions 1")).toBeDefined(); expect(action("Invitations 1")).toBeDefined();
  await press("Cover 1");
  expect(action("Print proof")).toBeUndefined(); expect(action("Printer notes")).toBeUndefined();
  expect(messages()).not.toContain("Spring page proofs"); expect(messages()).not.toContain("Unsorted proof");
  expect(action("Decisions 1")).toBeUndefined(); expect(action("Invitations 1")).toBeDefined();
  await press("Print 2"); expect(messages()).toContain("Spring page proofs");
  await press("Paper 0"); expect(messages()).toContain("No conversations in this workstream");
  expect(action("Invitations 1")).toBeUndefined(); expect(action("Cover design")).toBeUndefined();
  await press("Project settings"); expect(action("Remove empty project").props.disabled).toBe(true);
  expect(messages()).toContain("Preflight check"); expect(action("Memory")).toBeDefined();
  await press("All 3"); expect(action("Printer notes")).toBeDefined(); expect(messages()).toContain("Unsorted proof");
  expect(mutations()).toEqual([]);
});

test("return from a conversation or brief restores the same project view, draft and scroll, not the next visit", async () => {
  await openProject(); await press("Cover 1"); await press("Edit"); await input("Goal", "Working draft");
  const original = tree.root.findAllByType(ScrollView).find(n => n.props.testID === "council-project")!;
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 111 } } }));
  await press("Cover design"); await press("Review question");
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 0 } } }));
  await press("Back"); await press("Back");
  expect(original.instance.scrollTo).toHaveBeenCalledWith({ y: 111, animated: false });
  expect(filter("design")!.props.accessibilityState.selected).toBe(true);
  await press("Invitations 1"); await press("Back");
  expect(action("Print proof")).toBeUndefined(); expect(field("Goal").props.value).toBe("Working draft");
  await press("Back"); await openCard("Trail journal");
  expect(filter("all")!.props.accessibilityState.selected).toBe(true);
});

test("creating, renaming and removing use the workstream revision and stable filter id, not the project revision", async () => {
  const confirm = dialogs(); const project = response.projects[0]!;
  await openProject(); await press("Cover 1"); await press("Manage workstreams"); await press("Add workstream");
  await input("Workstream name", " print "); expect(action("Save name").props.disabled).toBe(true);
  await press("Save name"); expect(mutations()).toEqual([]);
  await input("Workstream name", "  Layout "); await press("Save name");
  await press("Rename"); expect(action("Save name").props.disabled).toBe(true); expect(messages()).not.toContain("already in use");
  await input("Workstream name", "Design");
  project.workstreams![0]!.name = "Design";
  await press("Save name"); expect(filter("design")!.props.accessibilityLabel).toBe("Design 1");
  expect(filter("design")!.props.accessibilityState.selected).toBe(true);
  await press("Remove"); expect(mutations()).toHaveLength(2);
  project.workstreams!.shift(); await confirm("Studio · Trail journal · Design");
  expect(filter("all")!.props.accessibilityState.selected).toBe(true);
  expect(action("Cover design")).toBeDefined(); expect(action("Print proof")).toBeDefined();
  expect(mutations()).toEqual([{ ...base, action: "create", name: "Layout" }, { ...base, action: "rename", id: "design", name: "Design" }, { ...base, action: "remove", id: "design" }]);
});

test("manual choices include overlaps, an explicit empty set, and reset even after the last workstream disappears", async () => {
  const project = response.projects[0]!;
  await openProject(); await press("Cover design");
  expect(action("Cover")).toBeUndefined(); expect(messages()).toContain("Automatic · Cover · Print"); await press("Workstreams");
  expect(action("Cover").props.selected).toBe(true); expect(action("Print").props.selected).toBe(true);
  expect(action("Use automatic sorting")).toBeUndefined();
  await press("Save selection"); await press("Cover"); await press("Print"); await press("Save selection");
  await press("Back"); await press("Print proof"); await press("Workstreams"); await press("Cover"); await press("Save selection");
  setResponse({ ...response, projects: [{ ...project, workstreamRevision: 5, workstreams: undefined }] }); await more("refresh");
  await press("Use automatic sorting");
  expect(mutations()).toEqual([
    { ...base, action: "set", sessionId: "cover", ids: ["design", "print"] }, { ...base, action: "set", sessionId: "cover", ids: [] },
    { ...base, action: "set", sessionId: "press", ids: ["print", "design"] }, { ...base, revision: 5, action: "reset", sessionId: "press" },
  ]);
});

test("host errors retain edits; newer versions require review rather than applying an old selection or name", async () => {
  const project = response.projects[0]!;
  await openProject(); await press("Manage workstreams"); await press("Rename"); await input("Workstream name", "Proofs");
  api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await press("Save name");
  expect(field("Workstream name").props.value).toBe("Proofs"); expect(messages()).toContain("Host declined");
  setResponse({ ...response, projects: [{ ...project, workstreamRevision: 5 }] }); await more("refresh");
  expect(action("Save name").props.disabled).toBe(true); await press("Cancel");
  await press("Print proof"); await press("Workstreams"); await press("Cover");
  setResponse({ ...response, projects: [{ ...project, workstreamRevision: 6 }] });
  api.mockRejectedValueOnce(new Error("COUNCIL_STALE")); await press("Save selection");
  expect(action("Save selection").props.disabled).toBe(true); expect(messages()).toContain("Workstreams changed");
  await press("Workstreams"); expect(messages()).toContain("Workstreams changed"); await press("Workstreams");
  await press("Save selection"); expect(mutations()).toHaveLength(2); await press("Cancel");
  expect(action("Cover").props.selected).toBe(false); expect(action("Save selection").props.disabled).toBe(false);
});

test("an older host never shows workstream controls, while an empty current project can add the first workstream", async () => {
  const project = response.projects[0]!;
  delete project.workstreamRevision;
  await openProject(); expect(filter("all")).toBeUndefined(); expect(messages()).not.toContain("Manage workstreams");
  await press("Print proof"); expect(action("Save selection")).toBeUndefined(); await press("Back");
  setResponse({ ...response, projects: [{ ...project, workstreams: undefined, workstreamRevision: 1 }] });
  await more("refresh"); await press("Manage workstreams"); await press("Add workstream");
  await input("Workstream name", "Editorial"); await press("Save name");
  expect(mutations()).toEqual([{ ...base, action: "create", name: "Editorial", revision: 1 }]);
});

test("the optional discovery demo remains read-only and shows localized overlap without changing membership", async () => {
  const shot = councilShotRequest(true, "?councilDiscovery=1");
  const group = await shot("mac", { op: "discoverProjects", scopeId: "shot", action: "poll", generation: "sample" });
  expect(group.discovery?.groups[0]).toMatchObject({ workstreams: ["印刷"], sessions: [{ title: "春刊纸张选择" }] });
  await expect(shot("mac", { op: "workstream", projectId: "atlas", scopeId: "shot", action: "remove", id: "print", revision: 4, requestId: "one" })).rejects.toThrow("COUNCIL_READ_ONLY");
  await expect(shot("mac", { op: "snapshot", scopeId: "other" })).rejects.toThrow("COUNCIL_SCOPE");
  expect((await shot("mac", { op: "status" })).projects).toEqual([]);
  const suggested = await shot("mac", { op: "suggest", scopeId: "shot", text: "春刊", intent: "explore", phase: "plan" });
  expect(suggested.suggestion?.projectId).toBe("atlas"); expect(suggested.projects[0]!.sessionIds).toEqual(["cover", "press"]);
});

test("Chinese demo offers a single horizontal filter row and exact manual choices", async () => {
  setLanguage("zh"); setResponse(councilScene(true));
  await mount(screen()); await tab(1); await openCard("山行编辑部");
  expect(tree.root.findAllByType(ScrollView).find(x => x.props.testID === "council-workstreams")!.props.horizontal).toBe(true);
  await press("封面 1"); expect(action("打样检查")).toBeUndefined(); await press("春刊封面");
  await press("工作方向"); expect(action("印刷").props.selected).toBe(true); expect(action("保存选择")).toBeDefined();
});
