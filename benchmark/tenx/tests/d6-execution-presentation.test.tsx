// @vitest-environment jsdom
import type { AgentMessage } from "@future-os/thread-projection";
import type { AgentConnectionState } from "../../../desktop/src/components/layout/AppShell";
import type { StoredApprovalRequest } from "../../../desktop/src/integrations/storage/types";
import type { ExecutionPresentationInput } from "../../../desktop/src/features/agent/executionPresentation";
import type { MobileExecutionInput } from "../../../mobile/src/features/chat/executionPresentation";
import type { TimelineItem } from "../../../mobile/src/remote/types";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { ApprovalPrompt } from "../../../desktop/src/features/agent/ApprovalPrompt";
import { executionPresentation } from "../../../desktop/src/features/agent/executionPresentation";
import { approvalDecisionDisabled } from "../../../mobile/src/components/approvalState";
import { mobileExecutionPresentation } from "../../../mobile/src/features/chat/executionPresentation";

vi.mock("../../../desktop/src/integrations/storage/runs", () => ({
  saveApprovalRule: vi.fn(async () => {}),
  saveApprovalRules: vi.fn(async () => {}),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const connected: AgentConnectionState = { readiness: "ready", status: "connected" };
const disconnected: AgentConnectionState = { error: "offline", kind: "agent_unavailable", status: "disconnected" };

const desktopUser: AgentMessage = { content: "question", id: "u1", role: "user", status: "complete" } as AgentMessage;
function desktopAssistant(over: Partial<AgentMessage> = {}): AgentMessage {
  return {
    content: "answer",
    id: "a1",
    role: "assistant",
    status: "complete",
    ...over,
  } as AgentMessage;
}

function desktop(over: Partial<ExecutionPresentationInput> = {}) {
  return executionPresentation({
    connection: connected,
    hasThread: true,
    isStreaming: false,
    loading: false,
    messages: [desktopUser, desktopAssistant()],
    ...over,
  });
}

const mobileUser: TimelineItem = { id: "u1", kind: "message", role: "user", text: "question" };
const mobileAssistant = (over: Partial<Extract<TimelineItem, { kind: "message" }>> = {}): TimelineItem => ({
  id: "a1",
  kind: "message",
  role: "assistant",
  text: "answer",
  ...over,
} as TimelineItem);

function mobile(over: Partial<MobileExecutionInput> = {}) {
  return mobileExecutionPresentation({
    connectionLevel: "connected",
    desktopOnline: true,
    hasDraft: true,
    streaming: false,
    timelineItems: [mobileUser, mobileAssistant()],
    ...over,
  });
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D6] ${JSON.stringify(payload)}`);
}

describe("D6 independent verification: execution state presentation", () => {
  it("keeps connection, freshness, run and receipt as independent fields", () => {
    const desktopOffline = desktop({ connection: disconnected });
    expect(desktopOffline).toMatchObject({
      connection: "disconnected",
      freshness: "cached",
      run: "idle",
      receipt: "idle",
      caughtUp: false,
      canSend: false,
      approvalOffline: true,
      showOfflineCache: true,
      sendDisabledReasonKey: "thread.execution.disabledOffline",
      statusTitleKey: "thread.execution.offlineCached",
    });

    const mobileOffline = mobile({ connectionLevel: "disconnected", desktopOnline: false });
    expect(mobileOffline).toMatchObject({
      connection: "disconnected",
      freshness: "cached",
      run: "idle",
      receipt: "idle",
      caughtUp: false,
      canSend: false,
      approvalOffline: true,
      showOfflineCache: true,
      sendDisabledReasonKey: "chat.executionSendOffline",
      statusTitleKey: "chat.executionOfflineCached",
    });

    // An unknown send receipt is distinct from connection and run state.
    const desktopUnknown = desktop({ receipt: "unknown" });
    expect(desktopUnknown).toMatchObject({
      connection: "connected",
      freshness: "caughtUp",
      run: "idle",
      receipt: "unknown",
    });
    const mobileUnknown = mobile({ delivery: { status: "unknown", commandId: "cmd-1" } });
    expect(mobileUnknown).toMatchObject({
      connection: "connected",
      freshness: "caughtUp",
      run: "idle",
      receipt: "unknown",
      caughtUp: true,
      canSend: false,
      sendDisabledReasonKey: "chat.executionDeliveryUnknown",
    });

    // Preview is never reported caught up; connecting is distinct from offline.
    expect(desktop({ isStreaming: true })).toMatchObject({
      freshness: "preview",
      run: "running",
      caughtUp: false,
      canSend: true,
      statusTitleKey: "thread.execution.preview",
    });
    expect(mobile({ streaming: true })).toMatchObject({
      freshness: "preview",
      run: "running",
      caughtUp: false,
      statusTitleKey: "chat.executionPreview",
    });
    expect(mobile({ timelineSyncStatus: "syncing" })).toMatchObject({
      freshness: "syncing",
      caughtUp: false,
      statusTitleKey: "chat.executionSyncing",
    });
    const desktopConnecting = desktop({ connection: { status: "checking" } });
    expect(desktopConnecting).toMatchObject({
      connection: "connecting",
      freshness: "cached",
      caughtUp: false,
      canSend: false,
      statusTitleKey: "thread.execution.connectingCached",
    });
    const mobileConnecting = mobile({ connectionLevel: "connecting" });
    expect(mobileConnecting).toMatchObject({
      connection: "connecting",
      freshness: "cached",
      caughtUp: false,
      canSend: false,
      sendDisabledReasonKey: "chat.executionSendConnecting",
      statusTitleKey: "chat.executionConnectingCached",
    });
  });

  it("surfaces stopping and failed stop while the run stays active", () => {
    expect(desktop({ isStreaming: true, stopState: "stopping" })).toMatchObject({
      run: "stopping",
      stopFailed: false,
      statusTitleKey: "thread.execution.stopping",
    });
    expect(desktop({ isStreaming: true, stopState: "stop-failed" })).toMatchObject({
      run: "running",
      stopFailed: true,
      statusTitleKey: "thread.execution.stopFailed",
    });
    expect(mobile({ streaming: true, stopStatus: "requested" })).toMatchObject({
      run: "stopping",
      statusTitleKey: "chat.executionStopping",
    });
    expect(mobile({ streaming: true, stopStatus: "failed" })).toMatchObject({
      run: "running",
      stopFailed: true,
      statusTitleKey: "chat.executionStopFailed",
    });
  });

  it("counts nested failed steps and limits retry to confirmed failures", () => {
    const desktopPartial = desktop({
      messages: [desktopUser, desktopAssistant({
        activityItems: [
          { id: "t1", kind: "shell", status: "failed" },
          { id: "g1", kind: "read", status: "completed", children: [{ id: "t2", kind: "read", status: "failed" }] },
        ] as AgentMessage["activityItems"],
      })],
    });
    expect(desktopPartial).toMatchObject({
      run: "partial",
      partial: true,
      failedItemCount: 2,
      retryScope: "detailsOnly",
      caughtUp: true,
      statusTitleKey: "thread.execution.partial",
    });
    expect(desktop({ messages: [desktopUser, desktopAssistant({ status: "failed", content: "partial text" })] }))
      .toMatchObject({ run: "partial", retryScope: "confirmedFailed" });
    expect(desktop({ messages: [desktopUser, desktopAssistant({ status: "failed", content: "" })] }))
      .toMatchObject({ run: "failed", retryScope: "confirmedFailed", statusTitleKey: "thread.execution.failed" });
    expect(desktop({ messages: [desktopUser, desktopAssistant({ stopped: true, content: "stopped" })] }))
      .toMatchObject({ run: "stopped", statusTitleKey: "thread.execution.stopped" });

    const mobilePartial = mobile({
      timelineItems: [mobileUser, mobileAssistant({
        segments: [
          { id: "s1", kind: "tool", tool: { complete: true, name: "shell", status: "failed" } },
          { id: "s2", kind: "tool", tool: {
            complete: true, name: "read", status: "completed",
            children: [{ complete: true, name: "read", status: "failed" }],
          } },
        ],
        text: "Partial result",
      })],
    });
    expect(mobilePartial).toMatchObject({
      run: "partial",
      partial: true,
      failedItemCount: 2,
      retryScope: "detailsOnly",
      statusTitleKey: "chat.executionPartial",
    });
    expect(mobile({ timelineItems: [mobileUser, mobileAssistant({ failed: true, text: "partial text" })] }))
      .toMatchObject({ run: "partial", retryScope: "confirmedFailed" });
    expect(mobile({ timelineItems: [mobileUser, mobileAssistant({ failed: true, text: "" })] }))
      .toMatchObject({ run: "failed", retryScope: "confirmedFailed", statusTitleKey: "chat.executionFailed" });

    metric({
      desktopPartial: { run: desktopPartial.run, failedItemCount: desktopPartial.failedItemCount, retryScope: desktopPartial.retryScope },
      mobilePartial: { run: mobilePartial.run, failedItemCount: mobilePartial.failedItemCount, retryScope: mobilePartial.retryScope },
    });
  });

  it("keeps distinct disabled reasons for offline, archived, loading, readonly and busy states", () => {
    expect(desktop({ archived: true }).sendDisabledReasonKey).toBe("thread.archivedReadOnly");
    expect(desktop({ loading: true }).sendDisabledReasonKey).toBe("thread.execution.disabledLoading");
    expect(desktop({ canContinue: false }).sendDisabledReasonKey).toBe("thread.historyReadonly");
    expect(desktop({ hasThread: false }).canSend).toBe(false);
    expect(mobile({ archived: true }).sendDisabledReasonKey).toBe("chat.archivedReadOnly");
    expect(mobile({ busy: true }).sendDisabledReasonKey).toBe("chat.executionBusy");
    expect(mobile({ skillEvaluating: true }).sendDisabledReasonKey).toBe("chat.executionSkillWait");
    expect(mobile({ draftRestoring: true }).sendDisabledReasonKey).toBe("chat.executionRestoring");
    expect(mobile({ hasDraft: false }).canSend).toBe(false);
  });

  it("locks offline approval decisions and keeps the request readable", async () => {
    expect(approvalDecisionDisabled(false, false, true)).toEqual({ approved: true, rejected: true });
    expect(approvalDecisionDisabled(false, false, false)).toEqual({ approved: false, rejected: false });

    const request = {
      id: "a1",
      threadId: "t1",
      kind: "shell_command",
      status: "pending",
      title: "Run a command",
      actionPayload: JSON.stringify({ category: "shell_command", command: "rm -rf build", tool: "shell" }),
      requestedAction: "shell_command",
      createdAt: 0,
      updatedAt: 0,
      reviewer: "",
      decisionScope: "",
      decisionSource: "",
      saveSuggestion: "",
    } as unknown as StoredApprovalRequest;
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    const onDecision = vi.fn(async () => {});
    const button = (label: string) => [...container.querySelectorAll("button")]
      .find(item => item.textContent?.includes(label)) as HTMLButtonElement;
    try {
      await act(async () => root.render(<ApprovalPrompt approval={request} offline onDecision={onDecision} />));
      expect(container.querySelector("pre")?.textContent).toContain("rm -rf build");
      expect(container.querySelector("[data-offline-hint]")?.textContent).toContain("Offline");
      expect(button("Allow once").disabled).toBe(true);
      expect(button("Deny").disabled).toBe(true);
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }));
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      });
      expect(onDecision).not.toHaveBeenCalled();

      await act(async () => root.render(<ApprovalPrompt approval={request} offline={false} onDecision={onDecision} />));
      expect(button("Allow once").disabled).toBe(false);
      await act(async () => button("Allow once").click());
      expect(onDecision).toHaveBeenCalledWith(expect.objectContaining({ id: "a1" }), "approved");
      metric({
        offlineApprovalButtonsDisabled: true,
        offlineApprovalKeyboardIgnored: true,
        mobileApprovalLockedOffline: approvalDecisionDisabled(false, false, true),
        reconnectedApprovalSubmits: onDecision.mock.calls.length,
      });
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});
