import type { AgentMessage } from "@future-os/thread-projection";
import type { ChoiceCardAnswer } from "../markdown/MarkdownContent";
import { previousUserMessageBefore } from "@future-os/thread-projection";
import { useCallback, useEffect, useRef, useState } from "react";
import { MessageBlock } from "./MessageBlock";
import { newestReplyIndex } from "./messages/newestReply";

/**
 * How long a row's controls linger after the pointer leaves it. Debounces the
 * hide so sweeping across the gap between rows (or briefly overshooting) doesn't
 * flicker — re-entering any row within the window cancels the pending hide.
 */
const HIDE_DELAY_MS = 200;

interface MessageListProps {
  messages: AgentMessage[];
  onContinue?: (message: AgentMessage) => void;
  onFork?: (message: AgentMessage) => void;
  onRetry?: (message: AgentMessage, source: AgentMessage) => void;
  workspaceId?: string | null;
  workspacePath?: string | null;
  /**
   * The gap between turns.
   *
   * `default` is the main window's rhythm. `roomy` is the Vibe panel's reading layer,
   * which is read from further away and has no composer band competing for the eye — the
   * panel asks for it so a long conversation does not read as a solid column.
   */
  spacing?: "default" | "roomy";
  /**
   * The draft's answer to the conversation's closing choice card (design §2),
   * handed to the **last** reply only — an earlier card's question is already
   * past, so letting it be picked again would make "which one am I answering"
   * unanswerable. Omitted by callers with no composer to write an answer into.
   */
  choiceAnswer?: ChoiceCardAnswer;
}

/**
 * Renders the thread and owns which message is hovered. Hover lives in React
 * state instead of CSS `:hover` because WKWebView (Tauri on macOS) drops
 * hover-exit events and end-of-transition repaints, which left several rows'
 * controls painted at once. A single `hoveredId` guarantees at most one row
 * shows its controls: a lost `pointerleave` is corrected by the next row's
 * `pointerover`, and leaving the list clears it outright.
 */
export function MessageList({ messages, onContinue, onFork, onRetry, workspaceId, workspacePath, spacing = "default", choiceAnswer }: MessageListProps) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const hideTimerRef = useRef<number | null>(null);

  const cancelPendingHide = useCallback(() => {
    if (hideTimerRef.current !== null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
  }, []);

  useEffect(() => cancelPendingHide, [cancelPendingHide]);

  const handleHover = useCallback((id: string) => {
    cancelPendingHide();
    setHoveredId(id);
  }, [cancelPendingHide]);

  // Clear only if this row is still the hovered one — a `pointerover` from the
  // next row may already have replaced it by the time the delay elapses.
  const handleLeave = useCallback((id: string) => {
    cancelPendingHide();
    hideTimerRef.current = window.setTimeout(() => {
      hideTimerRef.current = null;
      setHoveredId(current => (current === id ? null : current));
    }, HIDE_DELAY_MS);
  }, [cancelPendingHide]);

  const handleListLeave = useCallback(() => {
    cancelPendingHide();
    hideTimerRef.current = window.setTimeout(() => {
      hideTimerRef.current = null;
      setHoveredId(null);
    }, HIDE_DELAY_MS);
  }, [cancelPendingHide]);

  // Only the LAST message can be a recovery target — computing the previous
  // user message for every row is O(n²) and causes scroll jank during
  // streaming (every pushed delta rescans the whole list).
  const lastUserMessage = messages.length > 0
    ? previousUserMessageBefore(messages, messages.length - 1)
    : null;
  // The row a still-answerable choice card belongs to. Not the literal last row:
  // a compaction divider or a reply-less shell is drawn as a divider or a status
  // line, so letting it take the title leaves the reply above read-only while
  // nothing on screen follows it.
  const newestReply = newestReplyIndex(messages);

  return (
    <div className={spacing === "roomy" ? "space-y-8" : "space-y-5"} onPointerLeave={handleListLeave}>
      {messages.map((message, index) => {
        const isLast = index === messages.length - 1;
        const recoverySource = isLast ? lastUserMessage : null;
        // Only the trailing reply's closing card answers the draft, and only once
        // the reply has settled: a card still being written can be rewritten
        // under the click, which would leave a pill describing a question that is
        // no longer on screen.
        const answer = index === newestReply && message.status !== "streaming"
          ? choiceAnswer
          : undefined;
        return (
          <MessageBlock
            key={message.id}
            message={message}
            hovered={hoveredId === message.id}
            dataMessageId={message.id}
            isLast={isLast}
            choiceAnswer={answer}
            recoverySource={recoverySource}
            workspaceId={workspaceId}
            workspacePath={workspacePath}
            onContinue={onContinue}
            onFork={onFork}
            onHover={handleHover}
            onLeave={handleLeave}
            onRetry={onRetry}
          />
        );
      })}
    </div>
  );
}
