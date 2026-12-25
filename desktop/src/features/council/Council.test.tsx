// @vitest-environment jsdom
import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import { peerKey } from "./client";
import { CouncilSettings } from "./CouncilSettings";
import { CouncilView } from "./CouncilView";
import { useCouncil } from "./useCouncil";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));

const device: RemotePeer = { desktopId: "remote", pairId: "pair-1", connected: true, control: "active", name: "Studio", icon: null, features: ["council_v1"], agentAvailable: true, stopped: false, error: null, bridgeInstanceId: "instance-1" };
function noop() {}
const openRemote = vi.fn();
const openLocal = vi.fn();
const takeover = vi.fn(async () => {});
let local: CouncilSnapshot;
let remote: CouncilSnapshot;
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let requests: { target: string; input: CouncilRequest }[];
let send: (snapshot: CouncilSnapshot, input: Extract<CouncilRequest, { requestId: string }>) => Promise<CouncilSnapshot>;

function Harness({ signedIn, peer, settings }: { signedIn: boolean; peer: RemotePeer; settings: boolean }) {
  const council = useCouncil(signedIn, null, [peer], !settings);
  if (!signedIn)
    return null;
  return settings ? <CouncilSettings council={council} /> : <CouncilView council={council} workspacePaths={council.target ? ["remote-workspace"] : ["local-workspace"]} onOpenLocal={openLocal} onOpenRemote={openRemote} onTakeOver={takeover} onRemote={noop} onSettings={noop} onExit={noop} />;
}

async function render(peer = device, signedIn = true, settings = false) {
  await act(async () => root.render(<Harness peer={peer} signedIn={signedIn} settings={settings} />));
}

function find<T extends HTMLElement = HTMLButtonElement>(selector: string): T {
  const node = [...container.querySelectorAll<T>(selector)].find(element => !element.closest("[hidden]"));
  expect(node, selector).toBeDefined();
  return node!;
}

function button(label: string) {
  const node = [...container.querySelectorAll("button")].find(b => !b.closest("[hidden]") && (b.textContent?.trim() === label || b.getAttribute("aria-label") === label));
  expect(node, label).toBeDefined();
  return node!;
}

async function click(label: string) {
  await act(async () => button(label).click());
}

async function change(selector: string, value: string) {
  const node = find<HTMLSelectElement | HTMLTextAreaElement | HTMLInputElement>(selector);
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), "value")!.set!.call(node, value);
    node.dispatchEvent(new Event(node.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  });
}

const mutations = () => requests.filter(({ input }) => "requestId" in input);
const host = ".cc-host select";
const text = ".cc-compose textarea";
const note = ".cc-detail textarea";

beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  local = exampleCouncil("local", true);
  remote = exampleCouncil("remote", true);
  remote.projects[0]!.name = "Remote-only project";
  requests = [];
  send = async (snapshot, input) => {
    if (input.op === "enable")
      snapshot.enabled = input.enabled;
    return { ...snapshot, receipt: { requestId: input.requestId, status: input.op === "answer" || input.op === "submit" ? "accepted" : "saved" } };
  };
  ipc.mockImplementation(async (command, args) => {
    if (command === "list_threads")
      return [{ id: "mirror", agentSessionId: "cover", status: "active" }];
    if (command === "list_artifacts")
      return [];
    const target = command === "remote_peer_request" ? args.desktopId : "local";
    const input: CouncilRequest = target === "local" ? args.input : args.command.councilRequest;
    const snapshot = target === "local" ? local : remote;
    requests.push({ target, input });
    return structuredClone("requestId" in input ? await send(snapshot, input) : snapshot);
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.clearAllMocks();
});

describe("council host gate", () => {
  it("does not request work before authentication and opt-in; disabling clears the board", async () => {
    local.enabled = false;
    await render(device, false);
    expect(ipc).not.toHaveBeenCalled();
    await render(device, true, true);
    expect(new Set(requests.map(r => r.input.op))).toEqual(new Set(["status"]));
    await click("Enable Council");
    expect(mutations()[0]).toMatchObject({ target: "local", input: { op: "enable", scopeId: local.scopeId, enabled: true } });
    expect(container.textContent).toContain("Models and roles");
    await render();
    await change(text, "private note");
    await render(device, true, true);
    await click("Enable Council");
    expect(container.textContent).not.toContain("Models and roles");
    await click("Enable Council");
    await render();
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
  });

  it("isolates drafts across hosts and drops them on sign-out or a new scope", async () => {
    await render();
    await change(text, "local text");
    await change(host, peerKey(device));
    expect(container.textContent).toContain("Remote-only project");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await change(text, "remote text");
    await change(host, "");
    expect(find<HTMLTextAreaElement>(text).value).toBe("local text");
    await change(host, peerKey(device));
    expect(find<HTMLTextAreaElement>(text).value).toBe("remote text");
    remote.scopeId = "new-account";
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await render(device, false);
    await render();
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(mutations()).toEqual([]);
  });

  it("does not contact an old host, fall back locally or take control implicitly", async () => {
    await render({ ...device, features: [] });
    await change(host, peerKey(device));
    expect(container.textContent).toContain("does not support Council");
    expect(requests.some(r => r.target === "remote")).toBe(false);
    await render({ ...device, control: "standby" });
    expect(container.textContent).toContain("Read only");
    await click("Take control");
    expect(takeover).not.toHaveBeenCalled();
    await click("Cancel");
    expect(mutations()).toEqual([]);
    await render({ ...device, pairId: "new-pair" });
    expect(container.textContent).toContain("Pairing unavailable");
    expect(requests.every(r => r.target === "local")).toBe(true);
  });

  it("keeps an offline draft, checks on reconnect and never auto-dispatches", async () => {
    await render();
    await change(host, peerKey(device));
    await render({ ...device, connected: false });
    await change(text, "offline instruction");
    expect(button("Submit").disabled).toBe(true);
    await render({ ...device, agentAvailable: false });
    expect(button("Submit").disabled).toBe(true);
    await render();
    expect(find<HTMLTextAreaElement>(text).value).toBe("offline instruction");
    expect(mutations()).toEqual([]);
    await click("Submit");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", scopeId: remote.scopeId, text: "offline instruction", intent: "delegate", requestId: expect.any(String) } }]);
    expect(ipc).toHaveBeenCalledWith("remote_peer_request", { desktopId: "remote", lane: "list", command: { type: "council_request", councilRequest: mutations()[0]!.input } });
  });

  it("does not accept a late remote response after selecting the local host", async () => {
    await render();
    await change(host, peerKey(device));
    let finish!: (snapshot: CouncilSnapshot) => void;
    send = () => new Promise((resolve) => {
      finish = resolve;
    });
    await change(text, "remote only");
    await click("Submit");
    await change(host, "");
    await act(async () => finish(remote));
    expect(container.textContent).not.toContain("Remote-only project");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(mutations()).toHaveLength(1);
  });
});

describe("council decisions and evidence", () => {
  it("does not conflate an approval with a choice and drills into the original session", async () => {
    local.sessions[0]!.status = "approval";
    await render();
    expect(container.textContent).toContain("Permissions: 1");
    expect(container.querySelectorAll(".cc-task")).toHaveLength(1);
    await act(async () => find(".cc-approval").click());
    await click("Review permission");
    expect(openLocal).toHaveBeenCalledWith(expect.objectContaining({ id: "mirror" }));
    expect(mutations()).toEqual([]);
  });

  it("binds the real multi-select IDs, context and supplement to one question and freezes the batch", async () => {
    local.sessions[0]!.question!.mode = "multi";
    await render();
    await click("Review one by one");
    expect(button("Send and continue").disabled).toBe(true);
    expect(container.textContent).toContain("inside pages are ready");
    await act(async () => find(".cc-option").click());
    await act(async () => find(".cc-option:nth-child(2)").click());
    await change(note, "Preserve the white space");
    expect(mutations()).toEqual([]);
    await click("Send and continue");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "answer", scopeId: local.scopeId, questionId: "cover-v2", sessionId: "cover", selectedIds: ["mist", "dusk"], text: "Preserve the white space" } }]);
    expect(find<HTMLTextAreaElement>(note).value).toBe("");
    expect(button("Send answer").disabled).toBe(true);
    await click("Later");
    expect(container.textContent).toContain("Accepted: 1 · Unconfirmed: 0 · Later: 1");
    expect(mutations()).toHaveLength(1);
  });

  it("retains a stale note without reusing the choice on a revised question", async () => {
    await render();
    await act(async () => find(".cc-task").click());
    await act(async () => find(".cc-option").click());
    await change(note, "for old question only");
    local.sessions[0]!.question!.id = "revised";
    await click("Refresh");
    expect(button("Send answer").disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(note).value).toBe("for old question only");
    await click("Back");
    await act(async () => find(".cc-task").click());
    expect(button("Send answer").disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(note).value).toBe("");
  });

  it("retains text and blocks duplicate dispatch after lost confirmation, even on refresh", async () => {
    send = async () => {
      throw new Error("transport lost");
    };
    await render();
    await change(text, "do this once");
    await act(async () => {
      find(text).dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, isComposing: true, bubbles: true }));
    });
    expect(mutations()).toHaveLength(0);
    await click("Submit");
    expect(button("Submit").disabled).toBe(true);
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("do this once");
    await click("Submit");
    expect(mutations()).toHaveLength(1);
    await click("Receipts");
    expect(container.textContent).toContain("Receipt not confirmed");
  });

  it("reconciles by the original request id, clearing only the confirmed unchanged draft", async () => {
    send = async (snapshot, input) => ({ ...snapshot, receipt: { requestId: input.requestId, status: "unknown" } });
    await render();
    await change(text, "original");
    await click("Submit");
    expect(button("Submit").disabled).toBe(true);
    const first = mutations()[0]!.input;
    if (first.op !== "submit")
      throw new Error("Expected a submit request");
    local.receipts.push({ requestId: first.requestId, status: "accepted", runId: "r1", sessionId: "source" });
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await change(text, "second");
    await click("Submit");
    await change(text, "newer edit");
    const second = mutations()[1]!.input;
    if (second.op !== "submit")
      throw new Error("Expected a submit request");
    expect(second.requestId).not.toBe(first.requestId);
    local.receipts.push({ requestId: second.requestId, status: "accepted", runId: "r2", sessionId: "source" });
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("newer edit");
    expect(mutations()).toHaveLength(2);
  });

  it("separates saving an idea from assigning work and binds feedback to the original build", async () => {
    await render();
    await change(".cc-compose select", "idea");
    await change(text, "a note, not work");
    await click("Submit");
    await act(async () => find(".cc-output").click());
    await change("textarea[aria-label='Report a problem or suggest a change']", "Check paragraph 2");
    await click("Send feedback");
    expect(mutations()).toMatchObject([
      { input: { op: "saveEntry", kind: "idea", text: "a note, not work" } },
      { input: { op: "feedback", sourceId: "report", buildId: "PDF r3", revision: 2, text: "Check paragraph 2" } },
    ]);
  });

  it("does not turn a snooze into an answer or hide another question version", async () => {
    await render();
    await act(async () => find(".cc-task").click());
    await click("Snooze for an hour");
    expect(mutations()).toMatchObject([{ input: { op: "snooze", sessionId: "cover", questionId: "cover-v2", kind: "invitation", untilMs: expect.any(Number) } }]);
    local.attention = [{ sessionId: "cover", questionId: "cover-v2", untilMs: Date.now() + 3600000 }];
    await click("Refresh");
    await act(async () => find(".cc-back-button").click());
    expect(container.querySelectorAll(".cc-task")).toHaveLength(1);
    expect(container.textContent).toContain("Deferred, still unanswered: 1");
    local.sessions[0]!.question!.id = "cover-v3";
    await click("Refresh");
    expect(container.querySelectorAll(".cc-task")).toHaveLength(2);
  });

  it("suggests without dispatching and submits only confirmed cross-project reference labels", async () => {
    local.suggestion = { projectId: "issue", alternatives: [], reason: "name" };
    await render();
    await click("Choose target and acceptance criteria");
    await change(text, "Review for Summit editorial");
    await click("Suggest routing");
    expect(mutations()).toEqual([]);
    await click("Copy draft to Summit editorial");
    await change("select[aria-label='Add a reference']", "report");
    expect(button("Submit").disabled).toBe(true);
    await act(async () => find(".cc-routing input[type=checkbox]").click());
    await click("Submit");
    const input = mutations()[0]!.input;
    expect(input).toMatchObject({ op: "submit", projectId: "issue", crossProject: true });
    expect(input.op === "submit" && input.references).toEqual([{ id: "report", title: "Quarterly business report" }]);
  });

  it("uses the stage revision and excludes host-local memory in a remote project", async () => {
    remote.phasePreferences = [{ projectId: "issue", revision: 4, phase: "plan", participation: "lead" }];
    remote.memories[0]!.access = "localOnly";
    await render();
    await change(host, peerKey(device));
    await click("Projects");
    await act(async () => find(".cc-projects button").click());
    expect(requests.some(({ target, input }) => target === "remote" && input.op === "snapshot" && input.projectId === "issue")).toBe(true);
    expect(container.textContent).not.toContain("Keep white space on inside pages");
    await change(".cc-detail details select", "explore");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "phaseParticipation", projectId: "issue", phase: "plan", revision: 4, participation: "explore" } }]);
    const access = find<HTMLSelectElement>("select[aria-label=Access]");
    expect(access.value).toBe("shareable");
    expect(access.disabled).toBe(true);
  });

  it("offers only registered workspaces on the selected host, not arbitrary session directories", async () => {
    await render();
    await click("Choose target and acceptance criteria");
    const selector = ".cc-compose-options:first-child label:last-child select";
    expect([...find<HTMLSelectElement>(selector).options].map(option => option.value)).toEqual(["", "local-workspace"]);
    await change(host, peerKey(device));
    await click("Choose target and acceptance criteria");
    expect([...find<HTMLSelectElement>(selector).options].map(option => option.value)).toEqual(["", "remote-workspace"]);
    await change(selector, "remote-workspace");
    await change(text, "work in this folder");
    await click("Submit");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", cwd: "remote-workspace", scopeId: remote.scopeId } }]);
  });

  it("keeps work drafts isolated across project selections", async () => {
    await render();
    await click("Choose target and acceptance criteria");
    const selector = ".cc-compose-options label:first-child select";
    await change(selector, "issue");
    await change(text, "for editorial");
    await change(selector, "store");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await change(selector, "issue");
    expect(find<HTMLTextAreaElement>(text).value).toBe("for editorial");
    expect(mutations()).toEqual([]);
  });

  it("requires explicit target confirmation for a duty, and uses real revisions for policy and participation", async () => {
    await render();
    await act(async () => find(".cc-group:last-child .cc-item").click());
    await click("Pause");
    expect(mutations()).toEqual([]);
    await click("Confirm: Pause");
    await click("Projects");
    await act(async () => find(".cc-projects button").click());
    await click("I lead");
    await render(device, true, true);
    await click("Freeze policy");
    await click("Confirm: Freeze policy");
    expect(mutations()).toMatchObject([
      { input: { op: "controlDuty", action: "pause", id: "duty-0", revision: 2 } },
      { input: { op: "participation", id: "issue", participation: "lead", revision: 2 } },
      { input: { op: "savePolicy", policy: { frozen: true, revision: 1 } } },
    ]);
  });
});
