import { Check, CircleAlert, Copy, GitBranch } from "lucide-react-native";
import { Fragment, memo, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import * as Clipboard from "expo-clipboard";
import { Pressable, Text, useWindowDimensions, View } from "react-native";
import { friendlyRunError, friendlyRunErrorTitle } from "../../../components/errorMessage";
import { MarkdownText } from "../../../components/MarkdownText";
import { createImageGallery, ImageGalleryContext } from "../../../components/imageGallery";
import { ChoiceCardAnswerProvider } from "../../../components/ChoiceCard";
import { splitChoiceAnswerEcho } from "@future-os/markdown";
import { canRecoverMessage } from "@future-os/remote-client/recovery";
import { useTheme } from "../../../theme/ThemeContext";
import { spacing } from "../../../theme/tokens";
import { Button } from "../../../components/Button";
import { useStyles } from "./messageStyles";
import type { ReasoningLoader, TimelineCardProps } from "./types";
import { RunIndicator, formatDuration } from "./messageUtils";
import { useCopyState } from "./useCopyState";
import { AttachmentChip } from "./AttachmentChip";
import { AttachmentImage } from "./AttachmentImage";
import { collapsedPromptHeight, isLongPrompt, promptPreview } from "./promptCollapse";
import { formatSentAt } from "./sentAt";
import { PromptReader } from "../components/PromptReader";
import { StatusDivider } from "./MessageStatus";
import { buildReplyBlocks, ProcessFold, ReplyBlockRow, splitFinalAnswer, type ReplyBlock } from "./ReplyBlocks";
import { ChoiceAnswerTags } from "./ChoiceAnswerTags";

/**
 * The key of a reply's last prose block — where its closing choice card lives.
 *
 * A `futureos-choice` fence is part of a text segment (the parser turns it into a
 * node inside that body), so the last text segment is the only block that can
 * hold the thread's final question. Nothing here means no block can answer.
 */
function lastProseKey(blocks: readonly ReplyBlock[]): string | null {
  for (let index = blocks.length - 1; index >= 0; index -= 1) {
    const block = blocks[index]!;
    if (block.kind === "segment" && block.segment.kind === "text")
      return block.segment.id;
  }
  return null;
}

function TimelineCardView({
  item,
  isLatestAssistant,
  choiceAnswer,
  onOpenAttachment,
  onOpenFile,
  onOpenSession,
  onRetry,
  onContinue,
  onFork,
  onResolveToolTarget,
  onResolveReasoning,
  onResolveProcess,
}: TimelineCardProps) {
  const styles = useStyles();
  const { colors, chat } = useTheme();
  // This reply's pictures, in the order it drew them. The full-screen viewer
  // steps through these (and wraps at both ends) instead of showing one picture
  // in isolation, so a reply with several is a sequence to read.
  const imageGallery = useMemo(() => createImageGallery(), []);
  const { t, i18n } = useTranslation();
  const { copied, copy } = useCopyState();
  // The reader's own window: a collapsed prompt's cap is bounded by it (see
  // `promptCollapse`), and a rotation has to recompute that bound.
  const { height: windowHeight } = useWindowDimensions();
  // One bubble per row, and only a user's own prompt is ever readable in full;
  // the state lives here rather than in a wrapper component so the row keeps
  // its memoized identity.
  const [promptOpen, setPromptOpen] = useState(false);
  // Expanded process of a server-folded first-paint reply (and its loading flag).
  const [processBlocks, setProcessBlocks] = useState<ReplyBlock[] | null>(null);
  const [processLoading, setProcessLoading] = useState(false);
  const historyFold = item.kind === "message" && item.role === "assistant" ? item.historyFold : undefined;
  const assistantMessage = item.kind === "message" && item.role === "assistant";
  // A server-folded reply keeps its summary reachable while the run is still
  // streaming: the bounded first paint carries only the tail, so the record's
  // fold is the only place the earlier calls and reasoning can be loaded from.
  const foldSummary = useMemo(
    () => assistantMessage && historyFold?.hasProcess
      ? { toolCalls: historyFold.toolCalls, thinking: historyFold.thinking }
      : undefined,
    [assistantMessage, historyFold],
  );
  const loadProcess = useMemo(() => {
    if (!foldSummary || !historyFold || !onResolveProcess) return undefined;
    return () => {
      if (processBlocks !== null || processLoading) return;
      setProcessLoading(true);
      void onResolveProcess(historyFold.startOrdinal, historyFold.endOrdinal)
        .then(segments => {
          const loaded = splitFinalAnswer(buildReplyBlocks(segments, false));
          setProcessBlocks(loaded.process.length > 0 ? loaded.process : loaded.answer);
        })
        .catch(error => {
          console.error("[mobile] folded process load failed", error);
          setProcessBlocks([]);
        })
        .finally(() => setProcessLoading(false));
    };
  }, [foldSummary, historyFold, onResolveProcess, processBlocks, processLoading]);
  // Reasoning bodies are fetched when a row is opened (the lean lanes send the
  // boundaries only), so this maps a segment back to its position among the
  // reply's reasoning blocks — the identity the host resolves the body by. Built
  // from the same slice list the blocks are, so the two can never disagree.
  const reasoningIndex = useMemo(() => {
    const byId = new Map<string, number>();
    if (item.kind !== "message") return byId;
    let index = 0;
    for (const segment of item.segments ?? []) {
      if (segment.kind === "thinking") byId.set(segment.id, index++);
    }
    return byId;
  }, [item]);
  // Only a settled reply's read is worth caching (see `resolveReasoning`): a
  // block still being written keeps growing, so the row asks again each time it
  // is opened.
  const resolveReasoning = useMemo<ReasoningLoader | undefined>(() => {
    if (!onResolveReasoning || item.kind !== "message") return undefined;
    const runId = item.runId;
    if (!runId || reasoningIndex.size === 0) return undefined;
    const settled = !item.streaming;
    return (segmentId: string) => {
      const index = reasoningIndex.get(segmentId);
      return index === undefined
        ? Promise.resolve(null)
        : onResolveReasoning(runId, index, settled);
    };
  }, [item, onResolveReasoning, reasoningIndex]);

  if (item.kind === "message") {
    // An automatic Persistent Mode continuation is a user-role prompt for the
    // model, not one the reader wrote: draw the round divider instead of a
    // user bubble carrying the harness's `<persistent_round>` text.
    if (item.role === "user" && item.persistentAutoRound) {
      return (
        <StatusDivider
          label={t("chat.persistentAutoRound", { round: item.persistentAutoRound })}
        />
      );
    }
    if (item.role === "assistant") {
      // Single "time · N tokens" line, joined like the desktop MessageMeta
      // footer (which renders `parts.join(" · ")`).
      const outputTokens = item.outputTokens ?? 0;
      const usage =
        outputTokens > 0
          ? t("chat.tokens", {
            formattedCount: new Intl.NumberFormat(i18n.language).format(outputTokens),
          })
          : null;
      const footerStats = [item.durationMs != null ? formatDuration(item.durationMs) : null, usage]
        .filter((part): part is string => !!part)
        .join(" · ");
      // A compaction-only message is a standalone divider (the agent replaced
      // summarized history with a marker) — render just the hairline rule, no
      // copy footer, mirroring the desktop's MessageBlock special case.
      const dividerOnly =
        !item.streaming && item.segments?.length === 1 && item.segments[0]?.kind === "compaction";
      const terminationNotice = item.stopped
        ? t("failure.userStopped")
        : item.failed
          ? friendlyRunError(item.error, t)
          : item.truncated
            ? t("failure.modelResponseError")
            : null;
      const canRecover = canRecoverMessage(item, isLatestAssistant ? item.id : null);
      const copyableText = item.text;
      // The reply's rendered slices.
      const blocks = buildReplyBlocks(item.segments ?? [], item.streaming);
      // This phone's reading setting: a reply that has settled keeps only the
      // answer it ends on, with the work that produced it folded into one row
      // above it. Nothing folds while the reply streams — the reader is
      // watching it happen — and a reply with no prose has no answer to
      // isolate, so it stays whole.
      const folded = !item.streaming && blocks.length > 0
        ? splitFinalAnswer(blocks)
        : null;
      const visibleBlocks = folded ? folded.answer : blocks;
      const hiddenWork = folded && folded.process.length > 0 ? folded.process : null;
      /**
       * Which block may answer a `futureos-choice` card (§2): the reply's **last**
       * prose block, and only on the thread's **last** reply once it has settled.
       * A card that the reply keeps writing after is history by the time the reader
       * reaches it, and a fence still arriving can gain rows under a finger — its
       * own closing question only exists once the reply stopped writing.
       */
      const liveChoiceKey = choiceAnswer && isLatestAssistant && !item.streaming
        ? lastProseKey(visibleBlocks)
        : null;
      // The copy button follows what the row shows: with the work folded away it
      // belongs to the answer, not to notes the reader cannot see.
      const copyPayload = folded
        ? folded.answer.flatMap(block => (block.kind === "segment" && block.segment.kind === "text" ? [block.segment.text] : [])).join("\n\n")
        : copyableText;
      // A row with nothing to draw draws nothing at all.
      //
      // The live lane materializes an accumulator for every run any frame names,
      // so a run that never wrote a word still becomes an item — and once it
      // settles with no prose, no slices, no clock, no token count and no
      // verdict, the only thing left is the footer's fallback label. That is the
      // card a reader saw sitting under a finished reply (2026-11-15): it said
      // "completed" and held nothing. Durable history never draws such a row
      // (`messageToItems` drops it for exactly this reason), so this renderer
      // must not invent one either. The condition is the projection's, restated
      // over an item: nothing visible, no stats, no outcome to report.
      // A slice paints only if it is more than blank prose; whitespace renders
      // nothing, so a card carrying only blank slices would still be a lone
      // footer. A folded-away process row is content too.
      const drawsVisibleBlock = visibleBlocks.some(block =>
        block.kind !== "segment" || block.segment.kind !== "text" || block.segment.text.trim().length > 0);
      const drawsNothing =
        item.streaming !== true
        && !dividerOnly
        && !terminationNotice
        && !canRecover
        && !(hiddenWork && hiddenWork.length > 0)
        && footerStats.length === 0
        && item.text.trim().length === 0
        && !drawsVisibleBlock;
      if (drawsNothing) return null;
      return (
        <ImageGalleryContext value={imageGallery}>
          <View style={styles.assistantMessage}>
          {item.segments && item.segments.length > 0 ? (
            <View style={styles.segmentList}>
              {foldSummary || hiddenWork
                ? (
                    <ProcessFold
                      blocks={processBlocks ?? hiddenWork ?? []}
                      foldSummary={foldSummary}
                      loading={processLoading}
                      onExpand={foldSummary && processBlocks === null ? loadProcess : undefined}
                      onOpenFile={onOpenFile}
                      onResolveToolTarget={onResolveToolTarget}
                      onResolveReasoning={resolveReasoning}
                    />
                  )
                : null}
              {visibleBlocks.map((block) => {
                const key = block.kind === "steps" ? block.segments[0]!.id : block.segment.id;
                const row = (
                  <ReplyBlockRow
                    block={block}
                    onOpenFile={onOpenFile}
                    replyStreaming={item.streaming}
                    onResolveToolTarget={onResolveToolTarget}
                    onResolveReasoning={resolveReasoning}
                    streaming={item.streaming && block.kind === "segment" && block.segment === item.segments?.at(-1)}
                  />
                );
                // Only this block's last card is answerable (`MarkdownText` picks
                // it out of the parsed nodes); every other card in the transcript
                // stays read-only.
                return key === liveChoiceKey && choiceAnswer
                  ? <ChoiceCardAnswerProvider key={key} value={choiceAnswer}>{row}</ChoiceCardAnswerProvider>
                  : <Fragment key={key}>{row}</Fragment>;
              })}
            </View>
          ) : item.text.trim().length > 0 ? (
            <ChoiceCardAnswerProvider value={liveChoiceKey ? choiceAnswer : undefined}>
              <MarkdownText
                onOpenFile={onOpenFile}
                onOpenSession={onOpenSession}
                text={item.text}
                streaming={item.streaming}
              />
            </ChoiceCardAnswerProvider>
          ) : null}
          {terminationNotice ? (
            <View style={styles.terminationNotice}>
              <StatusDivider
                label={
                  item.stopped ? t("chat.responseStopped") : friendlyRunErrorTitle(item.error, t)
                }
              />
              {isLatestAssistant && !item.stopped ? (
                <Text
                  selectable
                  style={[styles.terminationNoticeText, item.stopped && styles.stoppedNoticeText]}
                >
                  {terminationNotice}
                </Text>
              ) : null}
            </View>
          ) : null}
          {/* Desktop parity: the retry/continue row sits right below the bubble
              content, above the copy/stats footer. It asks nothing about *why*
              the reply stopped — see `canRecoverMessage`. */}
          {canRecover && (
            <View style={styles.recoveryRow}>
              <Button
                compact
                label={t("chat.retry")}
                onPress={() => onRetry?.(item)}
                variant="secondary"
              />
              <Button
                compact
                label={t("chat.continue")}
                onPress={() => onContinue?.(item)}
                variant="secondary"
              />
            </View>
          )}
          {dividerOnly ? null : item.streaming ? (
            // In-flight: the generating indicator occupies the same footer slot
            // the copy button uses once settled (desktop parity), so a streaming
            // reply never shows a copy button.
            <RunIndicator startedAt={item.startedAt} />
          ) : (
            <View style={styles.messageFooter}>
              {copyPayload.trim() ? (
                <Pressable
                  accessibilityLabel={t("chat.copyResponse")}
                  accessibilityRole="button"
                  hitSlop={8}
                  onPress={() => {
                    Clipboard.setStringAsync(copyPayload)
                      .then(() => copy())
                      .catch(() => { });
                  }}
                  style={styles.copyButton}
                >
                  {copied ? (
                    <Check color={colors.accent} size={15} />
                  ) : (
                    <Copy color={colors.inkMuted} size={15} />
                  )}
                </Pressable>
              ) : null}
              {onFork ? (
                <Pressable
                  accessibilityLabel={t("chat.fork")}
                  accessibilityRole="button"
                  hitSlop={8}
                  onPress={() => onFork(item)}
                  style={styles.copyButton}
                >
                  <GitBranch color={colors.inkMuted} size={15} />
                </Pressable>
              ) : null}
              <Text style={styles.messageDuration}>
                {footerStats || (item.stopped ? t("chat.responseStopped") : item.failed || item.truncated ? t("common.error") : t("chat.responseCompleted"))}
              </Text>
            </View>
          )}
          </View>
        </ImageGalleryContext>
      );
    }
    // A prompt of goal-sized prose (a multi-kilobyte envelope, a pasted log) is
    // taller than the phone's viewport, and a row that tall is not drawable in
    // this transcript: measured on a reporting device, such a bubble painted its
    // accent fill and none of its text, at any scroll position, and re-opening
    // the app recomputed the same blank row. The failure follows the row's
    // height rather than the words — the same prompt renders when it is clipped
    // — so the transcript keeps a short preview and the control below opens the
    // whole prompt in a reader of its own (see `promptCollapse` and
    // `PromptReader`). Expanding in place cannot be offered: that is the shape
    // that fails.
    //
    // What keeps the row small is the head, not the cap: the preview is budgeted
    // in *rendered* lines (`PROMPT_PREVIEW_LINES`), because a prompt is one
    // `Text` node however much it wraps to, and a single node of ~630 dp is what
    // the device dropped. The markdown pipeline stays — the preview is the
    // prompt as the reader wrote it, headings and fences included — it just
    // carries a few lines of it.
    const longPrompt = isLongPrompt(item.text);
    const preview = longPrompt ? promptPreview(item.text) : { head: item.text, truncated: false };
    // The question's own send time, on the desktop's clock reading. A bubble
    // this client minted carries the moment it handed the prompt over; a
    // durable row carries the journal's, so a re-open still says when it was
    // asked rather than when this phone read it.
    const sentAt = item.createdAt ? formatSentAt(item.createdAt, i18n.language) : "";
    // A prompt that answered a choice card carries the card's printed sentence
    // (§7), where a bracket sandwich among the reader's own words reads as prose
    // they typed rather than as a pick they made. It need not be at the head —
    // the desktop writes its pill at the caret, so an answer picked mid-sentence
    // lands inside the reader's own sentence — and the bubble draws it as a tag
    // wherever it sits. The words keep their order around it; only the drawing
    // changes, and the long-prompt preview above still measures the whole
    // prompt, so a collapsed one keeps its cap.
    const echo = item.text.trim().length > 0 ? splitChoiceAnswerEcho(preview.head) : null;
    const answers = echo && echo.echoes.length > 0 ? echo.echoes : null;
    const promptText = answers && echo ? echo.rest : preview.head;
    return (
      <View style={styles.userBlock}>
        {item.text.trim().length > 0 && (
          // The prompt renders through the same markdown pipeline as a reply (a
          // heading, list or code block the user typed now arrives formatted),
          // on the bubble's own tone because that fill is the accent colour.
          <View style={[
            styles.message,
            styles.userMessage,
            longPrompt
              ? [styles.promptCollapsed, { maxHeight: collapsedPromptHeight(chat.lineHeight, windowHeight) }]
              : null,
          ]}>
            {answers
              ? <ChoiceAnswerTags echoes={answers} style={promptText.trim().length > 0 ? { marginBottom: spacing.sm } : undefined} />
              : null}
            {promptText.trim().length > 0
              ? (
                  <MarkdownText
                    onOpenFile={onOpenFile}
                    onOpenSession={onOpenSession}
                    text={promptText}
                    tone="onAccent"
                  />
                )
              : null}
          </View>
        )}
        {longPrompt && item.text.trim().length > 0 && (
          <Pressable
            accessibilityLabel={t("chat.expandPrompt")}
            accessibilityRole="button"
            onPress={() => setPromptOpen(true)}
            style={styles.promptToggle}
          >
            <Text style={styles.promptToggleLabel}>{t("chat.expandPrompt")}</Text>
          </Pressable>
        )}
        {item.attachments && item.attachments.length > 0 && (
          <View style={styles.attachmentRow}>
            {item.attachments.map(attachment => (
              // A picture is drawn as itself (and opens the viewer); everything
              // else stays a named chip.
              attachment.kind === "image"
                ? (
                    <AttachmentImage
                      attachment={attachment}
                      key={`${item.id}:${attachment.path}`}
                      onOpen={onOpenAttachment ? () => onOpenAttachment(attachment) : undefined}
                    />
                  )
                : (
                    <AttachmentChip
                      attachment={attachment}
                      key={`${item.id}:${attachment.path}`}
                      onOpen={onOpenAttachment ? () => onOpenAttachment(attachment) : undefined}
                    />
                  )
            ))}
          </View>
        )}
        {longPrompt && (
          <PromptReader
            onClose={() => setPromptOpen(false)}
            text={item.text}
            visible={promptOpen}
          />
        )}
        {sentAt ? (
          // Right-aligned under the bubble, the mirror of a reply's footer: the
          // question is what the reader came for, its clock is the caption.
          <Text accessibilityLabel={t("chat.sentAt", { time: sentAt })} style={styles.sentAt}>
            {sentAt}
          </Text>
        ) : null}
      </View>
    );
  }

  if (item.kind === "notice") {
    const warning = item.tone === "warning";
    // Danger notices carry raw agent/relay error blobs — surface the friendly
    // classification, never the developer-oriented dump.
    const noticeText =
      item.text === "truncated"
        ? t("chat.truncated")
        : warning
          ? item.text
          : friendlyRunError(item.text, t);
    return (
      <View style={[styles.notice, warning ? styles.warningNotice : styles.dangerNotice]}>
        <CircleAlert color={warning ? colors.warning : colors.danger} size={17} />
        <Text style={[styles.noticeText, { color: warning ? colors.warning : colors.danger }]}>
          {noticeText}
        </Text>
      </View>
    );
  }

  // Approval items are rendered docked above the composer (see ChatScreen),
  // never inline in the transcript — so there is nothing to draw here.
  return null;
}

// Long conversations update the trailing streaming item frequently. Keep
// already-settled rows out of those renders; FlatList virtualization limits
// how many are mounted, while memoization limits work inside the mounted
// window.
export const TimelineCard = memo(TimelineCardView);
