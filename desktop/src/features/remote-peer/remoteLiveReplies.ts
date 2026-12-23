import type { AgentMessage, MessageSegment } from "@future-os/thread-projection";

/**
 * One reply, drawn once — the two rules a remote transcript needs, and when each
 * applies.
 *
 * A remote conversation is read from two lanes: the host's *record* (a page of
 * its journal, projected into `messages`) and its *stream* (the events it pushes,
 * folded into a reply bubble). They are two views of the same runs, and which one
 * is authoritative depends on whether this client also read the run's **log**
 * (`get_events_since`):
 *
 * - **Read the log** (`stripRunCopies`): the projection covers the run from its
 *   beginning, so the transcript's own partial copy of that run is redundant —
 *   and keeping it would draw the answer twice, because the page's copy and the
 *   pushed frames overlap for a run the reader joined mid-flight. The copy is
 *   hidden and the rebuilt reply is drawn in its place.
 * - **Only saw pushes** (`foldLiveReply`): the page holds the reply's *beginning*
 *   (the stream starts when this window subscribes) and the bubble holds its
 *   end*, so neither can be dropped: drawn as one message they are the reply.
 *
 * The second rule is the fallback, not the design: it holds only while a host
 * does not serve the read at all (an older paired desktop), or while the first
 * read is still in flight. Text has no identity across the two lanes, so the fold
 * relies on the boundary between them rather than on recognising the same words
 * twice — which is exactly why the log read, where it exists, is preferred.
 */

/**
 * Hide the transcript's copy of the runs this client rebuilt from their logs.
 *
 * Only a run's *reply* rows are hidden. The user's own prompt stays where it is:
 * it is the turn the reply answers, it is what a fork branches at, and the
 * rebuilt reply is drawn directly beneath it — the same place the record had it.
 * A compaction divider or a notice is not a reply either, and a run id can appear
 * on them.
 */
export function stripRunCopies(
  transcript: readonly AgentMessage[],
  runs: ReadonlySet<string>,
): AgentMessage[] {
  if (runs.size === 0)
    return [...transcript];
  return transcript.filter(message => !(message.role === "assistant" && message.runId && runs.has(message.runId)));
}

/**
 * Draw a run the host says is still executing as the unfinished reply it is.
 *
 * The record cannot say this by itself. A history page projects an exchange into
 * a reply whose status is `complete` or `failed` and nothing else — the projector
 * reads entries, and "still being written" is not a fact of any entry — so the
 * page's copy of a running reply arrives looking settled, and everything the view
 * derives from that status follows: the work folds behind "查看过程" and the row
 * offers copy and fork as if the answer were finished.
 *
 * The run's identity is what closes the gap. `get_state.activeRun` names the run
 * the host is executing, and the rows it projects carry that same `runId`, so the
 * row that is in flight can be marked as such. The stamp does not invent content:
 * it takes nothing away and adds no text — it says the one thing the record cannot
 * express about this row, which the host has answered separately.
 *
 * Rows that are not this run's are left alone: another run in the same window may
 * have settled while this one writes.
 */
export function markInFlightReply(
  transcript: readonly AgentMessage[],
  runId: string | null,
): AgentMessage[] {
  if (!runId)
    return [...transcript];
  let found = false;
  for (const message of transcript) {
    if (message.role === "assistant" && message.runId === runId) {
      found = true;
      break;
    }
  }
  if (!found)
    return [...transcript];
  return transcript.map((message) => {
    if (message.role !== "assistant" || message.runId !== runId || message.status === "streaming")
      return message;
    return { ...message, status: "streaming" as const };
  });
}

/**
 * The reply a host is writing, drawn once — folded into the transcript's copy of
 * it when the transcript already has one.
 *
 * Used for a run this client has *not* read the log of: what the pushes built is
 * the reply's tail, and the page's partial copy is its beginning. The merged row
 * keeps the record's identity (its entry id, its timestamp and the user entry a
 * fork branches at) and takes the stream's liveness, so the row on screen is the
 * one still being written.
 */
export function foldLiveReply(
  transcript: AgentMessage[],
  live: AgentMessage | null,
): AgentMessage[] {
  if (!live)
    return transcript;
  const index = live.runId
    ? transcript.findIndex(message => message.role === "assistant" && message.runId === live.runId)
    : -1;
  // A run the stream has covered in full — a prompt sent from this window, whose
  // reply is not in any page read before it — has no copy to fold into, and is
  // drawn after the transcript as before.
  if (index < 0)
    return [...transcript, live];
  return transcript.map((message, position) => (position === index ? foldReply(message, live) : message));
}

function foldReply(head: AgentMessage, live: AgentMessage): AgentMessage {
  const segments = mergeSegments(head.segments ?? [], live.segments ?? []);
  return {
    ...head,
    content: mergeReplyText(head.content, live.content),
    ...(segments.length > 0 ? { segments } : {}),
    // The row is being written: it is the one the view marks as in flight, and
    // the one that offers nothing to act on.
    status: "streaming",
    ...(live.thinkingActive ? { thinkingActive: true } : {}),
    ...(live.reconnecting ? { reconnecting: live.reconnecting } : {}),
    ...(live.runStartedAt != null ? { runStartedAt: live.runStartedAt } : {}),
    ...(live.outputTokens != null ? { outputTokens: live.outputTokens } : {}),
    ...(live.reasoningTokens != null ? { reasoningTokens: live.reasoningTokens } : {}),
  };
}

/**
 * Merge the record's head with the stream's copy without drawing overlapping
 * text twice.
 *
 * Text has no shared identity across the two lanes. The usual push-only fold
 * relies on the record ending where the subscription began, but a bounded first
 * paint (`startIdx > 0`) is a verified tail of the run whose beginning is still
 * in the record, so the two copies can overlap by an arbitrary slice of text.
 * Trim the overlap between the record's suffix and the stream's prefix (either
 * body text or the last text segment), and keep append-only behaviour when the
 * two are genuinely disjoint.
 */
function mergeReplyText(head: string, live: string): string {
  if (!head)
    return live;
  if (!live)
    return head;
  const overlap = overlapLength(head, live);
  if (overlap > 0)
    return head + live.slice(overlap);
  return `${head}\n\n${live}`;
}

/** The longest suffix of `head` that is also a prefix of `live`. */
function overlapLength(head: string, live: string): number {
  const max = Math.min(head.length, live.length);
  for (let length = max; length > 0; length -= 1) {
    if (head.slice(head.length - length) === live.slice(0, length))
      return length;
  }
  return 0;
}

function mergeSegments(head: readonly MessageSegment[], live: readonly MessageSegment[]): MessageSegment[] {
  const merged = [...head];
  const seen = new Set(head.flatMap((segment) => {
    const key = segmentIdentity(segment);
    return key === null ? [] : [key];
  }));
  for (const segment of live) {
    const key = segmentIdentity(segment);
    if (key !== null) {
      if (!seen.has(key)) {
        seen.add(key);
        merged.push(segment);
      }
      continue;
    }
    if (segment.kind === "text") {
      const index = lastTextIndex(merged);
      const previous = index >= 0 ? merged[index] : undefined;
      if (previous?.kind === "text") {
        const overlap = overlapLength(previous.text, segment.text);
        if (overlap > 0) {
          const rest = segment.text.slice(overlap);
          if (rest !== "")
            merged[index] = { ...previous, text: previous.text + rest };
          continue;
        }
      }
    }
    merged.push(segment);
  }
  return merged;
}

function lastTextIndex(segments: readonly MessageSegment[]): number {
  for (let index = segments.length - 1; index >= 0; index -= 1) {
    if (segments[index]?.kind === "text")
      return index;
  }
  return -1;
}

/**
 * A segment's identity across the two lanes, or null for one that has none.
 *
 * A tool call is identified by its call id (the record carries it in its
 * arguments, the stream on the call's start) and a compaction by its checkpoint.
 * Text and reasoning have no key the two lanes share — the record names them
 * after its entries and the stream after its events — so what keeps them from
 * repeating is the boundary between the lanes, not a key.
 */
function segmentIdentity(segment: MessageSegment): string | null {
  if (segment.kind === "activity")
    return `call:${segment.item.toolCallId ?? segment.item.id}`;
  if (segment.kind === "compaction" && segment.checkpointId)
    return `checkpoint:${segment.checkpointId}`;
  return null;
}
