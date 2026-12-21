import type { StreamingMarkdownWorkerRequest, StreamingMarkdownWorkerResponse } from "./streamingMarkdown.worker";
// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../test/renderHook";
import { projectStreamingMarkdown } from "./streamingMarkdownBlocks";
import { createStreamingMarkdownWorkerResponder } from "./streamingMarkdownWorkerProtocol";
import { useStreamingMarkdownBlocks } from "./useStreamingMarkdownBlocks";

class ProtocolWorker {
  static instances: ProtocolWorker[] = [];
  onmessage: ((event: MessageEvent<StreamingMarkdownWorkerResponse>) => void) | null = null;
  onerror: ((event: ErrorEvent) => void) | null = null;
  posted: StreamingMarkdownWorkerRequest[] = [];
  responses: StreamingMarkdownWorkerResponse[] = [];
  pending: StreamingMarkdownWorkerRequest | null = null;
  terminated = false;
  resyncNext = false;
  private responder = createStreamingMarkdownWorkerResponder();

  constructor() {
    ProtocolWorker.instances.push(this);
  }

  postMessage(request: StreamingMarkdownWorkerRequest) {
    this.posted.push(request);
    this.pending = request;
  }

  finish() {
    const request = this.pending;
    if (!request)
      throw new Error("no request in flight");
    this.pending = null;
    let response: StreamingMarkdownWorkerResponse;
    if (this.resyncNext) {
      this.resyncNext = false;
      const generation = "generation" in request ? request.generation : 1;
      const version = !("type" in request) ? 1 : request.type === "init" ? request.version : request.baseVersion;
      const consumedLength = "type" in request && (request.type === "append" || request.type === "finalize") ? request.offset : 0;
      response = { type: "resync", id: request.id, generation, version, consumedLength, reason: "version" };
    }
    else {
      response = this.responder(request);
    }
    this.responses.push(response);
    const data = structuredClone(response);
    this.onmessage?.call(this as unknown as Worker, { data } as MessageEvent<StreamingMarkdownWorkerResponse>);
  }

  fail() {
    this.onerror?.call(this as unknown as Worker, {} as ErrorEvent);
  }

  terminate() {
    this.terminated = true;
  }
}

beforeEach(() => {
  ProtocolWorker.instances = [];
  vi.stubGlobal("Worker", ProtocolWorker);
});

function mountStreaming(initialText: string, initialLive = true) {
  let text = initialText;
  let live = initialLive;
  const h = renderHook(() => useStreamingMarkdownBlocks(text, live));
  return {
    get current() {
      return h.current;
    },
    worker() {
      return ProtocolWorker.instances[ProtocolWorker.instances.length - 1]!;
    },
    update(nextText: string, nextLive = live) {
      text = nextText;
      live = nextLive;
      h.rerender();
    },
    unmount: h.unmount,
  };
}

function finish(worker: ProtocolWorker) {
  act(() => worker.finish());
}

function joined(blocks: Array<{ content: string }>): string {
  return blocks.map(block => block.content).join("");
}

describe("incremental markdown worker transport", () => {
  it("sends one init plus append tails and cuts logical round-trip bytes by >90%", () => {
    const chunks = Array.from({ length: 128 }, (_, index) => `p${index} `.padEnd(256, "x"));
    let text = "";
    let fullTextBaseline = 0;
    const harness = mountStreaming("", true);
    const worker = harness.worker();
    finish(worker);
    for (const chunk of chunks) {
      text += chunk;
      fullTextBaseline += text.length;
      harness.update(text);
      finish(worker);
    }
    harness.update(text, false);
    finish(worker);

    const posted = worker.posted;
    expect(posted[0]).toMatchObject({ type: "init", generation: 1, version: 1, text: "" });
    expect(posted.slice(1, -1).every(request => "type" in request && request.type === "append")).toBe(true);
    expect(posted[posted.length - 1]).toMatchObject({ type: "finalize", generation: 1 });
    const sentChars = posted.reduce((total, request) => {
      if (!("type" in request))
        return total;
      if (request.type === "init")
        return total + request.text.length;
      if (request.type === "append")
        return total + request.tail.length;
      return total;
    }, 0);
    // Every appended character crosses the boundary once, instead of resending
    // the whole growing document on every update.
    expect(sentChars).toBe(text.length);
    expect(sentChars).toBeLessThan(fullTextBaseline * 0.1);
    expect(worker.responses.every(response => response.type !== "blocks" || response.text === undefined)).toBe(true);
    expect(joined(harness.current)).toBe(text);
    expect(harness.current).toEqual(projectStreamingMarkdown(text, false));
    expect(worker.terminated).toBe(true);
    harness.unmount();
  }, 60_000);

  it.each([
    ["small prose", "# Title\n\n**bold** and [link](https://example.com)\n\n- one\n- two", 1],
    ["table rows", "| A | B |\n| --- | --- |\n| one | two |\n| **three** | four |", 3],
    ["Chinese and emoji split across code units", "中文😀分段🙂行内 `code` 结束", 1],
    ["single long code block", `\`\`\`ts\n${"const value = 1;\n".repeat(120)}\`\`\``, 53],
  ])("renders the same final blocks as full parsing for %s", (_label, source, step) => {
    const harness = mountStreaming(source.slice(0, 1), true);
    const worker = harness.worker();
    finish(worker);
    for (let end = 1 + step; end < source.length; end += step) {
      harness.update(source.slice(0, end));
      finish(worker);
    }
    harness.update(source, false);
    finish(worker);
    expect(worker.posted.every((request, index) => index === 0 || !("type" in request) || request.type !== "init")).toBe(true);
    expect(joined(harness.current)).toBe(source);
    expect(harness.current).toEqual(projectStreamingMarkdown(source, false));
    expect(harness.current.every(block => !block.live)).toBe(true);
    expect(worker.terminated).toBe(true);
    harness.unmount();
  }, 60_000);

  it("finalizes unchanged text even when no characters changed", () => {
    const text = "## done\n\n**complete**";
    const harness = mountStreaming(text, true);
    const worker = harness.worker();
    finish(worker);
    expect(worker.posted).toHaveLength(1);
    harness.update(text, false);
    expect(worker.posted).toHaveLength(2);
    expect(worker.posted[1]).toMatchObject({ type: "finalize", generation: 1, baseVersion: 1, version: 2, offset: text.length });
    finish(worker);
    expect(worker.terminated).toBe(true);
    expect(worker.responses[worker.responses.length - 1]).toMatchObject({ type: "blocks", live: false });
    expect(harness.current).toEqual(projectStreamingMarkdown(text, false));
    harness.unmount();
  }, 30_000);

  it("resets with a new generation when a prefix-compatible stream is rewritten", () => {
    const first = "| A | B |\n| --- | --- |\n| one | two |";
    const harness = mountStreaming(first, true);
    const worker = harness.worker();
    finish(worker);
    harness.update(`${first}\n| three | four |`);
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({ type: "append", generation: 1, offset: first.length });
    finish(worker);

    const rewritten = "intro paragraph\n\n- **item**";
    harness.update(rewritten);
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({ type: "init", generation: 2, version: 1, text: rewritten });
    finish(worker);
    expect(harness.current).toEqual(projectStreamingMarkdown(rewritten, true));

    harness.update(`${rewritten} more`);
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({
      type: "append",
      generation: 2,
      baseVersion: 1,
      version: 2,
      offset: rewritten.length,
      tail: " more",
    });
    finish(worker);
    expect(joined(harness.current)).toBe(`${rewritten} more`);
    expect(harness.current).toEqual(projectStreamingMarkdown(`${rewritten} more`, true));
    harness.unmount();
  }, 60_000);

  it("drops the in-flight response from the old document when a rewrite intervenes", () => {
    const first = "alpha\n\nactive";
    const harness = mountStreaming(first, true);
    const worker = harness.worker();
    const rewritten = "completely new document";
    // The rewrite arrives while the initial request is still unanswered.
    harness.update(rewritten);
    finish(worker);
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({ type: "init", generation: 2, version: 1, text: rewritten });
    // The stale first-document blocks must not be pinned as a prefix of the new text.
    expect(harness.current.map(({ content, live, start }) => ({ content, live, start }))).toEqual([{ content: rewritten, live: true, start: 0 }]);
    finish(worker);
    expect(harness.current).toEqual(projectStreamingMarkdown(rewritten, true));
    expect(joined(harness.current)).toBe(rewritten);
    harness.unmount();
  }, 30_000);

  it("resyncs after a version mismatch and continues from the new generation", () => {
    const harness = mountStreaming("hello", true);
    const worker = harness.worker();
    finish(worker);
    harness.update("hello world");
    worker.resyncNext = true;
    finish(worker);
    expect(worker.responses[worker.responses.length - 1]).toMatchObject({ type: "resync", reason: "version" });
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({ type: "init", generation: 2, version: 1, text: "hello world" });
    finish(worker);
    expect(harness.current).toEqual(projectStreamingMarkdown("hello world", true));
    harness.update("hello world again");
    expect(worker.posted[worker.posted.length - 1]).toMatchObject({
      type: "append",
      generation: 2,
      baseVersion: 1,
      version: 2,
      offset: "hello world".length,
      tail: " again",
    });
    finish(worker);
    expect(joined(harness.current)).toBe("hello world again");
    harness.unmount();
  }, 30_000);

  it("falls back to bounded plain rendering on a large mid-stream crash, then recovers", () => {
    let text = "x".repeat(9000);
    const harness = mountStreaming(text, true);
    const first = harness.worker();
    expect(harness.current.map(({ content, live, start }) => ({ content, live, start }))).toEqual([{ content: text, live: true, start: 0 }]);
    act(() => first.fail());
    expect(first.terminated).toBe(true);
    // Above the synchronous parse bound, the fallback preserves source as text
    // instead of parsing the huge document on the UI thread.
    expect(harness.current[0]?.document?.nodes).toEqual([{ type: "paragraph", children: [{ type: "text", text }] }]);

    text += " tail";
    harness.update(text);
    const second = harness.worker();
    expect(second).not.toBe(first);
    expect(second.posted[0]).toMatchObject({ type: "init", text });
    finish(second);
    expect(second.terminated).toBe(false);
    harness.update(text, false);
    finish(second);
    expect(harness.current).toEqual(projectStreamingMarkdown(text, false));
    expect(second.terminated).toBe(true);
    harness.unmount();
  }, 30_000);

  it("ignores stale generation and version replies while waiting for the active response", () => {
    let text = "first\n\n";
    const harness = mountStreaming(text, true);
    const worker = harness.worker();
    finish(worker);
    text += "second";
    harness.update(text);
    const active = worker.posted[worker.posted.length - 1]!;
    expect(active).toMatchObject({ type: "append", id: 2, generation: 1, baseVersion: 1, version: 2 });
    expect(joined(harness.current)).toBe(text);

    // A reply from an old document generation must not reach the projection.
    act(() => {
      worker.onmessage?.call(worker as unknown as Worker, {
        data: {
          type: "blocks",
          id: 1,
          generation: 99,
          version: 2,
          live: true,
          firstInvalidIndex: 0,
          blocks: [{ content: "WRONG", live: true, start: 0, parsed: true }],
          consumedLength: 5,
        },
      } as MessageEvent<StreamingMarkdownWorkerResponse>);
    });
    // Nor may an older version of the same generation roll the UI back.
    act(() => {
      worker.onmessage?.call(worker as unknown as Worker, {
        data: {
          type: "blocks",
          id: 1,
          generation: 1,
          version: 1,
          live: true,
          firstInvalidIndex: 0,
          blocks: projectStreamingMarkdown("first\n\n", true),
          consumedLength: 7,
        },
      } as MessageEvent<StreamingMarkdownWorkerResponse>);
    });
    expect(joined(harness.current)).toBe(text);
    expect(harness.current.some(block => block.content.includes("WRONG"))).toBe(false);
    finish(worker);
    expect(joined(harness.current)).toBe(text);
    expect(harness.current).toEqual(projectStreamingMarkdown(text, true));
    harness.unmount();
  }, 30_000);
});
