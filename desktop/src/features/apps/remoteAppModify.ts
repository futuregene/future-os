import type { MessageAttachment } from "@future-os/thread-projection";
import { deleteTempAttachment } from "../../integrations/storage/files";
import { prepareRemoteAppModify, uploadRemoteFile } from "../remote-peer/remotePeerClient";
import { sendRemotePrompt } from "../remote-peer/remotePromptOutbox";
import { QUEUED_SEND_POLICY } from "../remote-peer/remoteQueue";

/**
 * Send an in-app modification request to an app on a paired desktop.
 *
 * The host resolves where the request belongs (`prepare_app_modify`): the app
 * workspace, and the app's own bound conversation when its context is still
 * short enough to continue. Otherwise the message starts a new conversation in
 * that workspace. Attachments are staged on the host first, the same way the
 * remote composer uploads pasted images, and the prompt is handed to the
 * session's queue so a modification sent while the app's conversation is still
 * running waits its turn instead of being refused.
 */
export async function sendRemoteAppModify(
  desktopId: string,
  appId: string,
  prompt: string,
  attachments: MessageAttachment[] = [],
): Promise<void> {
  const target = await prepareRemoteAppModify(desktopId, appId);
  try {
    const uploads = [];
    for (const attachment of attachments) {
      uploads.push(await uploadRemoteFile({
        desktopId,
        path: attachment.path,
        name: attachment.name,
      }));
    }
    await sendRemotePrompt(desktopId, target.sessionId ?? "", {
      text: prompt,
      attachments: uploads,
      // An existing conversation already lives in the workspace; only a fresh
      // one needs the host's workspace id.
      workspaceId: target.sessionId ? null : target.workspace.id,
      freshModelId: null,
      freshThinkingLevel: null,
      busyPolicy: QUEUED_SEND_POLICY,
    });
  }
  finally {
    for (const attachment of attachments) {
      if (attachment.temporary)
        void deleteTempAttachment(attachment.path).catch(() => {});
    }
  }
}
