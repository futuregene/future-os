import type { CouncilReviewPolicy } from "@future-os/remote-protocol";
import { Switch } from "react-native";
import { act } from "react-test-renderer";
import { AppAlert } from "../../../components/appAlerts";
import {
  action, api, dialogs, field, input, messages, mockRemote, mount, mutations, pick, press,
  response, setLanguage, setResponse, settings, tree,
} from "./harness";
import { SelectionSheet } from "../../../components/SelectionSheet";

const reviewer = "future/gpt-6.3-astra";
const recommended = `Review model · ${reviewer} · Recommended`;
const execute = "Auto-reply and execute";
const details = "Review details and comparison";
const limit = "Daily paid review limit (1–30)";
const advanced = "Advanced settings";
const organize = "Organize conversations automatically";
const allow = "Allow models for automatic filing";
const draft = "Suggest only, I’ll reply";
const control = (label: string) => tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === label)?.props;
async function toggle(label: string, enabled: boolean) {
  await act(async () => control(label)!.onValueChange(enabled));
}
const alert = () => jest.mocked(AppAlert.alert).mock.calls.at(-1)!;
const off: CouncilReviewPolicy = {
  revision: 9, supportsGlobal: true, global: false, projectId: "", mode: "off", learn: false,
  dailyLimit: 3, model: "", today: 0, examples: 0, shadow: { compared: 4, agreed: 3 },
};
const active: CouncilReviewPolicy = { ...off, global: true, mode: "execute", model: reviewer, today: 2, learn: true, examples: 4 };
function setup(policy: CouncilReviewPolicy = off) {
  response.reviewPolicy = policy;
  response.models = ["future/other", "future/decider", reviewer, "codex-cli/gpt-6.3-astra", reviewer];
  response.decider = { enabled: true, revision: 1 };
  response.autoOrganize = true;
  response.organizeLocalOnly = true;
}

test("the initial view is passive, compact and recommends only an available Future reviewer", async () => {
  setup(); await mount(settings());
  expect(tree.root.findAllByType(Switch).map(node => node.props.accessibilityLabel)).toEqual(["Enable Council", "Open Council on startup", execute]);
  expect(control(execute)).toMatchObject({ value: false, disabled: false });
  expect(messages()).toContain("Coordinator model"); expect(messages()).toContain("Automatic filing runs locally without models");
  for (const text of ["Models by phase", "How to improve", "manual replies", "Review project", "Decider", "Save settings"]) expect(messages()).not.toContain(text);
  expect(field(limit)).toBeUndefined();
  expect(messages()).not.toContain("Review model"); expect(messages()).toContain("3 paid reviews a day");
  await press(details); await press(recommended);
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([
    { label: "future/other", value: "future/other" }, { label: `${reviewer} · Recommended`, value: reviewer },
  ]);
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status", "snapshot"]);
});

test("global execution takes a separate one-shot authorization and never forwards read-only policy fields", async () => {
  const confirm = dialogs(); setup(); response.projects = []; await mount(settings());
  await toggle(execute, false); expect(AppAlert.alert).not.toHaveBeenCalled();
  await toggle(execute, true);
  expect(alert()[0]).toBe("Allow automatic replies and tool use?");
  expect(alert()[2]![0]).toEqual({ text: "Cancel", style: "cancel" });
  for (const fact of [`Studio · All projects · ${reviewer}`, "this account on this computer", "dispatched by Council after enabling", "3 paid reviews", "Follow-ups may cost extra", "Future platform", "original task and acceptance criteria", "existing workspace permissions", "at least 60 seconds", "once per assignment", "tool approvals", "Learn preferences: off"]) expect(alert()[1]).toContain(fact);
  expect(control(execute)!.value).toBe(false); expect(mutations()).toEqual([]);
  setResponse({ ...response, reviewPolicy: { ...active, revision: 10, learn: false } });
  await confirm(); await confirm(); expect(control(execute)!.value).toBe(true);
  expect(mutations()).toEqual([{ op: "setReviewPolicy", scopeId: "shot", requestId: expect.any(String), revision: 9, mode: "execute", global: true, projectId: "", model: reviewer, learn: false, dailyLimit: 3 }]);
});

test("manual comparisons never grant permission; draft uses the selected model, cap and project-local learning", async () => {
  const confirm = dialogs(); setup(); await mount(settings()); await press(details);
  expect(messages()).toContain("3 of 4 manual replies matched the suggestion");
  expect(messages()).toContain("doesn’t prove correctness or enable execution");
  await pick(recommended, "future/other"); await input(limit, "31");
  expect(control(execute)!.disabled).toBe(true); expect(action(draft).props.disabled).toBe(true);
  await toggle(execute, true); await press(draft); expect(AppAlert.alert).not.toHaveBeenCalled();
  await input(limit, "8"); await press("Learn preferences: off"); await press(draft);
  for (const text of ["All projects · future/other", "8 paid reviews", "Suggestions only. You choose and submit", "same project only", "Learn preferences: on"]) expect(alert()[1]).toContain(text);
  expect(alert()[1]).not.toContain("original task and acceptance criteria"); expect(mutations()).toEqual([]);
  setResponse({ ...response, reviewPolicy: { ...active, mode: "draft", revision: 10, model: "future/other", dailyLimit: 8 } });
  await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", scopeId: "shot", requestId: expect.any(String), revision: 9, mode: "draft", global: true, projectId: "", model: "future/other", learn: true, dailyLimit: 8 }]);
  expect(control(execute)!.value).toBe(false); await press(details); expect(action(draft)).toBeUndefined();
  expect(messages()).toContain("4 examples"); await toggle(execute, true);
  expect(alert()[1]).toContain("use tools"); expect(alert()[1]).toContain("stops pending reviews");
  await press("Turn off AI replies"); await confirm();
  expect(mutations()).toHaveLength(2); expect(mutations()[1]).toMatchObject({ mode: "off", global: true, learn: false, revision: 10 });
});

test("draft edits, a refreshed snapshot and lost control all invalidate global execution consent", async () => {
  const confirm = dialogs(); setup(); await mount(settings());
  await toggle(execute, true); await press(details); await pick(recommended, "future/other"); await confirm();
  await toggle(execute, true); await input(limit, "14"); await confirm();
  await press(details); expect(messages()).toContain("14 paid reviews a day"); await press(details); expect(field(limit).props.value).toBe("14");
  await toggle(execute, true); await press("Refresh"); await confirm();
  await toggle(execute, true); mockRemote.presence.control = "standby";
  await act(async () => tree.update(settings())); await confirm();
  expect(control(execute)).toBeUndefined(); expect(mutations()).toEqual([]);
});

test("global history explains the scope of poor feedback; an unconfirmed stop cannot be sent twice", async () => {
  setup(active);
  response.briefReviews = [{ id: "prior", projectId: "atlas", status: "sent", model: reviewer, sessionId: "s", questionId: "q", title: "Layout", updatedAtMs: 100 }];
  await mount(settings()); await press("Recent reviews");
  expect(messages()).toContain("suggestions only across all projects");
  api.mockResolvedValueOnce(response); await toggle(execute, false);
  expect(control(execute)!.disabled).toBe(true); await toggle(execute, false);
  expect(mutations()).toHaveLength(1); expect(mutations()[0]).toMatchObject({ mode: "off", global: true });
});

test("a missing reviewer cannot silently fall back or prevent revocation, even with an invalid local edit", async () => {
  dialogs(); setup(active); response.models = ["future/other"]; await mount(settings());
  expect(messages()).toContain("Choose an available Future platform model"); expect(messages()).toContain("clears saved preferences");
  await press(details); await input(limit, "0"); expect(action("Save review settings").props.disabled).toBe(true);
  expect(control(execute)).toMatchObject({ disabled: false, value: true });
  setResponse({ ...response, reviewPolicy: { ...off, revision: 10 } }); await toggle(execute, false);
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", global: true, projectId: "", revision: 9, mode: "off", model: "", learn: false, dailyLimit: 3 }]);
  expect(control(execute)!.disabled).toBe(true); await toggle(execute, true); expect(AppAlert.alert).not.toHaveBeenCalled();
});

test("Chinese global details separate the active policy from unsaved edits and unknown comparisons", async () => {
  setLanguage("zh"); const confirm = dialogs(); setup({ ...active, shadow: { compared: 0, agreed: 0 } });
  await mount(settings()); await press("审阅详情与对照"); expect(messages()).toContain("暂无可对照的手动答复");
  expect(messages()).toContain("今日 2/3 次"); expect(messages()).toContain("已记录 4 条偏好");
  await press("学习偏好：开"); await press("保存审阅设置");
  for (const text of ["本账号的所有项目", "不提升权限", "每天最多 3 次", "清除已记录的偏好", "未完成的审阅会停止"]) expect(alert()[1]).toContain(text);
  await confirm(); expect(mutations()[0]).toMatchObject({ mode: "execute", global: true, learn: false, model: reviewer });
});

test("upgrading a host preserves an existing project grant; editing does not widen it", async () => {
  const confirm = dialogs(); setup({ ...active, projectId: "atlas", global: false }); await mount(settings());
  expect(control(execute)!.value).toBe(true); await press(details);
  expect(control("Review all projects")!.value).toBe(false); expect(messages()).toContain("One project at a time");
  await input(limit, "9"); await press("Save review settings"); await confirm("Studio · Trail journal");
  expect(mutations()).toEqual([{ op: "setReviewPolicy", scopeId: "shot", requestId: expect.any(String), revision: 9, mode: "execute", projectId: "atlas", model: reviewer, learn: true, dailyLimit: 9 }]);
});

test("changing project scope invalidates a pending approval and requires an explicit newly scoped consent", async () => {
  const confirm = dialogs(); setup({ ...active, mode: "draft", projectId: "atlas", global: false }); await mount(settings());
  await press(details); await toggle(execute, true); await toggle("Review all projects", true);
  await confirm("Studio · Trail journal"); expect(mutations()).toEqual([]);
  await press("Save review settings"); expect(mutations()).toEqual([]); await confirm("Studio · All projects");
  expect(mutations()[0]).toMatchObject({ op: "setReviewPolicy", mode: "draft", global: true, projectId: "" });
});

test("a project-only opt-in requires a valid project and never sends a global flag", async () => {
  const confirm = dialogs(); setup(); await mount(settings()); await press(details);
  await toggle("Review all projects", false); expect(control(execute)!.disabled).toBe(true);
  await toggle(execute, true); expect(AppAlert.alert).not.toHaveBeenCalled();
  await pick("Review project · Choose", "atlas"); await toggle(execute, true); await confirm("Studio · Trail journal");
  expect(mutations()[0]).toMatchObject({ mode: "execute", projectId: "atlas" }); expect(mutations()[0]).not.toHaveProperty("global");
});

test("local filing never inherits Decider consent; explicit model use is one scoped request, not a scan", async () => {
  const confirm = dialogs(); setup(); await mount(settings()); await press(advanced);
  expect(control(organize)!.value).toBe(true); expect(messages()).toContain("even with Decider on. No model calls");
  expect(messages()).not.toContain("During automatic filing, Decider may send");
  await toggle(organize, true); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press(allow); expect(mutations()).toEqual([]);
  for (const fact of ["Studio", "local model", "Future platform", "account credits", "excerpts from your requests", "project names, goals"]) expect(alert()[1]).toContain(fact);
  await press(advanced); await confirm(); expect(mutations()).toEqual([]);
  await press(advanced); await press(allow); await press("Refresh"); await confirm(); expect(mutations()).toEqual([]);
  await press(allow); setResponse({ ...response, organizeLocalOnly: false }); await confirm(); await confirm();
  expect(action(allow)).toBeUndefined(); expect(messages()).toContain("During automatic filing");
  expect(mutations()).toEqual([{ op: "setAutoOrganize", scopeId: "shot", requestId: expect.any(String), enabled: true }]);
  expect(api.mock.calls.some(([, r]) => r.op === "discoverProjects")).toBe(false);
});

test("a pending filing receipt blocks both the model opt-in and a second switch event", async () => {
  const confirm = dialogs(); setup(); await mount(settings()); await press(advanced);
  await press(allow); api.mockResolvedValueOnce(response); await confirm();
  expect(control(organize)!.disabled).toBe(true); expect(action(allow).props.disabled).toBe(true);
  await press(allow); await toggle(organize, false);
  expect(AppAlert.alert).toHaveBeenCalledTimes(1); expect(mutations()).toHaveLength(1);
});

test("a signed-in response without an account scope cannot expose or modify host settings", async () => {
  setup(); response.scopeId = ""; await mount(settings());
  expect(control("Enable Council")).toMatchObject({ value: false, disabled: true });
  expect(control(execute)).toBeUndefined(); await toggle("Enable Council", true);
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status"]);
});

test("turning off is immediate and re-enabling uses only local text", async () => {
  dialogs(); setup(); response.decider!.enabled = false; await mount(settings()); await press(advanced);
  setResponse({ ...response, autoOrganize: false, organizeLocalOnly: false }); await toggle(organize, false);
  expect(AppAlert.alert).not.toHaveBeenCalled(); expect(mutations()[0]).toMatchObject({ op: "setAutoOrganize", enabled: false });
  await toggle(organize, true);
  expect(mutations()[1]).toMatchObject({ op: "resumeLocalFiling" });
  expect(AppAlert.alert).not.toHaveBeenCalled();
});

test("model profiles preserve phases and distinguish partial, zero and unknown charges without editing policy", async () => {
  setup(); response.policy.mode = "auto";
  response.policy.profiles = [{ model: reviewer, phases: ["plan"], localOnly: true }];
  const sample = { model: reviewer, attempts: 9, verified: 3, failed: 2, rework: 1, knownCosts: 0, totalCostMicros: 0 };
  response.modelStats = [{ ...sample, phase: "review" }, { ...sample, phase: "plan", knownCosts: 3, totalCostMicros: 125001 }, { ...sample, phase: "implement", knownCosts: 9 }];
  const confirm = dialogs(); await mount(settings()); expect(messages()).toContain("instead of the coordinator");
  expect(messages()).not.toContain("Model results and costs"); await press(advanced);
  expect(messages()).not.toContain("Cost unknown"); await press("Model results and costs");
  for (const text of ["Finished work isn’t necessarily verified", "Plan", "Implement", "Review", "9 attempts · 3 verified · 1 rework · 2 failed", "Cost unknown", "Known cost: 0.125001 credits (3/9)", "Known cost: 0 credits (9/9)"]) expect(messages()).toContain(text);
  await press(advanced); await pick("Coordinator model · Computer default", "future/other");
  await press("Save settings"); expect(mutations()).toEqual([]); await confirm("Studio · future/other · Automatic");
  expect(mutations()[0]).toMatchObject({ op: "savePolicy", policy: { ...response.policy, coordinatorModel: "future/other" } });
});


test("returning to text-only filing and inspecting a finished comparison grants no model permission", async () => {
  setup(); response.organizeLocalOnly = false;
  response.improvements = [{ id: "trial", version: 2, projectId: "atlas", kind: "verification", revision: 3, phase: "plan", state: "withdrawn", result: "inconclusive", sampleCount: 2, problemCount: 2 }];
  await mount(settings()); await press(advanced);
  await press("How to improve"); expect(messages()).toContain("Inconclusive, no rollout");
  await press("Use local matching without models");
  expect(mutations()).toEqual([expect.objectContaining({ op: "resumeLocalFiling" })]);
});

test("coordinator choices show each model once without merging distinct providers", async () => {
  setup(); await mount(settings()); await press("Coordinator model · Computer default");
  const { options } = tree.root.findByType(SelectionSheet).props;
  expect(options.map((option: { value: string }) => option.value)).toEqual(["", ...new Set(response.models)]);
  expect(mutations()).toEqual([]);
});
