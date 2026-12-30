import {
  action, field, input, messages, mount, mutations, openCard, press,
  response, screen, tab, tree,
} from "./harness";
import { act } from "react-test-renderer";
import { ScrollView } from "react-native";
import { councilShotRequest } from "../../../../shot/mock/council";

async function openProject() {
  await mount(screen()); await tab(1); await openCard("Trail journal");
}

test("a legacy host's labels never filter or decorate project and conversation pages", async () => {
  const project = response.projects[0]!;
  Object.assign(project, { workstreamRevision: 4, workstreams: [{ id: "cover", name: "Old label", sessionIds: ["cover", "moved"] }] });
  project.sessionIds.push("notes");
  response.sessions.push({ ...response.sessions[0]!, id: "notes", title: "Printer notes", question: { ...response.sessions[0]!.question!, id: "other", kind: "decision" } });
  response.entries.push({ ...response.entries[0]!, id: "loose", sessionId: undefined, title: "Unsorted proof" });
  await openProject();
  expect(messages()).not.toContain("Old label");
  expect(messages()).not.toContain("Manage workstreams");
  expect(messages()).toContain("Spring page proofs"); expect(messages()).toContain("Unsorted proof");
  for (const title of ["Decisions 1", "Invitations 1", "Print proof", "Printer notes", "Cover design"]) expect(action(title)).toBeDefined();
  await press("Cover design");
  expect(messages()).not.toContain("Old label"); expect(messages()).not.toContain("Workstreams");
  expect(messages()).toContain("Project membership");
  expect(mutations()).toEqual([]);
});

test("return from a conversation or brief restores the same project view, draft and scroll, not the next visit", async () => {
  await openProject(); await press("Brief and scope"); await press("Edit"); await input("Goal", "Working draft");
  const original = tree.root.findAllByType(ScrollView).find(n => n.props.testID === "council-project")!;
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 111 } } }));
  await press("Cover design"); await press("Review question");
  act(() => original.props.onScroll({ nativeEvent: { contentOffset: { y: 0 } } }));
  await press("Back"); await press("Back");
  expect(original.instance.scrollTo).toHaveBeenCalledWith({ y: 111, animated: false });
  await press("Invitations 1"); await press("Back");
  expect(action("Print proof")).toBeDefined(); expect(field("Goal").props.value).toBe("Working draft");
  await press("Back"); await openCard("Trail journal");
  expect(field("Goal")).toBeUndefined();
});

test("the optional discovery demo remains read-only and shows localized suggestions without changing membership", async () => {
  const shot = councilShotRequest(true, "?councilDiscovery=1");
  const group = await shot("mac", { op: "discoverProjects", scopeId: "shot", action: "poll", generation: "sample" });
  expect(group.discovery?.groups[0]).toMatchObject({ sessions: [{ title: "春刊纸张选择" }] });
  await expect(shot("mac", { op: "assign", projectId: null, scopeId: "shot", previousProjectId: "atlas", sessionId: "press", requestId: "one" })).rejects.toThrow("COUNCIL_READ_ONLY");
  await expect(shot("mac", { op: "snapshot", scopeId: "other" })).rejects.toThrow("COUNCIL_SCOPE");
  expect((await shot("mac", { op: "status" })).projects).toEqual([]);
  const suggested = await shot("mac", { op: "suggest", scopeId: "shot", text: "春刊", intent: "explore", phase: "plan" });
  expect(suggested.suggestion?.projectId).toBe("atlas"); expect(suggested.projects[0]!.sessionIds).toEqual(["cover", "press"]);
});
