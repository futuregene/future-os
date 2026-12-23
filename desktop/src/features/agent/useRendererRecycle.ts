import type { PendingRendererRecycle } from "./rendererRecycle";
import { useEffect, useRef } from "react";
import { requestRendererRecycle } from "../../integrations/storage/rendererRecycle";
import {
  decideRendererRecycle,
  isPendingRendererRecycleFresh,
  isRendererRecycleIdle,
  loadUnsentComposerDraft,
  olderHistoryPagesLoaded,
} from "./rendererRecycle";

export interface UseRendererRecycleInput {
  activeThreadId: string | null;
  isMacOS: boolean;
  localThreadVisible: boolean;
  overlayOpen: boolean;
  streamingThreadIds: readonly string[];
  activeRunThreadIds: readonly string[];
  stoppingThreadIds: readonly string[];
  hasActiveApproval: boolean;
  hasPendingPrompt: boolean;
  /** Diagnostic sink for development/tests; defaults to a console line. */
  onDiagnostic?: (stage: string, detail: Record<string, unknown>) => void;
}

function defaultDiagnostic(stage: string, detail: Record<string, unknown>): void {
  // Minimal, UI-free diagnostic trace. The main process also logs the
  // authoritative decision, kill and recovery events.
  console.warn(`[renderer-recycle] ${stage}`, detail);
}

/**
 * Watches conversation switches and, when the reader leaves a deeply paged
 * conversation under conservative idle conditions on macOS, asks the main
 * process to replace this app's WebContent process once.
 *
 * Runs its check after every render (no dependency array) so a switch that
 * happens while a run is finishing is evaluated again as soon as the shell
 * becomes idle, within the bounded post-switch grace window.
 */
export function useRendererRecycle(input: UseRendererRecycleInput): void {
  const previousThreadRef = useRef<string | null>(input.activeThreadId);
  const candidateRef = useRef<PendingRendererRecycle | null>(null);
  const attemptedRef = useRef<PendingRendererRecycle | null>(null);
  useEffect(() => {
    const state = input;
    const previous = previousThreadRef.current;
    if (previous !== state.activeThreadId) {
      previousThreadRef.current = state.activeThreadId;
      candidateRef.current = null;
      attemptedRef.current = null;
      if (previous && state.activeThreadId) {
        candidateRef.current = {
          fromThreadId: previous,
          toThreadId: state.activeThreadId,
          fromOlderPages: olderHistoryPagesLoaded(previous),
          switchedAtMs: Date.now(),
        };
      }
    }
    const candidate = candidateRef.current;
    if (!candidate || attemptedRef.current === candidate)
      return;
    const diagnostic = state.onDiagnostic ?? defaultDiagnostic;
    if (!isPendingRendererRecycleFresh(candidate, Date.now(), state.activeThreadId)) {
      candidateRef.current = null;
      diagnostic("expired", { fromThreadId: candidate.fromThreadId, toThreadId: candidate.toThreadId });
      return;
    }
    const idle = isRendererRecycleIdle({
      streamingThreadIds: state.streamingThreadIds,
      activeRunThreadIds: state.activeRunThreadIds,
      stoppingThreadIds: state.stoppingThreadIds,
      hasActiveApproval: state.hasActiveApproval,
      hasPendingPrompt: state.hasPendingPrompt,
      hasActiveDraft: loadUnsentComposerDraft(candidate.toThreadId),
      hasDepartedDraft: loadUnsentComposerDraft(candidate.fromThreadId),
      localThreadVisible: state.localThreadVisible,
      overlayOpen: state.overlayOpen,
    });
    const decision = decideRendererRecycle({
      isMacOS: state.isMacOS,
      fromThreadId: candidate.fromThreadId,
      toThreadId: candidate.toThreadId,
      fromOlderPages: candidate.fromOlderPages,
      idle,
      inFlight: false,
    });
    // Busy is the one transient skip: wait for the next render (within the
    // grace window) instead of consuming the candidate.
    if (decision.action === "skip" && decision.reason === "busy")
      return;
    candidateRef.current = null;
    attemptedRef.current = candidate;
    if (decision.action === "skip") {
      diagnostic("skip", { reason: decision.reason, fromOlderPages: candidate.fromOlderPages });
      return;
    }
    diagnostic("request", {
      fromThreadId: candidate.fromThreadId,
      toThreadId: candidate.toThreadId,
      fromOlderPages: candidate.fromOlderPages,
    });
    void requestRendererRecycle({
      fromThreadId: candidate.fromThreadId,
      toThreadId: candidate.toThreadId,
      fromOlderPages: candidate.fromOlderPages,
      idle: true,
    }).then(
      outcome => diagnostic("outcome", { ...outcome }),
      (error: unknown) => diagnostic("error", { message: error instanceof Error ? error.message : String(error) }),
    );
  });
}
