import type { SessionEntry } from "@future-os/thread-projection";
import type { ReplyBlock } from "../replyBlocks";
import { entriesToMessages } from "@future-os/thread-projection";
import { requestNativeRead } from "../../../integrations/storage/historyTransfer";
import { buildReplyBlocks, splitFinalAnswer } from "../replyBlocks";

interface EntriesPage {
  entries?: unknown[];
  hasMore?: boolean;
  nextOffset?: number;
  endOffset?: number;
}

export interface LocalReplyProcessRequest {
  threadId: string;
  startOrdinal: number;
  endOrdinal: number;
  /** History source identity; a changed source must not replay a cached range. */
  sourceKey?: string | null;
}

const cache = new Map<string, Promise<ReplyBlock[]>>();

function cacheKey(input: LocalReplyProcessRequest): string {
  return `${input.threadId}::${input.sourceKey ?? ""}::${input.startOrdinal}::${input.endOrdinal}`;
}

/**
 * Expand a folded first-paint reply into the process blocks that precede its
 * final answer. Mirrors the remote expansion, but reads the local Agent through
 * the bounded history transfer lane.
 */
export function fetchLocalReplyProcess(input: LocalReplyProcessRequest): Promise<ReplyBlock[]> {
  const key = cacheKey(input);
  const cached = cache.get(key);
  if (cached)
    return cached;
  const pending = (async () => {
    const entries: SessionEntry[] = [];
    let cursor = input.startOrdinal;
    let pages = 0;
    while (cursor < input.endOrdinal && pages < 128) {
      const response = await requestNativeRead<EntriesPage>("get_thread_exchange_entries", {
        threadId: input.threadId,
        startOrdinal: cursor,
        endOrdinal: input.endOrdinal,
        limit: 300,
      });
      const rows = Array.isArray(response?.entries) ? response.entries as SessionEntry[] : [];
      entries.push(...rows);
      const next = typeof response?.nextOffset === "number" ? response.nextOffset : input.endOrdinal;
      pages += 1;
      if (rows.length === 0 || !Number.isSafeInteger(next) || next <= cursor)
        break;
      cursor = next;
      if (response?.hasMore !== true && cursor >= input.endOrdinal)
        break;
    }
    const messages = entriesToMessages(entries);
    const assistant = messages.find(message => message.role === "assistant");
    const segments = assistant?.segments ?? [];
    const split = splitFinalAnswer(buildReplyBlocks(segments, false));
    return split.process.length > 0 ? split.process : split.answer;
  })().catch((error) => {
    cache.delete(key);
    throw error;
  });
  cache.set(key, pending);
  return pending;
}

export function forgetLocalProcesses(threadId: string): void {
  const prefix = `${threadId}::`;
  for (const key of [...cache.keys()]) {
    if (key.startsWith(prefix))
      cache.delete(key);
  }
}
