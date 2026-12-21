import type { StreamingMarkdownBlocksResponse, StreamingMarkdownWorkerRequest } from "./streamingMarkdown.worker";
// @vitest-environment jsdom
import { parseFutureMarkdown } from "@future-os/markdown";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { projectStreamingMarkdown } from "./streamingMarkdownBlocks";
import { createStreamingMarkdownWorkerResponder } from "./streamingMarkdownWorkerProtocol";

const posted: StreamingMarkdownBlocksResponse[] = [];

beforeEach(async () => {
  posted.length = 0;
  vi.stubGlobal("postMessage", (message: StreamingMarkdownBlocksResponse) => {
    posted.push(message);
  });
  // Importing the module installs the scope's message handler, exactly as the
  // real worker entry point does.
  await import("./streamingMarkdown.worker");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

function deliver(request: StreamingMarkdownWorkerRequest) {
  const scope = globalThis as unknown as { onmessage: ((event: MessageEvent<StreamingMarkdownWorkerRequest>) => void) | null };
  scope.onmessage?.({ data: request } as MessageEvent<StreamingMarkdownWorkerRequest>);
}

describe("streaming markdown worker entry", () => {
  it("projects a request into blocks split at top-level boundaries", () => {
    deliver({ id: 7, live: true, text: "# Title\n\nbody text" });
    expect(posted).toHaveLength(1);
    const response = posted[0]!;
    expect(response.id).toBe(7);
    expect(response.text).toBe("# Title\n\nbody text");
    expect(response.blocks.map(block => block.content)).toEqual(["# Title\n\n", "body text"]);
    // Only the growing tail is live; the completed block is frozen.
    expect(response.blocks.map(block => block.live)).toEqual([false, true]);
    expect(response.blocks[1]?.document?.nodes[0]).toMatchObject({
      children: [{ text: "body text", type: "text" }],
      type: "paragraph",
    });
    // The first parse in a process loads the whole remark pipeline; on a busy
    // machine that alone can take longer than the default timeout.
  }, 30_000);

  it("answers each request with its own id and live flag", () => {
    deliver({ id: 1, live: true, text: "one" });
    deliver({ id: 2, live: false, text: "one two" });
    expect(posted.map(response => response.id)).toEqual([1, 2]);
    const blocks = posted[1]?.blocks ?? [];
    expect(blocks[blocks.length - 1]?.live).toBe(false);
    // The projector keeps its previous document, so the second answer is a
    // prefix-extension of the first.
    expect(posted[1]?.text).toBe("one two");
  }, 30_000);

  it("answers an empty request with no blocks", () => {
    deliver({ id: 3, live: true, text: "" });
    expect(posted[0]?.blocks).toEqual([]);
  }, 30_000);

  it("handles a very long single-line request without dropping it", () => {
    const text = "x".repeat(50_000);
    deliver({ id: 4, live: true, text });
    expect(posted[0]?.blocks).toHaveLength(1);
    expect(posted[0]?.blocks[0]?.content).toBe(text);
  }, 30_000);
});

describe("incremental worker transport protocol", () => {
  function reconstruct(previous: ReturnType<typeof projectStreamingMarkdown>, firstInvalidIndex: number, tail: ReturnType<typeof projectStreamingMarkdown>) {
    return [...previous.slice(0, firstInvalidIndex), ...tail];
  }

  it("sends only the appended tail and changed block suffix", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const initText = "# Title\n\nfirst paragraph";
    const init = respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text: initText });
    expect(init.type).toBe("blocks");
    if (init.type !== "blocks") {
      throw new Error("expected blocks");
    }
    expect(init.text).toBeUndefined();
    expect(init.firstInvalidIndex).toBe(0);
    expect(init.consumedLength).toBe(initText.length);
    expect(init.blocks).toHaveLength(2);

    const tail = " and more";
    const append = respond({
      type: "append",
      id: 2,
      generation: 1,
      baseVersion: 1,
      version: 2,
      offset: initText.length,
      live: true,
      tail,
    });
    expect(append.type).toBe("blocks");
    if (append.type !== "blocks") {
      throw new Error("expected blocks");
    }
    // The heading did not change, so only the trailing paragraph is sent back.
    expect(append.firstInvalidIndex).toBe(1);
    expect(append.blocks).toHaveLength(1);
    expect(append.blocks[0]?.content).toBe(`${initText.split("\n\n")[1]}${tail}`);
    expect(append.consumedLength).toBe(initText.length + tail.length);
    expect(append.text).toBeUndefined();
    const full = `${initText}${tail}`;
    expect(reconstruct(init.blocks, append.firstInvalidIndex, append.blocks).flatMap(block => block.document!.nodes))
      .toEqual(parseFutureMarkdown(full).nodes);
  }, 30_000);

  it("validates UTF-16 offsets when a surrogate pair is split across appends", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const high = "中文\uD83D";
    const low = "\uDE00 tail";
    respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text: high });
    const appended = respond({ type: "append", id: 2, generation: 1, baseVersion: 1, version: 2, offset: high.length, live: true, tail: low });
    expect(appended.type).toBe("blocks");
    if (appended.type !== "blocks") {
      throw new Error("expected blocks");
    }
    expect(appended.consumedLength).toBe("中文😀 tail".length);
    expect(appended.blocks.map(block => block.content).join("")).toBe("中文😀 tail");
    const resync = respond({ type: "append", id: 3, generation: 1, baseVersion: 2, version: 3, offset: high.length + low.length + 1, live: true, tail: "!" });
    expect(resync).toMatchObject({ type: "resync", reason: "offset", consumedLength: "中文😀 tail".length });
  }, 30_000);

  it("requests a reset when generation or base version does not match", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    respond({ type: "init", id: 1, generation: 4, version: 2, live: true, text: "abc" });
    expect(respond({ type: "append", id: 2, generation: 3, baseVersion: 2, version: 3, offset: 3, live: true, tail: "d" }))
      .toMatchObject({ type: "resync", reason: "generation", generation: 4, version: 2, consumedLength: 3 });
    expect(respond({ type: "append", id: 3, generation: 4, baseVersion: 1, version: 2, offset: 3, live: true, tail: "d" }))
      .toMatchObject({ type: "resync", reason: "version", generation: 4, version: 2, consumedLength: 3 });
    expect(respond({ type: "finalize", id: 4, generation: 4, baseVersion: 2, version: 3, offset: 2 }))
      .toMatchObject({ type: "resync", reason: "offset" });
  }, 30_000);

  it("clears old parser boundaries on a generation reset", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const table = "| A | B |\n| --- | --- |\n| one | two |";
    respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text: table });
    respond({ type: "append", id: 2, generation: 1, baseVersion: 1, version: 2, offset: table.length, live: true, tail: "\n| three | four |" });
    // Rewrite with a document whose prefix no longer matches: a new generation
    // must replace all blocks instead of patching the stale table suffix.
    const replacement = "# Summary\n\nnew **text**";
    const reset = respond({ type: "init", id: 3, generation: 2, version: 1, live: true, text: replacement });
    expect(reset.type).toBe("blocks");
    if (reset.type !== "blocks") {
      throw new Error("expected blocks");
    }
    expect(reset.generation).toBe(2);
    expect(reset.firstInvalidIndex).toBe(0);
    expect(reset.blocks.map(block => block.content)).toEqual(["# Summary\n\n", "new **text**"]);
    expect(reset.blocks[1]?.document?.nodes[0]).toMatchObject({ children: [{ type: "text", text: "new " }, { type: "strong" }] });
    expect(respond({ type: "append", id: 4, generation: 1, baseVersion: 2, version: 3, offset: table.length + 16, live: true, tail: "!" }))
      .toMatchObject({ type: "resync", reason: "generation", generation: 2 });
  }, 30_000);

  it("finalizes unchanged text with a full-parse validation payload", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const text = "| A | B |\n| --- | --- |\n| one | **two** |";
    const init = respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text });
    expect(init.type).toBe("blocks");
    const final = respond({ type: "finalize", id: 2, generation: 1, baseVersion: 1, version: 2, offset: text.length });
    expect(final.type).toBe("blocks");
    if (final.type !== "blocks") {
      throw new Error("expected blocks");
    }
    expect(final.live).toBe(false);
    expect(final.consumedLength).toBe(text.length);
    const prefix = init.type === "blocks" ? init.blocks.slice(0, final.firstInvalidIndex) : [];
    const full = reconstruct(prefix, 0, final.blocks);
    expect(full).toEqual(projectStreamingMarkdown(text, false));
    expect(full.every(block => !block.live)).toBe(true);
  }, 30_000);
});
