import type { TimelineItem } from "../../remote/types";

export type MobileExecutionConnection = "connected" | "connecting" | "disconnected";
export type MobileExecutionFreshness = "empty" | "loading" | "error" | "cached" | "syncing" | "preview" | "caughtUp";
export type MobileExecutionRun = "idle" | "running" | "stopping" | "partial" | "failed" | "stopped";
export type MobileExecutionReceipt = "idle" | "sending" | "unknown" | "delivered" | "refused";
export type MobileStopStatus = "idle" | "requesting" | "requested" | "failed";

export interface MobileSendDelivery {
  status: MobileExecutionReceipt;
  commandId?: string | null;
}

export interface MobileExecutionInput {
  desktopOnline: boolean;
  connectionLevel: "connected" | "connecting" | "disconnected";
  timelineItems: readonly TimelineItem[];
  loadingHistory?: boolean;
  timelineError?: string | null;
  timelineSyncStatus?: "idle" | "syncing" | "retrying";
  streaming: boolean;
  hasDraft: boolean;
  archived?: boolean;
  busy?: boolean;
  skillEvaluating?: boolean;
  skillInstalling?: boolean;
  draftRestoring?: boolean;
  stopStatus?: MobileStopStatus;
  delivery?: MobileSendDelivery;
}

export interface MobileExecutionPresentation {
  connection: MobileExecutionConnection;
  freshness: MobileExecutionFreshness;
  run: MobileExecutionRun;
  receipt: MobileExecutionReceipt;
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

type MessageItem = Extract<TimelineItem, { kind: "message" }>;
type AssistantItem = MessageItem & { role: "assistant" };

function lastAssistant(items: readonly TimelineItem[]): AssistantItem | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index]!;
    if (item.kind === "message" && item.role === "assistant")
      return item as AssistantItem;
  }
  return null;
}

function countFailedRows(rows: readonly { status?: string; children?: readonly unknown[] }[]): number {
  let count = 0;
  const visit = (row: { status?: string; children?: readonly unknown[] }) => {
    if (row.status === "failed")
      count += 1;
    if (Array.isArray(row.children)) {
      for (const child of row.children)
        visit(child as { status?: string; children?: readonly unknown[] });
    }
  };
  for (const row of rows)
    visit(row);
  return count;
}

function countFailedItems(item: AssistantItem): number {
  let count = 0;
  for (const segment of item.segments ?? []) {
    if (segment.kind === "tool")
      count += countFailedRows([segment.tool]);
    else if ((segment as { kind?: string }).kind === "activity")
      count += countFailedRows([(segment as { item?: { status?: string; children?: readonly unknown[] } }).item ?? {}]);
  }
  return count;
}

function hasVisibleContent(item: AssistantItem): boolean {
  return item.text.trim().length > 0
    || (item.segments?.some(segment =>
      segment.kind === "tool"
      || (segment.kind === "text" && segment.text.trim().length > 0)) ?? false);
}

export function mobileExecutionPresentation(input: MobileExecutionInput): MobileExecutionPresentation {
  const connection: MobileExecutionConnection =
    input.connectionLevel === "disconnected" || !input.desktopOnline
      ? "disconnected"
      : input.connectionLevel === "connecting"
        ? "connecting"
        : "connected";
  const last = lastAssistant(input.timelineItems);
  const failedItemCount = last ? countFailedItems(last) : 0;
  const hasContent = input.timelineItems.length > 0;
  const syncBusy = input.timelineSyncStatus === "syncing" || input.timelineSyncStatus === "retrying";

  let freshness: MobileExecutionFreshness;
  if (input.timelineError)
    freshness = "error";
  else if (input.loadingHistory)
    freshness = "loading";
  else if (input.streaming)
    freshness = "preview";
  else if (connection !== "connected")
    freshness = hasContent ? "cached" : "empty";
  else if (syncBusy)
    freshness = hasContent ? "syncing" : "loading";
  else
    freshness = hasContent ? "caughtUp" : "empty";

  const stopRequested = input.stopStatus === "requesting" || input.stopStatus === "requested";
  const stopFailed = input.stopStatus === "failed" && input.streaming;
  let run: MobileExecutionRun = "idle";
  if (input.streaming && stopRequested)
    run = "stopping";
  else if (input.streaming)
    run = "running";
  else if (last) {
    const visible = hasVisibleContent(last);
    if (last.stopped)
      run = "stopped";
    else if (last.failed || last.truncated)
      run = visible ? "partial" : "failed";
    else if (failedItemCount > 0)
      run = visible ? "partial" : "failed";
  }

  const receipt: MobileExecutionReceipt = input.delivery?.status ?? "idle";
  const partial = run === "partial";
  const canSend = !input.archived
    && !input.busy
    && !input.skillEvaluating
    && !input.skillInstalling
    && !input.draftRestoring
    && connection === "connected"
    && receipt !== "unknown"
    && input.hasDraft;

  let sendDisabledReasonKey: string | null = null;
  if (input.hasDraft && !canSend) {
    if (receipt === "unknown")
      sendDisabledReasonKey = "chat.executionDeliveryUnknown";
    else if (input.archived)
      sendDisabledReasonKey = "chat.archivedReadOnly";
    else if (input.draftRestoring)
      sendDisabledReasonKey = "chat.executionRestoring";
    else if (input.skillInstalling || input.skillEvaluating)
      sendDisabledReasonKey = "chat.executionSkillWait";
    else if (input.busy)
      sendDisabledReasonKey = "chat.executionBusy";
    else if (connection === "disconnected")
      sendDisabledReasonKey = "chat.executionSendOffline";
    else if (connection === "connecting")
      sendDisabledReasonKey = "chat.executionSendConnecting";
  }

  let statusTitleKey = "chat.executionReady";
  let statusDetailKey: string | null = null;
  if (connection === "disconnected") {
    statusTitleKey = hasContent ? "chat.executionOfflineCached" : "chat.executionOffline";
    statusDetailKey = hasContent ? "chat.executionOfflineCachedDetail" : "chat.executionOfflineDetail";
  }
  else if (connection === "connecting") {
    statusTitleKey = hasContent ? "chat.executionConnectingCached" : "chat.executionConnecting";
    statusDetailKey = "chat.executionConnectingDetail";
  }
  else if (run === "stopping") {
    statusTitleKey = "chat.executionStopping";
    statusDetailKey = "chat.executionStoppingDetail";
  }
  else if (stopFailed) {
    statusTitleKey = "chat.executionStopFailed";
    statusDetailKey = "chat.executionStopFailedDetail";
  }
  else if (freshness === "preview") {
    statusTitleKey = "chat.executionPreview";
    statusDetailKey = "chat.executionPreviewDetail";
  }
  else if (freshness === "loading") {
    statusTitleKey = "chat.executionLoading";
  }
  else if (freshness === "error") {
    statusTitleKey = "chat.executionError";
  }
  else if (freshness === "syncing") {
    statusTitleKey = "chat.executionSyncing";
    statusDetailKey = "chat.executionSyncingDetail";
  }
  else if (run === "partial") {
    statusTitleKey = "chat.executionPartial";
    statusDetailKey = "chat.executionPartialDetail";
  }
  else if (run === "failed") {
    statusTitleKey = "chat.executionFailed";
    statusDetailKey = "chat.executionFailedDetail";
  }
  else if (run === "stopped") {
    statusTitleKey = "chat.executionStopped";
    statusDetailKey = "chat.executionStoppedDetail";
  }
  else if (freshness === "caughtUp") {
    statusTitleKey = "chat.executionCaughtUp";
  }

  const retryScope: MobileExecutionPresentation["retryScope"] = last
    && !input.streaming
    && (last.failed || last.stopped || last.truncated)
    ? "confirmedFailed"
    : partial
      ? "detailsOnly"
      : "none";

  const showStatus = connection !== "connected"
    || freshness === "preview"
    || freshness === "syncing"
    || freshness === "error"
    || run !== "idle"
    || stopFailed;

  return {
    connection,
    freshness,
    run,
    receipt,
    caughtUp: freshness === "caughtUp",
    canSend,
    sendDisabledReasonKey,
    statusTitleKey,
    statusDetailKey,
    showStatus,
    showOfflineCache: connection !== "connected" && hasContent,
    approvalOffline: connection !== "connected",
    failedItemCount,
    partial,
    retryScope,
    stopFailed,
  };
}
