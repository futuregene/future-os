import type { CouncilChat, CouncilChatMessage } from "@future-os/remote-protocol";
import type { Words } from "./ui";

export const routesWork = (chat?: CouncilChat) => chat?.automatic === true && chat.routing === true;

export const routingNotice = (w: Words) => w(
  "主模型可能查阅当前范围内的工作记录和回复摘录。新建执行会话默认完全访问，无需逐次授权。",
  "The main model may consult work records and reply excerpts within the current scope. New workers default to full access without per-tool approval.",
);

// A saved message can outlive the model turn that dispatched it. Only the
// original request carries progress; assistant excerpts are not work state.
export function chatInProgress(message: CouncilChatMessage) {
  const phase = message.role === "user" ? message.workReturn?.phase : undefined;
  return phase ? phase === "queued" || phase === "running" : message.state === "pending";
}
