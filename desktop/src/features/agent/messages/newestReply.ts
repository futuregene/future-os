import type { AgentMessage } from "@future-os/thread-projection";
import { isCompletedWithoutReply } from "../agentMessageFormatters";
import { isCompactionDivider } from "./compactionMarkers";

/**
 * Whether this row is a reply — something a reader can read a closing question
 * off, or watch being written.
 *
 * The transcript holds assistant-role rows that are not replies: a standalone
 * compaction is projected as a divider-only row (`isCompactionDivider`), and a
 * run that settled without writing anything is drawn as a status line
 * (`isCompletedWithoutReply`). Neither answered anything, so neither may speak
 * for "the thread's newest reply" — the row whose `futureos-choice` card the
 * reader can still answer. A reply still streaming counts: it is the turn in
 * flight, and its closing question has not arrived yet.
 */
export function isReplyRow(message: AgentMessage): boolean {
  if (message.role !== "assistant")
    return false;
  if (isCompactionDivider(message))
    return false;
  return !isCompletedWithoutReply(message);
}

/**
 * The index of the thread's newest reply, or -1 when it has none.
 *
 * Read from the end and skipped — never through — the rows that are not turns
 * of their own: a compaction divider, a reply-less shell. The first *prompt*
 * ends the search instead: a thread whose last turn is the reader's own
 * question has no reply to answer for, and a card further up was already
 * answered by asking.
 *
 * This is deliberately not `messages.length - 1`: a row that draws only a
 * divider or a status line must not take the title away from the reply above
 * it, which is exactly how the same defect read on a phone (2026-12-09: a reply
 * that had settled twelve minutes earlier, nothing visible under it, and its
 * card read-only with "早先的提问，这张卡不能再选").
 */
export function newestReplyIndex(messages: readonly AgentMessage[]): number {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (!message)
      continue;
    if (message.role === "user" && !message.persistentAutoRound)
      return -1;
    if (isReplyRow(message))
      return index;
  }
  return -1;
}
