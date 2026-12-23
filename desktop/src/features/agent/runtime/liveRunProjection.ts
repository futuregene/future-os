import type { AgentMessage, AssistantRunProjection, MessageSegment, PreviewSyncStall, RunProjector } from "@future-os/thread-projection";
import type { Dispatch, SetStateAction } from "react";
import { collapseReplyDuplicates, compactionCheckpoints, createRunProjector } from "@future-os/thread-projection";
import { listRunEventsSince } from "../../../integrations/storage/threadStore";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { isCompactionDivider, isSupersededCompactionDivider } from "../messages/compactionMarkers";

// ── Incremental live-preview projection ──────────────────────────────────
// Runtime-update projection used to fetch the run's ENTIRE event log every
// tick and re-project it from scratch (O(n) per tick → O(n²) over a run, with
// every payload re-parsed and re-serialized across IPC). Instead, each run
// keeps a stateful projector here; every tick fetches only the events with
// `sequence > lastSequence` and ingests just those.
interface LiveProjectionEntry {
  projector: RunProjector;
  /** Null only between projector creation and the first ingest (same tick). */
  projection: AssistantRunProjection | null;
}

/** Max cached runs before evicting the least-recently-used projector. */
const LIVE_PROJECTION_CACHE_MAX = 8;

const liveProjectionCache = new Map<string, LiveProjectionEntry>();

/**
 * Runs already re-projected from their whole log once, and runs whose rebuild
 * itself failed. Both outcomes stop automatic repairs: a bad durable payload
 * does not improve when every preview tick rereads it. An explicit reset clears
 * the outcome because the state that justified it is gone.
 */
type RepairOutcome = "repaired" | "failed";
const repairOutcomes = new Map<string, RepairOutcome>();
const REPAIR_OUTCOMES_MAX = 64;

/**
 * Why a run's preview was abandoned for good (`repairOutcomes === "failed"`).
 * Kept beside that verdict so the reply still on screen can say what stopped it
 * updating instead of going quiet.
 */
const previewGiveUpReasons = new Map<string, string>();

/** How long a never-seen run's unknown verdict suppresses another read. */
const UNKNOWN_RUN_RETRY_MS = 1_000;

/**
 * Runs the agent answered "not known" for, keyed to the time of that answer.
 * A freshly created run can be queued behind the active one and stay unknown
 * until it starts; the verdict expires so a later tick or reload can pick it
 * up. Bounded like the repair ledger.
 */
const unknownRunVerdicts = new Map<string, number>();

function suppressUnknownRun(runId: string): boolean {
  const at = unknownRunVerdicts.get(runId);
  const now = Date.now();
  if (at !== undefined && now - at < UNKNOWN_RUN_RETRY_MS)
    return true;
  unknownRunVerdicts.delete(runId);
  unknownRunVerdicts.set(runId, now);
  while (unknownRunVerdicts.size > REPAIR_OUTCOMES_MAX) {
    const oldest = unknownRunVerdicts.keys().next().value;
    /* v8 ignore next 2 -- size > MAX (>= 1) guarantees a first key exists */
    if (oldest === undefined)
      break;
    unknownRunVerdicts.delete(oldest);
  }
  return false;
}

function markRepairOutcome(runId: string, outcome: RepairOutcome) {
  repairOutcomes.delete(runId);
  repairOutcomes.set(runId, outcome);
  while (repairOutcomes.size > REPAIR_OUTCOMES_MAX) {
    const oldest = repairOutcomes.keys().next().value;
    /* v8 ignore next 2 -- size > MAX (>= 1) guarantees a first key exists */
    if (oldest === undefined)
      break;
    repairOutcomes.delete(oldest);
    previewGiveUpReasons.delete(oldest);
  }
}

/**
 * How long a run's live preview may keep failing before the reply says so.
 *
 * The live tick is push-driven and coalesced to one projection per
 * `LIVE_TICK_INTERVAL_MS` (100 ms, see `liveStreamTick`), so the streak is
 * measured over many attempts rather than one: 5 s is ~50 consecutive failed
 * ticks. A single racy read — a thread switch mid-flight, a reattach whose
 * first read lands while the storage job holds the database — is one tick and
 * the next one recovers well inside that window, so it stays silent. Measured
 * 2026-11-03, the failure this note exists for was a journal that refused every
 * read for *minutes* while the run kept streaming: far past 5 s, and the reader
 * was left looking at a reply frozen mid-word with nothing to explain it.
 */
export const PREVIEW_STALL_AFTER_MS = 5_000;

interface PreviewFailureStreak {
  /** Epoch ms of the first failure after the last success. */
  since: number;
  attempts: number;
  reason: string;
}

/**
 * Consecutive preview failures per run. A success deletes the entry, so `since`
 * is always "the last time this run's events were read successfully".
 */
const previewFailureStreaks = new Map<string, PreviewFailureStreak>();
const PREVIEW_FAILURE_STREAKS_MAX = 64;

/**
 * Where in the preview a failure happened. It rides on the error so the caller
 * that decides to show the note does not have to guess.
 */
type PreviewStage = "read" | "projection";

/** Carries the stage separately so the note's raw line stays the cause itself. */
class PreviewStageError extends Error {
  constructor(readonly stage: PreviewStage, readonly cause: unknown) {
    super(cause instanceof Error ? cause.message : String(cause));
    this.name = "PreviewStageError";
  }
}

function stageFailure(stage: PreviewStage, error: unknown): PreviewStageError {
  return error instanceof PreviewStageError ? error : new PreviewStageError(stage, error);
}

/**
 * Whether a failed read says the Agent has no such run, rather than that it
 * could not answer just now.
 *
 * The Agent answers `run ... is not known by this session` (and the older `is
 * not the active run` refusal) for a run id it never executed or has already
 * retired. Neither improves by asking again, and a queued prompt that the turn
 * boundary folded into the run ahead leaves exactly such an id behind — so the
 * preview has to tell "no such run" apart from "ask me in a moment", or it
 * keeps retrying a question with one fixed answer.
 */
function isUnknownRunError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error ?? "");
  return /is not known by this session|is not the active run|unknown run/i.test(message);
}

/** Record a successful preview read: the streak (and any note) is over. */
function recordPreviewSuccess(runId: string) {
  previewFailureStreaks.delete(runId);
}

/**
 * Record a failed preview attempt and answer with the note to show, or null
 * while the streak is still short enough to be a blip.
 */
function recordPreviewFailure(runId: string, stage: PreviewStage, reason: string): PreviewSyncStall | null {
  const now = Date.now();
  const streak = previewFailureStreaks.get(runId);
  const current: PreviewFailureStreak = {
    since: streak?.since ?? now,
    attempts: (streak?.attempts ?? 0) + 1,
    reason,
  };
  // LRU touch; bound the ledger so a long session does not accumulate runs.
  previewFailureStreaks.delete(runId);
  previewFailureStreaks.set(runId, current);
  while (previewFailureStreaks.size > PREVIEW_FAILURE_STREAKS_MAX) {
    const oldest = previewFailureStreaks.keys().next().value;
    /* v8 ignore next 2 -- size > MAX (>= 1) guarantees a first key exists */
    if (oldest === undefined)
      break;
    previewFailureStreaks.delete(oldest);
  }
  if (now - current.since < PREVIEW_STALL_AFTER_MS)
    return null;
  return { stage, reason: current.reason, attempts: current.attempts, since: current.since };
}

/**
 * Set — or clear — the sync note on the reply that carries this run. Touches
 * only the streaming assistant row for that run: a settled reply is never given
 * the note, and an unchanged note is left alone so a continuing streak does not
 * re-render the reply on every failed tick.
 */
function withPreviewStall(
  messages: AgentMessage[],
  runId: string,
  stall: PreviewSyncStall | null,
): AgentMessage[] {
  let changed = false;
  const next = messages.map((message): AgentMessage => {
    if (message.role !== "assistant" || message.runId !== runId || message.status !== "streaming")
      return message;
    const current = message.previewStalled ?? null;
    const unchanged = stall === null
      ? current === null
      : current?.reason === stall.reason && current.attempts === stall.attempts;
    if (unchanged)
      return message;
    changed = true;
    return { ...message, previewStalled: stall ?? undefined };
  });
  // Returning the original array when nothing moved keeps a continuing streak
  // from re-rendering the reply on every failed tick.
  return changed ? next : messages;
}

/**
 * Read a run's events for the live preview, naming the stage when the read is
 * what failed. The read implementation itself is untouched.
 */
async function readRunEvents(runId: string, since: number) {
  try {
    return await listRunEventsSince(runId, since);
  }
  catch (error) {
    throw stageFailure("read", error);
  }
}

const FILE_TREE_INVALIDATING_EVENTS = new Set([
  "toolcall_start",
  "tool_start",
  "tool_end",
  "tool_result",
  // An interrupted tool may have written files without emitting tool_end.
  "agent_end",
  "error",
]);

/**
 * Drop an incremental projector after the backend replaces its local event
 * log with an Agent projection snapshot. The next push rebuilds from the new
 * complete log instead of appending compressed snapshot text to a stale prefix.
 */
export function resetRunProjection(runId: string) {
  liveProjectionCache.delete(runId);
  repairOutcomes.delete(runId);
  previewGiveUpReasons.delete(runId);
  previewFailureStreaks.delete(runId);
  unknownRunVerdicts.delete(runId);
}

/**
 * Whether a projected reply still claims a call is running that cannot be.
 *
 * A running row is honest while nothing has settled after it. The Agent executes
 * a step's calls strictly in order — `execute_tools_sequential` is the only mode,
 * because parallel tools need write-conflict semantics it does not have — so a
 * *settled* call after a running one is impossible unless the running row's
 * completion never reached this projector. Observed on a real run: a reply showed
 * a "running" row for minutes after that call ended, and it only healed when the
 * turn settled and was re-projected from the journal, too late to stop the lie
 * from being read.
 *
 * Reasoning or prose after a running row is *not* evidence: one assistant message
 * may announce a call and keep streaming its own text, and `compaction` dividers
 * say nothing about calls at all.
 */
export function hasStaleRunningTool(segments: readonly MessageSegment[]): boolean {
  let running = false;
  for (const segment of segments) {
    if (segment.kind !== "activity")
      continue;
    if (segment.item.status === "running") {
      running = true;
      continue;
    }
    if (running)
      return true;
  }
  return false;
}

/**
 * Fetch a run's unseen events and advance its cached projector, honoring the
 * `shouldApply` guard (a stale async result is dropped by returning null). Emits
 * `file-tree-refresh` when tool activity appears — the agent may have created or
 * modified files. Shared prologue of the two live-preview writers below.
 *
 * `attempt.rebuilt` marks the one recursive pass that starts from the run's
 * whole log: it stops the repairs below from chasing each other when the journal
 * itself is the reason the projection looks wrong.
 */
async function projectRunForLivePreview(
  runId: string,
  shouldApply: () => boolean,
  attempt: { rebuilt?: boolean } = {},
): Promise<AssistantRunProjection | null> {
  // A rebuild that itself rejected the durable log is terminal until an
  // explicit reset. Retrying it would read the whole broken log every tick.
  if (repairOutcomes.get(runId) === "failed")
    return null;
  const cached = liveProjectionCache.get(runId) ?? null;
  if (!cached && unknownRunVerdicts.has(runId) && suppressUnknownRun(runId))
    return null;
  const since = cached?.projector.lastSequence ?? -1;
  let events: Awaited<ReturnType<typeof readRunEvents>>;
  try {
    events = await readRunEvents(runId, since);
  }
  catch (error) {
    // The Agent does not know this run at all. That is not a preview that fell
    // behind — there is nothing behind — and every retry asks the same question
    // and gets the same answer, so a run the queue folded into the turn ahead
    // (or one already retired) used to keep re-reading forever and hang a "sync
    // paused" note on the reply. Stop reading it, and deliberately WITHOUT the
    // give-up reason: that reason is what raises the note, and the note would
    // claim this client is behind on a run that does not exist. An explicit
    // reset re-opens the run if it ever becomes real.
    if (isUnknownRunError(error)) {
      // A newly created run can be queued behind the one still executing; the
      // agent answers "not known/active" until it actually starts. That is a
      // race, not a retired run — permanently failing it kept the run's live
      // preview empty for its whole life. Only a run whose events were already
      // read is declared gone; a never-seen run is re-asked after a cooldown.
      if (cached) {
        markRepairOutcome(runId, "failed");
      }
      else {
        unknownRunVerdicts.delete(runId);
        suppressUnknownRun(runId);
      }
      return null;
    }
    throw error;
  }
  if (!shouldApply())
    return null;
  unknownRunVerdicts.delete(runId);

  // A reset (or LRU eviction) during the IPC read invalidates its cursor.
  // Never ingest that tail into a new empty projector: its prefix would be
  // permanently missing even though subsequent sequence numbers look valid.
  if (cached && liveProjectionCache.get(runId) !== cached)
    return projectRunForLivePreview(runId, shouldApply, attempt);

  // The Agent says this window does not continue from the cursor it was asked
  // for: whatever fell outside it is gone. Appending it would step the
  // projector's watermark over the hole and never look back — a tool call whose
  // completion sat in the hole then reads "running" for the rest of the turn.
  // Rebuild from the run's whole log instead, once per run.
  if (!attempt.rebuilt && since >= 0 && !repairOutcomes.has(runId)
    && events.some(event => event.truncated === true)) {
    markRepairOutcome(runId, "repaired");
    liveProjectionCache.delete(runId);
    return projectRunForLivePreview(runId, shouldApply, { rebuilt: true });
  }

  if (cached && events.length > 0 && events[0]!.sequence <= since) {
    // Sequence regressed under us — the agent realigned mid-stream (e.g. its
    // fallback restarted the event log for a new run). The incremental tail is
    // meaningless against the old projector: drop it and rebuild from the
    // full log once.
    liveProjectionCache.delete(runId);
    events = await readRunEvents(runId, -1);
    if (!shouldApply())
      return null;
  }

  let entry = liveProjectionCache.get(runId);
  if (!entry) {
    entry = { projector: createRunProjector(), projection: null };
  }
  // LRU touch; bound the cache so long sessions don't accumulate projectors.
  liveProjectionCache.delete(runId);
  liveProjectionCache.set(runId, entry);
  while (liveProjectionCache.size > LIVE_PROJECTION_CACHE_MAX) {
    const oldest = liveProjectionCache.keys().next().value;
    /* v8 ignore next 2 -- size > MAX (>= 1) guarantees a first key exists */
    if (oldest === undefined)
      break;
    liveProjectionCache.delete(oldest);
  }

  const previousSequence = entry.projector.lastSequence;
  const unseen = events.filter(event => event.sequence > previousSequence);
  if (unseen.length > 0 || !entry.projection) {
    try {
      entry.projection = entry.projector.ingest(unseen);
    }
    catch (error) {
      // A payload that cannot be applied — a content range whose prefix this
      // projector never saw — costs the rest of the batch and leaves the
      // watermark behind where the failure happened. Only a rebuild knows what
      // the reply actually did, so take it once rather than re-reading the same
      // window forever.
      liveProjectionCache.delete(runId);
      if (attempt.rebuilt || repairOutcomes.has(runId)) {
        markRepairOutcome(runId, "failed");
        const failure = stageFailure("projection", error);
        previewGiveUpReasons.set(runId, failure.message);
        throw failure;
      }
      markRepairOutcome(runId, "repaired");
      return projectRunForLivePreview(runId, shouldApply, { rebuilt: true });
    }
    // A call the reply has already written past cannot still be running: see
    // `hasStaleRunningTool`. Its completion never reached this projector, so the
    // row would read "running" until the turn settles — repair it now.
    if (!attempt.rebuilt && !repairOutcomes.has(runId)
      && hasStaleRunningTool(entry.projection.segments)) {
      markRepairOutcome(runId, "repaired");
      liveProjectionCache.delete(runId);
      return projectRunForLivePreview(runId, shouldApply, { rebuilt: true });
    }
  }
  // Historical tool activity stays in every snapshot. Text/thinking/argument
  // deltas are not filesystem changes: invalidating on that history rescanned
  // every expanded directory every 2s for the remainder of a long reply.
  if (entry.projection.activityItems.length > 0
    && unseen.some(event => FILE_TREE_INVALIDATING_EVENTS.has(event.eventType))) {
    emitFutureEvent("file-tree-refresh", undefined);
  }
  return entry.projection;
}

/**
 * Reconcile the live streaming bubble against the current message list before
 * upserting. Returns the base array to upsert into, or null to add nothing.
 *
 * The agent's save_callback persists each completed LLM call mid-run, so a
 * reload during streaming surfaces a persisted assistant entry for THIS
 * in-flight exchange (no runId of its own — applyRunMetadata leaves in-flight
 * exchanges unstamped). Left in place, it renders alongside the live bubble as a
 * duplicate of the same reply. Detect it — the entry sits after the last user
 * message — and drop it, so the exchange renders once.
 */
export function streamingBubbleBase(
  incoming: AgentMessage[],
  runId: string,
  bubbleId: string,
  content: string,
  liveCheckpoints: ReadonlySet<string> = new Set(),
): AgentMessage[] | null {
  // Every writer starts from an array where this turn's reply is drawn once.
  // A reload during the run appends a snapshot of the answer beside the live
  // bubble, and each further reload appended another — measured as one answer on
  // screen three times ("49s · 2,557 tokens", then the same text under
  // "✓ 13 · 思考 11 次", then a third), while the journal held it once. Collapsing
  // here also gives the guards below a single message to reason about.
  const current = collapseReplyDuplicates(incoming);
  // A persisted assistant message already carries this run — the run settled
  // and the thread was reloaded; don't resurrect a synthetic bubble. A
  // compaction divider is a marker, not the reply, even if an older build
  // mis-stamped it with the active run id.
  if (current.some(message => message.role === "assistant"
    && message.runId === runId
    && message.id !== bubbleId
    && !isCompactionDivider(message))) {
    return null;
  }

  const lastUserIdx = lastIndexOfRole(current, "user");
  // The reply snapshot of this in-flight exchange — the trailing non-divider
  // assistant after the last user message. A compaction divider appended at the
  // end must not hide the snapshot sitting in front of it, or the snapshot
  // would stay next to the live bubble as a duplicate answer.
  const trailingIdx = trailingReplyIndex(current, lastUserIdx);
  if (trailingIdx >= 0) {
    const reply = current[trailingIdx]!;
    // The bubble itself is already the reply; leave the list unchanged.
    if (reply.runId === runId)
      return current;
    const base = current.filter(message => message.id !== reply.id || isCompactionDivider(message));
    // Standalone dividers whose checkpoint the live bubble renders are the
    // durable copy of a divider the bubble already draws.
    return base.filter(message => !isSupersededCompactionDivider(message, liveCheckpoints));
  }

  const lastAssistantIdx = lastIndexOfRole(current, "assistant");
  const lastAssistant = lastAssistantIdx >= 0 ? current[lastAssistantIdx] : undefined;
  if (lastAssistant) {
    if (isCompactionDivider(lastAssistant)) {
      return isSupersededCompactionDivider(lastAssistant, liveCheckpoints)
        ? current.filter(message => message.id !== lastAssistant.id)
        : current;
    }
    if (lastAssistant.runId !== runId) {
      const persisted = lastAssistant.content.trim();
      // Prefix suppression is a legacy-only heuristic (5.4E): for canonical data
      // every settled exchange carries a runId, so the runId guard above already
      // handles a settled-run reload racing this tick. Applying the prefix test to
      // runId-bearing exchanges mis-kills repeated questions whose prior answer shares
      // a head with the live text ("continue" / "yes" / deterministic output), so
      // only fall back to it for legacy entries that carry no runId at all.
      if (
        !lastAssistant.runId
        && persisted
        && content
        && persisted.includes(content.slice(0, 80))
      ) {
        return null;
      }
    }
  }
  return current;
}

/**
 * Index of the trailing assistant reply in the current exchange (after the last
 * user message), skipping compaction dividers. A standalone divider row is not
 * the reply; treating it as one makes the live bubble replace the divider and
 * leave the real reply snapshot behind.
 */
function trailingReplyIndex(messages: AgentMessage[], lastUserIdx: number): number {
  for (let index = messages.length - 1; index > lastUserIdx; index--) {
    const message = messages[index]!;
    if (message.role === "assistant" && !isCompactionDivider(message))
      return index;
  }
  return -1;
}

/** Index of the last message with the given role (reverse scan — no throwaway role array). */
function lastIndexOfRole(messages: AgentMessage[], role: AgentMessage["role"]): number {
  for (let index = messages.length - 1; index >= 0; index--) {
    if (messages[index]!.role === role)
      return index;
  }
  return -1;
}

/**
 * Fold a pre-built live preview into restored thread history using the same
 * reconciliation as the incremental upsert path. This matters when switching
 * back to an active thread: the session JSONL may already contain a mid-run
 * assistant snapshot for the current exchange, which the preview must replace
 * rather than render beside.
 */
export function mergeStreamingPreview(
  current: AgentMessage[],
  preview: AgentMessage,
): AgentMessage[] {
  if (!preview.runId)
    return current;
  const base = streamingBubbleBase(
    current,
    preview.runId,
    preview.id,
    preview.content.trim(),
    compactionCheckpoints([preview]),
  );
  if (!base)
    return current;
  return [...base.filter(message => message.id !== preview.id), preview];
}

/** Runs whose live preview already reported a fallback (one warning per run). */
const previewFallbackWarned = new Set<string>();

/**
 * Record a live-preview fallback once per run.
 *
 * The fallback below keeps an active run's reply on screen as running, so a
 * failed projection is no longer silent — but the events themselves are still
 * missing, and that has to be visible to whoever debugs "the reply never grew"
 * instead of vanishing into a bare `catch`.
 */
export function warnLivePreviewFallback(runId: string, reason: string, error?: unknown) {
  if (previewFallbackWarned.has(runId))
    return;
  previewFallbackWarned.add(runId);
  console.warn(`[agent] live preview unavailable for run ${runId} (${reason}); showing history with a running reply`, error ?? "");
}

/**
 * Give the in-flight exchange its running state back when the live projection
 * produced no bubble for a run that is still executing.
 *
 * The agent saves an assistant entry after every model call, so a reload during
 * a run surfaces a mid-run snapshot as ordinary history: a `complete` reply
 * whose work folds into one row, no generating dot, no elapsed time, and — the
 * part that actually hurts — no stop button, because the whole view believes
 * the conversation is idle while the run keeps billing. This marks that
 * exchange, or opens the bubble the run would have started with when no entry
 * has landed yet, so the view tells the truth until `upsertStreamingPreview`
 * takes the same row over (it looks the reply up by runId + streaming).
 */
export function ensureLiveReply(
  messages: AgentMessage[],
  runId: string,
  runStartedAt: number | null,
): AgentMessage[] {
  // A live bubble already owns this run's reply: never re-mark or duplicate it.
  if (messages.some(message => message.role === "assistant"
    && message.status === "streaming"
    && message.runId === runId
    && !isCompactionDivider(message))) {
    return messages;
  }
  const lastUserIdx = lastIndexOfRole(messages, "user");
  // Only the assistant AFTER the last user turn belongs to the in-flight
  // exchange; an earlier one is a settled reply this run did not write. A
  // standalone compaction divider at the end is not a reply either: marking it
  // streaming left the real reply `complete` (folded as settled mid-run).
  const lastAssistantIdx = trailingReplyIndex(messages, lastUserIdx);
  if (lastAssistantIdx >= 0) {
    const trailing = messages[lastAssistantIdx]!;
    // The trailing row can belong to ANOTHER run and still sit after the last
    // user turn — the prompt THIS run answers is not in the array yet, because a
    // reload taken the instant the run started can precede the agent publishing
    // the user entry. Settled or streaming, that row is not this run's reply:
    // re-stamping it moved the running elapsed time and token count onto the
    // previous answer and left this run with no row of its own, so the new
    // prompt was drawn below a reply it had not produced ("the timer jumped to
    // the message above").
    const owner = trailing.runId ?? trailing.inFlightRunId;
    if (owner && owner !== runId) {
      // A reply another run is still writing keeps growing where it is; a
      // settled one leaves room for the bubble this run opens with.
      return trailing.status === "streaming"
        ? messages
        : [...messages, openLiveReply(runId, runStartedAt)];
    }
    return messages.map((message, index): AgentMessage => (index === lastAssistantIdx
      // The snapshot's own content, segments and activity are kept — the reader
      // should not watch the work already on screen disappear — and only its
      // completion state is corrected.
      ? {
          ...message,
          status: "streaming",
          runId,
          runStartedAt: runStartedAt ?? message.runStartedAt,
          // A settle-time verdict cannot stand on a reply that is still being
          // written; the run's own outcome replaces it when the run ends.
          stopped: false,
          terminationNotice: undefined,
          terminationTitle: undefined,
          createdAt: runStartedAt != null ? new Date(runStartedAt).toISOString() : message.createdAt,
        }
      : message));
  }
  // Nothing in the transcript belongs to this run yet (entries are only saved
  // after a model call): show the bubble the run opened with.
  return [...messages, openLiveReply(runId, runStartedAt)];
}

/** The bubble a run opens with, before any entry of it has been published. */
function openLiveReply(runId: string, runStartedAt: number | null): AgentMessage {
  return {
    id: `stream_${runId}`,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: "",
    status: "streaming",
    createdAt: new Date(runStartedAt ?? Date.now()).toISOString(),
    activityItems: [],
    segments: [],
    thinkingActive: true,
    runStartedAt: runStartedAt ?? undefined,
    runId,
  };
}

/**
 * Render an in-flight run's live events as a streaming assistant bubble, keyed by
 * a stable `stream_<runId>` id. Unlike {@link updatePendingMessageFromRunEvents}
 * (which patches an existing optimistic bubble), this UPSERTS: it inserts the
 * bubble when missing and updates it in place otherwise, so it re-attaches to a
 * conversation the current view didn't start and survives store reloads that
 * replace the message array. Once a persisted assistant message for the run
 * exists (the run settled and was reloaded), it steps aside and adds nothing.
 */
export async function upsertStreamingPreview(
  runId: string,
  runStartedAt: number | null,
  setMessages: Dispatch<SetStateAction<AgentMessage[]>>,
  shouldApply: () => boolean = () => true,
) {
  try {
    const projection = await projectRunForLivePreview(runId, shouldApply);
    if (!projection) {
      // A preview that gave up on this run's durable log keeps refusing it, so
      // the reply cannot grow again until a reset. That is a sustained failure,
      // not a race: say so with the reason that ended the repairs.
      const gaveUp = shouldApply() ? previewGiveUpReasons.get(runId) : undefined;
      if (gaveUp !== undefined) {
        const stall = recordPreviewFailure(runId, "projection", gaveUp);
        if (stall) {
          setMessages(current => withPreviewStall(
            ensureLiveReply(current, runId, runStartedAt),
            runId,
            stall,
          ));
        }
      }
      return;
    }
    recordPreviewSuccess(runId);
    const content = projection.content.trim();

    setMessages((current) => {
      // Switching back restores the local send's optimistic bubble from the
      // warm cache. Take over that still-streaming row instead of treating its
      // different UI id as evidence that this run has already settled.
      const bubbleId = current.find(message => message.role === "assistant"
        && message.runId === runId && message.status === "streaming")?.id ?? `stream_${runId}`;
      const base = streamingBubbleBase(
        current,
        runId,
        bubbleId,
        content,
        compactionCheckpoints([{ segments: projection.segments }]),
      );
      if (!base) {
        // Suppression means a persisted message already carries this run: the
        // settled-reload case when the run has ended, but a frozen mid-run
        // snapshot when it has not. This path only runs while the run is active,
        // so hand the row its running state back instead of rendering it as a
        // finished reply that cannot be stopped.
        warnLivePreviewFallback(runId, "persisted reply carries the run");
        return ensureLiveReply(current, runId, runStartedAt);
      }

      const existingIndex = base.findIndex(message => message.id === bubbleId);

      if (existingIndex === -1) {
        return [...base, streamingBubble(projection, runId, runStartedAt)];
      }

      const updated: AgentMessage = {
        ...base[existingIndex]!,
        // An older live bubble may have been stamped when the view reattached.
        // Keep its header aligned with the run's elapsed-time anchor.
        createdAt: runStartedAt != null
          ? new Date(runStartedAt).toISOString()
          : base[existingIndex]!.createdAt,
        activityItems: projection.activityItems,
        segments: projection.segments,
        content: content || base[existingIndex]!.content,
        thinkingActive: projection.thinkingActive,
        reconnecting: projection.reconnecting,
        outputTokens: projection.outputTokens,
        reasoningTokens: projection.reasoningTokens,
        // A read that just succeeded ends the streak: the note goes away by
        // itself, which is the whole point of it.
        previewStalled: undefined,
      };
      // Replace in place — the old filter+append moved the bubble to the
      // array's end on every push (a DOM move when it wasn't last already).
      return base.map((message, index) => (index === existingIndex ? updated : message));
    });
  }
  catch (error) {
    // Live preview is best-effort: the final assistant message still lands when
    // the run settles and the thread reloads. Best-effort must not mean silent,
    // though — a run with no preview renders as a finished reply, so keep the
    // reply marked running and record why the projection was missing.
    warnLivePreviewFallback(runId, "projection threw", error);
    if (!shouldApply())
      return;
    const failure = stageFailure("projection", error);
    const stall = recordPreviewFailure(runId, failure.stage, failure.message);
    setMessages(current => withPreviewStall(
      ensureLiveReply(current, runId, runStartedAt),
      runId,
      stall,
    ));
  }
}

/**
 * Build a synthetic streaming bubble for an in-flight run WITHOUT touching
 * React state — the thread-load path folds it into the history array it
 * returns, so switching to an active conversation paints history + live
 * bubble in one render instead of history-then-bubble a frame apart (the
 * observer already holds both; the lag was purely two sequential
 * setMessages). Skips a projection with nothing renderable yet (no events
 * persisted) — the run is still in flight, so a later reattach tick adds
 * the bubble when content lands.
 */
export async function buildStreamingPreview(
  runId: string,
  runStartedAt: number | null = null,
): Promise<AgentMessage | null> {
  const projection = await projectRunForLivePreview(runId, () => true);
  /* v8 ignore next 2 -- shouldApply is always true here, so the projection
     only fails to materialize via a throw (which propagates) */
  if (!projection)
    return null;
  if (
    !projection.content.trim()
    && projection.activityItems.length === 0
    && projection.segments.length === 0
    && !projection.reconnecting
  ) {
    return null;
  }
  return streamingBubble(projection, runId, runStartedAt);
}

/** The synthetic live bubble for an in-flight run (shared by both writers). */
function streamingBubble(
  projection: AssistantRunProjection,
  runId: string,
  runStartedAt: number | null,
): AgentMessage {
  return {
    id: `stream_${runId}`,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: projection.content.trim(),
    status: "streaming",
    createdAt: new Date(runStartedAt ?? Date.now()).toISOString(),
    activityItems: projection.activityItems,
    segments: projection.segments,
    thinkingActive: projection.thinkingActive,
    reconnecting: projection.reconnecting,
    outputTokens: projection.outputTokens,
    reasoningTokens: projection.reasoningTokens,
    // Feed MessageMeta's live elapsed timer so a re-attached run keeps
    // ticking instead of dropping its duration stat on switch-back.
    runStartedAt: runStartedAt ?? undefined,
    runId,
  };
}

export async function updatePendingMessageFromRunEvents(
  runId: string,
  pendingId: string,
  setMessages: Dispatch<SetStateAction<AgentMessage[]>>,
  shouldApply: () => boolean = () => true,
) {
  try {
    const projection = await projectRunForLivePreview(runId, shouldApply);
    if (!projection) {
      // Same give-up verdict as the upsert path: the send's reply cannot grow
      // again until a reset, so the reader gets told instead of watching a
      // bubble that stopped mid-word.
      const gaveUp = shouldApply() ? previewGiveUpReasons.get(runId) : undefined;
      if (gaveUp !== undefined) {
        const stall = recordPreviewFailure(runId, "projection", gaveUp);
        if (stall)
          setMessages(current => withPreviewStall(current, runId, stall));
      }
      return;
    }
    recordPreviewSuccess(runId);

    setMessages((current) => {
      const existingIndex = current.findIndex(m => m.id === pendingId);
      if (existingIndex === -1)
        return current;
      // Retry-only events are renderable even before the first token. An empty
      // resumed/terminal projection must also clear a previously shown retry.
      if (!projection.content.trim() && projection.activityItems.length === 0
        && projection.segments.length === 0 && !projection.reconnecting
        && !current[existingIndex]!.reconnecting) {
        return withPreviewStall(current, runId, null);
      }
      const updated: AgentMessage = {
        ...current[existingIndex]!,
        activityItems: projection.activityItems,
        segments: projection.segments,
        content: projection.content.trim() ? projection.content : current[existingIndex]!.content,
        thinkingActive: projection.thinkingActive,
        reconnecting: projection.reconnecting,
        outputTokens: projection.outputTokens,
        reasoningTokens: projection.reasoningTokens,
        // The streak is over (see upsertStreamingPreview).
        previewStalled: undefined,
      };
      // Replace in place (see upsertStreamingPreview).
      return current.map((message, index) => (index === existingIndex ? updated : message));
    });
  }
  catch (error) {
    // Streaming preview is best-effort. The final assistant message still
    // lands when the command returns — but a reply that stopped updating says
    // why instead of freezing silently.
    if (!shouldApply())
      return;
    const failure = stageFailure("projection", error);
    const stall = recordPreviewFailure(runId, failure.stage, failure.message);
    setMessages(current => withPreviewStall(current, runId, stall));
  }
}
