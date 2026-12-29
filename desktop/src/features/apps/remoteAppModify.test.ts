import { beforeEach, describe, expect, it, vi } from "vitest";
import { sendRemoteAppModify } from "./remoteAppModify";

const prepareRemoteAppModify = vi.fn();
const uploadRemoteFile = vi.fn();
const sendRemotePrompt = vi.fn();
const deleteTempAttachment = vi.fn(async (_path: string) => {});

vi.mock("../remote-peer/remotePeerClient", () => ({
  prepareRemoteAppModify: (...args: unknown[]) => prepareRemoteAppModify(...args),
  uploadRemoteFile: (...args: unknown[]) => uploadRemoteFile(...args),
}));
vi.mock("../remote-peer/remotePromptOutbox", () => ({
  sendRemotePrompt: (...args: unknown[]) => sendRemotePrompt(...args),
}));
vi.mock("../remote-peer/remoteQueue", () => ({ QUEUED_SEND_POLICY: "enqueue_coalescing" }));
vi.mock("../../integrations/storage/files", () => ({
  deleteTempAttachment: (path: string) => deleteTempAttachment(path),
}));

beforeEach(() => {
  prepareRemoteAppModify.mockReset();
  uploadRemoteFile.mockReset();
  sendRemotePrompt.mockReset();
  deleteTempAttachment.mockClear();
  sendRemotePrompt.mockResolvedValue({ sessionId: "sess-new", threadId: "thread-new" });
});

describe("sendRemoteAppModify", () => {
  it("continues the app's bound conversation when the host returns one", async () => {
    prepareRemoteAppModify.mockResolvedValue({
      workspace: { id: "ws-apps", name: "Apps", path: "/host/apps" },
      sessionId: "sess-existing",
      threadId: "thread-existing",
    });

    await sendRemoteAppModify("desktop_studio", "trade-os", "Make the header blue");

    expect(prepareRemoteAppModify).toHaveBeenCalledWith("desktop_studio", "trade-os");
    expect(sendRemotePrompt).toHaveBeenCalledWith("desktop_studio", "sess-existing", {
      text: "Make the header blue",
      attachments: [],
      workspaceId: null,
      freshModelId: null,
      freshThinkingLevel: null,
      busyPolicy: "enqueue_coalescing",
    });
  });

  it("starts a new conversation in the app workspace and stages attachments on the host", async () => {
    prepareRemoteAppModify.mockResolvedValue({
      workspace: { id: "ws-apps", name: "Apps", path: "/host/apps" },
      sessionId: null,
      threadId: null,
    });
    uploadRemoteFile.mockResolvedValue({ uploadId: "up-1", name: "shot.png", contentHash: "h1" });

    await sendRemoteAppModify("desktop_studio", "trade-os", "Use the screenshot", [
      { kind: "image", name: "shot.png", path: "/local/tmp/shot.png", temporary: true },
    ]);

    expect(uploadRemoteFile).toHaveBeenCalledWith({
      desktopId: "desktop_studio",
      path: "/local/tmp/shot.png",
      name: "shot.png",
    });
    expect(sendRemotePrompt).toHaveBeenCalledWith("desktop_studio", "", {
      text: "Use the screenshot",
      attachments: [{ uploadId: "up-1", name: "shot.png", contentHash: "h1" }],
      workspaceId: "ws-apps",
      freshModelId: null,
      freshThinkingLevel: null,
      busyPolicy: "enqueue_coalescing",
    });
    expect(deleteTempAttachment).toHaveBeenCalledWith("/local/tmp/shot.png");
  });

  it("does not send a prompt when the host cannot resolve the app workspace", async () => {
    prepareRemoteAppModify.mockRejectedValue(new Error("Unknown app: trade-os"));

    await expect(sendRemoteAppModify("desktop_studio", "trade-os", "Change it")).rejects.toThrow("Unknown app: trade-os");
    expect(sendRemotePrompt).not.toHaveBeenCalled();
  });

  it("cleans up local temporary attachments even when the prompt fails", async () => {
    prepareRemoteAppModify.mockResolvedValue({
      workspace: { id: "ws-apps", name: "Apps", path: "/host/apps" },
      sessionId: null,
      threadId: null,
    });
    uploadRemoteFile.mockResolvedValue({ uploadId: "up-1", name: "shot.png", contentHash: "h1" });
    sendRemotePrompt.mockRejectedValue(new Error("peer_not_connected"));

    await expect(sendRemoteAppModify("desktop_studio", "trade-os", "Use the screenshot", [
      { kind: "image", name: "shot.png", path: "/local/tmp/shot.png", temporary: true },
    ])).rejects.toThrow("peer_not_connected");
    expect(deleteTempAttachment).toHaveBeenCalledWith("/local/tmp/shot.png");
  });
});
