import { parseFutureMarkdown } from "@future-os/markdown";
import { describe, expect, it } from "vitest";
import { createStreamingMarkdownProjector } from "./streamingMarkdownBlocks";

function assertEquivalent(project: ReturnType<typeof createStreamingMarkdownProjector>, text: string, live = true) {
  const blocks = project(text, live);
  expect(blocks.map(block => block.content).join("")).toBe(text);
  expect(blocks.flatMap(block => block.document!.nodes)).toEqual(parseFutureMarkdown(text).nodes);
  expect(blocks.every(block => block.live === live)).toBe(blocks.length <= 1 || !live);
  return blocks;
}

describe("incremental single-table projection", () => {
  it("renders CJK punctuation-ending labels in worker-produced ASTs", () => {
    const project = createStreamingMarkdownProjector();
    const blocks = project("- **迁移失败处理不合适：**新工作区", true);
    expect(blocks[0]?.document?.nodes[0]).toMatchObject({
      type: "list",
      items: [{ children: [
        { type: "strong", children: [{ type: "text", text: "迁移失败处理不合适：" }] },
        { type: "text", text: "新工作区" },
      ] }],
    });
  });

  it.each([
    "- **新旧端兼容未完善：**新手机端。\n\n> 前**“重点”**后",
    "**复现：**10 轮对话，每轮 assistant 内容 150 KB：\n\n- **原逻辑：**返回约 450 KB / 6 条记录。",
    "| 项目 | 说明 |\n|---|---|\n| **注意：**正文 | 前**「重要」**です |\n| **结论：**完成 | 后续 |",
    "| A | B |\n| --- | :---: |\n| first | second |\n| **next** | `a\\|b` |\n| end | done |",
    "A | B\n--- | ---\none | two\nthree | four\n",
    " | A | B |\n | --- | --- |\n | one | two |\n   | three | four |\n | five | six |",
    "| A | B |\r\n| --- | --- |\r\n| one | two |\r\n| three | four |\r\n",
    "| A | B |\r| --- | --- |\r| one | two |\r| three | four |\r",
    "| A | B |\n| --- | --- |\n| 中文 | café |\n| $x^2$ | \\(y\\) |\n",
    "| A | B |\n| --- | --- |\n| escaped \\| pipe | **strong** |\n| [url](https://example.com) | ![x](https://example.com/x.png) |",
    "| A | B |\n| --- | --- |\n| [x][id] | y |\n\n[id]: https://example.com",
    "| A | B |\n| --- | --- |\n| [file](./a.txt) | y |\n| z | next |",
    "| A | B |\n| --- | --- |\n| one | two |\n\nParagraph after table.",
    "| A | B |\n| --- | --- |\n| one | two |\n# Heading\n\n- list",
    "| A | B |\n| --- | --- |\n| one | two |\n\n```js\nconst a = 1;\n```",
    "| A | B |\n| --- | --- |\n| one | two |\n\n| C | D |\n| --- | --- |\n| three | four |",
    "| A | B |\n| --- | --- |\n| first | second |\n\n\n",
    "| one |\n| --- |\n| two |\n| three | extra |\n| last |",
    // A `$$` block that opens and closes on formula lines: the projector's own
    // tree decides the block boundaries, so it must read the fence the same way
    // `parseFutureMarkdown` does or the block after it is swallowed.
    "before\n\n$$a = b\n= c$$\n\n| A | B |\n| --- | --- |\n| one | two |\n\nafter",
  ])("matches the canonical parser at every partial prefix: %s", (source) => {
    const project = createStreamingMarkdownProjector();
    for (let length = 0; length <= source.length; length++) {
      const text = source.slice(0, length);
      const blocks = project(text, true);
      expect(blocks.map(block => block.content).join("")).toBe(text);
      expect(blocks.flatMap(block => block.document!.nodes)).toEqual(parseFutureMarkdown(text).nodes);
    }
    const final = project(source, false);
    expect(final.every(block => !block.live)).toBe(true);
    expect(final.flatMap(block => block.document!.nodes)).toEqual(parseFutureMarkdown(source).nodes);
  });

  it("retains completed row objects and reparses a growing last row", () => {
    const project = createStreamingMarkdownProjector();
    const text = "| A | B |\n| --- | --- |\n| stable | row |\n| growing | **bo";
    const before = assertEquivalent(project, text)[0]!.document!.nodes[0]!;
    const after = assertEquivalent(project, `${text}ld** |\n| next | row |`)[0]!.document!.nodes[0]!;
    expect(before.type).toBe("table");
    expect(after.type).toBe("table");
    if (before.type === "table" && after.type === "table") {
      expect(after.rows[0]).toBe(before.rows[0]);
      expect(after.rows[1]).not.toBe(before.rows[1]);
    }
  });

  it("invalidates checkpoints on replacement and reuses a settled table safely", () => {
    const project = createStreamingMarkdownProjector();
    const first = "| A | B |\n| --- | --- |\n| one | two |";
    assertEquivalent(project, first);
    assertEquivalent(project, first, false);
    assertEquivalent(project, "replacement");
    assertEquivalent(project, first);
    assertEquivalent(project, `${first}\n| next | row |`);
    assertEquivalent(project, "");
    assertEquivalent(project, first);
  });

  it("matches full parsing over many batched row appends", () => {
    const project = createStreamingMarkdownProjector();
    let text = "| A | B |\n| --- | --- |\n| initial | row |";
    for (let batch = 0; batch < 30; batch++) {
      text += `\n| batch ${batch} | **value** |\n| more | \\(x_${batch}\\) |`;
      assertEquivalent(project, text);
    }
  });

  it("matches full parsing for single lists through item continuation and new items", () => {
    for (const source of [
      "- first item\n- second item with **bold**",
      "- first\n- second\n\n- third after blank",
      "1. one\n2. two\n3. three",
      "- parent\n  - nested one\n  - nested two\n- sibling",
      "- [ ] todo\n- [x] done",
      "- item\n  continued lazily\n- next",
      "- a\n\n  detail paragraph\n\n- b",
      "- item with [link](https://example.com/1)\n- item two",
    ]) {
      const project = createStreamingMarkdownProjector();
      for (let length = 0; length <= source.length; length++) {
        assertEquivalent(project, source.slice(0, length));
      }
      assertEquivalent(project, source, false);
    }
  });

  it("matches full parsing for single code blocks through closing fences and following blocks", () => {
    for (const source of [
      "```ts\nconst a = 1;\nconst b = 2;\n```",
      "```ts\nconst a = 1;\n```\n\nAfter **text**",
      "~~~js\nlet x = 1;\nlet y = 2;",
      "```text\nline one\n\nline three",
      "```ts\r\nconst a = 1;\r\nconst b = 2;",
      "```futureos-choice\noption: a\noption: b\n```",
      "```markdown\n# Title\n\n```js\nconst a = 1;\n```\n```",
    ]) {
      const project = createStreamingMarkdownProjector();
      for (let length = 0; length <= source.length; length++) {
        assertEquivalent(project, source.slice(0, length));
      }
      assertEquivalent(project, source, false);
    }
  });

  it("matches full parsing when an append can change an earlier block", () => {
    for (const source of [
      "Paragraph\n\n    indented\n\n- ",
      "- item\n  cont\n中文😀\n[id]: https://e.com\n$$a\n",
      "1. a\n\n2.",
    ]) {
      const project = createStreamingMarkdownProjector();
      for (let length = 0; length <= source.length; length++)
        assertEquivalent(project, source.slice(0, length));
      assertEquivalent(project, source, false);
    }
  });

  it("matches full parsing for multi-block documents", () => {
    const sources = [
      "# Title\n\nFirst paragraph.\n\nSecond paragraph **bold**.\n\n- a\n- b\n\n```ts\nconst n = 1;\n```\n\nTail paragraph",
      "Intro\n\n| A | B |\n| --- | --- |\n| one | two |\n| three | four |\n\nAfter table",
      "Intro\n\n> quote line\n> continued\n\nNext",
      "中文😀段落\n\n- 列表项\n- 第二项\n\n结尾 `code`",
      "Before\n\n$$a = b\n= c$$\n\nAfter math",
      "Before\n\n[file](./a.txt) and text\n\nAfter reference",
      "Before\n\n[id]: https://example.com\n\n[id] link",
      "| A | B |\n| --- | --- |\n| one | two |\n\n- item\n  continu",
    ];
    for (const source of sources) {
      const project = createStreamingMarkdownProjector();
      let text = "";
      for (let length = 1; length <= source.length; length += 3) {
        text = source.slice(0, length);
        assertEquivalent(project, text);
      }
      assertEquivalent(project, source);
      assertEquivalent(project, source, false);
    }
  });

  it("repairs an unclosed link destination in the tree it reuses for a single block", () => {
    // A one-block reply hands *this* processor's tree straight to
    // `parseFutureMarkdown` (see the plugin set above), so a repair registered
    // only on the canonical processor would leave the streaming render leaking
    // `bench/REPORT.md(<./bench/REPORT.md)` until the reply settled.
    const project = createStreamingMarkdownProjector();
    const text = "结论：[bench/REPORT.md](<./bench/REPORT.md)（脚本：[out.py](<./out.py)）";
    for (const live of [true, false]) {
      const blocks = assertEquivalent(project, text, live);
      expect(blocks[0]?.document?.nodes).toMatchObject([{
        type: "paragraph",
        children: [
          { type: "text", text: "结论：" },
          { type: "futureReference", reference: { label: "bench/REPORT.md" } },
          { type: "text", text: "（脚本：" },
          { type: "futureReference", reference: { label: "out.py" } },
          { type: "text", text: "）" },
        ],
      }]);
    }
  });
});
