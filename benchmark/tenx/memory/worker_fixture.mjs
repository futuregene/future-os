// Production streaming-Markdown worker harness used by measure_memory.py.
//
// Measures the shipped worker bundle (`desktop/src/features/markdown/streamingMarkdown.worker.ts`
// bundled by esbuild, with the same browser platform / decode-named-character-reference
// alias as desktop/vite.shot.config.ts) inside a fresh Node process. The parent
// samples that process's OS footprint while it is idle (bundle loaded) and after a
// 1 MiB incremental Markdown stream has been projected. This is a measurement
// fixture only; no product code is imported from a built dist directory.
//
// Usage: node --expose-gc worker_fixture.mjs <worker-bundle.js>
// Protocol: prints JSON lines; reads one command line ("run" / "exit") at a time.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import process from "node:process";
import { createInterface } from "node:readline";
import { runInNewContext } from "node:vm";

const bundlePath = process.argv[2];
assert.ok(bundlePath, "worker bundle path is required");

const source = readFileSync(bundlePath, "utf8");
let lastResponse = null;
const scope = {
  postMessage: (message) => {
    lastResponse = message;
  },
};
runInNewContext(source, scope, { filename: bundlePath, timeout: 30_000 });

const memorySnapshot = () => {
  const usage = process.memoryUsage();
  return {
    heapUsedMiB: usage.heapUsed / 1024 ** 2,
    heapTotalMiB: usage.heapTotal / 1024 ** 2,
    rssMiB: usage.rss / 1024 ** 2,
  };
};

const emit = (value) => {
  process.stdout.write(`${JSON.stringify(value)}\n`);
};

// One realistic 1 MiB Markdown document: repeated sections with headings,
// prose, inline code and fenced code, ~488 top-level blocks. Appends split at
// fixed UTF-16 code-unit boundaries so fences are also cut across chunks, like
// a streaming reply. 8 x 128 KiB updates keep the O(n^2) full-parser cost of
// mixed content around 3 s in Node while still exercising the real worker.
const chunkChars = 128 * 1024;
const targetChars = 1024 * 1024;
const sections = [];
let length = 0;
let sectionIndex = 0;
while (length < targetChars) {
  const paragraph = `Paragraph ${sectionIndex} discusses **streaming markdown**, \`inline code\` and [links](https://example.com). `.repeat(90);
  const code = `\`\`\`ts\n${"const value = 42;\n".repeat(40)}\`\`\`\n\n`;
  const section = `## Section ${sectionIndex}\n\n${paragraph}\n\n${code}`;
  sections.push(section);
  length += section.length;
  sectionIndex += 1;
}
const text = sections.join("").slice(0, targetChars);

function applyPatch(reply, blocks) {
  assert.ok(reply && reply.type === "blocks", `unexpected worker reply: ${JSON.stringify(reply).slice(0, 120)}`);
  assert.equal(reply.firstInvalidIndex <= blocks.length, true);
  blocks.length = reply.firstInvalidIndex;
  blocks.push(...reply.blocks);
}

function runStream() {
  const blocks = [];
  let id = 0;
  let version = 0;
  let requestChars = 0;
  let responseJsonChars = 0;
  let requestCount = 0;
  const appendMs = [];

  const send = (request) => {
    requestCount += 1;
    scope.onmessage({ data: request });
    const reply = lastResponse;
    assert.ok(reply, "worker did not reply");
    applyPatch(reply, blocks);
    responseJsonChars += JSON.stringify(reply).length;
    return reply;
  };

  send({ type: "init", id: ++id, generation: 1, version: 0, live: true, text: "" });
  for (let offset = 0; offset < text.length; offset += chunkChars) {
    const tail = text.slice(offset, offset + chunkChars);
    const start = performance.now();
    const reply = send({
      type: "append",
      id: ++id,
      generation: 1,
      baseVersion: version,
      version: version + 1,
      offset,
      live: true,
      tail,
    });
    appendMs.push(performance.now() - start);
    version += 1;
    requestChars += tail.length;
    assert.equal(reply.consumedLength, offset + tail.length);
  }
  const finalized = send({
    type: "finalize",
    id: ++id,
    generation: 1,
    baseVersion: version,
    version: version + 1,
    offset: text.length,
  });
  assert.equal(finalized.live, false);
  assert.equal(blocks.map(block => block.content).join(""), text);
  assert.equal(blocks.at(-1)?.live, false);
  assert.ok(blocks.every(block => block.parsed === true || block.parsed === undefined));

  const sorted = [...appendMs].sort((a, b) => a - b);
  return {
    phase: "active",
    ...memorySnapshot(),
    documentChars: text.length,
    updates: appendMs.length,
    requestCount,
    requestChars,
    responseJsonChars,
    finalBlockCount: blocks.length,
    appendMedianMs: sorted[Math.floor(sorted.length / 2)] ?? 0,
    appendMaxMs: Math.max(0, ...appendMs),
    finalBlocksMatchSource: true,
  };
}

emit({ phase: "idle", ...memorySnapshot() });

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of lines) {
  const command = line.trim();
  if (command === "run") {
    emit(runStream());
  }
  else if (command === "gc") {
    if (typeof globalThis.gc === "function")
      globalThis.gc();
    emit({ phase: "settled", ...memorySnapshot() });
  }
  else if (command === "exit") {
    break;
  }
}
