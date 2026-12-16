import type { SessionEntry } from "@future-os/thread-projection";
import type { ReplyBlock } from "../agent/replyBlocks";
import { entriesToMessages, HISTORY_PAGE_USER_EXCHANGES, HISTORY_TAIL_CURSOR } from "@future-os/thread-projection";
import { buildReplyBlocks, splitFinalAnswer } from "../agent/replyBlocks";
import { requestRemotePeer } from "./remotePeerClient";

interface EntriesPage {
  entries?: unknown[];
  hasMore?: boolean;
  nextOffset?: number;
  endOffset?: number;
}

interface Request {
  desktopId: string;
  sessionId: string;
  startOrdinal: number;
  endOrdinal: number;
}

const cache = new Map<string, Promise<ReplyBlock[]>>();

function cacheKey(input: Request): string {
  return `${input.desktopId}::${input.sessionId}::${input.startOrdinal}::${input.endOrdinal}`;
}

function foldUnsupported(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return message.includes("Unsupported command") || message.includes("history_folding_unsupported");
}

/** Read a history page with the folded command, falling back for older hosts. */
export async function requestRemoteHistoryPage(
  desktopId: string,
  sessionId: string,
  before: number,
  isCurrent?: () => boolean,
): Promise<EntriesPage> {
  const base = {
    sessionId,
    before,
    limit: HISTORY_PAGE_USER_EXCHANGES,
  };
  try {
    return await requestRemotePeer<EntriesPage>(
      desktopId,
      { type: "get_session_entries_folded", ...base },
      sessionId,
      isCurrent,
    );
  }
  catch (error) {
    if (!foldUnsupported(error))
      throw error;
  }
  return requestRemotePeer<EntriesPage>(
    desktopId,
    { type: "get_session_entries", ...base },
    sessionId,
    isCurrent,
  );
}

/** Whether a page ends flush with the requested cursor. */
export function pageEndsAt(page: EntriesPage, start: number, length: number, cursor: number): boolean {
  return typeof page.endOffset === "number"
    ? page.endOffset === cursor
    : start + length === cursor;
}

/**
 * Expand a server-folded reply: fetch its exchange's display rows page by page
 * and project them into the process blocks that precede the final answer.
 */
export function fetchRemoteReplyProcess(input: Request): Promise<ReplyBlock[]> {
  const key = cacheKey(input);
  const cached = cache.get(key);
  if (cached)
    return cached;
  const pending = (async () => {
    const entries: SessionEntry[] = [];
    let cursor = input.startOrdinal;
    let pages = 0;
    while (cursor < input.endOrdinal && pages < 128) {
      const response = await requestRemotePeer<EntriesPage>(
        input.desktopId,
        {
          type: "get_session_exchange_entries",
          sessionId: input.sessionId,
          offset: cursor,
          before: input.endOrdinal,
          limit: 300,
        },
        input.sessionId,
      );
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

export function forgetRemoteProcesses(desktopId: string, sessionId: string): void {
  const prefix = `${desktopId}::${sessionId}::`;
  for (const key of [...cache.keys()]) {
    if (key.startsWith(prefix))
      cache.delete(key);
  }
}

export { HISTORY_TAIL_CURSOR };
