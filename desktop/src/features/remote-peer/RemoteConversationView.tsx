import type { AgentMessage } from "@future-os/thread-projection";
import type { ActivityTargetResolver } from "../agent/AgentActivityList";
import type { ChoiceCardQuestion } from "../agent/composer/choiceAnswer";
import type { ChoiceCardAnswer } from "../markdown/MarkdownContent";
import type { RemotePeer } from "./remotePeerClient";
import type { RemoteLiveReply } from "./remoteRunStreams";
import type { RemoteApproval } from "./useRemoteApprovals";
import { ArrowDown, Check, History, ReceiptText, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LeftPanelTitlebarToggle } from "../../components/layout/LeftPanelTitlebarToggle";
import { MachineBadge } from "../../components/layout/MachineBadge";
import { WorkspaceBadge } from "../../components/layout/WorkspaceBadge";
import { Button } from "../../components/ui/Button";
import { IconButton } from "../../components/ui/IconButton";
import { startWindowDrag } from "../../lib/windowDrag";
import { AiDisclaimer } from "../agent/composer/AiDisclaimer";
import { MessageBlock } from "../agent/MessageBlock";
import { QuestionNavControl } from "../agent/QuestionNavControl";
import { useComposerInset } from "../agent/useComposerInset";
import { useQuestionNav } from "../agent/useQuestionNav";
import { useStickyAutoScroll } from "../agent/useStickyAutoScroll";
import { ChoiceCardsProvider, useChoiceCardsEnabled } from "../markdown/ChoiceCardsContext";
import { PeerIconGlyph } from "./PeerIconGlyph";
import { peerBadgeText } from "./peerIcons";
import { peerHolderName } from "./peerStatus";
import { RemoteAttachmentProvider } from "./RemoteAttachmentOrigin";
import { foldLiveReply, markInFlightReply, stripRunCopies } from "./remoteLiveReplies";
import { setRemotePeerVisibleSession } from "./remotePeerClient";
import { fetchRemoteReplyProcess } from "./remoteProcess";
import { fetchRemoteReasoning } from "./remoteReasoning";
import { withRemoteRunNotices } from "./remoteRunNotices";
import { RemoteStandbyNotice } from "./RemoteStandbyNotice";
import { fetchRemoteToolTarget } from "./remoteToolTarget";

/**
 * What the transcript draws: the host's record, with the runs this client rebuilt
 * from their logs drawn *instead of* their copies in it.
 *
 * `liveReplies` carries both kinds of row — see `remoteLiveReplies` for the two
 * rules and when each applies — so the assembly lives here rather than in the
 * hook: it is a rendering decision, and everything downstream is the same
 * component a local conversation uses.
 */
function renderedTranscript(
  transcript: AgentMessage[],
  liveReplies: RemoteLiveReply[],
): AgentMessage[] {
  if (liveReplies.length === 0)
    return transcript;
  const rebuilt = new Set(
    liveReplies
      .filter(reply => reply.fromReplay && reply.message.runId)
      .map(reply => reply.message.runId as string),
  );
  let rows = stripRunCopies(transcript, rebuilt);
  for (const reply of liveReplies) {
    // A rebuilt reply stands in for the record's copy of the same run; one the
    // pushes only built half of is folded into that copy instead, so the two read
    // as the one reply they are. Its own host-reported reason travels with it:
    // the projection is not the record, so nothing else would supply one.
    const noted = withRemoteRunNotices([reply.message])[0] ?? reply.message;
    rows = reply.fromReplay ? [...rows, noted] : foldLiveReply(rows, noted);
  }
  return rows;
}

/**
 * A remote conversation: the session's transcript plus a composer that sends to
 * the host.
 *
 * The transcript is drawn by this app's own `MessageBlock`, over messages
 * projected by the shared projector (`entriesToMessages`). It used to render the
 * host's raw *entries*, one message each — and an entry is one event on that
 * host's journal, so a single reply arrived as a thinking entry, several tool
 * entries and a text entry, each with its own author line. On a real
 * conversation that is a column of "assistant", most of them empty.
 *
 * What the projector cannot supply is a tool call's target: the host's history
 * page is byte-budgeted and strips a shell call's arguments, so the row fetches
 * the one command it is missing when the reader opens it
 * (`resolveActivityTarget`).
 */
export function RemoteConversationView({
  approvals,
  approvalErrors,
  approvalPending,
  desktopId,
  composer,
  error,
  hasMore,
  inFlightRunId,
  leftPanelExpanded,
  liveReplies,
  loading,
  loadingOlder,
  messages,
  onContinueRun,
  onChoiceSelect,
  onChoiceDismiss,
  choiceSelectedIds,
  onDecideApproval,
  onFork,
  onLoadOlder,
  onOpenUsage,
  onRetry,
  onTakeControl,
  onToggleLeftPanel,
  olderHistoryFailed,
  peer,
  persistedEntryIds,
  streaming,
  title,
  workspaceName,
  sessionId,
  terminalAction,
  choiceCards,
  chrome = "full",
  selectiveEvents = true,
}: {
  approvals: RemoteApproval[];
  approvalErrors: Record<string, string>;
  approvalPending: string | null;
  /** The host this conversation lives on, for reads that address it. */
  desktopId: string;
  /**
   * Whether that machine draws `futureos-choice` cards (`useRemoteChoiceCards`).
   *
   * Omitted means "not known here": the transcript then draws what this machine's
   * own switch says, exactly as the rest of the app does.
   */
  choiceCards?: boolean;
  /**
   * The header's terminal toggle, when this host can run shells.
   *
   * Passed in rather than built here: the panel, its shortcut binding and its
   * state live at the shell (`AppShell`), exactly as they do for this machine's
   * own conversations, and the header is only where the button is drawn.
   */
  terminalAction?: React.ReactNode;
  composer: React.ReactNode;
  messages: AgentMessage[];
  /**
   * The replies this client is drawing on top of the host's record, oldest first.
   *
   * Each is the same `MessageBlock` and the same shape a local run's live reply
   * has, so a reader watching another machine answer sees what they would see
   * here: the text as it arrives, inline tool rows that resolve in place,
   * reasoning, and the elapsed timer. `fromReplay` says whether the reply was
   * rebuilt from the run's log — in which case the record's own copy of that run
   * is hidden, so the answer is drawn once — or built only from the pushes, which
   * are then folded into that copy.
   */
  liveReplies: RemoteLiveReply[];
  error: string | null;
  hasMore: boolean;
  /** The panel toggle, as on this app's own conversation header. */
  leftPanelExpanded: boolean;
  loading: boolean;
  loadingOlder: boolean;
  /**
   * Resume a failed run, on the host that stopped it.
   *
   * Offered only for a failed run, because that is the host's own precondition:
   * it refuses to continue anything that did not fail.
   */
  onContinueRun: (runId: string) => void;
  onDecideApproval: (approval: RemoteApproval, decision: "allow" | "deny") => void;
  /**
   * Branch the conversation at the turn that produced an assistant reply, and
   * open the child. `forkable` is false when that turn is not persisted on the
   * host yet, which the caller must report rather than send.
   */
  onFork: (sourceEntryId: string, forkable: boolean) => void;
  /**
   * Ask for the page above the loaded window.
   *
   * The press that asks for one lands on it (see `useQuestionNav`), so the reply
   * is what says the page has been fetched — hence the promise rather than a
   * fire-and-forget call.
   */
  onLoadOlder: () => Promise<unknown> | void;
  /** Whether the last older page read failed (see the timeline). */
  olderHistoryFailed: boolean;
  /** Open this conversation's account book (token usage and amount). */
  onOpenUsage: () => void;
  onRetry: () => void;
  /**
   * Ask the host to let this computer drive it again.
   *
   * Offered in the notice that explains why this conversation has stopped
   * answering: another paired device holds the machine, and the way back is the
   * same `takeover` command the device picker sends. Absent when there is no peer
   * to ask — the notice is not drawn then either.
   */
  onTakeControl?: () => Promise<unknown> | void;
  onToggleLeftPanel: () => void;
  peer: RemotePeer | undefined;
  /** The entry ids the host will accept as a stored record (see the timeline). */
  persistedEntryIds: ReadonlySet<string>;
  streaming: boolean;
  /**
   * The run the host says it is executing, if any (see `markInFlightReply`).
   *
   * The record cannot express this: its projection of an exchange is `complete`
   * or `failed`, so a page read mid-run hands the view a half-written reply that
   * looks finished. Naming the run is what lets the row be drawn as what it is.
   */
  inFlightRunId?: string | null;
  title: string;
  /**
   * The workspace this conversation works in, named as the rail names it.
   *
   * `null` for a chat conversation (whose row lives in the chat section) and
   * for a host too old to report the name: a qualifier the header cannot state
   * truthfully is left off rather than drawn as an id.
   */
  workspaceName: string | null;
  /** The conversation's session id on that host. */
  sessionId: string;
  /**
   * How much of the conversation's own frame to draw.
   *
   * `full` is the main window: the title bar with the machine badge, the composer
   * riding over the transcript. `read` is one cell of the Vibe panel, which draws
   * its own header and has no composer at all — so the view keeps the transcript and
   * puts the approvals that need an answer in a strip at its foot. The panel's rule
   * ("at most one editable element") rides on `read` mounting no composer, which is
   * why this is a chrome rather than a `showHeader` flag.
   */
  chrome?: "full" | "read";
  /**
   * Whether mounting this view narrows that host's event lane to this session.
   *
   * `true` is right for the main window: one conversation is on screen and the lane
   * is a bandwidth bargain for it. The panel shows **several** conversations of the
   * same host in a grid, and narrowing to one would starve the others — a cell whose
   * events were routed elsewhere silently stops updating. So the panel says `false`
   * and takes the wide lane, which is what a host with a grid open should send.
   */
  selectiveEvents?: boolean;
  /**
   * Row clicked on the trailing reply's `futureos-choice` card.
   *
   * Absent in the panel's reading cells and anywhere the composer cannot send:
   * the cards then stay read-only rather than inviting a click that writes
   * nothing, exactly as this app's own transcript does (`AgentThread`).
   */
  onChoiceSelect?: (optionId: string, card: ChoiceCardQuestion) => void;
  /**
   * Close the closing reply's card without answering it (§5.9.4): the host
   * clears its "waiting on your choice" flag and nothing is sent to its agent.
   *
   * Same gating as `onChoiceSelect` — offered only where the row is writable —
   * because it is a write on the host too, and one it refuses for a device that
   * does not hold control.
   */
  onChoiceDismiss?: () => void;
  /** The draft's picked ids, so the card marks the row the answer names. */
  choiceSelectedIds?: readonly string[];
}) {
  const { t } = useTranslation("remotePeer");
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  /**
   * Whether another paired device drives this machine, which is what closes every
   * write offered here.
   *
   * Read from `control` rather than from `peerHeld`: the fact that decides is the
   * host's own — it refuses this client's business commands with `superseded`
   * while someone else holds it — and the link being up or down this second is a
   * different question. A host too old to report `control` says nothing, and is
   * assumed to be its own, exactly as the rest of the app does.
   */
  const held = peer?.control === "standby";
  const holderName = held && peer ? peerHolderName(peer) : null;
  /**
   * One tool call's command or path, read from the host when a row is opened.
   *
   * A row asks for its own target — not the transcript for all of them — so a
   * conversation costs the page it opens on plus whatever the reader actually
   * looks at, which is the phone's own bargain. The read itself is cached and
   * deduplicated per call (`fetchRemoteToolTarget`), so re-opening a row, or a
   * reply that is drawn twice while it settles, is not a second request.
   */
  const resolveActivityTarget = useCallback<ActivityTargetResolver>(
    input => fetchRemoteToolTarget({ desktopId, sessionId, ...input }),
    [desktopId, sessionId],
  );
  /**
   * One reasoning block's text, read from the host when its row is opened.
   *
   * The same bargain one row over: the trimmed lane sends a reasoning row's
   * boundaries and not its body, so the row asks for the text the first time a
   * reader expands it. Gated on the host advertising `reasoning_fetch_v1`: a host
   * that predates the read would refuse it, and a row that offers an expansion
   * it cannot deliver is worse than one that stays the label it was.
   *
   * The capability list is read defensively for the same reason the peer is:
   * the handshake fields reach this view as decoded JSON, and a host older than
   * the list — or a peer row this client only partly knows — arrives without
   * one. An absent list is not an error to throw on; it is the same answer as a
   * list without the word, so the row stays its label.
   */
  const supportsReasoningFetch = peer?.features?.includes("reasoning_fetch_v1") === true;
  /**
   * The cards this transcript draws follow **that** machine's switch.
   *
   * Passed in by the caller (`useRemoteChoiceCards`), which reads that host's own
   * settings: the switch decides whether its agent is even taught the fence, so
   * the answer belongs to the host rather than to this machine's Settings. A
   * caller that has not read it gets this machine's own value — the rule the
   * markdown renderer applies everywhere else.
   */
  const localChoiceCards = useChoiceCardsEnabled();
  const drawChoiceCards = choiceCards ?? localChoiceCards;
  const onResolveReasoning = useCallback(
    (runId: string, index: number, settled?: boolean) =>
      fetchRemoteReasoning({ desktopId, sessionId, runId, index, settled }),
    [desktopId, sessionId],
  );
  const onResolveProcess = useCallback(
    (startOrdinal: number, endOrdinal: number) =>
      fetchRemoteReplyProcess({ desktopId, sessionId, startOrdinal, endOrdinal }),
    [desktopId, sessionId],
  );
  const transcript = useMemo(() => withRemoteRunNotices(messages), [messages]);
  /**
   * What is drawn: the record, plus the replies this client built itself.
   *
   * The viewport keys on what is actually drawn, so it settles when a reply's
   * text arrives or a run is rebuilt from its log.
   */
  const rendered = useMemo(
    () => markInFlightReply(renderedTranscript(transcript, liveReplies), inFlightRunId ?? null),
    [transcript, liveReplies, inFlightRunId],
  );

  /**
   * Say which conversation is on screen, so the backend can subscribe to that
   * one instead of to every conversation on the host (`selective_events_v1`).
   *
   * This view is the answer to the question — it is rendered exactly while a
   * conversation is being read, and it knows both the machine and the session —
   * and the cleanup is what puts the wide lane back when the reader leaves for
   * the list or another machine. The events it misses in the moment between two
   * subscriptions are the host's, not the transport's: `useRemoteTimeline`
   * re-reads the page whenever the conversation changes, which is what makes a
   * narrow lane safe to move.
   */
  useEffect(() => {
    if (!selectiveEvents)
      return;
    void setRemotePeerVisibleSession(desktopId, sessionId);
    return () => {
      void setRemotePeerVisibleSession(desktopId, null);
    };
  }, [desktopId, selectiveEvents, sessionId]);

  /**
   * The transcript's viewport: this app's own sticky auto-scroll.
   *
   * `useStickyAutoScroll` is the hook this app's own conversations use, and
   * reusing it is what makes a remote conversation behave like a conversation:
   *
   * - it **opens on the newest message** and follows the reply as it streams;
   * - it stops following the moment the reader scrolls up, so reading history is
   *   not a fight with the view, and offers "jump to latest" once they are far;
   * - it **restores the reading anchor when older history is prepended**, which is
   *   the part a plain scroll container gets wrong: `scrollTop` is measured from
   *   the top of the content, so growing the content above the reader throws them
   *   backwards exactly as they asked for more.
   *
   * The phone is the same shape by a different mechanism: its timeline is an
   * inverted list whose offset 0 is the newest message, and it holds a
   * `following` flag with the same rules. Same behaviour, same page size, one
   * implementation each — the frame is what is shared here, not the plumbing.
   */
  const scrollRef = useRef<HTMLDivElement>(null);
  const lastScrollTopRef = useRef(0);
  /**
   * Reaching the top asks for more history.
   *
   * The container comes from the event rather than from the ref, because that is
   * the element the reader scrolled: nothing here has a "no container" case to
   * guard, and a guard that cannot fire is a guard nothing can trust.
   *
   * Run *before* the hook settles the viewport, so it compares the positions the
   * reader produced rather than the ones the hook's own correction writes.
   */
  const loadOlderAtTop = useCallback((container: HTMLElement) => {
    const top = container.scrollTop;
    const previous = lastScrollTopRef.current;
    lastScrollTopRef.current = top;
    // An *upward* move to the top, so arriving there some other way (a short
    // transcript, a re-read, the anchor being restored) cannot start a chain of
    // loads.
    if (top <= 48 && previous > top && hasMore && !loadingOlder && !loading)
      onLoadOlder();
  }, [hasMore, loadingOlder, loading, onLoadOlder]);

  const { composerRef, composerHeight } = useComposerInset();
  const {
    handleScroll,
    scrollToLatest,
    showJumpToLatest,
    preserveViewport,
  } = useStickyAutoScroll({
    // The projected transcript, not the raw entries: this is what the view
    // renders, and a fetch that fills in a tool target re-settles the viewport
    // the same way a pushed message does.
    contentKey: rendered,
    followEnabled: !loading,
    // The viewport is per conversation. This view is rendered for whichever
    // remote conversation is open, and one of the frames it is drawn in (the vibe
    // cell, a panel) can hand it another conversation without remounting it —
    // where the previous transcript's scroll position and reading anchor would
    // otherwise land the new one on a historical message.
    resetKey: `${desktopId}:${sessionId}`,
    scrollRef,
  });

  // Question navigation: jump between user questions in the remote transcript.
  // The take-over callback disables the sticky auto-scroll so a jump is not
  // pulled back to the bottom by a streaming reply, matching local behaviour.
  const takeOverQuestionNavRef = useRef(() => {});
  useEffect(() => {
    takeOverQuestionNavRef.current = preserveViewport;
  }, [preserveViewport]);
  const {
    hasPrevious: hasPreviousQuestion,
    hasNext: hasNextQuestion,
    goToPrevious: goToPreviousQuestion,
    goToNext: goToNextQuestion,
  } = useQuestionNav({
    messages,
    scrollRef,
    onTakeOver: () => takeOverQuestionNavRef.current(),
    // The walk pages too: at the top of the loaded window the prompt above is in
    // the host's history, and that is where ↑ has to reach. The same request the
    // top-edge scroll makes (`loadOlderAtTop`), so a window too short to scroll
    // is not a window whose history is unreachable.
    hasOlderHistory: hasMore,
    loadingOlder,
    loadOlder: onLoadOlder,
  });

  return (
    <section className="flex h-full min-h-0 flex-col overflow-hidden bg-surface">
      {/* Same header row as this app's own conversation (`ThreadHeader`): the
          panel toggle and the title at the left, the conversation's own actions
          at the right, same height and padding — a remote conversation is a
          conversation, and its frame should not announce otherwise.
          `pr-14` reserves the collapsed right panel's corner, as there. */}
      {chrome === "full"
        ? (
            <header
              className="flex h-12 shrink-0 select-none items-center gap-2 border-b border-line-soft/40 pl-4 pr-14"
              onMouseDown={startWindowDrag}
            >
              <div className="mr-3 flex min-w-0 flex-1 items-center" data-tauri-drag-region>
                <LeftPanelTitlebarToggle expanded={leftPanelExpanded} onToggle={onToggleLeftPanel} />
                <div className="flex min-w-0 flex-1 items-center">
                  <div className="min-w-0 truncate text-sm font-semibold text-ink">{title}</div>
                  {/* Which computer this conversation is on. Always shown here — a
                remote conversation is on one that is *not* this one, so the
                badge is never the redundant "本机" — and named the way the
                rail names it: the host's own glyph and the user's label for
                it, with the id as the fallback while the peer list is still
                loading. */}
                  <MachineBadge
                    glyph={<PeerIconGlyph className="size-3.5" id={peer?.icon} />}
                    label={peer ? peerBadgeText(peer, peer.desktopId) : desktopId}
                    title={peer?.name ?? peer?.desktopId ?? desktopId}
                  />
                  {/* Which workspace on that machine: the same qualifier, in the
                same vocabulary the rail's workspace headings use, so a reader
                who came from a heading can see the conversation stayed in it. */}
                  {workspaceName ? <WorkspaceBadge name={workspaceName} /> : null}
                </div>
              </div>
              {/* The conversation's own account book, in the same place and the same
            shape as this app's own header. An icon rather than the amount: the
            header is for the conversation, and a figure that changes every turn
            draws the eye away from it. */}
              <div className="flex items-center gap-2">
                {terminalAction}
                <IconButton
                  aria-haspopup="dialog"
                  // The local header's own size and spacing (`ThreadHeader`): the button
                  // is one of the frame's fixed measurements, and a reader who moves
                  // between the two conversations sees the same control in the same
                  // place, at the same size.
                  className="size-8"
                  data-testid="remote-thread-usage"
                  icon={<ReceiptText className="size-4" />}
                  label={t("usageTitle")}
                  onClick={onOpenUsage}
                />
              </div>
            </header>
          )
        : null}

      {/* The transcript, and the band of controls over its foot.

The same two layers this app's own conversation uses (`AgentThread`):
          the transcript scrolls the full height of the frame and the composer
          rides *over* it behind a fade, rather than sitting under it behind a
          rule. That is the difference a reader notices first when the two
          conversations are put side by side — a hard edge under the last
          message reads as a second panel, not as one conversation. */}
      <div className="group relative min-h-0 flex-1 overflow-hidden">
        {/* The band over the transcript's top edge, and the two moments it
            speaks in: a page on its way (the reader asked for it, and the
            fetched rows take a moment to arrive), or a page that did not come —
            the same press, offered again.

            It used to be up whenever the host had more history, which made it
            permanent: a remote conversation opens on a window with earlier
            pages above it, so the pill sat over the first line of the
            transcript for as long as the window was open. Reading history is
            not something the reader needs told twice — scrolling up to the top
            asks for it, and ↑ fetches the page and lands on the prompt above —
            so what is left is the feedback a request needs. */}
        {loadingOlder || (olderHistoryFailed && hasMore)
          ? (
              <div className="pointer-events-none absolute inset-x-0 top-0 z-20 flex justify-center px-8 pt-5">
                <button
                  aria-busy={loadingOlder}
                  aria-label={t("loadOlder")}
                  className="pointer-events-auto flex animate-pop-in items-center gap-1.5 rounded-full border border-line-soft bg-surface px-3 py-1 text-xs text-ink-soft shadow-panel transition-colors hover:text-ink disabled:opacity-50"
                  disabled={loadingOlder}
                  onClick={onLoadOlder}
                  title={t("loadOlder")}
                  type="button"
                >
                  <History className="size-3.5" />
                  {loadingOlder ? t("loadingOlder") : t("loadOlderFailed")}
                </button>
              </div>
            )
          : null}

        <div
          className="floating-scrollbar h-full overflow-auto overscroll-none px-8 pt-6"
          data-chat-scroll="true"
          style={{ overflowAnchor: "none" }}
          // One handler for both jobs, in the order that matters: this decides
          // whether the reader is asking for older pages, then the hook settles
          // where the viewport should be.
          onScroll={(event) => {
            loadOlderAtTop(event.currentTarget);
            handleScroll();
          }}
          ref={scrollRef}
        >
          {/* The reading column, at the same width the local transcript uses:
              `max-w-4xl` here, the message list and the composer inside it
              settling on `max-w-3xl`. */}
          <div className="mx-auto w-full max-w-4xl">
            {loading
              ? <p className="text-center text-xs text-ink-muted">{t("loadingHistory")}</p>
              : null}

            {error
              ? (
                  <div className="mx-auto max-w-3xl rounded-md border border-danger-line bg-danger-soft px-3 py-2 text-sm text-danger">
                    <div>{error}</div>
                    <Button className="mt-2" onClick={onRetry} size="sm" variant="ghost">{t("retry")}</Button>
                  </div>
                )
              : null}

            {!loading && !error && rendered.length === 0
              ? <p className="text-center text-xs text-ink-muted">{t("emptyConversation")}</p>
              : null}

            {/* `space-y-5`, the spacing this app's own message list uses: the two
                transcripts put the same gap between turns. */}
            <div className="space-y-5">
              {/* Every attachment path in this transcript is a path on `desktopId` —
                  the host read those files, and the metadata records them as they
                  were there. The chip asks this machine to open them, which can
                  only fail, so each row says where they really are and the chip
                  fetches before it opens. Scoped to the rows, not the frame: only
                  the chip needs it. */}
              {rendered.map((message, index) => {
                /**
                 * Whether this turn may be acted on from here at all.
                 *
                 * Two halves. A turn is a settled point when it is not the one still
                 * being written — the reply in flight (a turn of its own) or, before its
                 * first frame, the reply the host is about to replace. Nothing it offers
                 * can be acted on: a fork branches at a settled turn, and the host answers
                 * one prompt at a time, so a Retry would be refused. A settled earlier
                 * turn keeps both, which is why this is per row and not a blanket
                 * `!streaming`.
                 *
                 * The other half is who may write: forking and continuing are both
                 * commands to the host, and a host another paired device drives refuses
                 * them with `superseded`. Offered-then-refused would put a transport
                 * refusal where the row simply should not offer it — the notice above the
                 * composer is where that state is explained.
                 */
                const writable = (index !== rendered.length - 1 || !streaming) && !held;
                /**
                 * The answer surface for *this* row, on the rule this app's own
                 * transcript uses: only the trailing reply's card answers the
                 * draft, and only once it has settled — a card still being
                 * written can be rewritten under the click, which would leave a
                 * chip describing a question no longer on screen (`MessageList`).
                 *
                 * `writable` is the other half: a host another device drives
                 * refuses this client's prompt, so the card must not offer a
                 * click whose message could not be sent.
                 */
                const choiceAnswer: ChoiceCardAnswer | undefined
                  = onChoiceSelect
                    && writable
                    && index === rendered.length - 1
                    && message.role === "assistant"
                    && message.status !== "streaming"
                    ? {
                        onDismiss: onChoiceDismiss,
                        onSelect: onChoiceSelect,
                        selectedIds: [...(choiceSelectedIds ?? [])],
                      }
                    : undefined;
                return (
                  <RemoteAttachmentProvider key={message.id} value={{ desktopId, sessionId }}>
                    <ChoiceCardsProvider value={drawChoiceCards}>
                      <MessageBlock
                        choiceAnswer={choiceAnswer}
                        dataMessageId={message.id}
                        hovered={hoveredId === message.id}
                        isLast={index === rendered.length - 1}
                        key={message.id}
                        // The host refuses to continue anything that did not fail, so the
                        // affordance appears exactly where it would be accepted — and it
                        // is addressed by the host's own run id.
                        onContinue={writable && message.status === "failed" && message.runId
                          ? () => onContinueRun(message.runId!)
                          : undefined}
                        onFork={writable ? () => forkAt(rendered, index, persistedEntryIds, onFork) : undefined}
                        onHover={setHoveredId}
                        onLeave={id => setHoveredId(current => (current === id ? null : current))}
                        // No status is stamped on: a reply's own status is what it is. The
                        // view used to mark the *last settled* reply "streaming" while the
                        // host reported a run in flight, which put a cursor on the previous
                        // answer and left the new one invisible.
                        message={message}
                        resolveActivityTarget={resolveActivityTarget}
                        onResolveReasoning={supportsReasoningFetch ? onResolveReasoning : undefined}
                        onResolveProcess={onResolveProcess}
                      />
                    </ChoiceCardsProvider>
                  </RemoteAttachmentProvider>
                );
              })}
            </div>
            {/* The footer's own height, reserved at the end of the transcript.
                The composer rides *over* the transcript behind a fade rather
                than sitting under it, so without this the last turn is drawn
                below the visible area and covered by the panel: the same inset
                this app's own conversation reserves for the same footer. It is
                inside the observed content, so the sticky viewport and the
                floating scrollbar settle when the composer grows. */}
            {chrome === "read" ? null : <div aria-hidden="true" style={{ height: composerHeight }} />}
          </div>
        </div>

        {chrome === "read" && approvals.length === 0
          ? null
          : (
              <div
                ref={composerRef}
                className={chrome === "read"
                  ? "pointer-events-none shrink-0 border-t border-line-soft/60 px-5 pb-3 pt-2"
                  : "pointer-events-none absolute inset-x-0 bottom-0 z-10 bg-linear-to-t from-surface from-80% to-transparent px-8 pb-5 pt-10"}
              >
                <div className="mx-auto flex w-full max-w-4xl flex-col gap-3">
                  {/* Why nothing here will go anywhere, before the cards that
                cannot be answered either: a decision the host is blocked on is
                the first thing the reader reaches for, and the sentence that
                says it is closed has to come before it, not after. Full chrome
                only — a panel cell has no composer and nothing to send. */}
                  {held && chrome === "full" && onTakeControl
                    ? <RemoteStandbyNotice holderName={holderName} onTakeControl={onTakeControl} />
                    : null}
                  {/* Approvals sit above the composer, not inside the transcript: they
                are a decision the user has to make now, and a card that scrolls
                away with history is a card that gets missed while the host waits.
                The same slot the local conversation gives them. */}
                  {approvals.map(approval => (
                    <div className="pointer-events-auto mx-auto w-full max-w-3xl" key={approval.id}>
                      <ApprovalCard
                        approval={approval}
                        error={approvalErrors[approval.id] ?? null}
                        held={held}
                        onDecide={onDecideApproval}
                        pending={approvalPending === approval.id}
                        peerName={peer ? peerBadgeText(peer, peer.desktopId) : ""}
                      />
                    </div>
                  ))}

                  {chrome === "read"
                    ? null
                    : (
                        <>
                          {/* Reading history is not a fight with the view: once the reader has
                scrolled away, following stops and this is how they come back. */}
                          <div className="mx-auto flex w-full max-w-3xl items-center justify-between gap-3">
                            {showJumpToLatest
                              ? (
                                  <button
                                    aria-label={t("jumpToLatest")}
                                    className="pointer-events-auto mx-auto flex items-center gap-1 rounded-full border border-line-soft bg-surface px-3 py-1 text-xs text-ink-soft shadow-panel transition-colors hover:text-ink"
                                    onClick={scrollToLatest}
                                    title={t("jumpToLatest")}
                                    type="button"
                                  >
                                    <ArrowDown className="size-3.5" />
                                    {t("jumpToLatest")}
                                  </button>
                                )
                              : <div />}
                            {/* The same corner this app's own conversation puts it in: a
                  remote transcript is read the same way, and a control that
                  moves between the two views is a control the reader has to
                  find twice. */}
                            <QuestionNavControl
                              hasNext={hasNextQuestion}
                              hasPrevious={hasPreviousQuestion}
                              onNext={goToNextQuestion}
                              onPrevious={goToPreviousQuestion}
                            />
                          </div>

                          {composer}
                          {composer ? <AiDisclaimer /> : null}
                        </>
                      )}
                </div>
              </div>
            )}
      </div>
    </section>
  );
}

/**
 * Branch at the turn a reply rests on.
 *
 * A reply is not itself a stored turn: the host forks at the *user* entry that
 * produced it, and only accepts an id from its own store. A turn that arrived as
 * a live push has an event id instead, which the host cannot resolve — that is
 * reported rather than sent, because sending it would fork at whatever happened
 * to share the name.
 */
function forkAt(
  messages: AgentMessage[],
  index: number,
  persistedEntryIds: ReadonlySet<string>,
  onFork: (sourceEntryId: string, forkable: boolean) => void,
): void {
  const message = messages[index];
  if (!message || message.role === "user")
    return;
  for (let i = index - 1; i >= 0; i -= 1) {
    const previous = messages[i]!;
    if (previous.role !== "user")
      continue;
    const sourceEntryId = previous.sourceEntryId;
    if (!sourceEntryId)
      return;
    onFork(sourceEntryId, persistedEntryIds.has(sourceEntryId));
    return;
  }
}

/**
 * A pending approval on the host.
 *
 * The card states where the tool will run, because the decision is easy to make
 * wrongly: "allow" on a card that does not name the machine reads as a local
 * action, and the whole point of this feature is that it is not.
 */
function ApprovalCard({
  approval,
  error,
  held,
  onDecide,
  pending,
  peerName,
}: {
  approval: RemoteApproval;
  error: string | null;
  /**
   * Another paired device drives the machine, so neither answer would reach it.
   *
   * The card stays: the decision is still owed, and hiding it would leave the
   * reader with a run that stopped for no stated reason. What changes is that the
   * buttons are closed with the reason beside them — the host would refuse this
   * command with `superseded`, and an error about a refusal is not the same
   * sentence as "someone else is at that computer".
   */
  held: boolean;
  onDecide: (approval: RemoteApproval, decision: "allow" | "deny") => void;
  pending: boolean;
  peerName: string;
}) {
  const { t } = useTranslation("remotePeer");
  return (
    // The local approval card's own frame (`ApprovalPrompt`): same border, same
    // radius, same padding and shadow, and the same button row — deny at the
    // left with its icon, allow at the right as the primary action, both at the
    // size the local card uses. The two cards answer the same question on the
    // same screen, so a reader should not be able to tell which machine the
    // tool runs on from the card's shape alone.
    <section className="rounded-lg border border-line bg-surface/95 p-4 shadow-panel backdrop-blur">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2">
          <span className="size-2 shrink-0 rounded-full bg-warning" />
          <h2 className="truncate text-base font-semibold text-ink">
            {approval.title || approval.toolName || t("approvalFallbackTitle")}
          </h2>
        </div>
      </div>
      {approval.summary
        ? (
            <pre className="mt-3 max-h-[33vh] overflow-auto whitespace-pre-wrap wrap-break-word rounded-md bg-surface-subtle p-3 text-xs leading-5 text-ink-soft">
              <code className="block min-w-0">{approval.summary}</code>
            </pre>
          )
        : null}
      {/* The one thing a remote approval has to say that a local one does not: the
          machine the tool will run on. "Allow" on a card that did not name it
          reads as a local action, and the whole point of this feature is that it
          is not. */}
      <div className="mt-3 text-xs leading-5 text-ink-muted">
        {t("runsOn", { name: peerName })}
        {approval.riskLevel ? ` · ${approval.riskLevel}` : ""}
      </div>
      {error ? <div className="mt-3 text-xs leading-5 text-danger">{error}</div> : null}
      {held ? <div className="mt-3 text-xs leading-5 text-warning">{t("heldApprovalBlocked")}</div> : null}
      <div className="mt-4 flex items-center justify-between gap-3">
        <Button
          className="shadow-xs"
          disabled={pending || held}
          leftIcon={<X className="size-3.5" />}
          onClick={() => onDecide(approval, "deny")}
          variant="toolbar"
        >
          {t("deny")}
        </Button>
        <div className="flex items-center gap-2">
          <Button
            className="shadow-xs"
            disabled={pending || held}
            leftIcon={<Check className="size-3.5" />}
            onClick={() => onDecide(approval, "allow")}
            variant="primary"
          >
            {t("allow")}
          </Button>
        </div>
      </div>
    </section>
  );
}
