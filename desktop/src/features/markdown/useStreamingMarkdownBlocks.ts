import type { FutureMarkdownDocument, InlineNode, MarkdownNode } from "@future-os/markdown";
import type {
  StreamingMarkdownAppendRequest,
  StreamingMarkdownBlocksResponse,
  StreamingMarkdownFinalizeRequest,
  StreamingMarkdownInitRequest,
  StreamingMarkdownWorkerRequest,
  StreamingMarkdownWorkerResponse,
} from "./streamingMarkdown.worker";
import type { StreamingMarkdownBlock } from "./streamingMarkdownBlocks";
import type { LegacyStreamingMarkdownWorkerResponse } from "./streamingMarkdownWorkerProtocol";
import { useEffect, useMemo, useRef, useState } from "react";
import { plainStreamingMarkdown, projectStreamingMarkdown } from "./streamingMarkdownBlocks";
import { isLegacyBlocksResponse } from "./streamingMarkdownWorkerProtocol";

const MAX_WORKER_FAILURES = 3;
// A dead worker must not turn a large reply into an unbounded UI-thread parse.
const SYNC_FALLBACK_MAX_CHARS = 8192;

function fallbackBlocks(text: string, live: boolean): StreamingMarkdownBlock[] {
  if (text.length <= SYNC_FALLBACK_MAX_CHARS) {
    try {
      return projectStreamingMarkdown(text, live);
    }
    catch {
      // Preserve the source as text if parsing itself fails.
    }
  }
  return plainStreamingMarkdown(text, live);
}

interface Projection {
  blocks: StreamingMarkdownBlock[];
  text: string;
  generation: number;
  version: number;
}

interface ConfirmedWorkerState {
  generation: number;
  version: number;
  text: string;
  live: boolean;
}

function appendInlineSuffix(children: InlineNode[], suffix: string): InlineNode[] {
  return [...children, { type: "text", text: suffix }];
}

/**
 * Keep an unparsed suffix inside the current tail block until the worker catches
 * up. Appending it as a new top-level paragraph makes the live DOM alternate
 * between one and two blocks; `space-y-3` then adds and removes a line plus a
 * 12px gap on every worker response, which sticky bottom-follow turns into a
 * visible whole-page jump.
 */
function appendSuffixToNode(node: MarkdownNode, suffix: string): MarkdownNode | null {
  switch (node.type) {
    case "paragraph":
    case "heading":
      return { ...node, children: appendInlineSuffix(node.children, suffix) };
    case "code":
    case "mathBlock":
      return { ...node, code: node.code + suffix };
    case "blockquote": {
      const children = node.children.slice();
      const last = children[children.length - 1];
      if (!last)
        return null;
      const extended = appendSuffixToNode(last, suffix);
      if (!extended)
        return null;
      children[children.length - 1] = extended;
      return { ...node, children };
    }
    case "list": {
      const items = node.items.slice();
      const last = items[items.length - 1];
      if (!last)
        return null;
      const item = { ...last };
      if (item.blocks?.length) {
        const blocks = item.blocks.slice();
        const extended = appendSuffixToNode(blocks[blocks.length - 1]!, suffix);
        if (!extended)
          return null;
        blocks[blocks.length - 1] = extended;
        item.blocks = blocks;
      }
      else {
        item.children = appendInlineSuffix(item.children, suffix);
      }
      items[items.length - 1] = item;
      return { ...node, items };
    }
    case "table": {
      const rows = node.rows.slice();
      const lastRow = rows[rows.length - 1]?.slice();
      if (lastRow?.length) {
        lastRow[lastRow.length - 1] = appendInlineSuffix(lastRow[lastRow.length - 1]!, suffix);
        rows[rows.length - 1] = lastRow;
        return { ...node, rows };
      }
      const headers = node.headers.slice();
      if (!headers.length)
        return null;
      headers[headers.length - 1] = appendInlineSuffix(headers[headers.length - 1]!, suffix);
      return { ...node, headers };
    }
    case "choiceCard":
    case "futureEmbed":
    case "thematicBreak":
      return null;
  }
}

function appendProvisionalSuffix(
  document: FutureMarkdownDocument,
  raw: string,
  suffix: string,
): FutureMarkdownDocument {
  const nodes = document.nodes.slice();
  const last = nodes[nodes.length - 1];
  const extended = last ? appendSuffixToNode(last, suffix) : null;
  if (extended)
    nodes[nodes.length - 1] = extended;
  else
    nodes.push({ type: "paragraph", children: [{ type: "text", text: suffix }] });
  return { ...document, raw, nodes };
}

function provisionalProjection(current: Projection, text: string, live: boolean): StreamingMarkdownBlock[] {
  if (!text.startsWith(current.text) || current.blocks.length === 0)
    return plainStreamingMarkdown(text, live);
  const blocks = current.blocks.slice();
  const tail = blocks[blocks.length - 1]!;
  const suffix = text.slice(current.text.length);
  if (!suffix && tail.live === live)
    return current.blocks;
  // Display every incoming character immediately without reparsing the growing
  // table/list/paragraph on the UI thread. The next worker result incorporates
  // this literal suffix into its proper Markdown structure.
  blocks[blocks.length - 1] = {
    ...tail,
    content: tail.content + suffix,
    live,
    document: suffix && tail.document
      ? appendProvisionalSuffix(tail.document, tail.content + suffix, suffix)
      : tail.document,
  };
  return blocks;
}

/**
 * Apply a block patch from the worker. Blocks before `firstInvalidIndex` keep
 * their exact object identity; only the affected suffix is replaced. A legacy
 * full-block response computes its own common prefix so identity still holds.
 */
function applyBlocksResponse(
  previous: Projection,
  response: StreamingMarkdownBlocksResponse,
  responseText: string,
): Projection {
  if (previous.generation === response.generation) {
    if (response.version <= previous.version)
      return previous;
    const legacyFull = response.firstInvalidIndex < 0;
    const firstInvalidIndex = legacyFull
      ? commonBlockPrefix(previous.blocks, response.blocks)
      : response.firstInvalidIndex;
    const replacement = legacyFull ? response.blocks.slice(firstInvalidIndex) : response.blocks;
    if (responseText.startsWith(previous.text) && firstInvalidIndex <= previous.blocks.length) {
      return {
        blocks: [...previous.blocks.slice(0, firstInvalidIndex), ...replacement],
        text: responseText,
        generation: response.generation,
        version: response.version,
      };
    }
  }
  return {
    blocks: response.blocks,
    text: responseText,
    generation: response.generation,
    version: response.version,
  };
}

function commonBlockPrefix(previous: StreamingMarkdownBlock[], next: StreamingMarkdownBlock[]): number {
  const limit = Math.min(previous.length, next.length);
  let index = 0;
  while (index < limit) {
    const before = previous[index]!;
    const after = next[index]!;
    if (before.start !== after.start || before.content !== after.content || before.live !== after.live || before.parsed !== after.parsed)
      break;
    index++;
  }
  return index;
}

/** One parse in flight plus one latest target; never parse a live tail in render. */
export function useStreamingMarkdownBlocks(text: string, live: boolean): StreamingMarkdownBlock[] {
  const streamedRef = useRef(live);
  streamedRef.current ||= live;
  const shouldProject = streamedRef.current;
  const [projection, setProjection] = useState<Projection>(() => ({
    blocks: shouldProject
      ? typeof Worker === "undefined" ? fallbackBlocks(text, live) : plainStreamingMarkdown(text, live)
      : [],
    text,
    generation: 0,
    version: 0,
  }));
  const workerRef = useRef<Worker | null>(null);
  const activeIdRef = useRef<number | null>(null);
  const latestIdRef = useRef(0);
  const liveRef = useRef(live);
  const textRef = useRef(text);
  const workerFailuresRef = useRef(0);
  const generationRef = useRef(0);
  const confirmedRef = useRef<ConfirmedWorkerState | null>(null);
  // Bounded map of recently sent request ids to the source they targeted, so a
  // response is validated against the real text it parsed, not whatever the
  // input has since become after a rewrite.
  const requestTargetsRef = useRef(new Map<number, string>());
  liveRef.current = live;
  textRef.current = text;

  const rememberTarget = (id: number, source: string) => {
    const targets = requestTargetsRef.current;
    targets.set(id, source);
    while (targets.size > 8) {
      const oldest = targets.keys().next().value;
      if (oldest === undefined)
        break;
      targets.delete(oldest);
    }
  };

  const fail = () => {
    workerFailuresRef.current += 1;
    activeIdRef.current = null;
    confirmedRef.current = null;
    requestTargetsRef.current.clear();
    workerRef.current?.terminate();
    workerRef.current = null;
    const currentText = textRef.current;
    setProjection({ blocks: fallbackBlocks(currentText, liveRef.current), text: currentText, generation: 0, version: 0 });
  };

  const post = (worker: Worker, request: StreamingMarkdownWorkerRequest, source: string) => {
    activeIdRef.current = request.id;
    rememberTarget(request.id, source);
    try {
      worker.postMessage(request);
    }
    catch {
      fail();
    }
  };

  /**
   * Build the next request from the worker's confirmed position to the latest
   * target text, not from the last token alone: several tokens may have arrived
   * while one request was in flight.
   */
  const sendNext = (worker: Worker, forceInit = false): boolean => {
    const desiredText = textRef.current;
    const desiredLive = liveRef.current;
    const confirmed = confirmedRef.current;
    const sameGeneration = confirmed !== null && confirmed.generation === generationRef.current;
    if (forceInit || !sameGeneration || !desiredText.startsWith(confirmed.text)) {
      generationRef.current += 1;
      const request: StreamingMarkdownInitRequest = {
        type: "init",
        id: ++latestIdRef.current,
        generation: generationRef.current,
        version: 1,
        live: desiredLive,
        text: desiredText,
      };
      post(worker, request, desiredText);
      return true;
    }
    if (desiredText.length > confirmed.text.length) {
      const request: StreamingMarkdownAppendRequest = {
        type: "append",
        id: ++latestIdRef.current,
        generation: confirmed.generation,
        baseVersion: confirmed.version,
        version: confirmed.version + 1,
        offset: confirmed.text.length,
        live: desiredLive,
        tail: desiredText.slice(confirmed.text.length),
      };
      post(worker, request, desiredText);
      return true;
    }
    if (confirmed.live !== desiredLive) {
      const request: StreamingMarkdownFinalizeRequest = {
        type: "finalize",
        id: ++latestIdRef.current,
        generation: confirmed.generation,
        baseVersion: confirmed.version,
        version: confirmed.version + 1,
        offset: desiredText.length,
      };
      post(worker, request, confirmed.text);
      return true;
    }
    return false;
  };

  const handleResponse = (created: Worker, raw: StreamingMarkdownWorkerResponse | LegacyStreamingMarkdownWorkerResponse) => {
    if (workerRef.current !== created)
      return;
    workerFailuresRef.current = 0;
    const currentText = textRef.current;
    const activeResponse = activeIdRef.current === raw.id;
    if (activeResponse)
      activeIdRef.current = null;

    let response: StreamingMarkdownBlocksResponse;
    let compatiblePrefix = true;
    if (isLegacyBlocksResponse(raw)) {
      // Older workers (and pre-protocol reply shapes) sent the full document.
      // Accept them as a compatible prefix so an old reply still advances.
      const legacyLive = raw.blocks.length > 0 ? raw.blocks[raw.blocks.length - 1]!.live : liveRef.current;
      const previous = confirmedRef.current;
      const version = (previous && previous.generation === generationRef.current ? previous.version : 0) + 1;
      response = {
        type: "blocks",
        id: raw.id,
        generation: generationRef.current,
        version,
        live: legacyLive,
        firstInvalidIndex: -1,
        blocks: raw.blocks,
        consumedLength: raw.text.length,
        text: raw.text,
      };
      compatiblePrefix = currentText.startsWith(raw.text);
      if (activeResponse && compatiblePrefix) {
        confirmedRef.current = {
          generation: generationRef.current,
          version,
          text: raw.text,
          live: legacyLive,
        };
      }
    }
    else if (raw.type === "resync") {
      if (activeResponse) {
        if (raw.generation === generationRef.current && raw.consumedLength <= currentText.length) {
          confirmedRef.current = {
            generation: raw.generation,
            version: raw.version,
            text: currentText.slice(0, raw.consumedLength),
            live: false,
          };
        }
        const worker = workerRef.current;
        if (worker)
          sendNext(worker, true);
      }
      return;
    }
    else {
      response = raw;
      const remembered = requestTargetsRef.current.get(response.id);
      const source = remembered !== undefined && remembered.length === response.consumedLength
        ? remembered
        : currentText.slice(0, response.consumedLength);
      compatiblePrefix = response.consumedLength <= currentText.length && currentText.startsWith(source);
      if (activeResponse && response.generation === generationRef.current && compatiblePrefix) {
        confirmedRef.current = {
          generation: response.generation,
          version: response.version,
          text: source,
          live: response.live,
        };
      }
      else if (activeResponse && response.generation === generationRef.current) {
        // The input was rewritten while this request was in flight. The worker
        // still holds `source`; the next request must reset with a full init.
        confirmedRef.current = {
          generation: response.generation,
          version: response.version,
          text: source,
          live: response.live,
        };
      }
      if (response.generation === generationRef.current && compatiblePrefix) {
        setProjection(previous => applyBlocksResponse(previous, response, source));
      }
      if (!activeResponse)
        return;
      const worker = workerRef.current;
      if (!worker)
        return;
      const sent = sendNext(worker);
      if (!sent && !liveRef.current) {
        worker.terminate();
        workerRef.current = null;
        confirmedRef.current = null;
      }
      return;
    }

    if (response.generation === generationRef.current && compatiblePrefix) {
      const responseText = response.text ?? currentText.slice(0, response.consumedLength);
      setProjection(previous => applyBlocksResponse(previous, response, responseText));
    }
    if (!activeResponse)
      return;
    const worker = workerRef.current;
    if (!worker)
      return;
    const sent = sendNext(worker);
    if (!sent && !liveRef.current) {
      worker.terminate();
      workerRef.current = null;
      confirmedRef.current = null;
    }
  };

  useEffect(() => {
    if (!shouldProject)
      return;
    if (typeof Worker === "undefined" || workerFailuresRef.current >= MAX_WORKER_FAILURES) {
      setProjection({ blocks: fallbackBlocks(text, live), text, generation: 0, version: 0 });
      return;
    }

    let worker = workerRef.current;
    if (!worker) {
      try {
        worker = new Worker(new URL("./streamingMarkdown.worker.ts", import.meta.url), { type: "module" });
      }
      catch {
        fail();
        return;
      }
      workerRef.current = worker;
      confirmedRef.current = null;
      const created = worker;
      worker.onmessage = (event: MessageEvent<StreamingMarkdownWorkerResponse>) => {
        handleResponse(created, event.data);
      };
      const handleFailure = () => {
        if (workerRef.current === created)
          fail();
      };
      worker.onerror = handleFailure;
      worker.onmessageerror = handleFailure;
    }

    if (activeIdRef.current !== null)
      return;
    const sent = sendNext(worker);
    if (!sent && !liveRef.current) {
      worker.terminate();
      workerRef.current = null;
      confirmedRef.current = null;
    }
    // sendNext/handleResponse only read refs; re-creating them every render is safe.
    // eslint-disable-next-line react/exhaustive-deps
  }, [live, shouldProject, text]);

  useEffect(() => () => {
    workerRef.current?.terminate();
    workerRef.current = null;
    activeIdRef.current = null;
    confirmedRef.current = null;
    requestTargetsRef.current.clear();
  }, []);

  return useMemo(() => {
    if (!shouldProject)
      return [{ content: text, live: false, start: 0 }];
    return provisionalProjection(projection, text, live);
  }, [live, projection, shouldProject, text]);
}
