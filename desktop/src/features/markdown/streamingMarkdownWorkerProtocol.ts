import type { StreamingMarkdownBlock } from "./streamingMarkdownBlocks";
import { createStreamingMarkdownProjector, projectStreamingMarkdown } from "./streamingMarkdownBlocks";

export interface StreamingMarkdownInitRequest {
  type: "init";
  id: number;
  generation: number;
  version: number;
  live: boolean;
  text: string;
}

export interface StreamingMarkdownAppendRequest {
  type: "append";
  id: number;
  generation: number;
  baseVersion: number;
  version: number;
  /** UTF-16 code-unit offset the appended tail starts at. */
  offset: number;
  live: boolean;
  tail: string;
}

export interface StreamingMarkdownFinalizeRequest {
  type: "finalize";
  id: number;
  generation: number;
  baseVersion: number;
  version: number;
  offset: number;
}

export interface LegacyStreamingMarkdownWorkerRequest {
  id: number;
  live: boolean;
  text: string;
}

export type StreamingMarkdownWorkerRequest
  = | StreamingMarkdownInitRequest
    | StreamingMarkdownAppendRequest
    | StreamingMarkdownFinalizeRequest
    | LegacyStreamingMarkdownWorkerRequest;

export interface StreamingMarkdownBlocksResponse {
  type: "blocks";
  id: number;
  generation: number;
  version: number;
  live: boolean;
  /** First block the caller must replace; blocks before it stay valid. */
  firstInvalidIndex: number;
  /** Replacement suffix starting at `firstInvalidIndex`. */
  blocks: StreamingMarkdownBlock[];
  /** UTF-16 code-unit length of the document the worker has consumed. */
  consumedLength: number;
  /** Only set for legacy full-document replies. */
  text?: string;
}

export interface StreamingMarkdownResyncResponse {
  type: "resync";
  id: number;
  generation: number;
  version: number;
  consumedLength: number;
  reason: "generation" | "version" | "offset";
}

export interface LegacyStreamingMarkdownWorkerResponse {
  id: number;
  text: string;
  blocks: StreamingMarkdownBlock[];
}

export type StreamingMarkdownWorkerResponse
  = | StreamingMarkdownBlocksResponse
    | StreamingMarkdownResyncResponse;

export type StreamingMarkdownWorkerResponder
  = (request: StreamingMarkdownWorkerRequest) => StreamingMarkdownWorkerResponse;

/** Number of leading blocks both versions can share without re-sending. */
export function firstInvalidBlockIndex(
  previous: readonly StreamingMarkdownBlock[],
  next: readonly StreamingMarkdownBlock[],
): number {
  const limit = Math.min(previous.length, next.length);
  let index = 0;
  while (index < limit) {
    const before = previous[index]!;
    const after = next[index]!;
    if (before !== after
      && (before.start !== after.start
        || before.content !== after.content
        || before.live !== after.live
        || before.parsed !== after.parsed)) {
      break;
    }
    index++;
  }
  return index;
}

/**
 * Stateful worker-side protocol handler. The parser itself is unchanged; this
 * only tracks the document version and slices the block array into patches so
 * an append does not echo the whole source or every unchanged block back.
 */
export function createStreamingMarkdownWorkerResponder(): StreamingMarkdownWorkerResponder {
  let project = createStreamingMarkdownProjector();
  let text = "";
  let live = false;
  let generation = 0;
  let version = 0;
  let blocks: StreamingMarkdownBlock[] = [];

  function resync(request: { id: number; generation: number; baseVersion: number; offset: number }, currentGeneration: number, currentVersion: number): StreamingMarkdownResyncResponse {
    const reason = request.generation !== currentGeneration
      ? "generation"
      : request.baseVersion !== currentVersion
        ? "version"
        : "offset";
    return {
      type: "resync",
      id: request.id,
      generation: currentGeneration,
      version: currentVersion,
      consumedLength: text.length,
      reason,
    };
  }

  function patch(id: number, nextLive: boolean, nextText: string, nextVersion: number, nextBlocks: StreamingMarkdownBlock[]): StreamingMarkdownBlocksResponse {
    const firstInvalidIndex = firstInvalidBlockIndex(blocks, nextBlocks);
    text = nextText;
    live = nextLive;
    version = nextVersion;
    blocks = nextBlocks;
    return {
      type: "blocks",
      id,
      generation,
      version,
      live,
      firstInvalidIndex,
      blocks: nextBlocks.slice(firstInvalidIndex),
      consumedLength: text.length,
    };
  }

  function handleLegacy(request: LegacyStreamingMarkdownWorkerRequest): StreamingMarkdownBlocksResponse {
    const nextBlocks = project(request.text, request.live);
    text = request.text;
    live = request.live;
    // Legacy callers send the full document every time and expect full blocks.
    version += 1;
    blocks = nextBlocks;
    return {
      type: "blocks",
      id: request.id,
      generation,
      version,
      live,
      firstInvalidIndex: 0,
      blocks: nextBlocks,
      consumedLength: text.length,
      text,
    };
  }

  return (request) => {
    if (!("type" in request))
      return handleLegacy(request);

    if (request.type === "init") {
      generation = request.generation;
      version = request.version;
      text = request.text;
      live = request.live;
      project = createStreamingMarkdownProjector();
      // A terminal snapshot is always validated against the full parser.
      blocks = request.live ? project(text, true) : projectStreamingMarkdown(text, false);
      return {
        type: "blocks",
        id: request.id,
        generation,
        version,
        live,
        firstInvalidIndex: 0,
        blocks,
        consumedLength: text.length,
      };
    }

    if (request.type === "append") {
      if (request.generation !== generation || request.baseVersion !== version || request.offset !== text.length)
        return resync(request, generation, version);
      const nextText = text + request.tail;
      const nextBlocks = request.live ? project(nextText, true) : projectStreamingMarkdown(nextText, false);
      return patch(request.id, request.live, nextText, request.version, nextBlocks);
    }

    if (request.generation !== generation || request.baseVersion !== version || request.offset !== text.length)
      return resync(request, generation, version);
    return patch(request.id, false, text, request.version, projectStreamingMarkdown(text, false));
  };
}

/**
 * Runtime type guard for a legacy reply that only carried `{ id, text, blocks }`.
 * The UI still accepts those replies as compatible prefixes.
 */
export function isLegacyBlocksResponse(response: unknown): response is LegacyStreamingMarkdownWorkerResponse {
  return typeof response === "object" && response !== null
    && !("type" in response)
    && typeof (response as { text?: unknown }).text === "string"
    && Array.isArray((response as { blocks?: unknown }).blocks);
}
