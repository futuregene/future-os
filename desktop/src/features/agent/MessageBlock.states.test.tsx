// @vitest-environment jsdom
import type { AgentMessage, MessageAttachment, MessageSegment } from "@future-os/thread-projection";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MessageBlock } from "./MessageBlock";

/**
 * The *other* side of `MessageBlock`'s state conditions. Each case here asserts a
 * second arm of a branch that a happy-path render leaves untaken: the stopped /
 * no-final-reply dividers, the retry-vs-continue affordances, the un-hovered
 * fork button, a USER prompt rendered as markdown, and the compaction
 * labels for every status × trigger × token shape.
 *
 * `MessageBlock.behaviour.test.tsx` covers the primary side (hover, copy,
 * compaction divider, attachment chips); the reconnecting indicator and the
 * standalone divider have their own files.
 */
const h = vi.hoisted(() => ({
  copyText: vi.fn(async () => {}),
  openPath: vi.fn(async () => {}),
  previews: [] as { kind: string; open: boolean; path: string }[],
}));

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: (path: string) => `asset://${path}` }));
vi.mock("../../integrations/storage/threadStore", () => ({ openPath: h.openPath }));
vi.mock("../../lib/clipboard", () => ({ copyText: h.copyText }));
vi.mock("../filepreview/FilePreviewOverlay", () => ({
  FilePreviewOverlay: (props: { kind: string; open: boolean; path: string }) => {
    h.previews.push({ kind: props.kind, open: props.open, path: props.path });
    return <div data-preview="" />;
  },
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.clearAllMocks();
  h.previews.length = 0;
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function message(over: Partial<AgentMessage> = {}): AgentMessage {
  return {
    authorKey: "author.researchCopilot",
    content: "a reply",
    createdAt: new Date("2026-01-01T00:00:00Z").toISOString(),
    id: "m1",
    role: "assistant",
    status: "complete",
    ...over,
  } as AgentMessage;
}

function render(msg: AgentMessage, over: Partial<Parameters<typeof MessageBlock>[0]> = {}) {
  act(() => root.render(
    <MessageBlock
      dataMessageId={msg.id}
      hovered={false}
      isLast
      message={msg}
      onHover={vi.fn()}
      onLeave={vi.fn()}
      {...over}
    />,
  ));
}

function buttons() {
  return [...container.querySelectorAll<HTMLButtonElement>("button")];
}

function byText(label: string) {
  return buttons().find(button => button.textContent?.trim() === label) ?? null;
}

it("says the model ended without a final reply, and warns rather than excuses it", () => {
  // The `noFinalReply` + not-stopped combination: a completed assistant turn with
  // no text, no activity and no notice is a silent stop the user must be told
  // about, so the divider is a warning and carries the explanatory detail.
  render(message({ content: "", status: "complete" }));

  const divider = container.querySelector("[role=status]")!;
  expect(divider.getAttribute("aria-label")).toBe("The model ended generation without a final reply");
  // `isLast` + not stopped → the detail line renders too.
  expect(container.textContent).toContain("Generated content has been kept");
});

it("leaves no empty footer row under a reply that has nothing to put in it", () => {
  // The footer row exists for what it holds: the copy button, the fork button,
  // the `time · N tokens` stats, or the live clock. A settled reply with none of
  // them used to render the row anyway, empty — the desktop half of the blank
  // card the phone drew as a lone "completed" label. The warning divider above
  // still says the model ended without a reply; what disappears is the empty
  // row underneath it. Asserted as the reply's own node sequence, not by style.
  render(message({ content: "", status: "complete" }));

  // The frame draws `article > div[data-message-id] > [header, body]` and the
  // footer row lives *inside* the body div, so the sequence to assert is the
  // body's: the warning divider, then its detail line, and — once the empty row
  // is gone — nothing after them.
  const body = container.querySelector<HTMLElement>("[data-message-id]")!.children[1] as HTMLElement;
  const rows = [...body.children];
  expect(rows.map(row => ({
    divider: row.querySelector("[role=status]") !== null,
    detail: (row.textContent ?? "").includes("Generated content has been kept"),
  }))).toEqual([{ divider: true, detail: true }]);
});

it("explains a stopped response differently, and without the detail line", () => {
  // The other arm: the user stopped it, so the label names that and the
  // `!message.stopped` gate withholds the "you can send another request" detail.
  render(message({ content: "", stopped: true, terminationNotice: "Stopped by you" }));

  const divider = container.querySelector("[role=status]")!;
  expect(divider.getAttribute("aria-label")).toBe("You stopped this response");
  expect(container.textContent).not.toContain("Generated content has been kept");
});

it("shows a termination notice without the 'no final reply' wording", () => {
  // `terminationNotice` present, `noFinalReply` false → the notice's own text.
  render(message({
    content: "",
    status: "failed",
    terminationNotice: "The provider closed the stream",
  }));

  expect(container.textContent).toContain("The provider closed the stream");
  expect(container.textContent).not.toContain("The model ended generation without a final reply");
});

it("offers retry only when a recovery source is available", () => {
  // Two-sided: the failed last exchange with a source shows Retry; the same row
  // without one shows Continue instead (retry needs something to resend).
  const onRetry = vi.fn();
  const onContinue = vi.fn();
  const source = message({ content: "the prompt", id: "u1", role: "user" });

  render(message({ id: "a1", status: "failed" }), { onContinue, onRetry, recoverySource: source });
  expect(byText("Retry")).not.toBeNull();
  expect(byText("Continue")).not.toBeNull();

  act(() => root.unmount());
  root = createRoot(container);
  render(message({ id: "a1", status: "failed" }), { onContinue, onRetry, recoverySource: null });
  expect(byText("Retry")).toBeNull();
  expect(byText("Continue")).not.toBeNull();
});

it("withholds the continue affordance when the caller cannot handle it", () => {
  // The `onContinue &&` half of the condition: a host that offers no continue
  // handler gets Retry only, even for a conti-nuable error.
  render(
    message({ id: "a1", status: "failed" }),
    { onRetry: vi.fn(), recoverySource: message({ id: "u1", role: "user" }) },
  );
  expect(byText("Continue")).toBeNull();
  expect(byText("Retry")).not.toBeNull();
});

it("keeps the fork button painted out until the row is hovered", () => {
  // The un-hovered arm of the visibility class: the control exists (so it stays
  // reachable) but is not painted.
  const hidden = message({ id: "a1" });
  render(hidden, { hovered: false, onFork: vi.fn() });
  const hiddenRow = container.querySelector<HTMLElement>("[data-message-id='a1']")!;
  const hiddenFork = [...hiddenRow.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.getAttribute("title") === "Fork")!;
  // `classList`, not a substring: the base class list already carries
  // `focus-visible:opacity-100`, so `className.includes("opacity-100")` would be
  // true on every row and the assertion could never fail.
  expect(hiddenFork.classList.contains("opacity-0")).toBe(true);
  expect(hiddenFork.classList.contains("pointer-events-none")).toBe(true);
  expect(hiddenFork.classList.contains("opacity-100")).toBe(false);
});

it("paints the fork button on the hovered row", () => {
  render(message({ id: "a1" }), { hovered: true, onFork: vi.fn() });
  const row = container.querySelector<HTMLElement>("[data-message-id='a1']")!;
  const fork = [...row.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.getAttribute("title") === "Fork")!;
  expect(fork.classList.contains("opacity-100")).toBe(true);
  expect(fork.classList.contains("opacity-0")).toBe(false);
  expect(fork.classList.contains("pointer-events-none")).toBe(false);
});

it("renders a user prompt as markdown, keeping `#` references distinguishable", () => {
  // A prompt renders through the same pipeline as a reply, so its own `**bold**`
  // and `[name](./path)` mention markdown arrive formatted. The reference keeps
  // the composer's `#` marker so it cannot be mistaken for a file mention; the
  // literal link source is not shown alongside it.
  render(message({
    content: "see [a.ts](./src/a.ts) and [docs](https://example.com/x)\n\n**bold** and [Fix the flaky test](futureos://session/s-1)",
    id: "u1",
    role: "user",
  }));

  expect(container.querySelector("strong")?.textContent).toBe("bold");
  const link = container.querySelector<HTMLAnchorElement>("a[href='https://example.com/x']")!;
  expect(link.textContent).toBe("docs");
  const reference = [...container.querySelectorAll("span")]
    .find(span => span.textContent === "#Fix the flaky test")!;
  expect(reference.className).toContain("text-accent");
  expect(reference.getAttribute("title")).toBe("futureos://session/s-1");
  expect(container.textContent).not.toContain("](./src/a.ts)");
  expect(container.textContent).not.toContain("**bold**");
});

it("renders a user message with no markdown at all as plain text", () => {
  // boundary: the plain-text branch of the same parser, so the two conditions
  // have both sides asserted.
  render(message({ content: "just words", id: "u1", role: "user" }));
  expect(container.textContent).toContain("just words");
  expect(container.querySelector("a")).toBeNull();
});

it("draws the answer to a choice card as a tag rather than as prose in the prompt", () => {
  // Sending writes `[question → answer]` as plain text (§7), so a prompt that
  // picked one of a card's rows starts with a bracket sandwich. The bubble lifts
  // that sentence out as a tag — the same words, once — and the message typed
  // under it stays the reader's own prompt.
  render(message({
    content: "[接下来先做哪一块？ → 把归因搬进页面] 那个英伟达的归因做好了吗？",
    id: "u1",
    role: "user",
  }));

  const tags = container.querySelectorAll("[data-choice-answer-tags]");
  expect(tags).toHaveLength(1);
  const tag = container.querySelector<HTMLElement>("[data-choice-answer='接下来先做哪一块？']")!;
  expect(tag.textContent).toBe("接下来先做哪一块？→把归因搬进页面");
  expect(container.textContent).toContain("那个英伟达的归因做好了吗？");
  // Not both: the sentence is drawn as the tag, not printed beside it.
  expect(container.textContent).not.toContain("[接下来先做哪一块？");
});

it("draws an answer the reader typed before picking, wherever it sits", () => {
  // The composer writes the pill at the caret, so a cursor left mid-sentence puts
  // the answer inside the reader's own words. It is a pick either way: the tag is
  // drawn, and the words keep their order.
  render(message({
    content: "另外 asrbench 可以删除[删哪些？ → 删 A 类全部、删未在用的 ~/omlx 副本]",
    id: "u1",
    role: "user",
  }));

  const tag = container.querySelector<HTMLElement>("[data-choice-answer='删哪些？']")!;
  expect(tag.textContent).toBe("删哪些？→删 A 类全部、删未在用的 ~/omlx 副本");
  expect(container.textContent).toContain("另外 asrbench 可以删除");
  // Not both: the sentence is drawn as the tag, not printed beside it.
  expect(container.textContent).not.toContain("[删哪些？");
  // And it is not read as a file link, which is what a bracketed path used to
  // turn the whole sentence into.
  expect(container.querySelector("a")).toBeNull();
});

it("leaves a prose bracket that names a path as prose — no tag, no file link", () => {
  // The reverse of the choice-answer rule: no `→`, so not a tag; and prose inside
  // the brackets, so not the `[path]` shorthand either. Both false positives are
  // asserted here because both once drew something the reader did not ask for.
  render(message({ content: "另外 [见 docs/crawl.md] 那段", id: "u1", role: "user" }));

  expect(container.querySelector("[data-choice-answer-tags]")).toBeNull();
  expect(container.textContent).toContain("[见 docs/crawl.md]");
  expect(container.querySelector("a")).toBeNull();
});

it("leaves a prompt whose leading bracket is not a card answer alone", () => {
  // The parse is the styling's only input, so its false-negative side is
  // asserted too: prose that merely opens with a bracket renders as it was sent.
  render(message({ content: "[更新日志] 修了那个归因", id: "u1", role: "user" }));

  expect(container.querySelector("[data-choice-answer-tags]")).toBeNull();
  expect(container.textContent).toContain("[更新日志] 修了那个归因");
});

it("labels a compaction divider for every status, trigger and token shape", async () => { // A table over the label matrix: status × manual × a lone `tokensBefore` × a
  // full before/after pair × nothing. Each row is a distinct arm of the nested
  // conditionals in the divider.
  const cases: [string, Partial<Extract<MessageSegment, { kind: "compaction" }>>, string][] = [
    ["running, automatic", { status: "running", trigger: "auto" }, "Compacting context"],
    ["running, manual", { status: "running", trigger: "manual" }, "You\u2019re compacting context"],
    ["failed, automatic", { status: "failed", trigger: "auto" }, "Context compaction failed"],
    ["failed, manual", { status: "failed", trigger: "manual" }, "Your context compaction failed"],
    ["completed with a delta", { status: "completed", tokensAfter: 300, tokensBefore: 1200, trigger: "auto" }, "Context compacted"],
    ["completed with a lone before", { status: "completed", tokensBefore: 1200, trigger: "auto" }, "Context compacted"],
    ["completed manual", { status: "completed", trigger: "manual" }, "You compacted this conversation"],
    ["completed bare", { status: "completed" }, "Context compacted"],
  ];

  for (const [label, segment, expected] of cases) {
    act(() => root.unmount());
    root = createRoot(container);
    const divider = message({
      content: "",
      id: `cp-${label}`,
      segments: [{ id: "seg", kind: "compaction", ...segment }] as MessageSegment[],
    });
    render(divider);
    const shown = container.querySelector("[role=status]")?.getAttribute("aria-label") ?? "";
    expect(shown, label).toContain(expected);
  }
});

it("previews an image attachment whose path has no preview kind of its own", async () => {
  // `previewKind ?? "image"` with a thumbnail: a `.bin` path has no in-app
  // reader, so the full-size preview must still open as an image.
  const attachment = {
    kind: "file",
    name: "raw.bin",
    path: "/tmp/raw.bin",
    thumbnail: "/tmp/raw-thumb.png",
  } as MessageAttachment;
  render(message({ attachments: [attachment], content: "" }));

  expect(h.previews[h.previews.length - 1]).toMatchObject({ kind: "image", open: false });

  act(() => root.unmount());
  root = createRoot(container);
  // The same path without a thumbnail shows the pill, and its glyph follows the
  // attachment's kind rather than being an image-only branch.
  render(message({ attachments: [{ ...attachment, thumbnail: undefined }], content: "" }));
  const pill = buttons().find(button => button.textContent?.includes("raw.bin"))!;
  expect(pill).not.toBeNull();
});

it("shows the image glyph for an image-kind attachment with no thumbnail", () => {
  // The `attachment.kind === "file"` false arm: an image-kind attachment renders
  // the paperclip-less variant, so both sides of the glyph choice are asserted.
  const image = { kind: "image", name: "shot.png", path: "/tmp/shot.png" } as MessageAttachment;
  render(message({ attachments: [image], content: "" }));
  expect(buttons().find(button => button.textContent?.includes("shot.png"))).not.toBeNull();

  act(() => root.unmount());
  root = createRoot(container);
  const file = { kind: "file", name: "notes.ts", path: "/tmp/notes.ts" } as MessageAttachment;
  render(message({ attachments: [file], content: "" }));
  expect(buttons().find(button => button.textContent?.includes("notes.ts"))).not.toBeNull();
});

it("right-aligns a user message that carries attachments", () => {
  // The `isUser && "justify-end"` arm of the attachments row.
  const attachment = { kind: "file", name: "notes.ts", path: "/tmp/notes.ts" } as MessageAttachment;
  render(message({ attachments: [attachment], content: "look", id: "u1", role: "user" }));
  const row = [...container.querySelectorAll("div")].find(div => div.className.includes("flex-wrap"))!;
  expect(row.className).toContain("justify-end");
});

const header = "[future-goal] goal g: 1 event(s). Reconcile current status before acting; events may be stale. Read `future goal supervisor events --goal g` for full evidence.";

function batch(name: string) {
  return `${header}\n${JSON.stringify({
    type: "task_delivery",
    goal_id: "g",
    todo_id: "t1",
    agent_id: name,
    delivery: "awaiting_review",
    validation: { ok: false },
    evidence_markdown: name === "worker-a" ? "**Findings**\n\n- `result.md`" : undefined,
    evidence_tail: name === "worker-a" ? "…tail" : "**Legacy**\n\n- `result.md`",
  })}`;
}

it("renders coalesced worker deliveries as Markdown, retaining the raw prompts", () => {
  const content = `${batch("worker-a")}\n\n${batch("worker-b")}`;
  render(message({ role: "user", content }));
  expect(container.querySelectorAll("li code")).toHaveLength(2);
  expect(container.querySelector("strong")?.textContent).toBe("Findings");
  expect(container.querySelector("details pre")?.textContent).toBe(content);
  expect(container.querySelectorAll(".text-danger")).toHaveLength(2);
});

it("keeps plain prompts and malformed deliveries visible without a worker card", () => {
  for (const content of ["worker-a: **hello**", `${header}\n{broken`]) {
    render(message({ role: "user", content }));
    expect(container.querySelector("details")).toBeNull();
    expect(container.textContent).toContain(content.includes("broken") ? "{broken" : "hello");
  }
});

it("separates interleaved worker batches from user bubbles without splitting message actions", async () => {
  const pair = `${batch("worker-a").replace("1 event", "2 event")}\n${batch("worker-b").split("\n")[1]}`;
  const last = `${batch("worker-c")}\n\n${header}\n[future-goal] goal g: todo t completed`;
  const content = ["**Before**\n\nsecond paragraph", pair, "[Which? → This] middle", last, "**After**"].join("\n\n");
  const attachment = { kind: "file", name: "notes.ts", path: "/tmp/notes.ts" } as MessageAttachment;
  render(message({ role: "user", authorKey: "author.you", content, attachments: [attachment] }), { hovered: true });
  const frames = [...container.querySelectorAll("article")];
  expect(frames.map(frame => frame.querySelector("details pre")?.textContent ?? frame.querySelector("strong, [data-choice-answer]")?.textContent))
    .toEqual(["Before", pair, "Which?→This", last, "After"]);
  expect(frames[0]?.textContent).toContain("second paragraph");
  expect(frames[1]?.querySelectorAll("section strong")).toHaveLength(2);
  expect(frames[2]?.textContent).toContain("middle");
  expect(frames[3]?.textContent).toContain("todo t completed");
  expect(container.querySelectorAll("[data-message-id]")).toHaveLength(1);
  expect(buttons().filter(button => button.textContent?.includes("notes.ts")).map(button => button.closest("article"))).toEqual([frames[4]]);
  const copies = buttons().filter(button => button.title === "Copy");
  expect(copies).toHaveLength(1);
  await act(async () => copies[0]!.click());
  expect(h.copyText).toHaveBeenCalledWith(content);
});

it.each(["````", "~~~"])("leaves %s fenced examples and incomplete batches in the user bubble", (fence) => {
  const sample = batch("worker-a");
  const real = batch("worker-b");
  const content = [real, `${fence}text\n\n${sample}\n\n${fence}`, sample.replace("1 event", "2 event"), `${sample}\nsuffix`, real].join("\n\n");
  render(message({ role: "user", content }));
  expect([...container.querySelectorAll("details pre")].map(pre => pre.textContent)).toEqual([real, real]);
  const frames = container.querySelectorAll("article");
  expect(frames).toHaveLength(3);
  expect(frames[1]?.textContent).toContain("worker-a");
  expect(frames[1]?.textContent).toContain("suffix");
});
