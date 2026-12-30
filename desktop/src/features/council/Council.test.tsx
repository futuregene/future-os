// @vitest-environment jsdom
import type { CouncilDiscovery, CouncilMutation, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { createHash, randomUUID } from "node:crypto";
import { councilTour, councilTourKey } from "@future-os/remote-protocol";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { councilShot, exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import en from "../../i18n/locales/en/council.json";
import { peerKey } from "./client";
import { CouncilSettings } from "./CouncilSettings";
import { CouncilView } from "./CouncilView";
import { chatKey } from "./outbox";
import { useCouncil } from "./useCouncil";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.hoisted(() => vi.fn());
const pickFiles = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: pickFiles }));
const platform = vi.hoisted(() => ({ isMacOS: false }));
vi.mock("../../lib/platform", () => ({
  get isMacOS() {
    return platform.isMacOS;
  },
}));
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));

const device: RemotePeer = { desktopId: "remote", pairId: "pair-1", connected: true, control: "active", name: "Studio", icon: null, features: ["council_v1"], agentAvailable: true, stopped: false, error: null, bridgeInstanceId: "instance-1" };
function noop() {}
const openSettings = vi.fn();
const openRemote = vi.fn();
const openLocal = vi.fn();
const takeover = vi.fn(async () => {});
let local: CouncilSnapshot;
let remote: CouncilSnapshot;
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let requests: { target: string; input: CouncilRequest }[];
let discover: (snapshot: CouncilSnapshot, input: Extract<CouncilRequest, { op: "discoverProjects" }>) => Promise<CouncilSnapshot>;
let inspect: (snapshot: CouncilSnapshot, input: Extract<CouncilRequest, { op: "preview" | "suggest" | "chatHistory" }>) => Promise<CouncilSnapshot>;
let send: (snapshot: CouncilSnapshot, input: Extract<CouncilRequest, { requestId: string }>) => Promise<CouncilSnapshot>;

let latest: ReturnType<typeof useCouncil>;
function Harness({ signedIn, peer, settings, parked, covered, idle }: { signedIn: boolean; peer: RemotePeer; settings: boolean; parked: boolean; covered?: boolean; idle?: boolean }) {
  const council = useCouncil(signedIn, null, [peer], !settings && !idle);
  latest = council;
  if (idle)
    return null;
  if (!signedIn)
    return null;
  return settings ? <CouncilSettings council={council} /> : <CouncilView parked={parked} covered={covered} council={council} workspacePaths={council.target ? ["remote-workspace"] : ["local-workspace"]} onOpenLocal={openLocal} onOpenRemote={openRemote} onTakeOver={takeover} onRemote={noop} onSettings={openSettings} onExit={noop} />;
}

async function render(peer = device, signedIn = true, settings = false, parked = false) {
  await act(async () => root.render(<Harness peer={peer} signedIn={signedIn} settings={settings} parked={parked} />));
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

const tap = (selector: string) => act(async () => find(selector).click());

// A project's position can change as new work comes in, even while a test
// refreshes the reader. Select the intended project, not a particular slot.
function projectRow(project = local.projects[0]!) {
  const row = [...container.querySelectorAll<HTMLButtonElement>(".cc-projects > button")].find(item => item.querySelector("h2")?.textContent === project.name);
  expect(row, project.name).toBeDefined();
  return row!;
}

const openProject = (project?: CouncilSnapshot["projects"][number]) => act(async () => projectRow(project).click());
async function openRecords() {
  await click(en.all);
  await change(".cc-filters select[aria-label=Filter]", "records");
}
async function openActivity() {
  await tap("nav [data-tip=activity]");
  await tap(".cc-orbit-core button");
}
const mutations = () => requests.filter(({ input }) => "requestId" in input);
const host = ".cc-host select";
const text = ".cc-compose textarea";
const intentPicker = `select[aria-label="${en.intentLabel}"]`;
const projectPicker = `.cc-footer select[aria-label="${en.project}"]`;
async function openAdvanced() {
  await click(en.advancedOptions);
}
async function composeIn(project: CouncilSnapshot["projects"][number]) {
  await tap("nav [data-tip=projects]");
  await openProject(project);
}
const note = ".cc-detail textarea";

beforeEach(() => {
  platform.isMacOS = false;
  localStorage.clear();
  localStorage.setItem(councilTourKey, "1");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  local = exampleCouncil("local", true);
  remote = exampleCouncil("remote", true);
  remote.projects[0]!.name = "Remote-only project";
  requests = [];
  // jsdom has no SubtleCrypto. Use the same SHA-256 over the supplied bytes.
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  discover = async snapshot => snapshot;
  inspect = async snapshot => snapshot;
  send = async (snapshot, input) => {
    if (input.op === "enable")
      snapshot.enabled = input.enabled;
    return { ...snapshot, receipt: { requestId: input.requestId, status: input.op === "answer" || input.op === "submit" ? "accepted" : "saved" } };
  };
  ipc.mockImplementation(async (command, args) => {
    if (command === "inspect_attachment")
      return { isDir: false, size: 42 };
    if (command === "validate_image_attachment" || command === "prepare_image_preview")
      return null;
    if (command === "list_threads")
      return [{ id: "mirror", agentSessionId: "cover", status: "active" }];
    const target = command === "remote_peer_request" ? args.desktopId : "local";
    const input: CouncilRequest = target === "local" ? args.input : args.command.councilRequest;
    const snapshot = target === "local" ? local : remote;
    requests.push({ target, input });
    if (input.op === "discoverProjects")
      return structuredClone(await discover(snapshot, input));
    if (input.op === "preview" || input.op === "suggest" || input.op === "chatHistory")
      return structuredClone(await inspect(snapshot, input));
    return structuredClone("requestId" in input ? await send(snapshot, input) : snapshot);
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe("device preferences and new to-dos", () => {
  async function idle(peer = device) {
    await act(async () => root.render(<Harness peer={peer} signedIn settings={false} parked={false} idle />));
  }

  it("uses only status off-page and acknowledges only visible Today or All snapshots, never a mutation", async () => {
    local.briefKeys = ["a"];
    localStorage.removeItem(councilTourKey);
    await idle();
    expect(requests.map(r => r.input.op)).toEqual(["status"]);
    expect(latest.newBriefs).toBe(true);
    await render(device, true, true);
    expect(latest.newBriefs).toBe(true);
    await render();
    expect(find(".cc-tour")).toBeDefined();
    expect(latest.newBriefs).toBe(true);
    await click("Skip");
    expect(latest.newBriefs).toBe(false);
    await click("Projects");
    local.briefKeys = ["b"];
    await click("Refresh");
    expect(latest.newBriefs).toBe(true);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    await click("To-dos");
    expect(latest.newBriefs).toBe(true);
    await render(device, true, false, true);
    hidden.mockReturnValue(false);
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(latest.newBriefs).toBe(true);
    await act(async () => root.render(<Harness peer={device} signedIn settings={false} parked={false} covered />));
    expect(latest.newBriefs).toBe(true);
    await render();
    expect(latest.newBriefs).toBe(false);
    await click("All to-dos");
    local.briefKeys = ["c"];
    await click("Refresh");
    expect(latest.book!.seen).toEqual(["c", "b", "a"]);
    local.briefKeys = ["a"];
    await idle();
    expect(latest.newBriefs).toBe(false);
    local.briefKeys = ["d"];
    await act(async () => latest.refresh());
    expect(latest.newBriefs).toBe(true);
    local.enabled = false;
    await act(async () => latest.refresh());
    expect(latest.newBriefs).toBe(false);
    expect(mutations()).toEqual([]);
  });

  it("restores a paired startup target only for the exact pairing and never falls back", async () => {
    remote.briefKeys = ["one"];
    await render(device, true, true);
    await change(host, peerKey(device));
    expect(button(en.startup).getAttribute("aria-checked")).toBe("false");
    await click(en.startup);
    expect(button(en.startup).getAttribute("aria-checked")).toBe("true");
    expect(mutations()).toEqual([]);
    await act(async () => root.render(null));
    requests = [];
    await idle({ ...device, pairId: "replacement" });
    expect(latest.newBriefs).toBe(false);
    expect(latest.startup).toBe(false);
    expect(requests).toEqual([]);
    await idle();
    expect(requests).toEqual([{ target: "remote", input: { op: "status" } }]);
    expect(latest.startup).toBe(true);
    expect(latest.newBriefs).toBe(true);
    await idle({ ...device, connected: false });
    expect(latest.newBriefs).toBe(false);
    await render(device, true, true);
    await click(en.startup);
    expect(latest.home).toBe(false);
    await act(async () => root.render(null));
    await idle();
    expect(latest.target).toBe("");
    expect(latest.startup).toBe(false);
  });

  it("uses scoped receipts for organization and blocks changes while uncertain or offline", async () => {
    delete local.autoOrganize;
    remote.autoOrganize = false;
    await render(device, true, true);
    expect(container.textContent).not.toContain(en.autoOrganize);
    await change(host, peerKey(device));
    await act(async () => find(".cc-settings-advanced > summary").click());
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("false");
    send = async (view, input) => {
      if (input.op === "setAutoOrganize")
        view.autoOrganize = input.enabled;
      throw new Error("lost");
    };
    await click(en.autoOrganize);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "setAutoOrganize", enabled: true, scopeId: remote.scopeId } }]);
    expect(button(en.autoOrganize).disabled).toBe(true);
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("true");
    const input = mutations()[0]!.input;
    if ("requestId" in input)
      remote.receipts.push({ requestId: input.requestId, status: "saved" });
    await click("Refresh");
    expect(button(en.autoOrganize).disabled).toBe(false);
    await render({ ...device, connected: false }, true, true);
    expect(button(en.autoOrganize).disabled).toBe(true);
  });
});

describe("council host gate", () => {
  it.each([true, false])("offers automation only before first activation on the selected device (accept: %s)", async (accept) => {
    remote.enabled = false;
    remote.automationDefaults = true;
    await render();
    await change(host, peerKey(device));
    await tap(".cc-heading button");
    expect(openSettings).toHaveBeenCalledOnce();
    await render(device, true, true);
    expect(latest.snapshot).toBeUndefined();
    expect(container.querySelector(".cc-settings [role=switch]")).toBeNull();
    const offer = find(".cc-activation");
    for (const term of ["Studio", "Decider", "background", "Future", "workspace", "titles", "excerpts", "project", "options", "acceptance criteria", "credits", "cost extra", "current and future", "5 reviews", "tools"])
      expect(offer.textContent).toContain(term);
    expect(offer.querySelectorAll("button")).toHaveLength(2);
    expect(offer.querySelectorAll(".cc-primary")).toHaveLength(1);
    expect(requests.filter(r => r.target === "remote").every(r => r.input.op === "status")).toBe(true);
    delete remote.automationDefaults;
    await tap(accept ? ".cc-activation .cc-primary" : ".cc-activation .cc-sub");
    expect(container.querySelector(".cc-activation")).toBeNull();
    await click(en.enable);
    await click(en.enable);
    expect(mutations()).toEqual([true, false, true].map((enabled, index) => ({
      target: "remote",
      input: { op: "enable", enabled, ...(!index && accept && { automationDefaults: true }), scopeId: remote.scopeId, requestId: expect.any(String) },
    })));
  });

  it("locks both choices if the activation receipt is uncertain", async () => {
    local.enabled = false;
    local.automationDefaults = true;
    send = async () => {
      throw new Error("lost");
    };
    await render(device, true, true);
    await tap(".cc-activation .cc-primary");
    expect(container.querySelectorAll(".cc-activation button:disabled")).toHaveLength(2);
    await tap(".cc-activation .cc-sub");
    expect(mutations()).toHaveLength(1);
  });

  it("removes the offer on host change and sends no grants to a host without the capability", async () => {
    local.enabled = remote.enabled = false;
    local.automationDefaults = true;
    await render(device, true, true);
    expect(find(".cc-activation").textContent).toContain(en.local);
    await change(host, peerKey(device));
    expect(container.querySelector(".cc-activation")).toBeNull();
    await click(en.enable);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "enable", enabled: true, scopeId: remote.scopeId, requestId: expect.any(String) } }]);
  });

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

  it("only mounts the calculator for the open brief and never sends a scenario as an answer", async () => {
    local.sessions = [local.sessions[0]!];
    await render();
    expect(container.querySelector(".cc-estimate")).toBeNull();
    await click("Review one by one");
    const calls = requests.length;
    expect(find(".cc-estimate").textContent).toContain("620 CNY");
    await click("600");
    expect(find(".cc-estimate").textContent).toContain("2,400 CNY");
    expect(find(".cc-estimate").textContent).toContain("3,120 CNY");
    expect(requests).toHaveLength(calls);
    expect(container.querySelector(".cc-option[aria-pressed='true']")).toBeNull();
    expect(find<HTMLTextAreaElement>(note).value).toBe("");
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

  it("shows an example and the real action before sending, even with options closed", async () => {
    await render();
    const input = find<HTMLTextAreaElement>(text);
    expect(input.placeholder).toContain("camping");
    expect(input.value).toBe("");
    expect(find(".cc-compose .cc-primary").textContent).toBe("Send task");
    expect(button("Send task").disabled).toBe(true);
    expect(container.querySelector(".cc-compose select")).toBeNull();
    await change(text, "Just discuss tents");
    expect(input.placeholder).toContain("Compare");
    expect(find(".cc-footnote").textContent).toContain(en.newSession);
    await change(text, "Just discuss tents");
    expect(mutations()).toEqual([]);
    await click("Start discussion");
    expect(mutations()).toMatchObject([{ input: { op: "submit", intent: "explore", text: "Just discuss tents" } }]);
  });

  it("keeps an offline draft, checks on reconnect and never auto-dispatches", async () => {
    await render();
    await change(host, peerKey(device));
    await render({ ...device, connected: false });
    await change(text, "offline instruction");
    expect(button(en.submit.delegate).disabled).toBe(true);
    await render({ ...device, agentAvailable: false });
    expect(button(en.submit.delegate).disabled).toBe(true);
    await render();
    expect(find<HTMLTextAreaElement>(text).value).toBe("offline instruction");
    expect(mutations()).toEqual([]);
    await click(en.submit.delegate);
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
    await click(en.submit.delegate);
    await change(host, "");
    await act(async () => finish(remote));
    expect(container.textContent).not.toContain("Remote-only project");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(mutations()).toHaveLength(1);
  });
});

const digest = (content: string) => createHash("sha256").update(content).digest("hex");
const first = { id: digest("artifact A"), title: "Revision A", mime: "text/plain" as const };
const second = { id: digest("artifact B"), title: "Revision B", mime: "text/plain" as const };
const literal = "<img src=x onerror=alert(1)>\nNo markup";
function proof(snapshot: CouncilSnapshot, item = first) {
  const row = snapshot.entries[0]!;
  const content = item === first ? literal : "Alternate version";
  return { ...item, runId: row.runId!, workId: row.id, revision: row.revision, mime: "text/plain" as const, content, digest: digest(content) };
}

async function openProof(snapshot: CouncilSnapshot, bound = false) {
  const entry = snapshot.entries[0]!;
  entry.artifacts = [first, second];
  delete entry.artifactId;
  delete entry.artifactDigest;
  if (bound) {
    entry.artifactId = first.id;
    entry.artifactDigest = digest(literal);
  }
  await render();
  if (snapshot === remote)
    await change(host, peerKey(device));
  await click(en.results);
  await act(async () => find(".cc-result-more").click());
  await tap(".cc-result-files > summary");
}

async function waitForPreview() {
  await vi.waitFor(() => expect(container.querySelector(".cc-previews, .cc-detail [role=alert]")).not.toBeNull());
}

describe("run-bound delivery", () => {
  it.each(["zh", "en"])("keeps the %s shot fixture's comparison digest in sync with its actual text", (lang) => {
    const original = window.location.href;
    try {
      window.history.replaceState({}, "", `?council=1&lang=${lang}`);
      const host = `shot-${lang}`;
      const view = councilShot({ op: "snapshot", scopeId: `shot-${host}` }, host);
      const entry = view.entries[0]!;
      expect(entry.artifacts).toHaveLength(2);
      for (const artifact of entry.artifacts!) {
        const { preview } = councilShot({ op: "preview", scopeId: view.scopeId, artifactId: artifact.id, id: entry.id, revision: entry.revision }, host);
        expect(preview?.digest).toBe(digest(preview!.content));
      }
    }
    finally {
      window.history.replaceState({}, "", original);
    }
  });

  it("compares exact remote text as text nodes, binds the selected digest, never opens a local file", async () => {
    inspect = async (view, input) => ({ ...view, preview: proof(view, input.op === "preview" && input.artifactId === second.id ? second : first) });
    await openProof(remote);
    expect(requests.filter(r => r.input.op === "preview")).toHaveLength(0);
    await click("Preview: Revision A");
    await waitForPreview();
    expect(find(".cc-previews pre").textContent).toBe(literal);
    expect(container.querySelector(".cc-detail img, iframe, webview")).toBeNull();
    await click("Preview: Revision B");
    await vi.waitFor(() => expect(container.querySelectorAll(".cc-previews figure")).toHaveLength(2));
    expect(requests.filter(r => r.input.op === "preview")).toEqual([first, second].map(item => ({ target: "remote", input: { op: "preview", scopeId: remote.scopeId, id: "report", revision: 2, artifactId: item.id } })));
    expect(container.textContent).toContain(digest("Alternate version"));
    await change("select[aria-label='Outcome']", "delivered");
    await change("input[aria-label='Build ID']", "r4");
    await change(".cc-detail details label select", second.id);
    await change("textarea[aria-label='Verification evidence']", "Read the draft");
    await click("Delivered");
    expect(mutations()).toHaveLength(0);
    await click("Confirm: Delivered");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "resolveWork", id: "report", revision: 2, buildId: "r4", outcome: "delivered", artifactId: second.id, artifactDigest: digest("Alternate version") } }]);
    expect(ipc.mock.calls.some(([op]) => op === "list_threads" || op === "list_artifacts")).toBe(false);
  });

  it("loads only a bounded raster data URL, and never binds an undecoded or closed preview", async () => {
    const content = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const hash = createHash("sha256").update(content, "base64").digest("hex");
    inspect = async view => ({ ...view, preview: { ...proof(view), content, mime: "image/png", digest: hash } });
    await openProof(local);
    await click("Preview: Revision A");
    const image = find<HTMLImageElement>(".cc-previews img");
    expect(image.getAttribute("src")).toBe(`data:image/png;base64,${content}`);
    await change("select[aria-label='Outcome']", "delivered");
    await change("textarea[aria-label='Verification evidence']", "Proof");
    expect(container.querySelector(".cc-detail details label select")).toBeNull();
    await act(async () => image.dispatchEvent(new Event("load")));
    await change(".cc-detail details label select", first.id);
    await click("Preview: Revision A");
    expect(button("Delivered").disabled).toBe(true);
    await click("Preview: Revision A");
    await act(async () => find(".cc-previews img").dispatchEvent(new Event("error")));
    expect(find(".cc-detail [role=alert]").textContent).toContain("Preview unavailable");
    expect(button("Delivered").disabled).toBe(true);
  });

  it("requires the exact delivered preview and digest before verifying the same build", async () => {
    inspect = async (view, input) => ({ ...view, preview: proof(view, input.op === "preview" && input.artifactId === second.id ? second : first) });
    await openProof(local, true);
    await change("textarea[aria-label='Verification evidence']", "Checked all pages");
    expect(button("Verified").disabled).toBe(true);
    await click("Preview: Revision B");
    await waitForPreview();
    expect(button("Verified").disabled).toBe(true);
    await click("Preview delivered version: Revision A");
    await vi.waitFor(() => expect(button("Verified").disabled).toBe(false));
    await click("Verified");
    await click("Confirm: Verified");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "resolveWork", revision: 2, buildId: "PDF r3", outcome: "verified", artifactId: first.id, artifactDigest: digest(literal) } }]);
  });

  it.each(["workId", "runId", "revision", "id", "title", "digest", "mime", "content"])("rejects a mismatch in preview %s without a manual verification fallback", async (field) => {
    inspect = async view => ({ ...view, preview: { ...proof(view), [field]: "different" } });
    await openProof(local, true);
    await change("textarea[aria-label='Verification evidence']", "Check");
    await click("Preview delivered version: Revision A");
    await waitForPreview();
    expect(find(".cc-detail [role=alert]").textContent).toContain("Preview unavailable");
    expect(container.querySelector(".cc-previews")).toBeNull();
    expect(button("Verified").disabled).toBe(true);
    expect(mutations()).toHaveLength(0);
  });

  it("rejects a foreign scope, and never carries a preview across hosts", async () => {
    inspect = async view => ({ ...view, scopeId: local.scopeId, preview: proof(view) });
    await openProof(remote);
    await click("Preview: Revision A");
    expect(container.textContent).not.toContain(literal);
    expect(container.querySelector(".cc-previews")).toBeNull();
    await change(host, "");
    expect(container.querySelector(".cc-detail")).toBeNull();
    expect(mutations()).toHaveLength(0);
  });

  it("does not let another session's result excerpt stand in for delivery or link to the wrong work", async () => {
    const report = local.entries[0]!;
    report.status = "accepted";
    delete report.buildId;
    delete report.artifacts;
    delete report.artifactId;
    delete report.artifactDigest;
    local.entries.unshift({ ...report, kind: "result", status: "saved", title: "Saved reply", id: "excerpt", sessionId: "cover", sourceId: report.id });
    await render();
    expect(container.querySelector(".cc-output")).toBeNull();
    await click(en.results);
    expect(container.querySelectorAll(".cc-output")).toHaveLength(1);
    await click(en.briefs);
    await openRecords();
    await change(".cc-filters input", "Saved reply");
    await act(async () => find(".cc-tile").click());
    expect(find(".cc-detail").textContent).toContain("Saved reply excerpt only");
    expect(find(".cc-detail").textContent).not.toContain("Review the original work");
    expect(find(".cc-detail").textContent).not.toContain("Record outcome");
    await click("Back");
    await change(".cc-filters input", report.title);
    await act(async () => find(".cc-tile").click());
    expect(find(".cc-detail").textContent).toContain("No build recorded.");
    expect(find(".cc-detail").textContent).toContain("No preview available");
  });

  it("uses the exact remote session and refuses a missing or ambiguous local source", async () => {
    await openProof(remote);
    await click("Open conversation");
    expect(openRemote).toHaveBeenCalledWith(device.desktopId, "search");
    remote.sessions = [];
    await click("Refresh");
    expect(button("Open conversation").disabled).toBe(true);
    await change(host, "");
    await click(en.results);
    await act(async () => find(".cc-result-more").click());
    ipc.mockResolvedValueOnce([{ agentSessionId: "search", status: "active" }, { agentSessionId: "search", status: "active" }]);
    await click("Open conversation");
    expect(openLocal).not.toHaveBeenCalled();
    expect(container.textContent).toContain("No matching local conversation");
    expect(openRemote).toHaveBeenCalledTimes(1);
  });

  it("drops a late preview if the session or current revision has changed", async () => {
    let finish!: (view: CouncilSnapshot) => void;
    inspect = () => new Promise((resolve) => {
      finish = resolve;
    });
    await openProof(local, true);
    const old = structuredClone({ ...local, preview: proof(local) });
    await click("Preview delivered version: Revision A");
    local.entries[0]!.sessionId = "cover";
    await click("Refresh");
    await act(async () => finish(old));
    expect(container.querySelector(".cc-previews")).toBeNull();
    expect(button("Open conversation").disabled).toBe(true);
    expect(container.textContent).toContain("Changed or already handled");
  });
});

describe("council decisions and evidence", () => {
  it("shows more than two briefs, carries the selected view across tabs and keeps the original batch and drafts", async () => {
    const first = local.sessions[1]!;
    for (let i = 0; i < 12; i++)
      local.sessions.push({ ...first, id: `reader-${i}`, question: { ...first.question!, id: `reader-q${i}`, title: `Choose ${i}` } });
    await render();
    expect(container.querySelectorAll(".cc-task")).toHaveLength(12);
    expect(find(".cc-task").dataset.tone).toBe("decision");
    expect(find(".cc-task").textContent).toContain("Keep old version");
    expect(find(".cc-task").textContent).toContain("Online only");
    expect(find(".cc-task").querySelector("button")).toBeNull();
    await click("Show 2 more");
    expect(container.querySelectorAll(".cc-task")).toHaveLength(14);
    expect(find(".cc-main-wall > .cc-task[data-tone=invite]").dataset.tone).toBe("invite");
    expect(container.querySelector(".cc-estimate")).toBeNull();
    await change(text, "Keep this draft");
    await click("Compact list");
    expect(find(".cc-wall").dataset.layout).toBe("list");
    await act(async () => find(".cc-main-wall > .cc-task[data-tone=invite]").click());
    expect(find(".cc-brief h1").textContent).toContain("cover");
    await click("Back");
    expect(container.querySelectorAll(".cc-task")).toHaveLength(14);
    await click("Review one by one");
    expect(find(".cc-brief").textContent).toContain("1 of 14");
    await click("Back");
    await click("All to-dos");
    expect(find(".cc-grid").dataset.layout).toBe("list");
    await click("Card grid");
    expect(find(".cc-grid").dataset.layout).toBe("grid");
    await click(en.today);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep this draft");
    expect(mutations()).toEqual([]);
  });

  it("separates automatic replies, snoozes, ordinary answers, permission requests and verified work", async () => {
    const [cover, search] = local.sessions;
    local.sessions.push({ ...cover!, id: "gate", status: "approval" }, { ...search!, id: "later" });
    local.briefReviews = [{ id: "auto", title: "Automatic", updatedAtMs: 20, status: "queued", projectId: "store", sessionId: "search", questionId: "search-v5", model: "demo" }];
    local.attention = [{ sessionId: "later", questionId: "search-v5", untilMs: Date.now() + 60000 }];
    await render();
    expect(find(".cc-task[data-tone=queued]").textContent).toContain(en.briefReview.status.queued);
    expect(find(".cc-approval").dataset.tone).toBe("approval");
    expect(find(".cc-today h2").textContent).toContain(" · 2");
    expect(container.querySelector(".cc-output")).toBeNull();
    await click("Review one by one");
    expect(find(".cc-brief h1").textContent).toContain("cover");
    await click("Later");
    expect(container.textContent).toContain(en.batchEnd);
    await click(en.backPrevious);
    await click(en.all);
    expect(container.querySelectorAll(".cc-tile")).toHaveLength(4);
    for (const tone of ["queued", "snoozed", "invite", "approval"])
      expect(container.querySelector(`.cc-tile[data-tone=${tone}]`)).not.toBeNull();
    await change(".cc-filters select[aria-label=Filter]", "records");
    for (const tone of ["completed", "verified", "delivered", "saved"])
      expect(container.querySelector(`.cc-tile[data-tone=${tone}]`)).not.toBeNull();
    await change(".cc-filters select[aria-label=Filter]", "decision");
    expect(container.querySelectorAll(".cc-tile")).toHaveLength(0);
    await click(en.results);
    expect(find(".cc-output[data-tone=verified]").textContent).toContain(en.state.verified);
    expect(find(".cc-output[data-tone=delivered]").textContent).toContain(en.state.delivered);
    expect(mutations()).toEqual([]);
  });

  it("does not present an unsubstantiated delivery or an ended run as verified", async () => {
    local.entries[0]!.evidence = "";
    delete local.entries[1]!.buildId;
    local.entries.push({ ...local.entries[0]!, id: "extra", status: "future-status" as CouncilSnapshot["entries"][number]["status"] });
    await render();
    expect(container.querySelector(".cc-output")).toBeNull();
    await openRecords();
    expect(container.querySelectorAll(".cc-tile[data-tone=unknown]")).toHaveLength(2);
    expect(find(".cc-tile[data-tone=completed]").textContent).toContain(en.state.completed);
    expect(container.querySelector(".cc-tile[data-tone=verified]")).toBeNull();
    expect(container.querySelectorAll(".cc-tile .cc-state[data-tone=unknown]")).toHaveLength(3);
    await act(async () => find(".cc-tile[data-tone=unknown]").click());
    expect(find(".cc-detail .cc-state").textContent).toBe(en.state.unknown);
    expect(mutations()).toEqual([]);
  });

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

  it("guides the reader from one brief back to the list without calling an accepted reply completed work", async () => {
    await render();
    expect(find(".cc-task .cc-link").textContent).toBe("Review and reply");
    await act(async () => find(".cc-task").click());
    expect(find(".cc-answer").textContent).toContain(en.answerHint);
    expect(find(".cc-answer").textContent).toContain(en.unselected);
    expect(find(".cc-source").textContent).toBe(en.conversation);
    await act(async () => find(".cc-option").click());
    expect(mutations()).toEqual([]);
    await click("Send answer");
    expect(find(".cc-detail").textContent).toContain("Running");
    expect(find(".cc-detail").textContent).not.toContain("Unconfirmed");
    await click("Back to previous page");
    expect(find(".cc-task")).toBeDefined();
    expect(mutations()).toHaveLength(1);
  });

  it("binds the real multi-select IDs, context and supplement to one question and freezes the batch", async () => {
    local.sessions[0]!.question!.mode = "multi";
    local.sessions[0]!.question!.kind = "decision";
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
    expect(container.textContent).toContain("Accepted: 1 · Later: 1");
    expect(mutations()).toHaveLength(1);
  });

  it("retains a stale note without reusing the choice on a revised question", async () => {
    await render();
    await click("Invitations: 1");
    await act(async () => find(".cc-option").click());
    await change(note, "for old question only");
    local.sessions[0]!.question!.id = "revised";
    await click("Refresh");
    expect(button("Send answer").disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(note).value).toBe("for old question only");
    await click("Back");
    await click("Invitations: 1");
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
    await click(en.submit.delegate);
    expect(button(en.submit.delegate).disabled).toBe(true);
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("do this once");
    await click(en.submit.delegate);
    expect(mutations()).toHaveLength(1);
    await click("Receipts");
    expect(find(".cc-detail .cc-warn").textContent).toContain("Receipt not confirmed");
    expect(find(".cc-detail .cc-warn").closest("details")).toBeNull();
    expect(find<HTMLDetailsElement>(".cc-detail details").open).toBe(false);
    await tap(".cc-detail details summary");
    expect(find(".cc-detail details[open] .cc-digest").textContent).toBe([...latest.book!.pending.values()][0]!.requestId);
    expect(mutations()).toHaveLength(1);
  });

  it("reconciles by the original request id, clearing only the confirmed unchanged draft", async () => {
    send = async (snapshot, input) => ({ ...snapshot, receipt: { requestId: input.requestId, status: "unknown" } });
    await render();
    await change(text, "original");
    await click(en.submit.delegate);
    expect(button(en.submit.delegate).disabled).toBe(true);
    const first = mutations()[0]!.input;
    if (first.op !== "submit")
      throw new Error("Expected a submit request");
    local.receipts.push({ requestId: first.requestId, status: "accepted", runId: "r1", sessionId: "source" });
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await change(text, "second");
    await click(en.submit.delegate);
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
    await change(text, "Idea: a note, not work");
    await click("Save idea");
    await click(en.results);
    await act(async () => find(".cc-result-more").click());
    await tap(".cc-feedback > summary");
    await change("textarea[aria-label='Report a problem or suggest a change']", "Check paragraph 2");
    await click("Send feedback");
    expect(mutations()).toMatchObject([
      { input: { op: "saveEntry", kind: "idea", text: "Idea: a note, not work" } },
      { input: { op: "feedback", sourceId: "report", buildId: "PDF r3", revision: 2, text: "Check paragraph 2" } },
    ]);
  });

  it("does not turn a snooze into an answer or hide another question version", async () => {
    await render();
    await click("Invitations: 1");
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

  it("finds snoozed questions in All and clears only the exact host/session/question without hiding approvals", async () => {
    const untilMs = Date.now() + 3600000;
    remote.sessions[1]!.status = "approval";
    remote.attention = [
      { sessionId: "cover", questionId: "cover-v2", untilMs, kind: "invitation" },
      { sessionId: "search", questionId: "search-v5", untilMs },
    ];
    await render();
    await change(host, peerKey(device));
    expect(container.querySelectorAll(".cc-task")).toHaveLength(0);
    expect(container.querySelectorAll(".cc-approval")).toHaveLength(1);
    await click("Deferred, still unanswered: 1");
    await change(".cc-filters select[aria-label='Filter']", "snoozed");
    expect(container.querySelectorAll(".cc-tile")).toHaveLength(1);
    await act(async () => find(".cc-tile").click());
    await click("Return to Today");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "snooze", scopeId: remote.scopeId, sessionId: "cover", questionId: "cover-v2", untilMs: 0 } }]);
    remote.attention = [{ sessionId: "search", questionId: "cover-v2", untilMs }, { sessionId: "cover", questionId: "cover-v2", untilMs: 0 }];
    await click("Refresh");
    await click("Back");
    await click(en.today);
    expect(container.querySelectorAll(".cc-task")).toHaveLength(1);
    expect(container.textContent).toContain("Invitations: 1");
  });

  it("snoozes exactly one hour, keeps the batch finite and counts saved snoozes separately from skips", async () => {
    await render();
    await click("Review one by one");
    const start = Date.now();
    local.sessions.push({ ...local.sessions[0]!, id: "new-session", title: "New question" });
    await click("Snooze for an hour");
    const input = mutations()[0]!.input;
    if (input.op !== "snooze")
      throw new Error("Expected a snooze");
    expect(input.untilMs).toBeGreaterThanOrEqual(start + 3600000);
    expect(input.untilMs).toBeLessThanOrEqual(Date.now() + 3600000);
    await click("Later");
    expect(container.textContent).toContain(en.batchEnd);
    expect(container.textContent).toContain(en.reviewLater);
    expect(container.textContent).toContain("Deferred, still unanswered: 1");
    expect(container.textContent).toContain("Later: 1");
    expect(mutations()).toHaveLength(1);
  });

  it("only sends a draft to suggest on request, allows explicit model use and rejects stale references", async () => {
    remote.suggestion = { projectId: "issue", reason: "reference", alternatives: [], model: "studio/editor" };
    await render();
    await change(host, peerKey(device));
    await openAdvanced();
    await change(text, "Draft only");
    await change("select[aria-label='Add a reference']", "lake");
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(requests.some(r => r.input.op === "suggest")).toBe(false);
    await click("Suggest routing");
    expect(requests.filter(r => r.input.op === "suggest")).toEqual([{ target: "remote", input: { op: "suggest", scopeId: remote.scopeId, text: "Draft only", phase: "implement", intent: "delegate", references: [{ id: "lake", title: "Lakeside walk · Spring edition" }] } }]);
    const model = `select[aria-label="${en.model}"]`;
    expect(find<HTMLSelectElement>(model).value).toBe("");
    await click("Use studio/editor");
    await click("Copy draft to Remote-only project");
    expect(find<HTMLSelectElement>(model).value).toBe("studio/editor");
    expect(find<HTMLTextAreaElement>(text).value).toBe("Draft only");
    expect(button(en.submit.delegate).disabled).toBe(false);
    remote.entries[1]!.revision++;
    await click("Refresh");
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(button("Suggest routing").disabled).toBe(true);
    expect(mutations()).toHaveLength(0);
  });

  it("does not apply a late suggestion to the changed draft or silently substitute a new session", async () => {
    await render();
    await openAdvanced();
    await change(text, "early");
    let finish!: (view: CouncilSnapshot) => void;
    inspect = () => new Promise((resolve) => {
      finish = resolve;
    });
    await click("Suggest routing");
    await change(text, "later");
    await act(async () => finish({ ...local, suggestion: { projectId: "issue", reason: "name", alternatives: [] } }));
    expect(container.textContent).not.toContain("Copy draft");
    inspect = async view => ({ ...view, suggestion: { projectId: "issue", sessionId: "missing", reason: "reference", alternatives: [] } });
    await click("Suggest routing");
    expect(container.textContent).not.toContain("Copy draft");
    expect(find<HTMLTextAreaElement>(text).value).toBe("later");
    expect(mutations()).toHaveLength(0);
  });

  it("suggests without dispatching and submits only confirmed cross-project reference labels", async () => {
    local.suggestion = { projectId: "issue", alternatives: [], reason: "name" };
    await render();
    await openAdvanced();
    await change(text, "Review for Summit editorial");
    await click("Suggest routing");
    expect(mutations()).toEqual([]);
    await click("Copy draft to Summit editorial");
    await change("select[aria-label='Add a reference']", "report");
    expect(button(en.submit.delegate).disabled).toBe(true);
    await click(en.advancedOptions);
    expect(find(".cc-footnote").textContent).toContain(en.checkSharing);
    expect(find(".cc-footnote").textContent).toContain(local.projects[1]!.name);
    expect(button(en.submit.delegate).disabled).toBe(true);
    await openAdvanced();
    await act(async () => find(".cc-routing input[type=checkbox]").click());
    await click(en.advancedOptions);
    expect(find(".cc-footnote").textContent).toContain(en.sharing);
    expect(mutations()).toEqual([]);
    await click(en.submit.delegate);
    const input = mutations()[0]!.input;
    expect(input).toMatchObject({ op: "submit", projectId: "issue", crossProject: true });
    expect(input.op === "submit" && input.references).toEqual([{ id: "report", title: "Quarterly business report" }]);
  });

  it("shows the final summary instead of a file list for legacy project outputs", async () => {
    const entry = local.entries[0]!;
    Object.assign(entry, { projectId: "issue", sessionId: "cover", status: "delivered", buildId: "r1", evidence: "Checked", title: "Legacy report", text: "Final summary", artifacts: [] });
    await render();
    await click("Projects");
    await openProject();
    const output = Array.from(container.querySelectorAll<HTMLButtonElement>(".cc-detail .cc-item")).find(row => row.textContent?.includes("Legacy report"));
    await act(async () => output!.click());
    const detail = find(".cc-detail");
    expect(detail.textContent).toContain("Final summary");
    expect(detail.textContent).not.toContain(en.files);
    expect(detail.textContent).not.toContain(en.steer.timeline);
  });

  it("keeps memory, participation and paging out of project detail", async () => {
    local.phasePreferences = [{ projectId: "issue", phase: "review", participation: "lead", revision: 3 }];
    await render();
    await click("Projects");
    await openProject();
    const detail = find(".cc-detail");
    expect(detail.querySelector(".cc-participation, .cc-stream-manager, .cc-history-pages, .cc-memory")).toBeNull();
    expect(detail.textContent).not.toContain(en.participate);
    expect(detail.textContent).not.toContain(en.phasePrefs);
    expect(detail.textContent).not.toContain(en.memory);
  });

  it("loads the selected project scope without exposing host-local memory or participation controls", async () => {
    remote.phasePreferences = [{ projectId: "issue", revision: 4, phase: "plan", participation: "lead" }];
    remote.memories[0]!.access = "localOnly";
    await render();
    await change(host, peerKey(device));
    await click("Projects");
    await openProject(remote.projects[0]);
    expect(requests.some(({ target, input }) => target === "remote" && input.op === "snapshot" && input.projectId === "issue")).toBe(true);
    expect(container.textContent).not.toContain("Keep white space on inside pages");
    expect(find(".cc-detail").textContent).not.toContain(en.memory);
    expect(container.querySelector(".cc-participation, .cc-stream-manager, .cc-history-pages")).toBeNull();
  });

  it("offers only registered workspaces on the selected host, not arbitrary session directories", async () => {
    await render();
    await openAdvanced();
    const selector = `select[aria-label="${en.workspace}"]`;
    expect([...find<HTMLSelectElement>(selector).options].map(option => option.value)).toEqual(["", "local-workspace"]);
    await change(host, peerKey(device));
    await openAdvanced();
    expect([...find<HTMLSelectElement>(selector).options].map(option => option.value)).toEqual(["", "remote-workspace"]);
    await change(selector, "remote-workspace");
    await change(text, "work in this folder");
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", cwd: "remote-workspace", scopeId: remote.scopeId } }]);
  });

  it("never restores cross-project consent on returning to a target or after adding a reference", async () => {
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    const add = "select[aria-label='Add a reference']";
    await change(text, "compare");
    await change(add, "report");
    await act(async () => find(".cc-routing input").click());
    expect(button(en.submit.delegate).disabled).toBe(false);
    await composeIn(local.projects[1]!);
    await composeIn(local.projects[0]!);
    await openAdvanced();
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(text).value).toBe("compare");
    await act(async () => find(".cc-routing input").click());
    await change(add, "lake");
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(requests.some(r => r.input.op === "suggest")).toBe(false);
    await act(async () => find(".cc-routing input").click());
    await click(en.submit.delegate);
    const input = mutations()[0]!.input;
    expect(input.op === "submit" && input.references).toEqual([{ id: "report", title: "Quarterly business report" }, { id: "lake", title: "Lakeside walk · Spring edition" }]);
  });

  it("keeps work drafts isolated across project selections", async () => {
    await render();
    await composeIn(local.projects[0]!);
    await change(text, "for editorial");
    await composeIn(local.projects[1]!);
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await composeIn(local.projects[0]!);
    expect(find<HTMLTextAreaElement>(text).value).toBe("for editorial");
    expect(mutations()).toEqual([]);
  });

  it("locks legacy binding cleanup until the matching expiry rejection arrives", async () => {
    local.duties[0]!.state = "paused";
    send = async snapshot => ({ ...snapshot, receipt: { requestId: "other", status: "rejected", detail: "COUNCIL_EXPIRED" } });
    await render();
    await click("Projects");
    await openProject(local.projects.find(project => project.id === "store"));
    await act(async () => [...container.querySelectorAll("summary")].find(item => item.textContent === en.legacyBindings)!.click());
    const unlink = en.unlink.replace("{{title}}", local.duties[0]!.title);
    await click(unlink);
    await click(`Confirm: ${unlink}`);
    expect(button(unlink).disabled).toBe(true);
    const { input } = mutations()[0]!;
    if (input.op !== "controlDuty")
      throw new Error("Expected a legacy binding control");
    local.receipts.push({ requestId: input.requestId, status: "rejected", detail: "COUNCIL_EXPIRED" });
    await click("Refresh");
    expect(button(unlink).disabled).toBe(false);
    await click("Receipts");
    expect(find(".cc-detail").textContent).toContain(en.expiredRequest);
    expect(mutations()).toHaveLength(1);
  });

  it("requires explicit legacy unlink confirmation, and uses real revisions for policy and participation", async () => {
    await render();
    await click("Projects");
    await openProject(local.projects.find(project => project.id === "store"));
    await act(async () => [...container.querySelectorAll("summary")].find(item => item.textContent === en.legacyBindings)!.click());
    const unlink = en.unlink.replace("{{title}}", local.duties[0]!.title);
    await click(unlink);
    expect(mutations()).toEqual([]);
    await click(`Confirm: ${unlink}`);
    await click("Projects");
    await openProject(local.projects.find(project => project.id === "issue"));
    await render(device, true, true);
    await act(async () => find(".cc-settings-advanced > summary").click());
    await click("Freeze policy");
    await click("Confirm: Freeze policy");
    expect(mutations()).toMatchObject([
      { input: { op: "controlDuty", action: "end", id: "duty-0", revision: 2 } },
      { input: { op: "savePolicy", policy: { frozen: true, revision: 1 } } },
    ]);
  });
});

function escape(composing = false) {
  return act(async () => {
    find(".cc-page").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, isComposing: composing }));
  });
}

describe("results and secondary activity", () => {
  it("keeps the result and source visible, and preserves a collapsed feedback draft through refresh without sending", async () => {
    await render();
    await change(host, peerKey(device));
    await click(en.results);
    await tap(".cc-result-more");
    const result = remote.entries[0]!;
    expect(find(".cc-back").textContent).toContain(device.name);
    expect(find(".cc-organize .cc-row").textContent).toContain(remote.projects[1]!.name);
    expect(find(".cc-fact").closest("details")).toBe(find(".cc-organize"));
    expect(find<HTMLDetailsElement>(".cc-result-files").open).toBe(false);
    expect(button("Preview delivered version: PDF r3").closest("details")).toBe(find(".cc-result-files"));
    expect(find(".cc-footnote").textContent!.split(remote.projects[1]!.name)).toHaveLength(2);
    expect(find(".cc-fact").textContent).toContain(result.evidence);
    expect(find(".cc-detail .cc-source").closest("details")).toBeNull();
    expect(find<HTMLDetailsElement>(".cc-organize").open).toBe(false);
    expect(find<HTMLDetailsElement>(".cc-feedback").open).toBe(false);
    await tap(".cc-feedback > summary");
    await change(".cc-feedback[open] textarea", "Keep this version");
    await tap(".cc-feedback > summary");
    await click(en.refresh);
    expect(find(".cc-feedback:not([open]) summary").textContent).toContain(en.settingsUnsaved);
    await tap(".cc-organize > summary");
    expect(find(".cc-organize[open] .cc-digest").textContent).toContain(result.runId);
    await tap(".cc-feedback > summary");
    expect(find<HTMLTextAreaElement>(".cc-feedback[open] textarea").value).toBe("Keep this version");
    expect(mutations()).toEqual([]);
  });

  it("keeps read deliveries out of to-dos and in Results, with source, evidence, search and optional feedback on the selected host", async () => {
    const report = remote.entries[0]!;
    report.seen = true;
    remote.sessions[1]!.title = "Quarterly review";
    remote.entries[1]!.updatedAtMs -= 100;
    remote.entries.push(
      { ...report, id: "hidden", title: "Hidden", folded: true },
      { ...report, id: "failed", title: "Failed run", status: "failed" },
      { ...report, id: "old", title: "Old report" },
      { ...report, id: "retry", title: "Rework", status: "rework", sourceId: "old" },
    );
    await render();
    await change(host, peerKey(device));
    expect([...container.querySelectorAll("nav [data-tip]")].map(el => el.textContent)).toEqual([en.briefs, en.projects, en.results, en.orbit.tab]);
    expect(find(".cc-main-wall").textContent).not.toContain(report.title);
    await tap("[data-tip=results]");
    expect(find("nav [aria-current]").textContent).toBe(en.results);
    expect(container.querySelectorAll(".cc-output")).toHaveLength(2);
    expect(container.querySelector(".cc-task, .cc-tile, .cc-active-work")).toBeNull();
    for (const text of [report.buildId, report.evidence, remote.projects[1]!.name, "Quarterly review"])
      expect(find(".cc-output").textContent).toContain(text);
    const input = ".cc-outcomes input";
    await change(input, "Old report");
    expect(find(".cc-outcomes").textContent).toContain(en.empty);
    await change(input, " pdf R3 ");
    expect(container.querySelectorAll(".cc-output")).toHaveLength(1);
    await tap(".cc-result-more");
    expect(find(".cc-detail").textContent).toContain(en.feedback);
    expect(find(".cc-detail").textContent).toContain(en.openBound.replace("{{title}}", "PDF r3"));
    await tap(".cc-source");
    expect(openRemote).toHaveBeenCalledWith(device.desktopId, "search");
    await click(en.back);
    expect(find<HTMLInputElement>(input).value).toBe(" pdf R3 ");
    expect(mutations()).toEqual([]);
  });

  it("offers an unregistered preview without calling it delivered, fetching on browse, or pushing the process log", async () => {
    const original = local.entries[0]!;
    local.workControl = true;
    local.entries = [{
      ...original,
      status: "accepted",
      buildId: undefined,
      evidence: undefined,
      artifacts: [first],
      artifactId: undefined,
      artifactDigest: undefined,
      control: { version: 1, mode: "delegate", paused: false, phase: "plan", readOnly: false, active: false, events: [] },
    }];
    inspect = async view => ({ ...view, preview: proof(view) });
    await render();
    await click(en.results);
    expect(container.querySelector(".cc-output")).toBeNull();
    expect(find(".cc-available").textContent).toContain(first.title);
    expect(requests.filter(r => r.input.op === "preview")).toEqual([]);
    await tap(".cc-available .cc-item");
    await vi.waitFor(() => expect(find(".cc-arev-main pre").textContent).toBe(literal));
    expect(find(".cc-scroll + .cc-footer textarea")).toBeDefined();
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    await tap(".cc-result-toggle");
    expect(find<HTMLDetailsElement>(".cc-work-detail details").open).toBe(false);
    await tap(".cc-result-files > summary");
    await click("Preview: Revision A");
    await waitForPreview();
    expect(find(".cc-previews pre").textContent).toBe(literal);
    expect(mutations()).toEqual([]);
  });

  it("labels attached reply excerpts inline without a misleading empty state", async () => {
    const work = local.entries[0]!;
    work.status = "accepted";
    delete work.artifacts;
    const reply = { ...work, id: "excerpt", sourceId: work.id, status: "saved", kind: "result", seen: true, title: "Final summary", text: "A useful excerpt" } as const;
    local.entries = [work, reply, { ...reply, id: "moved", runId: "other" }];
    await render();
    await click(en.results);
    expect(find(".cc-outcomes h2").textContent).toBe(en.results);
    expect(find(".cc-outcomes").textContent).not.toContain(en.noOutputs);
    expect(find(".cc-replies").textContent).toContain(en.resultReply);
    expect(container.querySelectorAll(".cc-replies .cc-item")).toHaveLength(1);
    expect(find(".cc-replies button").textContent).toContain(reply.text);
    await tap(".cc-replies button");
    expect(find(".cc-detail").textContent).toContain(en.excerpt);
    await click(en.back);
    work.status = "delivered";
    await click(en.refresh);
    expect(container.querySelector(".cc-replies")).toBeNull();
    expect(find(".cc-output").textContent).toContain(work.title);
    expect(mutations()).toEqual([]);
  });

  it("does not prompt for superseded failures or give an all-clear for a waiting conversation without a valid brief", async () => {
    const old = local.entries[0]!;
    old.status = "failed";
    local.entries.push({ ...old, id: "replacement", runId: "next", sourceId: old.id, status: "accepted" });
    local.sessions = [];
    local.duties = [];
    await render();
    expect(find(".cc-summary").textContent).toContain(en.quietHint);
    local.sessions.push({ id: "waiting", status: "waiting", title: "Missing question", cwd: "", updatedAtMs: 100 });
    await click(en.refresh);
    expect(container.textContent).not.toContain(en.quietHint);
    expect(find(".cc-summary").textContent).toBe("");
    await tap("nav [data-tip=activity]");
    await tap(".cc-orbit-core button");
    expect(find("h2.cc-heading + .cc-group").textContent).toContain("Missing question");
  });

  it("counts only running sessions, keeps failures reachable and returns to the same draft, scroll and focus", async () => {
    local.entries = [];
    local.duties = [];
    local.sessions = [{ ...local.sessions[2]!, status: "failed" }];
    await render();
    const row = find("nav [data-tip=activity]");
    expect(row.textContent).toBe(en.orbit.tab);
    expect(container.textContent).not.toContain(en.quietHint);
    expect(find(".cc-summary").textContent).toBe("");
    await tap("nav [data-tip=activity]");
    await tap(".cc-orbit-core button");
    expect(find("h2.cc-heading + .cc-group").textContent).toContain(en.state.failed);
    await escape();
    const running = { ...local.sessions[0]!, id: "run", status: "running" } as const;
    local.sessions.push(running, { ...running, id: "" }, { ...running, id: "ask", status: "approval" });
    await click(en.refresh);
    expect(row.textContent).toBe(`${en.orbit.tab}1`);
    await change(text, "Draft only");
    await tap("nav [data-tip=activity]");
    expect(find(".cc-orbit-core b").textContent).toBe("1");
    find(".cc-scroll").scrollTop = 52;
    const opener = find(".cc-orbit-core button");
    opener.focus();
    await tap(".cc-orbit-core button");
    await click(en.back);
    expect(document.activeElement).toBe(opener);
    expect(find(".cc-scroll").scrollTop).toBe(52);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Draft only");
    for (const status of [{ partial: true }, { partial: false, agentAvailable: false }]) {
      local.sessions = [];
      Object.assign(local, status);
      await click(en.refresh);
      expect(row.title).toBe(en.activityUnknown);
      expect(find(".cc-orbit-core").textContent).toContain(en.activityUnknown);
      await click(en.briefs);
      expect(container.textContent).not.toContain(en.quietHint);
      await tap("nav [data-tip=activity]");
    }
    await escape();
    expect(mutations()).toEqual([]);
  });
});

describe("guided entry and reading a brief", () => {
  it("walks the real controls and lets a reader skip or replay without touching a draft", async () => {
    localStorage.removeItem(councilTourKey);
    await render();
    const tour = councilTour(false);
    for (const [i, step] of tour.entries()) {
      const page = find(`.cc-tour[data-step=${step.key}]`);
      expect(document.activeElement).toBe(page.querySelector("h3"));
      expect(container.querySelector(".cc-page > [inert] .cc-compose textarea")).not.toBeNull();
      expect(container.querySelectorAll(".cc-tour-tip")).toHaveLength(1);
      expect(container.querySelectorAll("nav [data-tip]")).toHaveLength(4);
      for (const copy of [step.title, step.body])
        expect(page.textContent).toContain(copy);
      if (i === 1) {
        await click("Back");
        expect(find(".cc-tour").dataset.step).toBe("start");
        await click("Next");
      }
      await click(i === tour.length - 1 ? "Done" : "Next");
    }
    expect(localStorage.getItem(councilTourKey)).toBe("1");
    expect(document.activeElement).toBe(button("Council guide"));
    await change(text, "leave this here");
    await click("Council guide");
    await click("Skip");
    expect(find<HTMLTextAreaElement>(text).value).toBe("leave this here");
    await change(host, peerKey(device));
    expect(container.querySelector(".cc-tour")).toBeNull();
    await click("Council guide");
    await escape(true);
    expect(find(".cc-tour").dataset.step).toBe("start");
    await escape();
    expect(container.querySelector(".cc-tour")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it("anchors to the visible question and falls back to the To-dos tab on a short or scrolled pane", async () => {
    localStorage.removeItem(councilTourKey);
    let resize!: () => void;
    const disconnect = vi.fn();
    vi.stubGlobal("ResizeObserver", class {
      constructor(measure: () => void) { resize = measure; }
      observe() {}
      disconnect = disconnect;
    });
    await render();
    const layer = find(".cc-tour");
    const card = find(".cc-tour-tip");
    const ring = find(".cc-tour-ring");
    const rect = (selector: string, left: number, top: number, width: number, height: number) => {
      vi.spyOn(find(selector), "getBoundingClientRect").mockReturnValue(new DOMRect(left, top, width, height));
    };
    Object.defineProperty(layer, "clientHeight", { value: 820 });
    Object.defineProperty(card, "offsetWidth", { value: 350 });
    rect(".cc-tour", 200, 40, 960, 820);
    rect(".cc-task", 280, 275, 460, 165);
    rect(".cc-scroll", 200, 140, 960, 540);
    rect("[data-tip=today]", 376, 40, 74, 55);
    rect(".cc-compose", 280, 700, 800, 55);
    const key = (target: HTMLElement, value: string, shiftKey = false, isComposing = false) => act(async () => {
      target.dispatchEvent(new KeyboardEvent("keydown", { key: value, shiftKey, isComposing, bubbles: true, cancelable: true }));
    });
    await key(find(".cc-tour h3"), "Tab", true);
    expect(document.activeElement).toBe(button("Next"));
    await key(button("Next"), "Tab");
    expect(document.activeElement).toBe(button("Skip"));
    await key(button("Skip"), "Tab", true);
    expect(document.activeElement).toBe(button("Next"));
    await key(button("Skip"), "Tab");
    await key(layer, "ArrowRight", false, true);
    expect(layer.dataset.step).toBe("start");
    await key(layer, "ArrowRight");
    expect(card.dataset.side).toBe("above");
    expect(ring.style.left).toBe("75px");
    expect(card.style.left).toBe("305px");
    await key(layer, "ArrowRight");
    expect(ring.style.top).toBe("230px");
    rect(".cc-task", 280, 82, 460, 165);
    resize();
    expect(ring.style.left).toBe("171px");
    expect(card.dataset.side).toBe("below");
    await key(layer, "ArrowLeft");
    expect(layer.dataset.step).toBe("compose");
    await click("Skip");
    expect(disconnect).toHaveBeenCalled();
    expect(mutations()).toEqual([]);
  });

  it("keeps the tour usable with no questions and no project", async () => {
    local.sessions = [];
    local.projects = [];
    await render();
    await click("Council guide");
    await click("Next");
    await click("Next");
    expect(find(".cc-tour").dataset.step).toBe("brief");
    expect(find("[data-tip=today]").textContent).toBe("To-dos");
    await escape();
    expect(container.querySelector("[inert]")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it("can dismiss a guide even when its preference cannot be stored", async () => {
    const get = Storage.prototype.getItem;
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(function (this: Storage, key) {
      if (key === councilTourKey)
        throw new Error("no preferences");
      return get.call(this, key);
    });
    await render();
    vi.spyOn(Storage.prototype, "setItem").mockImplementationOnce(() => {
      throw new Error("full");
    });
    await click("Skip");
    expect(container.querySelector(".cc-tour")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it("shows only same-run context and holds batch, note, focus and scroll across a remote detour", async () => {
    remote.sessions[0]!.question!.kind = "decision";
    remote.sessions[1]!.runId = "search-run";
    remote.sessions[1]!.question!.background = literal;
    remote.entries.push({ ...remote.entries[0]!, id: "req", runId: "search-run", text: "Keep search fast", accept: "200 MiB maximum" });
    await render();
    await change(host, peerKey(device));
    await click("Review one by one");
    await click("Later");
    const reader = find(".cc-brief");
    expect(reader.textContent).toContain("2 of 2");
    expect(reader.textContent).toContain(literal);
    expect(reader.querySelector("img")).toBeNull();
    expect(reader.textContent).toContain("Keep search fast");
    expect(reader.textContent).toContain("200 MiB maximum");
    expect(reader.textContent).not.toContain(remote.entries[0]!.text);
    await tap(".cc-option");
    await change(note, "offline matters");
    const scroll = reader.parentElement!;
    scroll.scrollTop = 178;
    const source = button("Open conversation");
    await click("Open conversation");
    expect(openRemote).toHaveBeenCalledWith("remote", "search");
    expect(openLocal).not.toHaveBeenCalled();
    await render(device, true, false, true);
    expect(reader.closest("[hidden]")).not.toBeNull();
    scroll.scrollTop = 0;
    await render();
    expect(document.activeElement).toBe(source);
    expect(scroll.scrollTop).toBe(178);
    expect(find(".cc-brief")).toBe(reader);
    expect(find<HTMLTextAreaElement>(note).value).toBe("offline matters");
    expect(find(".cc-option").getAttribute("aria-pressed")).toBe("true");
    expect(mutations()).toEqual([]);
    await click("Send answer");
    expect(mutations()).toMatchObject([{ target: "remote", input: { sessionId: "search", questionId: "search-v5", text: "offline matters", selectedIds: ["keep"] } }]);
  });

  it("retains the local estimate and filter, but cannot answer a question superseded while reading", async () => {
    await render();
    await click("All to-dos");
    await change(".cc-filters input", "cover");
    const tile = find(".cc-tile");
    tile.focus();
    await tap(".cc-tile");
    await click("600");
    await tap(".cc-option");
    await change(note, "first proof");
    await click("Open conversation");
    expect(openLocal).toHaveBeenCalledWith(expect.objectContaining({ agentSessionId: "cover" }));
    await render(device, true, false, true);
    await render();
    expect(button("600").getAttribute("aria-pressed")).toBe("true");
    await click("Open conversation");
    await render(device, true, false, true);
    local.sessions[0]!.status = "running";
    await render();
    expect(find(".cc-brief [role=alert]").textContent).toContain("changed or closed");
    expect(button("Send answer").disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(note).value).toBe("first proof");
    expect(mutations()).toEqual([]);
    await escape();
    expect(find<HTMLInputElement>(".cc-filters input").value).toBe("cover");
  });

  it("ignores late mirror lookup after leaving the question and rejects duplicate sessions", async () => {
    await render();
    await click("Invitations: 1");
    let resolve!: (rows: unknown[]) => void;
    ipc.mockImplementationOnce(() => new Promise((done) => {
      resolve = done;
    }));
    await click("Open conversation");
    await click("Later");
    await act(async () => resolve([{ id: "late", agentSessionId: "cover", status: "active" }]));
    expect(openLocal).not.toHaveBeenCalled();
    await click("Back");
    await click("Invitations: 1");
    local.sessions.push({ ...local.sessions[0]!, status: "idle" });
    await click("Refresh");
    expect(button("Open conversation").disabled).toBe(true);
    expect(find(".cc-option").disabled).toBe(true);
  });

  it("keeps optional work behind decisions, and shows snoozed work without calling the inbox empty", async () => {
    await render();
    expect(find(".cc-today").querySelector("h1")).toBeNull();
    expect(find(".cc-today small").textContent).toBeTruthy();
    expect(find(".cc-summary").textContent).toContain("Decisions: 1");
    expect(find(".cc-today").querySelector(".cc-landscape")).toBeNull();
    expect(find(".cc-task").textContent).toContain("Keep offline search");
    local.attention = local.sessions.map(s => ({ sessionId: s.id, questionId: s.question!.id, untilMs: Date.now() + 90_000 }));
    await click("Refresh");
    expect(find(".cc-summary").textContent).toContain("Deferred, still unanswered: 2");
    expect(button("Deferred, still unanswered: 2").disabled).toBe(false);
    expect(mutations()).toEqual([]);
  });

  it("orders real deadlines first and never suggests snoozing past one", async () => {
    local.attention = [{ sessionId: "search", questionId: "search-v5", untilMs: 0, dueMs: Date.now() + 900000 }];
    await render();
    expect(find(".cc-task").textContent).toContain("Decide by");
    await click("Review one by one");
    expect(find(".cc-brief").textContent).toContain("Decide by");
    expect(button("Snooze for an hour").disabled).toBe(true);
    await click("Later");
    expect(find(".cc-brief").textContent).toContain("spring issue");
    expect(mutations()).toEqual([]);
  });

  it("does not present partial data as a quiet or successfully synced inbox", async () => {
    remote.partial = true;
    remote.entries = remote.sessions = remote.duties = [];
    await render();
    await change(host, peerKey(device));
    expect(find(".cc-status").textContent).toContain("Some conversations");
    expect(find(".cc-status").textContent).not.toContain("Synced ·");
    expect(find(".cc-today").textContent).not.toContain(en.quietHint);
    remote.partial = false;
    await click("Refresh");
    expect(find(".cc-today").textContent).toContain(en.quietHint);
  });
});

describe("work settings", () => {
  const mode = ".cc-models select[aria-label='How to choose a model']";
  const coordinator = ".cc-coordinator select[aria-label='Coordinator model']";
  const advanced = ".cc-settings-advanced > summary";
  const phase = (name: string) => `.cc-roles select[aria-label='${name}']`;

  it("asks before enabling filing on a legacy Decider host that cannot resume with local rules", async () => {
    remote.autoOrganize = false;
    delete remote.organizeLocalOnly;
    remote.decider = { enabled: true, revision: 3 };
    await render(device, true, true);
    await change(host, peerKey(device));
    await tap(advanced);
    await click(en.autoOrganize);
    expect(find(".cc-filing").textContent).toContain(en.filingConsent);
    expect(find(".cc-filing").textContent).toContain("Studio");
    expect(button(en.autoOrganize).disabled).toBe(true);
    await click(en.cancel);
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("false");
    expect(mutations()).toEqual([]);
    await click(en.autoOrganize);
    await click(`Confirm: ${en.filingAllow}`);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "setAutoOrganize", enabled: true, scopeId: remote.scopeId, requestId: expect.any(String) } }]);
  });

  it("keeps default filing local through visits, polling and Decider consent; optional model use requires a separate host-bound confirmation", async () => {
    remote.autoOrganize = true;
    remote.organizeLocalOnly = true;
    remote.decider = { enabled: false, revision: 2 };
    await render(device, true, true);
    await change(host, peerKey(device));
    expect(find<HTMLDetailsElement>(".cc-settings-advanced").open).toBe(false);
    expect(container.textContent).toContain(en.filingLocalStatus);
    await tap(advanced);
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("true");
    expect(find(".cc-filing").textContent).toContain(en.filingLocal);
    await click(en.decider.title);
    expect(find(".cc-decider").textContent).toContain(en.filingLocal);
    send = async (view, input) => {
      if (input.op === "setDecider")
        view.decider = { enabled: input.enabled, revision: input.revision + 1 };
      if (input.op === "setAutoOrganize" || input.op === "resumeLocalFiling") {
        view.autoOrganize = input.op === "resumeLocalFiling" || input.enabled;
        view.organizeLocalOnly = input.op === "resumeLocalFiling";
      }
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await click(en.decider.enable);
    await click(en.refresh);
    expect(find(".cc-filing").textContent).not.toContain(en.decider.history);
    await click(en.filingAllow);
    expect(find(".cc-filing").textContent).toContain("Studio");
    expect(find(".cc-filing").textContent).toContain(en.filingConsent);
    await click(en.cancel);
    await click(en.filingAllow);
    remote.decider.revision++;
    await click(en.refresh);
    expect(container.textContent).not.toContain(en.filingConsent);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "setDecider", enabled: true, revision: 2 } }]);
    await click(en.filingAllow);
    await click(`Confirm: ${en.filingAllow}`);
    expect(container.textContent).not.toContain(en.filingLocalStatus);
    expect(find(".cc-filing").textContent).toContain(en.decider.history);
    await click(en.autoOrganize);
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("false");
    await click(en.autoOrganize);
    expect(find(".cc-filing").textContent).toContain(en.filingLocal);
    await click(en.filingAllow);
    expect(find(".cc-filing").textContent).toContain(en.filingConsent);
    await render({ ...device, control: "standby" }, true, true);
    expect(container.textContent).not.toContain(en.filingConsent);
    expect(button(en.autoOrganize).disabled).toBe(true);
    expect(mutations()[3]!.input).toMatchObject({ op: "resumeLocalFiling" });
    expect(mutations().slice(1, 3)).toEqual([true, false].map(enabled => ({ target: "remote", input: { op: "setAutoOrganize", scopeId: remote.scopeId, requestId: expect.any(String), enabled } })));
  });

  it("can stop default local filing without authorizing a model and does not re-enable it by accident", async () => {
    local.autoOrganize = true;
    local.organizeLocalOnly = true;
    await render(device, true, true);
    await tap(advanced);
    await click(en.autoOrganize);
    expect(mutations()).toMatchObject([{ input: { op: "setAutoOrganize", enabled: false } }]);
    local.autoOrganize = false;
    local.organizeLocalOnly = false;
    await click(en.refresh);
    await click(en.autoOrganize);
    expect(mutations()[1]!.input).toMatchObject({ op: "resumeLocalFiling" });
    expect(find(".cc-filing").textContent).not.toContain(en.filingConsent);
    local.autoOrganize = true;
    await click(en.refresh);
    await click(en.restoreLocal);
    expect(mutations()[2]!.input).toMatchObject({ op: "resumeLocalFiling" });
  });

  it("explains the measured method comparison without claiming automatic rollout", async () => {
    local.improvements = [{
      id: "experiment",
      projectId: local.projects[0]!.id,
      version: 3,
      phase: "implement",
      result: "inconclusive",
      revision: 2,
      state: "withdrawn",
      kind: "simplify",
      sampleCount: 4,
      problemCount: 1,
      candidate: { count: 2, verified: 1, problems: 0, costMicros: null },
      control: { count: 1, verified: 0, problems: 0, costMicros: 50000 },
    }];
    await render(device, true, true);
    await tap(advanced);
    expect(container.textContent).toContain("Inconclusive, no rollout");
    expect(container.textContent).toContain("Original: 1");
    expect(container.textContent).toContain("Cost incomplete");
  });

  it("shows optional results by model and phase, distinguishing unknown, partial and zero costs without ranking", async () => {
    await render(device, true, true);
    expect(container.querySelector(".cc-model-stats")).toBeNull();
    const base = { model: "studio/private", attempts: 9, verified: 2, rework: 1, failed: 3, knownCosts: 0, totalCostMicros: 0 };
    remote.modelStats = [{ ...base, phase: "plan" }, { ...base, phase: "review", knownCosts: 4, totalCostMicros: 1234567 }, { ...base, phase: "implement", knownCosts: 9 }];
    await change(host, peerKey(device));
    await tap(advanced);
    expect(find<HTMLDetailsElement>(".cc-model-stats").open).toBe(false);
    await tap(".cc-model-stats summary");
    expect(find(".cc-model-stats").textContent).toContain(en.modelStats.hint);
    const rows = [...container.querySelectorAll(".cc-stat")].map(row => row.textContent);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain("studio/private · Plan");
    expect(rows[0]).toContain("9 attempts · 2 verified · 1 rework · 3 failed");
    expect(rows[0]).toContain(en.modelStats.unknown);
    expect(rows[1]).toContain("studio/private · Review");
    expect(rows[1]).toContain("1.234567 credits for 4 priced attempts");
    expect(rows[2]).toContain("0 credits for 9 priced attempts");
    expect(find<HTMLSelectElement>(coordinator).textContent).not.toContain(base.model);
    await change(host, "");
    expect(container.textContent).not.toContain(base.model);
    expect(mutations()).toEqual([]);
  });

  it("opens global settings from the disabled entry and from a live brief without replacing its drafts", async () => {
    local.enabled = false;
    await render();
    await tap("[data-tip=settings]");
    await tap(".cc-heading .cc-primary");
    expect(openSettings).toHaveBeenCalledTimes(2);
    local.enabled = true;
    await click("Refresh");
    await change(text, "My next request");
    await click("Review one by one");
    await change(note, "A private answer");
    const question = find(".cc-brief h1");
    await click("Council settings");
    expect(openSettings).toHaveBeenCalledTimes(3);
    expect(container.querySelector(".cc-policy")).toBeNull();
    expect(find(".cc-brief h1")).toBe(question);
    expect(find<HTMLTextAreaElement>(note).value).toBe("A private answer");
    await click("Back");
    expect(find<HTMLTextAreaElement>(text).value).toBe("My next request");
    await render(device, true, true);
    expect(find<HTMLDetailsElement>(".cc-settings-advanced").open).toBe(false);
    expect(find(coordinator).closest("details")).toBeNull();
    expect(find(mode).closest("details")).toBe(find(".cc-settings-advanced"));
    await tap(advanced);
    expect(find(".cc-policy h2").textContent).toBe("Models and roles");
    expect(find<HTMLSelectElement>(mode).value).toBe("fixed");
    expect(button("Save policy").disabled).toBe(true);
    await change(coordinator, "studio/editor");
    expect(mutations()).toEqual([]);
    await click("Save policy");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "savePolicy", policy: { ...local.policy, coordinatorModel: "studio/editor" } } }]);
  });

  it("keeps unsaved choices through polling but never replays them over a new policy revision", async () => {
    delete local.improvements;
    await render(device, true, true);
    await tap(advanced);
    expect(find(".cc-policy").textContent).not.toContain(en.improve.title);
    await change(phase("Plan"), "studio/editor");
    await tap(advanced);
    expect(find(advanced).textContent).toContain(en.settingsUnsaved);
    expect(find(".cc-coordinator").textContent).toContain(en.coordinatorAuto);
    expect(find(".cc-save-policy").dataset.clean).toBe("false");
    await click("Refresh");
    expect(find<HTMLSelectElement>(phase("Plan")).value).toBe("studio/editor");
    local.policy = { ...local.policy, revision: 2, coordinatorModel: "studio/editor" };
    await click("Refresh");
    expect(find<HTMLSelectElement>(phase("Plan")).value).toBe("");
    expect(find<HTMLSelectElement>(coordinator).value).toBe("studio/editor");
    expect(find(advanced).textContent).not.toContain(en.settingsUnsaved);
    expect(find(".cc-save-policy").dataset.clean).toBe("true");
    expect(button("Save policy").disabled).toBe(true);
    expect(mutations()).toEqual([]);
  });

  it("routes each phase explicitly on the selected host, preserves profile order and respects read-only authority", async () => {
    remote.models = ["studio/editor", "studio/planner", "studio/checker"];
    remote.policy.profiles = [
      { model: "studio/planner", phases: ["review", "plan"], localOnly: true },
      { model: "studio/editor", phases: ["review"], localOnly: false },
    ];
    await render(device, true, true);
    await change(host, peerKey(device));
    await tap(advanced);
    expect(find<HTMLSelectElement>(phase("Review")).value).toBe("studio/planner");
    expect(find(`${phase("Review")} option:checked`).textContent).toContain("Local only");
    await tap(".cc-profiles summary");
    await tap(".cc-profiles .cc-panel > label:last-child input");
    expect(find<HTMLSelectElement>(phase("Review")).value).toBe("studio/planner");
    await click("Discard changes");
    await change(phase("Review"), "studio/checker");
    await change(phase("Implement"), "studio/editor");
    expect(find<HTMLSelectElement>(mode).value).toBe("auto");
    expect(find(".cc-models").textContent).toContain(en.modeHint.auto);
    expect(button("Freeze policy").disabled).toBe(true);
    await render({ ...device, control: "standby" }, true, true);
    expect(button("Save policy").disabled).toBe(true);
    expect(mutations()).toEqual([]);
    await render(device, true, true);
    await click("Save policy");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "savePolicy", scopeId: remote.scopeId, policy: {
      ...remote.policy,
      mode: "auto",
      profiles: [
        { model: "studio/planner", phases: ["plan"], localOnly: true },
        { model: "studio/checker", phases: ["review"], localOnly: false },
        { model: "studio/editor", phases: ["implement"], localOnly: false },
      ],
    } } }]);
    await change(host, "");
    await tap(advanced);
    expect(find<HTMLSelectElement>(phase("Review")).value).toBe("");
    await change(mode, "auto");
    expect(button("Save policy").disabled).toBe(true);
    await change(phase("Plan"), "studio/editor");
    expect(button("Save policy").disabled).toBe(false);
    await change(phase("Plan"), "");
    expect(button("Save policy").disabled).toBe(true);
    expect(find(".cc-save-policy [role=alert]").textContent).toBe(en.policyError);
    await render();
    await tap(".cc-brand");
    expect(find(text)).toBeDefined();
  });

  it("confirms a single scoped suggestion using the current revision, keeps undo available when frozen", async () => {
    await render(device, true, true);
    await change(host, peerKey(device));
    const proposal = remote.improvements![0]!;
    expect(find(".cc-change").textContent).toContain("Remote-only project");
    expect(find(".cc-change").textContent).toContain("8 recorded attempts");
    expect(find(".cc-change").textContent).toContain("3 ran into problems");
    expect(find(".cc-change").textContent).toContain("Models and permissions stay the same");
    expect(find<HTMLDetailsElement>(".cc-settings-advanced").open).toBe(false);
    await tap(advanced);
    expect(find<HTMLDetailsElement>(".cc-profiles").open).toBe(false);
    await click("Use suggestion");
    proposal.revision++;
    await click("Refresh");
    expect(button("Use suggestion").disabled).toBe(false);
    await click("Use suggestion");
    expect(mutations()).toEqual([]);
    await click("Confirm: Use suggestion");
    proposal.state = "active";
    proposal.revision++;
    remote.policy.frozen = true;
    await click("Refresh");
    expect(find(".cc-change").textContent).toContain("Paused");
    await click("Undo change");
    await click("Confirm: Undo change");
    expect(mutations()).toMatchObject(["adopt", "withdraw"].map((action, i) => ({ target: "remote", input: { scopeId: remote.scopeId, op: "improvement", action, revision: i + 2, id: proposal.id } })));
    proposal.state = "withdrawn";
    await click("Refresh");
    expect(container.querySelector(".cc-change")).toBeNull();
    expect(find(".cc-settings-advanced > .cc-stack > .cc-advanced summary").textContent).toContain("Revoked");
  });

  it("does not adopt in observation mode or from a paused project, but still permits advanced settings", async () => {
    local.policy.learning = "observe";
    local.trials = [{ id: "a", revision: 3, title: "Check evidence", projectId: "issue", evidence: "", status: "candidate" }];
    await render(device, true, true);
    await tap(advanced);
    expect(button("Use suggestion").disabled).toBe(true);
    await change(".cc-settings select[aria-label='How Council improves']", "managed");
    await tap(".cc-profiles summary");
    await change(coordinator, "studio/editor");
    await change(mode, "suggest");
    await tap(".cc-profiles .cc-panel input");
    await tap(".cc-profiles .cc-row input");
    await tap(".cc-profiles .cc-panel > label:last-child input");
    await click("Save policy");
    expect(mutations()[0]!.input).toMatchObject({ op: "savePolicy", policy: { learning: "managed", mode: "suggest", coordinatorModel: "studio/editor", profiles: [{ model: "studio/editor", phases: ["implement", "plan"], localOnly: false }] } });
    await tap(".cc-profiles .cc-panel input");
    await tap(".cc-trials summary");
    await click("Compare without applying");
    await click("Confirm: Compare without applying");
    expect(mutations()[1]!.input).toMatchObject({ op: "trialControl", id: "a", revision: 3, action: "shadow" });
    local.policy.learning = "managed";
    local.projects[0]!.paused = true;
    await click("Refresh");
    expect(button("Use suggestion").disabled).toBe(true);
  });
});

it("shows all project members, questions and results even with legacy labels, and keeps the draft on return", async () => {
  const project = local.projects[0]!;
  Object.assign(project, { workstreamRevision: 4, workstreams: [{ id: "layout", name: "Old label", sessionIds: ["cover", "search"] }] });
  project.sessionIds.push("other");
  local.sessions.push({ ...local.sessions[0]!, id: "other", title: "Unsorted", question: { ...local.sessions[0]!.question!, title: "Unsorted question" } });
  local.entries.push({ ...local.entries[1]!, id: "other-result", title: "Unsorted result", sessionId: "other" });
  await render();
  await click(en.projects);
  await openProject();
  const detail = find(".cc-detail");
  expect(detail.querySelector("[data-workstream]")).toBeNull();
  expect(detail.textContent).not.toContain("Old label");
  expect(detail.textContent).toContain("Unsorted question");
  expect(detail.textContent).toContain("Unsorted result");
  expect(detail.textContent).toContain(local.entries[1]!.title);
  const history = find(".cc-history");
  expect(history.textContent).not.toContain(local.sessions[1]!.title);
  for (const session of local.sessions.filter(item => project.sessionIds.includes(item.id)))
    expect(history.textContent).toContain(session.title);
  await change(text, "Keep this draft");
  find(".cc-scroll").scrollTop = 123;
  await tap(".cc-history button:last-child");
  expect(find(".cc-detail h1").textContent).toBe("Unsorted");
  await click(en.back);
  expect(find(".cc-scroll").scrollTop).toBe(123);
  expect(find<HTMLTextAreaElement>(text).value).toBe("Keep this draft");
  expect(mutations()).toEqual([]);
});

describe("projects, delivered work and care", () => {
  it("opens a project decision directly, edits its agreement, and keeps the conversation detail free of project assignment", async () => {
    await render();
    await click("Projects");
    await openProject();
    await tap(".cc-detail > .cc-item:nth-of-type(2)");
    expect(find(".cc-brief h1").textContent).toBe(local.sessions[0]!.question!.title);
    await click("Back");
    const edit = button(en.editProject);
    expect(edit.closest(".cc-row")?.querySelector("h1")?.textContent).toBe(local.projects[0]!.name);
    expect(edit.getAttribute("aria-expanded")).toBe("false");
    await click(en.editProject);
    expect(edit.getAttribute("aria-expanded")).toBe("true");
    await change(".cc-detail form textarea", "Autumn issue");
    await tap(".cc-detail form input");
    await click("Save");
    expect(mutations()[0]!.input).toMatchObject({ op: "saveProject", id: "issue", revision: 2, paused: true, name: "Autumn issue" });
    expect(edit.getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector(".cc-detail form")).toBeNull();
    expect(find(".cc-status").textContent).not.toContain(en.receipt.saved);
    await tap(".cc-detail > div > .cc-item:last-child");
    expect(find(".cc-detail > small").textContent).toContain(local.projects[0]!.name);
    expect(container.querySelector(".cc-assignment")).toBeNull();
    expect(mutations()).toHaveLength(1);
    await click(local.sessions[0]!.question!.title);
    expect(find(".cc-brief").textContent).toContain("printer sent two quotes");
  });

  it("keeps a rejected agreement draft open and discards it on cancel", async () => {
    await render();
    await click(en.projects);
    await openProject();
    await click(en.editProject);
    const name = ".cc-detail form textarea";
    await change(name, "Autumn issue");
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected" } });
    await click(en.save);
    expect(find<HTMLTextAreaElement>(name).value).toBe("Autumn issue");
    await click(en.cancel);
    expect(container.querySelector(name)).toBeNull();
    await click(en.editProject);
    expect(find<HTMLTextAreaElement>(name).value).toBe(local.projects[0]!.name);
    expect(mutations()).toHaveLength(1);
  });

  it("puts project deletion beside the title and removes a project with history when the host allows it", async () => {
    local.projects[0]!.detachable = true;
    await render();
    await click("Projects");
    await openProject();
    const remove = button("Remove project");
    expect(remove.disabled).toBe(false);
    expect(remove.closest(".cc-row")?.querySelector("h1")?.textContent).toBe(local.projects[0]!.name);
    await click("Remove project");
    await click("Confirm: Remove project");
    expect(mutations()).toMatchObject([{ input: { op: "removeFiledProject", projectId: "issue", revision: 2 } }]);
  });

  it("can detach a missing session and remove only an empty project after confirmation", async () => {
    local.projects[0]!.sessionIds = ["gone"];
    local.entries = [];
    await render();
    await click("Projects");
    await openProject();
    expect(find(".cc-detail h1").textContent).toBe(local.projects[0]!.name);
    expect(button("Remove project").disabled).toBe(true);
    await click("Unassign");
    await click("Confirm: Unassign");
    local.projects[0]!.sessionIds = [];
    await click("Refresh");
    await click("Remove project");
    await click("Confirm: Remove project");
    expect(mutations().map(r => r.input)).toMatchObject([{ op: "assign", projectId: null, previousProjectId: "issue", sessionId: "gone" }, { op: "removeProject", projectId: "issue", revision: 2 }]);
    await tap(".cc-unassigned summary");
    await tap(".cc-group .cc-item");
    expect(find(".cc-detail h1").textContent).toBe("Summit editorial");
  });

  it("drills through activity and receipts and marks just the selected result as read", async () => {
    await render();
    await openActivity();
    await tap("h2.cc-heading + .cc-panel .cc-item");
    expect(find(".cc-detail h1").textContent).toBe("Summit editorial");
    await click("Back");
    await tap(".cc-heading .cc-sub");
    expect(find<HTMLDetailsElement>(".cc-detail details").open).toBe(false);
    await tap(".cc-detail summary");
    expect(find(".cc-detail details[open]").textContent).toContain("receipt-1");
    await tap(".cc-detail .cc-item");
    await tap(".cc-organize > summary");
    await click("Mark as read");
    expect(mutations()[0]!.input).toMatchObject({ op: "mark", id: "report", revision: 2, seen: true });
    await click("Back");
    await tap(".cc-group:last-child .cc-item");
    expect(find(".cc-detail h1").textContent).toBe("Quarterly business report");
  });

  it("searches the stack and forgets only the requested version", async () => {
    local.entries[2]!.folded = true;
    local.entries[3]!.pinned = true;
    await render();
    await openRecords();
    await change(".cc-filters select", "issue");
    expect(find(".cc-tile").textContent).toContain("Pinned");
    await click("Stack · 1");
    await tap(".cc-drawer .cc-item");
    await tap(".cc-organize > summary");
    await click("Forget");
    await click("Confirm: Forget");
    expect(mutations()[0]!.input).toMatchObject({ op: "forgetEntry", id: "note-0", projectId: "issue", revision: 1 });
  });
});

describe("board shortcuts and refusal recovery", () => {
  it("keeps decisions, invitations, approvals and pinned notes in separate paths", async () => {
    const search = local.sessions[1]!;
    local.sessions.push({ ...search, id: "draft", status: "approval" }, { ...search, id: "new", question: { ...search.question!, id: "new", kind: "decision" } });
    local.entries[2]!.pinned = true;
    await render();
    await click("Decisions: 2");
    expect(find(".cc-brief").textContent).toContain("1 of 2");
    await click("Back");
    await click("Invitations: 1");
    expect(find(".cc-brief h1").textContent).toContain("cover");
    await click("Back");
    expect(container.querySelectorAll(".cc-task")).toHaveLength(3);
    expect(find(".cc-board").textContent).not.toContain(local.entries[2]!.title);
    await openRecords();
    await tap(".cc-tile");
    expect(find(".cc-detail h1").textContent).toBe(local.entries[2]!.title);
    await click("Back");
    expect(find(".cc-tile").textContent).toContain(local.entries[2]!.title);
    await tap(".cc-brand");
    await click(en.results);
    expect(find(".cc-results").children.length).toBe(2);
    await click(en.briefs);
    await click("Permissions: 1");
    expect(find("h2.cc-heading + .cc-group").textContent).toContain("Permission required");
    await escape();
    expect(mutations()).toEqual([]);
  });

  it("exposes a review excerpt beside the original work but not as a delivery or completion", async () => {
    const work = local.entries[0]!;
    work.status = "accepted";
    delete work.artifacts;
    local.entries.push({ ...work, kind: "result", status: "saved", id: "sample", sourceId: work.id, title: "Review sample" });
    await render();
    expect(find(".cc-board").textContent).not.toContain("Review sample");
    await click(en.results);
    await tap(".cc-replies .cc-result-more");
    expect(find(".cc-detail h1").textContent).toBe("Review sample");
    await tap(".cc-detail .cc-item");
    expect(find(".cc-detail h1").textContent).toBe(work.title);
    await tap(".cc-detail .cc-item");
    expect(find(".cc-detail h1").textContent).toBe("Review sample");
    local.entries.push({ ...work, id: "retry", runId: "r2", sourceId: work.id });
    await click("Refresh");
    await tap(".cc-brand");
    await openActivity();
    expect(find(".cc-group:last-child").children).toHaveLength(1);
  });

  it("reaches outputs, notes and individual conversation history from projects", async () => {
    await render();
    await click("Projects");
    await openProject();
    await tap(".cc-detail > .cc-item");
    expect(find(".cc-detail h1").textContent).toBe(local.entries[1]!.title);
    await click("Back");
    await tap(".cc-detail > div > .cc-item");
    expect(find(".cc-detail h1").textContent).toBe(local.entries[2]!.title);
    await click("Back");
    await tap(".cc-detail > div > .cc-item:last-child");
    await tap(".cc-detail > .cc-item");
    expect(find(".cc-detail h1").textContent).toBe(local.entries[1]!.title);
  });

  it("retains an unchanged answer on rejection and reports an ambiguous retry separately", async () => {
    await render();
    await tap(".cc-task");
    await tap(".cc-option");
    await change(note, "keep this text");
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected", detail: "COUNCIL_CONFLICT" } });
    await click("Send answer");
    expect(find(".cc-status").textContent).toContain("Changed or already handled");
    expect(find<HTMLTextAreaElement>(note).value).toBe("keep this text");
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "unknown" } });
    await click("Send answer");
    expect(container.textContent).toContain("Unconfirmed: 1");
    expect(container.textContent).toContain(en.checkDelivery);
    expect(mutations()).toHaveLength(2);
  });

  it("does not silently redirect a session or overwrite an existing destination draft after a suggestion", async () => {
    const session = local.sessions[0]!;
    session.status = "idle";
    delete session.question;
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(`select[aria-label="${en.sessionLabel}"]`, "cover");
    await change(text, "do not overwrite");
    await click(en.briefs);
    await openAdvanced();
    await change(text, "new text");
    await change("select[aria-label='Add a reference']", "lake");
    await click(`Remove: ${local.entries[1]!.title}`);
    await click("Suggest routing");
    expect(find(".cc-routing [role=alert]").textContent).toContain("Changed or already handled");
    inspect = async view => ({ ...view, suggestion: { projectId: "issue", sessionId: "cover", reason: "name", alternatives: [] } });
    await click("Suggest routing");
    await click("Copy draft to Summit editorial · Summit editorial");
    expect(find(".cc-routing [role=alert]").textContent).toContain("already has a draft");
    session.status = "approval";
    await click("Refresh");
    expect(find(".cc-routing").textContent).not.toContain("Copy draft");
    expect(mutations()).toEqual([]);
  });

  it("sends a chosen model, review phase and acceptance criteria on the keyboard shortcut only when ready", async () => {
    await render();
    const submit = () => act(async () => {
      find(text).dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, metaKey: true }));
    });
    await submit();
    expect(mutations()).toEqual([]);
    await openAdvanced();
    await change(`select[aria-label="${en.phase}"]`, "review");
    await change(`select[aria-label="${en.model}"]`, "studio/editor");
    await change(".cc-compose-options input", "four pages");
    await change(text, "proofread");
    await submit();
    expect(mutations()[0]!.input).toMatchObject({ op: "submit", text: "proofread", model: "studio/editor", phase: "review", accept: "four pages" });
  });

  it("shows a read failure without falling back and surfaces a refused takeover", async () => {
    await render();
    await tap(".cc-task");
    ipc.mockRejectedValueOnce(new Error("read failure"));
    await click("Open conversation");
    expect(find("[role=alert]").textContent).toContain("No matching local conversation");
    await render({ ...device, control: "standby" });
    await change(host, peerKey(device));
    takeover.mockRejectedValueOnce(new Error("unavailable"));
    await click("Take control");
    await click("Confirm: Take control");
    expect(find("[role=alert]").textContent).toContain("Could not sync");
    expect(openLocal).not.toHaveBeenCalled();
  });
});

it("prevents project deletion while a legacy conversation binding remains open", async () => {
  local.entries = [];
  local.projects[1]!.sessionIds = [];
  local.duties = [{ ...local.duties[0]!, projectId: local.projects[1]!.id }];
  await render();
  await click("Projects");
  await openProject(local.projects[1]);
  expect(button("Remove project").disabled).toBe(true);
  local.duties[0]!.state = "ended";
  await click("Refresh");
  expect(button("Remove project").disabled).toBe(false);
});

describe("changing projections", () => {
  it("renders only improvements with a known project, and prevents adopting suggestions while frozen", async () => {
    const example = local.improvements![0]!;
    local.improvements!.push({ ...example, id: "missing", projectId: "unknown" }, { ...example, id: "adopted", kind: "handoff", state: "active" }, { ...example, id: "short", kind: "simplify" });
    local.models = [];
    local.policy.profiles = [{ model: "deleted", localOnly: true, phases: ["review"] }];
    local.trials = [{ id: "trial", projectId: "unknown", revision: 1, title: "Old trial", status: "trial", evidence: "No benefit" }];
    await render(device, true, true);
    expect(container.querySelectorAll(".cc-change")).toHaveLength(3);
    expect(container.textContent).toContain("In use");
    expect(container.textContent).toContain("checklist");
    expect(container.textContent).toContain("Skip a second planning step");
    expect(button("Save policy").disabled).toBe(true);
    local.policy.frozen = true;
    await click("Refresh");
    expect(button("Use suggestion").disabled).toBe(true);
    expect(button("Undo change").disabled).toBe(false);
    expect(button("Adopt after trial").disabled).toBe(true);
    expect(button("Revoke").disabled).toBe(false);
    expect(mutations()).toEqual([]);
  });

  it("does not open an unidentified approval and reports a disappearing session", async () => {
    local.sessions = [{ ...local.sessions[0]!, id: "", status: "approval" }];
    local.entries = [];
    await render();
    expect(find(".cc-today").textContent).toContain("Permissions: 1");
    await tap(".cc-approval");
    await click("Review permission");
    expect(find("[role=alert]").textContent).toContain("Changed or already handled");
    expect(openLocal).not.toHaveBeenCalled();
    local.sessions = [];
    await click("Refresh");
    expect(find(".cc-detail").textContent).toContain("Changed or already handled");
    await click("Projects");
    await openProject();
    local.projects = [];
    await click("Refresh");
    expect(find(".cc-detail").textContent).toContain("Changed or already handled");
    local.agentAvailable = false;
    await click("Refresh");
    await tap(".cc-brand");
    expect(find(".cc-today").textContent).toContain("Local draft only");
    await openActivity();
    expect(container.querySelectorAll(".cc-group p")).toHaveLength(2);
  });

  it("filters by reason and keeps All selected, including when the source becomes unavailable", async () => {
    local.entries[0]!.pinned = local.entries[0]!.seen = true;
    local.sessions[0]!.question!.context = "";
    local.sessions[1]!.question!.context = "";
    local.sessions[1]!.summary = "Memory issue";
    await render();
    expect(find(".cc-task").textContent).toContain("Memory issue");
    expect(find(".cc-main-wall > .cc-task[data-tone=invite]").textContent).toContain("printer sent two quotes");
    await click("All to-dos");
    const filter = ".cc-filters select[aria-label=Filter]";
    for (const [value, count] of [["decision", 1], ["invite", 1], ["records", local.entries.length + 1], ["unseen", local.entries.length]] as const) {
      await change(filter, value);
      expect(container.querySelectorAll(".cc-tile")).toHaveLength(count);
    }
    await click("Projects");
    await click(en.briefs);
    await change(filter, "records");
    await change(".cc-filters input", "Memory issue");
    const item = local.sessions[1]!;
    item.status = "idle";
    delete item.question;
    await click("Refresh");
    await tap(".cc-tile");
    expect(find(".cc-detail h1").textContent).toBe(item.title);
    await click("Open conversation");
    expect(find("[role=alert]").textContent).toContain("No matching local conversation");
    await render(device, true, true);
    await render();
    expect(find(".cc-filters").textContent).toContain("All to-dos");
  });
});

it("holds a two-file comparison until the reader closes one, without showing raw digests by default", async () => {
  const work = local.entries[0]!;
  work.artifacts = [first, second, { id: digest("third"), title: "Revision C", mime: "text/plain" }];
  delete work.artifactId;
  delete work.artifactDigest;
  inspect = async (view, input) => ({ ...view, preview: proof(view, input.op === "preview" && input.artifactId === second.id ? second : first) });
  await render();
  await click(en.results);
  await tap(".cc-result-more");
  await tap(".cc-result-files > summary");
  await click("Preview: Revision A");
  await click("Preview: Revision B");
  const third = button("Preview: Revision C");
  expect(third.disabled).toBe(true);
  expect(find<HTMLDetailsElement>(".cc-previews details").open).toBe(false);
  await click("Preview: Revision C");
  expect(requests.filter(r => r.input.op === "preview")).toHaveLength(2);
  await click("Preview: Revision A");
  expect(third.disabled).toBe(false);
  expect(find(".cc-previews").textContent).toContain("Alternate version");
});

it("never offers feedback on a blank delivery identifier", async () => {
  local.entries[0]!.buildId = "  ";
  await render();
  await openRecords();
  await change(".cc-filters input", local.entries[0]!.title);
  await tap(".cc-tile");
  expect(find(".cc-detail").textContent).not.toContain("Send feedback");
  expect(mutations()).toEqual([]);
});

describe("routing without implicit consent", () => {
  const add = "select[aria-label='Add a reference']";
  const model = `select[aria-label="${en.model}"]`;

  it("can revoke sharing consent before sending, and never adds an empty reference", async () => {
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(text, "compare");
    await change(add, "");
    expect(container.querySelector(".cc-routing input")).toBeNull();
    await change(add, "report");
    await tap(".cc-routing input");
    expect(button(en.submit.delegate).disabled).toBe(false);
    await tap(".cc-routing input");
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(mutations()).toEqual([]);
  });

  it("preserves a reference-only draft when an ambiguous suggestion offers a choice of projects", async () => {
    inspect = async view => ({ ...view, suggestion: { reason: "ambiguous", alternatives: ["issue", "store"] } });
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(add, "lake");
    await click(en.briefs);
    await openAdvanced();
    await change(text, "check both");
    await click("Suggest routing");
    expect(find(".cc-routing").textContent).toContain("Several possible projects");
    expect(button("Copy draft to Merchant app").disabled).toBe(false);
    await click("Copy draft to Summit editorial");
    expect(find(".cc-routing [role=alert]").textContent).toContain("already has a draft");
    expect(find<HTMLTextAreaElement>(text).value).toBe("check both");
    await composeIn(local.projects[0]!);
    await openAdvanced();
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(find(".cc-routing").textContent).toContain(local.entries[1]!.title);
    expect(mutations()).toEqual([]);
  });

  it("does not change an explicit project on mismatch or transport failure, or offer to copy to itself", async () => {
    await render();
    await composeIn(local.projects[1]!);
    await openAdvanced();
    await change(text, "compare");
    inspect = async () => {
      throw new Error("transport lost");
    };
    await click("Suggest routing");
    expect(find(".cc-routing [role=alert]").textContent).toContain("Could not sync");
    inspect = async view => ({ ...view, suggestion: { reason: "name", projectId: "issue", alternatives: [] } });
    await click("Suggest routing");
    expect(find(".cc-routing [role=alert]").textContent).toContain("Changed or already handled");
    expect(find(".cc-footnote").textContent).toContain("Merchant app");
    inspect = async view => ({ ...view, suggestion: { reason: "explicit", projectId: "store", alternatives: [] } });
    await click("Suggest routing");
    expect(find(".cc-routing span").textContent).toBe("Merchant app");
    expect(find(".cc-routing").textContent).not.toContain("Copy draft");
    expect(mutations()).toEqual([]);
  });

  it("uses the unassigned conversation’s displayed stamp, retains a refused draft and never falls back to new work", async () => {
    const session = remote.sessions[0]!;
    session.status = "idle";
    delete session.question;
    session.submitStamp = "unassigned-version";
    remote.projects[0]!.sessionIds = [];
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected", detail: "COUNCIL_STALE" } });
    await render();
    await change(host, peerKey(device));
    await openAdvanced();
    await change(`select[aria-label="${en.sessionLabel}"]`, "cover");
    await change(text, "Keep in this conversation");
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", sessionId: "cover", sessionStamp: "unassigned-version", projectId: undefined } }]);
    expect(find(".cc-status").textContent).toContain("Check for a new question");
    remote.sessions.shift();
    await click("Refresh");
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep in this conversation");
    expect(button(en.submit.delegate).disabled).toBe(true);
    await click(en.submit.delegate);
    expect(mutations()).toHaveLength(1);
  });

  it("copies to an existing conversation only on request and leaves its original model in charge", async () => {
    const session = local.sessions[0]!;
    session.status = "idle";
    session.submitStamp = "seen-cover";
    delete session.question;
    inspect = async view => ({ ...view, suggestion: { reason: "explicit", projectId: "issue", sessionId: "cover", alternatives: [] } });
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(model, "studio/editor");
    await change(text, "same project");
    await click("Suggest routing");
    await click("Copy draft to Summit editorial · Summit editorial");
    expect(find<HTMLTextAreaElement>(text).value).toBe("same project");
    expect(container.querySelector(model)).toBeNull();
    expect(mutations()).toHaveLength(0);
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ input: { op: "submit", sessionId: "cover", sessionStamp: "seen-cover", projectId: "issue", text: "same project", model: undefined } }]);
  });
});

describe("rejected changes keep the original scope and draft", () => {
  const refuse: typeof send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected", detail: "COUNCIL_CONFLICT" } });

  it("does not clear feedback, mark read, or exit the version when the host refuses the change", async () => {
    send = refuse;
    await render();
    await click(en.results);
    await tap(".cc-result-more");
    const feedback = "textarea[aria-label='Report a problem or suggest a change']";
    await tap(".cc-feedback > summary");
    await change(feedback, "chart labels overlap");
    await click("Send feedback");
    expect(find<HTMLTextAreaElement>(feedback).value).toBe("chart labels overlap");
    await tap(".cc-organize > summary");
    await click("Mark as read");
    expect(button("Mark as read").disabled).toBe(false);
    expect(find<HTMLTextAreaElement>(feedback).value).toBe("chart labels overlap");
    expect(mutations()).toMatchObject([
      { input: { op: "feedback", sourceId: "report", buildId: "PDF r3", revision: 2 } },
      { input: { op: "mark", id: "report", seen: true, revision: 2 } },
    ]);
  });

  it("preserves an unassigned idea after a refused deletion and never substitutes a project", async () => {
    send = refuse;
    const idea = local.entries[2]!;
    delete idea.projectId;
    idea.pinned = true;
    await render();
    await openRecords();
    await tap(".cc-tile");
    await tap(".cc-organize > summary");
    await click("Forget");
    await click("Confirm: Forget");
    expect(mutations()).toMatchObject([{ input: { op: "forgetEntry", id: idea.id, revision: idea.revision, projectId: "" } }]);
    expect(find(".cc-detail h1").textContent).toBe(idea.title);
    expect(find(".cc-status").textContent).toContain("Changed or already handled");
  });

  it("stays on the project if removal was rejected", async () => {
    send = refuse;
    const project = local.projects[0]!;
    project.sessionIds = [];
    local.entries = [];
    local.duties = [];
    await render();
    await click("Projects");
    await openProject();
    await click("Remove project");
    await click("Confirm: Remove project");
    expect(find(".cc-detail h1").textContent).toBe(project.name);
    expect(mutations()).toMatchObject([{ input: { op: "removeProject", id: project.id, revision: project.revision } }]);
  });
});

describe("scoped work and responsibility", () => {
  it("shows the project description and pause state without permitting a restart", async () => {
    const project = local.projects[1]!;
    project.paused = true;
    project.goal = "";
    project.description = "Improve order search";
    await render();
    await click("Projects");
    const card = projectRow(project);
    expect(card.textContent).toContain("Paused");
    expect(card.textContent).toContain(project.name);
    await act(async () => card.click());
    expect(find(".cc-detail").textContent).toContain(project.description);
    expect(find(".cc-detail").textContent).toContain(en.state.paused);
    expect(mutations()).toEqual([]);
  });

  it("allows a new work run to refer back but never treats another run’s excerpt as evidence", async () => {
    const source = local.entries[0]!;
    source.status = "accepted";
    local.entries.push({ ...source, kind: "result", id: "excerpt", sourceId: source.id, runId: "r2", status: "saved", title: "Unrelated note", pinned: true });
    local.entries.push({ ...source, id: "followup", sourceId: source.id, runId: "r3", title: "Follow up", pinned: true });
    await render();
    await openRecords();
    await tap(".cc-tile");
    expect(find(".cc-detail h1").textContent).toBe("Unrelated note");
    expect(find(".cc-detail").textContent).not.toContain("Review the original work");
    await click("Back");
    await tap(".cc-tile:nth-child(2)");
    expect(find(".cc-detail h1").textContent).toBe("Follow up");
    expect(find(".cc-detail").textContent).toContain("Review the original work");
  });

  it("does not verify a delivery without a version, and distinguishes a single preview from proof", async () => {
    const work = local.entries[0]!;
    delete work.buildId;
    work.artifacts = [first];
    await render();
    await openRecords();
    await change(".cc-filters input", work.title);
    await tap(".cc-tile");
    expect(find(".cc-detail").textContent).toContain("A preview is not proof");
    await change("textarea[aria-label='Verification evidence']", "manual check");
    expect(button("Verified").disabled).toBe(true);
    expect(find<HTMLInputElement>("input[aria-label='Build ID']").value).toBe("");
    expect(mutations()).toEqual([]);
  });

  it("replaces a pending rework confirmation when the accepted run asks a question in Activity", async () => {
    const work = local.entries[0]!;
    work.status = "accepted";
    delete work.buildId;
    await render();
    await openActivity();
    await tap(".cc-group:last-child .cc-item");
    await change("select[aria-label=Outcome]", "rework");
    await change("input[aria-label='Build ID']", "draft");
    await change("textarea[aria-label='Verification evidence']", "Missing appendix");
    await click("Rework needed");
    expect(button("Confirm: Rework needed").disabled).toBe(false);
    local.sessions[1]!.runId = work.runId;
    await click("Refresh");
    expect(find(".cc-detail").textContent).not.toContain("Rework needed");
    await click("Open question");
    expect(find(".cc-brief h1").textContent).toBe(local.sessions[1]!.question!.title);
    expect(mutations()).toEqual([]);
  });

  it("opens only the question for this exact work instead of recording an outcome", async () => {
    const session = remote.sessions[1]!;
    session.runId = remote.entries[0]!.runId;
    await render();
    await change(host, peerKey(device));
    await click(en.results);
    await tap(".cc-result-more");
    expect(find(".cc-detail").textContent).not.toContain("Record outcome");
    expect(button("Open conversation").disabled).toBe(false);
    await tap(".cc-feedback > summary");
    await change("textarea[aria-label='Report a problem or suggest a change']", "Keep this feedback");
    await click("Open question");
    expect(find(".cc-brief h1").textContent).toBe(session.question!.title);
    await tap(".cc-option");
    await change(note, "Check memory first");
    await escape();
    await tap(".cc-feedback > summary");
    expect(find<HTMLTextAreaElement>(note).value).toBe("Keep this feedback");
    await click("Open question");
    expect(find<HTMLTextAreaElement>(note).value).toBe("Check memory first");
    expect(mutations()).toEqual([]);
    await click("Send answer");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "answer", sessionId: "search", questionId: "search-v5", text: "Check memory first" } }]);
  });

  it.each(["project", "run", "session", "unassigned", "ambiguous"])("does not redirect an unrelated work item: %s", async (reason) => {
    const work = local.entries[0]!;
    local.sessions[1]!.runId = work.runId;
    if (reason === "project")
      work.projectId = "issue";
    if (reason === "run")
      work.runId = "previous";
    if (reason === "session")
      work.sessionId = "other";
    if (reason === "unassigned") {
      delete work.projectId;
      local.projects[1]!.sessionIds = [];
    }
    if (reason === "ambiguous")
      local.projects[0]!.sessionIds.push("search");
    await render();
    await click(en.results);
    await tap(".cc-result-more");
    expect(find(".cc-detail").textContent).toContain("Record outcome");
    expect(find(".cc-detail").textContent).not.toContain("Open question");
  });

  it("ties rework to the delivered version rather than a proposed replacement", async () => {
    await render();
    await click(en.results);
    await tap(".cc-result-more");
    await change("select[aria-label=Outcome]", "delivered");
    await change("input[aria-label='Build ID']", "replacement");
    await change("select[aria-label=Outcome]", "rework");
    const version = find<HTMLInputElement>("input[aria-label='Build ID']");
    expect(version.disabled).toBe(true);
    expect(version.value).toBe("PDF r3");
    await change("textarea[aria-label='Verification evidence']", "Missing appendix");
    await click("Rework needed");
    await click("Confirm: Rework needed");
    expect(mutations()).toMatchObject([{ input: { op: "resolveWork", outcome: "rework", buildId: "PDF r3", id: "report" } }]);
  });
});

describe("returning to a reader when conditions change", () => {
  it("reserves the macOS window controls and restores the batch summary after replaying the guide", async () => {
    platform.isMacOS = true;
    await render();
    expect(find(".cc-top").classList.contains("cc-mac")).toBe(true);
    await tap(".cc-task");
    await click("Later");
    expect(find(".cc-detail").textContent).toContain("Later: 1");
    await click("Council guide");
    expect(find(".cc-tour").dataset.step).toBe("start");
    await tap(".cc-brand");
    expect(document.activeElement).toBe(button("Council guide"));
    expect(find(".cc-detail").textContent).toContain("Later: 1");
    expect(mutations()).toEqual([]);
  });

  it("focuses Back instead of a disabled source when returning to an offline host", async () => {
    await render();
    await change(host, peerKey(device));
    await tap(".cc-task");
    await change(note, "check the paper stock");
    await click("Open conversation");
    await render(device, true, false, true);
    await render({ ...device, connected: false });
    expect(button("Open conversation").disabled).toBe(true);
    expect(find<HTMLTextAreaElement>(note).value).toBe("check the paper stock");
    expect(document.activeElement).toBe(find(".cc-back-button"));
    expect(mutations()).toEqual([]);
  });

  it("distinguishes waiting for content from a disabled Council after an account change", async () => {
    await render();
    local.scopeId = "next-account";
    let finish!: (view: CouncilSnapshot) => void;
    ipc.mockResolvedValueOnce(local).mockImplementationOnce(() => new Promise((resolve) => {
      finish = resolve;
    }));
    await click("Refresh");
    expect(find(".cc-heading p").textContent).toBe("Checking…");
    expect(container.querySelector(".cc-task")).toBeNull();
    await act(async () => finish(local));
    expect(find(".cc-task").textContent).toContain(local.sessions[1]!.question!.title);
    expect(find(".cc-main-wall > .cc-task[data-tone=invite]").textContent).toContain(local.sessions[0]!.question!.title);
    expect(mutations()).toEqual([]);
  });

  it("shows the conversation and summary when project details and question context are absent", async () => {
    const session = local.sessions[1]!;
    local.sessions = [session];
    local.projects = [];
    session.question!.context = "";
    session.summary = "Memory use is above 200 MiB";
    await render();
    await tap(".cc-task");
    expect(find(".cc-byline").textContent).toContain(session.title);
    expect(find(".cc-context").textContent).toContain(session.summary);
    expect(container.querySelector(".cc-context details")).toBeNull();
    expect(mutations()).toHaveLength(0);
  });

  it("preserves the project brief even when it is the only additional context", async () => {
    const project = local.projects[1]!;
    project.goal = "";
    project.brief = "Keep the previous search available until review";
    await render();
    await click("Decisions: 1");
    await tap(".cc-context summary");
    expect(find(".cc-context details").textContent).toContain(project.brief);
    expect(find(".cc-lead").textContent).toBe(local.sessions[1]!.question!.context);
    expect(mutations()).toEqual([]);
  });

  it.each(["limit", "agent unavailable"])("leaves the same decision answerable after a refused reminder (%s)", async (reason) => {
    const session = remote.sessions[1]!;
    const question = session.question!;
    const dueMs = Date.now() + 7200000;
    remote.attention = [{ sessionId: session.id, questionId: question.id, untilMs: dueMs, dueMs }];
    send = async (view, input) => {
      if (input.op === "snooze") {
        if (reason === "limit")
          throw new Error("COUNCIL_LIMIT");
        return { ...view, receipt: { requestId: input.requestId, status: "rejected", detail: "COUNCIL_AGENT_UNAVAILABLE" } };
      }
      return { ...view, receipt: { requestId: input.requestId, status: "accepted" } };
    };
    await render();
    await change(host, peerKey(device));
    await click("Decisions: 1");
    await tap(".cc-option");
    await change(note, "keep offline access");
    await click("Snooze for an hour");
    expect(find(".cc-status").textContent).toContain(reason === "limit" ? en.blocked : en.agentOffline);
    expect(find<HTMLTextAreaElement>(note).value).toBe("keep offline access");
    expect(button("Send answer").disabled).toBe(false);
    await click("Send answer");
    expect(mutations()).toMatchObject([
      { target: "remote", input: { op: "snooze", kind: "decision", sessionId: session.id, questionId: question.id, dueMs } },
      { target: "remote", input: { op: "answer", sessionId: session.id, questionId: question.id, selectedIds: ["keep"], text: "keep offline access" } },
    ]);
  });
});

// The Board contract allows an absent last-sync timestamp. Exercise the actual
// editors with this input, without changing Date.now or manufacturing receipts.
function UndatedCouncil() {
  const council = useCouncil(true, null, [], true);
  return <CouncilView council={{ ...council, at: undefined }} onExit={noop} onSettings={noop} onRemote={noop} onTakeOver={takeover} onOpenLocal={openLocal} onOpenRemote={openRemote} />;
}

describe("time and freshness boundaries", () => {
  it("honors an explicit future reminder without a last-sync timestamp", async () => {
    const now = Date.now();
    local.attention = [{ sessionId: "search", questionId: "search-v5", untilMs: now + 600000, dueMs: now + 7200000 }];
    await act(async () => root.render(<UndatedCouncil />));
    expect(container.querySelectorAll(".cc-task")).toHaveLength(1);
    await click("Deferred, still unanswered: 1");
    await change(".cc-filters select[aria-label=Filter]", "snoozed");
    await tap(".cc-tile");
    expect(find(".cc-brief h1").textContent).toBe(local.sessions[1]!.question!.title);
    expect(find(".cc-brief").textContent).toContain("Decide by");
    expect(button("Return to Today").disabled).toBe(false);
    expect(mutations()).toHaveLength(0);
  });

  it("snoozes only a current question and uses its latest participation kind", async () => {
    await render();
    await click("Invitations: 1");
    local.projects[0]!.participation = "decisions";
    await click("Refresh");
    await click("Snooze for an hour");
    expect(mutations()).toMatchObject([{ input: { op: "snooze", sessionId: "cover", questionId: "cover-v2", kind: "decision" } }]);
    await click("Back");
    await tap(".cc-task");
    local.sessions = [];
    await click("Refresh");
    expect(button("Snooze for an hour").disabled).toBe(true);
    await click("Snooze for an hour");
    expect(mutations()).toHaveLength(1);
  });
});

describe("a quiet Council", () => {
  beforeEach(() => {
    local.projects = [];
    local.entries = [];
    local.duties = [];
    local.sessions = ["Cover", "Index"].map((title, i) => ({ id: `page${i}`, submitStamp: `v${i}`, cwd: "/workspace/Book", updatedAtMs: 10 - i, title, status: "idle" }));
  });

  it("keeps sample answers and cost comparisons outside real work and remembers hiding them across tabs", async () => {
    await render();
    expect(container.querySelectorAll(".cc-practice")).toHaveLength(3);
    expect(container.querySelector(".cc-estimate")).toBeNull();
    await tap(".cc-practice summary");
    await act(async () => {
      find(".cc-practice").dispatchEvent(new Event("toggle"));
    });
    await click("600");
    expect(find(".cc-practice").textContent).toContain("2,400 CNY");
    await click("Dusk Press");
    expect(find(".cc-practice p[role=status]").textContent).toMatch(/240 copies/);
    await click("Hide examples");
    await click("Projects");
    await click("To-dos");
    expect(container.querySelector(".cc-practice")).toBeNull();
    await click("Show examples");
    expect(container.querySelectorAll(".cc-practice")).toHaveLength(3);
    await tap(".cc-head button");
    expect(container.querySelector(".cc-practice")).toBeNull();
    expect(mutations()).toHaveLength(0);
  });

  it("checks the edited name and reviewed membership before issuing a single host-bound request", async () => {
    await render();
    const list = find(".cc-scroll");
    list.scrollTop = 140;
    await tap(".cc-invite");
    expect(find(".cc-scroll").scrollTop).toBe(0);
    await tap(".cc-idea-toggle");
    const name = ".cc-idea input:not([type=checkbox])";
    const box = ".cc-idea input[type=checkbox]";
    expect(find<HTMLInputElement>(name).value).toBe("Book");
    await change(name, "   ");
    expect(button("Create project (2)").disabled).toBe(true);
    await change(name, "  Spring issue  ");
    await click("Create project (2)");
    expect(mutations()).toHaveLength(0);
    await tap(box);
    expect(container.textContent).not.toContain("Confirm: Create project");
    await tap(".cc-idea label:last-child input[type=checkbox]");
    expect(button("Create project (0)").disabled).toBe(true);
    await tap(box);
    await click("Create project (1)");
    await click("Confirm: Create project (1)");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "createFromSessions", scopeId: local.scopeId, name: "Spring issue", sessions: [{ id: "page0", stamp: "v0" }] } }]);
  });

  it("rejects name collisions and keeps an unconfirmed creation locked without storing conversation names", async () => {
    local.projects = [remote.projects[0]!];
    send = async (snapshot, req) => ({ ...snapshot, receipt: { requestId: req.requestId, status: "unknown" } });
    await render();
    await click("Projects");
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    const name = ".cc-idea input:not([type=checkbox])";
    await change(name, " Remote-only project ");
    expect(find(".cc-idea").textContent).toContain("taken");
    expect(button("Create project (2)").disabled).toBe(true);
    await change(name, "Book festival");
    await click("Create project (2)");
    await click("Confirm: Create project (2)");
    expect(button("Create project (2)").disabled).toBe(true);
    expect(JSON.stringify(localStorage)).not.toContain("festival");
    await tap(".cc-idea input[type=checkbox]");
    expect(button("Create project (1)").disabled).toBe(true);
  });
});

describe("desktop Council screenshot fixtures", () => {
  const original = window.location.href;
  afterEach(() => window.history.replaceState({}, "", original));
  function fixture(host: string) {
    const scopeId = `shot-${host}`;
    const read = (input: CouncilRequest) => councilShot(input, host);
    const mutate = (change: CouncilMutation) => read({ ...change, requestId: randomUUID(), scopeId });
    return { read, scopeId, mutate };
  }

  it.each([true, false])("models first activation, local-only fallback and re-enabling without new grants (accept: %s)", (accept) => {
    window.history.replaceState({}, "", "?automation=1&empty=1");
    const { read, mutate } = fixture(`first-${accept}`);
    expect(read({ op: "status" })).toMatchObject({ enabled: false, automationDefaults: true });
    const view = mutate({ op: "enable", enabled: true, ...(accept && { automationDefaults: true }) });
    expect(view).toMatchObject({
      autoIntent: true,
      decider: { enabled: accept },
      autoOrganize: true,
      organizeLocalOnly: !accept,
      reviewPolicy: { mode: accept ? "execute" : "off", global: accept, dailyLimit: 5 },
      discovery: { state: "ready", eligible: 2, minNewSessions: 3, failed: 0, groups: [] },
    });
    mutate({ op: "enable", enabled: false });
    expect(read({ op: "status" }).automationDefaults).toBeUndefined();
    expect(mutate({ op: "enable", enabled: true })).toMatchObject({ decider: { enabled: false }, autoOrganize: false, reviewPolicy: { mode: "off" } });
  });

  it("separates example hosts, creates without scanning, and confirms an append to the newly opened project", () => {
    window.history.replaceState({}, "", "?council=1&decider=1&lang=en");
    const { read, scopeId, mutate } = fixture("desktop-example");
    expect(read({ op: "status" }).projects).toEqual([]);
    const before = read({ op: "snapshot", scopeId });
    expect(before.decider?.enabled).toBe(false);
    expect(mutate({ op: "setDecider", enabled: true, revision: 0 }).decider).toEqual({ enabled: true, revision: 1 });
    expect(mutate({ op: "setAutoOrganize", enabled: true }).autoOrganize).toBe(true);
    const saved = mutate({ op: "saveProject", name: "Trail map", goal: "Walk the route", description: "", brief: "", paused: false });
    expect(saved.discovery).toEqual(before.discovery);
    const projectId = saved.receipt!.entryId!;
    const request = { op: "discoverProjects", scopeId, action: "restart", generation: "spring" } as const;
    const existing = read({ ...request, projectId: "issue", projectRevision: 2 });
    expect(existing.discovery?.groups[0]).toMatchObject({ projectId: "issue", projectRevision: 2 });
    const scoped = read({ ...request, projectId, projectRevision: 1, generation: existing.discovery!.generation });
    expect(scoped.discovery?.targetId).toBe(projectId);
    expect(scoped.discovery?.groups[0]?.name).toBe("Trail map");
    const dispatch = { op: "suggest", scopeId, phase: "implement", intent: "delegate", text: "Trail map" } as const;
    expect(read(dispatch).suggestion).toMatchObject({ projectId, reason: "name", decider: true });
    expect(read({ ...dispatch, projectId }).suggestion?.reason).toBe("explicit");
    expect(read({ ...dispatch, text: "generic" }).suggestion?.reason).toBe("none");
    expect(read({ ...request, generation: scoped.discovery!.generation }).discovery?.targetId).toBeUndefined();
    const result = mutate({ op: "createFromSessions", name: "Trail map", projectId, sessions: [{ id: "map", stamp: "map-v1" }] });
    expect(result.projects[0]!.sessionIds).toEqual(["map"]);
    expect(result.discovery?.count).toBe(0);
    expect(fixture("second-device").read({ op: "snapshot", scopeId: "shot-second-device" }).decider?.enabled).toBe(false);
  });

  it("reflects a manual answer, feedback and the effect of changing a review policy in the demo", () => {
    window.history.replaceState({}, "", "?council=1&review=1&lang=en");
    const manual = fixture("manual-reply");
    const before = manual.read({ op: "snapshot", scopeId: manual.scopeId });
    const reply = manual.mutate({ op: "answer", sessionId: "cover", questionId: "length", selectedIds: ["detailed"], text: "" });
    expect(reply.briefReviews?.map(r => r.status)).toEqual(["answered", "sent"]);
    const rated = manual.mutate({ op: "reviewFeedback", id: "length-review", feedback: "good" });
    expect(rated.briefReviews?.[0]?.feedback).toBe("good");
    expect(rated.reviewPolicy?.mode).toBe("auto");
    const other = fixture("review-settings");
    const updated = other.mutate({ op: "setReviewPolicy", mode: "auto", revision: 2, projectId: "issue", learn: true, model: "future/gpt-6.3-astra", dailyLimit: 10 });
    expect(updated.reviewPolicy).toEqual({ ...before.reviewPolicy, revision: 3, dailyLimit: 10 });
    expect(updated.briefReviews?.map(r => r.status)).toEqual(["stopped", "sent"]);
  });

  it("keeps the older demo interactive without enabling Decider", () => {
    const { read, scopeId, mutate } = fixture("controls");
    expect(read({ op: "snapshot", scopeId }).projects).toEqual([]);
    expect(mutate({ op: "enable", enabled: true }).decider).toBeUndefined();
    const item = { op: "improvement", id: "proof", revision: 1, action: "adopt" } as const;
    expect(mutate(item).improvements?.[0]?.state).toBe("active");
    expect(mutate({ ...item, revision: 2, action: "withdraw" }).improvements?.[0]?.state).toBe("withdrawn");
    expect(mutate(item).improvements?.[0]?.state).toBe("withdrawn");
    const participation = { op: "participation", id: "issue", revision: 2, participation: "lead" } as const;
    expect(mutate(participation).projects[0]?.participation).toBe("lead");
    expect(mutate({ ...participation, id: "gone" }).projects[0]?.participation).toBe("lead");
    const phase = { op: "phaseParticipation", projectId: "issue", phase: "plan", revision: 0, participation: "explore" } as const;
    mutate(phase);
    mutate({ ...phase, phase: "implement" });
    expect(mutate({ ...phase, revision: 1 }).phasePreferences).toHaveLength(2);
    const snooze = { op: "snooze", sessionId: "cover", questionId: "cover-v2", untilMs: 1000 } as const;
    mutate(snooze);
    mutate({ ...snooze, sessionId: "search" });
    expect(mutate({ ...snooze, untilMs: 0 }).attention).toHaveLength(1);
    const answer: CouncilMutation = { op: "answer", sessionId: "cover", questionId: "cover-v2", selectedIds: ["mist"], text: "" };
    expect(mutate(answer).receipt?.status).toBe("accepted");
    expect(mutate(answer).sessions[0]?.question).toBeUndefined();
    const duty = { op: "controlDuty", id: "duty-0", revision: 2, action: "pause" } as const;
    expect(mutate(duty).duties[0]?.state).toBe("paused");
    expect(mutate({ ...duty, action: "resume" }).duties[0]?.state).toBe("active");
    expect(mutate({ ...duty, action: "end" }).duties[0]?.state).toBe("ended");
    expect(mutate({ ...duty, id: "gone" }).duties[0]?.state).toBe("ended");
    expect(read({ op: "preview", id: "report", revision: 2, scopeId, artifactId: "unknown" }).preview).toBeUndefined();
  });
});

describe("opt-in AI replies", () => {
  const copy = en.briefReview;
  const settings = () => render(device, true, true);
  const section = ".cc-review-settings";
  const mode = ".cc-review-form > label select";
  const project = ".cc-review-form .cc-model-grid label:first-child select";
  const model = ".cc-review-form .cc-model-grid label:nth-child(2) select";
  const limit = ".cc-review-form input[type=number]";
  const learn = ".cc-review-form input[type=checkbox]";
  const confirm = `Confirm: ${copy.save}`;
  const astra = "future/gpt-6.3-astra";
  const off = { revision: 1, mode: "off" as const, projectId: "", model: "", learn: false, dailyLimit: 5, today: 0, examples: 0 };
  const review = { id: "brief-id", sessionId: "search", questionId: "search-v5", projectId: "store", model: astra, title: "Search", status: "draft" as const, selectedId: "online", label: "Online only", reason: "Less memory", updatedAtMs: 900 };
  const open = () => tap(`${section} > summary`);
  const refresh = () => act(async () => latest.refresh());
  const original = window.location.href;
  afterEach(() => window.history.replaceState({}, "", original));

  const globalOff = { ...off, supportsGlobal: true, global: false, shadow: { compared: 0, agreed: 0 } };
  const quick = copy.modes.execute;
  const allow = `Confirm: ${quick}`;
  const reviewModel = `${section} select[aria-label='${copy.model}']`;
  const advanced = ".cc-review-options > summary";
  const allProjects = ".cc-review-form > label > input[type=checkbox]";

  it("offers a strong reviewer without sending anything, then confirms exact global execution and allows revocation even without a catalog", async () => {
    remote.reviewPolicy = { ...globalOff };
    remote.models = ["future/other", "future/decider", astra];
    remote.projects = [];
    await settings();
    await change(host, peerKey(device));
    expect(button(quick).closest("details")).toBeNull();
    expect(button(quick).getAttribute("aria-checked")).toBe("false");
    expect(find<HTMLDetailsElement>(".cc-review-options").open).toBe(false);
    await click(quick);
    expect(find<HTMLSelectElement>(reviewModel).value).toBe(astra);
    expect(find(`${reviewModel} option:checked`).textContent).toContain("Recommended");
    for (const expected of ["Studio", copy.allProjects, copy.eligibility, copy.executeWarning, copy.execute, copy.executeData, copy.executeConsent, copy.data, copy.cost, copy.noLearn, "5 per day"])
      expect(find(section).textContent).toContain(expected);
    await click(en.cancel);
    expect(button(quick).getAttribute("aria-checked")).toBe("false");
    await click(quick);
    expect(mutations()).toEqual([]);
    send = async (view, input) => {
      if (input.op === "setReviewPolicy") {
        const { revision, mode, model, global, projectId, learn, dailyLimit } = input;
        view.reviewPolicy = { ...globalOff, revision: revision + 1, mode, global, projectId, model, learn, dailyLimit };
      }
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await click(allow);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "setReviewPolicy", scopeId: remote.scopeId, requestId: expect.any(String), revision: 1, dailyLimit: 5, learn: false, mode: "execute", global: true, projectId: "", model: astra } }]);
    expect(button(quick).getAttribute("aria-checked")).toBe("true");
    remote.models = [];
    await refresh();
    await click(quick);
    expect(find(section).textContent).toContain(copy.changes);
    expect(find(section).textContent).toContain(copy.allProjects);
    expect(mutations()).toHaveLength(1);
    await click(`Confirm: ${copy.disable}`);
    expect(mutations()[1]!.input).toEqual({ op: "setReviewPolicy", scopeId: remote.scopeId, requestId: expect.any(String), revision: 2, dailyLimit: 5, learn: false, mode: "off", projectId: "", model: "" });
    expect(button(quick).getAttribute("aria-checked")).toBe("false");
  });

  it("explains global execution, billing, filing and the limits of shadow comparisons in Chinese", async () => {
    local.reviewPolicy = { ...globalOff, shadow: { compared: 3, agreed: 2 } };
    local.models = [astra];
    local.organizeLocalOnly = true;
    local.autoOrganize = true;
    try {
      await i18n.changeLanguage("zh");
      await settings();
      expect(container.textContent).toContain("仅使用本地规则");
      await tap(advanced);
      expect(find(".cc-review-shadow").textContent).toContain("3 次对照");
      expect(find(".cc-review-shadow").textContent).toContain("不是准确率");
      await tap(`${section} [role=switch]`);
      for (const expected of ["推荐", "现有和今后的所有项目", "账号积分", "不提升权限", "工具授权", "每天最多 5 次", "验收标准"])
        expect(find(section).textContent).toContain(expected);
      expect(mutations()).toEqual([]);
    }
    finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it("does not widen a saved project when enabling execution, including after a project disappears", async () => {
    remote.reviewPolicy = { ...globalOff, mode: "auto", model: astra, projectId: "issue", learn: true, dailyLimit: 8 };
    remote.models = [astra];
    await settings();
    await change(host, peerKey(device));
    expect(find(section).textContent).toContain(copy.modes.auto);
    await click(quick);
    expect(find(section).textContent).not.toContain(copy.allProjects);
    expect(find(section).textContent).toContain("Remote-only project");
    expect(find<HTMLSelectElement>(project).disabled).toBe(true);
    remote.projects[0]!.paused = true;
    await refresh();
    expect(button(allow).disabled).toBe(true);
    await click(en.cancel);
    remote.projects[0]!.paused = false;
    await refresh();
    await click(quick);
    await click(allow);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "setReviewPolicy", scopeId: remote.scopeId, requestId: expect.any(String), revision: 1, dailyLimit: 8, learn: true, mode: "execute", projectId: "issue", model: astra } }]);
  });

  it("only expands to all projects after an explicit scope edit and a fresh confirmation; draft comparisons do not authorize execution", async () => {
    local.reviewPolicy = { ...globalOff, mode: "auto", model: astra, projectId: "issue", shadow: { compared: 7, agreed: 4 } };
    local.models = [astra];
    await settings();
    await tap(advanced);
    expect(find(".cc-review-shadow").textContent).toContain("4 times in 7 comparisons");
    expect(find<HTMLInputElement>(allProjects).checked).toBe(false);
    await change(mode, "draft");
    await click(copy.save);
    expect(button(confirm).disabled).toBe(false);
    await tap(allProjects);
    expect(container.textContent).not.toContain(confirm);
    await click(copy.save);
    expect(button(confirm).parentElement!.textContent).toContain(copy.allProjects);
    expect(find(section).textContent).not.toContain(copy.executeWarning);
    expect(mutations()).toEqual([]);
    await click(confirm);
    expect(mutations()).toEqual([{ target: "local", input: { op: "setReviewPolicy", scopeId: local.scopeId, requestId: expect.any(String), revision: 1, dailyLimit: 5, learn: false, mode: "draft", global: true, projectId: "", model: astra } }]);
  });

  it("can narrow an existing global policy or turn off draft review without a model, never reusing confirmation", async () => {
    local.reviewPolicy = { ...globalOff, global: true, mode: "draft", model: astra, learn: true };
    local.briefReviews = [{ ...review, status: "sent" }];
    local.models = [astra];
    await settings();
    await tap(advanced);
    expect(find(".cc-review-history").textContent).toContain(copy.globalFeedback);
    expect(find<HTMLInputElement>(allProjects).checked).toBe(true);
    await tap(allProjects);
    expect(button(copy.save).disabled).toBe(true);
    await change(project, "issue");
    await click(copy.save);
    expect(button(confirm).parentElement!.textContent).toContain(local.projects[0]!.name);
    await change(mode, "off");
    expect(container.textContent).not.toContain(confirm);
    local.models = [];
    await refresh();
    await click(copy.disable);
    expect(mutations()).toEqual([]);
    expect(button(`Confirm: ${copy.disable}`).parentElement!.textContent).toContain(copy.allProjects);
    await click(`Confirm: ${copy.disable}`);
    expect(mutations()).toMatchObject([{ input: { op: "setReviewPolicy", mode: "off", model: "", projectId: "", learn: false, revision: 1 } }]);
  });

  it("binds quick consent to capability, pairing, policy and catalog, and locks both controls on a lost receipt", async () => {
    remote.reviewPolicy = { ...globalOff };
    remote.models = ["future/test", "future/cli", "future/systemone"];
    await settings();
    await change(host, peerKey(device));
    await tap(advanced);
    expect(find(".cc-review-shadow").textContent).toBe(copy.noComparisons);
    await click(quick);
    expect(Array.from(find<HTMLSelectElement>(reviewModel).options, o => o.value)).toEqual(["", "future/test"]);
    expect(button(allow).disabled).toBe(true);
    await change(reviewModel, "future/test");
    expect(button(allow).disabled).toBe(false);
    remote.models = [astra];
    await refresh();
    expect(button(allow).disabled).toBe(true);
    remote.reviewPolicy.revision++;
    await refresh();
    expect(container.textContent).not.toContain(allow);
    await click(quick);
    await render({ ...device, bridgeInstanceId: "replacement" }, true, true);
    expect(container.textContent).not.toContain(allow);
    await click(quick);
    remote.reviewPolicy.supportsGlobal = false;
    await refresh();
    expect(container.querySelector(`${section} [role=switch]`)).toBeNull();
    expect(container.textContent).not.toContain(allow);
    expect(find(`${section} summary`).textContent).toContain(copy.discover);
    remote.reviewPolicy.supportsGlobal = true;
    await refresh();
    await click(quick);
    send = async () => {
      throw new Error("lost");
    };
    await click(allow);
    expect(button(quick).disabled).toBe(true);
    await tap(advanced);
    await change(mode, "draft");
    expect(button(copy.save).disabled).toBe(true);
    expect(mutations()).toHaveLength(1);
  });

  it("hides the feature on an older host, selects only an active project and real Future models, confirms the exact remote settings", async () => {
    remote.reviewPolicy = off;
    remote.projects[1]!.paused = true;
    remote.models.push("codex-cli/gpt-6.3-astra", "future/decider", "future/CODEX-CLI", "future/systemone", "future/", "future/a/b", "future/x..x", "future/test", astra, astra);
    await settings();
    expect(container.querySelector(section)).toBeNull();
    await change(host, peerKey(device));
    expect(find<HTMLDetailsElement>(section).open).toBe(false);
    await open();
    expect(find<HTMLSelectElement>(mode).value).toBe("off");
    expect(container.querySelector(model)).toBeNull();
    await change(mode, "draft");
    expect(find(section).textContent).toContain(copy.draft);
    expect(find<HTMLInputElement>(learn).checked).toBe(false);
    expect(Array.from(find<HTMLSelectElement>(model).options, o => o.value)).toEqual(["", "future/test", astra]);
    expect(find<HTMLSelectElement>(model).value).toBe(astra);
    expect(Array.from(find<HTMLSelectElement>(project).options, o => o.value)).toEqual(["", "issue"]);
    expect(button(copy.save).disabled).toBe(true);
    await change(project, "issue");
    await change(model, "");
    expect(button(copy.save).disabled).toBe(true);
    await change(model, "future/test");
    for (const value of ["0", "31", "1.5", ""]) {
      await change(limit, value);
      expect(button(copy.save).disabled, value).toBe(true);
    }
    await change(limit, "1");
    await click(copy.save);
    expect(button(confirm).disabled).toBe(false);
    await change(mode, "auto");
    expect(container.textContent).not.toContain(confirm);
    await change(limit, "30");
    await tap(learn);
    await click(copy.save);
    for (const text of [copy.scope, copy.learning, copy.auto, copy.data, copy.cost, "Remote-only project", "future/test", "30 per day", "Studio"])
      expect(find(section).textContent).toContain(text);
    await click(en.cancel);
    expect(mutations()).toEqual([]);
    await click(copy.save);
    send = async (view, input) => {
      if (input.op === "setReviewPolicy") {
        const { mode, model, projectId, learn, dailyLimit, revision } = input;
        view.reviewPolicy = { ...off, mode, model, projectId, learn, dailyLimit, revision: revision + 1 };
      }
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await click(confirm);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "setReviewPolicy", requestId: expect.any(String), scopeId: remote.scopeId, revision: 1, dailyLimit: 30, learn: true, mode: "auto", projectId: "issue", model: "future/test" } }]);
    expect(button(copy.save).disabled).toBe(true);
    await change(limit, "2");
    await click(copy.save);
    expect(mutations()).toHaveLength(1);
    await click(confirm);
    expect(mutations()[1]!.input).toMatchObject({ revision: 2, dailyLimit: 2 });
    remote.models = [];
    remote.projects = [];
    await refresh();
    expect(find(section).textContent).toContain(copy.noModel);
    expect(find(section).textContent).toContain(copy.noProject);
    expect(find(`${section} summary`).textContent).toContain("issue");
    expect(button(copy.save).disabled).toBe(true);
    await change(mode, "off");
    await click(copy.disable);
    expect(mutations()[2]!.input).toMatchObject({ op: "setReviewPolicy", revision: 3, mode: "off", learn: false, model: "", projectId: "", dailyLimit: 2 });
    expect(container.querySelector(learn)).toBeNull();
  });

  it("never substitutes another host, revision or model for an in-progress confirmation; unknown receipts lock the whole policy", async () => {
    local.reviewPolicy = off;
    remote.reviewPolicy = off;
    remote.models = ["future/alpha"];
    await settings();
    await open();
    await change(mode, "auto");
    await change(project, "issue");
    expect(find<HTMLSelectElement>(model).value).toBe("");
    expect(button(copy.save).disabled).toBe(true);
    await change(host, peerKey(device));
    await open();
    await change(mode, "draft");
    expect(find<HTMLSelectElement>(model).value).toBe("future/alpha");
    await change(project, "issue");
    await click(copy.save);
    await change(host, "");
    expect(find<HTMLSelectElement>(mode).value).toBe("off");
    expect(container.textContent).not.toContain(confirm);
    local.models = [astra];
    local.reviewPolicy = { ...off, revision: 2, mode: "draft", projectId: "issue", model: astra };
    await refresh();
    await open();
    await tap(learn);
    await click(copy.save);
    local.reviewPolicy.revision++;
    await refresh();
    expect(container.textContent).not.toContain(confirm);
    expect(find<HTMLInputElement>(learn).checked).toBe(false);
    await change(model, "");
    await change(model, astra);
    await change(project, "store");
    await click(copy.save);
    send = async () => {
      throw new Error("lost");
    };
    await click(confirm);
    await change(mode, "auto");
    expect(button(copy.save).disabled).toBe(true);
    expect(mutations()).toHaveLength(1);
    expect(JSON.stringify(localStorage)).not.toContain(astra);
  });

  it("allows turning review off after an explicit pre-admission catalog failure, but keeps a lost disable receipt locked", async () => {
    local.reviewPolicy = { ...off, revision: 2, mode: "auto", projectId: "issue", model: astra };
    local.models = [astra];
    await settings();
    await open();
    send = async () => {
      throw new Error("COUNCIL_AGENT_UNAVAILABLE");
    };
    await change(limit, "8");
    await click(copy.save);
    await click(confirm);
    expect(latest.book?.pending.size).toBe(0);
    expect(button(copy.save).disabled).toBe(false);
    await change(mode, "off");
    await click(copy.disable);
    expect(latest.book?.pending.size).toBe(1);
    expect(button(copy.disable).disabled).toBe(true);
    expect(mutations()).toMatchObject([{ input: { op: "setReviewPolicy", mode: "auto" } }, { input: { op: "setReviewPolicy", mode: "off" } }]);
  });

  it("matches only this session, question and project; copies a verified option only on request and preserves the user's text and final say", async () => {
    local.reviewPolicy = { ...off, mode: "draft", model: astra, projectId: "store" };
    local.briefReviews = [{ ...review, sessionId: "elsewhere" }, { ...review, questionId: "other" }, { ...review, projectId: "issue" }];
    await render();
    await tap(".cc-task");
    expect(container.querySelector(".cc-review-result")).toBeNull();
    local.briefReviews.push(review);
    await refresh();
    expect(find(".cc-review-result").textContent).toContain("Less memory");
    expect(button(en.sendAnswer).disabled).toBe(true);
    expect(container.querySelector(".cc-option[aria-pressed=true]")).toBeNull();
    await change(note, "Keep my note");
    await tap(".cc-review-result .cc-link");
    await tap(".cc-review-result .cc-link");
    expect(find(".cc-option[aria-pressed=true]").textContent).toContain("Online only");
    expect(find<HTMLTextAreaElement>(note).value).toBe("Keep my note");
    expect(mutations()).toEqual([]);
    await tap(".cc-option");
    await click(en.sendAnswer);
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "answer", questionId: "search-v5", selectedIds: ["keep"], text: "Keep my note" } }]);
  });

  it("never applies missing or renamed options, stale decisions, multi-choice briefs or pending tool approvals", async () => {
    local.reviewPolicy = off;
    await render();
    await tap(".cc-task");
    expect(container.querySelector(".cc-review-result")).toBeNull();
    for (const patch of [{ selectedId: "gone" }, { label: "other" }, { status: "manual" as const }]) {
      local.briefReviews = [{ ...review, ...patch }];
      await refresh();
      expect(find(".cc-review-result").querySelector("button")).toBeNull();
    }
    local.briefReviews = [{ ...review, label: undefined }];
    await refresh();
    expect(find(".cc-review-result .cc-link").textContent).toContain("Online only");
    const session = local.sessions[1]!;
    session.status = "approval";
    await refresh();
    expect(container.querySelector(".cc-review-result")).toBeNull();
    expect(find(".cc-brief").textContent).toContain(en.staleQuestion);
    session.status = "waiting";
    await act(async () => root.render(null));
    session.question!.mode = "multi";
    await render();
    await tap(".cc-task");
    expect(container.querySelector(".cc-review-result")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it.each(["en", "zh"])("renders the %s exact-template demo and stops the queued review, never an answer", async (lang) => {
    window.history.replaceState({}, "", `?council=1&review=1&lang=${lang}`);
    const host = `review-${lang}`;
    const scopeId = `shot-${host}`;
    expect(councilShot({ op: "status" }, host).briefReviews).toBeUndefined();
    local = councilShot({ op: "snapshot", scopeId }, host);
    send = async (_, input) => (local = councilShot(input, host));
    try {
      await i18n.changeLanguage(lang);
      await render();
      await tap(".cc-automatic summary");
      await tap(".cc-task[data-tone=queued]");
      const result = find(".cc-review-result");
      expect(result.textContent).toContain(lang === "zh" ? "自动答复等待发送" : copy.status.queued);
      expect(result.textContent).toContain("60");
      expect(result.textContent).toContain(astra);
      expect(find(".cc-brief h1").textContent).toBe(lang === "zh" ? "报告要写多详细？" : "How long should the report be?");
      expect(container.querySelector(".cc-option[aria-pressed=true]")).toBeNull();
      await tap(".cc-review-result .cc-sub");
      expect(mutations()).toMatchObject([{ input: { op: "stopReview", id: "length-review", scopeId } }]);
      expect(result.textContent).toContain(lang === "zh" ? "已停止" : copy.status.stopped);
      expect(result.querySelector(".cc-sub")).toBeNull();
      await settings();
      await open();
      expect(find(section).textContent).toContain(lang === "zh" ? "工具授权" : "Tool approvals");
      expect(find(section).textContent).toContain(lang === "zh" ? "账号积分" : "account credits");
      expect(find(section).textContent).toContain(lang === "zh" ? "偏好样本：4" : "Preference examples: 4");
      await tap(".cc-review-history summary");
      await tap(".cc-review-history button:last-child");
      expect(mutations()[1]!.input).toMatchObject({ op: "reviewFeedback", id: "layout-review", feedback: "bad" });
      expect(find<HTMLSelectElement>(mode).value).toBe("draft");
      expect(find(".cc-review-history button[aria-pressed=true]").textContent).toBe(lang === "zh" ? "没帮助" : copy.bad);
      await change(mode, "off");
      await tap(".cc-review-form button");
      expect(local.reviewPolicy).toMatchObject({ mode: "off", learn: false, examples: 0 });
    }
    finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it("requires separate confirmation to move from tool-free auto to execution on the selected remote host", async () => {
    local.reviewPolicy = off;
    remote.reviewPolicy = { ...off, revision: 4, projectId: "issue", mode: "auto", model: astra };
    remote.models = [astra];
    await settings();
    expect(find(`${section} summary`).textContent).toContain(copy.discover);
    await change(host, peerKey(device));
    await open();
    const form = find(".cc-review-form");
    expect(find<HTMLSelectElement>(mode).value).toBe("auto");
    expect(Array.from(find<HTMLSelectElement>(mode).options, o => o.value)).toEqual(["off", "draft", "auto", "execute"]);
    expect(form.textContent).toContain(copy.auto);
    expect(form.textContent).not.toContain(copy.executeData);
    await change(limit, "9");
    await click(copy.save);
    expect(button(confirm).disabled).toBe(false);
    await change(mode, "execute");
    expect(form.textContent).not.toContain(confirm);
    expect(form.textContent).not.toContain(copy.auto);
    expect(form.textContent).toContain(copy.executeData);
    expect(form.querySelector(".cc-warn")?.textContent).toBe(copy.executeWarning);
    for (const message of ["existing session permissions", "acceptance criteria", "writing tests first", "One reply per assignment", "60 seconds", "external sends", "destructive actions", "tool approvals"])
      expect(form.textContent).toContain(message);
    await click(copy.save);
    const consent = button(confirm).parentElement!.textContent;
    for (const text of ["Studio", "Remote-only project", astra, copy.modes.execute, copy.executeConsent, "9 per day"])
      expect(consent).toContain(text);
    await click(en.cancel);
    await change(mode, "draft");
    expect(form.textContent).not.toContain(copy.executeWarning);
    expect(form.textContent).not.toContain(copy.executeData);
    await change(mode, "execute");
    await click(copy.save);
    expect(mutations()).toEqual([]);
    await click(confirm);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "setReviewPolicy", revision: 4, mode: "execute", projectId: "issue", scopeId: remote.scopeId, dailyLimit: 9, learn: false, model: astra } }]);
  });

  it.each(["en", "zh"])("shows a real %s delegated task and handoff without requiring adoption or claiming completion", async (lang) => {
    window.history.replaceState({}, "", `?council=1&review=1&execute=1&lang=${lang}`);
    const host = `execute-${lang}`;
    const scopeId = `shot-${host}`;
    const zh = lang === "zh";
    local = councilShot({ op: "snapshot", scopeId }, host);
    send = async (_, input) => (local = councilShot(input, host));
    try {
      await i18n.changeLanguage(lang);
      await render();
      await tap(".cc-automatic summary");
      await tap(".cc-task[data-tone=queued]");
      expect(find(".cc-brief h1").textContent).toBe(zh ? "先写测试还是先写实现代码？" : "Which should I write first?");
      expect(find(".cc-context").textContent).toContain(zh ? "已有搜索测试全部通过" : "Existing search tests still pass");
      const result = find(".cc-review-result");
      expect(result.textContent).toContain(zh ? "批复后自动继续执行原任务" : copy.execution.queued);
      expect(result.textContent).toContain(zh ? "将选「先写测试」" : "Will choose: Tests first");
      expect(result.textContent).toContain(zh ? "无需采纳" : "No action needed");
      expect(find(".cc-answer").textContent).toContain(zh ? "无需提交" : copy.execution.pending);
      expect(result.textContent).toContain("60");
      expect(result.querySelector(".cc-link")).toBeNull();
      expect(container.querySelector(".cc-option[aria-pressed=true]")).toBeNull();
      expect(find(".cc-answer .cc-primary").disabled).toBe(true);
      expect(find(".cc-review-result .cc-sub").disabled).toBe(false);
      await settings();
      await open();
      expect(find(`${section} summary`).textContent).toContain(zh ? "自动批复并执行" : copy.modes.execute);
      expect(find(".cc-review-form").textContent).toContain(zh ? "原任务和验收标准的摘录" : copy.executeData);
      expect(find(".cc-review-form").textContent).toContain(zh ? "不提升权限" : copy.executeWarning);
      await tap(".cc-review-history summary");
      const sent = find(".cc-review-history article:last-child");
      const handoff = zh ? "已批复，原会话已接手" : copy.execution.sent;
      expect(sent.textContent).toContain(handoff);
      expect(sent.textContent).toContain(zh ? "已选「Markdown」" : "Chose: Markdown");
      expect(sent.textContent).not.toContain(zh ? "已完成" : "Completed");
      expect(mutations()).toEqual([]);
      await tap(".cc-review-history article:last-child button:last-child");
      expect(mutations()).toMatchObject([{ input: { op: "reviewFeedback", id: "format-review", feedback: "bad" } }]);
      expect(find<HTMLSelectElement>(mode).value).toBe("draft");
      expect(find(".cc-review-history article:first-of-type").textContent).toContain(zh ? "已停止" : copy.status.stopped);
      expect(sent.textContent).toContain(handoff);
    }
    finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it.each([true, false])("replaces the open brief with the confirmed handoff after refresh, label: %s", async (label) => {
    window.history.replaceState({}, "", "?council=1&review=1&execute=1&lang=en");
    const host = `handoff-${label}`;
    local = councilShot({ op: "snapshot", scopeId: `shot-${host}` }, host);
    await render();
    await tap(".cc-automatic summary");
    await tap(".cc-task[data-tone=queued]");
    expect(find(".cc-answer").textContent).toContain(copy.execution.pending);
    const row = local.briefReviews![0]!;
    row.status = "sent";
    if (!label)
      delete row.label;
    delete local.sessions[1]!.question;
    await refresh();
    const brief = find(".cc-brief");
    expect(brief.textContent).toContain(copy.execution.sent);
    expect(brief.textContent).not.toContain(en.staleQuestion);
    expect(brief.textContent?.includes("Chose: Tests first")).toBe(label);
    expect(container.querySelector(".cc-answer, .cc-option")).toBeNull();
    expect(find(".cc-source").disabled).toBe(false);
    await click(copy.execution.continue);
    expect(mutations()).toEqual([]);
  });

  it("stops an execution before handoff, without sending, and keeps prior tool-free records distinct", async () => {
    window.history.replaceState({}, "", "?council=1&review=1&execute=1&lang=en");
    const host = "stop-execute";
    const scopeId = `shot-${host}`;
    local = councilShot({ op: "snapshot", scopeId }, host);
    send = async (_, input) => (local = councilShot(input, host));
    await render();
    await tap(".cc-automatic summary");
    await tap(".cc-task[data-tone=queued]");
    await click(copy.stop);
    expect(mutations()).toMatchObject([{ input: { op: "stopReview", id: "order-review", scopeId } }]);
    expect(find(".cc-review-result").textContent).toContain(copy.status.stopped);
    expect(find(".cc-review-result").textContent).not.toContain(copy.execution.queued);
    expect(find(".cc-review-result .cc-link").textContent).toContain("Tests first");
    expect(button(en.sendAnswer).disabled).toBe(true);
    local.briefReviews![1]!.execute = false;
    await refresh();
    await settings();
    await open();
    await tap(".cc-review-history summary");
    const sent = find(".cc-review-history article:last-child");
    expect(sent.textContent).toContain(copy.status.sent);
    expect(sent.textContent).not.toContain(copy.execution.sent);
  });

  it("shows real host results and scoped stop/feedback controls; does not infer a rating or retry an uncertain vote", async () => {
    remote.reviewPolicy = off;
    remote.briefReviews = [{ ...review, status: "answered", projectId: "deleted" }, ...(["checking", "unknown", "failed", "manual", "stopped"] as const).map(status => ({ ...review, status, id: status, reason: undefined, selectedId: undefined, label: undefined }))];
    await settings();
    await change(host, peerKey(device));
    await open();
    await tap(".cc-review-history summary");
    const history = find(".cc-review-history");
    expect(history.textContent).toContain("deleted");
    expect(history.textContent).toContain(copy.status.unknown);
    expect(history.querySelectorAll("button[aria-pressed]")).toHaveLength(2);
    expect(mutations()).toEqual([]);
    send = async () => {
      throw new Error("lost");
    };
    await click(copy.good);
    await click(copy.cancel);
    expect(button(copy.good).disabled).toBe(true);
    expect(button(copy.bad).disabled).toBe(true);
    expect(button(copy.cancel).disabled).toBe(true);
    expect(mutations()).toMatchObject([
      { target: "remote", input: { op: "reviewFeedback", id: "brief-id", feedback: "good", scopeId: remote.scopeId } },
      { target: "remote", input: { op: "stopReview", id: "checking", scopeId: remote.scopeId } },
    ]);
    await render({ ...device, control: "standby" }, true, true);
    expect(button(copy.good).disabled).toBe(true);
    expect(button(copy.cancel).disabled).toBe(true);
  });
});

describe("automatic composer", () => {
  const suggestions = () => requests.filter(r => r.input.op === "suggest");
  function enable(view: CouncilSnapshot, suggestion: Partial<CouncilSnapshot["suggestion"]> = {}) {
    view.autoIntent = true;
    view.decider = { enabled: true, revision: 9 };
    view.suggestion = { intent: "delegate", reason: "none", decider: true, alternatives: [], ...suggestion };
  }

  it("keeps local files on their draft until acknowledgment and never gives them to the router or a paired host", async () => {
    enable(local, { projectId: "issue" });
    local.submitAttachments = true;
    pickFiles.mockResolvedValue(["/docs/map.png", "/docs/itinerary.pdf"]);
    await render();
    await click("Attach files");
    await change(text, "Compare the two routes");
    await change(host, peerKey(device));
    expect(container.querySelector(".cc-file-chip")).toBeNull();
    expect(container.querySelector("[aria-label='Attach files']")).toBeNull();
    await change(host, "");
    expect(container.querySelectorAll(".cc-file-chip")).toHaveLength(2);
    const accept = send;
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected" } });
    await click(en.submit.delegate);
    expect(suggestions()).toHaveLength(1);
    expect(JSON.stringify(suggestions())).not.toContain("/docs/");
    expect(mutations()[0]).toMatchObject({ target: "local", input: { op: "submit", projectId: "issue", attachments: [
      { name: "map.png", kind: "image", path: "/docs/map.png" },
      { name: "itinerary.pdf", kind: "file", path: "/docs/itinerary.pdf" },
    ] } });
    expect(container.querySelectorAll(".cc-file-chip")).toHaveLength(2);
    send = accept;
    await click("Remove map.png");
    await click(en.submit.delegate);
    expect(mutations()[1]!.input).toMatchObject({ attachments: [{ name: "itinerary.pdf" }] });
    expect(container.querySelector(".cc-file-chip")).toBeNull();
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
  });

  it("does not restore removed files when text input arrives in the same render batch", async () => {
    local.submitAttachments = true;
    pickFiles.mockResolvedValue(["/docs/guide.pdf"]);
    await render();
    await click("Attach files");
    const editor = find<HTMLTextAreaElement>(text);
    await act(async () => {
      button("Remove guide.pdf").click();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(editor, "Only this text");
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(container.querySelector(".cc-file-chip")).toBeNull();
    await click(en.submit.delegate);
    expect(mutations()[0]!.input).not.toHaveProperty("attachments");
  });

  it("honors explicit discussion and notes without charging on older hosts", async () => {
    local.decider = { enabled: true, revision: 1 };
    await render();
    await change(text, "请只记录这次想法");
    expect(find(".cc-compose .cc-primary").textContent).toBe(en.submit.idea);
    await change(text, "Just discuss possible dates");
    expect(find(".cc-footnote").textContent).toContain(en.steer.noTools);
    await click(en.submit.explore);
    await change(text, "Idea: Plan an outing");
    await click(en.submit.idea);
    expect(mutations().map(r => r.input)).toMatchObject([{ op: "submit", intent: "explore" }, { op: "saveEntry", kind: "idea" }]);
    expect(suggestions()).toHaveLength(0);
    expect(find(".cc-compose .cc-primary").textContent).toBe(en.submit.delegate);
  });

  it("charges only on explicit send, once, with the exact project on the paired host and no references", async () => {
    enable(remote, { reason: "explicit", projectId: "issue" });
    await render();
    await change(host, peerKey(device));
    await composeIn(remote.projects[0]!);
    expect(find(".cc-footnote").textContent).not.toContain(en.intentCost);
    await change(text, "Prepare a draft");
    expect(find(".cc-footnote").textContent).toContain(en.intentCost);
    expect(suggestions()).toEqual([]);
    await click(en.submit.delegate);
    expect(suggestions()).toEqual([{ target: "remote", input: { op: "suggest", automatic: true, deciderRevision: 9, projectId: "issue", text: "Prepare a draft", phase: "implement", intent: "delegate", scopeId: remote.scopeId } }]);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", intent: "delegate", projectId: "issue", text: "Prepare a draft", sessionId: undefined } }]);
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
  });

  it.each(["decider", "local"] as const)("uses the %s decision directly without overwriting a destination draft", async (intake) => {
    enable(local, { intake, intent: "explore", reason: "name", projectId: "issue" });
    local.intake = intake;
    if (intake === "local") {
      local.decider!.enabled = false;
      delete local.suggestion!.decider;
    }
    await render();
    await composeIn(local.projects[0]!);
    await change(text, "Keep the existing draft");
    await click(en.briefs);
    await change(text, "Compare cover styles");
    await click(en.submit.delegate);
    expect(suggestions()).toHaveLength(1);
    expect(suggestions()[0]!.input).toMatchObject({ intake, automatic: true, text: "Compare cover styles" });
    expect(mutations()).toMatchObject([{ input: { op: "submit", intent: "explore", projectId: "issue", sessionId: undefined, model: undefined } }]);
    await composeIn(local.projects[0]!);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep the existing draft");
  });

  it("saves a classified note without starting work or asking for a mode", async () => {
    enable(local, { intent: "idea" });
    await render();
    await change(text, "A trip to the lake");
    await click(en.submit.delegate);
    expect(container.querySelector(intentPicker)).toBeNull();
    expect(mutations()).toMatchObject([{ input: { op: "saveEntry", kind: "idea" } }]);
    expect(suggestions()).toHaveLength(1);
  });

  it("ignores a legacy duty suggestion from an older host and dispatches normally", async () => {
    enable(local, { intent: "duty", projectId: "issue", reason: "name" });
    await render();
    await change(text, "Follow changes in the next issue");
    await click(en.submit.delegate);
    expect(find(".cc-advice").textContent).toContain(en.intentUncertain);
    expect(mutations()).toEqual([]);
    await click(en.intentAdjust);
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ input: { op: "submit", intent: "delegate", projectId: undefined, text: "Follow changes in the next issue" } }]);
    expect(suggestions()).toHaveLength(1);
  });

  it("treats monitoring wording as ordinary dispatch after retiring the care workflow", async () => {
    await render();
    await change(text, "Keep an eye on the print queue");
    expect(find(".cc-compose .cc-primary").textContent).toBe(en.submit.delegate);
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ input: { op: "submit", intent: "delegate", projectId: undefined, text: "Keep an eye on the print queue" } }]);
  });

  it.each(["error", "session", "stale", "ambiguous"])("asks for clarification after %s without guessing or retrying", async (reason) => {
    enable(local);
    inspect = async (view) => {
      if (reason === "error")
        throw new Error("offline");
      if (reason === "stale")
        return { ...view, decider: { enabled: true, revision: 10 } };
      return { ...view, suggestion: { ...view.suggestion!, projectId: "issue", ...(reason === "session" ? { sessionId: "cover" } : { alternatives: ["store"] }) } };
    };
    await render();
    await change(text, "Compare quotes");
    await click(en.submit.delegate);
    expect(find(".cc-advice").textContent).toContain(en.intentUncertain);
    expect(button(en.submit.delegate).disabled).toBe(true);
    expect(mutations()).toEqual([]);
    await click(en.intentAdjust);
    expect(document.activeElement).toBe(find(text));
    expect(find<HTMLTextAreaElement>(text).value).toBe("Compare quotes");
    expect(suggestions()).toHaveLength(1);
    expect(mutations()).toEqual([]);
  });

  it.each(["edit", "cancel", "settings", "project", "host", "snapshot", "park", "draft", "unmount"])("drops a pending check after %s and ignores duplicate sends", async (reason) => {
    enable(local);
    let finish!: (value: CouncilSnapshot) => void;
    inspect = () => new Promise((resolve) => {
      finish = resolve;
    });
    await render();
    await change(text, "Original");
    await click(en.submit.delegate);
    expect(button(en.intentChecking).disabled).toBe(true);
    await act(async () => find(text).dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true, bubbles: true })));
    if (reason === "edit") {
      await change(text, "Updated");
      await change(text, "Original");
    }
    if (reason === "cancel")
      await tap(".cc-compose .cc-link");
    if (reason === "settings")
      await act(async () => latest.setSettings(true));
    if (reason === "project")
      await composeIn(local.projects[1]!);
    if (reason === "host")
      await change(host, peerKey(device));
    if (reason === "snapshot")
      await click("Refresh");
    if (reason === "park")
      await render(device, true, false, true);
    if (reason === "draft")
      latest.book!.clearUnsent();
    if (reason === "unmount")
      await act(async () => root.render(null));
    await act(async () => finish(local));
    expect(mutations()).toEqual([]);
    expect(suggestions()).toHaveLength(1);
  });

  it("never asks Decider to reinterpret an expert choice, restored legacy draft, or pinned conversation", async () => {
    enable(local);
    delete local.sessions[0]!.question;
    local.sessions[0]!.status = "idle";
    await render();
    await openAdvanced();
    await change(`select[aria-label="${en.model}"]`, "studio/editor");
    await change(text, "Make a plan");
    await click(en.submit.delegate);
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(`select[aria-label="${en.sessionLabel}"]`, "cover");
    await change(text, "Continue here");
    await click(en.submit.delegate);
    const key = JSON.stringify(["composer", "", "", "", null, null, null]);
    latest.book!.drafts.set(key, { intent: "explore", text: "Legacy", phase: "plan", model: "", accept: "", refs: [] });
    await click(en.briefs);
    await click(en.submit.explore);
    expect(mutations().map(r => r.input)).toMatchObject([{ model: "studio/editor" }, { sessionId: "cover" }, { intent: "explore", text: "Legacy" }]);
    expect(suggestions()).toEqual([]);
  });

  it("warns about both calls and refuses a response when its destination changes", async () => {
    enable(local, { intent: "explore", reason: "name", projectId: "issue" });
    local.models = ["a", "b"];
    local.policy.mode = "auto";
    local.policy.profiles = local.models.map(model => ({ model, phases: ["implement"], localOnly: false }));
    await render();
    await change(text, "Compare layouts");
    expect(find(".cc-footnote").textContent).toContain(en.intentModelCost);
    local.projects[0]!.paused = true;
    local.projects[0]!.revision++;
    await click(en.submit.delegate);
    expect(container.querySelector(".cc-advice .cc-primary")).toBeNull();
    expect(find(".cc-advice").textContent).toContain(en.intentUncertain);
    expect(mutations()).toEqual([]);
    expect(suggestions()).toHaveLength(1);
  });

  it("does not send a draft already cleared from the host book", async () => {
    enable(local);
    await render();
    await change(text, "Already handled");
    latest.book!.clearUnsent();
    await click(en.submit.delegate);
    expect(suggestions()).toEqual([]);
    expect(mutations()).toEqual([]);
  });

  it("keeps a reference-bearing submission on the selected project and out of automatic suggestions", async () => {
    enable(local);
    await render();
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(text, "Review the article");
    await change(`select[aria-label="${en.references}"]`, "lake");
    expect(find(".cc-footnote").textContent).not.toContain(en.intentCost);
    await click(en.submit.delegate);
    expect(suggestions()).toEqual([]);
    expect(mutations()).toMatchObject([{ input: { op: "submit", projectId: "issue", references: [{ id: "lake" }] } }]);
  });

  it("does not ask for a project or action, even in advanced options", async () => {
    await render();
    expect(button(en.advancedOptions).getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector(".cc-compose select, .cc-routing, .cc-agreement")).toBeNull();
    await openAdvanced();
    expect(container.querySelector(projectPicker)).toBeNull();
    expect(container.querySelector(intentPicker)).toBeNull();
    expect(find(".cc-routing")).toBeDefined();
    await click(en.advancedOptions);
    expect(container.querySelector(".cc-routing")).toBeNull();
    expect(requests.every(r => ["status", "snapshot"].includes(r.input.op))).toBe(true);
  });
});

describe("host-scoped Decider consent and drafting", () => {
  const settings = () => render(device, true, true);
  const suggest = () => requests.filter(r => r.input.op === "suggest");
  const confirmRouting = `Confirm: ${en.suggest}`;

  it.each([
    { lang: "en", terms: ["Automatic mode", "eligible model for new work", "suggestions and automatic selection", "draft excerpt", "candidate model names", "Future platform", "account credits", "default", "fixed", "existing conversation"] },
    { lang: "zh", terms: ["自动选派", "即使你没点", "为新工作选择符合条件的模型", "请求建议和自动选派", "草稿摘录", "候选模型名称", "Future 平台", "账号积分", "默认模型", "固定模型", "已有会话的模型"] },
  ])("explains paid automatic dispatch both before and during $lang consent", async ({ lang, terms }) => {
    local.decider = { enabled: false, revision: 1 };
    try {
      await i18n.changeLanguage(lang);
      await settings();
      await tap(".cc-settings-advanced > summary");
      const hint = find(".cc-decider p").textContent!;
      await click(en.decider.title);
      const consent = find(".cc-decider .cc-panel p").textContent!;
      for (const copy of [hint, consent]) {
        for (const term of terms)
          expect(copy.toLowerCase()).toContain(term.toLowerCase());
      }
      expect(requests.every(r => ["status", "snapshot"].includes(r.input.op))).toBe(true);
    }
    finally {
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  it("hides unsupported controls and keeps host consent separate from model and automatic filing preferences", async () => {
    remote.decider = { enabled: false, revision: 7 };
    remote.autoOrganize = true;
    await settings();
    expect(container.querySelector(".cc-decider")).toBeNull();
    await change(host, peerKey(device));
    await tap(".cc-settings-advanced > summary");
    expect(button(en.decider.title).getAttribute("aria-checked")).toBe("false");
    await click(en.decider.title);
    expect(find(".cc-decider").textContent).toContain("Studio");
    expect(find(".cc-decider").textContent).toContain(en.decider.consent);
    await click("Cancel");
    await click(en.decider.title);
    remote.decider.revision++;
    await click("Refresh");
    expect(find(".cc-decider").textContent).not.toContain(en.decider.consent);
    expect(requests.every(r => ["status", "snapshot"].includes(r.input.op))).toBe(true);
    send = async (view, input) => {
      if (input.op === "setDecider")
        view.decider = { enabled: input.enabled, revision: input.revision + 1 };
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await click(en.decider.title);
    await click(en.decider.enable);
    expect(button(en.decider.title).getAttribute("aria-checked")).toBe("true");
    expect(container.textContent).toContain(en.decider.history);
    await click(en.decider.title);
    expect(button(en.autoOrganize).getAttribute("aria-checked")).toBe("true");
    expect(mutations()).toMatchObject([
      { target: "remote", input: { op: "setDecider", revision: 8, enabled: true, scopeId: remote.scopeId } },
      { target: "remote", input: { op: "setDecider", revision: 9, enabled: false, scopeId: remote.scopeId } },
    ]);
    await click(en.decider.title);
    await render({ ...device, control: "standby" }, true, true);
    expect(button(en.decider.title).disabled).toBe(true);
    expect(container.textContent).not.toContain(en.decider.consent);
  });

  it("warns before automatic model selection but not for pinned models, existing conversations or filing an idea", async () => {
    local.decider = { enabled: true, revision: 3 };
    local.models.push("studio/other", "studio/offline", "studio/review");
    local.policy.mode = "auto";
    local.policy.profiles = [
      { model: "studio/editor", phases: ["implement"], localOnly: false },
      { model: "studio/other", phases: ["implement"], localOnly: false },
      { model: "studio/offline", phases: ["implement"], localOnly: true },
      { model: "studio/review", phases: ["review"], localOnly: false },
    ];
    await settings();
    await tap(".cc-settings-advanced > summary");
    expect(find(".cc-models").textContent).toContain(en.decider.auto);
    await change(".cc-models select", "suggest");
    expect(find(".cc-models").textContent).toContain(en.decider.suggest);
    await render();
    expect(find(".cc-footnote").textContent).toContain(en.decider.dispatch);
    await openAdvanced();
    const picker = `select[aria-label="${en.model}"]`;
    await change(picker, "studio/editor");
    expect(find(".cc-footnote").textContent).not.toContain(en.decider.dispatch);
    await change(picker, "");
    await change(text, "Idea: check prices");
    expect(find(".cc-footnote").textContent).not.toContain(en.decider.dispatch);
    await composeIn(local.projects[0]!);
    await openAdvanced();
    await change(`select[aria-label="${en.sessionLabel}"]`, "ridge");
    expect(find(".cc-footnote").textContent).not.toContain(en.decider.dispatch);
    expect(requests.every(r => ["status", "snapshot"].includes(r.input.op))).toBe(true);
  });

  it("never retries an unconfirmed opt-in, even when a newer revision makes the switch point the other way", async () => {
    local.decider = { enabled: false, revision: 0 };
    send = async () => {
      local.decider = { enabled: true, revision: 1 };
      throw new Error("transport lost");
    };
    await settings();
    await tap(".cc-settings-advanced > summary");
    await click(en.decider.title);
    await click(en.decider.enable);
    expect(button(en.decider.title).disabled).toBe(true);
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "setDecider", revision: 0, enabled: true } }]);
  });

  it("binds the warning to the exact draft, labels improved suggestions, and keeps local fallbacks honest", async () => {
    remote.decider = { enabled: true, revision: 3 };
    remote.suggestion = { decider: true, reason: "name", projectId: "issue", model: "studio/editor", alternatives: [] };
    remote.policy.profiles = [{ model: "studio/editor", phases: ["implement"], localOnly: false }];
    await render();
    await change(host, peerKey(device));
    await openAdvanced();
    await change(text, "first draft");
    await click(en.suggest);
    expect(find(".cc-routing").textContent).toContain("account credits");
    await change(text, "revised draft");
    expect(container.textContent).not.toContain(confirmRouting);
    await click(en.suggest);
    expect(suggest()).toEqual([]);
    await click(confirmRouting);
    expect(suggest()).toMatchObject([{ target: "remote", input: { text: "revised draft" } }]);
    expect(find(".cc-routing").textContent).toContain(en.decider.improved);
    expect(find(".cc-routing").textContent).not.toContain(en.suggestion.name);
    expect(button("Use studio/editor").disabled).toBe(false);
    expect(button("Copy draft to Remote-only project").disabled).toBe(false);
    remote.decider.revision++;
    await click("Refresh");
    expect(find(".cc-routing").textContent).not.toContain(en.decider.improved);
    delete remote.suggestion.decider;
    await click(en.suggest);
    await click(confirmRouting);
    expect(find(".cc-routing").textContent).toContain(en.suggestion.name);
    expect(mutations()).toEqual([]);
  });

  it("accepts a resolved project even when Decider retains the host’s original ambiguous reason", async () => {
    remote.decider = { enabled: true, revision: 4 };
    remote.suggestion = { reason: "ambiguous", decider: true, projectId: "issue", alternatives: [] };
    await render();
    await change(host, peerKey(device));
    await openAdvanced();
    await change(text, "Review both covers");
    await click(en.suggest);
    await click(confirmRouting);
    expect(find(".cc-routing").textContent).toContain(en.decider.improved);
    expect(find(".cc-routing").textContent).not.toContain(en.suggestion.ambiguous);
    await click("Copy draft to Remote-only project");
    expect(find(".cc-footnote").textContent).toContain(remote.projects[0]!.name);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Review both covers");
    expect(mutations()).toEqual([]);
    await click(en.submit.delegate);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "submit", projectId: "issue", text: "Review both covers" } }]);
  });

  it("does not trust a Decider label to override model eligibility, membership, consent revision or approvals", async () => {
    local.decider = { enabled: true, revision: 1 };
    const route = { decider: true, reason: "none" as const, projectId: "issue", model: "studio/editor", alternatives: [] };
    await render();
    await openAdvanced();
    await change(text, "private draft");
    for (const patch of [
      { suggestion: { ...route, model: "missing" } },
      { suggestion: { ...route, sessionId: "cover" } },
      { suggestion: { ...route, sessionId: "search" } },
      { suggestion: { ...route, projectId: "missing" } },
      { decider: { enabled: false, revision: 2 } },
      { policy: { ...local.policy, profiles: [{ model: route.model, phases: ["review" as const], localOnly: false }] } },
      { policy: { ...local.policy, profiles: [{ model: route.model, phases: ["implement" as const], localOnly: true }] } },
    ]) {
      inspect = async view => ({ ...view, suggestion: route, ...patch });
      await click(en.suggest);
      await click(confirmRouting);
      expect(find(".cc-routing [role=alert]").textContent).toBe(en.conflict);
      expect(find(".cc-routing").textContent).not.toContain(en.decider.improved);
    }
    expect(mutations()).toEqual([]);
  });
});

describe("history discovery", () => {
  function scan(state: CouncilDiscovery["state"], overrides: Partial<CouncilDiscovery> = {}): CouncilDiscovery {
    return { state, generation: state === "new" ? "" : "g1", processed: 7, total: 16, messages: 81, failed: 1, partial: 2, excluded: 3, count: 0, stale: 0, page: 0, pages: 0, groups: [], ...overrides };
  }
  const scans = () => requests.filter(r => r.input.op === "discoverProjects");
  const advance = (ms: number) => act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  const group = (name: string): CouncilDiscovery["groups"][number] => ({ name, sessions: [
    { id: name, title: `Notes for ${name}`, submitStamp: "idle-version", updatedAtMs: 123, status: "idle" as const, cwd: "" },
    { id: `busy-${name}`, title: "Active work", updatedAtMs: 456, status: "running" as const, cwd: "" },
  ] });
  beforeEach(() => {
    vi.useFakeTimers();
    localStorage.removeItem(councilTourKey);
  });

  async function openProjects(view = local) {
    localStorage.setItem(councilTourKey, "1");
    await render();
    if (view === remote)
      await change(host, peerKey(device));
    await click(en.projects);
  }
  const confirmFind = `Confirm: ${en.manual.find}`;
  const nameInput = ".cc-create-project [name=name]";

  it("promotes session ideas only until the first project exists", async () => {
    const first = local.projects[0]!;
    local.projects = [];
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [group("Guide")] });
    await openProjects();
    expect(find(".cc-ideas").textContent).toContain("Guide");
    expect(container.querySelector(".cc-heading [aria-expanded]")).toBeNull();
    local.projects = [first];
    await click(en.refresh);
    const toggle = button(en.start.ideas);
    expect(toggle.closest(".cc-heading")).not.toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector(".cc-discovery, .cc-ideas")).toBeNull();
    const requests = scans().length;
    await click(en.start.ideas);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(find(".cc-ideas").textContent).toContain("Guide");
    await click(en.start.ideas);
    expect(container.querySelector(".cc-discovery, .cc-ideas")).toBeNull();
    expect(find(".cc-projects").textContent).toContain(first.name);
    expect(scans()).toHaveLength(requests);
  });

  it("sorts the project list locally by activity, name or size without changing which project opens", async () => {
    const [large, small] = local.projects;
    large!.name = "Atlas";
    small!.name = "Zinnia";
    local.projects.push({ ...small!, id: "empty", name: "Map", sessionIds: [] });
    local.sessions.find(item => item.id === "search")!.updatedAtMs += 5000;
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [group("Guide")] });
    await openProjects();
    const names = () => [...container.querySelectorAll(".cc-projects > button h2")].map(node => node.textContent);
    const sort = ".cc-project-sort select";
    expect(names()).toEqual(["Zinnia", "Atlas", "Map"]);
    expect(find<HTMLSelectElement>(sort).value).toBe("recent");
    expect(find(".cc-project-sort").textContent).toContain("Sort by");
    expect(container.querySelector(".cc-ideas")).toBeNull();
    await click(en.start.ideas);
    expect(find(".cc-projects").compareDocumentPosition(find(".cc-ideas")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await change(sort, "name");
    expect(names()).toEqual(["Atlas", "Map", "Zinnia"]);
    await change(sort, "size");
    expect(names()).toEqual(["Atlas", "Zinnia", "Map"]);
    await tap(".cc-projects > button");
    expect(find(".cc-detail h1").textContent).toBe("Atlas");
    await click(en.back);
    expect(find<HTMLSelectElement>(sort).value).toBe("size");
    await change(sort, "recent");
    expect(names()).toEqual(["Zinnia", "Atlas", "Map"]);
    expect(mutations()).toEqual([]);
  });

  it("shows only the empty result, not the host's scan counters or selection rules", async () => {
    local.discovery = scan("ready", { failed: 0, total: 7, eligible: 2, minNewSessions: 3 });
    await openProjects();
    await click(en.start.ideas);
    const summary = find(".cc-discovery");
    expect(summary.textContent).toContain(en.scan.empty);
    expect(summary.textContent).not.toMatch(/\d|sampled|excluded|usable/i);
    expect(summary.querySelector(".cc-warn, progress")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it("distinguishes unreadable sessions from samples, without guessing eligibility or a minimum for older hosts", async () => {
    local.discovery = scan("ready");
    await openProjects();
    await click(en.start.ideas);
    expect(find(".cc-discovery .cc-warn").textContent).toBe(en.scan.incomplete);
    expect(find(".cc-discovery").textContent).not.toMatch(/usable|at least 3/);
  });

  it.each([undefined, "issue"])("does not label a stale page as empty: %s", async (targetId) => {
    local.discovery = scan("ready", { stale: 1, targetId, failed: 0, count: 1, minNewSessions: 3 });
    await openProjects();
    await click(en.start.ideas);
    const summary = find(".cc-discovery").textContent;
    expect(summary).toContain(en.scan.stale);
    for (const term of [en.scan.none, en.scan.empty, "at least 3"])
      expect(summary).not.toContain(term);
  });

  it("accepts a reviewed single-chat workspace without lowering the general minimum", async () => {
    local.discovery = scan("ready", { count: 1, pages: 1, minNewSessions: 3, groups: [{ ...group("Cedar"), minNewSessions: 1 }] });
    await openProjects();
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    expect(button("Create project (1)").disabled).toBe(false);
  });

  it("reviews just one suggestion at a time and counts only distinct eligible conversations toward initial creation", async () => {
    const first = group("Guide");
    const source = first.sessions[0]!;
    first.sessions.push({ ...source }, { ...source, id: "b", title: "Second" }, { ...source, id: "c", title: "Third" });
    const project = local.projects[0]!;
    const append = { ...group(project.name), projectId: project.id, projectRevision: project.revision, generation: "g1" };
    local.discovery = scan("ready", { count: 2, pages: 1, minNewSessions: 3, groups: [first, append] });
    await openProjects();
    await click(en.start.ideas);
    const toggle = ".cc-idea-toggle";
    expect(container.querySelector(".cc-idea input")).toBeNull();
    expect(find(toggle).textContent).toContain("3");
    expect(find(toggle).getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector(".cc-discovery .cc-counts")).toBeNull();
    expect(find(".cc-discovery").textContent).toContain(en.scan.incomplete);
    await tap(toggle);
    expect(container.querySelectorAll(".cc-idea input[type=checkbox]:enabled")).toHaveLength(3);
    await change(".cc-idea input", "Road trip");
    await tap(".cc-idea input[type=checkbox]");
    await change(".cc-project-sort select", "name");
    await click(en.refresh);
    expect(button("Create project (2)").disabled).toBe(true);
    expect(find(".cc-idea").textContent).toContain("at least 3");
    await tap(".cc-idea:nth-child(2) .cc-idea-toggle");
    expect(container.querySelectorAll(`${toggle}[aria-expanded=true]`)).toHaveLength(1);
    expect(container.querySelector(".cc-idea input:not([type=checkbox])")).toBeNull();
    expect(button(`Add to ${project.name} (1)`).disabled).toBe(false);
    await tap(toggle);
    expect(find<HTMLInputElement>(".cc-idea input").value).toBe("Road trip");
    expect(find<HTMLInputElement>(".cc-idea input[type=checkbox]").checked).toBe(false);
    await tap(".cc-idea input[type=checkbox]");
    await click("Create project (3)");
    await tap(toggle);
    await tap(toggle);
    expect(container.textContent).not.toContain("Confirm: Create project");
    expect(mutations()).toEqual([]);
    await click("Create project (3)");
    await click("Confirm: Create project (3)");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "createFromSessions", name: "Road trip", sessions: [{ id: "Guide" }, { id: "b" }, { id: "c" }] } }]);
  });

  it("treats an assignment-only revision as eligible for project creation", async () => {
    const idea = group("Guide");
    idea.sessions = [{ id: "Guide", title: "Notes for Guide", assignStamp: "assign-version", updatedAtMs: 123, status: "idle" as const, cwd: "" }];
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [idea] });
    await openProjects();
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    expect(container.querySelectorAll(".cc-idea input[type=checkbox]:enabled")).toHaveLength(1);
    expect(button("Create project (1)").disabled).toBe(false);
    await click("Create project (1)");
    await click("Confirm: Create project (1)");
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "createFromSessions", name: "Guide", sessions: [{ id: "Guide", stamp: "assign-version" }] } }]);
  });

  it("blocks conflicting session versions instead of submitting a duplicate or picking a version", async () => {
    const idea = group("Guide");
    idea.sessions.push({ ...idea.sessions[0]!, status: "idle" as const, submitStamp: "different" });
    remote.discovery = scan("ready", { count: 1, pages: 1, groups: [idea] });
    await openProjects(remote);
    await click(en.start.ideas);
    expect(find(".cc-idea").textContent).toContain(en.scan.changed);
    await tap(".cc-idea-toggle");
    expect(button("Create project (1)").disabled).toBe(true);
    expect(mutations()).toEqual([]);
  });

  it("creates an empty project on the paired host without scanning, then looks for history only on confirmation", async () => {
    remote.decider = { enabled: false, revision: 0 };
    remote.discovery = scan("skipped");
    remote.autoOrganize = false;
    send = async (view, input) => {
      if (input.op === "saveProject") {
        const { name, description, goal, brief, paused } = input;
        view.projects.push({ id: "fresh", name, description, goal, brief, paused, sessionIds: [], revision: 1, participation: "decisions" });
      }
      return { ...view, receipt: { requestId: input.requestId, status: "saved", entryId: "fresh" } };
    };
    await openProjects(remote);
    await click(en.manual.new);
    await change(nameInput, "  ");
    expect(button(en.manual.create).disabled).toBe(true);
    await change(nameInput, " remote-ONLY project ");
    expect(find(".cc-create-project [role=alert]").textContent).toBe(en.start.taken);
    await act(async () => {
      find(".cc-create-project").dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    expect(mutations()).toEqual([]);
    await change(nameInput, " Highlands ");
    expect(container.querySelector(".cc-create-project [name=goal]")).toBeNull();
    await change(".cc-create-project [name=description]", "Trail survey");
    await click(en.manual.create);
    expect(mutations()).toEqual([{ target: "remote", input: { op: "saveProject", scopeId: remote.scopeId, requestId: expect.any(String), name: "Highlands", goal: "", description: "Trail survey", brief: "", paused: false } }]);
    expect(Object.keys(mutations()[0]!.input)).not.toContain("revision");
    expect(Object.keys(mutations()[0]!.input)).not.toContain("id");
    expect(find(".cc-detail h1").textContent).toBe("Highlands");
    expect(find(".cc-related").textContent).toContain(en.manual.future);
    expect(scans()).toEqual([]);
    await click(en.manual.find);
    expect(find(".cc-related").textContent).toContain(en.manual.replace);
    expect(container.textContent).not.toContain(en.scan.notice);
    expect(scans()).toEqual([]);
    const idea = { ...group("Highlands"), projectId: "fresh", projectRevision: 1, generation: "g2" };
    discover = async (view, input) => ({ ...view, discovery: scan(input.action === "restart" ? "running" : "ready", { generation: "g2", targetId: "fresh", count: 1, pages: 1, groups: input.action === "restart" ? [] : [idea] }) });
    await click(confirmFind);
    expect(find(".cc-generating").textContent).toContain("Highlands");
    await advance(1000);
    expect(scans()).toEqual([
      { target: "remote", input: { op: "discoverProjects", scopeId: remote.scopeId, action: "restart", generation: "g1", projectId: "fresh", projectRevision: 1 } },
      { target: "remote", input: { op: "discoverProjects", scopeId: remote.scopeId, action: "poll", generation: "g2", page: 0 } },
    ]);
    expect(find("nav [aria-current]").textContent).toBe(en.projects);
    expect(container.querySelector(".cc-detail")).toBeNull();
    expect(find(".cc-discovery h2").textContent).toContain("Highlands");
    expect(find(".cc-discovery").compareDocumentPosition(find(".cc-projects")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await tap(".cc-idea-toggle");
    expect(find(".cc-idea").textContent).toContain("Notes for Highlands");
    await click("Add to Highlands (1)");
    expect(mutations()).toHaveLength(1);
    await click("Confirm: Add to Highlands (1)");
    expect(mutations()[1]).toMatchObject({ target: "remote", input: { op: "createFromSessions", projectId: "fresh", projectRevision: 1, generation: "g2", sessions: [{ id: "Highlands", stamp: "idle-version" }] } });
  });

  it("keeps the manual form on refusal, locks lost saves and never navigates over another page on a late receipt", async () => {
    local.decider = { enabled: false, revision: 0 };
    local.discovery = scan("skipped");
    await openProjects();
    await click(en.manual.new);
    await click(en.cancel);
    expect(container.querySelector(nameInput)).toBeNull();
    await click(en.manual.new);
    await change(nameInput, "A private project");
    send = async (view, input) => ({ ...view, receipt: { requestId: input.requestId, status: "rejected" } });
    await click(en.manual.create);
    expect(find<HTMLInputElement>(nameInput).value).toBe("A private project");
    let resolve!: (view: CouncilSnapshot) => void;
    send = () => new Promise(done => resolve = done);
    await click(en.manual.create);
    expect(button(en.manual.create).disabled).toBe(true);
    await click(en.briefs);
    const input = mutations()[1]!.input;
    if ("requestId" in input)
      await act(async () => resolve({ ...local, receipt: { requestId: input.requestId, status: "saved", entryId: "issue" } }));
    expect(find("nav [aria-current]").textContent).toBe(en.briefs);
    expect(container.querySelector(".cc-detail")).toBeNull();
    await click(en.projects);
    await click(en.manual.new);
    await change(nameInput, "An uncertain save");
    send = async () => {
      throw new Error("lost");
    };
    await click(en.manual.create);
    expect(button(en.manual.create).disabled).toBe(true);
    expect(JSON.stringify(localStorage)).not.toContain("An uncertain save");
    expect(mutations()).toHaveLength(3);
  });

  it("leaves filing to the host without a manual search row or a rescan on project open", async () => {
    local.decider = { enabled: true, revision: 2 };
    local.autoOrganize = true;
    local.discovery = scan("ready");
    await openProjects();
    const initial = scans();
    await openProject();
    await click(en.refresh);
    expect(find(".cc-detail").textContent).not.toContain(en.manual.find);
    expect(container.querySelector(".cc-related")).toBeNull();
    expect(scans()).toEqual(initial);
    expect(mutations()).toEqual([]);
  });

  it("does not expose new actions to older hosts and respects pause, revision, automatic filing and read-only state", async () => {
    await openProjects();
    expect(container.querySelector(".cc-new-project")).toBeNull();
    await tap(".cc-projects > button");
    expect(container.querySelector(".cc-related")).toBeNull();
    remote.decider = { enabled: true, revision: 2 };
    remote.autoOrganize = true;
    remote.discovery = scan("skipped");
    await change(host, peerKey(device));
    await click(en.projects);
    await openProject(remote.projects[0]);
    expect(container.querySelector(".cc-related")).toBeNull();
    remote.autoOrganize = false;
    await click(en.refresh);
    await click(en.manual.find);
    expect(find(".cc-related").textContent).toContain(en.scan.notice);
    remote.projects[0]!.revision++;
    await click(en.refresh);
    expect(container.textContent).not.toContain(confirmFind);
    remote.projects[0]!.paused = true;
    await click(en.refresh);
    expect(button(en.manual.find).disabled).toBe(true);
    remote.projects[0]!.paused = false;
    await click(en.refresh);
    await render({ ...device, control: "standby" });
    expect(button(en.manual.find).disabled).toBe(true);
    await click(en.back);
    expect(button(en.manual.new).disabled).toBe(true);
    expect(scans()).toEqual([]);
  });

  it("asks before first Decider use or a broad rescan and reports an empty scoped page after a refresh race", async () => {
    local.discovery = scan("new");
    local.decider = { enabled: true, revision: 1 };
    await render(device, true, true);
    await render();
    await advance(3000);
    expect(scans()).toEqual([]);
    expect(find(".cc-generating").textContent).toContain(en.scan.notice);
    expect(find(".cc-generating").querySelector(".cc-landscape")).toBeNull();
    discover = async view => ({ ...view, discovery: scan("ready") });
    await click(en.scan.start);
    expect(scans()[0]!.input).toStrictEqual({ op: "discoverProjects", scopeId: local.scopeId, action: "start", generation: "" });
    await openProject();
    await click(en.manual.find);
    let resolve!: (view: CouncilSnapshot) => void;
    discover = () => new Promise(done => resolve = done);
    await click(confirmFind);
    local.discovery = scan("ready", { targetId: "issue", generation: "g2" });
    await click(en.refresh);
    await act(async () => resolve(local));
    discover = async view => view;
    await advance(1000);
    expect(find(".cc-discovery").textContent).toContain(en.scan.none);
    expect(find(".cc-discovery h2").textContent).toContain(local.projects[0]!.name);
    expect(scans().filter(({ input }) => "action" in input && input.action === "restart")).toHaveLength(1);
    await click(en.scan.restart);
    expect(scans().pop()?.input).toMatchObject({ action: "poll" });
    discover = async view => ({ ...view, discovery: scan("ready", { generation: "g3" }) });
    await click(`Confirm: ${en.scan.restart}`);
    expect(scans().pop()?.input).toEqual({ op: "discoverProjects", scopeId: local.scopeId, action: "restart", generation: "g2" });
    expect(find(".cc-discovery").textContent).toContain(en.scan.empty);
  });

  it.each(["en", "zh"])("opens the %s discovery shot at first use or ready for a rescan", async (lang) => {
    const original = window.location.href;
    try {
      await i18n.changeLanguage(lang);
      window.history.replaceState({}, "", `?council=1&chatDemo=1&lang=${lang}&flashScan=1`);
      const shotHost = `flash-${lang}`;
      const request = { op: "snapshot", scopeId: `shot-${shotHost}` } as const;
      local = councilShot(request, shotHost);
      discover = async (_, input) => councilShot(input, shotHost);
      await render();
      const notice = i18n.t("council:scan.historyNotice");
      expect(notice).toMatch(/two conversations per project|每个项目最多两段会话/);
      expect(find(".cc-generating").textContent).toContain(notice);
      expect(find(".cc-generating").textContent).not.toMatch(/DeepSeek|Flash|Future|Decider|\d/);
      expect(notice).toMatch(/Charges|费用/);
      expect(notice).toMatch(/existing project names|已有项目名/);
      expect(notice).toMatch(/private information|私密内容/);
      expect(scans()).toHaveLength(0);
      await tap(".cc-generating .cc-primary");
      expect(find(".cc-discovery h2").textContent).toContain("5");
      expect(container.querySelectorAll(".cc-idea")).toHaveLength(5);
      expect(find(".cc-idea-toggle").textContent).toMatch(/FutureOS93/);
      expect(find(".cc-discovery").textContent).not.toMatch(/Flash|Decider|模型|model|采样|排除/);
      expect(find("nav [aria-current]").textContent).toBe(i18n.t("council:projects"));
      expect(find(".cc-ideas-toggle").getAttribute("aria-expanded")).toBe("true");
      expect(find(".cc-ideas").compareDocumentPosition(find(".cc-projects")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      window.history.replaceState({}, "", `?council=1&chatDemo=1&lang=${lang}&flashScan=ready`);
      local = councilShot(request, shotHost);
      expect(local.addSuggestedProjects).toBe(true);
      expect(local.discovery).toMatchObject({ state: "ready", method: "defaultModel", pages: 2 });
      await tap(".cc-discovery .cc-sub");
      expect(find(".cc-discovery").textContent).toContain(notice);
      find(".cc-scroll").scrollTop = 400;
      await tap(".cc-discovery .cc-primary");
      expect(find(".cc-scroll").scrollTop).toBe(0);
      expect(find(".cc-ideas-toggle").getAttribute("aria-expanded")).toBe("true");
      expect(find(".cc-ideas").compareDocumentPosition(find(".cc-projects")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(scans().map(r => r.input)).toMatchObject([{ action: "start", discoveryRevision: 1, includeProjectNames: true, includeProjectHistory: true }, { action: "poll", page: 1 }, { action: "restart", discoveryRevision: 1, includeProjectNames: true, includeProjectHistory: true }, { action: "poll", page: 1 }]);
    }
    finally {
      window.history.replaceState({}, "", original);
      await act(async () => {
        await i18n.changeLanguage("en");
      });
    }
  });

  async function openReadyShot() {
    const original = window.location.href;
    const shotHost = randomUUID();
    try {
      window.history.replaceState({}, "", "?council=1&lang=en&flashScan=ready");
      local = councilShot({ op: "snapshot", scopeId: `shot-${shotHost}` }, shotHost);
      discover = async (_, input) => councilShot(input, shotHost);
      await openProjects();
      await click(en.start.ideas);
    }
    finally {
      window.history.replaceState({}, "", original);
    }
  }

  it("dismisses every batch by original name, not the edited title or selection, then reloads the list", async () => {
    const original = window.location.href;
    const shotHost = randomUUID();
    try {
      window.history.replaceState({}, "", "?council=1&lang=en&flashScan=ready");
      local = councilShot({ op: "snapshot", scopeId: `shot-${shotHost}` }, shotHost);
      const { projects, sessions } = local;
      discover = async (_, input) => councilShot(input, shotHost);
      send = async (_, input) => {
        local = councilShot(input, shotHost);
        return local;
      };
      await openProjects();
      await click(en.start.ideas);
      expect(container.querySelectorAll(".cc-idea-toggle[aria-expanded=false]")).toHaveLength(5);
      await click("Remove suggestion: City walks");
      expect(find(".cc-idea:nth-child(2)").textContent).toContain("“City walks”");
      expect(container.querySelector(".cc-idea-review")).toBeNull();
      expect(mutations()).toEqual([]);
      await click(en.cancel);
      await tap(".cc-idea-toggle");
      expect(find(".cc-idea").textContent).not.toContain("Mobile experience · Remote connections");
      await change(".cc-idea input", "Renamed");
      await tap(".cc-idea input[type=checkbox]");
      await tap(".cc-idea-toggle");
      await click("Remove suggestion: Renamed");
      expect(find(".cc-idea").textContent).toContain("Existing projects and conversations won’t change.");
      expect(mutations()).toEqual([]);
      await click(`Confirm: ${en.scan.dismiss}`);
      expect(mutations()).toStrictEqual([{ target: "local", input: { op: "dismissSuggestion", name: "FutureOS", generation: "spring", scopeId: local.scopeId, requestId: expect.any(String) } }]);
      await advance(1000); // The board refresh may supersede the initial page read.
      expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (4)");
      expect(find(".cc-ideas").textContent).not.toContain("FutureOS");
      expect(latest.snapshot).toMatchObject({ projects, sessions });
      expect(latest.book?.pending.size).toBe(0);
    }
    finally {
      window.history.replaceState({}, "", original);
    }
  });

  it("requires a current, supported suggestion and fences adds behind a lost dismissal", async () => {
    const idea = { ...group("Alpine"), generation: "g1" };
    local.discovery = scan("ready", { pages: 1, count: 1, groups: [idea] });
    await openProjects();
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    const dismiss = "Remove suggestion: Alpine";
    expect(container.querySelector(`[aria-label="${dismiss}"]`)).toBeNull();
    local.canDismissSuggestions = true;
    local.discovery.stale = 1;
    await click(en.refresh);
    expect(button(dismiss).disabled).toBe(true);
    local.discovery.stale = 0;
    await click(en.refresh);
    await click(dismiss);
    idea.generation = local.discovery.generation = "g2";
    await click(en.refresh);
    expect(container.textContent).not.toContain(`Confirm: ${en.scan.dismiss}`);
    await tap(".cc-idea-toggle");
    await click(dismiss);
    send = async () => {
      throw new Error("lost");
    };
    await click(`Confirm: ${en.scan.dismiss}`);
    await advance(16000);
    expect(button(dismiss).disabled).toBe(true);
    expect(button("Create project (1)").disabled).toBe(true);
    expect(JSON.stringify(localStorage)).not.toContain("Alpine");
    expect(mutations()).toHaveLength(1);
  });

  it("checks host permission and revision again before deleting a filed project with conversations", async () => {
    const project = remote.projects[0]!;
    await openProjects(remote);
    await openProject(project);
    expect(button(en.removeProject).disabled).toBe(true);
    project.detachable = true;
    await click(en.refresh);
    await click(en.removeProject);
    expect(find(".cc-detail").textContent).toContain("Conversations and files are kept.");
    expect(find(".cc-detail").textContent).toContain("project grouping and project memory");
    project.revision++;
    await click(en.refresh);
    expect(container.textContent).not.toContain(`Confirm: ${en.removeProject}`);
    await click(en.removeProject);
    delete project.detachable;
    await click(en.refresh);
    expect(button(en.removeProject).disabled).toBe(true);
    expect(mutations()).toEqual([]);
    project.detachable = true;
    await click(en.refresh);
    await click(en.removeProject);
    await click(`Confirm: ${en.removeProject}`);
    expect(mutations()).toStrictEqual([{ target: "remote", input: { op: "removeFiledProject", projectId: project.id, revision: project.revision, scopeId: remote.scopeId, requestId: expect.any(String) } }]);
    expect(latest.book?.pending.size).toBe(0);
    expect(container.querySelector(".cc-detail")).toBeNull();
  });

  it("confirms all merged projects once with edited names and only the checked sessions, fencing ambiguous receipts", async () => {
    await openReadyShot();
    expect(scans().map(r => r.input)).toStrictEqual([0, 1].map(page => ({ op: "discoverProjects", scopeId: local.scopeId, action: "poll", page, generation: "spring" })));
    expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (5)");
    expect(container.querySelectorAll(".cc-idea")).toHaveLength(5);
    expect(find(".cc-idea-toggle").textContent).toBe("FutureOS93 conversations");
    await click(en.scan.addAll);
    expect(find(".cc-discovery").textContent).toContain("5 projects with 136 conversations");
    await tap(".cc-idea-toggle");
    await change(".cc-idea input", " City walks ");
    expect(button(en.scan.addAll).disabled).toBe(true);
    await change(".cc-idea input", "  My workspace  ");
    await tap(".cc-idea input[type=checkbox]");
    await tap(".cc-idea-toggle");
    await click(en.scan.addAll);
    expect(find(".cc-discovery").textContent).toContain("5 projects with 135 conversations");
    expect(mutations()).toHaveLength(0);
    send = async () => {
      throw new Error("lost");
    };
    discover = async view => ({ ...view, discovery: scan("ready", { pages: 1, count: 1, groups: [{ ...group("Lake"), generation: "g1" }] }) });
    await click(`Confirm: ${en.scan.addAll}`);
    const request = mutations()[0]!.input;
    if (request.op !== "addSuggestedProjects")
      throw new Error(request.op);
    expect(request.generation).toBe("spring");
    expect(request.groups.map(g => g.name)).toEqual(["My workspace", "City walks", "Studio website", "Reading club", "Field recordings"]);
    expect(request.groups[0]!.sessions).toEqual(Array.from({ length: 92 }, (_, i) => ({ id: `FutureOS-${i + 2}`, stamp: `FutureOS-${i + 2}-v1` })));
    expect(JSON.stringify(localStorage)).not.toMatch(/My workspace|FutureOS-2|City walks/);
    await advance(16000);
    expect(button(en.scan.addAll).disabled).toBe(true);
    await tap(".cc-idea-toggle");
    expect(button("Create project (1)").disabled).toBe(true);
    expect(mutations()).toHaveLength(1);
  });

  it("adds only selected suggestions with the reviewed title and checked conversations", async () => {
    await openReadyShot();
    expect(container.querySelector(".cc-idea input")).toBeNull();
    await tap(".cc-idea-toggle");
    await change(".cc-idea input", " Field notes ");
    await tap(".cc-idea input[type=checkbox]");
    await click(en.scan.select);
    expect(container.querySelectorAll(".cc-idea input[type=checkbox]")).toHaveLength(5);
    expect(container.querySelector(".cc-idea-review")).toBeNull();
    expect(button(en.scan.addSelected).disabled).toBe(true);
    expect(button(en.scan.dismissSelected).disabled).toBe(true);
    await click(en.scan.selectAll);
    expect(container.querySelectorAll(".cc-idea input:checked")).toHaveLength(5);
    await click(en.scan.clearSelection);
    await tap(".cc-idea label");
    await tap(".cc-idea:nth-child(3) input");
    await click(en.scan.addSelected);
    expect(find(".cc-discovery").textContent).toContain("2 projects with 104 conversations");
    expect(mutations()).toEqual([]);
    await click(`Confirm: ${en.scan.addSelected}`);
    expect(mutations()).toHaveLength(1);
    const input = mutations()[0]!.input;
    if (input.op !== "addSuggestedProjects")
      throw new Error(input.op);
    expect(input.groups.map(g => g.name)).toEqual(["Field notes", "Studio website"]);
    expect(input.groups[0]!.sessions).toHaveLength(92);
    expect(input.groups[0]!.sessions[0]!.id).toBe("FutureOS-2");
    expect(container.querySelector(".cc-idea label.cc-idea-toggle")).toBeNull();
  });

  it("deletes selected suggestions by original name, invalidates changed confirmations and fences a lost receipt", async () => {
    local.addSuggestedProjects = local.canDismissMultipleSuggestions = true;
    const groups = ["FutureOS", "Guide", "Map", "Reading club"].map(name => ({ ...group(name), generation: "g1" }));
    local.discovery = scan("ready", { groups, count: groups.length, pages: 1 });
    await openProjects();
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    await change(".cc-idea input", "Renamed");
    await click(en.scan.select);
    await tap(".cc-idea input");
    await click(en.scan.dismissSelected);
    expect(find(".cc-discovery").textContent).toContain("Delete 1 suggestion?");
    await tap(".cc-idea:nth-child(4) label");
    expect(find(".cc-discovery").textContent).not.toContain("Confirm: Delete");
    await click(en.scan.dismissSelected);
    expect(find(".cc-discovery").textContent).toContain("Delete 2 suggestions? Existing projects and conversations won’t change.");
    await tap(".cc-discovery .cc-row > .cc-row button:last-child");
    expect(mutations()).toEqual([]);
    expect(container.querySelectorAll(".cc-idea input:checked")).toHaveLength(2);
    send = async () => {
      throw new Error("lost");
    };
    await click(en.scan.dismissSelected);
    await click(`Confirm: ${en.scan.dismissSelected}`);
    expect(mutations()).toStrictEqual([{ target: "local", input: { op: "dismissSuggestions", names: ["FutureOS", "Reading club"], generation: "g1", scopeId: local.scopeId, requestId: expect.any(String) } }]);
    await advance(16000);
    expect(button(en.scan.addSelected).disabled).toBe(true);
    expect(button(en.scan.dismissSelected).disabled).toBe(true);
    expect(JSON.stringify(localStorage)).not.toMatch(/Renamed|Reading club/);
    expect(mutations()).toHaveLength(1);
  });

  it("does not send bulk deletion to an older host or carry selection across scans", async () => {
    remote.addSuggestedProjects = remote.canDismissSuggestions = true;
    const groups = ["Lake", "Guide"].map(name => ({ ...group(name), generation: "g1" }));
    remote.discovery = scan("ready", { groups, count: 2, pages: 1 });
    await openProjects(remote);
    await click(en.start.ideas);
    await click(en.scan.select);
    await tap(".cc-idea input");
    expect(find(".cc-discovery").textContent).not.toContain(en.scan.dismissSelected);
    await tap(".cc-discovery button:last-child");
    await click(en.scan.select);
    expect(container.querySelector(".cc-idea input:checked")).toBeNull();
    await click(en.scan.selectAll);
    await click(en.scan.addSelected);
    for (const idea of groups)
      idea.generation = "g2";
    remote.discovery.generation = "g2";
    await click(en.refresh);
    expect(container.querySelector(".cc-idea input")).toBeNull();
    expect(find(".cc-discovery").textContent).not.toContain("Confirm: Add");
    expect(mutations()).toEqual([]);
  });

  it("adds one large merged suggestion atomically without adding its siblings", async () => {
    await openReadyShot();
    await tap(".cc-idea-toggle");
    expect(container.querySelectorAll(".cc-idea input[type=checkbox]:checked")).toHaveLength(93);
    await click("Create project (93)");
    expect(mutations()).toHaveLength(0);
    await click("Confirm: Create project (93)");
    expect(mutations()).toMatchObject([{ input: { op: "addSuggestedProjects", generation: "spring", groups: [{ name: "FutureOS", sessions: expect.any(Array) }] } }]);
    const input = mutations()[0]!.input;
    expect(input.op === "addSuggestedProjects" && input.groups[0]?.sessions).toHaveLength(93);
  });

  it("requires capability, versioned groups, a valid project and enough checked conversations to add all", async () => {
    const project = remote.projects[0]!;
    const idea = group("Guide");
    idea.sessions.push({ ...idea.sessions[0]!, id: "second" }, { ...idea.sessions[0]!, id: "third" });
    const append = { ...group(project.name), projectId: project.id, projectRevision: project.revision, generation: "g1" };
    remote.discovery = scan("ready", { minNewSessions: 3, count: 2, pages: 1, groups: [idea, append] });
    await openProjects(remote);
    await click(en.start.ideas);
    expect(container.textContent).not.toContain(en.scan.addAll);
    remote.addSuggestedProjects = true;
    await click(en.refresh);
    expect(container.textContent).not.toContain(en.scan.addAll);
    remote.discovery.groups[0]!.generation = "g1";
    await click(en.refresh);
    expect(button(en.scan.addAll).disabled).toBe(false);
    await tap(".cc-idea-toggle");
    await tap(".cc-idea input[type=checkbox]");
    expect(button(en.scan.addAll).disabled).toBe(true);
    await tap(".cc-idea input[type=checkbox]");
    await click(en.scan.addAll);
    project.paused = true;
    await click(en.refresh);
    expect(button(en.scan.addAll).disabled).toBe(true);
    project.paused = false;
    remote.discovery.stale = 1;
    await click(en.refresh);
    expect(button(en.scan.addAll).disabled).toBe(true);
    remote.discovery.stale = 0;
    await click(en.refresh);
    await click(en.scan.addAll);
    await click(`Confirm: ${en.scan.addAll}`);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "addSuggestedProjects", generation: "g1", groups: [{ name: "Guide" }, { projectId: project.id, projectRevision: project.revision, sessions: [{ id: project.name, stamp: "idle-version" }] }] } }]);
  });

  it("rejects a changed generation mid-collection and never retries a paid start or shows a partial result", async () => {
    local.defaultDiscovery = local.addSuggestedProjects = true;
    local.decider = { enabled: true, revision: 2 };
    local.discovery = scan("new");
    discover = async (view, input) => ({ ...view, discovery: scan("ready", { generation: input.page ? "changed" : "g1", page: input.page ?? 0, pages: 2, groups: [{ ...group("Unverified"), generation: "g1" }] }) });
    await render();
    await click(en.scan.start);
    await advance(4000);
    expect(scans().map(r => r.input)).toEqual([
      { op: "discoverProjects", scopeId: local.scopeId, action: "start", generation: "", discoveryRevision: 2, includeProjectNames: true },
      { op: "discoverProjects", scopeId: local.scopeId, action: "poll", page: 1, generation: "g1" },
    ]);
    expect(container.textContent).not.toMatch(/Unverified|Add all/);
    discover = async view => ({ ...view, discovery: scan("ready") });
    await click(en.scan.retry);
    expect(scans().pop()?.input).toStrictEqual({ op: "discoverProjects", scopeId: local.scopeId, action: "poll", page: 0, generation: "g1" });
  });

  it("stops collecting pages when the paired host changes and never publishes its results on the new host", async () => {
    remote.discovery = scan("ready", { count: 3, pages: 3 });
    remote.addSuggestedProjects = true;
    let finish!: (value: CouncilSnapshot) => void;
    discover = async (view, input) => {
      if (input.page === 1)
        return new Promise(resolve => finish = resolve);
      return { ...view, discovery: { ...remote.discovery!, groups: [{ ...group("Private project"), generation: "g1" }] } };
    };
    await openProjects(remote);
    await click(en.start.ideas);
    expect(scans()).toHaveLength(2);
    expect(container.textContent).not.toContain("Private project");
    await change(host, "");
    await click(en.projects);
    await act(async () => finish({ ...remote, discovery: { ...remote.discovery!, page: 1 } }));
    await advance(3000);
    expect(scans()).toHaveLength(2);
    expect(container.textContent).not.toMatch(/Private project|Add all/);
    expect(mutations()).toEqual([]);
  });

  it("merges old host batches without sending an oversized single request or exposing bulk actions", async () => {
    const source = group("Atlas").sessions[0]!;
    local.discovery = scan("ready", { pages: 1, count: 2, groups: [
      { name: "Atlas", sessions: Array.from({ length: 32 }, (_, i) => ({ ...source, id: `s-${i}` })) },
      { name: "Atlas", sessions: [source] },
    ] });
    await openProjects();
    await click(en.start.ideas);
    expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (1)");
    expect(container.textContent).not.toContain(en.scan.addAll);
    await tap(".cc-idea-toggle");
    expect(button("Create project (33)").disabled).toBe(true);
    await tap(".cc-idea input[type=checkbox]");
    await click("Create project (32)");
    await click("Confirm: Create project (32)");
    expect(mutations()).toMatchObject([{ input: { op: "createFromSessions", name: "Atlas" } }]);
  });

  it("keeps the legacy automatic start when default discovery is supported but Decider is off", async () => {
    local.defaultDiscovery = true;
    local.decider = { enabled: false, revision: 4 };
    local.discovery = scan("new");
    discover = async view => ({ ...view, discovery: scan("ready") });
    await render();
    expect(scans()).toStrictEqual([{ target: "local", input: { op: "discoverProjects", scopeId: local.scopeId, action: "start", generation: "" } }]);
    expect(find(".cc-discovery").textContent).not.toContain("Flash");
  });

  it("sends one disclosed paid start, never a grant on polls, pages or lost-page retries", async () => {
    local.defaultDiscovery = true;
    local.decider = { enabled: true, revision: 4 };
    local.discovery = scan("new");
    await render();
    await advance(3000);
    expect(scans()).toEqual([]);
    expect(find(".cc-generating").textContent).toContain(en.scan.paidNotice);
    expect(container.textContent).not.toContain(en.scan.notice);
    discover = async (view, input) => {
      if (input.page === 1)
        throw new Error("lost");
      return { ...view, discovery: input.action === "start" ? scan("running") : scan("ready", { method: "flash", pages: 2, count: 2, groups: [group("Maps")] }) };
    };
    await click(en.scan.start);
    await advance(1000);
    expect(find(".cc-discovery [role=alert]").textContent).toBe(en.scan.error);
    expect(container.querySelector(".cc-idea")).toBeNull();
    await advance(3000);
    expect(scans()).toHaveLength(3);
    discover = async view => ({ ...view, discovery: scan("ready", { method: "flash" }) });
    await click(en.scan.retry);
    expect(scans().map(r => r.input)).toStrictEqual([
      { op: "discoverProjects", scopeId: local.scopeId, action: "start", generation: "", discoveryRevision: 4, includeProjectNames: true },
      ...[0, 1, 0].map(page => ({ op: "discoverProjects", scopeId: local.scopeId, action: "poll", generation: "g1", page })),
    ]);
    expect(mutations()).toEqual([]);
  });

  it("invalidates stale paid confirmations and explains local fallback without technical labels", async () => {
    remote.defaultDiscovery = true;
    remote.decider = { enabled: true, revision: 3 };
    remote.discovery = scan("ready");
    await openProjects(remote);
    await click(en.start.ideas);
    const confirm = `Confirm: ${en.scan.restart}`;
    await click(en.scan.restart);
    expect(find(".cc-discovery").textContent).toContain(en.scan.paidNotice);
    expect(find(".cc-discovery").textContent).not.toContain(en.manual.replace);
    remote.decider.revision++;
    await click(en.refresh);
    expect(container.textContent).not.toContain(confirm);
    await click(en.scan.restart);
    await render({ ...device, control: "standby" });
    await render();
    expect(container.textContent).not.toContain(confirm);
    await click(en.scan.restart);
    delete remote.defaultDiscovery;
    await click(en.refresh);
    expect(container.textContent).not.toContain(en.scan.paidNotice);
    await click(en.scan.restart);
    remote.defaultDiscovery = true;
    await click(en.refresh);
    expect(container.textContent).not.toContain(`Confirm: ${en.scan.restart}`);
    await click(en.scan.restart);
    expect(scans().every(({ input }) => "action" in input && input.action === "poll" && !("discoveryRevision" in input))).toBe(true);
    discover = async view => ({ ...view, discovery: scan("ready", { generation: "g2", method: "localFallback" }) });
    await click(confirm);
    expect(scans().pop()).toStrictEqual({ target: "remote", input: { op: "discoverProjects", scopeId: remote.scopeId, action: "restart", generation: "g1", discoveryRevision: 4, includeProjectNames: true } });
    expect(find(".cc-discovery [role=status]").textContent).toBe(en.scan.localFallback);
    expect(find(".cc-discovery").textContent).not.toMatch(/Flash|fallback|model|local analysis/i);
    await advance(16000);
    expect(scans().filter(r => "discoveryRevision" in r.input)).toHaveLength(1);
    await click(en.scan.restart);
    remote.decider = { enabled: false, revision: 5 };
    await click(en.refresh);
    expect(container.textContent).not.toContain(en.scan.paidNotice);
    await click(en.scan.restart);
    expect(scans().pop()?.input).toStrictEqual({ op: "discoverProjects", scopeId: remote.scopeId, action: "restart", generation: "g2" });
  });

  it("requires fresh disclosure after a lost paid start or error, including after a stale reply", async () => {
    local.defaultDiscovery = true;
    local.decider = { enabled: true, revision: 7 };
    local.discovery = scan("new");
    await render();
    let resolve!: (value: CouncilSnapshot) => void;
    discover = () => new Promise(done => resolve = done);
    await click(en.scan.start);
    local.decider.revision++;
    await click(en.refresh);
    await act(async () => resolve({ ...local, discovery: scan("ready", { method: "flash" }) }));
    await advance(3000);
    expect(scans()).toHaveLength(1);
    expect(find(".cc-generating h1").textContent).toBe(en.scan.error);
    expect(find(".cc-generating").textContent).toContain(en.scan.paidNotice);
    discover = async () => {
      throw new Error("lost");
    };
    await click(en.scan.start);
    await advance(3000);
    expect(scans()).toHaveLength(2);
    expect(scans()[1]?.input).toMatchObject({ action: "start", discoveryRevision: 8, includeProjectNames: true });
    expect(find(".cc-generating").textContent).toContain(en.scan.paidNotice);
    discover = async view => ({ ...view, discovery: scan("error") });
    await click(en.scan.start);
    expect(find(".cc-generating").textContent).toContain(en.scan.paidNotice);
    discover = async view => ({ ...view, discovery: scan("ready", { method: "local" }) });
    await click(en.scan.restart);
    expect(scans()[3]?.input).toMatchObject({ action: "restart", discoveryRevision: 8, includeProjectNames: true });
    expect(find(".cc-discovery").textContent).not.toMatch(/Flash|fallback|model|local analysis/i);
  });

  it("checks the last page instead of replaying an unacknowledged paid rescan", async () => {
    local.defaultDiscovery = true;
    local.decider = { enabled: true, revision: 2 };
    local.discovery = scan("ready");
    await openProjects();
    await click(en.start.ideas);
    await click(en.scan.restart);
    discover = async () => {
      throw new Error("COUNCIL_STALE");
    };
    await click(`Confirm: ${en.scan.restart}`);
    await advance(5000);
    expect(find(".cc-discovery [role=alert]").textContent).toBe(en.scan.error);
    expect(scans()).toHaveLength(2);
    discover = async view => ({ ...view, discovery: scan("ready", { method: "localFallback", generation: "g2" }) });
    await click(en.scan.retry);
    expect(scans().map(r => r.input)).toStrictEqual([
      { op: "discoverProjects", scopeId: local.scopeId, action: "poll", generation: "g1", page: 0 },
      { op: "discoverProjects", scopeId: local.scopeId, action: "restart", generation: "g1", discoveryRevision: 2, includeProjectNames: true },
      { op: "discoverProjects", scopeId: local.scopeId, action: "poll", generation: "g1", page: 0 },
    ]);
    expect(find(".cc-discovery").textContent).not.toMatch(/Flash|fallback|model|local analysis/i);
  });

  it("never authorizes a paid global scan on skip, targeted search or its retry", async () => {
    localStorage.setItem(councilTourKey, "1");
    local.defaultDiscovery = true;
    local.decider = { enabled: true, revision: 1 };
    local.discovery = scan("new");
    await render();
    discover = async view => ({ ...view, discovery: scan("skipped") });
    await click("Skip");
    await click(en.projects);
    await openProject();
    await click(en.manual.find);
    expect(find(".cc-related").textContent).toContain(en.scan.notice);
    expect(find(".cc-related").textContent).not.toContain("Flash");
    discover = async view => ({ ...view, discovery: scan("error", { targetId: "issue" }) });
    await click(confirmFind);
    expect(find(".cc-generating").textContent).not.toContain("Flash");
    await click(en.scan.retry);
    expect(scans().map(r => r.input)).toStrictEqual([
      { op: "discoverProjects", scopeId: local.scopeId, action: "skip", generation: "" },
      ...Array.from({ length: 2 }, () => ({ op: "discoverProjects", scopeId: local.scopeId, action: "restart", generation: "g1", projectId: "issue", projectRevision: 2 })),
    ]);
  });

  it("retries a failed targeted job only with a live project, and never widens a skip to a restart", async () => {
    local.decider = { enabled: true, revision: 2 };
    local.discovery = scan("error", { targetId: "issue" });
    local.projects[0]!.paused = true;
    await render();
    expect(find(".cc-generating").textContent).toContain(en.scan.changed);
    local.projects[0]!.paused = false;
    await click(en.refresh);
    discover = async view => ({ ...view, discovery: scan("running", { targetId: "issue", generation: "scoped" }) });
    await click(en.scan.retry);
    expect(scans()[0]?.input).toMatchObject({ action: "restart", projectId: "issue", projectRevision: 2 });
    discover = async view => ({ ...view, discovery: scan("skipped") });
    await click("Skip");
    expect(scans()[1]?.input).toEqual({ op: "discoverProjects", scopeId: local.scopeId, action: "skip", generation: "scoped" });
  });

  it("rejects a concurrent restart, mixed destinations and stale generations rather than showing unrelated suggestions", async () => {
    local.decider = { enabled: false, revision: 0 };
    local.discovery = scan("skipped");
    await openProjects();
    for (const [targetId, projectId, generation] of [["store", "store", "g2"], ["issue", "store", "g2"], ["issue", "issue", "g1"]]) {
      await openProject();
      await click(en.manual.find);
      discover = async view => ({ ...view, discovery: scan("ready", { targetId, generation: "g2", groups: [{ ...group("Wrong"), projectId, generation }] }) });
      await click(confirmFind);
      expect(find(".cc-generating h1").textContent).toBe(en.scan.error);
      expect(container.textContent).not.toContain("Notes for Wrong");
      await click(en.scan.retry);
      expect(scans().pop()?.input).toEqual({ op: "discoverProjects", scopeId: local.scopeId, action: "poll", generation: "g1", page: 0 });
      await click(en.scan.continue);
      await click(en.projects);
    }
    expect(mutations()).toEqual([]);
  });

  it("keeps a removed target’s empty page explicitly scoped", async () => {
    local.decider = { enabled: false, revision: 0 };
    local.discovery = scan("ready", { targetId: "gone" });
    await openProjects();
    await click(en.start.ideas);
    expect(find(".cc-discovery").textContent).toContain(en.scan.none);
  });

  it.each(["en", "zh"])("previews the %s demo conversations and confirms the exact existing project, revision and generation", async (lang) => {
    const original = window.location.href;
    try {
      window.history.replaceState({}, "", `?council=1&lang=${lang}&suggestions=1`);
      local = councilShot({ op: "snapshot", scopeId: `shot-ideas-${lang}` }, `ideas-${lang}`);
    }
    finally {
      window.history.replaceState({}, "", original);
    }
    localStorage.setItem(councilTourKey, "1");
    await render();
    await click("Projects");
    await click(en.start.ideas);
    const project = local.projects[0]!;
    const label = `Add to ${project.name} (1)`;
    await tap(".cc-idea-toggle");
    expect(find(".cc-idea").textContent).toContain(local.discovery!.groups[0]!.sessions[0]!.title);
    expect(find(".cc-idea").querySelector("input:not([type=checkbox])")).toBeNull();
    await click(label);
    expect(mutations()).toEqual([]);
    await click(`Confirm: ${label}`);
    expect(mutations()).toMatchObject([{ input: { op: "createFromSessions", projectId: "issue", projectRevision: 2, generation: "spring", name: project.name, sessions: [{ id: "map", stamp: "map-v1" }] } }]);
    expect(mutations()[0]!.input).not.toHaveProperty("workstreams");
  });

  it("invalidates confirmation across scans and project revisions and blocks missing, paused or outdated targets", async () => {
    const project = local.projects[0]!;
    const idea = { ...group(project.name), projectId: project.id, projectRevision: project.revision, generation: "g1" };
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [idea] });
    localStorage.setItem(councilTourKey, "1");
    await render();
    await click("Projects");
    await click(en.start.ideas);
    const label = `Add to ${project.name} (1)`;
    await tap(".cc-idea-toggle");
    await click(label);
    idea.generation = local.discovery.generation = "g2";
    await click("Refresh");
    await tap(".cc-idea-toggle");
    await click(label);
    idea.projectRevision = ++project.revision;
    await click("Refresh");
    await tap(".cc-idea-toggle");
    expect(button(label).disabled).toBe(false);
    for (const patch of [{ projectRevision: 2 }, { projectRevision: 3, projectId: "gone" }, { projectId: project.id }]) {
      Object.assign(idea, patch);
      project.paused = patch.projectId === project.id;
      await click("Refresh");
      expect(find(".cc-idea").textContent).toContain(en.scan.changed);
      await tap(".cc-idea-toggle");
      expect(button(label).disabled).toBe(true);
    }
    expect(mutations()).toEqual([]);
  });

  it("carries the generation when creating a renamed proposal without an existing destination", async () => {
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [{ ...group("Guide"), generation: "g1" }] });
    localStorage.setItem(councilTourKey, "1");
    await render();
    await click("Projects");
    await click(en.start.ideas);
    await tap(".cc-idea-toggle");
    await change(".cc-idea input", "Travel");
    await click("Create project (1)");
    await click("Confirm: Create project (1)");
    expect(mutations()[0]!.input).toMatchObject({ op: "createFromSessions", name: "Travel", generation: "g1" });
    expect(mutations()[0]!.input).not.toHaveProperty("projectId");
  });

  it("resumes reading without a grant, distinguishes grouping and opens even empty results above existing projects", async () => {
    const original = window.location.href;
    const shotHost = randomUUID();
    try {
      window.history.replaceState({}, "", "?council=1&chatDemo=1&lang=en&flashScan=running");
      local = councilShot({ op: "snapshot", scopeId: `shot-${shotHost}` }, shotHost);
      discover = async (_, input) => councilShot(input, shotHost);
      await render();
      expect(find(".cc-generating").textContent).toContain("120 / 458 conversations · 26%");
      expect(find<HTMLProgressElement>("progress").max).toBe(458);
      expect(find<HTMLProgressElement>("progress").value).toBe(120);
      discover = async view => ({ ...view, discovery: scan("running", { processed: 458, total: 458 }) });
      await advance(1000);
      expect(find(".cc-generating h1").textContent).toBe(en.scan.grouping);
      expect(find(".cc-generating").textContent).not.toContain("100%");
      expect(find("progress").hasAttribute("value")).toBe(false);
      discover = async view => ({ ...view, discovery: scan("ready", { method: "reused" }) });
      await advance(1000);
      expect(find("nav [aria-current]").textContent).toBe(en.projects);
      expect(button(en.start.ideas).getAttribute("aria-expanded")).toBe("true");
      expect(find(".cc-discovery").textContent).toContain(en.scan.empty);
      expect(find(".cc-discovery").textContent).toContain(en.scan.reused);
      expect(find(".cc-discovery").compareDocumentPosition(find(".cc-projects")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(scans().map(r => r.input)).toMatchObject([{ action: "poll" }, { action: "poll" }, { action: "poll" }]);
      expect(mutations()).toEqual([]);
    }
    finally {
      window.history.replaceState({}, "", original);
    }
  });

  it.each(["skipped", "ready"] as const)("honors explicit skip even if the host already finished (%s)", async (state) => {
    local.chat = { model: "", revision: 1, more: false, messages: [] };
    local.discovery = scan("new");
    local.decider = { enabled: true, revision: 1 };
    local.defaultDiscovery = true;
    discover = async view => ({ ...view, discovery: scan(state) });
    await render();
    await click(en.tour.skip);
    expect(find("nav [aria-current]").textContent).toBe(en.chat.tab);
    expect(scans().map(r => r.input)).toStrictEqual([{ op: "discoverProjects", scopeId: local.scopeId, action: "skip", generation: "" }]);
  });

  it("starts only in a visible reader, waits for a real page and keeps the board separate from suggestions", async () => {
    local.chat = { model: "", revision: 1, more: false, messages: [] };
    local.discovery = scan("new");
    local.briefKeys = ["during-scan"];
    discover = async (view, input) => ({ ...view, projects: [], discovery: input.action === "start" ? scan("running") : scan("ready", { count: 4, pages: 1, groups: ["Book", "Birch", "Dune", "Wind"].map(group) }) });
    await render(device, true, true);
    expect(find(".cc-roles")).toBeDefined();
    await render(device, true, false, true);
    expect(scans()).toEqual([]);
    await render();
    expect(find(".cc-generating h1").textContent).toBe(en.scan.title);
    expect(latest.newBriefs).toBe(true);
    expect(find<HTMLProgressElement>("progress").value).toBe(7);
    expect(find(".cc-generating").textContent).toContain("7 / 16 conversations · 44%");
    expect(find(".cc-generating").textContent).not.toMatch(/messages read|excluded|sampled/i);
    expect(container.querySelector(".cc-tour, .cc-compose, nav")).toBeNull();
    expect(scans()).toEqual([{ target: "local", input: { op: "discoverProjects", action: "start", generation: "", scopeId: local.scopeId } }]);
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await advance(3000);
    expect(scans()).toHaveLength(1);
    hidden.mockReturnValue(false);
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(scans()[1]?.input).toMatchObject({ action: "poll", generation: "g1", page: 0 });
    expect(find("nav [aria-current]").textContent).toBe("Projects");
    expect(projectRow().querySelector("h2")!.textContent).toBe(local.projects[0]!.name);
    expect(container.querySelectorAll(".cc-idea")).toHaveLength(4);
    expect(container.querySelector(".cc-tour")).toBeNull();
    await advance(3000);
    expect(scans()).toHaveLength(2);
    await click("Council guide");
    expect(find(".cc-tour").dataset.step).toBe("start");
    await click("Skip");
    await tap(".cc-idea-toggle");
    const busy = find<HTMLInputElement>(".cc-idea input:disabled");
    expect(busy.checked).toBe(false);
    expect(busy.parentElement?.textContent).toContain("Read only");
    await click("Create project (1)");
    expect(mutations()).toEqual([]);
    await click("Confirm: Create project (1)");
    expect(mutations()[0]?.input).toMatchObject({ op: "createFromSessions", name: "Book", sessions: [{ id: "Book", stamp: "idle-version" }] });
    expect(JSON.stringify(localStorage)).not.toContain("Book");
  });

  it("finishes a long rescan across background board refreshes without replaying it or exposing partial results", async () => {
    local.projects = [];
    local.discovery = scan("ready");
    local.defaultDiscovery = local.addSuggestedProjects = true;
    local.decider = { enabled: true, revision: 1 };
    await openProjects();
    const pages = 19;
    let finish!: () => void;
    discover = async (view, input) => {
      if (input.action === "restart") {
        local.discovery = scan("ready", { generation: "g2", count: pages, pages });
        return { ...view, discovery: scan("running", { generation: "g2" }) };
      }
      const page = input.page ?? 0;
      if (page === 1 || page === pages - 1)
        await new Promise<void>(resolve => finish = resolve);
      return { ...view, discovery: { ...local.discovery!, page, groups: [{ ...group(`Guide ${page}`), generation: "g2" }] } };
    };
    await click(en.scan.restart);
    await click(`Confirm: ${en.scan.restart}`);
    for (const page of [1, pages - 1]) {
      await advance(15_000);
      expect(scans().pop()?.input).toMatchObject({ action: "poll", page });
      expect(container.textContent).not.toMatch(/Guide 0|Add all/);
      await act(async () => finish());
      expect(container.textContent).not.toContain(en.scan.error);
    }
    await advance(1000);
    expect(container.textContent).not.toContain(en.scan.error);
    expect(find(".cc-discovery h2").textContent).toBe(`Suggested projects (${pages})`);
    expect(scans().slice(1).map(r => r.input)).toMatchObject([
      { action: "restart", discoveryRevision: 1 },
      ...Array.from({ length: pages }, (_, page) => ({ action: "poll", page, generation: "g2" })),
    ]);
  });

  it("rejects a late page when a background refresh reports a different scan", async () => {
    local.projects = [];
    local.discovery = scan("ready", { count: 2, pages: 2 });
    let finish!: () => void;
    discover = async (view, input) => {
      const page = input.page ?? 0;
      if (page === 1)
        await new Promise<void>(resolve => finish = resolve);
      return { ...view, discovery: scan("ready", { count: 2, pages: 2, page, groups: [group(`Old ${page}`)] }) };
    };
    await openProjects();
    local.discovery = scan("ready", { generation: "g2" });
    await advance(15_000);
    await act(async () => finish());
    expect(container.textContent).not.toMatch(/Old 0|Old 1|Add all/);
    expect(find(".cc-discovery [role=alert]").textContent).toBe(en.scan.error);
  });

  it("keeps verified suggestions on screen while a newer snapshot re-checks them", async () => {
    local.discovery = scan("ready", { count: 1, pages: 1, groups: [group("Guide")] });
    await openProjects();
    await click(en.start.ideas);
    expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (1)");
    expect(find(".cc-ideas").textContent).toContain("Guide");
    let finish!: (view: CouncilSnapshot) => void;
    const answer = discover;
    discover = (view, input) => input.action === "poll" ? new Promise(resolve => finish = resolve) : answer(view, input);
    local.briefKeys = ["after-scan"];
    await click(en.refresh);
    expect(scans().pop()?.input).toMatchObject({ action: "poll", page: 0, generation: "g1" });
    expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (1)");
    expect(find(".cc-discovery").textContent).not.toContain(en.checking);
    expect(container.querySelector(".cc-ideas:not([hidden])")).not.toBeNull();
    expect(container.querySelectorAll(".cc-idea")).toHaveLength(1);
    await act(async () => finish({ ...local, discovery: scan("ready", { count: 1, pages: 1, groups: [group("Guide")] }) }));
    expect(find(".cc-ideas").textContent).toContain("Guide");
  });

  it("opens a returning host on Today, hides the previous page during reload and rescans with the last token", async () => {
    local.projects = [];
    local.discovery = scan("ready", { count: 5, pages: 2 });
    let finish!: (view: CouncilSnapshot) => void;
    discover = async (view, input) => {
      if (input.action === "restart")
        return { ...view, discovery: scan("running", { generation: "g3" }) };
      if (input.page === 1)
        return new Promise(resolve => finish = resolve);
      return { ...view, discovery: scan("ready", { generation: "g2", count: 5, pages: 2, groups: [group("Lake")] }) };
    };
    await render();
    expect(scans()).toEqual([]);
    expect(find(".cc-tour").dataset.step).toBe("start");
    await click("Skip");
    expect(find(".cc-invite").textContent).not.toContain("(5)");
    await tap(".cc-invite");
    expect(scans()[0]?.input).toMatchObject({ action: "poll", generation: "g1", page: 0 });
    expect(container.textContent).not.toMatch(/Previous page|Next page/);
    expect(scans()[1]?.input).toMatchObject({ action: "poll", generation: "g2", page: 1 });
    expect(find(".cc-discovery [role=status]").textContent).toBe("Checking suggestions · 1 of 2 batches complete");
    expect(container.querySelector(".cc-ideas:not([hidden])")).toBeNull();
    await act(async () => finish({ ...local, discovery: scan("ready", { generation: "g2", count: 5, pages: 2, page: 1, stale: 1 }) }));
    expect(find(".cc-discovery").textContent).toContain(en.scan.stale);
    expect(find(".cc-discovery h2").textContent).toBe("Suggested projects (1)");
    expect(container.textContent).not.toMatch(/Previous page|Next page/);
    await tap(".cc-idea-toggle");
    expect(find(".cc-idea").textContent).toContain("Notes for Lake");
    await click("Rescan history");
    expect(scans().pop()?.input).toMatchObject({ action: "restart", generation: "g2" });
    discover = async view => ({ ...view, discovery: scan("skipped") });
    await click("Skip");
    expect(scans().pop()?.input).toMatchObject({ action: "skip", generation: "g3" });
    expect(find("nav [aria-current]").textContent).toBe("To-dos");
    await click("Projects");
    expect(find(".cc-discovery").textContent).toContain(en.scan.restart);
    expect(container.querySelector(".cc-idea")).toBeNull();
  });

  it("retries a failed host scan and a lost poll without restarting completed work", async () => {
    local.discovery = scan("error");
    await render();
    expect(scans()).toEqual([]);
    discover = async view => ({ ...view, discovery: scan("running", { generation: "g4" }) });
    await click("Retry");
    expect(scans()[0]?.input).toMatchObject({ action: "restart", generation: "g1" });
    discover = async () => {
      throw new Error("lost");
    };
    await advance(1000);
    expect(find(".cc-generating h1").textContent).toBe(en.scan.error);
    await advance(3000);
    expect(scans()).toHaveLength(2);
    discover = async view => ({ ...view, discovery: scan("ready") });
    await click("Retry");
    expect(scans().pop()?.input).toMatchObject({ action: "poll", generation: "g4" });
    expect(find(".cc-discovery").textContent).toContain(en.scan.empty);
  });

  it("allows leaving a failed start or page load without claiming the scan succeeded", async () => {
    local.discovery = scan("new");
    await render();
    expect(find(".cc-generating h1").textContent).toBe(en.scan.error);
    await click("Retry");
    expect(scans().pop()?.input).toMatchObject({ action: "start" });
    await click("Open To-dos");
    await click("Projects");
    await click(en.start.ideas);
    expect(find(".cc-discovery [role=alert]").textContent).toBe(en.scan.error);
    await click("To-dos");
    await advance(2000);
    expect(scans()).toHaveLength(2);
  });

  it("does not show late results or read more pages over a queued skip", async () => {
    local.chat = { model: "", revision: 1, more: false, messages: [] };
    local.discovery = scan("running");
    let finish!: (snapshot: CouncilSnapshot) => void;
    discover = () => new Promise(done => finish = done);
    await render();
    await click(en.tour.skip);
    const ready = { ...local, discovery: scan("ready", { pages: 2, count: 2, groups: [group("Guide")] }) };
    discover = async () => ready;
    await act(async () => finish(ready));
    expect(container.querySelector(".cc-discovery")).toBeNull();
    await advance(1000);
    expect(find("nav [aria-current]").textContent).toBe(en.chat.tab);
    expect(scans().map(r => r.input)).toMatchObject([{ action: "poll" }, { action: "skip", generation: "g1" }]);
  });

  it("queues a skip behind a pending start, using the returned generation and no synthetic progress", async () => {
    local.discovery = scan("new", { processed: 0, total: 0, excluded: 0, partial: 0, failed: 0 });
    let resolve!: (view: CouncilSnapshot) => void;
    discover = async () => new Promise(done => resolve = done);
    await render();
    expect(find("progress").hasAttribute("value")).toBe(false);
    expect(container.querySelector(".cc-counts small")).toBeNull();
    await click("Skip");
    expect(scans()).toHaveLength(1);
    discover = async view => ({ ...view, discovery: scan("skipped") });
    await act(async () => resolve({ ...local, discovery: scan("running", { generation: "job-37" }) }));
    await advance(1000);
    expect(scans()[1]?.input).toMatchObject({ action: "skip", generation: "job-37" });
    expect(find("nav [aria-current]").textContent).toBe("To-dos");
  });

  it("does not reopen Projects if the reader left while waiting for a rescan", async () => {
    local.discovery = scan("skipped");
    let resolve!: (view: CouncilSnapshot) => void;
    discover = async () => new Promise(done => resolve = done);
    await render();
    await click("Projects");
    await click(en.start.ideas);
    await click("Rescan history");
    await click("Open To-dos");
    await act(async () => resolve({ ...local, discovery: scan("ready", { groups: [group("Lake")] }) }));
    expect(find("nav [aria-current]").textContent).toBe("To-dos");
    expect(container.textContent).not.toContain("Notes for Lake");
  });

  it("does not overlap slow polls or take a refresh summary as completion", async () => {
    local.discovery = scan("running");
    let resolve!: (view: CouncilSnapshot) => void;
    discover = async () => new Promise(done => resolve = done);
    await render();
    await advance(2500);
    expect(scans()).toHaveLength(1);
    local.discovery = scan("ready");
    await click("Refresh");
    await act(async () => resolve(local));
    expect(find(".cc-generating h1").textContent).toBe(en.scan.title);
    discover = async view => view;
    await advance(1000);
    expect(find(".cc-discovery").textContent).toContain(en.scan.empty);
  });

  it("fences the paired computer's late result after switching targets and permits leaving an offline scan", async () => {
    local.discovery = scan("skipped");
    remote.discovery = scan("running");
    let resolve!: (view: CouncilSnapshot) => void;
    discover = async () => new Promise(done => resolve = done);
    await render();
    await change(host, peerKey(device));
    expect(scans()).toMatchObject([{ target: "remote", input: { action: "poll", scopeId: remote.scopeId } }]);
    await render({ ...device, connected: false });
    expect(button("Skip").disabled).toBe(true);
    await click("Open To-dos");
    await change(host, "");
    await act(async () => resolve({ ...remote, discovery: scan("ready", { groups: [group("Private")] }) }));
    await advance(1000);
    expect(scans()).toHaveLength(1);
    expect(find("nav [aria-current]").textContent).toBe("To-dos");
    expect(container.textContent).not.toContain("Private");
  });
});

describe("host-bound Council work controls", () => {
  const original = window.location.href;
  const tap = async (selector: string) => act(async () => find(selector).click());
  const confirm = () => tap(".cc-work-confirm .cc-primary");
  const editor = ".cc-work-confirm textarea";
  const setup = (id: string) => {
    window.history.replaceState({}, "", "?council=1&controls=1&lang=en");
    const state = councilShot({ op: "snapshot", scopeId: `shot-${id}` }, id);
    send = async (snapshot, input) => {
      const result = councilShot(input, id);
      Object.assign(snapshot, result);
      return result;
    };
    return state;
  };
  afterEach(() => window.history.replaceState({}, "", original));

  it("checks the remote run, host, version and unsent draft before any course change", async () => {
    remote = setup("course");
    await render();
    await change(host, peerKey(device));
    await openActivity();
    expect(find<HTMLDetailsElement>(".cc-management").open).toBe(false);
    await tap(".cc-management summary");
    expect(find<HTMLDetailsElement>(".cc-management").open).toBe(true);
    await tap(".cc-work-title");
    expect(find(".cc-timeline").textContent).toContain(en.steer.event.answered);
    await tap(".cc-work-detail .cc-source");
    expect(openRemote).toHaveBeenCalledWith(device.desktopId, "ridge");
    await click("Back");
    expect(find<HTMLDetailsElement>(".cc-management").open).toBe(true);
    await tap(".cc-process");
    await tap("[data-action=supplement]");
    expect(find(".cc-work-confirm .cc-primary").disabled).toBe(true);
    await change(editor, "Include water stops");
    await click("Cancel");
    await tap("[data-action=redirect]");
    expect(find<HTMLTextAreaElement>(editor).value).toBe("");
    await change(editor, "Only cover the east trail");
    remote.entries[0]!.control!.version++;
    await click("Refresh");
    expect(find(".cc-work-confirm .cc-primary").disabled).toBe(true);
    expect(find(".cc-work-confirm").textContent).toContain(en.conflict);
    expect(mutations()).toHaveLength(0);
    await click("Cancel");
    await tap("[data-action=redirect]");
    await change(editor, "New direction");
    await confirm();
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "controlWork", action: "redirect", id: "guide", version: 3, revision: 1, sessionId: "ridge", runId: "ridge-guide", projectId: "issue", scopeId: remote.scopeId, text: "New direction" } }]);
    expect(find(".cc-work-detail").textContent).toContain(en.steer.stop.requested);
    expect(find(".cc-work-detail").textContent).toContain(en.steer.pending.waiting);
    await tap("[data-action=cancelPending]");
    await confirm();
    expect(mutations()[1]?.input).toMatchObject({ action: "cancelPending" });
  });

  it("does not apply an open stop confirmation after a run ends", async () => {
    local = setup("ending");
    const control = local.entries[0]!.control!;
    control.readOnly = true;
    await render();
    await openActivity();
    await tap(".cc-process");
    expect(find(".cc-work-detail").textContent).toContain(en.steer.noTools);
    await tap("[data-action=stop]");
    control.active = false;
    await click("Refresh");
    expect(find(".cc-work-confirm .cc-primary").disabled).toBe(true);
    expect(mutations()).toHaveLength(0);
  });

  it("confirms each pause, handover and stop without sending drafts; blocks ambiguous retries", async () => {
    local = setup("handover");
    await render();
    await openActivity();
    for (const action of ["pause", "resume", "lead", "decisions", "delegate", "stop"]) {
      await tap(`[data-action=${action}]`);
      await confirm();
      expect(mutations().slice(-1)[0]?.input).toMatchObject({ action });
      expect(mutations().slice(-1)[0]?.input).not.toHaveProperty("text");
    }
    const control = local.entries[0]!.control!;
    control.active = false;
    control.stop = "unknown";
    control.pending = { kind: "supplement", atMs: 1, text: "note", state: "unknown" };
    await click("Refresh");
    expect(find("[data-action=resume]").disabled).toBe(true);
    expect(find(".cc-active-work").textContent).toContain(en.steer.pending.unknown);
    control.pending.state = "blocked";
    await click("Refresh");
    send = async () => {
      throw new Error("lost response");
    };
    await tap("[data-action=cancelPending]");
    await confirm();
    expect(find("[data-action=resume]").disabled).toBe(true);
    expect(find(".cc-active-work").textContent).toContain(en.unconfirmed);
  });

  it("keeps participation in options and does not downgrade a lead draft on an old host", async () => {
    local = setup("agreement");
    await render();
    await change(text, "Compare routes");
    expect(container.querySelector(".cc-agreement")).toBeNull();
    await openAdvanced();
    await change(`input[aria-label="${en.accept}"]`, "Two options");
    expect(find<HTMLInputElement>(`input[aria-label="${en.accept}"]`).value).toBe("Two options");
    await change(".cc-agreement select", "lead");
    expect(find(".cc-footnote").textContent).toContain(en.steer.noTools);
    delete local.workControl;
    await click("Refresh");
    expect(button(en.submit.delegate).disabled).toBe(true);
    local.workControl = true;
    await click("Refresh");
    await click(en.submit.delegate);
    expect(mutations()[0]?.input).toMatchObject({ op: "submit", involvement: "lead", text: "Compare routes" });
  });

  it("shows decisions, scoped preferences, feedback and explicit paid advice consent", async () => {
    local = setup("review-insights");
    await render();
    await click(en.reflection.recent);
    expect(find(".cc-detail").textContent).toContain(en.reflection.different);
    expect(find<HTMLDetailsElement>(".cc-insights").open).toBe(false);
    expect(find<HTMLDetailsElement>(".cc-review-result details").open).toBe(false);
    expect(find(".cc-review-result strong").closest("details")).toBeNull();
    expect(button(en.briefReview.bad).closest("details")).toBeNull();
    await tap(".cc-insights summary");
    await tap(".cc-review-result summary");
    expect(find(".cc-insights[open]").textContent).toContain("3 matches in 4 comparisons");
    expect(find(".cc-review-result details[open]").textContent).toContain(local.briefReviews![0]!.reason);
    expect(mutations()).toEqual([]);
    await tap(".cc-detail .cc-review-result .cc-link:not(.cc-source)");
    expect(find(".cc-detail").textContent).toContain(en.steer.timeline);
    await click("Back");
    await click(en.reflection.ask);
    await click(`Confirm: ${en.reflection.ask}`);
    expect(mutations()[0]?.input).toMatchObject({ op: "reviewPreference", id: "ridge-layout", action: "ask" });
    await click(en.reflection.reset);
    await click(`Confirm: ${en.reflection.reset}`);
    await click(en.briefReview.good);
    expect(mutations()[2]?.input).toMatchObject({ op: "reviewFeedback", feedback: "good" });
    await render(device, true, true);
    await tap(".cc-review-options summary");
    await tap(".cc-semantic");
    await click(en.briefReview.save);
    expect(find(".cc-review-form").textContent).toContain(en.reflection.semanticHint);
    await click(`Confirm: ${en.briefReview.save}`);
    expect(mutations()[3]?.input).toMatchObject({ op: "setReviewPolicy", semantic: true, mode: "draft" });
  });

  it("binds corrections to the displayed idle run and rejects a changed submit stamp", async () => {
    local = setup("correction");
    const item = local.entries[0]!;
    item.control!.active = false;
    item.control!.readOnly = true;
    const session = local.sessions.find(s => s.id === item.sessionId)!;
    session.status = "completed";
    session.submitStamp = "stamp-1";
    local.reviewPolicy!.global = false;
    const row = local.briefReviews![1]!;
    row.projectId = "hidden";
    row.category = "unrecognized";
    local.reviewPolicy!.insights![0]!.projectId = "hidden";
    await render();
    await openActivity();
    await click(en.reflection.recent);
    expect(find(".cc-detail").textContent).toContain(en.reflection.category.other);
    expect(find(".cc-detail").textContent).toContain(en.briefReview.feedback);
    row.projectId = "issue";
    row.nextWorkId = "no-longer-visible";
    await click("Refresh");
    expect(find(".cc-detail").querySelectorAll(".cc-link:not(.cc-source)")).toHaveLength(2);
    await click(en.reflection.correct);
    await change(editor, "Keep east");
    session.submitStamp = "stamp-2";
    await click("Refresh");
    expect(button(en.reflection.send).disabled).toBe(true);
    await tap(".cc-work-confirm .cc-row button:last-child");
    await click(en.reflection.correct);
    expect(find<HTMLTextAreaElement>(editor).value).toBe("");
    await change(editor, "Use west");
    await click(en.reflection.send);
    expect(mutations()).toHaveLength(0);
    await click(`Confirm: ${en.reflection.send}`);
    expect(mutations()[0]?.input).toMatchObject({ op: "submit", sessionStamp: "stamp-2", sessionId: "ridge", intent: "explore", involvement: "lead", projectId: "issue", text: "Use west" });
    Object.assign(local.sessions.find(s => s.id === item.sessionId)!, session);
    local.entries[0]!.control!.active = false;
    await click("Refresh");
    send = async (snapshot, input) => ({ ...snapshot, receipt: { requestId: input.requestId, status: "rejected" } });
    await click(en.reflection.correct);
    await change(editor, "Still here");
    await click(en.reflection.send);
    await click(`Confirm: ${en.reflection.send}`);
    expect(find<HTMLTextAreaElement>(editor).value).toBe("Still here");
  });
});

it("shows a delivered report as one plain HTML page, with no bookkeeping around it", async () => {
  const work = local.entries[0]!;
  const page = "<!DOCTYPE html><html><body><h1>军机处奏折</h1><p>结果正文</p></body></html>";
  work.status = "delivered";
  work.buildId = "report-v1";
  work.evidence = "report v1";
  work.artifacts = [{ id: digest(page), title: "成果报告 / Report" }];
  work.artifactId = digest(page);
  work.artifactDigest = digest(page);
  inspect = async view => ({ ...view, preview: { ...work.artifacts![0]!, workId: work.id, revision: work.revision, runId: work.runId!, mime: "text/html", content: page, digest: digest(page) } });
  await render();
  await click(en.results);
  await tap(".cc-output");
  await vi.waitFor(() => expect(container.querySelector(".cc-detail iframe.cc-report")).not.toBeNull());
  expect(requests.filter(r => r.input.op === "preview")).toHaveLength(1);
  const frame = find<HTMLIFrameElement>(".cc-detail iframe.cc-report");
  expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
  expect(frame.getAttribute("srcdoc")).toContain("<h1>军机处奏折</h1><p>结果正文</p>");
  expect(frame.getAttribute("srcdoc")).toContain("futureos-report-height");
  expect(find(".cc-detail").textContent).not.toContain(en.recordOutcome);
  expect(find(".cc-detail").textContent).not.toContain(en.files);
  expect(find(".cc-detail").textContent).not.toContain(en.steer.timeline);
  expect(find(".cc-detail h1").textContent).toBe(work.title);
  expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
  expect(find(".cc-detail iframe").closest("[hidden]")).toBeNull();
  const editor = find<HTMLTextAreaElement>(".cc-scroll + .cc-footer textarea");
  expect(editor.placeholder).toBe(en.resultPrompt);
  await change(text, "Make the summary shorter");
  await tap(".cc-result-toggle");
  expect(find(".cc-result-options .cc-feedback")).toBeDefined();
  expect(find(".cc-result-options .cc-organize")).toBeDefined();
  expect(container.querySelector(".cc-result-options .cc-footer")).toBeNull();
  expect(find(".cc-scroll + .cc-footer textarea")).toBe(editor);
  await tap(".cc-result-toggle");
  expect(editor.value).toBe("Make the summary shorter");
  expect(find(".cc-detail iframe")).toBe(frame);
  expect(container.querySelector(".cc-detail pre")).toBeNull();
});

it("deletes a result from the first level of its card options and confirms it on the host", async () => {
  const entry = local.entries[0]!;
  const base = send;
  send = async (snapshot, input) => {
    if (input.op === "forgetEntry") {
      snapshot.entries = snapshot.entries.filter(item => item.id !== input.id || item.sourceId === input.id);
    }
    return base(snapshot, input);
  };
  await render();
  await click(en.results);
  await tap(".cc-output");
  await tap(".cc-result-toggle");
  await click(en.deleteResult);
  expect(mutations()).toEqual([]);
  await click(`Confirm: ${en.deleteResult}`);
  expect(mutations()).toMatchObject([{ input: { op: "forgetEntry", id: entry.id, revision: entry.revision, projectId: entry.projectId } }]);
  expect(find(".cc-results").textContent).not.toContain(entry.title);
  expect(container.querySelector(".cc-detail")).toBeNull();
});

it("hides only the dismissed approval until a new approval arrives, without answering or deleting its session", async () => {
  local.sessions[0]!.status = "approval";
  local.sessions[0]!.briefKey = "approval-key";
  await render();
  expect(container.querySelectorAll(".cc-approval")).toHaveLength(1);
  await tap(".cc-approval-more");
  await click(en.deleteApproval);
  expect(mutations()).toEqual([]);
  await click(`Confirm: ${en.deleteApproval}`);
  expect(container.querySelector(".cc-approval")).toBeNull();
  expect(find(".cc-summary").textContent).not.toContain("Permissions");
  expect(local.sessions[0]!.status).toBe("approval");
  await click(en.refresh);
  expect(container.querySelector(".cc-approval")).toBeNull();
  expect(mutations()).toEqual([]);
  local.sessions[0]!.updatedAtMs += 60000;
  local.sessions[0]!.runId = "next-approval";
  await click(en.refresh);
  expect(container.querySelector(".cc-approval")).not.toBeNull();
  await click(en.all);
  expect(container.querySelector(".cc-tile[data-tone=\"approval\"]")).not.toBeNull();
  await tap(".cc-tile-item .cc-approval-more");
  await click(en.deleteApproval);
  await click(`Confirm: ${en.deleteApproval}`);
  expect(container.querySelector(".cc-tile[data-tone=\"approval\"]")).toBeNull();
  expect(local.sessions[0]!.status).toBe("approval");
});

it("opens the same-run report behind a reply card without going through the work record", async () => {
  const work = local.entries[0]!;
  const content = "<h1>Annual report</h1>";
  const report = { id: digest(content), title: "Annual report", mime: "text/html" as const };
  work.status = "accepted";
  work.artifacts = [report];
  delete work.artifactId;
  delete work.artifactDigest;
  local.entries = [work, { ...work, id: "reply", sourceId: work.id, kind: "result", status: "saved", text: "Report ready" }];
  inspect = async view => ({ ...view, preview: { ...report, workId: work.id, revision: work.revision, runId: work.runId!, content, digest: report.id } });
  await render();
  await click(en.results);
  expect(container.querySelector(".cc-footer")).toBeNull();
  await tap(".cc-replies .cc-item");
  await vi.waitFor(() => expect(find(".cc-report").getAttribute("srcdoc")).toContain(content));
  expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
  await tap(".cc-result-toggle");
  expect(find(".cc-result-options").textContent).toContain(en.recordOutcome);
  await escape();
  expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
  expect(mutations()).toEqual([]);
});

it("picks the HTML deliverable out of several files without showing a file list or progress", async () => {
  const work = local.entries[0]!;
  const page = "<!DOCTYPE html><html><body><h1>Final report</h1></body></html>";
  const notes = { id: digest("Build notes"), title: "Build notes", mime: "text/plain" as const };
  const report = { id: digest(page), title: "Final report", mime: "text/html" as const };
  work.status = "delivered";
  work.buildId = "report-v2";
  work.evidence = "Final v2";
  work.artifacts = [notes, report];
  delete work.artifactId;
  delete work.artifactDigest;
  inspect = async (view, input) => ({
    ...view,
    preview: input.op === "preview" && input.artifactId === notes.id
      ? { ...notes, workId: work.id, revision: work.revision, runId: work.runId!, mime: "text/plain", content: "Build notes", digest: notes.id }
      : { ...report, workId: work.id, revision: work.revision, runId: work.runId!, mime: "text/html", content: page, digest: report.id },
  });
  await render();
  await click(en.results);
  await tap(".cc-output");
  await vi.waitFor(() => expect(container.querySelector(".cc-detail iframe.cc-report")).not.toBeNull());
  expect(requests.filter(r => r.input.op === "preview").map(r => r.input.op === "preview" ? r.input.artifactId : "")).toEqual([report.id]);
  expect(find<HTMLIFrameElement>(".cc-detail iframe.cc-report").getAttribute("srcdoc")).toContain("<h1>Final report</h1>");
  expect(find(".cc-detail").textContent).not.toContain(en.files);
  expect(find(".cc-detail").textContent).not.toContain(en.steer.timeline);
});

describe("council chat", () => {
  const user = { id: "chat:request", role: "user" as const, revision: 1, text: "Compare both covers", atMs: 1000 };
  const reply = { id: "chat:answer", role: "assistant" as const, revision: 1, text: "First cover costs less", atMs: 2000, replyTo: user.id };
  const me = "[data-role=user] .cc-chat-quote";
  const ai = "[data-role=assistant] .cc-chat-quote";
  const submit = ".cc-chat-controls .cc-primary";
  const chat = en.chat;
  beforeEach(() => {
    local.chat = { model: "", revision: 3, more: false, messages: [user, reply] };
    remote.chat = { model: "studio/editor", revision: 8, more: false, messages: [{ ...user, text: "Remote question" }] };
  });

  const enter = () => act(async () => {
    find(text).dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });

  it("renders Markdown in both user and assistant chat bodies", async () => {
    local.chat!.messages = [
      { ...user, text: "**Compare** `both` covers" },
      { ...reply, text: "现在时间是 **21:43**。\n\n### 小标题" },
    ];
    await render();
    const userBody = find("[data-role=user] .cc-chat-body");
    expect(userBody.querySelector("strong")?.textContent).toBe("Compare");
    expect(userBody.querySelector("code")?.textContent).toBe("both");
    expect(userBody.textContent).not.toContain("**");
    const assistantBody = find("[data-role=assistant] .cc-chat-body");
    expect(assistantBody.querySelector("strong")?.textContent).toBe("21:43");
    expect(assistantBody.querySelector("h3")?.textContent).toBe("小标题");
    expect(assistantBody.textContent).not.toContain("**");
  });

  it("refreshes queued and running work in place on the original turn, then opens the live decision", async () => {
    vi.useFakeTimers();
    const work = { workId: "w", deliveryRegistered: false, verified: false };
    const request = { ...user, id: "entry:w", state: "pending" as const };
    local.chat!.messages = [{ ...request, workReturn: { ...work, phase: "queued" } }];
    await render();
    const status = find("[data-message=\"entry:w\"] [role=status]");
    expect(status.textContent).toBe(chat.work.queued);
    await change(text, "Keep my draft");
    local.chat!.messages[0] = { ...request, workReturn: { ...work, phase: "running" } };
    await act(async () => vi.advanceTimersByTimeAsync(2500));
    expect(status.textContent).toBe(en.state.running);
    local.chat!.messages[0] = {
      ...request,
      workReturn: { ...work, phase: "waiting" },
      cards: [{ kind: "brief", id: "cover-v2", title: "Cover", sessionId: "cover", projectId: "issue" }],
    };
    await act(async () => vi.advanceTimersByTimeAsync(2500));
    expect(status.textContent).toBe(chat.work.waiting);
    expect(container.querySelectorAll(".cc-chat-message [role=status]")).toHaveLength(1);
    await tap("[data-message=\"entry:w\"] [data-kind=brief]");
    expect(find(".cc-brief h1").textContent).toBe(local.sessions[0]!.question!.title);
    await click(en.back);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep my draft");
    expect(mutations()).toEqual([]);
  });

  it("distinguishes a run ending from delivery and keeps choices, file names and result actions separate", async () => {
    const work = {
      workId: "report",
      deliveryRegistered: false,
      verified: false,
      decisions: [{ title: "Paper stock?", selected: ["Matte", "Recycled"] }],
      files: [{ name: "/private/draft.pdf", digest: "do-not-show" }, { name: "C:\\private\\cover.png" }],
    };
    local.chat!.messages = [
      { ...user, workReturn: { ...work, phase: "ended" }, cards: [{ kind: "work", id: work.workId, title: "Report" }] },
      { ...reply, cards: [{ kind: "result", id: work.workId, title: "Preview" }] },
    ];
    await render();
    const turn = find("[data-role=user]");
    expect(turn.textContent).toContain(chat.work.ended);
    for (const word of ["Paper stock?", "Matte", "Recycled", "draft.pdf", "cover.png"])
      expect(turn.textContent).toContain(word);
    for (const word of ["private", "do-not-show", en.state.delivered, en.state.verified])
      expect(turn.textContent).not.toContain(word);
    expect(turn.querySelector("a")).toBeNull();
    expect(find("[data-role=user] [data-kind=work]").disabled).toBe(false);
    expect(find("[data-role=assistant] [data-kind=result]").disabled).toBe(false);
    expect(container.querySelectorAll(".cc-chat-work")).toHaveLength(1);
    for (const [phase, registered, verified, expected] of [
      ["verified", false, true, chat.work.ended],
      ["delivered", false, false, chat.work.ended],
      ["delivered", true, false, en.state.delivered],
      ["verified", true, true, en.state.verified],
      ["failed", false, false, chat.work.failed],
      ["cancelled", false, false, chat.work.cancelled],
      ["blocked", false, false, chat.work.blocked],
      ["rework", false, false, en.state.rework],
      ["unknown", false, false, chat.work.unknown],
    ] as const) {
      local.chat!.messages[0] = { ...user, workReturn: { ...work, phase, deliveryRegistered: registered, verified } };
      await click(en.refresh);
      expect(find("[data-role=user] [role=status]").textContent).toBe(expected);
    }
  });

  it("keeps long work records expandable even when a newer host reports an unfamiliar phase", async () => {
    local.chat!.messages = [{
      ...user,
      workReturn: {
        workId: "w",
        phase: "future-phase" as "unknown",
        deliveryRegistered: false,
        verified: false,
        files: ["a.txt", "b.txt", "c.txt", "d.txt"].map(name => ({ name })),
      },
    }];
    await render();
    expect(find("[data-role=user] [role=status]").textContent).toBe(chat.work.unknown);
    const records = find<HTMLDetailsElement>(".cc-chat-work details");
    expect(records.open).toBe(false);
    await tap(".cc-chat-work summary");
    expect(records.open).toBe(true);
    expect(records.textContent).toContain("d.txt");
    expect(mutations()).toEqual([]);
  });

  it("links an approval to its exact conversation without answering or granting permission", async () => {
    const session = local.sessions[0]!;
    session.status = "approval";
    session.runId = "current";
    local.chat!.messages = [{
      ...user,
      workReturn: { workId: "w", phase: "approval", deliveryRegistered: false, verified: false },
      cards: [{ kind: "session", id: session.id, runId: session.runId, title: session.title }],
    }];
    await render();
    expect(find("[data-role=user] [role=status]").textContent).toBe(chat.work.approval);
    await tap("[data-role=user] [data-kind=session]");
    expect(find(".cc-detail").textContent).toContain(en.approvalHint);
    expect(openLocal).not.toHaveBeenCalled();
    await click(en.back);
    session.runId = "replacement";
    await click(en.refresh);
    expect(find("[data-role=user] [data-kind=session]").disabled).toBe(true);
    expect(mutations()).toEqual([]);
  });

  it("shows elapsed wait and a specific failure on the right message without resending", async () => {
    vi.useFakeTimers();
    const sent = Date.now();
    local.chat!.messages = [
      { ...user, id: "chat:old", atMs: sent - 30000, state: "failed" },
      { ...user, atMs: sent, state: "pending" },
    ];
    const status = (id: string) => find(`[data-message="${id}"] [role=status]`).textContent;
    await render();
    await act(async () => vi.advanceTimersByTimeAsync(5000));
    expect(status(user.id)).toContain("5s");
    expect(status("chat:old")).toBe(chat.failed);
    local.chat!.messages[1] = { ...user, atMs: sent, state: "failed", failure: "response" };
    await click(en.refresh);
    expect(status(user.id)).toBe(chat.failure.response);
    expect(mutations()).toEqual([]);
  });

  it("shows the authorized chat and keeps the editor mounted while the first snapshot is pending", async () => {
    let finish!: (value: CouncilSnapshot) => void;
    const full = new Promise<CouncilSnapshot>((resolve) => {
      finish = resolve;
    });
    const status: CouncilSnapshot = { ...local, chat: undefined, chatHome: true, agentAvailable: false, projects: [], sessions: [], entries: [] };
    ipc.mockImplementation(async (_, { input }: { input: CouncilRequest }) => {
      requests.push({ target: "local", input });
      if (input.op === "status")
        return status;
      if (input.op === "chatHistory")
        return { ...status, chat: local.chat };
      return full;
    });
    await render();
    expect(container.textContent).toContain(reply.text);
    expect(requests.map(r => r.input.op)).toEqual(["status", "chatHistory", "snapshot"]);
    expect(latest.snapshot).toBeUndefined();
    expect(container.textContent).not.toContain(en.agentOffline);
    const editor = find<HTMLTextAreaElement>(text);
    editor.focus();
    await change(text, "Keep typing");
    await enter();
    expect(mutations()).toHaveLength(0);
    expect(find<HTMLButtonElement>(submit).disabled).toBe(true);
    const discovery: CouncilDiscovery = { state: "skipped", generation: "", total: 0, processed: 0, messages: 0, failed: 0, partial: 0, excluded: 0, count: 0, stale: 0, page: 0, pages: 0, groups: [] };
    await act(async () => finish({ ...local, discovery, chat: { ...local.chat!, messages: [user] } }));
    expect(container.textContent).not.toContain(reply.text);
    expect(document.activeElement).toBe(editor);
    expect(editor.value).toBe("Keep typing");
    expect(find<HTMLButtonElement>(submit).disabled).toBe(false);
    await click(en.refresh);
    expect(requests.filter(r => r.input.op === "chatHistory")).toHaveLength(1);
  });

  it("drops both opening reads on a host switch, even if the previous host replies late", async () => {
    let finishChat!: (value: CouncilSnapshot) => void;
    let finishBoard!: (value: CouncilSnapshot) => void;
    const history = new Promise<CouncilSnapshot>((resolve) => {
      finishChat = resolve;
    });
    const full = new Promise<CouncilSnapshot>((resolve) => {
      finishBoard = resolve;
    });
    ipc.mockImplementation(async (command, args) => {
      if (command === "remote_peer_request")
        return remote;
      if (args.input.op === "status")
        return { ...local, chatHome: true, chat: undefined };
      return args.input.op === "chatHistory" ? history : full;
    });
    await render();
    await change(host, peerKey(device));
    await act(async () => finishChat(local));
    expect(latest.opening).toBeUndefined();
    await act(async () => finishBoard(local));
    expect(container.textContent).toContain("Remote question");
    expect(container.textContent).not.toContain(reply.text);
  });

  it("confirms individual deletion and clearing all pages, retaining the unquoted draft", async () => {
    local.chat!.through = 87;
    send = async (view, input) => {
      const data = view.chat!;
      if (input.op === "deleteChatMessage")
        data.messages = data.messages.filter(m => m.id !== input.id);
      if (input.op === "clearChat")
        data.messages = [];
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await render();
    await tap(ai);
    await change(text, "Keep my draft");
    await click(chat.clear);
    await click(en.cancel);
    expect(mutations()).toHaveLength(0);
    await tap("[data-role=assistant] .cc-chat-delete");
    await click(chat.deleteConfirm);
    expect(mutations()[0]?.input).toMatchObject({ op: "deleteChatMessage", id: reply.id, revision: 1 });
    expect(find(".cc-chat-thread").textContent).toContain(user.text);
    expect(container.querySelector(".cc-chat-quotes button")).toBeNull();
    await tap(me);
    await click(chat.clear);
    await click(chat.clearConfirm);
    expect(mutations()[1]?.input).toMatchObject({ op: "clearChat", through: 87 });
    expect(find(".cc-chat-empty").textContent).toBe(chat.empty);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep my draft");
    await change(host, peerKey(device));
    expect(container.querySelector(".cc-chat-delete")).toBeNull();
  });

  it("opts into scoped routing only when the current host advertises both capabilities", async () => {
    local.chat!.routing = true;
    remote.chat!.automatic = remote.chat!.routing = true;
    await render();
    expect(find<HTMLTextAreaElement>(text).placeholder).toBe(chat.legacy);
    await change(text, "Ask first");
    await enter();
    expect(mutations()[0]?.input).not.toHaveProperty("routing");
    await change(host, peerKey(device));
    expect(find<HTMLTextAreaElement>(text).placeholder).toBe(chat.routing);
    await click("Council guide");
    await click("Next");
    expect(find(".cc-tour[data-step=compose]").textContent).toContain(chat.routingTour);
    await click("Skip");
    await change(text, "Continue the last task");
    await enter();
    expect(mutations()[1]).toMatchObject({ target: "remote", input: { op: "chat", routing: true, automatic: true, revision: 8 } });
    await render(device, true, true);
    expect(container.textContent).toContain(chat.routingModelHint.replace("{{host}}", latest.host));
  });

  it("sends one automatic chat turn on either host, with optional project scope under +", async () => {
    local.chat!.automatic = true;
    remote.chat!.automatic = true;
    remote.submitAttachments = true;
    await render();
    expect(find<HTMLTextAreaElement>(text).placeholder).toBe(chat.automatic);
    expect(container.querySelector(projectPicker)).toBeNull();
    expect(container.querySelector(".cc-chat-controls [aria-pressed]")).toBeNull();
    expect(find(submit).textContent).toBe("");
    await change(text, "Draft a note to the printer");
    await enter();
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "chat", automatic: true, text: "Draft a note to the printer", revision: 3 } }]);
    expect(mutations()[0]?.input).not.toHaveProperty("routing");
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    await change(host, peerKey(device));
    await click(chat.chooseProject);
    expect(find(".cc-chat-controls").textContent).not.toContain("Attach files");
    await change(projectPicker, "issue");
    expect(container.querySelector(projectPicker)).toBeNull();
    expect(find(".cc-chat-project").textContent).toContain(remote.projects[0]!.name);
    await click(chat.clearProject);
    expect(container.querySelector(".cc-chat-project")).toBeNull();
    await click(chat.chooseProject);
    await change(projectPicker, "issue");
    await change(text, "What changed?");
    await tap(submit);
    expect(mutations()[1]).toMatchObject({ target: "remote", input: { op: "chat", automatic: true, scopeId: remote.scopeId, text: "What changed?", projectId: "issue", revision: 8 } });
    expect(container.querySelector(".cc-chat-project")).toBeNull();
    expect(requests.some(r => r.input.op === "suggest")).toBe(false);
  });

  it("shows the quoted project while leaving automatic quote scope to the host", async () => {
    local.chat!.automatic = true;
    local.chat!.messages[1] = { ...reply, projectId: "issue" };
    await render();
    await tap(ai);
    expect(find(".cc-chat-project").textContent).toContain(local.projects[0]!.name);
    await change(text, "Please update the comparison");
    await tap(submit);
    expect(mutations()).toMatchObject([{ input: { op: "chat", automatic: true, projectId: undefined, quotes: [{ id: reply.id, revision: 1 }] } }]);
  });

  it("describes only the current host’s chat behavior in the tour", async () => {
    local.chat!.automatic = true;
    await render();
    for (const [target, copy] of [["", chat.tourBody], [peerKey(device), chat.legacyTour]] as const) {
      if (target)
        await change(host, target);
      await click("Council guide");
      await click("Next");
      expect(find(".cc-tour[data-step=compose]").textContent).toContain(copy);
      await click("Skip");
    }
    expect(mutations()).toEqual([]);
  });

  it("starts in one chronological thread, quotes selected AI text and a full user message, then admits an independent turn", async () => {
    send = async (snapshot, input) => {
      if (input.op === "chat")
        snapshot.chat!.messages.push({ ...user, id: input.requestId, atMs: 3000, state: "pending", text: input.text });
      return { ...snapshot, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await render();
    expect(find("nav [aria-current]").textContent).toBe(chat.tab);
    expect(find<HTMLTextAreaElement>(text).placeholder).toBe(chat.legacy);
    expect([...container.querySelectorAll(".cc-chat-message p")].map(e => e.textContent)).toEqual([user.text, reply.text]);
    await tap(me);
    const range = document.createRange();
    const body = find("[data-role=assistant] p").firstChild!;
    range.setStart(body, 6);
    range.setEnd(body, 11);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    await tap(ai);
    await change(text, "Why?");
    await tap(submit);
    expect(mutations()).toMatchObject([{ target: "local", input: { op: "chat", text: "Why?", revision: 3, quotes: [{ id: user.id, revision: 1 }, { id: reply.id, revision: 1, excerpt: "cover" }] } }]);
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(container.querySelector(".cc-chat-quotes")).toBeNull();
    expect(container.textContent).toContain(chat.pending);
    await change(text, "Another request");
    await tap(submit);
    expect(mutations()[1]?.input).toMatchObject({ op: "chat", text: "Another request" });
    expect(mutations()[1]?.input).not.toHaveProperty("chatQuotes");
    expect(mutations()[1]?.input).not.toHaveProperty("automatic");
    await click(en.briefs);
    expect(container.querySelector(".cc-chat-message")).toBeNull();
    await tap("nav [data-tip=chat]");
    expect(find(".cc-chat-thread").textContent).toContain("Another request");
  });

  it("restores a pre-upgrade draft without honoring the retired direct-work toggle", async () => {
    await render();
    latest.book!.drafts.set(chatKey, { text: user.text, projectId: "issue", quotes: [], work: true });
    await change(host, peerKey(device));
    await change(host, "");
    expect(find<HTMLTextAreaElement>(text).value).toBe(user.text);
    expect(find(".cc-chat-project").textContent).toContain(local.projects[0]!.name);
    expect(mutations()).toEqual([]);
    await tap(submit);
    expect(mutations()).toMatchObject([{ input: { op: "chat", text: user.text, projectId: "issue" } }]);
    expect(mutations()[0]?.input).not.toHaveProperty("automatic");
  });

  it("keeps uncertain drafts and reservations isolated across local and remote computers", async () => {
    send = async () => {
      throw new Error("transport lost");
    };
    await render();
    await tap(ai);
    await change(text, "Unconfirmed draft");
    await tap(submit);
    await change(host, peerKey(device));
    expect(find<HTMLTextAreaElement>(text).value).toBe("");
    expect(container.textContent).not.toContain(reply.text);
    expect(container.textContent).toContain("Remote question");
    await change(text, "Remote draft");
    await change(host, "");
    await click(en.refresh);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Unconfirmed draft");
    expect(find(".cc-chat-quotes").textContent).toContain(reply.text);
    expect(find<HTMLButtonElement>(submit).disabled).toBe(true);
    expect(mutations()).toHaveLength(1);
  });

  it("searches the remote history, loads the exact context, restores position and quotes the older message", async () => {
    const older = { ...reply, id: "older", revision: 7, text: "Found earlier" };
    remote.chat!.more = true;
    remote.chat!.before = 914;
    inspect = async view => ({ ...view, chat: { ...view.chat!, messages: [older], more: false } });
    await render();
    await change(host, peerKey(device));
    await click(chat.older);
    expect(requests[requests.length - 1]).toMatchObject({ target: "remote", input: { op: "chatHistory", before: 914, scopeId: remote.scopeId } });
    await click(chat.return);
    await click(chat.search);
    await change(".cc-chat-filters input[type=search]", "earlier");
    await change(".cc-chat-filters input[type=date]", "2026-12-01");
    await change(".cc-chat-filters select", "issue");
    await click(chat.find);
    expect(requests[requests.length - 1]).toMatchObject({ target: "remote", input: { op: "chatHistory", query: "earlier", projectId: "issue", day: "2026-12-01" } });
    find(".cc-chat-scroll").scrollTop = 123;
    await click(chat.context);
    expect(requests[requests.length - 1]?.input).toMatchObject({ op: "chatHistory", around: older.id });
    expect(find("[data-focus=true]").textContent).toContain(older.text);
    await tap(ai);
    await click(chat.return);
    expect(find(".cc-chat-scroll").scrollTop).toBe(123);
    await click(chat.latest);
    await change(text, "More detail");
    await tap(submit);
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "chat", revision: 8, quotes: [{ id: older.id, revision: 7 }] } }]);
    expect(mutations()[0]?.input).not.toHaveProperty("automatic");
  });

  it("opens only the exact brief and artifact, and returns without approving or running a task", async () => {
    const row = local.entries[0]!;
    row.artifacts = [first, second];
    row.artifactId = first.id;
    row.artifactDigest = digest(literal);
    local.chat!.messages[1] = { ...reply, cards: [
      { kind: "brief", id: "cover-v2", title: "Cover", sessionId: "cover", projectId: "issue" },
      { kind: "result", id: row.id, title: "Other version", sessionId: row.sessionId, runId: row.runId, buildId: row.buildId, artifactId: second.id, revision: row.revision },
      { kind: "project", id: "issue", revision: 99, title: "Old project" },
    ] };
    inspect = async view => ({ ...view, preview: proof(view, second) });
    await render();
    await change(text, "Keep this draft");
    find(".cc-chat-scroll").scrollTop = 171;
    await tap("[data-kind=brief]");
    expect(find(".cc-brief h1").textContent).toBe(local.sessions[0]!.question!.title);
    await click(en.back);
    expect(find<HTMLTextAreaElement>(text).value).toBe("Keep this draft");
    expect(find(".cc-chat-scroll").scrollTop).toBe(171);
    await tap("[data-kind=result]");
    await waitForPreview();
    expect(find(".cc-previews pre").textContent).toBe("Alternate version");
    expect(requests.filter(r => r.input.op === "preview")).toMatchObject([{ input: { artifactId: second.id, revision: row.revision } }]);
    await click(chat.discuss);
    expect(find(".cc-chat-quotes").textContent).toContain(row.title);
    local.sessions[0]!.question!.id = "replacement";
    row.runId = "another";
    await click(en.refresh);
    for (const kind of ["project", "result", "brief"])
      expect(find<HTMLButtonElement>(`[data-kind=${kind}]`).disabled).toBe(true);
    expect(mutations()).toEqual([]);
  });

  it("delegates only on confirmation, from the original user text and quotes rather than AI instructions", async () => {
    const quotes = [{ id: "previous", revision: 3, excerpt: "source" }];
    local.chat!.messages = [{ ...user, quotes }, { ...reply, text: "Do not execute this", cards: [{ kind: "delegate", id: user.id, title: "Or this" }] }];
    await render();
    await tap("[data-kind=delegate]");
    expect(mutations()).toEqual([]);
    expect(find(".cc-chat-confirm p").textContent).toBe(user.text);
    await click(chat.confirm);
    expect(mutations()).toMatchObject([{ input: { op: "submit", chatSource: user.id, text: user.text, chatQuotes: quotes, intent: "delegate" } }]);
    expect(find<HTMLButtonElement>("[data-kind=delegate]").disabled).toBe(true);
  });

  it.each(["legacy", "automatic", "routing"])("requires explicit confirmation of the current attached task (%s)", async (mode) => {
    if (mode !== "legacy")
      local.chat!.automatic = true;
    if (mode === "routing")
      local.chat!.routing = true;
    local.submitAttachments = true;
    pickFiles.mockResolvedValue(["/sample/note.txt"]);
    await render();
    await tap(me);
    await click(chat.options);
    await click("Attach files");
    expect(find(".cc-chat-controls").textContent).toContain(chat.files);
    await change(text, "Prepare a draft");
    await enter();
    await enter();
    expect(find(".cc-chat-handoff").textContent).toContain(chat.reviewFiles);
    await click(en.cancel);
    expect(container.querySelector(".cc-chat-handoff")).toBeNull();
    await tap(submit);
    await tap(submit);
    await change(text, "Prepare a revised draft");
    expect(container.querySelector(".cc-chat-handoff")).toBeNull();
    await tap(submit);
    expect(mutations()).toEqual([]);
    await click(chat.startTask);
    expect(mutations()).toMatchObject([{ input: { op: "submit", text: "Prepare a revised draft", chatQuotes: [{ id: user.id, revision: 1 }], attachments: [{ name: "note.txt" }] } }]);
    expect(mutations()[0]?.input).not.toHaveProperty("automatic");
    expect(mutations()[0]?.input).not.toHaveProperty("routing");
    expect(container.querySelector(".cc-file-chip")).toBeNull();
    expect(requests.some(r => r.input.op === "suggest")).toBe(false);
  });

  it.each([true, false])("can remove a restored file and return to chat (attachments still supported: %s)", async (supported) => {
    local.chat!.automatic = true;
    local.submitAttachments = true;
    pickFiles.mockResolvedValue(["/sample/note.txt"]);
    await render();
    await click(chat.options);
    await click("Attach files");
    await change(text, "What is this?");
    await tap(submit);
    await change(host, peerKey(device));
    if (!supported)
      delete local.submitAttachments;
    await change(host, "");
    expect(find(submit).disabled).toBe(!supported);
    expect(container.querySelector(".cc-chat-handoff")).toBeNull();
    expect(find<HTMLTextAreaElement>(text).value).toBe("What is this?");
    await click("Remove note.txt");
    await tap(submit);
    expect(mutations()).toMatchObject([{ input: { op: "chat", automatic: true, text: "What is this?" } }]);
  });

  it("blocks mixed-project quotes and never treats a proposal linked to another reply as authorization", async () => {
    local.chat!.messages = [
      { ...user, projectId: "issue" },
      { ...reply, projectId: "store", cards: [{ kind: "delegate", id: user.id, title: "Invalid proposal" }] },
    ];
    await render();
    await tap(me);
    await tap(ai);
    await change(text, "Compare these");
    expect(find<HTMLButtonElement>(submit).disabled).toBe(true);
    expect(container.textContent).toContain(chat.scope);
    await tap("[data-kind=delegate]");
    expect(container.querySelector(".cc-chat-confirm")).toBeNull();
    expect(mutations()).toEqual([]);
  });

  it("changes only the selected computer’s main model, not worker policy", async () => {
    local.chat!.models = ["future/assistant"];
    await render(device, true, true);
    const model = `select[aria-label="${chat.model}"]`;
    expect([...find<HTMLSelectElement>(model).options].map(option => option.value)).toEqual(["", "future/assistant"]);
    expect(find<HTMLSelectElement>(model).value).toBe("");
    await change(host, peerKey(device));
    expect(find<HTMLSelectElement>(model).value).toBe("studio/editor");
    await change(model, "");
    expect(mutations()).toMatchObject([{ target: "remote", input: { op: "setChatModel", model: "", revision: 8, scopeId: remote.scopeId } }]);
  });
});
