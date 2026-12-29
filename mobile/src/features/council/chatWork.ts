import type { CouncilChat, CouncilChatMessage } from "@future-os/remote-protocol";
import type { Words } from "./ui";

export const routesWork = (chat?: CouncilChat) => chat?.automatic === true && chat.routing === true;

export const routingNotice = (w: Words) => w(
  "主模型可能查阅当前范围内的工作记录和回复摘录。",
  "The main model may consult work records and reply excerpts within the current scope.",
);

// A saved message can outlive the model turn that dispatched it. Only the
// original request carries progress; assistant excerpts are not work state.
export function chatInProgress(message: CouncilChatMessage) {
  const phase = message.role === "user" ? message.workReturn?.phase : undefined;
  return phase ? phase === "queued" || phase === "running" : message.state === "pending";
}
