import type { AgentMessage } from "@future-os/thread-projection";
import type { RefObject } from "react";
import type { ChoiceCardAnswer } from "../markdown/MarkdownContent";
import type { ReplyBlock } from "./replyBlocks";
import type { VirtualMessageListHandle } from "./useVirtualExchanges";
import type { VirtualExchangeOptions } from "./virtualMessageList";
import { previousUserMessageBefore } from "@future-os/thread-projection";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MessageBlock } from "./MessageBlock";
import { newestReplyIndex } from "./messages/newestReply";
import { useVirtualExchanges } from "./useVirtualExchanges";
import { buildMessageExchanges } from "./virtualMessageList";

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
  /** Transcript scroll container; enables the mounted-window virtualizer. */
  scrollRef?: RefObject<HTMLElement | null>;
  /** Viewport/buffer and threshold parameters for exchange windowing. */
  virtualization?: VirtualExchangeOptions;
  /** Message ids that must stay mounted (search target, selection, etc.). */
  pinnedMessageIds?: readonly string[];
  /** Exchange containing this pending approval's run stays mounted. */
  activeApprovalRunId?: string | null;
  activeApprovalToolCallId?: string | null;
  /** Imperative virtualizer API for search and question navigation. */
  onVirtualHandle?: (handle: VirtualMessageListHandle | null) => void;
  /** Fetch a server-folded reply's process blocks when the reader opens them. */
  onResolveProcess?: (startOrdinal: number, endOrdinal: number) => Promise<ReplyBlock[]>;
}

/**
 * Renders the thread and owns which message is hovered. Hover lives in React
 * state instead of CSS `:hover` because WKWebView (Tauri on macOS) drops
 * hover-exit events and end-of-transition repaints, which left several rows'
 * controls painted at once. A single `hoveredId` guarantees at most one row
 * shows its controls: a lost `pointerleave` is corrected by the next row's
 * `pointerover`, and leaving the list clears it outright.
 */
export function MessageList({
  messages,
  onContinue,
  onFork,
  onRetry,
  workspaceId,
  workspacePath,
  spacing = "default",
  choiceAnswer,
  scrollRef,
  virtualization,
  pinnedMessageIds,
  activeApprovalRunId,
  activeApprovalToolCallId,
  onVirtualHandle,
  onResolveProcess,
}: MessageListProps) {
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const hideTimerRef = useRef<number | null>(null);
  const fallbackScrollRef = useRef<HTMLElement | null>(null);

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

  // Complete question/answer exchanges are the layout units for the mounted
  // window; the data array itself is untouched and still feeds copy and search.
  const exchanges = useMemo(() => buildMessageExchanges(messages), [messages]);
  const virtual = useVirtualExchanges({
    groups: exchanges,
    messages,
    scrollRef: scrollRef ?? fallbackScrollRef,
    spacing,
    options: virtualization,
    pinnedMessageIds,
    activeApprovalRunId,
    activeApprovalToolCallId,
    onHandle: onVirtualHandle,
  });

  const renderMessage = (message: AgentMessage, index: number) => {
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
        onResolveProcess={onResolveProcess}
      />
    );
  };

  if (!virtual.virtualized) {
    return (
      <div ref={virtual.listRef} className={spacing === "roomy" ? "space-y-8" : "space-y-5"} onPointerLeave={handleListLeave}>
        {messages.map((message, index) => renderMessage(message, index))}
      </div>
    );
  }

  const rowGap = `${virtual.rowGap}px`;
  return (
    <div
      ref={virtual.listRef}
      className="flex flex-col"
      data-virtualized="true"
      style={{ rowGap }}
      onPointerLeave={handleListLeave}
    >
      {virtual.topHeight > 0
        ? (
            <div
              aria-hidden="true"
              data-virtual-spacer="top"
              style={{ flexShrink: 0, height: `${virtual.topHeight}px` }}
            />
          )
        : null}
      {virtual.mountedGroups.map(group => (
        <div
          key={group.key}
          data-virtual-group={group.key}
          style={{ display: "flex", flexDirection: "column", flexShrink: 0, rowGap }}
        >
          {group.messageIds.map((_, offset) => {
            const index = group.start + offset;
            const message = messages[index];
            return message ? renderMessage(message, index) : null;
          })}
        </div>
      ))}
      {virtual.trailingDistance > 0 || virtual.bottomHeight > 0
        ? (
            <div
              aria-hidden="true"
              data-virtual-spacer="bottom"
              data-tail-distance={String(virtual.trailingDistance)}
              style={{ flexShrink: 0, height: `${virtual.bottomHeight}px` }}
            />
          )
        : null}
    </div>
  );
}
