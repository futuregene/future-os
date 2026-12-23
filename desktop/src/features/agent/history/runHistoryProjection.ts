import type { AgentMessage } from "@future-os/thread-projection";
import type { StoredRun, StoredRunEvent } from "../../../integrations/storage/threadStore";
import { buildAssistantRunProjection, isCancelledRunError, matchesSettledRun } from "@future-os/thread-projection";
import { listRunEventsBulk, storedTimeToIso } from "../../../integrations/storage/threadStore";
import { buildAgentFailureContent, buildAgentFailureTitle, userStoppedNotice } from "../agentMessageFormatters";
import { isCompactionDivider } from "../messages/compactionMarkers";
import { runDurationMs } from "../runtime/runProjectionUtils";

/**
 * Backfill run-derived status onto messages projected from agent session
 * entries. Agent JSONL only records message content, not a run's GUI-side
 * outcome (failed/cancelled/model) — that lives in the SQLite `runs` table. So a
 * reload from the agent path would otherwise show every exchange as "complete",
 * losing the Retry/Continue affordance, the "stopped" marker, and the model
 * badge.
 *
 * New Agent entries carry canonical run ids and bind exactly. The positional /
 * timestamp logic below is retained only as a compatibility reader for legacy
 * JSONL written before run identity was persisted.
 */
export function applyRunMetadata(messages: AgentMessage[], runs: StoredRun[]): AgentMessage[] {
  if (!runs.length)
    return messages;
  const runsById = new Map(runs.map(run => [run.id, run]));
  const patched = [...messages];
  const boundRunIds = new Set<string>();

  for (let index = 0; index < patched.length; index++) {
    const message = patched[index]!;
    if (message.role !== "assistant" || !message.runId)
      continue;
    const run = runsById.get(message.runId);
    if (!run)
      continue;
    if (!matchesSettledRun(run.status)) {
      // The agent's save_callback stamps run_id on EVERY persisted assistant
      // message, including the partial snapshots it saves mid-run. Binding one
      // of those — or even leaving the stamp in place — makes the live-bubble
      // guards (streamingBubbleBase's runId check) treat the run as settled,
      // so after ANY mid-run reload (thread switch, reattach, remote activity)
      // the streaming bubble is suppressed and the user sees a frozen
      // "complete" partial with no stop button. Strip the stamp so the entry
      // re-enters the legacy in-flight handling below (dropped when a bubble is
      // alive, rendered plainly otherwise). Self-heals on settle: the on-disk
      // entry still carries meta.run_id, so the next settled reload re-binds it
      // through the canonical path.
      // …but the identity is not dropped with it: `inFlightRunId` keeps the run
      // this reply belongs to, so a prompt arriving for that run is still placed
      // above it (see `upsertUserMessage`). Only the live-bubble guards read
      // `runId`, and they are the one thing this had to hide.
      patched[index] = { ...message, inFlightRunId: message.runId, runId: undefined };
      continue;
    }
    patched[index] = applyRunToMessage(message, run);
    boundRunIds.add(run.id);
  }

  // Indices of real assistant replies, oldest-first; reversed to newest-first to
  // zip against newest-first legacy runs. Canonically-bound exchanges never enter
  // this fallback.
  const turnIndices = patched
    .map((message, index) => (
      // Stripping an active run's stamp above does not make its known owner
      // legacy data — `inFlightRunId` says which run that reply is, so it stays
      // out of the positional fallback the same way a stamped one does. Never
      // lend that reply to an unrelated failed run.
      message.role === "assistant"
      && !messages[index]!.runId
      && !messages[index]!.inFlightRunId
      && !isCompactionDivider(message)
        ? index
        : -1
    ))
    .filter(index => index >= 0)
    .reverse();

  // Only assign settled runs to persistent assistant messages.  Matching an
  // active run to an old assistant reply (positional misalignment after an
  // abort) would steal the runId and block the streaming bubble from ever
  // appearing.
  const settledAll = runs.filter(run =>
    matchesSettledRun(run.status) && !boundRunIds.has(run.id));

  // Exclude orphan runs (no exchange inside their window — the run failed before
  // the agent saved any assistant entry). Pairing them positionally would stamp
  // the failure onto the previous exchange and misalign every older pairing.
  // Guard: only trust window matching when at least one run actually matches a
  // exchange — legacy sessions without entry timestamps would orphan every run and
  // wipe out all pairing, so fall back to the positional behavior there.
  const timestamps = collectTurnTimestamps(messages);
  const settled = settledAll.some(run => runMatchesAnyTurn(run, timestamps))
    ? settledAll.filter(run => !isOrphanRun(run, timestamps))
    : settledAll;

  // The agent's save_callback persists each completed LLM call MID-RUN, so an
  // active (still-streaming) run can already have a partial assistant entry on
  // disk — it projects as the newest exchange. When exchanges outnumber settled runs,
  // the excess newest exchanges belong to the in-flight runs: leave them
  // unstamped. Stamping the newest settled run onto such an exchange instead
  // misaligns every older pairing (the real owner loses its runId/model badge)
  // and — worse — defeats streamingBubbleBase's duplicate detection, so the
  // frozen partial renders next to the growing live bubble (the "ABC, ABC →
  // ABC, ABCDE" duplicate).
  const canonicalRunIds = new Set(messages.filter(message => message.role === "assistant").map(message => message.runId));
  const inFlight = runs.filter(run => !matchesSettledRun(run.status) && !canonicalRunIds.has(run.id)).length;
  const skipNewest = Math.min(Math.max(turnIndices.length - settled.length, 0), inFlight);
  const assignable = turnIndices.slice(skipNewest);

  for (let i = 0; i < assignable.length && i < settled.length; i++) {
    const index = assignable[i]!;
    const run = settled[i]!;
    patched[index] = applyRunToMessage(patched[index]!, run);
  }
  return patched;
}

/** Turn a journal diagnostic into desktop-localized failure presentation. */
export function applyJournalRunOutcomes(messages: AgentMessage[]): AgentMessage[] {
  return messages.map(message =>
    message.status === "failed" && message.runError && !message.terminationNotice
      ? {
          ...message,
          terminationTitle: buildAgentFailureTitle(message.runError),
          terminationNotice: buildAgentFailureContent(message.runError),
        }
      : message,
  );
}

function applyRunToMessage(message: AgentMessage, run: StoredRun): AgentMessage {
  // Two shapes mean the user stopped this run: rows written as `cancelled`
  // (every local stop, and every stop another client's Agent ending reports
  // since the fix), and older `failed` rows carrying the Agent's
  // `[RUN_CANCELLED] …` text — a client that saw another client's stop used to
  // settle it as a failure, which drew "模型服务异常 / 请稍后重试" over a reply
  // the reader had deliberately stopped. Both are a stop to the reader.
  const stopped = run.status === "cancelled"
    || (run.status === "failed" && isCancelledRunError(run.errorMessage));
  const failed = run.status === "failed" && !stopped;
  // Stopped replies keep the persisted run start, even when the agent saved a
  // partial assistant entry later in the run. Other reply-less exchanges retain
  // their existing end-time fallback; real replies keep their recorded time.
  const isEmpty = !message.content.trim() && !message.segments?.length;
  let replyTime: string | null = null;
  if (stopped)
    replyTime = runStartedIso(run);
  else if (isEmpty)
    replyTime = runEndedIso(run);
  const terminationNotice = stopped
    ? userStoppedNotice()
    : failed
      ? buildAgentFailureContent(run.errorMessage ?? "")
      : undefined;
  const terminationTitle = failed
    ? buildAgentFailureTitle(run.errorMessage ?? "")
    : undefined;
  return {
    ...message,
    runId: run.id,
    // The reply now has its settled stamp back; the withheld one is stale.
    inFlightRunId: undefined,
    modelId: run.modelId ?? message.modelId,
    stopped,
    terminationNotice,
    terminationTitle,
    runError: run.errorMessage ?? message.runError,
    // Every caller reaches this with a settled run, so the reply cannot still be
    // live: a bubble the view kept drawing past its run's end must lose
    // `streaming`, or its footer keeps a ticking timer and a generating dot with
    // no run behind them. A failure the journal already reported survives.
    status: failed || message.status === "failed" ? "failed" : "complete",
    durationMs: message.durationMs ?? runDurationMs(run),
    createdAt: replyTime ?? message.createdAt,
  };
}

/**
 * Settle the live reply(s) of a run the backend has already finished.
 *
 * A live bubble can outlive its run. The view draws one while it is attached to
 * the run, and only a reload that carries the persisted reply takes it down —
 * reconciliation deliberately keeps a streaming row the page does not contain.
 * A conversation opened in its run's last seconds lands in exactly that gap: the
 * first paint builds the bubble, the settle reload comes back before the
 * persisted reply is readable, and the bubble stays. By then the run row is
 * terminal, so `activeRunId` is null and every settle path — the terminal push,
 * the shell's one-second answer, the polls — returns early: nothing owns the
 * bubble any more, and its timer counts for as long as the thread stays open
 * (measured 2026-11-30: 19m 9s on a run that ended at 14m 11s).
 *
 * The row is the truth, so stamp what it says. The caller still reloads the
 * history: this stops the clock when that reload cannot bring the reply.
 */
export function settleStreamingReplies(messages: AgentMessage[], run: StoredRun): AgentMessage[] {
  let settled = false;
  const next = messages.map((message) => {
    if (message.role !== "assistant" || message.status !== "streaming" || message.runId !== run.id)
      return message;
    settled = true;
    // `runStartedAt` anchors a live timer; a settled reply measures itself by
    // `durationMs`, and keeping the anchor would let a later re-entry into the
    // live lane count from a start it no longer has.
    return { ...applyRunToMessage(message, run), runStartedAt: null };
  });
  return settled ? next : messages;
}

/** The run's persisted start, including the creation time for legacy rows. */
function runStartedIso(run: StoredRun): string | null {
  const ms = run.startedAt ?? run.createdAt;
  return typeof ms === "number" ? storedTimeToIso(ms) : null;
}

/** The run's end (stop) time as ISO, or null when the run recorded none. */
function runEndedIso(run: StoredRun): string | null {
  const ms = run.endedAt ?? run.updatedAt;
  return typeof ms === "number" ? storedTimeToIso(ms) : null;
}

/**
 * Slack when matching an exchange's timestamp against a run's [start, end] window —
 * covers the gap between the user entry's save time and the run's creation,
 * plus minor clock granularity differences.
 */
const RUN_WINDOW_TOLERANCE_MS = 30_000;

/**
 * A run's [start, end] window (ms) widened by tolerance, or null when the run
 * carries no usable start time (legacy rows) and window matching can't apply.
 */
function runWindow(run: StoredRun): { start: number; end: number } | null {
  if (typeof run.startedAt !== "number")
    return null;
  const end = run.endedAt ?? run.updatedAt ?? run.startedAt;
  return { start: run.startedAt - RUN_WINDOW_TOLERANCE_MS, end: end + RUN_WINDOW_TOLERANCE_MS };
}

/**
 * Per-role message timestamps (Date.parse, finite only), collected ONCE per
 * load pass: the window matchers below run for every run, and re-parsing each
 * message's createdAt per run was O(runs × messages) of Date.parse work (L7).
 */
interface TurnTimestamps {
  assistant: number[];
  user: number[];
}

function collectTurnTimestamps(messages: AgentMessage[]): TurnTimestamps {
  const timestamps: TurnTimestamps = { assistant: [], user: [] };
  for (const message of messages) {
    if (message.role === "user") {
      const at = Date.parse(message.createdAt);
      if (Number.isFinite(at))
        timestamps.user.push(at);
      continue;
    }
    if (message.role === "assistant" && !isCompactionDivider(message)) {
      const at = Date.parse(message.createdAt);
      if (Number.isFinite(at))
        timestamps.assistant.push(at);
    }
  }
  return timestamps;
}

/** Whether any projected assistant reply's timestamp falls inside the run's window. */
function runMatchesAnyTurn(run: StoredRun, timestamps: TurnTimestamps): boolean {
  const window = runWindow(run);
  if (!window)
    return false;
  return timestamps.assistant.some(at => at >= window.start && at <= window.end);
}

/**
 * Whether the run's window covers a projected user exchange. A session whose FIRST
 * run failed has no assistant entry at all — the only message inside the run's
 * window is the user's — so window trust must not require an assistant reply.
 */
function runMatchesUserTurn(run: StoredRun, timestamps: TurnTimestamps): boolean {
  const window = runWindow(run);
  if (!window)
    return false;
  return timestamps.user.some(at => at >= window.start && at <= window.end);
}

/**
 * A settled run that produced NO assistant reply in the session JSONL — e.g. the
 * very first LLM call failed (insufficient credit, auth) or the run died before
 * any entry was saved. Positional newest-first pairing would stamp such a run
 * onto the PREVIOUS exchange, misaligning every older pairing; detect it by
 * timestamp so it can be excluded from pairing and surfaced as its own failure
 * bubble instead ({@link recoverFailedRuns}).
 */
function isOrphanRun(run: StoredRun, timestamps: TurnTimestamps): boolean {
  return runWindow(run) !== null && !runMatchesAnyTurn(run, timestamps);
}

/** Whether an exchange projected from session entries carries nothing renderable. */
function isEmptyTurn(message: AgentMessage): boolean {
  return message.role === "assistant"
    && !!message.runId
    && !message.content.trim()
    && !message.segments?.length;
}

/**
 * Fill empty aborted/failed exchanges from their run events (pure; events already
 * fetched). When a run is stopped mid-stream the agent's session JSONL holds no
 * assistant reply, so the exchange projects empty — but the partial text the model
 * streamed was persisted as run events. Recover it so a reload shows the
 * half-written answer instead of a blank "stopped" bubble. Exchanges that already
 * have content or segments are left untouched, so clean session-derived segments
 * are never overwritten by event-derived ones.
 */
export function applyRecoveredEvents(
  messages: AgentMessage[],
  eventsByRunId: Map<string, StoredRunEvent[]>,
): AgentMessage[] {
  return messages.map((message) => {
    if (!isEmptyTurn(message))
      return message;
    const events = eventsByRunId.get(message.runId!);
    if (!events?.length)
      return message;
    const projection = buildAssistantRunProjection(events);
    if (!projection.content.trim() && projection.segments.length === 0)
      return message;
    return {
      ...message,
      content: projection.content,
      segments: projection.segments.length > 0 ? projection.segments : message.segments,
      activityItems: projection.activityItems,
      outputTokens: projection.outputTokens,
      reasoningTokens: projection.reasoningTokens ?? message.reasoningTokens,
    };
  });
}

/**
 * Recover partial content for aborted exchanges loaded via the agent session path.
 * Fetches events only for the empty exchanges, then applies {@link applyRecoveredEvents}.
 * Best-effort: any failure leaves the messages as-is.
 */
export async function recoverAbortedTurns(messages: AgentMessage[]): Promise<AgentMessage[]> {
  const emptyRunIds = messages.filter(isEmptyTurn).map(message => message.runId!);
  if (emptyRunIds.length === 0)
    return messages;
  try {
    const bulk = await listRunEventsBulk(emptyRunIds);
    return applyRecoveredEvents(messages, new Map(bulk));
  }
  catch {
    return messages;
  }
}

/**
 * Restore failure bubbles for runs that failed before the agent saved any
 * assistant entry (e.g. the first LLM call rejected with HTTP 402 insufficient
 * credit). The live send pipeline shows a failure bubble for these, but the
 * agent session JSONL — the reload source of truth — has no trace of the exchange,
 * so without this the error silently vanishes on a thread switch / reload. The
 * SQLite `runs` table still carries status + errorMessage, so rebuild the same
 * friendly failure bubble the live path showed and splice it in at the run's
 * chronological position (usually the tail; mid-history when the user retried
 * and a later exchange succeeded).
 */
export function recoverFailedRuns(messages: AgentMessage[], runs: StoredRun[]): AgentMessage[] {
  // Same guard as applyRunMetadata: when NO run window matches any exchange, the
  // session's timestamps are meaningless (legacy entries get load-time `now`
  // backfilled by the agent), every run would look like an orphan, and bubbles
  // would be spliced to the wrong end of history. Skip recovery there — it
  // degrades to main's behavior instead of inventing misplaced bubbles.
  // A user exchange counts as trust evidence too: a session whose FIRST run failed
  // (the "prompt acknowledgement omitted run_id" case) has no assistant entry
  // at all — the user's message is the only exchange inside the run's window.
  const timestamps = collectTurnTimestamps(messages);
  if (!runs.some(run => runMatchesAnyTurn(run, timestamps) || runMatchesUserTurn(run, timestamps)))
    return messages;
  const orphans = runs.filter(run =>
    run.status === "failed"
    // A stop recorded as a failure is not a failure to recover: it has no
    // reply to rebuild, and a failed bubble would call the user's own stop a
    // model error.
    && !isCancelledRunError(run.errorMessage)
    && !messages.some(message => message.role === "assistant" && message.runId === run.id)
    && isOrphanRun(run, timestamps));
  if (orphans.length === 0)
    return messages;

  const out = [...messages];
  // `runs` arrive newest-first; insert oldest-first so earlier insertions
  // don't shift the position of later ones.
  for (const run of [...orphans].reverse()) {
    const bubble: AgentMessage = {
      // Stable id derived from the run — repeated reloads rebuild the same
      // bubble instead of keying off a random client id.
      id: `failed_${run.id}`,
      role: "assistant",
      authorKey: "author.researchCopilot",
      content: "",
      terminationNotice: buildAgentFailureContent(run.errorMessage ?? ""),
      terminationTitle: buildAgentFailureTitle(run.errorMessage ?? ""),
      status: "failed",
      runId: run.id,
      modelId: run.modelId ?? undefined,
      createdAt: runEndedIso(run) ?? new Date().toISOString(),
      durationMs: runDurationMs(run),
    };
    const bubbleAt = Date.parse(bubble.createdAt);
    const index = out.findIndex(message => Date.parse(message.createdAt) > bubbleAt);
    if (index === -1)
      out.push(bubble);
    else
      out.splice(index, 0, bubble);
  }
  return out;
}
