import type { TimelineItem } from "../../../remote/types";
import { mobileExecutionPresentation, type MobileExecutionInput } from "../executionPresentation";

const user: TimelineItem = { id: "u1", kind: "message", role: "user", text: "question" };
const assistant = (over: Partial<Extract<TimelineItem, { kind: "message" }>> = {}): TimelineItem => ({
  id: "a1", kind: "message", role: "assistant", text: "answer", ...over,
} as TimelineItem);

function base(over: Partial<MobileExecutionInput> = {}) {
  return mobileExecutionPresentation({
    connectionLevel: "connected",
    desktopOnline: true,
    hasDraft: true,
    streaming: false,
    timelineItems: [user, assistant()],
    ...over,
  });
}

describe("mobile execution presentation", () => {
  test("keeps connection, freshness, run and receipt independent", () => {
    const offline = base({ connectionLevel: "disconnected", desktopOnline: false });
    expect(offline.connection).toBe("disconnected");
    expect(offline.freshness).toBe("cached");
    expect(offline.caughtUp).toBe(false);
    expect(offline.run).toBe("idle");
    expect(offline.receipt).toBe("idle");
    expect(offline.showOfflineCache).toBe(true);
    expect(offline.approvalOffline).toBe(true);
    expect(offline.canSend).toBe(false);
    expect(offline.sendDisabledReasonKey).toBe("chat.executionSendOffline");

    const unknown = base({ delivery: { commandId: "cmd-1", status: "unknown" } });
    expect(unknown.connection).toBe("connected");
    expect(unknown.freshness).toBe("caughtUp");
    expect(unknown.receipt).toBe("unknown");
    expect(unknown.canSend).toBe(false);
    expect(unknown.sendDisabledReasonKey).toBe("chat.executionDeliveryUnknown");
  });

  test("a preview or syncing lane is not caught up, and connecting cannot send", () => {
    const preview = base({ streaming: true });
    expect(preview.freshness).toBe("preview");
    expect(preview.caughtUp).toBe(false);
    expect(preview.run).toBe("running");
    expect(preview.statusTitleKey).toBe("chat.executionPreview");

    const syncing = base({ timelineSyncStatus: "syncing" });
    expect(syncing.freshness).toBe("syncing");
    expect(syncing.caughtUp).toBe(false);
    expect(syncing.statusTitleKey).toBe("chat.executionSyncing");
    expect(syncing.statusDetailKey).toBeNull();
    // The floating timeline notice already reports this wait. A second banner
    // above the composer would resize the transcript on every refresh.
    expect(syncing.showStatus).toBe(false);
    expect(base({ timelineSyncStatus: "retrying" }).showStatus).toBe(false);
    const partialSync = base({ timelineSyncStatus: "syncing", timelineItems: [assistant({ failed: true })] });
    expect(partialSync.showStatus).toBe(true);
    expect(partialSync.statusTitleKey).toBe("chat.executionPartial");

    const connecting = base({ connectionLevel: "connecting" });
    expect(connecting.connection).toBe("connecting");
    expect(connecting.freshness).toBe("cached");
    expect(connecting.canSend).toBe(false);
    expect(connecting.sendDisabledReasonKey).toBe("chat.executionSendConnecting");
  });

  test("stopping and stop failure are visible while the run stays running", () => {
    const stopping = base({ streaming: true, stopStatus: "requested" });
    expect(stopping.run).toBe("stopping");
    expect(stopping.statusTitleKey).toBe("chat.executionStopping");

    const failed = base({ streaming: true, stopStatus: "failed" });
    expect(failed.run).toBe("running");
    expect(failed.stopFailed).toBe(true);
    expect(failed.statusTitleKey).toBe("chat.executionStopFailed");
    expect(failed.statusDetailKey).toBeNull();
    const disconnected = base({ streaming: true, stopStatus: "failed", desktopOnline: false });
    expect(disconnected.statusTitleKey).toBe("chat.executionOfflineCached");
    expect(disconnected.statusDetailKey).toBe("chat.executionStopFailed");
  });

  test("partial completion counts failed tool rows and scopes retry", () => {
    const partial = base({
      timelineItems: [user, assistant({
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
    expect(partial.run).toBe("partial");
    expect(partial.partial).toBe(true);
    expect(partial.failedItemCount).toBe(2);
    expect(partial.statusTitleKey).toBe("chat.executionPartial");
    expect(partial.statusDetailKey).toBeNull();
    expect(partial.retryScope).toBe("detailsOnly");

    const confirmed = base({
      timelineItems: [user, assistant({ failed: true, text: "partial text" })],
    });
    expect(confirmed.run).toBe("partial");
    expect(confirmed.retryScope).toBe("confirmedFailed");

    const failedEmpty = base({
      timelineItems: [user, assistant({ failed: true, text: "" })],
    });
    expect(failedEmpty.run).toBe("failed");
    expect(failedEmpty.retryScope).toBe("confirmedFailed");
  });

  test("archived and busy keep their own disabled reasons", () => {
    expect(base({ archived: true }).sendDisabledReasonKey).toBe("chat.archivedReadOnly");
    expect(base({ busy: true }).sendDisabledReasonKey).toBe("chat.executionBusy");
    expect(base({ skillEvaluating: true }).sendDisabledReasonKey).toBe("chat.executionSkillWait");
    expect(base({ skillInstalling: true }).sendDisabledReasonKey).toBe("chat.executionSkillInstalling");
    expect(base({ hasDraft: false }).canSend).toBe(false);
  });
});
