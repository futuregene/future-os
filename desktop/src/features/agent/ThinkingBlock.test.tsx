// @vitest-environment jsdom
import type { AgentMessage, MessageSegment } from "@future-os/thread-projection";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { MessageBlock } from "./MessageBlock";

/**
 * A reasoning row on the trimmed lane arrives as a boundary and no text.
 *
 * The row is still a disclosure there — the body is read the first time a reader
 * expands it — and this pins both halves: nothing is fetched for drawing the
 * reply, and the row asks for *its own* block in the run (the index the host
 * resolves the text by). Without a resolver (a local run, or a host that cannot
 * answer) the row stays the plain label it was.
 */

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const container = document.createElement("div");
let root: ReturnType<typeof createRoot> | undefined;

beforeEach(() => {
  if (!root) {
    document.body.append(container);
    root = createRoot(container);
  }
});

afterEach(() => {
  act(() => root?.unmount());
  root = undefined;
  container.innerHTML = "";
  document.body.innerHTML = "";
  container.remove();
});

const bodyless: MessageSegment = { id: "thought-1", kind: "thinking", text: "" };
const prose: MessageSegment = { id: "prose", kind: "text", text: "Visible response" };

async function render(
  segments: MessageSegment[],
  resolver?: (runId: string, index: number, settled?: boolean) => Promise<string | null>,
  { streaming = false } = {},
) {
  const message: AgentMessage = {
    id: "reply",
    runId: "run-9",
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: "",
    createdAt: "2026-09-17T00:00:00Z",
    status: streaming ? "streaming" : "complete",
    segments,
  };
  await act(async () =>
    root!.render(
      <MessageBlock
        message={message}
        hovered={false}
        onHover={() => {}}
        onLeave={() => {}}
        workspacePath="/workspace"
        onResolveReasoning={resolver}
      />,
    ),
  );
}

/** The reasoning rows' own toggles, never the folded run's summary above them. */
function thoughtRows() {
  const label = i18n.t("activity.thoughtCompleted", { ns: "agent" });
  return Array.from(container.querySelectorAll("button")).filter(
    button => button.textContent?.includes(label) && button.querySelector(".lucide-brain"),
  );
}

function thoughtRow() {
  return thoughtRows()[0];
}

/**
 * Open the folded step run a settled (or middle-of-a-stream) reply draws over
 * consecutive steps: the rows below it are what these cases are about.
 */
async function expandSteps() {
  // A settled reply folds its process behind one row first; open that.
  const process = Array.from(container.querySelectorAll("button[aria-expanded]")).find(
    button => button.textContent?.includes(i18n.t("process.show", { ns: "agent" })),
  );
  if (process && process.getAttribute("aria-expanded") === "false")
    await click(process);
  const fold = Array.from(container.querySelectorAll("button[aria-label]")).find(
    button => button.querySelector(".lucide-brain, .lucide-wrench"),
  );
  if (fold && fold.getAttribute("aria-expanded") === "false")
    await click(fold);
}

async function click(button: Element) {
  await act(async () => (button as HTMLButtonElement).click());
}

it("draws nothing extra until the row is opened, then reads its own block", async () => {
  const resolve = vi.fn().mockResolvedValue("because the test said so");
  await render([bodyless, prose], resolve);

  // Drawing the reply is not a request.
  expect(resolve).toHaveBeenCalledTimes(0);
  await expandSteps();
  const row = thoughtRow();
  expect(row, "a fetchable row is a disclosure").toBeTruthy();

  await click(row!);
  expect(resolve).toHaveBeenCalledWith("run-9", 0, true);
  expect(container.textContent).toContain("because the test said so");
});

it("reads the block the row stands for, and labels a streaming reply as unsettled", async () => {
  const resolve = vi.fn().mockResolvedValue("second thought");
  const first: MessageSegment = { id: "thought-0", kind: "thinking", text: "first thought" };
  await render([first, bodyless, prose], resolve, { streaming: true });

  // The first block already carries its body; only the second is fetched.
  expect(resolve).toHaveBeenCalledTimes(0);
  await expandSteps();
  await click(thoughtRows()[1]!);
  expect(resolve).toHaveBeenCalledWith("run-9", 1, false);
  expect(container.textContent).toContain("second thought");
});

it("says so when the body cannot be read", async () => {
  const resolve = vi.fn().mockResolvedValue(null);
  await render([bodyless, prose], resolve);
  await expandSteps();
  await click(thoughtRow()!);
  expect(container.textContent).toContain(i18n.t("activity.thoughtUnavailable", { ns: "agent" }));
});

it("reads a block only once while that read is still in flight", async () => {
  // A reader who clicks twice — or clicks again because nothing drew yet — is
  // still waiting for one read. A second request would put two answers in the
  // row in whatever order the host finishes them.
  let release: (text: string | null) => void = () => {};
  const resolve = vi.fn(() => new Promise<string | null>((done) => {
    release = done;
  }));
  await render([bodyless, prose], resolve);
  await expandSteps();
  const row = thoughtRow()!;
  await click(row);
  // Collapse and reopen before the read lands: reopening must not queue a
  // second request for a body that is already on its way.
  await click(row);
  await click(row);
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(container.textContent).toContain(i18n.t("activity.thoughtLoading", { ns: "agent" }));
  await act(async () => release("one answer"));
  expect(container.textContent).toContain("one answer");
  expect(resolve).toHaveBeenCalledTimes(1);
});

it("says so when the read fails instead of leaving the row open on nothing", async () => {
  const resolve = vi.fn().mockRejectedValue(new Error("host went away"));
  await render([bodyless, prose], resolve);
  await expandSteps();
  await click(thoughtRow()!);
  expect(container.textContent).toContain(i18n.t("activity.thoughtUnavailable", { ns: "agent" }));
});

it("is a plain label when nothing can fetch it", async () => {
  await render([bodyless, prose]);
  await expandSteps();
  // No resolver: rendering a chevron anyway would open an empty box, which is
  // exactly the complaint this row's shape is answering.
  expect(thoughtRow()).toBeUndefined();
  expect(container.textContent).toContain(i18n.t("activity.thoughtCompleted", { ns: "agent" }));
});

it("reopening a row it already read does not ask again", async () => {
  const resolve = vi.fn().mockResolvedValue("because the test said so");
  await render([bodyless, prose], resolve);

  await expandSteps();
  await click(thoughtRow()!);
  await click(thoughtRow()!);
  expect(container.textContent).not.toContain("because the test said so");
  await click(thoughtRow()!);
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(container.textContent).toContain("because the test said so");
});

it("reads a block again once it settles, because what it read was a prefix", async () => {
  // A block can be read while the model is still writing it, and what comes back
  // is the thought so far. Keeping that body once the block settles would show a
  // prefix as the whole thought, so opening the settled row reads it again.
  const resolve = vi.fn()
    .mockResolvedValueOnce("a thought so far")
    .mockResolvedValueOnce("a thought, complete");
  const thinkingLabel = i18n.t("activity.thinking", { ns: "agent" });
  const streamingRow = () =>
    Array.from(container.querySelectorAll("button")).find(
      button => button.textContent?.includes(thinkingLabel) && button.querySelector(".lucide-brain"),
    );
  // The reasoning block is the reply's open slice, so the row is the one being
  // written and its read is unsettled.
  await render([prose, bodyless], resolve, { streaming: true });
  await click(streamingRow()!);
  expect(resolve).toHaveBeenCalledWith("run-9", 0, false);
  expect(container.textContent).toContain("a thought so far");

  // The reply settles under the still-open row: its body stays as it was read.
  await render([prose, bodyless], resolve, { streaming: false });
  await expandSteps();
  expect(container.textContent).toContain("a thought so far");

  await click(thoughtRow()!);
  await click(thoughtRow()!);
  expect(resolve).toHaveBeenCalledTimes(2);
  expect(resolve).toHaveBeenLastCalledWith("run-9", 0, true);
  expect(container.textContent).toContain("a thought, complete");
});
