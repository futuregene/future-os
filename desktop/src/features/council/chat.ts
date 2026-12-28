import type { CouncilChatCard, CouncilChatMessage, CouncilChatQuote, CouncilMutation } from "@future-os/remote-protocol";
import type { MessageAttachment } from "@future-os/thread-projection";
import type { Detail } from "./navigation";
import type { Board } from "./useCouncil";
import { owner, questionFor } from "./navigation";
import { chatKey } from "./outbox";
import { canPreview } from "./proof";

export interface ChatDraft {
  text: string;
  projectId: string;
  quotes: CouncilChatQuote[];
  work: boolean;
  files?: MessageAttachment[];
}

export const emptyChat: ChatDraft = { text: "", projectId: "", quotes: [], work: false };

export function chatDraft(board: Board) {
  return (board.book.drafts.get(chatKey) as ChatDraft | undefined) ?? emptyChat;
}

// Keep the reference, not a copy of potentially private message history.
export function withQuote(board: Board, { id, revision, excerpt }: CouncilChatQuote): ChatDraft {
  const draft = chatDraft(board);
  return { ...draft, quotes: [...draft.quotes.filter(q => q.id !== id), { id, revision, excerpt }] };
}

export function chatMutation(board: Board, draft: ChatDraft): CouncilMutation {
  const { text, work, files } = draft;
  const projectId = draft.projectId || undefined;
  const quotes = draft.quotes.length ? draft.quotes : undefined;
  if (!work)
    return { op: "chat", revision: board.snapshot.chat!.revision, text, projectId, quotes };
  return {
    op: "submit",
    projectId,
    text,
    chatQuotes: quotes,
    intent: "delegate",
    phase: "implement",
    accept: "",
    ...(board.snapshot.workControl && { involvement: "delegate" }),
    ...(files?.length && { attachments: files.map(({ name, path, kind, temporary }) => ({ name, path, kind: kind ?? "file", temporary })) }),
  };
}

export function unique<T extends { id: string }>(rows: T[], id: string) {
  const matches = rows.filter(row => row.id === id);
  return id && matches.length === 1 ? matches[0] : undefined;
}

function matches(expected: string | number | undefined, actual: string | number | undefined) {
  return expected === undefined || expected === actual;
}

// A title is display text only. Do not fall back to a similar title, the
// newest artifact or the session's current question when an object moved.
export function cardPage(board: Board, card: CouncilChatCard): Detail | undefined {
  const { sessions, projects, entries, memories } = board.snapshot;
  const { id, kind, projectId, sessionId, revision, runId, buildId, artifactId } = card;
  if (board.problem || !id)
    return;
  switch (kind) {
    case "project": {
      const project = unique(projects, id);
      if (project && matches(projectId, id) && matches(revision, project.revision))
        return { kind, id };
      break;
    }
    case "session":
    case "brief": {
      const session = unique(sessions, kind === "session" ? id : sessionId ?? "");
      if (!session || !matches(sessionId, session.id) || !matches(runId, session.runId) || !matches(projectId, owner(board, session.id)?.id))
        return;
      if (kind === "session")
        return { kind, id };
      const question = questionFor(board, session);
      if (question?.question.id === id)
        return { kind: "review", questions: [question] };
      break;
    }
    case "work":
    case "result": {
      const entry = unique(entries, id);
      if (!entry || (entry.kind !== "work" && !(kind === "result" && entry.kind === "result"))
        || !matches(revision, entry.revision) || !matches(projectId, entry.projectId) || !matches(sessionId, entry.sessionId)
        || !matches(runId, entry.runId) || !matches(buildId, entry.buildId)) {
        return;
      }
      if (artifactId !== undefined && !entry.artifacts?.some(item => item.id === artifactId && canPreview(entry, item)))
        return;
      return { kind: "entry", entry, artifactId };
    }
    case "memory": {
      const memory = unique(memories, id);
      if (memory?.access === "shareable" && matches(revision, memory.revision) && matches(projectId, memory.projectId))
        return { kind, card };
      break;
    }
  }
}

export function originalRequest(card: CouncilChatCard, reply: CouncilChatMessage, messages: CouncilChatMessage[]) {
  if (card.kind !== "delegate" || reply.role !== "assistant" || reply.replyTo !== card.id || card.id.startsWith("entry:"))
    return;
  const original = unique(messages, card.id);
  if (original?.role === "user" && (!original.state || original.state === "sent") && reply.projectId === original.projectId && original.text.trim() && matches(card.projectId, original.projectId) && matches(card.revision, original.revision))
    return original;
}
