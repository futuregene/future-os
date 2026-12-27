import {
  action, api, dialogs, field, input, messages, more, mount, mutations, openCard,
  pick, press, props, response, screen, setLanguage, setResponse, tab, tree,
} from "./harness";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { Text } from "react-native";
import { Estimate } from "../Estimate";

const watch = "Watch for run errors";
const runCheck = { check: "council:run-health:v1", target: "run-health" };
async function draft() {
  await mount(screen());
  await tab(1);
  await openCard("Trail journal");
  await press("+ Draft ongoing duty");
}

test("run checks need a selected source, keep custom edits and send just a draft", async () => {
  response.runHealth = true;
  await draft();
  await input("Version to watch (exact build ID)", "r5");
  await input("Check criteria", "Proof needed");
  await press(watch);
  expect(field("What to protect").props.value).toBe(watch);
  expect(field("Check criteria")).toBeUndefined();
  expect(messages()).toContain("doesn’t verify the result");
  expect(action("Save draft").props.disabled).toBe(true);
  await pick("Evidence conversation · Choose", "press");
  await input("What to protect", "Watch proofs");
  await press("Custom version check");
  expect(field("Check criteria").props.value).toBe("Proof needed");
  expect(field("Version to watch (exact build ID)").props.value).toBe("r5");
  await press(watch);
  expect(action(watch).props.selected).toBe(true);
  expect(action("Save draft").props.disabled).toBe(false);
  expect(mutations()).toEqual([]);
  const expiresAtMs = Date.now() + 30 * 86400000;
  await press("Save draft");
  expect(mutations()).toEqual([expect.objectContaining({ op: "saveDuty", duty: { projectId: "atlas", sourceId: "press", title: "Watch proofs", ...runCheck, freshnessMs: 86400000, expiresAtMs } })]);
});

test("the duty list leads to the right project; revisions cannot reset the source or reuse an old activation", async () => {
  response.runHealth = true;
  await mount(screen()); await more("duties");
  await pick("Draft a duty for a project · Choose", "atlas");
  expect(messages()).toContain("Trail journal");
  expect(action(watch)).toBeDefined();
  await press("Back"); await openCard("Preflight check"); await press("Revise as draft");
  await press(watch); await press("Custom version check");
  expect(field("Check criteria").props.value).toBe("Check the bleed in each proof");
  await press(watch);
  expect(action("Save draft").props.disabled).toBe(true);
  await input("Days until expiry from save", "10");
  expect(action("Save draft").props.disabled).toBe(false);
  setResponse({ ...response, duties: [{ ...response.duties[0]!, revision: 2, sourceId: "cover" }] });
  await more("refresh");
  expect(action("Save draft").props.disabled).toBe(true);
  await press("Save draft");
  expect(mutations()).toEqual([]);
});

test("old hosts keep custom checks but cannot start an unsupported monitor, even from a retained draft", async () => {
  delete response.runHealth;
  await draft();
  expect(action(watch)).toBeUndefined();
  expect(field("Check criteria")).toBeDefined();
  setResponse({ ...response, runHealth: true });
  await more("refresh");
  await press(watch);
  await pick("Evidence conversation · Choose", "press");
  setResponse({ ...response, sessions: response.sessions.slice(0, 1) });
  await more("refresh");
  expect(action("Save draft").props.disabled).toBe(true);
  expect(messages()).toContain("Refresh and check");
  setResponse({ ...response, runHealth: false });
  await more("refresh");
  expect(messages()).toContain("Update the work computer");
  expect(action(watch).props.disabled).toBe(true);
  await press("Save draft");
  expect(mutations()).toEqual([]);
});

test("only an explicit confirmation activates the named monitor; old hosts still allow revocation", async () => {
  response.runHealth = true;
  Object.assign(response.duties[0]!, runCheck, { state: "draft" });
  const confirm = dialogs();
  await mount(screen()); await more("duties"); await openCard("Preflight check");
  await press("Activate");
  expect(mutations()).toEqual([]);
  await confirm("Print proof · Watch for run errors");
  expect(mutations()).toEqual([expect.objectContaining({ op: "controlDuty", id: "watch", revision: 1, action: "activate" })]);
  setResponse({ ...response, runHealth: false, duties: [{ ...response.duties[0]!, state: "paused", revision: 2 }] });
  await more("refresh");
  expect(action("Resume").props.disabled).toBe(true);
  expect(action("End duty").props.disabled).toBe(false);
  await press("Revise as draft");
  await press("Custom version check");
  expect(field("Check criteria").props.value).toBe("");
  expect(field("Version to watch (exact build ID)").props.value).toBe("");
});

test("a stale report is not an all-clear and incident investigation opens only its bound conversation", async () => {
  response.runHealth = true;
  Object.assign(response.duties[0]!, runCheck, { evidence: "Last report", lastCheckMs: 100, health: "healthy" });
  response.incidents = [{ id: "i", dutyId: "watch", openedAtMs: 80, evidence: "Stopped" }];
  await mount(screen()); await more("duties"); await openCard("Preflight check");
  expect(messages()).toContain("No current report");
  expect(messages()).not.toContain("No run error reported");
  expect(messages()).toContain("Stopped");
  expect(messages()).toContain("pending permissions");
  const projects = response.projects;
  setResponse({ ...response, projects: [...projects, { ...projects[0]!, id: "other" }] });
  await more("refresh");
  expect(action("Investigate in conversation").props.disabled).toBe(true);
  await press("Investigate in conversation");
  expect(props.onOpenSession).not.toHaveBeenCalled();
  setResponse({ ...response, projects });
  await more("refresh");
  await press("Investigate in conversation");
  expect(props.onOpenSession).toHaveBeenCalledWith("press");
  expect(mutations()).toEqual([]);
});

test("a closed incident and a clean run never assert correctness or direct a retry", async () => {
  response.runHealth = true;
  Object.assign(response.duties[0]!, runCheck, { coverage: "fresh", health: "healthy", evidence: "Run completed" });
  response.incidents = [{ id: "i", dutyId: "watch", openedAtMs: 8, closedAtMs: 10, evidence: "Stopped" }];
  await mount(screen()); await more("duties");
  expect(messages()).toContain("No run error reported");
  await openCard("Preflight check");
  expect(messages()).toContain("Run completed");
  expect(messages()).not.toContain("Healthy");
  expect(action("Investigate in conversation")).toBeUndefined();
  expect(action("Open conversation").props.disabled).toBe(false);
});

test("comparison announces ties and the next cheapest difference; calculations stay local even in practice", async () => {
  const question = response.sessions[0]!.question!;
  question.options.push({ id: "c", label: "Third" });
  question.brief!.series.push({ id: "c", fixed: 20, each: 6, totals: [620, 1820, 3620] });
  const show = () => createElement(Estimate, { question, example: true });
  await mount(show());
  const summary = () => tree.root.findAllByType(Text).find(t => t.props.accessibilityLiveRegion === "polite")!.props.children;
  expect(summary()).toContain("Copies 100 · Tied for lowest: Pine mist / Third · 620 CNY");
  expect(messages()).toContain("280 CNY above lowest");
  expect(messages()).toContain(question.brief!.source);
  expect(messages()).toContain("not independently verified");
  await press("600"); await press("Source and calculations");
  expect(summary()).toContain("Copies 600 · Lowest estimate: Dusk · 720 CNY less");
  expect(messages()).toContain("1,220 CNY above lowest");
  expect(messages()).toContain("600 + 600 × 3 CNY");
  setLanguage("zh");
  await act(async () => tree.update(show()));
  expect(summary()).toContain("比次低方案少 720 CNY");
  expect(action("600").props.selected).toBe(true);
  expect(messages()).toContain("调整数量不会下单");
  expect(api).not.toHaveBeenCalled();
});
