import type { CouncilReviewPolicy } from "@future-os/remote-protocol";
import { Switch } from "react-native";
import { act } from "react-test-renderer";
import { AppAlert } from "../../../components/appAlerts";
import { councilShotRequest } from "../../../../shot/mock/council";
import { action, api, dialogs, field, flush, messages, mockRemote, mount, mutations, press, response, setLanguage, setResponse, settings, tree } from "./harness";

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

it("offers a single explicit automation grant on first activation and never adds it to off or re-enable", async () => {
  setResponse({ ...response, enabled: false, automationDefaults: true });
  await mount(settings());
  expect(control("Enable Council")).toBeUndefined();
  expect(api.mock.calls).toEqual([["mac", { op: "status" }]]);
  for (const fact of ["Studio", "current and future projects", "Decider", "background", "Future", "cleaned workspace names", "titles", "request excerpts", "project details", "questions", "options", "task", "acceptance criteria", "account credits", "extra", "5 paid reviews", "existing tool permissions"]) expect(messages()).toContain(fact);
  const enable = action("Enable Council with automation").props;
  expect(enable.primary).toBe(true);
  setResponse({ ...response, enabled: true, automationDefaults: undefined });
  await act(async () => { enable.onPress(); enable.onPress(); });
  expect(mutations()).toEqual([{ op: "enable", enabled: true, automationDefaults: true, requestId: expect.any(String), scopeId: "shot" }]);
  setResponse({ ...response, enabled: false }); await toggle("Enable Council", false);
  expect(action("Enable Council with automation")).toBeUndefined();
  await act(async () => enable.onPress());
  await toggle("Enable Council", true);
  expect(mutations().slice(1)).toEqual([false, true].map(enabled => ({ op: "enable", enabled, requestId: expect.any(String), scopeId: "shot" })));
});

it("discloses defaults in Chinese and local-only activation sends no model permission", async () => {
  setLanguage("zh"); setResponse({ ...response, enabled: false, automationDefaults: true }); await mount(settings());
  for (const fact of ["Studio", "当前和未来", "后台", "Decider", "清理后", "账号额度", "另行计费", "每天最多 5 次"]) expect(messages()).toContain(fact);
  expect(mutations()).toEqual([]);
  await press("仅启用本地整理");
  expect(mutations()).toEqual([{ op: "enable", enabled: true, requestId: expect.any(String), scopeId: "shot" }]);
});

it("loads the enabled permissions from the host, never from a status hint", async () => {
  api.mockImplementation(councilShotRequest(false, "?automation=first")); await mount(settings());
  expect(action("Enable with local filing only")).toBeDefined();
  api.mockImplementation(councilShotRequest(false, "?automation=on")); await press("Refresh"); await flush();
  expect(action("Enable with local filing only")).toBeUndefined();
  for (const label of [execute, organize, "Decider"]) expect(control(label)).toMatchObject({ value: true, disabled: false });
  expect(messages()).toContain("All current and future projects"); expect(messages()).toContain("1/5 paid reviews today");
  expect(messages()).not.toContain(scope); expect(mutations()).toEqual([]);
});

it("shows only startup and revocable permissions, never configuration or history, without writing on open", async () => {
  setup();
  response.briefReviews = [{ id: "prior", projectId: "atlas", status: "sent", model: recommended, sessionId: "s", questionId: "q", title: "Layout", updatedAtMs: 100 }];
  response.improvements = [{ id: "old", revision: 2, projectId: "atlas", kind: "verification", phase: "plan", state: "withdrawn", sampleCount: 2, problemCount: 2 }];
  response.trials = [{ id: "prior", projectId: "atlas", status: "revoked", title: "Done", evidence: "ok", revision: 1 }];
  await mount(settings());
  expect(tree.root.findAllByType(Switch).map(node => node.props.accessibilityLabel)).toEqual(["Enable Council", "Open Council on startup", execute, organize, "Decider"]);
  for (const text of ["Advanced", "Coordinator model", "Review model", "Recent reviews", "Review details", "Suggest only", "Model results", manage, recommended]) expect(messages()).not.toContain(text);
  expect(field(limit)).toBeUndefined(); expect(messages()).not.toContain(scope);
  expect(control("Review all projects")).toBeUndefined();
  expect(action("Allow models for automatic filing")).toBeUndefined();
  expect(messages()).toContain("4 paid reviews a day");
  expect(messages()).toContain("account credits");
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot"]);
});

it("requires explicit single-use consent to the suggested reviewer, host, scope, permissions and charges", async () => {
  const confirm = dialogs(); setup(); await mount(settings());
  await toggle(execute, false); expect(AppAlert.alert).not.toHaveBeenCalled();
  await toggle(execute, true);
  for (const fact of [`Studio · All projects · ${recommended}`, "4 paid reviews a day", "Follow-ups may cost extra", "account credits", "this account on this computer", "original task and acceptance criteria", "existing session permissions", "at least 60 seconds", "once per assignment", "tool approvals", "Learn preferences: off"]) expect(alert()[1]).toContain(fact);
  expect(alert()[2]![0]).toMatchObject({ style: "cancel" });
  expect(mutations()).toEqual([]); expect(control(execute)!.value).toBe(false);
  await confirm(); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "execute", global: true, projectId: "", revision: 8, model: recommended, dailyLimit: 4, learn: false, semantic: false }]);
});

it("keeps project and budget restrictions read-only; a changed host cancels old consent", async () => {
  const confirm = dialogs(); setup({ projectId: "atlas", dailyLimit: 2 }); response.models = ["future/decider", "future/other"];
  await mount(settings());
  expect(messages()).toContain("Trail journal"); expect(messages()).not.toContain(scope);
  expect(control("Review all projects")).toBeUndefined(); expect(field(limit)).toBeUndefined();
  await toggle(execute, true);
  setResponse({ ...response, policy: { ...response.policy, revision: 9 } });
  await press("Refresh"); await confirm(); expect(mutations()).toEqual([]);
  await toggle(execute, true); expect(alert()[1]).toContain("2 paid reviews"); await confirm("Studio · Trail journal · future/other");
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "execute", projectId: "atlas", revision: 8, model: "future/other", dailyLimit: 2, learn: false, semantic: false }]);
});

it("preserves saved draft scope and reviewer; withdrawing advice and learning never enables execution", async () => {
  const confirm = dialogs(); setup({ mode: "draft", model: "future/other", projectId: "atlas", learn: true, semantic: true }); await mount(settings());
  expect(control(execute)!.value).toBe(false);
  for (const fact of ["Suggest only", "Trail journal", "clears saved preferences", "Advice and comparison", "account credits"]) expect(messages()).toContain(fact);
  expect(messages()).not.toContain(scope); expect(control("Review all projects")).toBeUndefined();
  await toggle(execute, true); await toggle("Learn preferences", false); await confirm(); expect(mutations()).toEqual([]);
  await toggle("Suggest answers to non-standard questions", false);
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
  await press("Turn off AI replies");
  expect(mutations()).toEqual([{ op: "setReviewPolicy", requestId: expect.any(String), scopeId: "shot", mode: "off", projectId: "", model: "", learn: false, revision: 8, dailyLimit: 4 }]);
  await toggle(execute, true); mockRemote.presence.control = "standby";
  await act(async () => tree.update(settings())); await confirm(); expect(mutations()).toHaveLength(1);
});

it("keeps the execution kill switch usable with an unavailable reviewer, even without global support", async () => {
  setup({ mode: "execute", supportsGlobal: false, projectId: "atlas", learn: true, model: "future/gone" });
  await mount(settings()); expect(messages()).not.toContain(scope);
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
  expect(mutations()).toHaveLength(3);
  for (const fact of ["background", "local model", "Decider", "account credits", "project names"]) expect(alert()[1]).toContain(fact);
  await confirm(); await confirm();
  expect(mutations()).toEqual([
    expect.objectContaining({ op: "setDecider", scopeId: "shot", enabled: true, revision: 6 }),
    expect.objectContaining({ op: "setDecider", scopeId: "shot", enabled: false, revision: 7 }),
    expect.objectContaining({ op: "setAutoOrganize", enabled: false }), expect.objectContaining({ op: "setAutoOrganize", enabled: true }),
  ]);
});

it("requires a new consent for background Decider use and preserves existing filing grants", async () => {
  const confirm = dialogs(); setup(); response.organizeLocalOnly = false; await mount(settings());
  expect(action("Use local matching without models")).toBeUndefined();
  await toggle("Decider", true); expect(alert()[1]).toContain("background");
  expect(mutations()).toEqual([]); await confirm("account credits");
  expect(mutations()).toEqual([expect.objectContaining({ op: "setDecider", enabled: true })]);
});

it.each([{ projectId: "missing" }, { dailyLimit: 31 }])("won’t expand invalid saved restrictions: %o", async patch => {
  dialogs(); setup(patch); await mount(settings()); expect(control(execute)!.disabled).toBe(true);
  expect(messages()).not.toContain(scope); await toggle(execute, true);
  expect(AppAlert.alert).not.toHaveBeenCalled(); expect(mutations()).toEqual([]);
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


it("uses one host-scoped activation on bundled hosts and hides separate permissions even with an obsolete reviewer", async () => {
  setup({ global: true, mode: "execute", model: recommended, managed: true });
  setResponse({ ...response, enabled: false, automationRevision: 7 });
  await mount(settings());
  expect(action("Enable with local filing only")).toBeUndefined();
  expect(messages()).toContain("account credits");
  expect(mutations()).toEqual([]);
  setResponse({ ...response, enabled: true, automationRevision: 8, models: ["future/deepseek-flash"], decider: { enabled: true, revision: 8 }, organizeLocalOnly: false });
  await press("Enable Council");
  expect(mutations()).toEqual([{ op: "enable", enabled: true, scopeId: "shot", requestId: expect.any(String), automationDefaults: true, automationRevision: 7 }]);
  expect(tree.root.findAllByType(Switch).map(node => node.props.accessibilityLabel)).toEqual(["Enable Council", "Open Council on startup"]);
  for (const text of [execute, organize, "Decider", recommended, "No eligible"]) expect(messages()).not.toContain(text);
  setResponse({ ...response, enabled: false, automationRevision: 9 });
  await toggle("Enable Council", false);
  expect(mutations()[1]).toEqual({ op: "enable", enabled: false, scopeId: "shot", requestId: expect.any(String) });
  await press("Enable Council");
  expect(mutations()[2]).toMatchObject({ op: "enable", enabled: true, automationDefaults: true, automationRevision: 9 });
});

it("describes managed main-model reviews without suggesting a Future substitution for a missing CLI", async () => {
  setup({ managed: true, mode: "execute" });
  setResponse({ ...response, enabled: false, automationRevision: 1, reviewFollowsMain: true });
  await mount(settings());
  expect(messages()).toContain("The main model reviews eligible new assignments");
  setResponse({ ...response, enabled: true, automationRevision: 2, organizeLocalOnly: false, decider: { enabled: true, revision: 2 },
    chat: { model: "opencode-cli/opencode-go/mini", revision: 3, more: false, messages: [] } });
  await press("Refresh"); await flush();
  expect(messages()).toContain("Reviews use the main model without tools");
  expect(messages()).toContain("The main model is unavailable");
  expect(messages()).not.toContain("No Future text model");
  expect(mutations()).toEqual([]);
});
