import {
  compactionCheckpoints,
  copyEventPayload,
  eventPayload,
  normalizeReplayEvents as normalizeSharedReplayEvents,
  createRunProjector,
  entriesToMessages,
  userMessageFromEvent,
  upsertUserMessage,
  type AgentActivityItem,
  type AgentMessage,
  type MessageSegment,
  type ReplayEventWire,
  type RunProjector,
} from "@future-os/thread-projection";
import type {
  ApprovalPayload,
  HistoryAttachment,
  HistoryEntry,
  HistoryMessage,
  StreamEvent,
  TimelineItem,
  TimelineSegment,
  TimelineToolRow,
} from "./types";
import { messageText } from "./codec";

/**
 * The Agent's own label for a stream that ended without a terminal decision
 * (`host/src/agent_bridge/stream.rs`). Used when this client has to settle a
 * reply nobody will ever send a terminal for — the desktop classifies the same
 * string into "the response ended before it finished".
 */
const RESPONSE_UNCONFIRMED = "[RESPONSE_UNCONFIRMED] response did not complete";

export interface TimelineState {
  items: TimelineItem[];
  /** A tail read's paging checkpoint travels with its rows through replay.
   * The controller installs it only when the sync lane publishes those rows. */
  historyWindow?: { nextBefore: number; endOffset: number; hasMore: boolean };
  /** Persisted rows must not be re-appended as live messages after a page reset. */
  durableItemIds?: Set<string>;
  seenEvents: Set<string>;
  currentRunId: string | null;
  streaming: boolean;
  /** Session-wide admission fence, separate from an active model reply. */
  compacting?: boolean;
  /**
   * Per-run shared-projector accumulators for the live path. Kept out of the
   * render contract — the projector is stateful (slots/tool map), so folding a
   * run's events through it requires carrying the instance across events.
   */
  liveRuns?: Map<string, LiveRunState>;
}

/** Per-run live projection accumulator (internal, never rendered). */
interface LiveRunState {
  projector: RunProjector;
  assistantId: string;
  startedAt: number;
  streaming: boolean;
  durationMs?: number;
  failed: boolean;
  /** Raw agent error of a failed run — the bubble renders the friendly text. */
  error?: string;
  /**
   * Durable reply row this run's bounded first-paint replay was merged with.
   * The replay projector only knows the tail from `startIdx`, so every later
   * materialization must keep re-merging this immutable head instead of
   * replacing the bubble with a tail-only snapshot (and it must keep the
   * head's id so the upsert updates that row rather than adding a second one).
   */
  durableBase?: Extract<TimelineItem, { kind: "message" }>;
}

export function emptyTimeline(): TimelineState {
  return {
    items: [],
    seenEvents: new Set(),
    currentRunId: null,
    streaming: false,
    liveRuns: new Map(),
  };
}

/**
 * Convert the shared projection's AgentMessage into the mobile render contract.
 * Assistant replies carry their ordered inline segments (thinking/tool/
 * compaction/text in stream order — desktop parity); user messages map to a
 * bubble with (optionally) attachment chips.
 */
export function messageToItems(message: AgentMessage): TimelineItem[] {
  const runId = message.runId ?? undefined;
  if (message.role === "user") {
    const text = message.content ?? "";
    const attachments = (message.attachments ?? [])
      .filter(attachment => !!attachment && attachment.path.length > 0)
      .map(toHistoryAttachment);
    if (!text.trim() && attachments.length === 0) return [];
    return [
      {
        id: message.id,
        kind: "message",
        role: "user",
        text,
        ...(message.createdAt ? { createdAt: message.createdAt } : {}),
        ...(message.sourceEntryId ? { sourceEntryId: message.sourceEntryId } : {}),
        ...(message.persistentAutoRound != null
          ? { persistentAutoRound: message.persistentAutoRound }
          : {}),
        ...(attachments.length > 0 ? { attachments } : {}),
      },
    ];
  }
  if (message.role !== "assistant") return [];

  const content = message.content ?? "";
  const segments = (message.segments ?? []).map(segmentToTimeline);
  const hasVisible =
    content.trim().length > 0 ||
    segments.length > 0 ||
    message.status === "failed" ||
    message.stopped === true;
  if (!hasVisible && message.durationMs == null && message.outputTokens == null) return [];

  // The copyable/render text: the ordered text blocks, not the flattened
  // content field — desktop parity (copyableText joins the text segments).
  const text =
    segments.length > 0
      ? segments
          .filter(segment => segment.kind === "text")
          .map(segment => (segment.kind === "text" ? segment.text : ""))
          .join("\n\n")
      : content;

  const item: TimelineItem = {
    id: message.id,
    kind: "message",
    role: "assistant",
    text,
    ...(runId ? { runId } : {}),
    ...(segments.length > 0 ? { segments } : {}),
    ...(message.durationMs != null ? { durationMs: message.durationMs } : {}),
    ...(message.outputTokens != null && message.outputTokens > 0
      ? { outputTokens: message.outputTokens }
      : {}),
    ...(message.inputTokens != null && message.inputTokens > 0
      ? { inputTokens: message.inputTokens }
      : {}),
    ...(message.cacheReadTokens != null && message.cacheReadTokens > 0
      ? { cacheReadTokens: message.cacheReadTokens }
      : {}),
    ...(message.cacheWriteTokens != null ? { cacheWriteTokens: message.cacheWriteTokens } : {}),
    ...(message.reasoningTokens != null ? { reasoningTokens: message.reasoningTokens } : {}),
    ...(message.stopped ? { stopped: true } : {}),
    ...(message.truncated ? { truncated: true } : {}),
    ...(message.historyFold ? { historyFold: message.historyFold } : {}),
  };
  if (message.status === "failed") {
    item.failed = true;
    if (message.runError) item.error = message.runError;
  }
  return [item];
}

/** Display entries from `get_session_entries` — projection delegated to the
 * shared package (`entriesToMessages`), then mapped to the render contract. */
export function timelineFromEntries(entries: HistoryEntry[]): TimelineState {
  const messages = entriesToMessages(entries);
  const userRuns = new Map(
    entries.filter(entry => entry.role === "user").map(entry => [`m_${entry.id}`, entry.runId]),
  );
  const items = messages
    .flatMap(messageToItems)
    .map(item =>
      item.kind === "message" && item.role === "user" && userRuns.get(item.id)
        ? { ...item, runId: userRuns.get(item.id)! }
        : item,
    );
  return {
    ...emptyTimeline(),
    items,
    durableItemIds: new Set(items.map(item => item.id)),
  };
}

/** Render the model-context messages returned by get_messages. */
export function timelineFromHistory(messages: HistoryMessage[]): TimelineState {
  const items: TimelineItem[] = [];
  messages.forEach((message, index) => {
    const text = messageText(message.blocks);
    if (!text.trim() || (message.role !== "user" && message.role !== "assistant")) return;
    items.push({
      id: `history:${index}`,
      kind: "message",
      role: message.role,
      text,
      runId: message.runId ?? undefined,
    });
  });
  return { ...emptyTimeline(), items };
}

/** A path this device can open by itself — a picker copy — not the host's. */
const LOCAL_ATTACHMENT_PATH = /^[a-z][a-z0-9+.-]*:\/\//i;

/**
 * Keep the copy of an attachment this device already holds.
 *
 * A prompt sent from a phone is drawn from that phone's own picker file the
 * moment the desktop acknowledges it. The desktop's record of the same prompt
 * names *its* path for the file, and it arrives a moment later — the live
 * `user_message` mirror, then durable history (which is authoritative on every
 * reconcile). Replacing the path unmounts the picture under a name this device
 * has no copy for, so the bubble falls back to a name chip and the photo comes
 * back one transfer later: on a phone that reads as "the image showed, then
 * vanished, then showed again".
 *
 * Matching is by name — the same identity the transcript uses everywhere else
 * for "this attachment" — and only a local path from the row being replaced is
 * carried. Nothing is persisted by this: a conversation opened later is built
 * from durable history alone, so a picker file the OS has since purged can
 * never leave a permanently blank picture behind.
 */
export function keepLocalAttachmentPaths(
  attachments: HistoryAttachment[] | undefined,
  previous: HistoryAttachment[] | undefined,
): HistoryAttachment[] | undefined {
  if (!attachments?.length || !previous?.length) return attachments;
  let changed = false;
  const next = attachments.map(attachment => {
    const local = previous.find(
      candidate => candidate.name === attachment.name && LOCAL_ATTACHMENT_PATH.test(candidate.path),
    );
    if (!local || local.path === attachment.path) return attachment;
    changed = true;
    return { ...attachment, path: local.path };
  });
  return changed ? next : attachments;
}

/** Merge durable attachment metadata into text-only live user events. */
export function mergeHistoryAttachments(
  live: TimelineState,
  durable: TimelineState,
): TimelineState {
  const attachmentsByText = new Map<string, (HistoryAttachment[] | undefined)[]>();
  for (const item of durable.items) {
    if (item.kind !== "message" || item.role !== "user") continue;
    const matches = attachmentsByText.get(item.text) ?? [];
    matches.push(item.attachments);
    attachmentsByText.set(item.text, matches);
  }
  const nextIndex = new Map<string, number>();
  const items = [...live.items];
  // The live cache can contain only the most recent part of the durable
  // transcript. Match from the end so repeated prompts attach to their latest
  // durable counterpart instead of an older bubble with the same text.
  for (let position = items.length - 1; position >= 0; position -= 1) {
    const item = items[position];
    if (!item || item.kind !== "message" || item.role !== "user") continue;
    const candidates = attachmentsByText.get(item.text);
    const index = nextIndex.get(item.text) ?? (candidates?.length ?? 0) - 1;
    nextIndex.set(item.text, index - 1);
    if (item.attachments?.length) continue;
    const attachments = candidates?.[index];
    if (attachments?.length) items[position] = { ...item, attachments };
  }
  return { ...live, items };
}

/**
 * Rebuild a session's timeline from a folded run projection (`projection.events`
 * returned by `get_events_since`). Folding the events through the normal
 * reducer reproduces the same transcript as if the run had streamed live.
 */
export function timelineFromProjection(events: StreamEvent[]): TimelineState {
  return applyStreamEvents(emptyTimeline(), events);
}

/**
 * Drop a run's timeline items (and its live projector accumulator) so a replay
 * of that run (from `get_events_since`) can supersede them without duplicating
 * the reply. User bubbles and items of other runs are kept.
 */
export function stripRunItems(timeline: TimelineState, runId: string): TimelineState {
  const liveRuns = timeline.liveRuns ? new Map(timeline.liveRuns) : undefined;
  if (liveRuns) liveRuns.delete(runId);
  return {
    ...timeline,
    items: timeline.items.filter(item =>
      item.kind === "message" && item.role === "user" ? true : item.runId !== runId,
    ),
    ...(liveRuns ? { liveRuns } : {}),
  };
}

/**
 * Merge a bounded first-paint replay tail with the durable run copy it overlaps.
 *
 * A full replay replaces the run's history copy. A bounded first paint
 * (`startIdx > 0`) only carries the run's tail: the record's row still holds the
 * skipped head, and its text can overlap the replay's prefix. Keep the record
 * row's identity and merge text/segments with overlap trimming instead of
 * stripping the head or drawing the same words twice.
 */
export function mergePartialRunReplay(
  base: TimelineState,
  replayed: TimelineState,
  runId: string,
): TimelineState {
  const stripped = stripRunItems(base, runId);
  const head = base.items.find(item =>
    item.kind === "message" && item.role === "assistant" && item.runId === runId
    && (base.durableItemIds?.has(item.id) ?? true),
  );
  const replayAssistant = replayed.items.find(item =>
    item.kind === "message" && item.role === "assistant" && item.runId === runId,
  );
  const durableHead = head?.kind === "message" && head.role === "assistant" ? head : undefined;
  const replayReply = replayAssistant?.kind === "message" && replayAssistant.role === "assistant"
    ? replayAssistant : undefined;
  const merged = durableHead && replayReply
    ? mergeAssistantItems(durableHead, replayReply)
    : undefined;
  // Keep the durable row when the bounded tail carries no assistant event yet:
  // stripping removed it above, and dropping it would blank the reply until a
  // later live frame rebuilt it without the folded head.
  const kept = merged ?? replayReply ?? durableHead;
  let items = stripped.items;
  if (kept) {
    const insertAfter = items.findIndex(item =>
      item.kind === "message" && item.role === "user" && item.runId === runId,
    );
    items = insertAfter >= 0
      ? [...items.slice(0, insertAfter + 1), kept, ...items.slice(insertAfter + 1)]
      : [...items, kept];
  }
  const extras = replayed.items.filter(item => item !== replayAssistant);
  const liveRuns = new Map([...(stripped.liveRuns ?? [])]);
  for (const [key, run] of replayed.liveRuns ?? []) {
    liveRuns.set(key, key === runId && durableHead
      ? { ...run, assistantId: durableHead.id, durableBase: durableHead }
      : run);
  }
  if (durableHead && !liveRuns.has(runId)) {
    liveRuns.set(runId, {
      projector: createRunProjector({ preferEndTokens: true }),
      assistantId: durableHead.id,
      startedAt: 0,
      streaming: replayed.streaming,
      failed: false,
      durableBase: durableHead,
    });
  }
  return {
    ...stripped,
    items: [...items, ...extras],
    seenEvents: new Set([
      ...[...stripped.seenEvents].filter(key => !key.startsWith(`${runId}:`)),
      ...replayed.seenEvents,
    ]),
    liveRuns,
    currentRunId: replayed.currentRunId,
    streaming: replayed.streaming,
    ...(replayed.compacting === undefined ? {} : { compacting: replayed.compacting }),
  };
}

function mergeAssistantItems(
  head: Extract<TimelineItem, { kind: "message" }>,
  live: Extract<TimelineItem, { kind: "message" }>,
): Extract<TimelineItem, { kind: "message" }> {
  const headSegments = head.segments
    ?? (head.text ? [{ id: `${head.id}:text`, kind: "text" as const, text: head.text }] : []);
  const liveSegments = live.segments
    ?? (live.text ? [{ id: `${live.id}:text`, kind: "text" as const, text: live.text }] : []);
  const folded = head.historyFold !== undefined;
  const segments = folded
    ? mergeFoldedAssistantSegments(head, headSegments, liveSegments)
    : head.segments || live.segments
      ? mergeTimelineSegments(headSegments, live.segments ?? [])
      : [];
  const text = folded && segments.length > 0
    ? segments
        .filter(segment => segment.kind === "text")
        .map(segment => (segment.kind === "text" ? segment.text : ""))
        .join("\n\n")
    : mergeReplyText(head.text, live.text);
  return {
    ...head,
    text,
    ...(segments.length > 0 ? { segments } : {}),
    ...(live.streaming !== undefined ? { streaming: live.streaming } : {}),
    ...(live.startedAt !== undefined ? { startedAt: live.startedAt } : {}),
    ...(live.durationMs !== undefined ? { durationMs: live.durationMs } : {}),
    ...(live.outputTokens !== undefined ? { outputTokens: live.outputTokens } : {}),
    ...(live.inputTokens !== undefined ? { inputTokens: live.inputTokens } : {}),
    ...(live.cacheReadTokens !== undefined ? { cacheReadTokens: live.cacheReadTokens } : {}),
    ...(live.cacheWriteTokens !== undefined ? { cacheWriteTokens: live.cacheWriteTokens } : {}),
    ...(live.reasoningTokens !== undefined ? { reasoningTokens: live.reasoningTokens } : {}),
    ...(live.failed ? { failed: true } : {}),
    ...(live.stopped ? { stopped: true } : {}),
    ...(live.truncated ? { truncated: true } : {}),
    ...(live.error !== undefined ? { error: live.error } : {}),
  };
}

/**
 * Merge a folded first-paint reply's head with the replayed run tail.
 *
 * Folded history carries only the run's last answer text, while the replay tail
 * carries the chronological steps that produced it — including that same answer
 * again at the end. Treating the head as a prefix would put the answer above
 * the earlier steps and repeat it below them; match it to its live text slice
 * and let the replay order stand instead.
 */
function mergeFoldedAssistantSegments(
  head: Extract<TimelineItem, { kind: "message" }>,
  headSegments: readonly TimelineSegment[],
  liveSegments: readonly TimelineSegment[],
): TimelineSegment[] {
  if (liveSegments.length === 0) return mergeTimelineSegments(headSegments, liveSegments);
  const headText = [...headSegments].reverse().find(
    (segment): segment is Extract<TimelineSegment, { kind: "text" }> => segment.kind === "text",
  )?.text ?? head.text;
  if (!headText) return mergeTimelineSegments(headSegments, liveSegments);
  let matchIndex = -1;
  let bestOverlap = 0;
  for (let index = 0; index < liveSegments.length; index += 1) {
    const segment = liveSegments[index];
    if (segment?.kind !== "text" || !segment.text) continue;
    const overlap = Math.max(overlapLength(headText, segment.text), overlapLength(segment.text, headText));
    if (overlap > 0 && overlap >= bestOverlap) {
      bestOverlap = overlap;
      matchIndex = index;
    }
  }
  if (matchIndex < 0) return mergeTimelineSegments(headSegments, liveSegments);
  return liveSegments.map((segment, index) => {
    if (index !== matchIndex || segment.kind !== "text") return segment;
    const text = overlapLength(headText, segment.text) > 0
      ? mergeReplyText(headText, segment.text)
      : mergeReplyText(segment.text, headText);
    return { ...segment, text };
  });
}

function mergeReplyText(head: string, live: string): string {
  if (!head) return live;
  if (!live) return head;
  const overlap = overlapLength(head, live);
  if (overlap > 0) return head + live.slice(overlap);
  return `${head}\n\n${live}`;
}

function overlapLength(head: string, live: string): number {
  const max = Math.min(head.length, live.length);
  if (max === 0) return 0;
  // Longest prefix of `live` that is a suffix of `head`. This runs on every
  // live frame once a bounded first paint carries a durable head, so keep it
  // linear in the text length instead of re-slicing every candidate length.
  const pattern = live.slice(0, max);
  const fail = new Array<number>(pattern.length).fill(0);
  for (let index = 1, matched = 0; index < pattern.length; index += 1) {
    while (matched > 0 && pattern[index] !== pattern[matched]) matched = fail[matched - 1]!;
    if (pattern[index] === pattern[matched]) matched += 1;
    fail[index] = matched;
  }
  let matched = 0;
  for (let index = 0; index < head.length; index += 1) {
    const char = head[index];
    while (matched > 0 && (matched === pattern.length || char !== pattern[matched])) {
      matched = fail[matched - 1]!;
    }
    if (matched < pattern.length && char === pattern[matched]) matched += 1;
  }
  return matched;
}

function timelineSegmentIdentity(segment: TimelineSegment): string | null {
  if (segment.kind === "tool") return `tool:${segment.tool.toolCallId ?? segment.id}`;
  if (segment.kind === "compaction" && segment.checkpointId) return `checkpoint:${segment.checkpointId}`;
  return null;
}

function mergeTimelineSegments(
  head: readonly TimelineSegment[],
  live: readonly TimelineSegment[],
): TimelineSegment[] {
  const merged = [...head];
  const seen = new Set(head.flatMap(segment => {
    const key = timelineSegmentIdentity(segment);
    return key === null ? [] : [key];
  }));
  for (const segment of live) {
    const key = timelineSegmentIdentity(segment);
    if (key !== null) {
      if (!seen.has(key)) {
        seen.add(key);
        merged.push(segment);
      }
      continue;
    }
    if (segment.kind === "text" || segment.kind === "thinking") {
      const index = lastTextLikeIndex(merged, segment.kind);
      const previous = index >= 0 ? merged[index] : undefined;
      if (previous && (previous.kind === "text" || previous.kind === "thinking") && previous.kind === segment.kind) {
        const overlap = overlapLength(previous.text, segment.text);
        if (overlap > 0) {
          const rest = segment.text.slice(overlap);
          if (rest !== "") merged[index] = { ...previous, text: previous.text + rest };
          continue;
        }
      }
    }
    merged.push(segment);
  }
  return merged;
}

function lastTextLikeIndex(segments: readonly TimelineSegment[], kind: "text" | "thinking"): number {
  for (let index = segments.length - 1; index >= 0; index -= 1) {
    if (segments[index]?.kind === kind) return index;
  }
  return -1;
}

/**
 * Upsert a run's live bubble, then drop the durable divider rows it supersedes.
 *
 * A checkpoint that opened the exchange is committed before that exchange has
 * any reply entry, so durable history renders it as a divider-only row; the
 * bubble renders the same checkpoint from the run's journal. Every path that
 * (re)builds the bubble must drop that row, so both the per-event and the
 * batched folding go through here.
 *
 * A settled reply with nothing to draw (`item === null`, see
 * `buildLiveAssistantItem`) removes the bubble instead: an accumulator exists
 * for every run any frame named, and the run that ends without content must not
 * leave a card behind.
 */
function upsertLiveAssistantItem(
  items: TimelineItem[],
  assistantId: string,
  item: TimelineItem | null,
): TimelineItem[] {
  if (!item) {
    const next = items.filter(entry => entry.id !== assistantId);
    return next.length === items.length ? items : next;
  }
  const next = upsertItem(items, assistantId, () => item, () => item);
  // Hot path: this runs per event (and per batch flush). Only scan for the
  // checkpoint identity when a divider-only row is actually present.
  return next.some(isCompactionDividerRow)
    ? dropSupersededCompactionDividers(next, [item])
    : next;
}

/**
 * Drop durable rows the live render supersedes: a compaction must be drawn once.
 *
 * Until a run's exchange has its first reply entry, a checkpoint that opened
 * that exchange is all the durable history has — it projects as a message that
 * IS the divider. The live bubble carries the same checkpoint (see
 * `compactionCheckpoints`), so both would draw it. The durable row is the copy
 * to drop: the bubble re-renders it from the run's own journal.
 */
export function dropSupersededCompactionDividers(
  history: TimelineItem[],
  live: TimelineItem[],
): TimelineItem[] {
  // Only message rows render segments; the union's other members (notices,
  // approval cards) can never carry a divider.
  const liveCheckpoints = compactionCheckpoints(
    live.flatMap(item => (item.kind === "message" ? [item] : [])),
  );
  if (liveCheckpoints.size === 0) return history;
  // The live render never supersedes itself: the bubble is a divider-only row
  // too whenever the checkpoint is all the run has produced so far.
  const liveIds = new Set(live.map(item => item.id));
  return history.filter(item => !(
    item.kind === "message"
    && !liveIds.has(item.id)
    && isCompactionDividerRow(item)
    && (item.segments ?? []).some(segment =>
      segment.kind === "compaction"
      && !!segment.checkpointId
      && liveCheckpoints.has(segment.checkpointId),
    )
  ));
}

/** Durable history is the truth for settled standalone markers. When a merge
 * puts a checkpoint divider and a live placeholder for the same compaction
 * side by side — in either order — the placeholder must go: a running one
 * whose terminal was lost would otherwise sit below the completed divider
 * forever, and a settled one (folded late-start alias) is the same marker
 * under its operation id. */
export function foldLiveCompactionPlaceholdersIntoHistory(
  history: TimelineItem[],
  live: TimelineItem[],
): { history: TimelineItem[]; live: TimelineItem[] } {
  const checkpoints = new Set(
    history.flatMap(item =>
      item.kind === "message"
        ? (item.segments ?? []).flatMap((segment): string[] =>
          segment.kind === "compaction" && segment.checkpointId ? [segment.checkpointId] : [])
        : []),
  );
  if (checkpoints.size === 0) return { history, live };
  const dividerOnly = (item: TimelineItem) => item.kind === "message" && isCompactionDividerRow(item);
  const compactionSegments = (item: TimelineItem) =>
    item.kind === "message" ? (item.segments ?? []).filter(segment => segment.kind === "compaction") : [];
  const placeholder = (item: TimelineItem) =>
    dividerOnly(item)
    && item.id.startsWith("compaction:")
    && compactionSegments(item).every(segment =>
      !segment.checkpointId || checkpoints.has(segment.checkpointId));
  const startAliases = live.filter(item =>
    placeholder(item)
    && compactionSegments(item).every(segment => segment.status !== "running"));
  const aliasIds = new Set(startAliases.map(item => item.id));
  return {
    history: history.filter(item => !(dividerOnly(item) && aliasIds.has(item.id))),
    live: live.filter(item => !placeholder(item)),
  };
}

/** A row that renders nothing but a compaction divider (no reply text yet). */
export function isCompactionDividerRow(item: TimelineItem): item is Extract<TimelineItem, { kind: "message" }> {
  return item.kind === "message"
    && item.role === "assistant"
    && !item.text
    && item.segments?.length === 1
    && item.segments[0]?.kind === "compaction";
}

/**
 * Close a standalone (manual) compaction whose end this client will never see.
 *
 * Unlike a compaction inside a run, a manual one belongs to no reply: its
 * divider is the only trace of it, and it settles solely from its terminal
 * frame. When that frame is lost — the agent restarted or was killed while the
 * summary ran, the stream dropped, the operation was abandoned — nothing else
 * ever closes it, so it reads "compacting context" under a finished reply for
 * the rest of the session's life. The authoritative session state is the exit:
 * `isCompacting === false` says the operation is over, and a divider left
 * running is stale.
 *
 * The row keeps its `compaction:<operation id>` identity and gains no
 * checkpoint, so a terminal frame that arrives afterwards still replaces it
 * (see `applyStandaloneCompaction`), and no durable history is invented.
 */
export function settleInterruptedStandaloneCompactions(items: TimelineItem[]): TimelineItem[] {
  let changed = false;
  const next = items.map(item => {
    if (item.kind !== "message" || item.role !== "assistant") return item;
    if (!item.id.startsWith("compaction:")) return item;
    if (item.segments?.length !== 1) return item;
    const segment = item.segments[0];
    if (segment?.kind !== "compaction" || segment.status !== "running") return item;
    changed = true;
    return { ...item, segments: [{ ...segment, status: "interrupted" as const }] };
  });
  return changed ? next : items;
}

/**
 * The wire's own spelling of a replay event, and its canonical form.
 *
 * Both live in the shared package now: the mapping is a fact about the host's
 * replies, and the desktop's remote client reads the same feed. Re-exported
 * here because this module is where mobile's callers have always found it.
 */
export type { ReplayEventWire } from "@future-os/thread-projection";

/**
 * Normalize `get_events_since` replay events into this client's `StreamEvent`
 * shape. The shared normalizer accepts both spellings (the NATS live mirror and
 * the desktop replay RPC use a camelCase `runId`; a legacy desktop bridge
 * serializes snake_case `run_id`) and carries `coalescedCount` as well, so what
 * is left here is the narrowing to the fields this lane reads.
 */
export function normalizeReplayEvents(events: ReplayEventWire[] | undefined | null): StreamEvent[] {
  return normalizeSharedReplayEvents(events).map(event => copyEventPayload(event, {
    type: event.type,
    data: event.data,
    runId: event.runId,
    ...(event.idx === undefined ? {} : { idx: event.idx }),
    ...(event.coalescedCount === undefined ? {} : { coalescedCount: event.coalescedCount }),
  }));
}

function eventData(event: StreamEvent): Record<string, unknown> {
  const value = eventPayload(event, event.data);
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : {};
}

function textValue(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** Epoch-ms run start carried on `agent_start` — the authoritative anchor, valid
 * even when the event is replayed to a late-joining client. */
function runStartedAtMs(data: Record<string, unknown>): number | undefined {
  const value = data.started_at_ms;
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : undefined;
}

/** Run wall-clock duration carried on `agent_end` (same value the desktop reads
 * back from the persisted journal). */
function runDurationMs(data: Record<string, unknown>): number | undefined {
  const value = data.duration_ms;
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function upsertItem(
  items: TimelineItem[],
  id: string,
  create: () => TimelineItem,
  update: (item: TimelineItem) => TimelineItem,
): TimelineItem[] {
  const index = items.findIndex(item => item.id === id);
  if (index < 0) return [...items, create()];
  return items.map((item, itemIndex) => (itemIndex === index ? update(item) : item));
}

/**
 * Apply one stream event to a timeline. Run events (agent_start/text_chunk/
 * thinking/tool/usage/agent_end) fold through the shared package's stateful
 * `createRunProjector`, so content accumulation, tool failure detection, tool
 * collapsing, compaction markers and truncated/stopped flags all come from the
 * single source of truth. UI-only state (streaming, the live timer anchor, the
 * settled duration) is layered on top of the projection snapshot.
 */
export function applyStreamEvent(state: TimelineState, event: StreamEvent): TimelineState {
  return applyEvent(state, event);
}

/**
 * The identity one stream event is deduplicated by, or null when it has none.
 *
 * A run event's position is its run + idx, and a replayed or re-broadcast copy
 * carries the same pair. A session-scoped event (a manual compaction's
 * lifecycle, `model_changed`, `cwd_changed`) carries none: the wire spells it
 * `runId: ""` with `idx: -1` (`build_event_body` always writes runId), so
 * keying those by the pair collapsed *every* session-scoped frame in a lane
 * onto one key — the first applied, all the rest discarded as duplicates. That
 * is how a manual compaction's terminal frame went missing after its start
 * (the divider then read "compacting" under a settled reply forever) and why a
 * second settings change never landed. Session frames are ordered by arrival
 * and are idempotent, so they are applied rather than deduplicated.
 */
function eventKey(event: StreamEvent): string | null {
  if (!event.runId || event.idx == null || event.idx < 0) return null;
  return `${event.runId}:${event.idx}`;
}

function applyEvent(state: TimelineState, event: StreamEvent, batch?: {
  seenEvents: Set<string>;
  deferRunSnapshot: boolean;
  data: Record<string, unknown>;
}): TimelineState {
  if (event.type === "ping") return state;
  const runId = event.runId ?? state.currentRunId ?? undefined;
  const key = eventKey(event);
  if (key && state.seenEvents.has(key)) return state;

  const seenEvents = batch?.seenEvents ?? new Set(state.seenEvents);
  if (key) seenEvents.add(key);
  const data = batch?.data ?? eventData(event);
  let items = state.items;
  let streaming = state.streaming;
  let compacting = state.compacting;
  let liveRuns = state.liveRuns;
  // A `_truncated` marker (text_chunk with no text) short-circuits the run
  // projection — see the text_chunk case below.
  let runEvents = true;

  switch (event.type) {
    case "compaction_started":
      compacting = true;
      break;
    case "compaction_committed":
    case "compaction_failed":
    case "compaction_unchanged":
      compacting = false;
      break;
    case "user_message": {
      const canonical = userMessageFromEvent(data);
      const text = canonical?.content ?? textValue(data.text);
      if (!text.trim() && !canonical?.attachments?.length) break;
      const user: Extract<TimelineItem, { kind: "message" }> = {
        id: canonical?.id ?? `user:${event.runId || `${Date.now()}:${items.length}`}`,
        kind: "message",
        role: "user",
        text,
        runId: canonical?.runId ?? (event.runId || undefined),
        // The prompt's own send time travels with the event: a client that
        // joined after the fact still draws when it was asked, not when this
        // phone happened to receive the mirror.
        ...(canonical?.createdAt ? { createdAt: canonical.createdAt } : {}),
        ...(canonical?.sourceEntryId ? { sourceEntryId: canonical.sourceEntryId } : {}),
        ...(canonical?.persistentAutoRound != null
          ? { persistentAutoRound: canonical.persistentAutoRound }
          : {}),
        ...(canonical?.attachments?.length
          ? { attachments: canonical.attachments.map(toHistoryAttachment) }
          : {}),
      };
      const mirrored = items.find(
        item =>
          item.kind === "message" &&
          item.role === "user" &&
          (item.id === user.id || (!!user.runId && item.runId === user.runId)),
      );
      const attachments = keepLocalAttachmentPaths(
        user.attachments,
        mirrored?.kind === "message" ? mirrored.attachments : undefined,
      );
      items = upsertUserMessage<TimelineItem>(
        items,
        attachments === user.attachments ? user : { ...user, attachments },
      );
      break;
    }
    case "approval_request": {
      const payload = data as unknown as ApprovalPayload;
      if (payload.approval_request_id) {
        const id = `approval:${payload.approval_request_id}`;
        items = upsertItem(
          items,
          id,
          () => ({ id, kind: "approval", payload, runId }),
          item => item,
        );
      }
      break;
    }
    case "error": {
      // A `_truncated` relay-cap marker arrives as an error event too —
      // render the friendly sentinel, never the raw JSON blob.
      if (data._truncated === true) {
        items = [
          ...items,
          {
            id: `error:${runId ?? "none"}:${event.idx ?? items.length}`,
            kind: "notice",
            tone: "danger",
            text: "truncated",
            runId,
          },
        ];
        break;
      }
      // A run error settles the run as failed and pins the raw error onto its
      // assistant bubble, which renders the friendly failure text (desktop
      // parity: the failure text is the assistant content, not a banner).
      const raw = textValue(data.error) || event.data;
      if (runId) {
        const result = applyRunError(state, liveRuns, runId, raw);
        items = result.items;
        streaming = result.streaming;
        liveRuns = result.liveRuns;
      } else {
        items = [
          ...items,
          {
            id: `error:none:${event.idx ?? items.length}`,
            kind: "notice",
            tone: "danger",
            text: raw,
          },
        ];
      }
      break;
    }
    case "text_chunk": {
      // A relay-payload-cap truncation marker (`_truncated`, no text) must not
      // be folded into the projection — surface it as a friendly notice and
      // let the run keep streaming (later chunks merge into the bubble).
      if (data._truncated === true) {
        items = upsertTruncationNotice(items, runId);
        runEvents = false;
      }
      break;
    }
    default:
      break;
  }

  // Standalone compaction is session activity, not a reply. Materialize it
  // directly in both single-event and batched paths; it has no run accumulator
  // or run-scoped sequence (a later run can restart idx at zero).
  const compactionEvent = event.type.startsWith("compaction_");
  const standalone = compactionEvent && data.phase === "standalone";
  if (standalone) {
    items = applyStandaloneCompaction(items, event.type, data);
  } else if (runEvents && isRunEvent(event.type)) {
    const result = applyLiveEvent(state, runId, event, data, batch?.deferRunSnapshot);
    items = result.items;
    streaming = result.streaming;
    liveRuns = result.liveRuns;
    // A compaction frame carries the *surrounding* run's identity and says
    // nothing about liveness; every other run event is this run writing, which
    // no other reply can be doing at the same time (see `settleSuperseded`).
    if (!compactionEvent) items = settleSuperseded(items, runId);
  }

  return {
    ...state,
    items,
    seenEvents,
    currentRunId: standalone ? state.currentRunId : event.runId ?? state.currentRunId,
    streaming,
    compacting,
    liveRuns,
  };
}

/** A batch owns its dedup set and mutable projectors. Live frames materialize
 * one snapshot per contiguous run instead of per token; replay can yield/cancel
 * without mutating the still-visible committed timeline or its accumulators. */
export function createStreamEventBatch(initial: TimelineState) {
  const seenEvents = new Set(initial.seenEvents);
  const liveRuns = new Map<string, LiveRunState>();
  for (const [id, run] of initial.liveRuns ?? []) {
    liveRuns.set(id, { ...run, projector: run.projector.fork() });
  }
  let state: TimelineState = { ...initial, seenEvents, liveRuns };
  let pending: { runId: string | undefined } | null = null;
  const flush = () => {
    if (!pending) return;
    const run = state.liveRuns?.get(pending.runId ?? "__norun__");
    if (run) {
      const item = buildLiveAssistantItem(run, pending.runId, run.projector.snapshot(), run.durationMs);
      state = { ...state, items: upsertLiveAssistantItem(state.items, run.assistantId, item) };
    }
    pending = null;
  };
  return {
    append(event: StreamEvent) {
      if (event.type === "ping") return;
      const key = eventKey(event);
      if (key && seenEvents.has(key)) return;
      const runId = event.runId ?? state.currentRunId ?? undefined;
      const data = eventData(event);
      const deferRunSnapshot = isRunEvent(event.type)
        && !(event.type.startsWith("compaction_") && data.phase === "standalone")
        && !(event.type === "text_chunk" && data._truncated === true);
      // Materialize before an approval/user/error/notice or another run so
      // the same ordering and upsert semantics as single-event folding hold.
      if (pending && (!deferRunSnapshot || pending.runId !== runId)) flush();
      state = applyEvent(state, event, { seenEvents, deferRunSnapshot, data });
      if (deferRunSnapshot) pending = { runId };
    },
    finish() { flush(); return state; },
  };
}

/** Batch folding avoids a growing Set copy and render snapshot per event. */
export function applyStreamEvents(initial: TimelineState, events: StreamEvent[]): TimelineState {
  if (events.length === 0) return initial;
  const batch = createStreamEventBatch(initial);
  for (const event of events) batch.append(event);
  return batch.finish();
}

/** Cooperatively fold a large replay without committing partial cursors or UI.
 * Limits are checked between events; a single large payload/snapshot is not
 * preemptible. Count/byte bounds also guarantee yields under a fake clock. */
export async function applyReplayEvents(
  initial: TimelineState,
  events: StreamEvent[],
  options: { isCurrent?: () => boolean; onEvent?: (event: StreamEvent) => void } = {},
): Promise<TimelineState> {
  const isCurrent = options.isCurrent ?? (() => true);
  if (!isCurrent()) throw new Error("stale_sync_lane");
  if (events.length === 0) return initial;
  const batch = createStreamEventBatch(initial);
  let index = 0;
  while (index < events.length) {
    if (!isCurrent()) throw new Error("stale_sync_lane");
    const deadline = Date.now() + 8;
    let count = 0;
    let bytes = 0;
    do {
      const event = events[index++]!;
      options.onEvent?.(event);
      batch.append(event);
      count++;
      bytes += event.data.length * 2;
    } while (index < events.length && count < 512 && bytes < 256 * 1024 && Date.now() < deadline);
    if (index < events.length) await new Promise<void>(resolve => setTimeout(resolve, 0));
  }
  if (!isCurrent()) throw new Error("stale_sync_lane");
  return batch.finish();
}

function isRunEvent(type: string): boolean {
  return (
    type === "agent_start" ||
    type === "text_chunk" ||
    type === "thinking_start" ||
    type === "thinking_delta" ||
    type === "thinking_end" ||
    type === "tool_start" ||
    type === "tool_delta" ||
    type === "toolcall_delta" ||
    type === "tool_end" ||
    type === "tool_result" ||
    type === "usage" ||
    type === "compaction_end" ||
    type === "compaction_started" ||
    type === "compaction_committed" ||
    type === "compaction_failed" ||
    type === "compaction_unchanged" ||
    type === "agent_end"
  );
}

/** Operation-scoped placeholders become checkpoint-scoped history identities.
 * This preserves chronology across multiple compactions/runs and deduplicates
 * a terminal replay against a checkpoint already loaded from durable history. */
function applyStandaloneCompaction(
  items: TimelineItem[], type: string, data: Record<string, unknown>,
): TimelineItem[] {
  const operationId = textValue(data.operation_id);
  const checkpointId = textValue(data.checkpoint_id);
  if (!operationId && !checkpointId) return items;
  const pendingId = `compaction:${operationId}`;
  const id = type === "compaction_committed" && checkpointId ? `m_${checkpointId}` : pendingId;
  if (type === "compaction_unchanged") return items.filter(item => item.id !== pendingId);
  if (!["compaction_started", "compaction_committed", "compaction_failed"].includes(type)) return items;
  const status = type === "compaction_started" ? "running" : type === "compaction_failed" ? "failed" : "completed";
  const existing = items.find(item => item.id === id);
  // A replayed start must not undo a failed/settled marker for this operation.
  if (status === "running" && existing?.kind === "message"
    && existing.segments?.some(segment => segment.kind === "compaction" && segment.status !== "running")) return items;
  // A start delivered after its operation already settled (a replayed frame,
  // or a live frame that raced the history reload carrying the checkpoint)
  // must not append a second, permanently-running divider below the settled
  // one. Fold it into a trailing settled standalone marker: the durable
  // identity keeps its position, the pending id becomes an alias of it.
  // Standalone compactions are serialized by the agent (compaction_in_progress
  // fences the next one), so a settled divider that is still the LAST item
  // can only be this operation's — the durable copy never carries the
  // operation id, but no message could follow it before this start. Anything
  // after the divider (a prompt, a reply) means this start is a genuinely
  // new compaction and gets its own placeholder.
  if (status === "running" && !existing) {
    const last = items[items.length - 1];
    // A durable divider's segment carries no status (history rows omit it);
    // anything but an explicit "running" segment is settled.
    if (last?.kind === "message" && isCompactionDividerRow(last)
      && last.segments?.[0]?.kind === "compaction" && last.segments[0].status !== "running") {
      const segment = last.segments[0];
      return items.map((entry, index) => index === items.length - 1
        ? { ...last, id: pendingId, segments: [{ ...segment, status: segment.status ?? "completed" }] }
        : entry);
    }
  }
  const item: TimelineItem = {
    id, kind: "message", role: "assistant", text: "", streaming: false,
    segments: [{
      id: checkpointId ? `seg_${checkpointId}_compaction` : operationId,
      kind: "compaction", status,
      ...(checkpointId ? { checkpointId } : {}),
      ...(typeof data.tokens_before === "number" ? { tokensBefore: data.tokens_before } : {}),
      ...(typeof data.tokens_after === "number" ? { tokensAfter: data.tokens_after } : {}),
      ...(typeof data.trigger === "string" ? { trigger: data.trigger } : {}),
      ...(typeof data.error === "string" ? { error: data.error } : {}),
    }],
  };
  if (existing) return items.filter(entry => entry.id !== pendingId || pendingId === id)
    .map(entry => entry.id === id ? item : entry);
  const pendingIndex = items.findIndex(entry => entry.id === pendingId);
  return pendingIndex < 0 ? [...items, item] : items.map((entry, index) => index === pendingIndex ? item : entry);
}

/** Fold one run event through the run's shared projector and rebuild the
 * assistant bubble from the projection snapshot. */
function applyLiveEvent(
  state: TimelineState,
  runId: string | undefined,
  event: StreamEvent,
  data: Record<string, unknown>,
  deferSnapshot = false,
): { items: TimelineItem[]; streaming: boolean; liveRuns: Map<string, LiveRunState> } {
  const liveRuns = state.liveRuns ?? new Map<string, LiveRunState>();
  const compactionEvent = event.type.startsWith("compaction_");
  const runKey = runId ?? "__norun__";
  let acc = liveRuns.get(runKey);
  if (!acc) {
    acc = {
      projector: createRunProjector({ preferEndTokens: true }),
      assistantId: `assistant:${runKey}`,
      startedAt: 0,
      streaming: false,
      failed: false,
    };
    liveRuns.set(runKey, acc);
  }
  if (event.type === "agent_start") {
    const eventStartedAt = runStartedAtMs(data);
    if (eventStartedAt) acc.startedAt = eventStartedAt;
    else if (!acc.startedAt) acc.startedAt = Date.now();
  }
  // Any run event other than agent_end means the run is still active — except a
  // compaction frame, which says nothing about whether a reply is in flight.
  if (event.type !== "agent_end" && !compactionEvent) acc.streaming = true;

  // Feed through the shared projector (agent_start is a no-op for it).
  let projection: ReturnType<RunProjector["snapshot"]> | undefined;
  if (deferSnapshot) acc.projector.append(toRunEvent(runKey, event));
  else projection = acc.projector.ingest([toRunEvent(runKey, event)]);

  let durationMs = acc.durationMs;
  if (event.type === "agent_end") {
    acc.streaming = false;
    const terminalState = textValue(data.state);
    acc.failed =
      terminalState === "error" ||
      terminalState === "failed" ||
      terminalState === "incomplete" ||
      data.reason === "incomplete" ||
      typeof data.error === "string";
    // Some bridges carry the raw error on the terminal event itself — keep it
    // so the bubble can render the friendly failure text.
    if (typeof data.error === "string" && data.error.trim() && !acc.error) {
      acc.error = data.error;
    }
    durationMs = runDurationMs(data) ?? (acc.startedAt ? Date.now() - acc.startedAt : undefined);
    acc.durationMs = durationMs;
  }
  let items = state.items;
  if (projection) {
    const assistantItem = buildLiveAssistantItem(acc, runId, projection, durationMs);
    items = upsertLiveAssistantItem(items, acc.assistantId, assistantItem);
  }
  return { items, streaming: compactionEvent ? state.streaming : acc.streaming, liveRuns };
}

function toRunEvent(
  runId: string,
  event: StreamEvent,
): {
  id: string;
  runId: string;
  eventType: string;
  payload: string | null;
  sequence: number;
  createdAt: number;
} {
  return copyEventPayload(event, {
    id: `${runId}:${event.idx ?? 0}`,
    runId,
    eventType: event.type,
    payload: event.data,
    sequence: event.idx ?? 0,
    createdAt: 0,
  });
}

function buildLiveAssistantItem(
  acc: LiveRunState,
  runId: string | undefined,
  projection: {
    content: string;
    segments: MessageSegment[];
    activityItems: AgentActivityItem[];
    outputTokens: number;
    reasoningTokens?: number;
    stopped: boolean;
    truncated: boolean;
  },
  durationMs: number | undefined,
): TimelineItem | null {
  const segments = projection.segments.map(segmentToTimeline);
  // Copyable/render text: the ordered text blocks (desktop parity) — the
  // flattened content field is only a fallback for segment-less projections.
  const text =
    segments.length > 0
      ? segments
          .filter(segment => segment.kind === "text")
          .map(segment => (segment.kind === "text" ? segment.text : ""))
          .join("\n\n")
      : projection.content;
  let item: Extract<TimelineItem, { kind: "message" }> = {
    id: acc.assistantId,
    kind: "message",
    role: "assistant",
    text,
    ...(runId ? { runId } : {}),
    // Explicit streaming flag: true while live, false once the run settles
    // (agent_end) — the footer swaps the generating indicator for the copy
    // button exactly at that boundary.
    streaming: acc.streaming,
    ...(acc.streaming && acc.startedAt > 0 ? { startedAt: acc.startedAt } : {}),
    ...(segments.length > 0 ? { segments } : {}),
    ...(durationMs != null ? { durationMs } : {}),
    ...(projection.outputTokens > 0 ? { outputTokens: projection.outputTokens } : {}),
    ...(projection.reasoningTokens !== undefined ? { reasoningTokens: projection.reasoningTokens } : {}),
    ...(projection.stopped ? { stopped: true } : {}),
    ...(projection.truncated ? { truncated: true } : {}),
  };
  if (acc.failed) item.failed = true;
  if (acc.error) item.error = acc.error;
  if (acc.durableBase) {
    // The projector only covers the bounded first-paint tail; merge its latest
    // snapshot with the immutable durable head every time so the tail extends
    // the one reply row without losing the folded head or its metadata.
    item = { ...mergeAssistantItems(acc.durableBase, item), streaming: acc.streaming };
  }
  return isBlankReply(item) ? null : item;
}

/**
 * Whether a reply would draw nothing but its own footer.
 *
 * The live bubble is materialized from the run's projector on every event, so
 * an accumulator exists for any run an envelope named — including runs that
 * never wrote a word of their own (a run that settled the moment it started, a
 * session-scoped frame folded into a run bucket of its own). While the run is
 * live that empty bubble is the footer's generating indicator, which is worth
 * drawing. Once it settles there is nothing left: no prose, no rows, no clock,
 * no token count and no verdict, so the card is one line of the footer's own
 * fallback label ("Completed"). Measured on a phone (2026-11-13): such a row
 * sat between a prompt and the reply that was still being written below it, and
 * read as "the reply already finished" in the middle of the answer.
 *
 * A verdict is content even without words — a failed, stopped or truncated run
 * says so in its bubble — so only a reply with no outcome at all is blank.
 */
function isBlankReply(item: TimelineItem): boolean {
  return item.kind === "message"
    && item.role === "assistant"
    && !item.streaming
    && item.text.trim().length === 0
    && (item.segments ?? []).length === 0
    && item.durationMs == null
    && (item.outputTokens ?? 0) === 0
    && !item.failed
    && !item.stopped
    && !item.truncated;
}

/**
 * Settle the replies a newer run has superseded.
 *
 * The Agent runs one turn per session, so the moment a run writes an event no
 * *other* run can still be in flight. The live lane is at-most-once per event,
 * though, and `agent_end` is one more frame it can drop: a reply whose terminal
 * never reached this client kept its generating flag — and its clock — until
 * some later reconcile happened to settle the whole lane, and once the next
 * prompt's run began the transcript drew two generating dots, one of them
 * counting past three hours (measured on a phone, 2026-10-26).
 *
 * The sync engine's `settledTimeline` applies the same rule to a lane with
 * nothing in flight; this is it for the rows a *live* run leaves behind.
 *
 * The label is the desktop's for a stream that ended without a terminal: the
 * run is over and this client cannot say why, so it must not read as a finished
 * answer either. A reply that already carries an error keeps its own.
 *
 * Only a reply stamped with a *different* run id is settled. Two runs cannot
 * interleave; a row with no identity at all (an event envelope that never named
 * its run) is not evidence of one, and a compaction frame's run id belongs to
 * the run around it rather than to a write of its own — see the caller.
 */
function settleSuperseded(items: TimelineItem[], runId: string | undefined): TimelineItem[] {
  let settled = false;
  const next = items.map((item): TimelineItem => {
    if (item.kind !== "message" || item.role !== "assistant") return item;
    if (!item.streaming || !item.runId || item.runId === runId) return item;
    settled = true;
    const reply: Extract<TimelineItem, { kind: "message" }> = {
      ...item,
      streaming: false,
      failed: true,
      error: item.error ?? RESPONSE_UNCONFIRMED,
    };
    // The live clock belongs to the flag that just went off; a settled row shows
    // the run's own duration, and this run has none.
    delete reply.startedAt;
    return reply;
  });
  return settled ? next : items;
}

/**
 * Settle a run as failed from its terminal `error` event and pin the raw error
 * onto the assistant bubble (which renders the friendly failure text, desktop
 * parity). Mirrors {@link applyLiveEvent}'s accumulator handling so an error
 * before any other run event still produces the bubble.
 */
function applyRunError(
  state: TimelineState,
  liveRuns: Map<string, LiveRunState> | undefined,
  runId: string,
  raw: string,
): { items: TimelineItem[]; streaming: boolean; liveRuns: Map<string, LiveRunState> } {
  const runs = liveRuns ?? new Map<string, LiveRunState>();
  const runKey = runId;
  let acc = runs.get(runKey);
  if (!acc) {
    acc = {
      projector: createRunProjector({ preferEndTokens: true }),
      assistantId: `assistant:${runKey}`,
      startedAt: 0,
      streaming: false,
      failed: false,
    };
    runs.set(runKey, acc);
  }
  acc.error = raw;
  acc.failed = true;
  acc.streaming = false;
  if (acc.durationMs == null && acc.startedAt > 0) acc.durationMs = Date.now() - acc.startedAt;
  // A failed run always carries its verdict, so the builder never calls this
  // one blank; the null check is its contract, not this path's expectation.
  const assistantItem = buildLiveAssistantItem(
    acc,
    runId,
    acc.projector.ingest([]),
    acc.durationMs,
  );
  const items = assistantItem
    ? upsertItem(state.items, acc.assistantId, () => assistantItem, () => assistantItem)
    : state.items;
  return { items, streaming: acc.streaming, liveRuns: runs };
}

/** Map a shared MessageSegment onto the mobile bubble's inline segment union.
 * The shared segment's stable `id` is kept for React keys. */
function segmentToTimeline(segment: MessageSegment): TimelineSegment {
  switch (segment.kind) {
    case "text":
      return { id: segment.id, kind: "text", text: segment.text };
    case "thinking":
      return { id: segment.id, kind: "thinking", text: segment.text };
    case "activity": {
      const activity = segment.item;
      return {
        id: segment.id,
        kind: "tool",
        tool: {
          name: activity.kind,
          complete: activity.status !== "running",
          status: activity.status,
          shellResult: activity.shellResult,
          ...(activity.detail ? { detail: activity.detail } : {}),
          ...(activity.count != null && activity.count > 1 ? { count: activity.count } : {}),
          ...(activity.children?.length
            ? { children: activity.children.map(activityToToolRow) }
            : {}),
          ...(activity.toolCallId ? { toolCallId: activity.toolCallId } : {}),
          ...(activity.runId ? { runId: activity.runId } : {}),
        },
      };
    }
    case "compaction":
      return {
        id: segment.id,
        kind: "compaction",
        ...(segment.checkpointId ? { checkpointId: segment.checkpointId } : {}),
        ...(segment.tokensBefore ? { tokensBefore: segment.tokensBefore } : {}),
        ...(segment.tokensAfter ? { tokensAfter: segment.tokensAfter } : {}),
        ...(segment.trigger ? { trigger: segment.trigger } : {}),
        ...(segment.status ? { status: segment.status } : {}),
        ...(segment.error ? { error: segment.error } : {}),
      };
  }
}

function activityToToolRow(activity: AgentActivityItem): TimelineToolRow {
  return {
    name: activity.kind,
    complete: activity.status !== "running",
    status: activity.status,
    shellResult: activity.shellResult,
    ...(activity.detail ? { detail: activity.detail } : {}),
    ...(activity.toolCallId ? { toolCallId: activity.toolCallId } : {}),
    ...(activity.runId ? { runId: activity.runId } : {}),
  };
}

function toHistoryAttachment(attachment: {
  path: string;
  name: string;
  kind?: HistoryAttachment["kind"];
}): HistoryAttachment {
  return { path: attachment.path, name: attachment.name, kind: attachment.kind ?? undefined };
}

export function appendUserMessage(
  state: TimelineState,
  text: string,
  attachments?: HistoryAttachment[],
): TimelineState {
  return {
    ...state,
    items: [
      ...state.items,
      {
        id: `local:${Date.now()}:${state.items.length}`,
        kind: "message",
        role: "user",
        text,
        // A bubble this client just drew is its send time; the durable entry
        // that replaces it carries the journal's own.
        createdAt: new Date().toISOString(),
        ...(attachments?.length ? { attachments } : {}),
      },
    ],
  };
}

/**
 * Commit a prompt only after the desktop acknowledged it. The live
 * `user_message` mirror can race ahead of the acknowledgement, so enrich that
 * run-scoped bubble instead of appending a duplicate. Until this function is
 * called, the composer remains the sole owner of the unsent text/attachments.
 */
export function commitAcknowledgedUserMessage(
  state: TimelineState,
  input: {
    id: string;
    runId: string;
    text: string;
    attachments?: HistoryAttachment[];
  },
): TimelineState {
  const existingIndex = state.items.findIndex(
    item =>
      item.kind === "message" &&
      item.role === "user" &&
      (item.id === input.id ||
        (item.runId === input.runId && item.text.trim() === input.text.trim())),
  );
  if (existingIndex >= 0) {
    const existing = state.items[existingIndex];
    if (!existing || existing.kind !== "message") return state;
    const items = [...state.items];
    items[existingIndex] = {
      ...existing,
      runId: input.runId,
      // The ack is the first moment this client knows the desktop owns the
      // prompt. A time already on the row is the prompt's own (a live mirror,
      // or a durable entry this update enriched) and stays; only a row with
      // none is stamped here, so its bubble can still say when it was sent.
      ...(existing.createdAt ? {} : { createdAt: new Date().toISOString() }),
      ...(input.attachments?.length ? { attachments: input.attachments } : {}),
    };
    return { ...state, items };
  }
  return {
    ...state,
    items: [
      ...state.items,
      {
        id: input.id,
        kind: "message",
        role: "user",
        text: input.text,
        runId: input.runId,
        createdAt: new Date().toISOString(),
        ...(input.attachments?.length ? { attachments: input.attachments } : {}),
      },
    ],
  };
}

export function markApprovalDecision(
  state: TimelineState,
  approvalId: string,
  decision: "approved" | "rejected" | "cancelled",
): TimelineState {
  return {
    ...state,
    items: state.items.map(item =>
      item.kind === "approval" && item.payload.approval_request_id === approvalId
        ? { ...item, decision }
        : item,
    ),
  };
}

/**
 * Surface the `_truncated` wire marker (a replay event whose data exceeded the
 * relay payload cap) as a muted notice in the timeline — the friendly
 * `chat.truncated` text the desktop sends, not the raw JSON blob. Idempotent:
 * one notice per run.
 */
export function upsertTruncationNotice(
  items: TimelineItem[],
  runId: string | undefined,
): TimelineItem[] {
  const id = `notice:truncated:${runId ?? "none"}`;
  const marker = (item: TimelineItem): item is Extract<TimelineItem, { kind: "notice" }> =>
    item.kind === "notice" && item.text === "truncated";
  if (items.some(marker)) return items;
  return [
    ...items,
    {
      id,
      kind: "notice",
      tone: "warning",
      text: "truncated",
      runId,
    },
  ];
}
