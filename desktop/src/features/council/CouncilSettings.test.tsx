// @vitest-environment jsdom
import type { CouncilMutation, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { createHash, randomUUID } from "node:crypto";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import en from "../../i18n/locales/en/council.json";
import { peerKey } from "./client";
import { CouncilSettings } from "./CouncilSettings";
import { useCouncil } from "./useCouncil";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));
const peer: RemotePeer = { desktopId: "remote", pairId: "pair", connected: true, control: "active", name: "Studio", icon: null, features: ["council_v1"], agentAvailable: true, stopped: false, error: null, bridgeInstanceId: "instance" };
const astra = "future/gpt-6.3-astra";
const copy = en.briefReview;
const execute = copy.modes.execute;
const allow = `Confirm: ${execute}`;
const stop = `Confirm: ${copy.disable}`;
let local: CouncilSnapshot;
let remote: CouncilSnapshot;
let writes: { target: string; input: CouncilMutation }[];
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;

function modern(host: string): CouncilSnapshot {
  const view = exampleCouncil(host, true);
  return {
    ...view,
    autoIntent: true,
    policy: { ...view.policy, learning: "observe" },
    improvements: [],
    autoOrganize: true,
    organizeLocalOnly: true,
    decider: { enabled: false, revision: 0 },
    reviewPolicy: { revision: 1, mode: "off", projectId: "", model: "", dailyLimit: 5, today: 0, examples: 0, learn: false, semantic: false, supportsGlobal: true, global: false },
    models: ["future/other", "future/decider", astra],
  };
}

function Harness({ account }: { account: string }) {
  const council = useCouncil(true, account, [peer], false);
  return <CouncilSettings council={council} />;
}

const render = (account = "first") => act(async () => root.render(<Harness account={account} />));
function button(name: string) {
  const match = [...container.querySelectorAll("button")].find(b => b.getAttribute("aria-label") === name || b.textContent === name);
  expect(match, name).toBeDefined();
  return match!;
}
const click = (name: string) => act(async () => button(name).click());
const refresh = () => click(en.refresh);
const reviewText = () => container.querySelector(".cc-review-settings")!.textContent;
function simple() {
  expect(container.querySelector(".cc-coordinator, .cc-review-options, .cc-settings-advanced, .cc-model-stats, .cc-review-history, .cc-settings :not(.cc-host) > select, .cc-settings input")).toBeNull();
  expect(container.textContent).not.toContain(copy.options);
  expect(container.textContent).not.toContain("Scope and daily limit");
  expect(container.textContent).not.toContain(en.filingAllow);
  expect(container.textContent).not.toContain(en.restoreLocal);
  expect(container.textContent).not.toContain(en.settingsAdvanced);
}

beforeEach(() => {
  localStorage.clear();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  local = modern("local");
  remote = modern("remote");
  writes = [];
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  ipc.mockImplementation(async (command, args) => {
    const target = command === "remote_peer_request" ? args.desktopId : "local";
    const view = target === "local" ? local : remote;
    const input: CouncilRequest = target === "local" ? args.input : args.command.councilRequest;
    if (!("requestId" in input))
      return structuredClone(view);
    writes.push({ target, input });
    return structuredClone({ ...view, receipt: { requestId: input.requestId, status: "saved" } });
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("automatic Council settings", () => {
  it("invalidates an offer on account, permissions, policy, catalog and scope changes without paid failover", async () => {
    await render();
    await click(execute);
    await render("second");
    expect(container.textContent).not.toContain(allow);
    for (const edit of [() => local.policy.revision++, () => local.reviewPolicy!.revision++, () => local.decider!.revision++, () => local.models.pop()]) {
      await click(execute);
      expect(button(allow).disabled).toBe(false);
      edit();
      await refresh();
      expect(container.textContent).not.toContain(allow);
    }
    await click(execute);
    expect(reviewText()).toContain("future/other");
    local.reviewPolicy!.today++;
    await refresh();
    expect(button(allow).disabled).toBe(false);
    local.enabled = false;
    await refresh();
    expect(container.querySelector(".cc-permissions")).toBeNull();
    local.enabled = true;
    local.models = ["future/decider", "future/image", "future/cli"];
    await refresh();
    expect(button(execute).disabled).toBe(true);
    expect(reviewText()).toContain(copy.unavailable);
    expect(writes).toEqual([]);
  });

  it("shows a read-only scope, fees and daily limit and invalidates an offer on a cap change", async () => {
    await render();
    simple();
    expect(reviewText()).toContain(copy.allProjects);
    expect(reviewText()).toContain("5 per day");
    await click(execute);
    expect(button(allow).disabled).toBe(false);
    local.reviewPolicy!.dailyLimit = 2;
    await refresh();
    expect(reviewText()).not.toContain(allow);
    await click(execute);
    simple();
    expect(reviewText()).toContain(copy.cost);
    expect(reviewText()).toContain("2 per day");
    expect(writes).toEqual([]);
    await click(allow);
    expect(writes).toMatchObject([{ input: { op: "setReviewPolicy", mode: "execute", model: astra, dailyLimit: 2, global: true, projectId: "", learn: false, semantic: false } }]);
  });

  it("lets a legacy host narrow a new grant and invalidates confirmation when the cap changes", async () => {
    const save = `Confirm: ${copy.save}`;
    delete local.autoIntent;
    await render();
    await act(async () => {
      container.querySelector<HTMLElement>(".cc-review-options summary")!.click();
      const mode = container.querySelector<HTMLSelectElement>(".cc-review-form select")!;
      mode.value = "execute";
      mode.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click(copy.save);
    expect(button(save).disabled).toBe(false);
    await act(async () => container.querySelector<HTMLInputElement>(".cc-review-form input[type=checkbox]")!.click());
    expect(reviewText()).not.toContain(save);
    expect(button(copy.save).disabled).toBe(true);
    await act(async () => {
      const project = container.querySelector<HTMLSelectElement>(".cc-model-grid select:not([aria-label])")!;
      project.value = "issue";
      project.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await click(copy.save);
    expect(button(save).parentElement!.textContent).toContain(local.projects[0]!.name);
    await act(async () => {
      const limit = container.querySelector<HTMLInputElement>(".cc-review-form input[type=number]")!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(limit, "2");
      limit.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(reviewText()).not.toContain(save);
    await click(copy.save);
    for (const notice of ["2 per day", astra, copy.executeConsent, en.local])
      expect(button(save).parentElement!.textContent).toContain(notice);
    expect(writes).toEqual([]);
    await click(save);
    expect(writes).toEqual([{ target: "local", input: { op: "setReviewPolicy", mode: "execute", model: astra, dailyLimit: 2, projectId: "issue", semantic: false, learn: false, revision: 1, requestId: expect.any(String), scopeId: local.scopeId } }]);
  });

  it("lets existing subscribers withdraw learning and extra paid advice without escalating a draft", async () => {
    local.reviewPolicy = { ...local.reviewPolicy!, mode: "draft", projectId: "issue", model: astra, learn: true, semantic: true };
    await render();
    await click(copy.preferences);
    expect(button(execute).disabled).toBe(true);
    expect(container.querySelector(".cc-review-form select, .cc-review-form input[type=number]")).toBeNull();
    expect(container.querySelectorAll(".cc-review-form input")).toHaveLength(2);
    for (const selector of [".cc-review-learn input", ".cc-semantic"])
      await act(async () => container.querySelector<HTMLInputElement>(selector)!.click());
    await click(copy.save);
    expect(reviewText()).toContain(copy.changes);
    expect(reviewText()).not.toContain(copy.executeConsent);
    await click(`Confirm: ${copy.save}`);
    expect(writes).toMatchObject([{ input: { mode: "draft", projectId: "issue", model: astra, learn: false, semantic: false } }]);
  });

  it("keeps a project-only paid grant, preferences and cap intact through an explicit upgrade", async () => {
    const project = local.projects[0]!;
    local.reviewPolicy = { ...local.reviewPolicy!, mode: "auto", projectId: project.id, model: "future/other", dailyLimit: 3, learn: true, semantic: true };
    await render();
    simple();
    expect(reviewText()).toContain(copy.modes.auto);
    expect(button(execute).getAttribute("aria-checked")).toBe("false");
    await click(execute);
    expect(reviewText()).not.toContain(copy.allProjects);
    for (const notice of [project.name, copy.changes, copy.learning, en.reflection.semanticHint, "3 per day", "future/other"])
      expect(reviewText()).toContain(notice);
    project.paused = true;
    await refresh();
    expect(reviewText()).not.toContain(allow);
    expect(button(execute).disabled).toBe(true);
    project.paused = false;
    await refresh();
    await click(execute);
    project.name = "Renamed";
    await refresh();
    expect(reviewText()).not.toContain(allow);
    expect(writes).toEqual([]);
    await click(execute);
    await click(allow);
    expect(writes).toEqual([{ target: "local", input: { op: "setReviewPolicy", mode: "execute", model: "future/other", dailyLimit: 3, projectId: project.id, semantic: true, learn: true, revision: 1, requestId: expect.any(String), scopeId: local.scopeId } }]);
  });

  it.each(["draft", "auto", "execute"] as const)("can stop %s with no reviewer or project, never substituting a paid model", async (mode) => {
    local.reviewPolicy = { ...local.reviewPolicy!, mode, projectId: "gone", model: "future/missing", learn: true, semantic: true, dailyLimit: 2 };
    await render();
    simple();
    expect(button(execute).disabled).toBe(mode !== "execute");
    await click(mode === "execute" ? execute : copy.disable);
    expect(reviewText()).toContain(copy.changes);
    expect(reviewText()).toContain("gone");
    expect(reviewText()).not.toContain(copy.allProjects);
    expect(writes).toEqual([]);
    await click(stop);
    expect(writes).toEqual([{ target: "local", input: { op: "setReviewPolicy", mode: "off", model: "", dailyLimit: 2, projectId: "", semantic: false, learn: false, revision: 1, requestId: expect.any(String), scopeId: local.scopeId } }]);
  });

  it("explains intent billing on send, revokes independently and never grants filing access on Decider consent", async () => {
    await render();
    expect(container.textContent).toContain(en.filingLocal);
    await click(en.decider.title);
    const consent = container.querySelector(".cc-decider .cc-panel")!.textContent;
    for (const line of [en.decider.intent, en.decider.consent, en.filingLocal, en.local])
      expect(consent).toContain(line);
    local.decider!.revision++;
    await refresh();
    expect(container.textContent).not.toContain(en.decider.enable);
    await click(en.decider.title);
    expect(writes).toEqual([]);
    await click(en.decider.enable);
    local.decider = { enabled: true, revision: 2 };
    await refresh();
    await click(en.decider.title);
    simple();
    expect(container.textContent).toContain(en.filingLocal);
    expect(container.textContent).not.toContain(en.decider.background);
    await click(en.autoOrganize);
    expect(writes).toMatchObject([
      { input: { op: "setDecider", enabled: true, revision: 1 } },
      { input: { op: "setDecider", enabled: false, revision: 2 } },
      { input: { op: "setAutoOrganize", enabled: false } },
    ]);
  });

  it("discloses background calls before enabling Decider with model filing already granted", async () => {
    local.organizeLocalOnly = false;
    await render();
    simple();
    await click(en.decider.title);
    expect(container.querySelector(".cc-decider .cc-panel")!.textContent).toContain(en.decider.background);
    expect(writes).toEqual([]);
    local.organizeLocalOnly = true;
    await refresh();
    expect(container.textContent).not.toContain(en.decider.enable);
    await click(en.decider.title);
    expect(container.querySelector(".cc-decider .cc-panel")!.textContent).not.toContain(en.decider.background);
  });

  it.each([undefined, true, false])("asks before enabling automatic filing with models (local flag: %s)", async (flag) => {
    local.organizeLocalOnly = flag;
    local.decider!.enabled = true;
    local.autoOrganize = false;
    await render();
    await click(en.autoOrganize);
    expect(container.textContent).toContain(en.filingConsent);
    expect(writes).toEqual([]);
    expect(container.querySelector(".cc-filing .cc-panel")!.textContent).toContain(en.decider.background);
    simple();
    await click(en.cancel);
    await click(en.autoOrganize);
    local.decider!.revision++;
    await refresh();
    expect(container.textContent).not.toContain(en.filingConsent);
    expect(writes).toEqual([]);
    await click(en.autoOrganize);
    await click(`Confirm: ${en.autoOrganize}`);
    expect(writes).toMatchObject([{ input: { op: "setAutoOrganize", enabled: true } }]);
  });

  it("keeps non-default restrictions editable and offers unfreeze without rewriting unrelated fields", async () => {
    local.policy = { ...local.policy, frozen: true, coordinatorModel: astra, learning: "off", profiles: [{ model: astra, phases: ["review"], localOnly: true }] };
    await render();
    simple();
    await click(en.manageRules);
    expect(container.querySelector<HTMLSelectElement>(".cc-coordinator select")!.value).toBe(astra);
    expect(container.querySelectorAll(".cc-decider")).toHaveLength(1);
    expect(container.querySelectorAll(".cc-review-settings")).toHaveLength(1);
    await click(en.unfreeze);
    expect(writes).toEqual([]);
    await click(`Confirm: ${en.unfreeze}`);
    expect(writes).toMatchObject([{ input: { op: "savePolicy", policy: { ...local.policy, frozen: false } } }]);
  });

  it("retains withdrawal for live trials and improvements, not historical records", async () => {
    local.trials = [{ id: "trial", projectId: "issue", status: "revoked", title: "Old", evidence: "Proof", revision: 1 }];
    local.improvements = exampleCouncil("local", true).improvements;
    await render();
    expect(container.textContent).not.toContain(en.manageRules);
    local.trials[0]!.status = "stable";
    await refresh();
    await click(en.manageRules);
    await click(en.action.revoke);
    await click(`Confirm: ${en.action.revoke}`);
    local.trials = [];
    local.improvements![0]!.state = "active";
    local.policy.revision++;
    await refresh();
    await click(en.manageRules);
    await click(en.improve.withdraw);
    await click(`Confirm: ${en.improve.withdraw}`);
    expect(writes).toMatchObject([{ input: { op: "trialControl", id: "trial", action: "revoke" } }, { input: { op: "improvement", id: "proof", action: "withdraw" } }]);
  });

  it("explains the same billing and permissions in Chinese", async () => {
    try {
      await i18n.changeLanguage("zh");
      local.enabled = false;
      local.automationDefaults = true;
      await render();
      for (const notice of ["本机", "后台自动整理", "消息摘录", "Decider", "验收标准", "现有和今后", "继续执行", "账号积分", "5 次", "另行计费", "仅用本地规则"])
        expect(container.textContent).toContain(notice);
      local.enabled = true;
      delete local.automationDefaults;
      await click("刷新");
      expect(container.textContent).toContain("清理后的需求和项目名称");
      await click("自动批复并执行");
      for (const notice of ["账号积分", "工具授权", "不提升权限", "每天最多 5 次", "验收标准"])
        expect(reviewText()).toContain(notice);
      expect(writes).toEqual([]);
    }
    finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it("starts with permissions, not model forms, and authorizes only the confirmed host, model, cap and scope", async () => {
    local.modelStats = [{ model: astra, phase: "plan", attempts: 2, failed: 1, rework: 0, verified: 1, knownCosts: 0, totalCostMicros: 0 }];
    await render();
    simple();
    expect(container.querySelectorAll("[role=switch]")).toHaveLength(5);
    await click(execute);
    simple();
    for (const notice of [copy.allProjects, astra, copy.data, copy.cost, copy.noLearn, copy.eligibility, copy.executeWarning, copy.executeData, copy.executeConsent, "5 per day"])
      expect(reviewText()).toContain(notice);
    await click(en.cancel);
    await click(execute);
    await act(async () => {
      const select = container.querySelector<HTMLSelectElement>(".cc-host select")!;
      select.value = peerKey(peer);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(container.textContent).not.toContain(allow);
    await click(execute);
    expect(reviewText()).toContain("Studio");
    expect(writes).toEqual([]);
    await click(allow);
    expect(writes).toEqual([{ target: "remote", input: { op: "setReviewPolicy", mode: "execute", model: astra, dailyLimit: 5, global: true, projectId: "", semantic: false, learn: false, revision: 1, requestId: expect.any(String), scopeId: remote.scopeId } }]);
  });
});

it("uses one versioned activation and never renders individual controls or a stale reviewer on bundled hosts", async () => {
  local.enabled = false;
  local.automationRevision = 7;
  await render();
  expect(container.querySelectorAll(".cc-activation button")).toHaveLength(1);
  expect(container.textContent).toContain(en.activation.cost);
  expect(writes).toEqual([]);
  await click(en.enable);
  expect(writes).toMatchObject([{ input: { op: "enable", enabled: true, automationDefaults: true, automationRevision: 7 } }]);
  local.enabled = true;
  local.automationRevision = 8;
  local.decider = { revision: 8, enabled: true };
  local.organizeLocalOnly = false;
  local.models = ["future/deepseek-flash"];
  local.reviewPolicy = { ...local.reviewPolicy!, mode: "execute", global: true, model: astra, managed: true };
  await refresh();
  expect(container.querySelectorAll("[role=switch]")).toHaveLength(2);
  for (const label of [execute, en.autoOrganize, en.decider.title, copy.unavailable, astra])
    expect(container.textContent).not.toContain(label);
  expect(writes).toHaveLength(1);
  await click(en.enable);
  expect(writes[1]?.input).toEqual({ op: "enable", enabled: false, scopeId: local.scopeId, requestId: expect.any(String) });
  local.enabled = false;
  local.automationRevision = 9;
  await refresh();
  await click(en.enable);
  expect(writes[2]?.input).toMatchObject({ op: "enable", enabled: true, automationDefaults: true, automationRevision: 9 });
});

it("discloses the main reviewer only when advertised, without a separate selector", async () => {
  local.enabled = false;
  local.automationRevision = 1;
  local.reviewFollowsMain = true;
  await render();
  expect(container.textContent).toContain(en.activation.mainReview);
  expect(container.textContent).toContain(en.activation.mainCost);
  local.enabled = true;
  local.organizeLocalOnly = false;
  local.decider = { enabled: true, revision: 2 };
  local.chat = { model: "omlx/flash", revision: 2, more: false, messages: [] };
  local.reviewPolicy = { ...local.reviewPolicy!, managed: true, mode: "execute", model: "" };
  await refresh();
  expect(container.textContent).toContain(en.chat.mainReviewHint);
  expect(container.textContent).toContain(en.activation.waitingForMain);
  expect(container.textContent).not.toContain(en.activation.waitingForModel);
  expect(container.querySelectorAll(".cc-coordinator select")).toHaveLength(1);
  local.reviewPolicy.model = local.chat.model;
  local.models = [local.chat.model];
  await refresh();
  expect(container.textContent).not.toContain(en.activation.waitingForMain);
  expect(writes).toEqual([]);
});
