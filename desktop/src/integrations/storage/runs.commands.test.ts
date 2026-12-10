import { beforeEach, describe, expect, it, vi } from "vitest";
import { dismissThreadChoice, stopThreads } from "./runs";

/**
 * The two run commands that act on a conversation rather than on a run id: a
 * reader who never opened the conversation has no run to name, so both of these
 * take thread ids and let the host decide what is actually running.
 *
 * They are thin wrappers, and that is why they are pinned by the wire contract: a
 * renamed command fails at runtime far from the caller, and the archive dialog's
 * "stop and archive" would silently leave the run going.
 */

const invokeMock = vi.fn<(cmd: string, args?: unknown) => Promise<unknown>>();

vi.mock("../tauri/invoke", () => ({
  invokeCommand: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(undefined);
});

describe("the conversation-level run commands", () => {
  it("dismisses an unanswered choice card by conversation", async () => {
    invokeMock.mockResolvedValueOnce(false);

    // `false` is the host's answer when there was no mark to clear — not an error.
    await expect(dismissThreadChoice("t-1")).resolves.toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("dismiss_thread_choice", { threadId: "t-1" });
  });

  it("stops everything still running in the named conversations", async () => {
    await stopThreads(["t-1", "t-2"]);

    expect(invokeMock).toHaveBeenCalledWith("stop_threads", { threadIds: ["t-1", "t-2"] });
  });
});
