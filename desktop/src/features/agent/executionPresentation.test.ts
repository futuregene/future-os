import type { AgentMessage } from "@future-os/thread-projection";
import type { AgentConnectionState } from "../../components/layout/AppShell";
import type { ExecutionPresentationInput } from "./executionPresentation";
import { describe, expect, it } from "vitest";
import { executionPresentation } from "./executionPresentation";

const connected: AgentConnectionState = { readiness: "ready", status: "connected" };
const disconnected: AgentConnectionState = { error: "offline", kind: "agent_unavailable", status: "disconnected" };

const user: AgentMessage = { content: "question", id: "u1", role: "user", status: "complete" } as AgentMessage;
function assistant(over: Partial<AgentMessage> = {}): AgentMessage {
  return {
    content: "answer",
    id: "a1",
    role: "assistant",
    status: "complete",
    ...over,
  } as AgentMessage;
}

function base(over: Partial<ExecutionPresentationInput> = {}) {
  return executionPresentation({
    connection: connected,
    hasThread: true,
    isStreaming: false,
    loading: false,
    messages: [user, assistant()],
    ...over,
  });
}

describe("desktop execution presentation", () => {
  it("keeps connection, freshness, run and receipt independent", () => {
    const offline = base({ connection: disconnected });
    expect(offline.connection).toBe("disconnected");
    expect(offline.freshness).toBe("cached");
    expect(offline.caughtUp).toBe(false);
    expect(offline.run).toBe("idle");
    expect(offline.receipt).toBe("idle");
    expect(offline.showOfflineCache).toBe(true);
    expect(offline.approvalOffline).toBe(true);
    expect(offline.canSend).toBe(false);
    expect(offline.sendDisabledReasonKey).toBe("thread.execution.disabledOffline");
    expect(offline.statusTitleKey).toBe("thread.execution.offlineCached");

    const receipt = base({ receipt: "unknown" });
    expect(receipt.connection).toBe("connected");
    expect(receipt.freshness).toBe("caughtUp");
    expect(receipt.receipt).toBe("unknown");
    expect(receipt.run).toBe("idle");
  });

  it("never treats a preview as caught up and keeps connecting distinct from offline", () => {
    const preview = base({ isStreaming: true });
    expect(preview.freshness).toBe("preview");
    expect(preview.caughtUp).toBe(false);
    expect(preview.run).toBe("running");
    expect(preview.statusTitleKey).toBe("thread.execution.preview");
    expect(preview.canSend).toBe(true);

    const connecting = base({ connection: { status: "checking" } });
    expect(connecting.connection).toBe("connecting");
    expect(connecting.freshness).toBe("cached");
    expect(connecting.canSend).toBe(false);
    expect(connecting.statusTitleKey).toBe("thread.execution.connectingCached");
  });

  it("surfaces stopping and a failed stop without calling the run failed", () => {
    const stopping = base({ isStreaming: true, stopState: "stopping" });
    expect(stopping.run).toBe("stopping");
    expect(stopping.statusTitleKey).toBe("thread.execution.stopping");

    const failedStop = base({ isStreaming: true, stopState: "stop-failed" });
    expect(failedStop.run).toBe("running");
    expect(failedStop.stopFailed).toBe(true);
    expect(failedStop.statusTitleKey).toBe("thread.execution.stopFailed");
  });

  it("counts nested failed steps and keeps retry scoped", () => {
    const partial = base({
      messages: [user, assistant({
        activityItems: [
          { id: "t1", kind: "shell", status: "failed" },
          { id: "g1", kind: "read", status: "completed", children: [{ id: "t2", kind: "read", status: "failed" }] },
        ] as AgentMessage["activityItems"],
      })],
    });
    expect(partial.run).toBe("partial");
    expect(partial.partial).toBe(true);
    expect(partial.failedItemCount).toBe(2);
    expect(partial.retryScope).toBe("detailsOnly");

    const confirmed = base({ messages: [user, assistant({ status: "failed", content: "partial text" })] });
    expect(confirmed.run).toBe("partial");
    expect(confirmed.retryScope).toBe("confirmedFailed");

    const failedEmpty = base({ messages: [user, assistant({ status: "failed", content: "" })] });
    expect(failedEmpty.run).toBe("failed");
    expect(failedEmpty.retryScope).toBe("confirmedFailed");
  });

  it("disables sending for archived, loading and read-only history with distinct reasons", () => {
    expect(base({ archived: true }).sendDisabledReasonKey).toBe("thread.archivedReadOnly");
    expect(base({ loading: true }).sendDisabledReasonKey).toBe("thread.execution.disabledLoading");
    expect(base({ canContinue: false }).sendDisabledReasonKey).toBe("thread.historyReadonly");
    expect(base({ hasThread: false }).canSend).toBe(false);
  });
});
