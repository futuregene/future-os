import type { AgentMessage } from "@future-os/thread-projection";
import type { AgentConnectionState } from "../../components/layout/AppShell";

/**
 * The four execution facts D6 keeps apart, and what each means for a surface:
 * whether the link is up, whether the content on screen is current, whether a
 * run is active or only partly succeeded, and whether a send has a receipt.
 */
export type ExecutionConnection = "connected" | "connecting" | "disconnected";
export type ExecutionFreshness = "empty" | "loading" | "error" | "cached" | "preview" | "caughtUp";
export type ExecutionRun = "idle" | "running" | "stopping" | "partial" | "failed" | "stopped";
export type ExecutionReceipt = "idle" | "sending" | "unknown" | "delivered" | "refused";
export type StopState = "idle" | "stopping" | "stop-failed";

export interface ExecutionPresentationInput {
  connection: AgentConnectionState;
  messages: readonly AgentMessage[];
  loading: boolean;
  historyError?: string | null;
  isStreaming: boolean;
  stopState?: StopState;
  hasThread: boolean;
  archived?: boolean;
  canContinue?: boolean;
  receipt?: ExecutionReceipt;
}

export interface ExecutionPresentation {
  connection: ExecutionConnection;
  freshness: ExecutionFreshness;
  run: ExecutionRun;
  receipt: ExecutionReceipt;
  /** Only a fully settled, connected view is caught up; a preview never is. */
  caughtUp: boolean;
  canSend: boolean;
  sendDisabledReasonKey: string | null;
  statusTitleKey: string;
  statusDetailKey: string | null;
  showStatus: boolean;
  showOfflineCache: boolean;
  approvalOffline: boolean;
  failedItemCount: number;
  partial: boolean;
  retryScope: "none" | "confirmedFailed" | "detailsOnly";
  stopFailed: boolean;
}

function connectionOf(connection: AgentConnectionState): ExecutionConnection {
  if (connection.status === "connected")
    return "connected";
  if (connection.status === "disconnected")
    return "disconnected";
  return "connecting";
}

function countFailedItems(message: AgentMessage): number {
  let count = 0;
  const visit = (item: { status?: string; children?: readonly unknown[] } | undefined) => {
    if (!item)
      return;
    if (item.status === "failed")
      count += 1;
    if (Array.isArray(item.children)) {
      for (const child of item.children)
        visit(child as { status?: string; children?: readonly unknown[] });
    }
  };
  for (const item of message.activityItems ?? [])
    visit(item);
  for (const segment of message.segments ?? []) {
    if (segment.kind === "activity")
      visit(segment.item);
  }
  return count;
}

function lastAssistant(messages: readonly AgentMessage[]): AgentMessage | null {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index]!;
    if (message.role === "assistant")
      return message;
  }
  return null;
}

function hasVisibleContent(message: AgentMessage): boolean {
  return message.content.trim().length > 0
    || (message.activityItems?.length ?? 0) > 0
    || (message.segments?.some(segment =>
      segment.kind === "activity"
      || (segment.kind === "text" && segment.text.trim().length > 0)) ?? false);
}

/**
 * Map the four independent inputs onto copy, enabled state and disabled reasons.
 * Pure so both the component and its tests read the same mapping.
 */
export function executionPresentation(input: ExecutionPresentationInput): ExecutionPresentation {
  const connection = connectionOf(input.connection);
  const last = lastAssistant(input.messages);
  const failedItemCount = last ? countFailedItems(last) : 0;

  let freshness: ExecutionFreshness;
  if (input.historyError)
    freshness = "error";
  else if (input.loading)
    freshness = "loading";
  else if (input.isStreaming)
    freshness = "preview";
  else if (connection !== "connected")
    freshness = input.messages.length > 0 ? "cached" : "empty";
  else
    freshness = input.messages.length > 0 ? "caughtUp" : "empty";

  const stopFailed = input.stopState === "stop-failed" && input.isStreaming;
  let run: ExecutionRun = "idle";
  if (input.stopState === "stopping" && input.isStreaming) {
    run = "stopping";
  }
  else if (input.isStreaming) {
    run = "running";
  }
  else if (last) {
    const visible = hasVisibleContent(last);
    if (last.stopped === true) {
      run = "stopped";
    }
    else if (last.status === "failed" || last.truncated === true || last.terminationNotice) {
      run = visible ? "partial" : "failed";
    }
    else if (failedItemCount > 0) {
      run = visible ? "partial" : "failed";
    }
  }

  const partial = run === "partial";
  const caughtUp = freshness === "caughtUp";
  const sendDisabledReasonKey = !input.hasThread
    ? null
    : input.loading
      ? "thread.execution.disabledLoading"
      : input.archived
        ? "thread.archivedReadOnly"
        : input.canContinue === false
          ? "thread.historyReadonly"
          : connection !== "connected"
            ? "thread.execution.disabledOffline"
            : null;
  const canSend = input.hasThread
    && !input.loading
    && !input.archived
    && input.canContinue !== false
    && connection === "connected";

  let statusTitleKey = "thread.execution.ready";
  let statusDetailKey: string | null = null;
  if (connection === "disconnected") {
    statusTitleKey = freshness === "cached"
      ? "thread.execution.offlineCached"
      : "thread.execution.offline";
    statusDetailKey = freshness === "cached"
      ? "thread.execution.offlineCachedDetail"
      : "thread.execution.offlineDetail";
  }
  else if (connection === "connecting") {
    statusTitleKey = freshness === "cached"
      ? "thread.execution.connectingCached"
      : "thread.execution.connecting";
    statusDetailKey = "thread.execution.connectingDetail";
  }
  else if (run === "stopping") {
    statusTitleKey = "thread.execution.stopping";
    statusDetailKey = "thread.execution.stoppingDetail";
  }
  else if (stopFailed) {
    statusTitleKey = "thread.execution.stopFailed";
    statusDetailKey = "thread.execution.stopFailedDetail";
  }
  else if (freshness === "preview") {
    statusTitleKey = "thread.execution.preview";
    statusDetailKey = "thread.execution.previewDetail";
  }
  else if (freshness === "loading") {
    statusTitleKey = "thread.execution.loading";
  }
  else if (freshness === "error") {
    statusTitleKey = "thread.execution.error";
  }
  else if (run === "partial") {
    statusTitleKey = "thread.execution.partial";
    statusDetailKey = "thread.execution.partialDetail";
  }
  else if (run === "failed") {
    statusTitleKey = "thread.execution.failed";
    statusDetailKey = "thread.execution.failedDetail";
  }
  else if (run === "stopped") {
    statusTitleKey = "thread.execution.stopped";
    statusDetailKey = "thread.execution.stoppedDetail";
  }

  const retryScope: ExecutionPresentation["retryScope"] = last
    && !input.isStreaming
    && (last.status === "failed" || last.stopped === true || last.truncated === true)
    ? "confirmedFailed"
    : partial
      ? "detailsOnly"
      : "none";

  const showStatus = connection !== "connected"
    || freshness === "preview"
    || freshness === "error"
    || run !== "idle"
    || stopFailed;

  return {
    connection,
    freshness,
    run,
    receipt: input.receipt ?? "idle",
    caughtUp,
    canSend,
    sendDisabledReasonKey,
    statusTitleKey,
    statusDetailKey,
    showStatus,
    showOfflineCache: connection !== "connected" && input.messages.length > 0,
    approvalOffline: connection !== "connected",
    failedItemCount,
    partial,
    retryScope,
    stopFailed,
  };
}
