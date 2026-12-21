import type {
  StreamingMarkdownBlocksResponse,
  StreamingMarkdownWorkerRequest,
} from "../../../desktop/src/features/markdown/streamingMarkdownWorkerProtocol";
import { describe, expect, it } from "vitest";
import { projectStreamingMarkdown } from "../../../desktop/src/features/markdown/streamingMarkdownBlocks";
import {
  createStreamingMarkdownWorkerResponder,
  firstInvalidBlockIndex,
} from "../../../desktop/src/features/markdown/streamingMarkdownWorkerProtocol";

interface WireMeasurement {
  requestTextChars: number;
  responseTextChars: number;
  responseBlockChars: number;
  requestJsonBytes: number;
  responseJsonBytes: number;
  submissions: number;
  finalBlocks: ReturnType<typeof projectStreamingMarkdown>;
}

function jsonBytes(value: unknown): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

function measureLegacy(chunks: string[]): WireMeasurement {
  const respond = createStreamingMarkdownWorkerResponder();
  let text = "";
  const result: WireMeasurement = {
    requestTextChars: 0,
    responseTextChars: 0,
    responseBlockChars: 0,
    requestJsonBytes: 0,
    responseJsonBytes: 0,
    submissions: 0,
    finalBlocks: [],
  };
  let id = 0;
  for (const chunk of chunks) {
    text += chunk;
    const request = { id: id++, live: true, text };
    const response = respond(request);
    result.submissions += 1;
    result.requestTextChars += request.text.length;
    result.requestJsonBytes += jsonBytes(request);
    result.responseJsonBytes += jsonBytes(response);
    if (response.type === "blocks") {
      result.responseTextChars += response.text?.length ?? 0;
      result.responseBlockChars += response.blocks.reduce((sum, block) => sum + block.content.length, 0);
    }
  }
  const finalRequest = { id: id++, live: false, text };
  const finalResponse = respond(finalRequest);
  result.submissions += 1;
  result.requestTextChars += finalRequest.text.length;
  result.requestJsonBytes += jsonBytes(finalRequest);
  result.responseJsonBytes += jsonBytes(finalResponse);
  if (finalResponse.type === "blocks") {
    result.responseTextChars += finalResponse.text?.length ?? 0;
    result.responseBlockChars += finalResponse.blocks.reduce((sum, block) => sum + block.content.length, 0);
    result.finalBlocks = finalResponse.blocks;
  }
  return result;
}

function measureIncremental(chunks: string[], generation = 1): WireMeasurement {
  const respond = createStreamingMarkdownWorkerResponder();
  let text = "";
  let version = 1;
  let id = 0;
  let blocks: WireMeasurement["finalBlocks"] = [];
  const result: WireMeasurement = {
    requestTextChars: 0,
    responseTextChars: 0,
    responseBlockChars: 0,
    requestJsonBytes: 0,
    responseJsonBytes: 0,
    submissions: 0,
    finalBlocks: [],
  };
  const init: StreamingMarkdownWorkerRequest = { type: "init", id: id++, generation, version, live: true, text: "" };
  let response = respond(init);
  result.submissions += 1;
  result.requestJsonBytes += jsonBytes(init);
  result.responseJsonBytes += jsonBytes(response);
  if (response.type === "blocks") {
    result.responseBlockChars += response.blocks.reduce((sum, block) => sum + block.content.length, 0);
    blocks = response.blocks;
  }
  for (const chunk of chunks) {
    const request: StreamingMarkdownWorkerRequest = {
      type: "append",
      id: id++,
      generation,
      baseVersion: version,
      version: version + 1,
      offset: text.length,
      live: true,
      tail: chunk,
    };
    version += 1;
    response = respond(request);
    result.submissions += 1;
    result.requestTextChars += chunk.length;
    result.requestJsonBytes += jsonBytes(request);
    result.responseJsonBytes += jsonBytes(response);
    expect(response.type).toBe("blocks");
    if (response.type === "blocks") {
      expect(response.text).toBeUndefined();
      expect(response.consumedLength).toBe(text.length + chunk.length);
      result.responseBlockChars += response.blocks.reduce((sum, block) => sum + block.content.length, 0);
      blocks = [...blocks.slice(0, response.firstInvalidIndex), ...response.blocks];
    }
    text += chunk;
  }
  const finalize: StreamingMarkdownWorkerRequest = {
    type: "finalize",
    id: id++,
    generation,
    baseVersion: version,
    version: version + 1,
    offset: text.length,
  };
  response = respond(finalize);
  result.submissions += 1;
  result.requestJsonBytes += jsonBytes(finalize);
  result.responseJsonBytes += jsonBytes(response);
  expect(response.type).toBe("blocks");
  if (response.type === "blocks") {
    expect(response.text).toBeUndefined();
    expect(response.consumedLength).toBe(text.length);
    result.responseBlockChars += response.blocks.reduce((sum, block) => sum + block.content.length, 0);
    blocks = [...blocks.slice(0, response.firstInvalidIndex), ...response.blocks];
  }
  result.finalBlocks = blocks;
  return result;
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D2] ${JSON.stringify(payload)}`);
}

function joined(blocks: Array<{ content: string }>): string {
  return blocks.map(block => block.content).join("");
}

function comparableBlocks(blocks: ReturnType<typeof projectStreamingMarkdown>) {
  return blocks.map(({ content, live, start, parsed }) => ({ content, live, start, parsed }));
}

describe("D2 independent verification: incremental markdown worker transport", () => {
  it("transfers only appended tails for a 1 MiB stream and matches full parsing", () => {
    // 1 MiB UTF-16 code units. Mix prose, a table, and a fenced code block so
    // the parser's block boundaries are exercised across chunk boundaries.
    const chunkSize = 16384;
    const chunkCount = 64;
    const chunks: string[] = [];
    for (let index = 0; index < chunkCount; index += 1) {
      const prefix = index % 32 === 0
        ? `## Section ${index}\n\n`
        : index % 16 === 0
          ? "```ts\nconst value = 1;\n```\n\n"
          : index % 8 === 0
            ? "| A | B |\n| --- | --- |\n| one | two |\n"
            : "";
      const body = `Paragraph ${index}: ${"lorem ipsum dolor sit amet ".repeat(300)}`;
      const chunk = `${prefix}${body}`.slice(0, chunkSize).padEnd(chunkSize, "x");
      chunks.push(chunk);
    }
    const source = chunks.join("");
    expect(source.length).toBe(1_048_576);
    expect(chunks).toHaveLength(chunkCount);

    const legacy = measureLegacy(chunks);
    const incremental = measureIncremental(chunks);
    const expected = projectStreamingMarkdown(source, false);
    expect(joined(legacy.finalBlocks)).toBe(source);
    expect(comparableBlocks(legacy.finalBlocks)).toEqual(comparableBlocks(expected));
    expect(comparableBlocks(incremental.finalBlocks)).toEqual(comparableBlocks(expected));
    expect(joined(incremental.finalBlocks)).toBe(source);

    expect(incremental.requestTextChars).toBe(source.length);
    expect(incremental.requestTextChars).toBeLessThan(legacy.requestTextChars * 0.1);
    expect(incremental.responseTextChars).toBe(0);
    expect(incremental.responseJsonBytes).toBeLessThan(legacy.responseJsonBytes);
    metric({
      sourceChars: source.length,
      legacySubmissions: legacy.submissions,
      incrementalSubmissions: incremental.submissions,
      legacyRequestTextChars: legacy.requestTextChars,
      incrementalRequestTextChars: incremental.requestTextChars,
      requestTextReductionPct: Number(((1 - incremental.requestTextChars / legacy.requestTextChars) * 100).toFixed(4)),
      legacyResponseTextChars: legacy.responseTextChars,
      incrementalResponseTextChars: incremental.responseTextChars,
      legacyResponseBlockChars: legacy.responseBlockChars,
      incrementalResponseBlockChars: incremental.responseBlockChars,
      legacyRequestJsonBytes: legacy.requestJsonBytes,
      incrementalRequestJsonBytes: incremental.requestJsonBytes,
      requestJsonReductionPct: Number(((1 - incremental.requestJsonBytes / legacy.requestJsonBytes) * 100).toFixed(2)),
      legacyResponseJsonBytes: legacy.responseJsonBytes,
      incrementalResponseJsonBytes: incremental.responseJsonBytes,
      responseJsonReductionPct: Number(((1 - incremental.responseJsonBytes / legacy.responseJsonBytes) * 100).toFixed(2)),
      finalBlocksEqual: JSON.stringify(comparableBlocks(incremental.finalBlocks)) === JSON.stringify(comparableBlocks(expected)),
    });
  });

  it("matches full parsing on small prose, tables, long code, and split Chinese/emoji", () => {
    const cases: Array<[string, string, number]> = [
      ["small prose", "# Title\n\n**bold** and [link](https://example.com)\n\n- one\n- two", 3],
      ["table rows", "| A | B |\n| --- | --- |\n| one | two |\n| **three** | four |", 5],
      ["Chinese and emoji split across UTF-16 units", "中文😀分段🙂行内 `code` 结束", 1],
      ["single long code block", `\`\`\`ts\n${"const value = 1;\n".repeat(80)}\`\`\``, 37],
    ];
    for (const [label, source, step] of cases) {
      expect(Buffer.byteLength(source, "utf8"), label).toBeGreaterThan(0);
      const chunks: string[] = [];
      for (let start = 0; start < source.length; start += step)
        chunks.push(source.slice(start, start + step));
      const incremental = measureIncremental(chunks);
      const expected = projectStreamingMarkdown(source, false);
      expect(comparableBlocks(incremental.finalBlocks), label).toEqual(comparableBlocks(expected));
      expect(joined(incremental.finalBlocks), label).toBe(source);
    }
  });

  it("patches only the invalidated block suffix and keeps the prefix objects", () => {
    const blocks = [
      { content: "a", live: false, start: 0 },
      { content: "b", live: false, start: 1 },
      { content: "c", live: true, start: 2 },
    ] as const;
    const samePrefix = [
      { content: "a", live: false, start: 0 },
      { content: "b", live: false, start: 1 },
      { content: "c changed", live: true, start: 2 },
    ] as const;
    expect(firstInvalidBlockIndex(blocks, samePrefix)).toBe(2);
    expect(firstInvalidBlockIndex(blocks, [
      { content: "a", live: false, start: 0 },
      { content: "B", live: false, start: 1 },
      { content: "c", live: true, start: 2 },
    ])).toBe(1);
    expect(firstInvalidBlockIndex(blocks, blocks)).toBe(3);

    const respond = createStreamingMarkdownWorkerResponder();
    const initial = respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text: "first\n\nsecond" }) as StreamingMarkdownBlocksResponse;
    expect(initial.type).toBe("blocks");
    expect(initial.blocks.length).toBeGreaterThan(1);
    const prefixObject = initial.blocks[0]!;
    const appended = respond({
      type: "append",
      id: 2,
      generation: 1,
      baseVersion: 1,
      version: 2,
      offset: "first\n\nsecond".length,
      live: true,
      tail: "\n\nthird",
    }) as StreamingMarkdownBlocksResponse;
    expect(appended.type).toBe("blocks");
    expect(appended.firstInvalidIndex).toBe(initial.blocks.length - 1);
    // The caller keeps the untouched prefix, so the shared block object survives.
    const reconstructed = [...initial.blocks.slice(0, appended.firstInvalidIndex), ...appended.blocks];
    expect(reconstructed[0]).toBe(prefixObject);
    expect(joined(reconstructed)).toBe("first\n\nsecond\n\nthird");
  });

  it("resyncs on version, offset, and generation mismatches instead of guessing", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const init = respond({ type: "init", id: 1, generation: 1, version: 4, live: true, text: "abc" }) as StreamingMarkdownBlocksResponse;
    expect(init).toMatchObject({ type: "blocks", generation: 1, version: 4, consumedLength: 3 });
    expect(init.text).toBeUndefined();

    expect(respond({ type: "append", id: 2, generation: 1, baseVersion: 3, version: 5, offset: 3, live: true, tail: "d" }))
      .toMatchObject({ type: "resync", reason: "version", generation: 1, version: 4, consumedLength: 3 });
    expect(respond({ type: "append", id: 3, generation: 1, baseVersion: 4, version: 5, offset: 2, live: true, tail: "d" }))
      .toMatchObject({ type: "resync", reason: "offset", generation: 1, version: 4, consumedLength: 3 });
    expect(respond({ type: "append", id: 4, generation: 2, baseVersion: 4, version: 5, offset: 3, live: true, tail: "d" }))
      .toMatchObject({ type: "resync", reason: "generation", generation: 1, version: 4, consumedLength: 3 });

    const ok = respond({ type: "append", id: 5, generation: 1, baseVersion: 4, version: 5, offset: 3, live: true, tail: "d" }) as StreamingMarkdownBlocksResponse;
    expect(ok).toMatchObject({ type: "blocks", generation: 1, version: 5, consumedLength: 4 });

    // A fresh generation after a rewrite parses the full source again.
    const rewrittenSource = "rewritten\n\n**doc**";
    const rewritten = respond({ type: "init", id: 6, generation: 2, version: 1, live: true, text: rewrittenSource }) as StreamingMarkdownBlocksResponse;
    expect(rewritten).toMatchObject({ type: "blocks", generation: 2, version: 1, consumedLength: rewrittenSource.length });
    expect(rewritten.blocks).toEqual(projectStreamingMarkdown(rewrittenSource, true));
    expect(respond({ type: "append", id: 7, generation: 2, baseVersion: 1, version: 2, offset: rewrittenSource.length, live: true, tail: "\n\nend" }))
      .toMatchObject({ type: "blocks", generation: 2, version: 2, consumedLength: rewrittenSource.length + 5 });
  });

  it("finalizes unchanged text to the full-parser terminal tree", () => {
    const respond = createStreamingMarkdownWorkerResponder();
    const source = "## done\n\n**complete**";
    const initial = respond({ type: "init", id: 1, generation: 1, version: 1, live: true, text: source }) as StreamingMarkdownBlocksResponse;
    const finalResponse = respond({
      type: "finalize",
      id: 2,
      generation: 1,
      baseVersion: 1,
      version: 2,
      offset: source.length,
    }) as StreamingMarkdownBlocksResponse;
    expect(finalResponse).toMatchObject({
      type: "blocks",
      generation: 1,
      version: 2,
      live: false,
      consumedLength: source.length,
    });
    const finalBlocks = [...initial.blocks.slice(0, finalResponse.firstInvalidIndex), ...finalResponse.blocks];
    expect(finalBlocks).toEqual(projectStreamingMarkdown(source, false));
    expect(finalBlocks.every(block => !block.live)).toBe(true);
    // A finalize against a stale version also resyncs rather than accepting it.
    expect(respond({
      type: "finalize",
      id: 3,
      generation: 1,
      baseVersion: 1,
      version: 3,
      offset: source.length,
    })).toMatchObject({ type: "resync", reason: "version" });
  });
});
