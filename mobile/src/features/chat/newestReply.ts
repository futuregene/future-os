import { isCompactionDividerRow } from "@future-os/remote-client/timeline";
import type { TimelineItem } from "../../remote/types";

/**
 * Whether a row would draw nothing at all.
 *
 * The renderer drops such a row (`TimelineCard`'s `drawsNothing`, 2026-11-15):
 * the live lane materializes an accumulator for every run a frame names, and a
 * run that never wrote a word settles with no prose, no slices, no clock, no
 * token count and no verdict. Kept here as the row-level half of that rule —
 * the renderer's copy also asks about its own affordances (retry/continue),
 * which need the row to be the thread's newest reply and so cannot be answered
 * from the row alone.
 */
function drawsNothing(item: Extract<TimelineItem, { kind: "message" }>): boolean {
  if (item.streaming) return false;
  if (item.failed || item.stopped || item.truncated) return false;
  if (item.durationMs != null || (item.outputTokens ?? 0) > 0) return false;
  if (item.text.trim().length > 0) return false;
  return (item.segments ?? []).length === 0;
}

/**
 * Whether this row is a reply — something a reader can read a closing question
 * off, or watch being written.
 *
 * The transcript holds more assistant-role rows than replies: a standalone
 * compaction is drawn as a divider-only row (`isCompactionDividerRow`), and the
 * live lane's empty shells are drawn as nothing. Neither answered anything, so
 * neither may speak for "the thread's newest reply" — that is the row a
 * `futureos-choice` card asks about (`TimelineCard`), and letting a divider or
 * an empty shell take the title leaves the real reply's card read-only while
 * nothing on screen follows it (measured on a phone: a reply that had settled
 * twelve minutes earlier, no visible row under it, "早先的提问，这张卡不能再选").
 */
export function isReplyRow(item: TimelineItem): boolean {
  if (item.kind !== "message" || item.role !== "assistant") return false;
  if (isCompactionDividerRow(item)) return false;
  return !drawsNothing(item);
}

/**
 * The id of the thread's newest reply, or null when it has none.
 *
 * Read from the end and skipped — never through — the rows that are not turns
 * of their own: a notice (a truncation marker), an approval card (drawn above
 * the composer, never inline), a compaction divider, an empty shell. The first
 * *prompt* ends the search instead: a thread whose last turn is the reader's
 * own question has no reply to answer for, and the card it may hold further up
 * was already answered by asking.
 */
export function newestReplyId(items: readonly TimelineItem[]): string | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (!item || item.kind !== "message") continue;
    if (item.role === "user" && !item.persistentAutoRound) return null;
    if (isReplyRow(item)) return item.id;
  }
  return null;
}
