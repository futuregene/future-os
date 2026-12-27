import type { CouncilReviewPolicy } from "@future-os/remote-protocol";
import { Switch } from "react-native";
import { act } from "react-test-renderer";
import { AppAlert } from "../../../components/appAlerts";
import { action, api, dialogs, field, input, messages, mockRemote, mount, mutations, pick, press, response, setLanguage, setResponse, settings, tree } from "./harness";

const recommended = "future/gpt-6.3-astra";
const execute = "Auto-reply and execute";
const scope = "Scope and daily limit";
const limit = "Daily paid review limit (1–30)";
const manage = "Manage existing rules";
const organize = "Organize conversations automatically";
const control = (label: string) => tree.root.findAllByType(Switch).find(node => node.props.accessibilityLabel === label)?.props;
async function toggle(label: string, enabled: boolean) {
  await act(async () => control(label)!.onValueChange(enabled));
}
const alert = () => jest.mocked(AppAlert.alert).mock.calls.at(-1)!;
function setup(patch: Partial<CouncilReviewPolicy> = {}) {
  response.autoIntent = true;
  response.reviewPolicy = { revision: 8, supportsGlobal: true, global: false, projectId: "", mode: "off", learn: false,
    dailyLimit: 4, model: "", today: 0, examples: 0, semantic: false, shadow: { compared: 2, agreed: 1 }, ...patch };
  response.models = ["future/other", "future/decider", recommended];
  response.decider = { enabled: false, revision: 5 };
  response.autoOrganize = true;
  response.organizeLocalOnly = true;
}

it("shows only startup and revocable permissions, never configuration or history, without writing on open", async () => {
  setup();
  response.briefReviews = [{ id: "prior", projectId: "atlas", status: "sent", model: recommended, sessionId: "s", questionId: "q", title: "Layout", updatedAtMs: 100 }];
  response.improvements = [{ id: "old", revision: 2, projectId: "atlas", kind: "verification", phase: "plan", state: "withdrawn", sampleCount: 2, problemCount: 2 }];
  response.trials = [{ id: "prior", projectId: "atlas", status: "revoked", title: "Done", evidence: "ok", revision: 1 }];
  await mount(settings());
  expect(tree.root.findAllByType(Switch).map(node => node.props.accessibilityLabel)).toEqual(["Enable Council", "Open Council on startup", execute, organize, "Decider"]);
  for (const text of ["Advanced", "Coordinator model", "Review model", "Recent reviews", "Review details", "Suggest only", "Model results", manage, recommended]) expect(messages()).not.toContain(text);
  expect(field(limit)).toBeUndefined();
  expect(messages()).toContain("4 paid reviews a day");
  expect(messages()).toContain("account credits");
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot"]);
});

it("requires explicit single-use consent to the suggested reviewer, host, scope, permissions and charges", async () => {
  const confirm = dialogs(); setup(); await mount(settings());
  await toggle(execute, false); expect(AppAlert.alert).not.toHaveBeenCalled();
  await toggle(execute, true);
  for (const fact of [`Studio · All projects · ${recommended}`, "4 paid reviews a day", "Follow-ups may cost extra", "account credits", "this account on this computer", "original task and acceptance criteria", "existing workspace permissions", "at least 60 seconds", "once per assignment", "tool approvals", "Learn preferences: off"]) expect(alert()[1]).toContain(fact);
  expect(alert()[2]![0]).toMatchObject({ style: "cancel" });
  expect(mutations()).toEqual([]); expect(control(execute)!.value).toBe(false);
  await confirm(); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "execute", global: true, projectId: "", revision: 8, model: recommended, dailyLimit: 4, learn: false, semantic: false }]);
});

it("lets the user limit the grant to one project; edits and a changed host cancel old consent", async () => {
  const confirm = dialogs(); setup(); response.models = ["future/decider", "future/other"];
  await mount(settings()); await toggle(execute, true); await press(scope);
  await toggle("Review all projects", false); await confirm();
  expect(control(execute)!.disabled).toBe(true);
  expect(messages()).toContain("Choose an active project");
  await pick("Review project · Choose", "atlas"); await toggle(execute, true);
  await input(limit, "31"); await confirm(); expect(control(execute)!.disabled).toBe(true);
  await input(limit, "2"); await toggle(execute, true);
  setResponse({ ...response, policy: { ...response.policy, revision: 9 } });
  await press("Refresh"); await confirm(); expect(mutations()).toEqual([]);
  await toggle(execute, true); expect(alert()[1]).toContain("2 paid reviews"); await confirm("Studio · Trail journal · future/other");
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "execute", projectId: "atlas", revision: 8, model: "future/other", dailyLimit: 2, learn: false, semantic: false }]);
});

it("preserves saved draft scope and reviewer; withdrawing advice and learning never enables execution", async () => {
  const confirm = dialogs(); setup({ mode: "draft", model: "future/other", projectId: "atlas", learn: true, semantic: true }); await mount(settings());
  expect(control(execute)!.value).toBe(false);
  for (const fact of ["Suggest only", "Trail journal", "clears saved preferences", "Advice and comparison", "account credits"]) expect(messages()).toContain(fact);
  await press(scope); expect(control("Review all projects")!.value).toBe(false);
  await toggle("Learn preferences", false); await toggle("Suggest answers to non-standard questions", false);
  await press("Save review settings");
  for (const fact of ["Studio · Trail journal · future/other", "clears saved preferences", "stops pending reviews", "Suggestions only"]) expect(alert()[1]).toContain(fact);
  expect(mutations()).toEqual([]); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", scopeId: "shot", requestId: expect.any(String), revision: 8, model: "future/other", mode: "draft", projectId: "atlas", dailyLimit: 4, learn: false, semantic: false }]);
});

it("never switches paid reviewers when a saved one disappears or prevents an immediate stop", async () => {
  const confirm = dialogs(); setup({ mode: "auto", projectId: "atlas", model: "future/gone", learn: true }); await mount(settings());
  expect(messages()).toContain("Limited auto-reply"); expect(messages()).toContain("No eligible reviewer");
  expect(action("Save review settings")).toBeUndefined();
  expect(control(execute)).toMatchObject({ disabled: true, value: false });
  await toggle(execute, true); expect(AppAlert.alert).not.toHaveBeenCalled();
  setResponse({ ...response, reviewPolicy: { ...response.reviewPolicy!, mode: "off", revision: 9, learn: false, projectId: "", model: "" } });
  await press("Turn off AI review");
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "off", projectId: "", model: "", learn: false, revision: 8, dailyLimit: 4 }]);
  await toggle(execute, true); mockRemote.presence.control = "standby";
  await act(async () => tree.update(settings())); await confirm(); expect(mutations()).toHaveLength(1);
});

it("keeps the execution kill switch usable with an unavailable reviewer, even without global support", async () => {
  setup({ mode: "execute", supportsGlobal: false, projectId: "atlas", learn: true, model: "future/gone" });
  await mount(settings()); await press(scope);
  expect(control("Review all projects")).toBeUndefined(); expect(messages()).toContain("clears saved preferences");
  expect(control(execute)).toMatchObject({ disabled: false, value: true });
  await toggle(execute, false); expect(mutations()[0]).toMatchObject({ mode: "off", learn: false });
});

it("separates Decider intent consent from local filing and never implicitly scans or starts work", async () => {
  const confirm = dialogs(); setup(); await mount(settings());
  expect(messages()).toContain("Local matching only");
  await toggle("Decider", true);
  for (const fact of ["tap Send", "sanitized request and project names", "Future platform", "account credits", "history scans", "automatic filing", "draft excerpts", "candidate model names"]) expect(alert()[1]).toContain(fact);
  expect(mutations()).toEqual([]);
  setResponse({ ...response, decider: { revision: 6, enabled: false } }); await press("Refresh"); await confirm(); expect(mutations()).toEqual([]);
  await toggle("Decider", true); setResponse({ ...response, decider: { revision: 7, enabled: true } }); await confirm(); await confirm();
  await toggle("Decider", false);
  await toggle(organize, false); setResponse({ ...response, autoOrganize: false }); await press("Refresh"); await toggle(organize, true);
  expect(mutations()).toEqual([
    expect.objectContaining({ op: "setDecider", scopeId: "shot", enabled: true, revision: 6 }),
    expect.objectContaining({ op: "setDecider", scopeId: "shot", enabled: false, revision: 7 }),
    expect.objectContaining({ op: "setAutoOrganize", enabled: false }), expect.objectContaining({ op: "resumeLocalFiling" }),
  ]);
});

it("requires explicit model consent when a host lacks the local-only filing command", async () => {
  const confirm = dialogs(); setup(); delete response.organizeLocalOnly; response.autoOrganize = false;
  await mount(settings()); await toggle(organize, true); expect(mutations()).toEqual([]);
  await confirm("account credits"); expect(mutations()).toEqual([expect.objectContaining({ op: "setAutoOrganize", enabled: true })]);
});

it("discloses charges and project data in Chinese; a changed account invalidates the permission", async () => {
  const confirm = dialogs(); setup(); setLanguage("zh"); await mount(settings());
  await toggle("自动批复并执行", true);
  for (const fact of ["每天最多 4 次", "不提升权限", "所有项目", "原任务和验收标准"]) expect(alert()[1]).toContain(fact);
  await toggle("Decider", true);
  for (const fact of ["点发送", "清理后的需求和项目名称", "消耗账号额度"]) expect(alert()[1]).toContain(fact);
  setResponse({ ...response, scopeId: "new-account" }); await press("刷新"); await confirm(); expect(mutations()).toEqual([]);
});

it("keeps explicit unfreeze and policy management for customized hosts, invalidating confirmations on edits or close", async () => {
  const confirm = dialogs(); setup(); response.policy.frozen = true;
  response.modelStats = [{ model: recommended, phase: "plan", attempts: 2, verified: 1, failed: 1, rework: 0, knownCosts: 0, totalCostMicros: 0 }];
  await mount(settings());
  expect(messages()).not.toContain("Coordinator model"); await press(manage); await press("Advanced settings");
  expect(messages()).not.toContain("Model results and costs");
  await press("Resume improvements"); await press(manage); await confirm();
  await press(manage); await press("Advanced settings"); await press("Resume improvements"); await press("Suggest"); await confirm();
  await press("Discard changes"); expect(mutations()).toEqual([]); await press("Resume improvements"); await confirm(); await confirm();
  expect(mutations()).toEqual([expect.objectContaining({ op: "savePolicy", policy: { ...response.policy, frozen: false } })]);
});

it("keeps active trial and improvement withdrawal reachable independently of custom model rules", async () => {
  const confirm = dialogs(); setup();
  response.trials = [{ id: "trial", projectId: "atlas", status: "stable", title: "Test rule", evidence: "ok", revision: 2 }];
  await mount(settings()); await press(manage); await press("Advanced settings"); await press("Trials and evidence"); await press("Revoke"); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "trialControl", id: "trial", revision: 2, action: "revoke" });
  setResponse({ ...response, trials: [], improvements: [{ id: "change", revision: 4, projectId: "atlas", kind: "verification", phase: "plan", state: "active", sampleCount: 2, problemCount: 2 }] });
  await press("Refresh"); await press("How to improve"); await press("Undo change"); await confirm();
  expect(mutations()[1]).toMatchObject({ op: "improvement", id: "change", revision: 4, action: "withdraw" });
});
