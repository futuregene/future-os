import type { AgentMessage } from "@future-os/thread-projection";
import type { Dispatch, SetStateAction } from "react";
import type { ThreadRuntimeUpdateBatch } from "../../integrations/agent/runtimeEvents";
import type { StoredRun, StoredThread } from "../../integrations/storage/threadStore";
import type { ComposerSendPayload } from "./Composer";
import type { LiveTick } from "./liveStreamTick";
import { listen } from "@tauri-apps/api/event";
import i18n from "../../i18n";
import { sendPromptToFutureAgent } from "../../integrations/agent/agentClient";
import { createRun, storedTimeToIso } from "../../integrations/storage/threadStore";
import { errorMessage } from "../../lib/errors";
import { emitFutureEvent } from "../../lib/futureEvents";
import {
  buildAgentFailureContent,
  buildAgentFailureTitle,
  isQueuedRunKind,
  matchesSettledRun,
  responseTerminationError,
  updateRunStatusSafe,
  userStoppedNotice,
} from "./agentMessageFormatters";
import { buildReferenceContext } from "./buildReferencePrompt";
import { createLiveTick } from "./liveStreamTick";
import { attachmentInputs } from "./messageContent";
import { finalizeTemporaryAttachmentSources, persistImageAttachments } from "./threadAttachments";
import {
  clientId,
  deriveRenderFields,
  loadCurrentRun,
  patchMessage,
  resetRunProjection,
  runDurationMs,
  safeListRunEvents,
  updatePendingMessageFromRunEvents,
} from "./threadRunProjection";

export interface SendPipelineDeps {
  thread: StoredThread;
  modelId: string;
  thinkingLevel: string;
  setMessages: Dispatch<SetStateAction<AgentMessage[]>>;
  setRecentRun: (run: StoredRun) => void;
  refreshRecentRun: (threadId: string) => Promise<void>;
  onThreadActivity: () => void;
  onAccepted?: () => void;
  // True while this send still owns the foreground view. A newer send or a
  // thread switch flips it false; every view-mutating step re-checks it so a
  // superseded send can't write stale state into the current thread.
  isCurrentSend: () => boolean;
  /**
   * What this send means while the conversation's run is still in flight: an
   * Agent `BusyPolicy` value, or absent for the Agent's own default. Set only by
   * the queued-send path (`useSendMessage.handleQueuedSend`); a plain send never
   * races another run of its own conversation.
   *
   * It also says the send is expected to WAIT — the composer only queues behind
   * a reply it is watching stream — so this send draws no optimistic bubble in
   * the transcript: what the Agent is holding is the queue's row above the
   * composer, not a transcript turn. See the ack branch below for the one case
   * that owes one back.
   */
  busyPolicy?: string;
}

/**
 * The end-to-end send pipeline: optimistic bubbles → attachment import + inline
 * context → persistence → run creation → live streaming poll → the settle
 * branches (user abort, queued handoff, interrupted stream, clean completion,
 * thrown error).
 * Kept as a non-React function so it stays unit-testable and out of the hook's
 * effect graph; the in-flight lock (`sendingRef`) and send generation live in
 * the `useSendMessage` wrapper that calls this.
 */
export async function runSendPipeline(
  { thread, modelId, thinkingLevel, setMessages, setRecentRun, refreshRecentRun, onThreadActivity, isCurrentSend, onAccepted, busyPolicy }: SendPipelineDeps,
  { attachments, content, choice, computerUseEnabled, multiAgentEnabled }: ComposerSendPayload,
): Promise<void> {
  // Validate and prepare images before adding optimistic messages. A failed
  // decode rejects the send, leaves the composer draft intact, and surfaces a
  // concrete error instead of showing an attachment the model never received.
  const preparedAttachments = await persistImageAttachments(attachments, thread.id);
  // A durable copy that failed is not silent: the message still goes out (the
  // file is readable now, and its temp original is kept), but the reader learns
  // *now* that the chip they are about to see will stop resolving — instead of
  // finding out days later, from a bubble claiming a file was "moved or
  // deleted" that they never touched.
  if (preparedAttachments.unpersisted.length > 0) {
    emitFutureEvent("toast", {
      message: i18n.t("agent:attachment.copyFailed", {
        names: preparedAttachments.unpersisted.map(item => item.name).join("、"),
      }),
      tone: "error",
    });
  }
  const importedAttachments = preparedAttachments.attachments;

  let stopStreamUpdates: (() => void) | null = null;
  let liveTick: LiveTick | null = null;
  const clearStreamUpdates = () => {
    stopStreamUpdates?.();
    stopStreamUpdates = null;
    liveTick?.stop();
    liveTick = null;
  };
  const optimisticUserId = clientId("pending_user");
  const pendingId = clientId("pending");
  const runStartAnchorMs = Date.now();
  const optimisticUserMessage: AgentMessage = {
    id: optimisticUserId,
    role: "user",
    authorKey: "author.you",
    content,
    status: "complete",
    createdAt: new Date().toISOString(),
    attachments: importedAttachments,
  };
  const assistantMessage: AgentMessage = {
    id: pendingId,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: "",
    status: "streaming",
    createdAt: new Date(runStartAnchorMs).toISOString(),
    // Mid-reasoning from the outset; the footer shows a "thinking…" hint until
    // an inline reasoning segment arrives, instead of a top-of-message line.
    thinkingActive: true,
    modelId,
    runStartedAt: runStartAnchorMs,
  };
  // A send that expects to WAIT behind the running reply (`busyPolicy`) draws no
  // optimistic pair. The Agent is going to hold this prompt, so the row above
  // the composer is where it belongs from the first frame; drawing it in the
  // transcript and pulling it back out when the `run_queued` ack lands is the
  // same claim with a visible retraction in between — the reader's message
  // appears under the reply it was not answered by, then jumps to the queue.
  //
  // What the pair would have carried is not lost by leaving it out: the queue
  // row holds the text until the run starts, the run's own `user_message` event
  // puts the real bubble (with the Agent's entry id) in at that moment, and
  // re-attach paints the reply from there. The ack branch below still has the
  // other ending covered — a queued-intent send the Agent ran immediately draws
  // its pair there, before anything tries to patch it.
  const echoOptimistically = !busyPolicy;
  // Guarded like every later view write: the attachment import above awaits,
  // and a thread switch landing in that window must not append this send's
  // optimistic pair to the new thread's view (the run still proceeds — the
  // origin thread picks it up via the observer/reattach on return).
  if (echoOptimistically && isCurrentSend()) {
    setMessages(current => [...current, optimisticUserMessage, assistantMessage]);
  }

  let run: StoredRun | null = null;
  let accepted = false;
  const acknowledge = () => {
    if (accepted)
      return;
    accepted = true;
    onAccepted?.();
  };

  try {
    const referenceContext = await buildReferenceContext(thread.workspaceId, content);

    if (isCurrentSend()) {
      patchMessage(setMessages, optimisticUserId, { attachments: importedAttachments });
    }

    run = await createRun({
      threadId: thread.id,
      // Agent history is the message source of truth. A client-local optimistic
      // id must not be stored as though it were an Agent entry id.
      triggerMessageId: null,
      modelId,
    });
    // `create_run` atomically stamps the thread's last-message time. Refresh
    // only afterwards so the sidebar receives the new sort key immediately.
    onThreadActivity();

    if (isCurrentSend()) {
      setRecentRun(run);
      patchMessage(setMessages, optimisticUserId, { runId: run.id });
      patchMessage(setMessages, pendingId, { runId: run?.id ?? null });
    }

    clearStreamUpdates();
    if (isCurrentSend()) {
      const streamingRun = run;
      // Coalesced and rate-limited (see liveStreamTick): the Agent-journal read
      // stays at most one in flight so frame-rate notifications cannot build an
      // IPC backlog, and each read still carries the journal's newest tail.
      liveTick = createLiveTick({
        isActive: isCurrentSend,
        project: () => updatePendingMessageFromRunEvents(streamingRun.id, pendingId, setMessages, isCurrentSend),
      });
      stopStreamUpdates = await listen<ThreadRuntimeUpdateBatch>("thread-runtime-updated", (event) => {
        const update = event.payload.updates.find(candidate => candidate.runId === streamingRun.id);
        if (update && isCurrentSend()) {
          if (update.resetProjection)
            resetRunProjection(streamingRun.id);
          liveTick?.request();
        }
      });
    }

    const agentSessionId = thread.agentSessionId?.trim() || null;
    const reply = await sendPromptToFutureAgent({
      onAccepted: acknowledge,
      message: content,
      modelContext: referenceContext,
      threadId: thread.id,
      sessionId: agentSessionId,
      runId: run.id,
      modelId,
      // All attachments (images + files) travel by their current local path. The agent
      // decides per attachment: an image goes inline (image_url) when the model
      // accepts image input, otherwise — and for every non-image file — the path
      // is surfaced for the agent's own tools to read.
      attachments: attachmentInputs(importedAttachments),
      thinkingLevel,
      ...(busyPolicy ? { busyPolicy } : {}),
      // Kept beside the message, not folded into it: the sentence already names
      // the picked option, and this is what the Agent stores so a row still
      // waiting can offer a different one (§5.8).
      ...(choice ? { choice } : {}),
      // A new conversation's draft opt-in: there is no agent session yet when
      // its switch is flipped, so the first prompt carries the value and the
      // Host applies it to the session it creates, before the run starts.
      ...(computerUseEnabled !== undefined ? { computerUseEnabled } : {}),
      ...(multiAgentEnabled !== undefined ? { multiAgentEnabled } : {}),
    });
    acknowledge();
    await finalizeTemporaryAttachmentSources(preparedAttachments.temporarySources);
    clearStreamUpdates();

    // The ack's other ending: the reply this send meant to wait behind had
    // already finished, so the Agent ran this prompt here and now. Nothing was
    // drawn on the way out, and every branch below settles the pair's assistant
    // bubble in place — so the pair goes in here, with the run id, instead of
    // letting a real answer (or a real failure) land with no bubble to render
    // it. The `run_queued` ack is the case that stays out of the transcript.
    if (!echoOptimistically && !isQueuedRunKind(reply.terminationKind) && isCurrentSend()) {
      setMessages(current => current.some(message => message.id === pendingId)
        ? current
        : [
            ...current,
            { ...optimisticUserMessage, runId: run?.id ?? null },
            { ...assistantMessage, runId: run?.id ?? null },
          ]);
    }

    // Non-image files remain live references. Pasted/downloaded images now use
    // their promoted thread-owned path, and their temp source was deleted only
    // after the successful agent response above.

    const currentRun = await loadCurrentRun(run.id);
    // A terminal row while this send still awaits the agent means someone else
    // finalized the run mid-flight: a user abort, or — the backend now settles
    // the row itself the instant the stream ends — its own CAS landing before
    // this invoke response. `settledElsewhere` gates only the (then-redundant)
    // status writes; the view finalization below runs regardless, so the
    // bubble always leaves "streaming" even when the backend beat us to it.
    let settledElsewhere = false;
    if (currentRun && matchesSettledRun(currentRun.status)) {
      if (currentRun.status === "cancelled") {
        if (isCurrentSend())
          setRecentRun(currentRun);
        const runStartedAt = storedTimeToIso(currentRun.startedAt ?? currentRun.createdAt);
        const partial = reply.content.trim();
        if (partial) {
          // Persist the partial reply regardless of whether this view still owns
          // the send: aborting and then immediately switching threads flips
          // `isCurrentSend()` false, and gating persistence on it dropped the
          // already-generated text permanently. This local send is the
          // only writer for the run, so there's no double-insert; on return to
          // the thread the reload restores it (stopped, per run.status).
          const storedAssistantMessage = clientMessageRecord(run.id, partial, "complete");
          if (isCurrentSend()) {
            const events = await safeListRunEvents(run.id);
            patchMessage(setMessages, pendingId, (previous) => {
              const abortedRender = deriveRenderFields(
                events,
                storedAssistantMessage.content,
                previous,
              );
              return {
                id: storedAssistantMessage.id,
                runId: storedAssistantMessage.runId,
                content: abortedRender.content,
                segments: abortedRender.segments,
                status: storedAssistantMessage.status,
                createdAt: runStartedAt,
                outputTokens: abortedRender.outputTokens,
                reasoningTokens: abortedRender.reasoningTokens,
                stopped: true,
                terminationNotice: userStoppedNotice(),
              };
            });
            onThreadActivity();
          }
        }
        else if (isCurrentSend()) {
          // Aborted before any text landed (e.g. still in the thinking phase).
          // There's nothing to persist, but the pending bubble must leave
          // "streaming" — otherwise `isSending` stays true, so the composer is
          // stuck on the stop button and the generating/thinking indicators
          // linger. Finalize it in place (keeping any thinking the poll
          // accumulated), drop the thinking flag, and mark it stopped.
          patchMessage(setMessages, pendingId, {
            status: "complete",
            createdAt: runStartedAt,
            thinkingActive: false,
            stopped: true,
            terminationNotice: userStoppedNotice(),
          });
          onThreadActivity();
        }
        return;
      }
      // Settled by another path (the backend's own CAS beat this response) —
      // skip the redundant status write below (the CAS no-ops on a terminal
      // row anyway), but fall through to the shared finalization so the
      // bubble still renders the final content.
      settledElsewhere = true;
    }
    // The Agent ACCEPTED the prompt but this session was already executing a
    // run, so the submission sits in its queue (`queue_position` ack) and the
    // invoke answers as soon as the ack lands — nothing has streamed yet, and
    // `complete: false` here does not mean a cut-off reply. The run is alive:
    // the backend keeps its row non-terminal and hands the projection to the
    // session observer once the run starts. So do NOT settle it as a failure
    // (that cancelled the user's real answer and painted "response did not
    // complete").
    if (isQueuedRunKind(reply.terminationKind)) {
      if (isCurrentSend()) {
        // Nothing has been sent: the Agent is HOLDING this prompt, and its own
        // queue row (`session_queue`, drawn above the composer) is where a
        // message that has not left yet belongs. A queued-intent send never
        // drew a pair (see `echoOptimistically`), so for the path this project
        // is normally on there is nothing on screen to take back. This filter is
        // the other entry: a plain send of this view's that the Agent queued
        // anyway — another client's run owned the session — where the pair was
        // drawn in good faith before the ack contradicted it.
        //
        // Nothing is lost by taking it out: the row carries the text until the
        // run starts, the run's own `user_message` event puts the real bubble
        // (with the Agent's entry id) in at that moment, and re-attach paints
        // the reply from there.
        setMessages(current => current.filter(message =>
          message.id !== optimisticUserId && message.id !== pendingId));
        onThreadActivity();
      }
      return;
    }
    // The stream closed before the agent signalled a clean end: the text is a
    // truncated prefix, not a finished answer. Persist it (so the partial isn't
    // lost) but finalize the run and bubble as failed rather than silently
    // presenting a cut-off reply as complete.
    if (!reply.complete) {
      const interruptedMessage = responseTerminationError(reply.terminationKind);
      const interruptedNotice = buildAgentFailureContent(interruptedMessage);
      const interruptedTitle = buildAgentFailureTitle(interruptedMessage);
      if (!settledElsewhere) {
        await updateRunStatusSafe(run.id, "failed", interruptedMessage);
      }
      if (isCurrentSend()) {
        await refreshRecentRun(thread.id);
      }
      const storedAssistantMessage = clientMessageRecord(
        run.id,
        reply.content,
        "failed",
      );
      const events = await safeListRunEvents(run.id);
      if (isCurrentSend()) {
        patchMessage(setMessages, pendingId, (previous) => {
          const partialRender = deriveRenderFields(
            events,
            storedAssistantMessage.content,
            previous,
          );
          return {
            id: storedAssistantMessage.id,
            runId: storedAssistantMessage.runId,
            content: partialRender.content,
            segments: partialRender.segments,
            status: storedAssistantMessage.status,
            createdAt: storedTimeToIso(storedAssistantMessage.createdAt),
            outputTokens: partialRender.outputTokens,
            reasoningTokens: partialRender.reasoningTokens,
            terminationNotice: interruptedNotice,
            terminationTitle: interruptedTitle,
            runError: interruptedMessage,
          };
        });
        onThreadActivity();
      }
      return;
    }
    if (!settledElsewhere) {
      await updateRunStatusSafe(run.id, "completed");
    }
    if (isCurrentSend()) {
      await refreshRecentRun(thread.id);
    }
    const storedAssistantMessage = clientMessageRecord(
      run.id,
      reply.content,
      "complete",
    );

    // Streaming polls can lag the final text tail; re-project the now-complete
    // events so the inline segments match the persisted reply exactly.
    const events = await safeListRunEvents(run.id);
    const settledRun = await loadCurrentRun(run.id);
    const durationMs = runDurationMs(settledRun, runStartAnchorMs);

    if (isCurrentSend()) {
      patchMessage(setMessages, pendingId, (previous) => {
        const finalRender = deriveRenderFields(
          events,
          storedAssistantMessage.content,
          previous,
        );
        return {
          id: storedAssistantMessage.id,
          runId: storedAssistantMessage.runId,
          content: finalRender.content,
          segments: finalRender.segments,
          status: storedAssistantMessage.status,
          createdAt: storedTimeToIso(storedAssistantMessage.createdAt),
          modelId: settledRun?.modelId ?? modelId,
          durationMs,
          outputTokens: finalRender.outputTokens,
          reasoningTokens: finalRender.reasoningTokens,
        };
      });
      onThreadActivity();
    }
  }
  catch (error) {
    clearStreamUpdates();

    const message = errorMessage(error);
    if (run) {
      const currentRun = await loadCurrentRun(run.id);
      // A failed attach/IPC is not a failed run. The backend may have already
      // reconciled RunGone against a durable success or user cancellation.
      if (currentRun && (currentRun.status === "completed" || currentRun.status === "cancelled")) {
        const events = await safeListRunEvents(run.id);
        if (isCurrentSend()) {
          setRecentRun(currentRun);
          patchMessage(setMessages, pendingId, (previous) => {
            const rendered = deriveRenderFields(events, previous.content, previous);
            const stopped = currentRun.status === "cancelled";
            return {
              ...rendered,
              id: clientId("local_assistant"),
              status: "complete",
              thinkingActive: false,
              reconnecting: undefined,
              stopped,
              terminationNotice: stopped ? userStoppedNotice() : undefined,
              terminationTitle: undefined,
              runError: undefined,
              durationMs: runDurationMs(currentRun, runStartAnchorMs),
            };
          });
          onThreadActivity();
        }
        return;
      }
      if (!currentRun || !matchesSettledRun(currentRun.status)) {
        await updateRunStatusSafe(run.id, "failed", message);
      }
      if (isCurrentSend()) {
        await refreshRecentRun(thread.id);
      }
    }
    const failureContent = buildAgentFailureContent(message);
    const failureTitle = buildAgentFailureTitle(message);
    const storedAssistantMessage = run ? clientMessageRecord(run.id, "", "failed") : null;
    if (isCurrentSend()) {
      patchMessage(setMessages, pendingId, previous => ({
        id: storedAssistantMessage?.id ?? previous.id,
        runId: storedAssistantMessage?.runId ?? previous.runId,
        content: previous.content,
        terminationNotice: failureContent,
        terminationTitle: failureTitle,
        runError: message,
        status: storedAssistantMessage?.status ?? "failed",
        createdAt: storedAssistantMessage
          ? storedTimeToIso(storedAssistantMessage.createdAt)
          : previous.createdAt,
      }));
      onThreadActivity();
    }
    // A caller waiting for acceptance must preserve its draft on rejection.
    if (onAccepted && !accepted)
      throw error;
  }
}

function clientMessageRecord(runId: string, content: string, status: "complete" | "failed") {
  return {
    id: clientId("local_assistant"),
    runId,
    content,
    status,
    createdAt: Date.now(),
  };
}
