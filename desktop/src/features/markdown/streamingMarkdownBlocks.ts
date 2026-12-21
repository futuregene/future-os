import type { FutureMarkdownDocument, MarkdownNode } from "@future-os/markdown";
import type { Root } from "mdast";
import { parseFutureMarkdown, remarkAutolinkBoundary, remarkCjkEmphasis, remarkLatexMath, remarkMathFence, remarkUnclosedLink, repairNestedDocumentFence } from "@future-os/markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import remarkParse from "remark-parse";
import { unified } from "unified";

// `remarkMathFence` must match `parseFutureMarkdown`'s processor: this tree
// decides where blocks start and end, and the documents it produces are what
// the renderer paints — a `$$…$$` block that swallowed the rest of the reply
// here would be rendered from this tree even after the reply settles. The same
// holds for every other repair plugin (`remarkUnclosedLink`): the single-block
// and independent-subtree paths hand this tree straight to `parseFutureMarkdown`,
// so a repair missing here is a repair missing in the rendered document.
const streamingMarkdownProcessor = unified().use(remarkParse).use(remarkMath).use(remarkMathFence).use(remarkGfm).use(remarkLatexMath).use(remarkCjkEmphasis).use(remarkAutolinkBoundary).use(remarkUnclosedLink);

/**
 * Source repair that must precede *every* parse of this processor, exactly as
 * `parseMdast` applies it. It is length-preserving, so the offsets this tree is
 * sliced by still index `text` itself.
 */
function parseStreamingSource(source: string): Root {
  return streamingMarkdownProcessor.parse(repairNestedDocumentFence(source)) as Root;
}

export interface StreamingMarkdownBlock {
  /** Stable source offset used as the renderer key while later text grows. */
  start: number;
  /** Exact Markdown source for this top-level slice. */
  content: string;
  /** Only the final block of an in-flight reply remains mutable. */
  live: boolean;
  /** Parsed off-thread for streaming content; omitted by the boundary splitter. */
  document?: FutureMarkdownDocument;
  parsed?: true;
}

/** Worker-side parsing: the UI must not parse the mutable block again. */
export function projectStreamingMarkdown(text: string, live: boolean): StreamingMarkdownBlock[] {
  if (!text)
    return [];
  const tree = parseStreamingSource(text);
  return projectTree(text, live, tree);
}

function projectTree(text: string, live: boolean, tree: Root): StreamingMarkdownBlock[] {
  const blocks = splitTree(text, live, tree);
  // Definitions can change inline tokenization across block boundaries. Keep
  // the existing isolated-block parsing for those documents rather than using
  // context-dependent subtrees. Ordinary blocks reuse the already parsed tree.
  const independent = blocks.length > 1 && blocks.length === tree.children.length && !hasDefinitions(tree);
  return blocks.map((block, index) => ({
    ...block,
    document: parseFutureMarkdown(
      block.content,
      blocks.length === 1 ? tree : independent ? { type: "root", children: [tree.children[index]!] } : undefined,
      !block.live,
    ),
    parsed: true,
  }));
}

interface DefinitionNode {
  type: string;
  children?: DefinitionNode[];
}

function hasDefinitions(root: DefinitionNode): boolean {
  const stack = [root];
  while (stack.length > 0) {
    const node = stack.pop()!;
    if (node.type === "definition" || node.type === "footnoteDefinition")
      return true;
    // Definitions are flow nodes, never children of headings/table cells or
    // other inline content. Only descend into containers that can hold them.
    if (node.type === "root" || node.type === "blockquote" || node.type === "list" || node.type === "listItem") {
      for (const child of node.children ?? [])
        stack.push(child);
    }
  }
  return false;
}

interface TableCheckpoint {
  text: string;
  header: string;
  tailStart: number;
  block: StreamingMarkdownBlock;
  table: Extract<MarkdownNode, { type: "table" }>;
}

interface ListCheckpoint {
  text: string;
  tailStart: number;
  block: StreamingMarkdownBlock;
  list: Extract<MarkdownNode, { type: "list" }>;
}

interface CodeCheckpoint {
  text: string;
  contentStart: number;
  block: StreamingMarkdownBlock;
  node: Extract<MarkdownNode, { type: "code" }>;
}

interface TailCheckpoint {
  text: string;
  blocks: StreamingMarkdownBlock[];
  hasDefinitions: boolean;
  hasDocumentFence: boolean;
}

/**
 * A document-language fence can be rewritten by `repairNestedDocumentFence`
 * when a later fence arrives, so its block boundary is not append-local.
 */
function hasDocumentFenceSource(text: string): boolean {
  for (const line of text.split(/\r?\n/)) {
    const match = /^ {0,3}`{3,}([^`]*)$/.exec(line);
    if (match) {
      const info = match[1]!.trim().toLowerCase();
      if (info === "markdown" || info === "md")
        return true;
    }
  }
  return false;
}

function tableCheckpoint(text: string, blocks: StreamingMarkdownBlock[], tree: Root): TableCheckpoint | null {
  const sourceTable = tree.children.length === 1 ? tree.children[0] : undefined;
  const block = blocks.length === 1 ? blocks[0] : undefined;
  const table = block?.document?.nodes.length === 1 ? block.document.nodes[0] : undefined;
  if (sourceTable?.type !== "table" || table?.type !== "table" || !block
    || block.document?.references.length || sourceTable.children.length < 2) {
    return null;
  }
  const bodyStart = sourceTable.children[1]?.position?.start.offset;
  const tailStart = sourceTable.children[sourceTable.children.length - 1]?.position?.start.offset;
  if (bodyStart === undefined || tailStart === undefined)
    return null;
  return { text, header: text.slice(0, bodyStart), tailStart, block, table };
}

function listCheckpoint(text: string, blocks: StreamingMarkdownBlock[], tree: Root): ListCheckpoint | null {
  const sourceList = tree.children.length === 1 ? tree.children[0] : undefined;
  const block = blocks.length === 1 ? blocks[0] : undefined;
  const list = block?.document?.nodes.length === 1 ? block.document.nodes[0] : undefined;
  if (sourceList?.type !== "list" || list?.type !== "list" || !block
    || block.document?.references.length || sourceList.children.length === 0
    || hasDocumentFenceSource(text)) {
    return null;
  }
  const tailStart = sourceList.children[sourceList.children.length - 1]?.position?.start.offset;
  if (tailStart === undefined || tailStart <= 0)
    return null;
  return { text, tailStart, block, list };
}

function closesCodeFenceAtEnd(text: string, opening: string): boolean {
  const run = /^(`{3,}|~{3,})/.exec(opening)?.[1];
  if (!run)
    return true;
  const lines = text.split(/\r?\n/);
  if (lines.length > 0 && lines[lines.length - 1] === "")
    lines.pop();
  const last = lines[lines.length - 1] ?? "";
  const match = /^[ \t]*(`{3,}|~{3,})[ \t]*$/.exec(last);
  return Boolean(match && match[1]![0] === run[0] && match[1]!.length >= run.length);
}

function codeCheckpoint(text: string, blocks: StreamingMarkdownBlock[], tree: Root): CodeCheckpoint | null {
  const sourceCode = tree.children.length === 1 ? tree.children[0] : undefined;
  const block = blocks.length === 1 ? blocks[0] : undefined;
  const node = block?.document?.nodes.length === 1 ? block.document.nodes[0] : undefined;
  if (sourceCode?.type !== "code" || node?.type !== "code" || !block
    || block.document?.references.length || !sourceCode.position?.end?.offset
    || sourceCode.position.end.offset !== text.length) {
    return null;
  }
  const newline = text.indexOf("\n");
  if (newline <= 0)
    return null;
  const opening = text.slice(0, newline);
  // Only a column-zero backtick/tilde fence with a plain language can be
  // appended literally: indented code, indented fences and the directive
  // fences (`futureos-*`) have conversion rules that depend on the body.
  const openingRun = /^(`{3,}|~{3,})/.exec(opening)?.[1];
  if (!openingRun || opening.includes("`", openingRun.length))
    return null;
  const language = (node.language ?? "").toLowerCase();
  if (language.startsWith("futureos-"))
    return null;
  if (hasDocumentFenceSource(text))
    return null;
  if (closesCodeFenceAtEnd(text, opening))
    return null;
  return { text, contentStart: newline + 1, block, node };
}

/**
 * One projector per worker. Appending text can only rewiden the trailing
 * top-level block (or the last row/item of a single table/list), so keep the
 * completed prefix and reparse just that mutable tail. Any change of document
 * shape, replacement, definitions or a Future-reference context falls back to
 * the full parser.
 */
export function createStreamingMarkdownProjector() {
  let previous: TableCheckpoint | null = null;
  let previousList: ListCheckpoint | null = null;
  let previousCode: CodeCheckpoint | null = null;
  let previousTail: TailCheckpoint | null = null;
  let latest: { text: string; blocks: StreamingMarkdownBlock[] } | null = null;
  return (text: string, live: boolean): StreamingMarkdownBlock[] => {
    // Retain only the current version, not every intermediate live document in
    // the shared 512-entry cache. Finalization needs flags, not another parse.
    if (latest?.text === text) {
      const last = latest.blocks.length - 1;
      const blocks = latest.blocks.map((block, index) => {
        const nextLive = live && index === last;
        return block.live === nextLive ? block : { ...block, live: nextLive };
      });
      latest = { text, blocks };
      if (previous && blocks.length === 1)
        previous = { ...previous, block: blocks[0]! };
      if (previousList && blocks.length === 1)
        previousList = { ...previousList, block: blocks[0]! };
      if (previousCode && blocks.length === 1)
        previousCode = { ...previousCode, block: blocks[0]! };
      if (previousTail)
        previousTail = { ...previousTail, blocks };
      return blocks;
    }
    const blocks = project(text, live);
    latest = { text, blocks };
    return blocks;
  };

  function project(text: string, live: boolean): StreamingMarkdownBlock[] {
    if (previous && text.startsWith(previous.text)) {
      const fragment = previous.header + text.slice(previous.tailStart);
      const tree = parseStreamingSource(fragment);
      const sourceTable = tree.children.length === 1 ? tree.children[0] : undefined;
      if (sourceTable?.type === "table" && sourceTable.children.length > 1) {
        const document = parseFutureMarkdown(fragment, tree, !live);
        const table = document.nodes[0];
        const lastRowOffset = sourceTable.children[sourceTable.children.length - 1]?.position?.start.offset;
        if (document.nodes.length === 1 && table?.type === "table"
          && document.references.length === 0 && lastRowOffset !== undefined) {
          const merged = { ...table, rows: [...previous.table.rows.slice(0, -1), ...table.rows] };
          const block: StreamingMarkdownBlock = {
            content: text,
            live,
            start: 0,
            parsed: true,
            document: { ...document, raw: text, nodes: [merged] },
          };
          previous = {
            text,
            header: previous.header,
            tailStart: previous.tailStart + lastRowOffset - previous.header.length,
            block,
            table: merged,
          };
          previousList = null;
          previousCode = null;
          previousTail = null;
          return [block];
        }
      }
    }
    if (previousList && text.length > previousList.text.length && text.startsWith(previousList.text)) {
      const fragment = text.slice(previousList.tailStart);
      const tree = parseStreamingSource(fragment);
      const sourceList = tree.children.length === 1 ? tree.children[0] : undefined;
      if (sourceList?.type === "list" && !hasDefinitions(tree)
        && Boolean(sourceList.ordered) === previousList.list.ordered && sourceList.children.length > 0) {
        const document = parseFutureMarkdown(fragment, tree, !live);
        const list = document.nodes[0];
        const firstItemOffset = sourceList.children[0]?.position?.start.offset;
        const lastItemOffset = sourceList.children[sourceList.children.length - 1]?.position?.start.offset;
        if (document.nodes.length === 1 && list?.type === "list"
          && firstItemOffset === 0 && lastItemOffset !== undefined) {
          const merged: Extract<MarkdownNode, { type: "list" }> = {
            ...previousList.list,
            items: [...previousList.list.items.slice(0, -1), ...list.items],
          };
          const block: StreamingMarkdownBlock = {
            content: text,
            live,
            start: 0,
            parsed: true,
            document: { ...document, raw: text, nodes: [merged] },
          };
          previousList = {
            text,
            tailStart: previousList.tailStart + lastItemOffset,
            block,
            list: merged,
          };
          previous = null;
          previousCode = null;
          previousTail = null;
          return [block];
        }
      }
    }
    if (previousCode && text.length > previousCode.text.length && text.startsWith(previousCode.text)) {
      const tail = text.slice(previousCode.text.length);
      const lastLine = text.slice(text.lastIndexOf("\n") + 1);
      // A closing fence (or a new line of delimiters) changes the block shape;
      // let the full parser settle it exactly. A partial delimiter already
      // accumulated on the last line counts too.
      if (!/(?:^|\r?\n)[ \t]*(?:`{3,}|~{3,})/.test(tail)
        && !/^[ \t]*(?:`{3,}|~{3,})/.test(lastLine)) {
        const content = text.slice(previousCode.contentStart);
        const code = content.endsWith("\r\n")
          ? content.slice(0, -2)
          : content.endsWith("\n") || content.endsWith("\r") ? content.slice(0, -1) : content;
        const node: Extract<MarkdownNode, { type: "code" }> = { ...previousCode.node, code };
        const block: StreamingMarkdownBlock = {
          content: text,
          live,
          start: 0,
          parsed: true,
          document: { ...previousCode.block.document!, raw: text, nodes: [node] },
        };
        const opening = text.slice(0, text.indexOf("\n"));
        previousCode = closesCodeFenceAtEnd(text, opening)
          ? null
          : { text, contentStart: previousCode.contentStart, block, node };
        previous = null;
        previousList = null;
        previousTail = null;
        return [block];
      }
    }
    if (previousTail && previousTail.blocks.length > 1
      && text.length > previousTail.text.length && text.startsWith(previousTail.text)
      && !previousTail.hasDefinitions && !previousTail.hasDocumentFence) {
      const last = previousTail.blocks[previousTail.blocks.length - 1]!;
      const tailStart = last.start;
      if (tailStart > 0) {
        const fragment = text.slice(tailStart);
        const tree = parseStreamingSource(fragment);
        if (!hasDefinitions(tree)) {
          const tailBlocks = projectTree(fragment, live, tree).map(block => ({
            ...block,
            start: block.start + tailStart,
          }));
          const blocks = [...previousTail.blocks.slice(0, -1), ...tailBlocks];
          previousTail = { text, blocks, hasDefinitions: false, hasDocumentFence: hasDocumentFenceSource(text) };
          previous = null;
          previousList = null;
          previousCode = null;
          return blocks;
        }
      }
    }
    if (!text) {
      previous = null;
      previousList = null;
      previousCode = null;
      previousTail = null;
      return [];
    }
    const tree = parseStreamingSource(text);
    const blocks = projectTree(text, live, tree);
    previous = tableCheckpoint(text, blocks, tree);
    previousList = listCheckpoint(text, blocks, tree);
    previousCode = codeCheckpoint(text, blocks, tree);
    previousTail = { text, blocks, hasDefinitions: hasDefinitions(tree), hasDocumentFence: hasDocumentFenceSource(text) };
    return blocks;
  }
}

/** Cheap and lossless provisional rendering, including worker failure recovery. */
export function plainStreamingMarkdown(text: string, live: boolean): StreamingMarkdownBlock[] {
  return text
    ? [{
        content: text,
        live,
        start: 0,
        document: {
          raw: text,
          references: [],
          nodes: [{ type: "paragraph", children: [{ type: "text", text }] }],
        },
      }]
    : [];
}

interface StreamingMarkdownRoot {
  children: Array<{
    position?: { start?: { offset?: number } };
    type: string;
  }>;
}

/**
 * Desktop-only projection for the growing Markdown renderer. Completed source
 * blocks stay immutable while the final block remains mutable. Reference-style
 * definitions can affect any block, so those documents remain whole.
 */
export function splitStreamingMarkdown(raw: string, live: boolean): StreamingMarkdownBlock[] {
  if (!raw)
    return [];

  const tree = parseStreamingSource(raw) as unknown as StreamingMarkdownRoot;
  return splitTree(raw, live, tree);
}

function splitTree(raw: string, live: boolean, tree: StreamingMarkdownRoot): StreamingMarkdownBlock[] {
  if (tree.children.some(node => node.type === "definition"))
    return [{ content: raw, live, start: 0 }];

  const starts = tree.children
    .map(node => node.position?.start?.offset)
    .filter((offset): offset is number => typeof offset === "number");
  if (starts.length <= 1)
    return [{ content: raw, live, start: 0 }];

  const blocks: StreamingMarkdownBlock[] = [];
  for (let index = 0; index < starts.length; index++) {
    const start = index === 0 ? 0 : starts[index]!;
    const end = starts[index + 1] ?? raw.length;
    if (end <= start)
      /* v8 ignore next -- remark emits strictly increasing, in-range top-level
         offsets, so a non-positive-length block never materializes */
      continue;
    blocks.push({
      content: raw.slice(start, end),
      live: live && index === starts.length - 1,
      start,
    });
  }
  return blocks.length > 0 ? blocks : [{ content: raw, live, start: 0 }];
}
