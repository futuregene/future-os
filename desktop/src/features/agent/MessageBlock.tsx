import type { AgentMessage } from "@future-os/thread-projection";
import type { ChoiceCardAnswer } from "../markdown/MarkdownContent";
import type { ActivityTargetResolver } from "./AgentActivityList";
import type { ReplyBlock, StepSegment } from "./replyBlocks";
import type { ReasoningLoader } from "./ThinkingBlock";
import { splitChoiceAnswerEcho } from "@future-os/markdown";
import { GitBranch, RotateCcw, StepForward } from "lucide-react";
import { Fragment, memo, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { CopyButton } from "../../components/ui/CopyButton";
import { useCopyState } from "../../components/ui/useCopyState";
import { cn } from "../../lib/cn";
import { createImageGallery, ImageGalleryContext } from "../markdown/imageGallery";
import { STREAMED_BLOCK_CONTAINMENT } from "../markdown/LiveMarkdownContext";
import { MarkdownContent, StreamingMarkdownContent } from "../markdown/MarkdownContent";
import { AgentActivityLine, AgentActivityList } from "./AgentActivityList";
import { hasReplyMeta, isCompletedWithoutReply } from "./agentMessageFormatters";
import { MessageMeta } from "./MessageMeta";
import { AttachmentChip } from "./messages/AttachmentChip";
import { ChoiceAnswerTags } from "./messages/ChoiceAnswerTags";
import { splitCouncilPrompt } from "./messages/councilPrompt";
import { MessageFrame } from "./messages/MessageFrame";
import { CompactionDivider, StatusDivider } from "./messages/MessageStatus";
import { splitWorkerPrompts } from "./messages/parseWorkerReports";
import { splitTaskPrompt } from "./messages/taskEnvelope";
import { TaskPrompt } from "./messages/TaskPrompt";
import { WorkerAuthor, WorkerReports } from "./messages/WorkerReports";
import { PreviewSyncBadge } from "./PreviewSyncBadge";
import { buildReplyBlocks, replyCopyText, splitFinalAnswer } from "./replyBlocks";
import { ReplyProcess } from "./ReplyProcess";
import { ReplySteps } from "./ReplySteps";
import { ThinkingBlock } from "./ThinkingBlock";

interface MessageBlockProps {
  message: AgentMessage;
  /** Whether this row is the hovered one (single-owner state in MessageList). */
  hovered: boolean;
  /** Anchor for scroll restoration when an older page loads above this row. */
  dataMessageId?: string;
  /** Whether this is the last message in the thread. */
  isLast?: boolean;
  /**
   * The draft's answer to this reply's closing choice card. Only the thread's
   * last reply receives it (`MessageList`), which is what makes every earlier
   * card read-only (design §2).
   */
  choiceAnswer?: ChoiceCardAnswer;
  recoverySource?: AgentMessage | null;
  onContinue?: (message: AgentMessage) => void;
  onFork?: (message: AgentMessage) => void;
  onHover: (id: string) => void;
  onLeave: (id: string) => void;
  onRetry?: (message: AgentMessage, source: AgentMessage) => void;
  workspaceId?: string | null;
  workspacePath?: string | null;
  /**
   * Where a tool row's target comes from when it arrived without one.
   *
   * Only a remote transcript has this: a live local run carries its calls'
   * arguments, and the lean history page this app reads from another machine
   * does not, so those rows ask for the one they are missing when a reader opens
   * them (see `ActivityTargetResolver`). Unset everywhere else.
   */
  resolveActivityTarget?: ActivityTargetResolver;
  /**
   * Where a reasoning row's text comes from when it arrived without one.
   *
   * The same bargain one row over: the trimmed lane sends a reasoning block's
   * boundaries and not its body, so a row a reader opens asks for the text then
   * (`(runId, index)` — the block's position among the run's reasoning blocks).
   * Unset for a local run, whose reasoning is already here.
   */
  onResolveReasoning?: (runId: string, index: number, settled?: boolean) => Promise<string | null>;
  /** Fetch a server-folded reply's process blocks when the reader opens them. */
  onResolveProcess?: (startOrdinal: number, endOrdinal: number) => Promise<ReplyBlock[]>;
}

// Memoized: pushed streaming deltas re-render MessageList frequently and any hover
// change re-renders it too, but each row's props (message reference kept stable
// by patchMessage, stable callbacks) are unchanged for all but the affected rows,
// so a shallow-prop comparison skips re-rendering — and re-running their nested
// MarkdownContent — for every settled message.
export const MessageBlock = memo(MessageBlockImpl);

function MessageBlockImpl({
  message,
  hovered,
  dataMessageId,
  isLast,
  choiceAnswer,
  recoverySource,
  onContinue,
  onFork,
  onHover,
  onLeave,
  onRetry,
  onResolveReasoning,
  onResolveProcess,
  resolveActivityTarget,
  workspaceId,
  workspacePath,
}: MessageBlockProps) {
  const { t } = useTranslation("agent");
  const { copiedKey, copy } = useCopyState();
  // A settled reply keeps only the answer it ends on, with the work that
  // produced it folded into one row above it. Expansion is per reply.
  const [processExpanded, setProcessExpanded] = useState(false);
  const [processBlocks, setProcessBlocks] = useState<ReplyBlock[] | null>(null);
  const [processLoading, setProcessLoading] = useState(false);
  // Reasoning bodies are read when a row is opened (the trimmed lane sends the
  // boundaries only), so a segment maps back to its position among this reply's
  // reasoning blocks — the identity the host resolves the text by. Built from the
  // same slice list the rows are, so the two can never disagree.
  const reasoningIndex = useMemo(() => {
    const byId = new Map<string, number>();
    let index = 0;
    for (const segment of message.segments ?? []) {
      if (segment.kind === "thinking")
        byId.set(segment.id, index++);
    }
    return byId;
  }, [message.segments]);
  const resolveReasoning = useMemo<ReasoningLoader | undefined>(() => {
    if (!onResolveReasoning || !message.runId || reasoningIndex.size === 0)
      return undefined;
    const runId = message.runId;
    const settled = message.status !== "streaming";
    return (segmentId: string) => {
      const index = reasoningIndex.get(segmentId);
      return index === undefined
        ? Promise.resolve(null)
        : onResolveReasoning(runId, index, settled);
    };
  }, [message.runId, message.status, onResolveReasoning, reasoningIndex]);
  const isUser = message.role === "user";
  // An automatic Persistent Mode continuation is a real user-role prompt for
  // the model, but the reader never wrote it: draw a divider naming the round
  // instead of a user bubble carrying the harness's own `<persistent_round>`.
  const persistentAutoRound = isUser ? message.persistentAutoRound : undefined;
  // A server-folded reply carries the work behind it as counts and an ordinal
  // range, and that summary stays available while the run is still streaming:
  // the bounded first paint only carries the run's tail, so the record's fold is
  // the only place the earlier calls and reasoning are still reachable.
  const historyFold = !isUser && message.historyFold?.hasProcess
    ? message.historyFold
    : undefined;
  const loadProcess = () => {
    if (processBlocks !== null || processLoading || !historyFold || !onResolveProcess)
      return;
    setProcessLoading(true);
    void onResolveProcess(historyFold.startOrdinal, historyFold.endOrdinal)
      .then(blocks => setProcessBlocks(blocks))
      .catch(() => setProcessBlocks([]))
      .finally(() => setProcessLoading(false));
  };
  // A reply's pictures are one drawing even when its prose is split by tool
  // calls: the store spans every block this message renders, and the lightbox
  // pages across all of them. A user prompt keeps per-document galleries.
  const imageGallery = useMemo(() => createImageGallery(), []);
  // While the reply streams, the footer is pinned open and shows a live activity
  // indicator instead of the copy button; the copy button returns once it settles.
  const streaming = !isUser && message.status === "streaming";
  const noFinalReply = isCompletedWithoutReply(message);
  // Retry/Continue only make sense on the latest exchange — once a newer round has
  // started, recovering an earlier exchange would fork the conversation.
  //
  // The *reason* a reply stopped is not a gate: a failure, a user stop, a
  // truncated stream and a run a restart cut off all leave a reply worth
  // picking up from, and Continue only re-sends a prompt. Suppressing the row
  // for interrupted runs (to avoid racing an in-flight run after a GUI restart)
  // dates from the restart-auto-resume era, which #1355 retired: nothing is
  // resumed for the user any more, so this row is the only way back in.
  const canRecover = !isUser
    && isLast === true
    && (message.status === "failed" || message.stopped === true || message.truncated === true);
  // A local narrowed to the non-empty segment array (or null) so the render can
  // map over it without a non-null assertion.
  const segments = !isUser && message.segments && message.segments.length > 0 ? message.segments : null;
  // While streaming, only the LAST text/thinking segment is still growing —
  // mark it `live` so its code blocks skip re-highlighting on every delta
  // poll tick (O(block) per tick → O(n²) over the reply). Closed segments
  // keep full rendering. Once the run settles, `streaming` flips off and the
  // tail re-renders fully highlighted.
  const liveSegmentId = streaming && segments
    ? (() => {
        for (let index = segments.length - 1; index >= 0; index--) {
          const segment = segments[index]!;
          if (segment.kind === "text" || segment.kind === "thinking")
            return segment.id;
        }
        return null;
      })()
    : null;
  // The reply's rendered slices.
  const blocks = segments ? buildReplyBlocks(segments, streaming) : null;
  // Fold the work only once the reply settles: while it streams the reader is
  // watching it happen, and every live block stays on screen. A reply with no
  // prose of its own has no answer to isolate, so nothing folds.
  const folded = blocks && !streaming ? splitFinalAnswer(blocks) : null;
  const visibleBlocks = folded ? folded.answer : blocks;
  const hiddenWork = folded && folded.process.length > 0 ? folded.process : null;
  const hiddenSteps = hiddenWork ? replySteps(hiddenWork) : [];
  const hiddenTools = historyFold ? historyFold.toolCalls : hiddenSteps.reduce((total, segment) => segment.kind === "activity" ? total + (segment.item.count ?? 1) : total, 0);
  const hiddenThoughts = historyFold ? historyFold.thinking : hiddenSteps.filter(segment => segment.kind === "thinking").length;
  // The reply's final slice, whatever kind it is — what "this reply is still
  // being written" means for a reasoning block.
  const lastSegmentId = segments ? (segments[segments.length - 1]?.id ?? null) : null;
  // Plain-text payload for the copy button: joined text slices when the reply is
  // segmented, otherwise the raw content. Activity lines are excluded. While the
  // reading setting folds the work away, the button belongs to the answer it is
  // shown beside, so it copies that answer and not prose that came before it.
  // Shared with `thread.copyReply` (`⌘⌥C`) — see `replyCopyText`.
  const copyableText = replyCopyText({ content: message.content, segments: segments ?? undefined, status: message.status }, { fold: Boolean(folded) }).trim();
  // Built once and placed by role: the assistant's sits in the reply's own
  // footer, the user's goes to `MessageFrame`'s footer, outside their bubble.
  const copyControl = copyableText
    ? (
        <CopyButton
          // `will-change-[opacity]` keeps the button on its own compositor
          // layer at all times: WKWebView (tauri#12800 family) drops repaints
          // of in-flow content until a window resize, so hide/show — and the
          // fade, which is only safe because the compositor animates a
          // promoted layer's opacity — must never depend on a repaint. Do not
          // remove the will-change without re-testing stale-paint ghosts.
          className={cn(
            "will-change-[opacity] transition-opacity duration-200 focus-visible:pointer-events-auto focus-visible:opacity-100",
            hovered ? "opacity-100" : "pointer-events-none opacity-0",
          )}
          copied={copiedKey === "default"}
          onCopy={() => void copy(isUser ? message.content : copyableText)}
        />
      )
    : null;

  // The assistant's footer row is drawn for what it holds — the live indicator,
  // the copy button, the fork button, the `time · N tokens` stats, the stalled
  // and thinking badges. A settled reply holding none of them used to paint the
  // row anyway, leaving an empty line under the reply: the desktop half of the
  // blank card the phone drew as a lone "completed" label. The row is a
  // container, not a spacer, so with nothing to put in it it is not drawn.
  const footerHasContent = streaming
    || copyControl !== null
    || (onFork !== undefined && message.status !== "streaming")
    || hasReplyMeta(message);

  // An automatic Persistent Mode continuation draws as a divider, not a user bubble.
  if (persistentAutoRound) {
    return (
      <article className="flex justify-center">
        <div className="min-w-0 w-full max-w-3xl" data-message-id={dataMessageId}>
          <StatusDivider label={t("message.persistentAutoRound", { round: persistentAutoRound })} />
        </div>
      </article>
    );
  }

  // A reloaded compaction marker is a message carrying only a compaction
  // segment: render just the divider (no author header / bubble), matching the
  // inline divider the live path shows mid-reply.
  if (segments && segments.length === 1 && segments[0]!.kind === "compaction") {
    return (
      <article className="flex justify-center">
        <div className="min-w-0 w-full max-w-3xl" data-message-id={dataMessageId}>
          <CompactionDivider
            error={segments[0]!.error}
            status={segments[0]!.status}
            tokensAfter={segments[0]!.tokensAfter}
            tokensBefore={segments[0]!.tokensBefore}
            trigger={segments[0]!.trigger}
          />
        </div>
      </article>
    );
  }

  const attachments = message.attachments && message.attachments.length > 0
    ? (
        <div className={cn("mt-2 flex flex-wrap gap-1.5", isUser && "justify-end")}>
          {message.attachments.map(attachment => (
            <AttachmentChip key={`${message.id}:${attachment.path}`} attachment={attachment} />
          ))}
        </div>
      )
    : null;

  if (isUser) {
    const parts = splitWorkerPrompts(message.content);
    // The queue retained one attachment list and one message id. Keep them
    // unique, and keep the copy action tied to the original unsplit prompt.
    const attachmentIndex = parts.reduce((last, part, index) => part.reports ? last : index, 0);
    const frames = parts.map(({ content, reports, offset }, index) => {
      // A prompt that answers a choice card carries the card's printed sentence
      // (`choiceAnswerText`), and the bubble draws that sentence as a tag rather
      // than as prose the reader typed. It need not be at the head: the composer
      // writes the pill at the caret, so an answer picked mid-sentence lands inside
      // the words. The text is only classified, never rewritten — the copy button
      // still yields the sentence that was sent.
      const task = !reports && content ? splitTaskPrompt(content) : null;
      const promptEcho = !task && !reports && content ? splitChoiceAnswerEcho(content) : null;
      const promptProse = promptEcho?.echoes.length ? promptEcho.rest : content;
      const council = !task && !reports && promptProse ? splitCouncilPrompt(promptProse) : null;
      const userPrompt = !reports && (
        <>
          {promptEcho && promptEcho.echoes.length > 0 && (
            <ChoiceAnswerTags className={promptProse ? "mb-2" : undefined} echoes={promptEcho.echoes} />
          )}
          {task && <TaskPrompt task={task} workspaceId={workspaceId} />}
          {!task && promptProse && <MarkdownContent content={council?.task ?? promptProse} workspaceId={workspaceId} />}
          {council?.rest && <MarkdownContent content={council.rest} workspaceId={workspaceId} />}
          {council && (
            <details className="mt-2 border-t border-accent/20 pt-2">
              <summary className="cursor-pointer text-13 text-ink-muted hover:text-ink">{t("thread.councilInstructions.summary")}</summary>
              {council.sections.map(section => (
                <div className="mt-3" key={section.index}>
                  <div className="mb-1 font-semibold">{t(`thread.councilInstructions.${section.key}`)}</div>
                  <MarkdownContent content={section.markdown} workspaceId={workspaceId} />
                </div>
              ))}
            </details>
          )}
        </>
      );

      return (
        <MessageFrame
          key={offset}
          author={reports ? <WorkerAuthor /> : task ? t("thread.scheduledTask") : t(message.authorKey)}
          createdAt={message.createdAt}
          dataMessageId={parts.length === 1 ? dataMessageId : undefined}
          footer={index === parts.length - 1 ? copyControl : undefined}
          onEnter={() => onHover(message.id)}
          onLeave={() => onLeave(message.id)}
          role={reports ? "assistant" : "user"}
        >
          {reports ? <WorkerReports content={content} reports={reports} workspaceId={workspaceId} /> : userPrompt}
          {index === attachmentIndex && attachments}
        </MessageFrame>
      );
    });
    return frames.length === 1 ? frames[0] : <div className="space-y-4" data-message-id={dataMessageId}>{frames}</div>;
  }

  // One rendered slice of the reply.
  const renderBlocks = (list: readonly ReplyBlock[]) => list.map((block) => {
    const key = blockKey(block);
    const body = (
      <ReplyBlockBody
        block={block}
        choiceAnswer={choiceAnswer}
        lastSegmentId={lastSegmentId}
        liveSegmentId={liveSegmentId}
        message={message}
        resolveActivityTarget={resolveActivityTarget}
        resolveReasoning={resolveReasoning}
        streaming={streaming}
        workspaceId={workspaceId}
        workspacePath={workspacePath}
      />
    );
    return <Fragment key={key}>{body}</Fragment>;
  });

  const block = (
    <MessageFrame
      author={t(message.authorKey)}
      bodyClassName={streaming ? `**:data-[streamed-block]:${STREAMED_BLOCK_CONTAINMENT}` : undefined}
      createdAt={message.createdAt}
      dataMessageId={dataMessageId}
      onEnter={() => onHover(message.id)}
      onLeave={() => onLeave(message.id)}
      role="assistant"
    >
      {segments && visibleBlocks
        ? (
            <div className="space-y-3">
              {historyFold || hiddenWork
                ? (
                    <ReplyProcess
                      expanded={processExpanded}
                      thoughts={hiddenThoughts}
                      tools={hiddenTools}
                      onToggle={() => {
                        if (!processExpanded)
                          loadProcess();
                        setProcessExpanded(value => !value);
                      }}
                    >
                      {renderBlocks(processBlocks ?? hiddenWork ?? [])}
                      {processLoading ? <span className="text-xs text-ink-muted">…</span> : null}
                    </ReplyProcess>
                  )
                : null}
              {renderBlocks(visibleBlocks)}
            </div>
          )
        : message.content
          ? (
              <StreamingMarkdownContent
                choiceAnswer={choiceAnswer}
                content={message.content}
                workspaceId={workspaceId}
                live={streaming}
              />
            )
          : null}
      {attachments}
      {!segments && message.runId
        ? (
            <AgentActivityList
              items={message.activityItems}
              resolveTarget={resolveActivityTarget}
              runId={message.runId}
              workspacePath={workspacePath}
            />
          )
        : !segments
            ? (
                <AgentActivityList
                  items={message.activityItems}
                  resolveTarget={resolveActivityTarget}
                  workspacePath={workspacePath}
                />
              )
            : null}
      {message.terminationNotice || noFinalReply
        ? (
            <div className="mt-4">
              <StatusDivider
                label={noFinalReply ? t("thread.noFinalReply") : message.stopped ? t("thread.responseStopped") : (message.terminationTitle ?? t("thread.responseIncomplete"))}
                warning={!message.stopped && !noFinalReply}
              />
              {isLast === true && !message.stopped
                ? (
                    <p className={cn("mt-2 text-sm leading-6", message.stopped ? "text-ink-muted" : "text-ink-soft")}>
                      {noFinalReply ? t("thread.noFinalReplyDetail") : message.terminationNotice}
                    </p>
                  )
                : null}
            </div>
          )
        : null}
      {canRecover
        ? (
            <div className="mt-3 flex flex-wrap gap-2">
              {recoverySource && onRetry
                ? (
                    <button
                      className="inline-flex h-8 items-center gap-1.5 rounded-md border border-line bg-surface px-2.5 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                      onClick={() => onRetry(message, recoverySource)}
                      type="button"
                    >
                      <RotateCcw className="size-3.5" />
                      {t("message.retry")}
                    </button>
                  )
                : null}
              {onContinue
                ? (
                    <button
                      className="inline-flex h-8 items-center gap-1.5 rounded-md border border-line bg-surface px-2.5 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                      onClick={() => onContinue(message)}
                      type="button"
                    >
                      <StepForward className="size-3.5" />
                      {t("message.continue")}
                    </button>
                  )
                : null}
            </div>
          )
        : null}
      {footerHasContent
        ? (
            <div className="flex flex-wrap items-center gap-2 mt-3 justify-start">
              {streaming
                ? (
                    <StreamingIndicator
                      label={message.reconnecting
                        ? t("message.reconnecting", { attempt: message.reconnecting.attempt, maxRetries: message.reconnecting.maxRetries })
                        : t("message.generating")}
                      showLabel={Boolean(message.reconnecting)}
                    />
                  )
                : copyControl}
              {!streaming && onFork
                ? (
                    <button
                      className={cn(
                        "rounded p-1 text-ink-muted hover:text-ink will-change-[opacity] transition-opacity duration-200 focus-visible:pointer-events-auto focus-visible:opacity-100",
                        hovered ? "opacity-100" : "pointer-events-none opacity-0",
                      )}
                      onClick={() => onFork(message)}
                      title={t("message.fork")}
                      type="button"
                    >
                      <GitBranch className="size-3.5" />
                    </button>
                  )
                : null}
              <MessageMeta message={message} hovered={hovered} />
              {streaming && message.previewStalled
                ? <PreviewSyncBadge stall={message.previewStalled} />
                : null}
              {streaming && message.thinkingActive && !segments?.some(segment => segment.kind === "thinking")
                ? <span className="select-none text-xs text-ink-muted">{t("message.thinking")}</span>
                : null}
            </div>
          )
        : null}
    </MessageFrame>
  );
  return <ImageGalleryContext value={imageGallery}>{block}</ImageGalleryContext>;
}

/**
 * A stable key for a rendered reply block. A reply carries many same-kind
 * slices, so the key is the segment id the shared projection assigned — never
 * the kind.
 */
function blockKey(block: ReplyBlock): string {
  return block.kind === "steps" ? block.segments[0]!.id : block.segment.id;
}

/** Every step (reasoning or a settled call) a set of rendered blocks holds. */
function replySteps(blocks: readonly ReplyBlock[]): StepSegment[] {
  return blocks.flatMap((block) => {
    if (block.kind === "steps")
      return block.segments;
    return block.segment.kind === "activity" || block.segment.kind === "thinking" ? [block.segment] : [];
  });
}

/**
 * One rendered slice of a reply: folded steps, prose, reasoning, a compaction
 * divider or an activity line.
 */
function ReplyBlockBody({
  block,
  choiceAnswer,
  lastSegmentId,
  liveSegmentId,
  message,
  resolveActivityTarget,
  resolveReasoning,
  streaming,
  workspaceId,
  workspacePath,
}: {
  block: ReplyBlock;
  /** The thread's answer surface, on the last reply only (see `MessageBlockProps`). */
  choiceAnswer?: ChoiceCardAnswer;
  /** The reply's final slice, whatever it is: what "still streaming" means. */
  lastSegmentId: string | null;
  /** The slice a live text block is being written into, or null when settled. */
  liveSegmentId: string | null;
  message: AgentMessage;
  /** Where a tool row's target comes from when it arrived without one. */
  resolveActivityTarget?: ActivityTargetResolver;
  /** Where a reasoning row's text comes from when it arrived without one. */
  resolveReasoning?: ReasoningLoader;
  streaming: boolean;
  workspaceId?: string | null;
  workspacePath?: string | null;
}) {
  if (block.kind === "steps") {
    return (
      <ReplySteps
        resolveTarget={resolveActivityTarget}
        resolveReasoning={resolveReasoning}
        segments={block.segments}
        workspaceId={workspaceId}
        workspacePath={workspacePath}
        runId={message.runId}
      />
    );
  }
  const segment = block.segment;
  if (segment.kind === "text") {
    return (
      <StreamingMarkdownContent
        choiceAnswer={choiceAnswer}
        content={segment.text}
        live={segment.id === liveSegmentId}
        workspaceId={workspaceId}
      />
    );
  }
  if (segment.kind === "thinking") {
    return (
      <ThinkingBlock
        live={streaming && segment.id === lastSegmentId}
        text={segment.text}
        workspaceId={workspaceId}
        onLoad={resolveReasoning ? () => resolveReasoning(segment.id) : undefined}
      />
    );
  }
  if (segment.kind === "compaction") {
    return (
      <CompactionDivider
        error={segment.error}
        status={segment.status}
        tokensAfter={segment.tokensAfter}
        tokensBefore={segment.tokensBefore}
        trigger={segment.trigger}
      />
    );
  }
  return (
    <AgentActivityLine
      item={segment.item}
      resolveTarget={resolveActivityTarget}
      runId={message.runId}
      workspacePath={workspacePath}
    />
  );
}

/**
 * Live "generating" marker shown in place of the copy button while a reply
 * streams: a small amber dot with a pulsing ping halo (no brain icon — the
 * motion is the signal). Reconnect status also gets a visible label.
 */
function StreamingIndicator({ label, showLabel }: { label: string; showLabel: boolean }) {
  return (
    <div aria-label={label} className="flex items-center gap-2 px-1 py-1.5" role="status">
      <span className="relative flex size-2">
        <span className="absolute inline-flex size-full animate-ping rounded-full bg-generating opacity-75" />
        <span className="relative inline-flex size-2 rounded-full bg-generating" />
      </span>
      {showLabel ? <span className="text-xs text-ink-muted">{label}</span> : null}
    </div>
  );
}
