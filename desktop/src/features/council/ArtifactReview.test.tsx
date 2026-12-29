// @vitest-environment jsdom
import type { CouncilChat, CouncilEntry, CouncilPreview, CouncilRequest, CouncilSnapshot, CouncilVersion } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { Buffer } from "node:buffer";
import { createHash, randomUUID } from "node:crypto";
import { councilReviewHtml, councilReviewText, councilTourKey } from "@future-os/remote-protocol";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import en from "../../i18n/locales/en/council.json";
import { CouncilView } from "./CouncilView";
import { PAGES_MIME } from "./proof";
import { useCouncil } from "./useCouncil";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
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
const labels = en.margins;
const jpg = Buffer.from([0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 0x08, 0x00, 0x10, 0x00, 0x10, 0x00, 0xFF, 0xD9]).toString("base64");

function sha(text: string) {
  return createHash("sha256").update(Buffer.from(text, "utf8")).digest("hex");
}

function pages(name: string, texts: string[]) {
  return JSON.stringify({ format: "pdf", name, sourceDigest: "1".repeat(64), pages: texts.map(text => ({ image: jpg, text })) });
}

let local: CouncilSnapshot;
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let requests: CouncilRequest[];
let inspect: (view: CouncilSnapshot, input: Extract<CouncilRequest, { op: "preview" }>) => Promise<CouncilSnapshot>;
let send: (view: CouncilSnapshot, input: Extract<CouncilRequest, { requestId: string }>) => Promise<CouncilSnapshot>;

function Harness({ parked, covered }: { parked: boolean; covered?: boolean }) {
  const council = useCouncil(true, null, [device], !parked && !covered);
  return <CouncilView parked={parked} covered={covered} council={council} workspacePaths={["local-workspace"]} onOpenLocal={openLocal} onOpenRemote={openRemote} onTakeOver={takeover} onRemote={noop} onSettings={openSettings} onExit={noop} />;
}

async function render() {
  await act(async () => root.render(<Harness parked={false} />));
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

async function tap(selector: string) {
  await act(async () => find(selector).click());
}

function card(title: string) {
  const node = [...container.querySelectorAll<HTMLButtonElement>(".cc-results button.cc-item")].find(item => item.textContent?.includes(title));
  expect(node, title).toBeDefined();
  return node!;
}

async function setValue(node: HTMLTextAreaElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), "value")!.set!.call(node, value);
    node.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function openEntry(title: string) {
  await click(en.results);
  await act(async () => card(title).click());
}

function chat(extra: Partial<CouncilChat> = {}): CouncilChat {
  return { automatic: true, routing: true, annotations: true, model: "future/gpt-6.3-astra", revision: 4, messages: [], more: false, ...extra };
}

const firstId = "a".repeat(64);
const oldId = "b".repeat(64);
const htmlId = "c".repeat(64);

function pagesFixture() {
  const content = pages("Quarterly briefing.pdf", ["Return visits rose 6 points.", "Page two detail."]);
  const oldContent = pages("Quarterly briefing v1.pdf", ["Return visits rose 3 points."]);
  const digest = sha(content);
  const oldDigest = sha(oldContent);
  const title = "Quarterly briefing.pdf";
  const oldTitle = "Quarterly briefing v1.pdf";
  const v2: CouncilVersion = { number: 2, workId: "briefing", revision: 2, runId: "brief-run", artifactId: firstId, title, digest, atMs: Date.UTC(2026, 11, 20, 10) };
  const v1: CouncilVersion = { number: 1, workId: "briefing-v1", revision: 1, runId: "brief-run-old", artifactId: oldId, title: oldTitle, digest: oldDigest, atMs: Date.UTC(2026, 11, 18, 10) };
  const entry: CouncilEntry = {
    id: "briefing",
    kind: "work",
    revision: 2,
    status: "delivered",
    buildId: "PDF v2",
    evidence: "Checked all pages.",
    projectId: "store",
    sessionId: "search",
    runId: "brief-run",
    updatedAtMs: Date.UTC(2026, 11, 20, 10),
    title: "Quarterly briefing",
    text: "Return visits rose six percentage points.",
    artifacts: [{ id: firstId, title }, { id: oldId, title: oldTitle }],
    artifactId: firstId,
    artifactDigest: digest,
    series: { id: "briefing-series", number: 2, latest: 2, versions: [v2, v1] },
  };
  const oldRow: CouncilEntry = {
    id: "briefing-v1",
    kind: "work",
    revision: 1,
    status: "delivered",
    buildId: "PDF v1",
    evidence: "Checked the first edition.",
    projectId: "store",
    sessionId: "search",
    runId: "brief-run-old",
    updatedAtMs: v1.atMs,
    title: "Quarterly briefing",
    text: "First edition.",
    artifacts: [{ id: oldId, title: oldTitle }],
    series: { id: "briefing-series", number: 1, latest: 2, versions: [v2, v1] },
  };
  const latestPreview: CouncilPreview = { id: firstId, title, workId: "briefing", revision: 2, runId: "brief-run", mime: PAGES_MIME, content, digest };
  const oldPreview: CouncilPreview = { id: oldId, title: oldTitle, workId: "briefing-v1", revision: 1, runId: "brief-run-old", mime: PAGES_MIME, content: oldContent, digest: oldDigest };
  return { entry, oldRow, v1, v2, latestPreview, oldPreview, content, oldContent, digest, oldDigest };
}

async function pointer(target: Element, type: string, x: number, y: number) {
  const EventCtor = typeof PointerEvent === "undefined" ? MouseEvent : PointerEvent;
  const event = new EventCtor(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0 });
  Object.defineProperty(event, "pointerId", { value: 1 });
  Object.defineProperty(event, "pointerType", { value: "mouse" });
  await act(async () => {
    target.dispatchEvent(event);
  });
}

function rect(width: number, height: number): DOMRect {
  return { left: 0, top: 0, right: width, bottom: height, width, height, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
}

function sent() {
  return requests.filter(input => "requestId" in input) as Array<Extract<CouncilRequest, { requestId: string }>>;
}

beforeEach(() => {
  platform.isMacOS = false;
  localStorage.clear();
  localStorage.setItem(councilTourKey, "1");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  local = exampleCouncil("local", true);
  requests = [];
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  inspect = async view => view;
  send = async (view, input) => ({
    ...view,
    receipt: { requestId: input.requestId, status: input.op === "chat" ? "saved" : "saved" },
  });
  ipc.mockImplementation(async (command, args) => {
    if (command === "list_threads")
      return [];
    if (command === "validate_image_attachment" || command === "prepare_image_preview" || command === "inspect_attachment")
      return command === "inspect_attachment" ? { isDir: false, size: 42 } : null;
    const target = command === "remote_peer_request" ? args.desktopId : "local";
    const input: CouncilRequest = target === "local" ? args.input : args.command.councilRequest;
    requests.push(input);
    if (input.op === "preview")
      return structuredClone(await inspect(structuredClone(local), input));
    return structuredClone("requestId" in input ? await send(structuredClone(local), input) : local);
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe("result annotations", () => {
  it("keeps ordinary reading and manual page turning on hosts without annotation support", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    delete local.chat.annotations;
    inspect = async (view, input) => input.id === "briefing" && input.artifactId === firstId ? { ...view, preview: fixture.latestPreview } : view;
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(requests.some(r => r.op === "preview")).toBe(true));
    await act(async () => new Promise(r => setTimeout(r, 50)));
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    expect(container.textContent).not.toContain(labels.annotate);
    expect(container.querySelector(".cc-page-stage")?.getAttribute("data-annotating")).toBeNull();
    expect(find(".cc-doc-count").textContent).toBe("Page 1 of 2");
    await act(async () => find(`button[aria-label="${labels.nextPage}"]`).click());
    expect(find(".cc-doc-count").textContent).toBe("Page 2 of 2");
    expect(find(".cc-doc-name").textContent).toBe("Quarterly briefing.pdf");
    await act(async () => find(`button[aria-label="${labels.prevPage}"]`).click());
    expect(find(".cc-doc-count").textContent).toBe("Page 1 of 2");
    expect(sent()).toEqual([]);
  });

  it("marks areas and points across pages, edits and removes drafts, and sends one revision batch by default", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    inspect = async (view, input) => input.id === "briefing" && input.artifactId === firstId ? { ...view, preview: fixture.latestPreview } : view;
    const chats: Array<Extract<CouncilRequest, { requestId: string }>> = [];
    send = async (view, input) => {
      chats.push(input);
      const current = view.chat!;
      const text = input.op === "chat" ? input.text : "";
      const projectId = input.op === "chat" ? input.projectId : undefined;
      return { ...view, chat: { ...current, revision: current.revision + 1, messages: [...current.messages, { id: input.requestId, role: "user", text, revision: 1, atMs: Date.now(), state: "sent", projectId }] }, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    expect(find(".cc-arev-panel")).toBeDefined();
    expect(find(".cc-page-stage").getAttribute("data-annotating")).toBe("true");

    const stage = find(".cc-page-stage");
    stage.getBoundingClientRect = () => rect(400, 300);
    await pointer(stage, "pointerdown", 100, 60);
    await pointer(stage, "pointermove", 200, 150);
    await pointer(stage, "pointerup", 200, 150);
    await vi.waitFor(() => expect(container.querySelector("textarea[aria-label=\"Note 1 comment\"]")).not.toBeNull());
    expect(find(".cc-arev-main [role=dialog] textarea")).toBe(document.activeElement);
    expect(container.querySelectorAll(".cc-arev-note")).toHaveLength(0);
    expect(find(".cc-pick-save").disabled).toBe(true);
    await setValue(find(".cc-pick textarea"), "Check scope.");
    await tap(".cc-pick-save");
    expect(container.querySelector(".cc-pick")).toBeNull();
    expect(find(".cc-mark-area")).toBeDefined();
    expect(find(".cc-arev-note").textContent).toContain("Check scope.");
    expect(find(".cc-arev-notes").compareDocumentPosition(find(".cc-review-general")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(sent()).toEqual([]);

    await tap(`button[aria-label="${labels.nextPage}"]`);
    expect(find(".cc-doc-count").textContent).toBe("Page 2 of 2");
    const stage2 = find(".cc-page-stage");
    stage2.getBoundingClientRect = () => rect(400, 300);
    await act(async () => {
      stage2.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    await vi.waitFor(() => expect(container.querySelector("textarea[aria-label=\"Note 2 comment\"]")).not.toBeNull());
    await setValue(find(".cc-pick textarea"), "Old page 2 note");
    await tap(".cc-pick-save");
    expect(container.querySelector(".cc-arev-panel")?.textContent).toContain("Page 1");
    expect(container.querySelector(".cc-arev-panel")?.textContent).toContain("Page 2");

    await tap(".cc-arev-note .cc-review-edit");
    expect(find(".cc-doc-count").textContent).toBe("Page 1 of 2");
    await setValue(find(".cc-pick textarea"), "Clarify the scope on page 1.");
    await tap(".cc-pick-save");
    expect(container.querySelectorAll(".cc-arev-note")).toHaveLength(2);

    // Removing a draft keeps the others and renumbers them.
    await click(labels.remove.replace("{{n}}", "2"));
    expect(container.querySelectorAll(".cc-arev-note")).toHaveLength(1);
    await tap(`button[aria-label="${labels.nextPage}"]`);
    await setValue(find(".cc-review-general"), "Add page 2 total.");
    await click(labels.addNote);
    await setValue(find(".cc-review-general"), "Use consistent units throughout.");

    const revise = [...container.querySelectorAll("label")].find(label => label.textContent?.includes(labels.revise))!.querySelector("input")!;
    expect(revise.checked).toBe(true);
    const expectedNotes = [
      { page: 1, x: 0.25, y: 0.2, width: 0.25, height: 0.3, quote: "", comment: "Clarify the scope on page 1." },
      { page: 2, x: 0, y: 0, width: 1, height: 1, quote: "", comment: "Add page 2 total." },
    ];
    const expectedText = `${councilReviewText(expectedNotes, "revise", false, fixture.latestPreview.title, 2)}\n\nOverall: Use consistent units throughout.`;
    await act(async () => button(labels.sendRevise.replace("{{n}}", "2")).click());
    await vi.waitFor(() => expect(chats).toHaveLength(1));
    expect(chats[0]).toMatchObject({
      op: "chat",
      revision: 4,
      automatic: true,
      routing: true,
      projectId: "store",
      text: expectedText,
      review: {
        mode: "revise",
        workId: "briefing",
        revision: 2,
        runId: "brief-run",
        artifactId: firstId,
        digest: fixture.digest,
        notes: expectedNotes,
      },
    });
    expect(expectedText).toContain("Quarterly briefing.pdf · V2");
    expect(expectedText).toContain("1. Page 1 (25%, 20% → 50%, 50%) · Clarify the scope on page 1.");
    expect(expectedText).toContain("2. Page 2 (whole page) · Add page 2 total.");
    // Sending returns to chat and clears the delivered draft.
    await vi.waitFor(() => expect(container.querySelector("[data-testid=\"council-chat\"]")).not.toBeNull());
  });

  it("keeps unsent notes through a rejected send and retries the same safe batch", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    inspect = async (view, input) => input.id === "briefing" && input.artifactId === firstId ? { ...view, preview: fixture.latestPreview } : view;
    let attempts = 0;
    let resolveFirst: (() => void) | undefined;
    send = async (view, input) => {
      attempts++;
      if (attempts === 1) {
        await new Promise<void>((resolve) => {
          resolveFirst = resolve;
        });
        return { ...view, receipt: { requestId: input.requestId, status: "rejected", detail: "COUNCIL_CONFLICT" } };
      }
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    await setValue(find(".cc-review-general"), "Please check this total.");
    await click(labels.addNote);
    const sendButton = button(labels.sendRevise.replace("{{n}}", "1"));
    await act(async () => sendButton.click());
    expect(sendButton.textContent).toContain(labels.sending);
    expect(sendButton.disabled).toBe(true);
    await act(async () => resolveFirst?.());
    await vi.waitFor(() => expect(container.querySelector("[role=\"alert\"].cc-arev-error")?.textContent).toBe(labels.rejected));
    expect(find(".cc-arev-note").textContent).toContain("Please check this total.");
    expect(attempts).toBe(1);
    await click(labels.sendRevise.replace("{{n}}", "1"));
    await vi.waitFor(() => expect(attempts).toBe(2));
    await vi.waitFor(() => expect(container.querySelector("[data-testid=\"council-chat\"]")).not.toBeNull());
  });

  it("caps one artifact at twelve notes", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    inspect = async (view, input) => input.id === "briefing" && input.artifactId === firstId ? { ...view, preview: fixture.latestPreview } : view;
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    for (let i = 0; i < 12; i++) {
      await setValue(find(".cc-review-general"), `Review page ${i}`);
      await click(labels.addNote);
    }
    expect(container.querySelectorAll(".cc-arev-note")).toHaveLength(12);
    expect(button(labels.addNote).disabled).toBe(true);
    expect(container.querySelector(".cc-arev-panel")?.textContent).toContain(labels.limit);
  });

  it("shows a version badge on the list and asks questions about exact old versions", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    inspect = async (view, input) => {
      if (input.id === "briefing" && input.artifactId === firstId)
        return { ...view, preview: fixture.latestPreview };
      if (input.id === "briefing-v1" && input.artifactId === oldId)
        return { ...view, entries: [...view.entries, fixture.oldRow], preview: fixture.oldPreview };
      return view;
    };
    await render();
    await click(en.results);
    expect(container.querySelectorAll(".cc-results button.cc-item")).toHaveLength(1);
    expect(find(".cc-version-badge").textContent).toBe("v2");
    await act(async () => card("Quarterly briefing").click());
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    await tap(".cc-result-toggle");
    expect(find<HTMLDetailsElement>(".cc-result-versions").open).toBe(false);
    await tap(".cc-result-versions > summary");
    expect(find(".cc-versions").textContent).toContain(labels.latestVersion.replace("{{n}}", "2"));
    const oldChip = [...container.querySelectorAll<HTMLButtonElement>(".cc-version-chip")].find(chip => chip.textContent?.startsWith("v1"));
    expect(oldChip).toBeDefined();
    await act(async () => oldChip!.click());
    await vi.waitFor(() => expect(find(".cc-doc-name").textContent).toBe("Quarterly briefing v1.pdf"));
    expect(requests.some(input => input.op === "preview" && input.id === "briefing-v1" && input.revision === 1 && input.artifactId === oldId)).toBe(true);
    expect(container.querySelector(".cc-versions")?.textContent).toContain(labels.historicalVersion.replace("{{n}}", "1"));
    expect(container.textContent).toContain(labels.oldOnly);
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    const revise = [...container.querySelectorAll("label")].find(label => label.textContent?.includes(labels.revise))!.querySelector("input")!;
    expect(revise.disabled).toBe(true);
    expect(container.querySelector(".cc-arev-panel")?.textContent).toContain(labels.reviseOld);
    await setValue(find(".cc-review-general"), "Was this figure updated?");
    const chats: Array<Extract<CouncilRequest, { requestId: string }>> = [];
    send = async (view, input) => {
      chats.push(input);
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await click(labels.sendAsk.replace("{{n}}", "1"));
    await vi.waitFor(() => expect(chats).toHaveLength(1));
    const expectedNotes = [{ page: 1, x: 0, y: 0, width: 1, height: 1, quote: "", comment: "Was this figure updated?" }];
    expect(chats[0]).toMatchObject({
      op: "chat",
      projectId: "store",
      text: councilReviewText(expectedNotes, "ask", false, fixture.oldPreview.title, 1),
      review: {
        mode: "ask",
        workId: "briefing-v1",
        revision: 1,
        runId: "brief-run-old",
        artifactId: oldId,
        digest: fixture.oldDigest,
        notes: expectedNotes,
      },
    });
  });

  it("rejects a historical preview whose row identity no longer matches the picked version", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    inspect = async (view, input) => {
      if (input.id === "briefing" && input.artifactId === firstId)
        return { ...view, preview: fixture.latestPreview };
      if (input.id === "briefing-v1")
        return { ...view, entries: [...view.entries, { ...fixture.oldRow, projectId: "issue" }], preview: fixture.oldPreview };
      return view;
    };
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-versions")).not.toBeNull());
    await tap(".cc-result-toggle");
    await tap(".cc-result-versions > summary");
    const oldChip = [...container.querySelectorAll<HTMLButtonElement>(".cc-version-chip")].find(chip => chip.textContent?.startsWith("v1"));
    await act(async () => oldChip!.click());
    await vi.waitFor(() => expect(container.querySelector("[role=\"alert\"]")?.textContent).toBe(en.invalidPreview));
    expect(container.querySelector(".cc-doc-name")?.textContent ?? "").not.toBe("Quarterly briefing v1.pdf");
  });

  it("annotates HTML elements only in annotate mode and preserves drafts while browsing", async () => {
    const html = "<!DOCTYPE html><html><head><style>h1{color:#077d75}</style></head><body><h1>Return visits</h1><p>Rose from 32% to 38%.</p></body></html>";
    const digest = sha(html);
    const entry: CouncilEntry = {
      id: "web-brief",
      kind: "work",
      revision: 1,
      status: "delivered",
      buildId: "Web v1",
      evidence: "Checked the page.",
      projectId: "issue",
      sessionId: "cover",
      runId: "web-run",
      updatedAtMs: Date.UTC(2026, 11, 20, 11),
      title: "Web briefing",
      text: "Return visits rose.",
      artifacts: [{ id: htmlId, title: "Web briefing" }],
      artifactId: htmlId,
      artifactDigest: digest,
    };
    local.entries = [entry];
    local.chat = chat();
    inspect = async (view, input) => input.id === "web-brief" && input.artifactId === htmlId
      ? { ...view, preview: { id: htmlId, title: "Web briefing", workId: "web-brief", revision: 1, runId: "web-run", mime: "text/html", content: html, digest } }
      : view;
    await render();
    await openEntry("Web briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-report")).not.toBeNull());
    expect(container.querySelector(".cc-report-annotate")).toBeNull();
    let frame = find<HTMLIFrameElement>(".cc-report");
    expect(frame.getAttribute("srcdoc")).toContain("futureos-report-height");
    expect(frame.getAttribute("srcdoc")).not.toContain("council-pick");
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    await vi.waitFor(() => expect(container.querySelector(".cc-report-annotate")).not.toBeNull());
    frame = find<HTMLIFrameElement>(".cc-report-annotate");
    expect(frame.getAttribute("srcdoc")).toContain("council-pick");
    expect(frame.getAttribute("srcdoc")).toContain("Content-Security-Policy");
    const anchor = { page: 1, x: 0.1, y: 0.2, width: 0.3, height: 0.1, quote: "Return visits", selector: "body>h1:nth-child(1)" };
    const source = frame.contentWindow;
    await act(async () => {
      window.dispatchEvent(new MessageEvent("message", { data: { type: "council-pick", anchor }, source }));
    });
    await vi.waitFor(() => expect(container.querySelector("textarea[aria-label=\"Note 1 comment\"]")).not.toBeNull());
    expect(find(".cc-pick").textContent).toContain("Return visits");
    expect(find(".cc-pick textarea")).toBe(document.activeElement);
    await setValue(find(".cc-pick textarea"), "Please check this number.");
    await tap(".cc-pick-save");
    expect(find(".cc-arev-panel").textContent).toContain("Return visits");
    expect(find<HTMLIFrameElement>(".cc-report-annotate").getAttribute("srcdoc")).toContain("[0.1,0.2]");
    await tap(".cc-review-edit");
    const editor = find<HTMLTextAreaElement>(".cc-pick textarea");
    await setValue(editor, "Discard this edit");
    await act(async () => {
      editor.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector(".cc-pick")).toBeNull();
    expect(sent()).toEqual([]);
    // Ordinary browsing returns to the plain frame; switching back restores the draft.
    await click(labels.done);
    frame = find<HTMLIFrameElement>(".cc-report");
    expect(frame.getAttribute("srcdoc")).not.toContain("council-pick");
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    expect(find(".cc-arev-note").textContent).toContain("Please check this number.");
    // Leaving for chat and reopening restores the unsent draft.
    await click(labels.backToChat);
    await vi.waitFor(() => expect(container.querySelector("[data-testid=\"council-chat\"]")).not.toBeNull());
    await openEntry("Web briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-annotate, .cc-report, .cc-report-annotate")).not.toBeNull());
    await tap(".cc-result-toggle");
    await click(labels.annotate);
    expect(find(".cc-result-toggle").getAttribute("aria-expanded")).toBe("false");
    await vi.waitFor(() => expect(container.querySelector(".cc-arev-note")).not.toBeNull());
    expect(find(".cc-arev-note").textContent).toContain("Please check this number.");
    const chats: Array<Extract<CouncilRequest, { requestId: string }>> = [];
    send = async (view, input) => {
      chats.push(input);
      return { ...view, receipt: { requestId: input.requestId, status: "saved" } };
    };
    await tap(".cc-arev-modes label:first-child input");
    await click(labels.sendAsk.replace("{{n}}", "1"));
    await vi.waitFor(() => expect(chats).toHaveLength(1));
    expect(chats[0]).toMatchObject({
      op: "chat",
      projectId: "issue",
      text: councilReviewText([{ ...anchor, comment: "Please check this number." }], "ask", false, "Web briefing", 1),
      review: {
        mode: "ask",
        workId: "web-brief",
        revision: 1,
        runId: "web-run",
        artifactId: htmlId,
        digest,
        notes: [{ ...anchor, comment: "Please check this number." }],
      },
    });
    expect(councilReviewHtml(html, [anchor])).toContain("council-pick");
  });

  it("does not submit a review if the host lacks routing support", async () => {
    const fixture = pagesFixture();
    local.entries = [fixture.entry];
    local.chat = chat();
    delete local.chat.routing;
    delete local.chat.automatic;
    inspect = async (view, input) => input.id === "briefing" && input.artifactId === firstId ? { ...view, preview: fixture.latestPreview } : view;
    await render();
    await openEntry("Quarterly briefing");
    await vi.waitFor(() => expect(container.querySelector(".cc-doc")).not.toBeNull());
    expect(container.textContent).not.toContain(labels.annotate);
    expect(sent()).toEqual([]);
  });
});
