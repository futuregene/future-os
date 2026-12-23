import type { AgentMessage } from "@future-os/thread-projection";
import type { HistoryStatus } from "../../../integrations/storage/threads";
import type { StoredRun } from "../../../integrations/storage/threadStore";
import {
  entriesToTurns,
  matchesSettledRun,
  turnsToMessages,
} from "@future-os/thread-projection";
import {
  getRun,
  getSessionEntriesPage,
  listRuns,
} from "../../../integrations/storage/threadStore";
import { errorMessage } from "../../../lib/errors";
import {
  applyJournalRunOutcomes,
  applyRunMetadata,
  buildStreamingPreview,
  ensureLiveReply,
  mergeStreamingPreview,
  recoverAbortedTurns,
  recoverFailedRuns,
  warnLivePreviewFallback,
} from "../threadRunProjection";

export type AgentLoadResult
  = | {
    status: "loaded";
    history?: HistoryStatus;
    messages: AgentMessage[];
    hasMore: boolean;
    nextOffset: number;
    truncated: boolean;
  }
  | { status: "failed"; error: string };

interface RunObservation {
  run: StoredRun | null;
  error?: unknown;
}
interface PreviewObservation {
  bubble: AgentMessage | null;
  error?: unknown;
}

function runForId(run: StoredRun | null | undefined, runId: string): StoredRun | null {
  return run && run.id === runId ? run : null;
}

/** A terminal row is final for its run id; pick the newest one we observed. */
function pickTerminalRun(runId: string, ...candidates: Array<StoredRun | null>): StoredRun | null {
  let chosen: StoredRun | null = null;
  let chosenAt = -Infinity;
  for (const candidate of candidates) {
    const run = runForId(candidate, runId);
    if (!run || !matchesSettledRun(run.status))
      continue;
    const at = run.updatedAt ?? run.endedAt ?? run.createdAt ?? 0;
    if (!chosen || at >= chosenAt) {
      chosen = run;
      chosenAt = at;
    }
  }
  return chosen;
}

export async function loadThreadHistory(
  threadId: string,
  activeRunId?: string | null,
  activeRunStartedAt?: number | null,
  before: number | null = null,
  historySource?: string,
  isCurrent?: () => boolean,
): Promise<AgentLoadResult> {
  const runId = activeRunId ?? null;
  const earlyState: { observation: RunObservation | null; settled: boolean } = {
    observation: null,
    settled: false,
  };
  const previewState: { promise: Promise<PreviewObservation> | null } = { promise: null };
  let previewAllowed = false;

  const startPreview = (run: StoredRun) => {
    if (!runId || previewState.promise || !previewAllowed || matchesSettledRun(run.status))
      return;
    if (isCurrent && !isCurrent())
      return;
    const startedAt = activeRunStartedAt ?? run.startedAt ?? run.createdAt ?? null;
    previewState.promise = buildStreamingPreview(runId, startedAt).then(
      bubble => ({ bubble }),
      error => ({ bubble: null, error }),
    );
  };

  // The known active run's candidate state is a hint only: read it together
  // with the history page so it never adds a serial wait, then confirm the
  // authoritative state below before committing a live bubble.
  if (runId) {
    getRun(runId).then(
      run => ({ run: runForId(run, runId) }),
      error => ({ run: null, error }),
    ).then((observation) => {
      earlyState.observation = observation;
      earlyState.settled = true;
      if (observation.run)
        startPreview(observation.run);
    }).catch(() => {});
  }

  try {
    const result = isCurrent
      ? await getSessionEntriesPage(threadId, before, 10, historySource, isCurrent)
      : historySource
        ? await getSessionEntriesPage(threadId, before, 10, historySource)
        : await getSessionEntriesPage(threadId, before);
    if (isCurrent && !isCurrent())
      throw new Error("stale_history_transfer");
    const entries = result?.entries ?? [];
    if (!entries.length) {
      return {
        status: "loaded",
        ...(result.history ? { history: result.history } : {}),
        messages: [],
        hasMore: result.hasMore,
        nextOffset: result.nextOffset,
        truncated: result.truncated === true,
      };
    }
    const turns = entriesToTurns(entries as unknown as import("@future-os/thread-projection").SessionEntry[]);
    // The shared projection intentionally leaves run identity off user
    // bubbles. Desktop reconciliation needs both halves of an exchange;
    // take identity from the canonical turn (never guess by text/time).
    const userRuns = new Map(turns.flatMap(node =>
      node.kind === "turn" && node.turn.runId
        ? [[node.turn.user.id, node.turn.runId] as const]
        : [],
    ));
    const messages = applyJournalRunOutcomes(turnsToMessages(turns));
    if (!messages.length) {
      return {
        status: "loaded",
        ...(result.history ? { history: result.history } : {}),
        messages: [],
        hasMore: result.hasMore,
        nextOffset: result.nextOffset,
        truncated: result.truncated === true,
      };
    }
    // Agent transcript doesn't record a run's GUI-side outcome (failed/cancelled/
    // model) — backfill it from the SQLite `runs` table so a reload keeps the
    // Retry/Continue button, the "stopped" marker, and the model badge.
    // Do not recover failures or events from unloaded history into this page.
    const firstTime = Date.parse(messages[0]!.createdAt);
    const lastTime
      = before === null
        ? Infinity
        : Date.parse(messages[messages.length - 1]!.createdAt);
    const allRuns = await listRuns(threadId, {
      ...(result.hasMore && Number.isFinite(firstTime) ? { after: firstTime } : {}),
      ...(Number.isFinite(lastTime) ? { before: lastTime } : {}),
    }).catch(() => [] as StoredRun[]);
    if (isCurrent && !isCurrent())
      throw new Error("stale_history_transfer");
    const runs = allRuns.filter((run) => {
      const time = run.startedAt ?? run.createdAt;
      return (
        (!result.hasMore || (run.endedAt ?? run.updatedAt) >= firstTime)
        && time <= lastTime
      );
    });
    const rangeRun = runId
      ? runForId(allRuns.find(run => run.id === runId), runId)
      : null;
    // Open the speculative preview window only after the range records prove
    // the run has not already settled. The early read's active state is the
    // hint that lets the preview start before the authoritative end check;
    // the final state below still decides whether the bubble is kept.
    if (runId && !pickTerminalRun(runId, rangeRun)) {
      previewAllowed = true;
      if (earlyState.settled && earlyState.observation?.run)
        startPreview(earlyState.observation.run);
    }
    const withRunMeta = applyRunMetadata(messages, runs);
    // An aborted exchange has no reply in the Agent transcript — recover the partial
    // text the model streamed (persisted as run events) so it isn't lost.
    const recovered = await recoverAbortedTurns(withRunMeta);
    if (isCurrent && !isCurrent())
      throw new Error("stale_history_transfer");
    // A run that failed before any assistant entry was saved (e.g. the model
    // API rejected the first call) leaves no trace in the Agent transcript —
    // rebuild its failure bubble from the run record so the error survives a
    // thread switch instead of silently disappearing.
    const withFailures = recoverFailedRuns(recovered, runs);
    // An in-flight run is folded into the SAME array here: history and live
    // bubble land in one setMessages, so opening an active conversation
    // paints both in a single frame instead of history then bubble. The fold
    // also dedups a mid-run snapshot the agent's save_callback may already
    // have persisted for this exchange (mergeStreamingPreview). Verified
    // against the authoritative run state so a settle that raced the reload
    // never resurrects a bubble for a finished run.
    let activeRun: StoredRun | null = null;
    if (runId) {
      const terminal = pickTerminalRun(
        runId,
        earlyState.settled ? earlyState.observation?.run ?? null : null,
        rangeRun,
      );
      if (terminal) {
        // A terminal row cannot transition again, so it is reliable proof
        // without a second read.
        activeRun = terminal;
        previewAllowed = false;
      }
      else {
        if (earlyState.settled && earlyState.observation?.run)
          startPreview(earlyState.observation.run);
        // No terminal proof from either observation: keep the original
        // end-of-path authoritative read so a settle during recovery cannot
        // be overwritten by the early hint.
        activeRun = await getRun(runId).then(
          run => runForId(run, runId),
          (error) => {
            warnLivePreviewFallback(runId, "run row read failed", error);
            return null;
          },
        );
        if (isCurrent && !isCurrent())
          throw new Error("stale_history_transfer");
        if (activeRun && matchesSettledRun(activeRun.status))
          previewAllowed = false;
        else if (activeRun)
          startPreview(activeRun);
      }
    }
    previewAllowed = false;
    const runActive = !!activeRun && !matchesSettledRun(activeRun.status);
    const runStartedAt = activeRunStartedAt ?? activeRun?.startedAt ?? activeRun?.createdAt ?? null;
    let liveBubble: AgentMessage | null = null;
    if (runActive && runId && previewState.promise) {
      const preview = await previewState.promise;
      if (isCurrent && !isCurrent())
        throw new Error("stale_history_transfer");
      if ("error" in preview)
        warnLivePreviewFallback(runId, "run events unavailable", preview.error);
      else
        liveBubble = preview.bubble;
    }
    else if (runActive && runId && !previewState.promise) {
      liveBubble = await buildStreamingPreview(runId, runStartedAt).catch((error) => {
        warnLivePreviewFallback(runId, "run events unavailable", error);
        return null;
      });
      if (isCurrent && !isCurrent())
        throw new Error("stale_history_transfer");
    }
    const mergedMessages = liveBubble
      ? mergeStreamingPreview(withFailures, liveBubble)
      : withFailures;
    // An active run whose preview produced nothing (or was suppressed by a
    // persisted message that already carries the run) must still read as a run
    // in progress: committed as plain history, the mid-run snapshot below looks
    // like a finished reply — no generating dot, no elapsed time, no stop
    // button — while the agent keeps executing it.
    const finalMessages = runActive && runId && mergedMessages === withFailures
      ? ensureLiveReply(withFailures, runId, runStartedAt)
      : mergedMessages;
    if (isCurrent && !isCurrent())
      throw new Error("stale_history_transfer");
    return {
      status: "loaded",
      ...(result.history ? { history: result.history } : {}),
      messages: finalMessages.map(message =>
        message.role === "user" && userRuns.has(message.id)
          ? { ...message, runId: userRuns.get(message.id) }
          : message,
      ),
      hasMore: result.hasMore,
      nextOffset: result.nextOffset,
      truncated: result.truncated === true,
    };
  }
  catch (error) {
    return { status: "failed", error: errorMessage(error) };
  }
  finally {
    previewAllowed = false;
  }
}
