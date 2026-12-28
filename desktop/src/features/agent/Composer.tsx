import type { MessageAttachment } from "@future-os/thread-projection";
import type { FormEvent, Ref } from "react";
import type { AgentModelOption } from "../../integrations/agent/agentClient";
import type { ApprovalTier } from "../../integrations/storage/appSettings";
import type { ChoiceAnswer, ChoiceCardQuestion } from "./composer/choiceAnswer";
import type { ApprovalChipTier } from "./composer/ComposerControls";
import type { ContextToolOption, MentionEditorHandle, SkillMentionOption } from "./MentionEditor";
import type { SessionMentionOption } from "./sessionMention";
import { fusionTask } from "@future-os/thread-projection";
import { Info, Paperclip, TriangleAlert, X } from "lucide-react";
import { memo, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { modelKey, modelOption } from "../../integrations/agent/agentClient";
import { useFusionAvailability } from "../../integrations/fusion/settings";
import { useSkillCatalog } from "../../integrations/skills/useSkillCatalog";
import { cn } from "../../lib/cn";
import { emitFutureEvent, onFutureEvent } from "../../lib/futureEvents";
import { useCommittedRef } from "../../lib/useCommittedRef";
import { useOperationLifetime } from "../../lib/useOperationLifetime";
import { useCommand } from "../keyboard/commands";
import { splitFileName } from "./attachments";
import { answerFromPick, answerOrNull } from "./composer/choiceAnswer";
import { ComposerControls } from "./composer/ComposerControls";
import { SessionModesControl } from "./composer/SessionModesControl";
import { useComposerAttachments } from "./composer/useComposerAttachments";
import { clearComposerDraft, loadComposerDraft, saveComposerDraft } from "./composerDraft";
import { createComposerHistoryCursor } from "./composerHistory";
import { MentionEditor } from "./MentionEditor";
import { SkillRecommendCard } from "./SkillRecommendCard";

export interface ComposerSendPayload {
  attachments: MessageAttachment[];
  content: string;
  /**
   * A new conversation's draft Computer Use opt-in, when its switch was turned
   * on before the first message. There is no agent session to write it to yet,
   * so the send carries it and the Host applies it to the session the prompt
   * creates, before the run starts. Absent on every other send.
   */
  computerUseEnabled?: boolean;
  multiAgentEnabled?: boolean;
  /**
   * The answer a `futureos-choice` card gave this message, when it came from one.
   *
   * `content` already reads `[question → answer]`, so a send works without this.
   * It travels anyway because the Agent keeps it with the accepted run, and that
   * copy is what lets a *waiting* row offer to change the pick before the run
   * reads it — the sentence names the chosen option but not the ones a reader
   * could still switch to (design `docs/design/choice-cards.zh-CN.md` §5.8).
   */
  choice?: ChoiceAnswer;
}

/**
 * What the transcript needs from the composer, and why it cannot do it itself.
 *
 * A `futureos-choice` card sits in a reply while its answer lives in this box
 * (the editor's pill) and in the conversation draft — both owned here. So the
 * card's click comes back through this handle: one writer, one value, and no
 * second copy of the answer to keep in step (design
 * `docs/design/choice-cards.zh-CN.md` §2).
 */
export interface ComposerHandle {
  /** Pick one row of a choice card: the same write the pill's own pencil makes. */
  selectChoice: (optionId: string, card: ChoiceCardQuestion) => void;
  /**
   * The card was closed without an answer (§5.9.4): the pill it may have left in
   * the editor goes with it, and so does the draft's copy — leaving a pill that
   * states an answer to a question the reader just dismissed would claim a reply
   * they never sent.
   */
  clearChoice: () => void;
}

/** Drag-over verdict for the drop zone. */
export type ComposerDragState = "accept" | "reject" | null;

/**
 * The draft a click on send carried while the context was being compacted.
 *
 * It is a snapshot on purpose: the send goes out with the words that were in the
 * box when the button was pressed, and only while the box still holds them (see
 * the release effect in `ComposerImpl`).
 */
interface HeldSend {
  text: string;
  attachments: readonly MessageAttachment[];
}

/** A skill recommendation shown above the composer (new-conversation first turn). */
export interface SkillRecommendationCard {
  name: string;
  description: string;
}

/**
 * Optional skill-recommendation wiring (new-conversation first turn only).
 * When present, submit is first routed through `onEvaluate`; a returned card
 * holds the draft until the user installs the skill, presses the card's
 * "send without it" button, or sends again (a plain send counts as the
 * latter).
 */
export interface SkillRecommendationProp {
  /** The card to show, or null. */
  card: SkillRecommendationCard | null;
  /**
   * Evaluate the draft for a recommendation. Resolve with the card to show
   * (submission is held), or null to submit normally. Never rejects.
   */
  onEvaluate: (draft: string) => Promise<SkillRecommendationCard | null>;
  /**
   * Install the recommended skill. Resolve true on success; the composer then
   * appends `/name` to the draft and sends. Resolve false to leave the card up.
   */
  onInstall: (skill: SkillRecommendationCard) => Promise<boolean>;
  /** Dismiss the card and send the original draft. */
  onDismiss: () => void;
}

interface ComposerProps {
  /**
   * Send the message. The composer hands the draft over and empties itself as
   * soon as this returns (the caller shows the message optimistically, so the
   * box must not keep a second copy of it). Resolve when the message is
   * accepted, not when the assistant finishes; rejecting restores the
   * submitted draft — unless the user typed something new in the meantime, in
   * which case their draft wins and the rejected message stays readable in the
   * conversation. New-conversation callers resolve once the prompt is staged
   * in its newly created thread.
   */
  onSend: (payload: ComposerSendPayload) => void | Promise<void>;
  className?: string;
  disabled?: boolean;
  /**
   * The send path cannot build a request yet: the new-conversation screen sets
   * it until the model catalogue arrives, because a send before that would fall
   * back to the Agent's default model instead of the one the screen shows.
   *
   * Deliberately not `disabled`: a locked editor swallows what the reader types
   * (that is exactly how the first message of a conversation used to disappear
   * after creating a workspace — nothing arrived, nothing was said, the draft
   * was simply gone). Here the editor stays editable and keeps the draft; only
   * submission is held, and the control row says what it is waiting for.
   */
  preparing?: boolean;
  /**
   * There is no model to send with: no account, and no provider the user
   * configured themselves.
   *
   * Not `preparing`: that state promises the wait will end (the catalogue is on
   * its way), and here nothing is coming until the reader does something. So the
   * button stays live — pressing it hands the click to `onSendBlocked`, which
   * opens the way out — and the draft stays in the box, because the one thing a
   * refusal must never do is eat the sentence that was just typed.
   */
  sendBlocked?: boolean;
  /** What pressing send means while `sendBlocked` (sign in / configure a model). */
  onSendBlocked?: () => void;
  modelId?: string;
  modelCatalog?: AgentModelOption[];
  modelOptions: AgentModelOption[];
  /** Escape the centered new-conversation scroll area. */
  portalModelMenu?: boolean;
  /**
   * Why the picker list is empty, to tailor its empty-state copy: nothing
   * loaded, everything the user turned off, or nothing configured at all (no
   * account and no provider of their own).
   */
  modelsEmptyReason?: "no_models" | "all_disabled" | "needs_login";
  onModelChange?: (modelId: string) => void;
  /** Open Settings → Models from the picker footer. */
  onOpenModels?: () => void;
  /**
   * One-time model-picker message rendered above the editor: the new-account
   * hint (a default model is already chosen) or the upgrade notice (other
   * platform models are hidden, not withdrawn). `null`/absent: nothing to say.
   */
  modelPickerHint?: { message: string } | null;
  onDismissModelPickerHint?: () => void;
  thinkingLevel?: string;
  onThinkingLevelChange?: (thinkingLevel: string) => void;
  approvalTier?: ApprovalChipTier;
  futureSessionStatus?: string;
  /**
   * Whether the account holds a live token-plan subscription (`null` = unknown,
   * nothing is locked). The model picker greys out catalogue entries the
   * platform reserves for subscribers.
   */
  subscriptionActive?: boolean | null;
  onChangeApprovalTier?: (value: ApprovalTier) => void;
  /**
   * A reply is streaming. Submission (button + Enter) does not send while it
   * streams, but the editor stays editable so the next message can be drafted
   * early. What the send button becomes then depends on the caller: with no send
   * queue it is the interrupt control (the old rule); with one (`onEnqueue`) it
   * asks whether to hold the draft in the queue or interrupt and send it now.
   * Keep this separate from `disabled`: `disabled` locks the editor, so folding
   * the streaming state into it would prevent that early drafting.
   */
  sending?: boolean;
  /** Interrupt the in-flight reply (only meaningful while `sending`). */
  onAbort?: () => void;
  /** Run a standalone compaction for the current conversation. */
  onCompactContext?: () => void | Promise<void>;
  /** A compaction reported by the agent is still running (survives reloads). */
  compactionInProgress?: boolean;
  /** First-turn skill recommendation (new-conversation only). */
  skillRecommendation?: SkillRecommendationProp;
  placeholder?: string;
  textareaClassName?: string;
  workspaceId?: string | null;
  /**
   * Conversations offered by the `#` menu, already ordered and with the current
   * conversation excluded (see `sessionMentionOptions`). Omit/empty to disable
   * the menu.
   */
  sessionMentions?: SessionMentionOption[];
  /**
   * Identifies the conversation whose unsent input (text, mentions, attachments)
   * this composer holds. The draft is scoped to this key in sessionStorage, so
   * switching conversations never carries content across; undefined disables
   * draft persistence (e.g. no active thread).
   */
  draftKey?: string;
  /**
   * Opt out of the built-in drag highlight and report the verdict to the parent
   * instead. Used where the composer is only the top of a larger card (e.g. the
   * new-conversation form has a footer bar below it): the parent draws the ring
   * around the whole card so the highlight isn't cut off at the composer's edge.
   */
  onDragStateChange?: (state: ComposerDragState) => void;
  /**
   * The panel's input layer: what its send key means when the draft is empty.
   *
   * The panel puts send on `⏎` — a remote control has no other key for it — and
   * that key is already the composer's own (`MentionEditor.onSubmit`, a fixed key
   * that stands down while an input method composes). So the panel does not add a
   * send command; it adds a meaning for the one case the editor had no answer
   * for: an empty draft closes the layer instead of doing nothing. Present only in
   * the input layer.
   */
  onEmptySubmit?: () => void;
  /**
   * Whether `@` / `/` / `#` may open their menus. Off in the panel's input layer:
   * a dictated sentence arrives as one run, and a popup over the transcript would
   * also take the next utterance's keys (`VIBE.md` §5.3).
   */
  triggers?: boolean;
  /**
   * How much of the control row to draw.
   *
   * `full` is the interactive row — model, thinking level, approval tier, attach —
   * which is what every other composer in the app has and keeps. `none` is the
   * panel's input layer: from a sofa those four are noise in the middle of a
   * sentence, so they move into the panel's menu (`VIBE.md` §5.6) and what stays on
   * screen is a read-only line the panel draws itself.
   */
  controls?: "full" | "none";
  /**
   * What a send means while this conversation's run is still in flight.
   *
   * The panel's answer is "keep it": the draft is handed over, cleared from the box,
   * and the panel queues it — one per conversation, handed back to the box when the
   * run ends, never sent by itself (`VIBE.md` §5.4). Returning `false` refuses the
   * hand-over (something is already queued) and the text **stays in the editor**,
   * which is the difference between "not now" and "lost".
   *
   * Absent everywhere else: there, a send during a run is simply not a send, and no
   * message is taken away from the reader.
   */
  /** The agent session whose Computer Use switch the modes control shows. */
  sessionId?: string;
  /**
   * New-conversation Computer Use opt-in. The new-conversation screen has no
   * agent session yet, so its composer edits the draft value here instead of
   * the session's; the first message carries it to the session it creates
   * (`ComposerSendPayload.computerUseEnabled`). Absent on every other composer.
   */
  draftComputerUse?: {
    multiAgentEnabled: boolean;
    onMultiAgentChange: (enabled: boolean) => void;
    enabled: boolean;
    onChange: (enabled: boolean) => void;
  };
  onQueue?: (payload: ComposerSendPayload) => boolean;
  /**
   * This conversation's send queue — the other answer to "a send while the run is
   * still going". The row itself belongs to the Agent (`agentQueue`); this is the
   * composer's own hand-over, not a queue held here.
   *
   * With this present, a send during a run is no longer refused: the send button
   * becomes a choice between holding the draft in the queue and interrupting the
   * run to send it now. Returning `false` keeps the draft in the editor (the
   * queue refused it), which is the difference between "not now" and "lost".
   */
  onEnqueue?: (payload: ComposerSendPayload) => boolean | void;
  /** How many messages this conversation is already holding for the run. */
  queueCount?: number;
  /**
   * The choice card's answer changed — a row clicked on the card, the pill's
   * pencil picking something else, its cross dropping the answer, or a cleared
   * draft. The transcript paints the card's marked rows from it; the draft and
   * the pill are written here, so this is only the echo the card needs.
   */
  onChoiceChange?: (answer: ChoiceAnswer | null) => void;
  ref?: Ref<ComposerHandle>;
}

function ComposerImpl({
  onSend,
  className,
  disabled,
  preparing,
  sendBlocked,
  onSendBlocked,
  modelId,
  modelOptions,
  portalModelMenu,
  modelCatalog = modelOptions,
  modelsEmptyReason,
  onModelChange,
  onOpenModels,
  modelPickerHint,
  onDismissModelPickerHint,
  thinkingLevel,
  onThinkingLevelChange,
  approvalTier,
  futureSessionStatus = "checking",
  subscriptionActive,
  onChangeApprovalTier,
  sending,
  onAbort,
  onCompactContext,
  compactionInProgress,
  skillRecommendation,
  placeholder,
  textareaClassName,
  workspaceId,
  sessionMentions,
  draftKey,
  onDragStateChange,
  onEmptySubmit,
  triggers = true,
  controls = "full",
  sessionId,
  draftComputerUse,
  onQueue,
  onEnqueue,
  queueCount = 0,
  onChoiceChange,
  ref,
}: ComposerProps) {
  const { t, i18n } = useTranslation("agent");
  // The editor is non-controlled (see MentionEditor); we only mirror its empty
  // state to enable/disable the send button.
  const [inputEmpty, setInputEmpty] = useState(true);
  // The send button's menu, while a run streams: hold the draft in the queue, or
  // interrupt the run and send it now (see `onEnqueue`).
  const [queueChoiceOpen, setQueueChoiceOpen] = useState(false);
  // An async onSend is in flight (see ComposerProps.onSend) — block re-submits
  // until it settles.
  const [sendPending, setSendPending] = useState(false);
  const [contextActionPending, setContextActionPending] = useState(false);
  const compactionPending = contextActionPending || compactionInProgress;
  // A send clicked while the context was compacting, waiting for the summary to
  // finish (`heldSendRef`) — the button reads busy and the control row says why
  // nothing has left yet.
  const [holdingSend, setHoldingSend] = useState(false);
  const heldSendRef = useRef<HeldSend | null>(null);
  // True while a recommend round-trip holds submission. Both a ref and a state:
  // the ref guards re-entrant submits synchronously (`submitValue` is called
  // from an event, not a render), the state drives the locked input + spinner
  // so the wait is visible instead of looking like a dead composer.
  const recommendPendingRef = useRef(false);
  const [recommendPending, setRecommendPending] = useState(false);
  // Tracks that the user already acted on the current card (install/dismiss),
  // so the follow-up send isn't blocked by the still-mounted card (the parent's
  // setState that clears it hasn't re-rendered yet).
  const cardHandledRef = useRef(false);
  // The draft text already sent to the recommender, so one draft is asked about
  // at most once (a repeat would spend a second call for the same message).
  const evaluatedDraftRef = useRef<string | null>(null);
  // True while the recommended skill is installing (disables the card buttons).
  const [installingSkill, setInstallingSkill] = useState(false);
  const editorRef = useRef<MentionEditorHandle | null>(null);
  // The draft's answer to this conversation's closing choice card (design §2):
  // the editor's pill and the card's marked row are views of this one value, and
  // the per-conversation draft is where it survives a reload.
  const [choice, setChoice] = useState<ChoiceAnswer | null>(null);
  const choiceRef = useCommittedRef(choice);
  // The transcript's mirror of the answer, read from callbacks and the draft
  // load effect — a committed ref keeps those dependency lists stable.
  const onChoiceChangeRef = useCommittedRef(onChoiceChange);
  const captureOperation = useOperationLifetime(draftKey);
  const { attachments, attachmentsRef, setAttachments, attachError, setAttachError, dragState, addAttachmentPaths, attachPastedFiles, attachNativeClipboardImage, handleAttachFiles, removeAttachment }
    = useComposerAttachments({ disabled, onDragStateChange, captureOperation });
  const sendStateRef = useCommittedRef({ disabled, sending, onSend, preparing });
  useEffect(() => {
    recommendPendingRef.current = false;
    evaluatedDraftRef.current = null;
    cardHandledRef.current = false;
    setRecommendPending(false);
    setInstallingSkill(false);
    setSendPending(false);
    setContextActionPending(false);
    setQueueChoiceOpen(false);
    // A hold belongs to the conversation it was clicked in: switching away from
    // it ends the wait without delivering (the draft stays where it was written).
    // Clearing the snapshot here rather than at the fence is what makes coming
    // back to this conversation later send nothing either.
    heldSendRef.current = null;
    setHoldingSend(false);
  }, [draftKey]);

  const fusionAvailable = useFusionAvailability();
  const contextTools = useMemo<ContextToolOption[]>(() => {
    const fusion = { id: "fusion", name: "/fusion", description: t("fusion.enableDescription"), searchText: "fusion 讨论 多模型 思考" };
    if (!onCompactContext || sending || compactionPending)
      return fusionAvailable ? [fusion] : [];
    return [...(fusionAvailable ? [fusion] : []), {
      id: "compact",
      name: t("composer.compactContext"),
      description: t("composer.compactContextDescription"),
      searchText: "compact compaction compress context 压缩 上下文",
    }];
  }, [compactionPending, onCompactContext, sending, t, fusionAvailable]);

  const catalog = useSkillCatalog();
  const skills = useMemo<SkillMentionOption[]>(() => {
    const useZh = i18n.language !== "en";
    const localized = new Map(catalog.catalogue.map(skill => [skill.id, skill]));
    return catalog.installed.map((skill) => {
      const nameZh = skill.nameZh || localized.get(skill.id)?.nameZh || null;
      const descriptionZh = skill.descriptionZh || localized.get(skill.id)?.descriptionZh || null;
      return {
        name: skill.name,
        description: useZh ? descriptionZh || skill.description : skill.description,
        nameZh,
        descriptionZh,
      };
    });
  }, [catalog, i18n.language]);

  // ── Per-conversation draft (sessionStorage, keyed by draftKey) ──────────────
  // Live mirrors so the persist path always reads current values regardless of
  // render timing (the editor text is read from the live DOM on save).
  const draftKeyRef = useCommittedRef(draftKey);
  // Last known editor text (getContent markdown) — a fallback for when the
  // editor ref is gone (e.g. reading during unmount).
  const lastTextRef = useRef("");
  // The markdown most recently restored from storage. Used to re-run the
  // skill-pill upgrade once the installed-skills list loads (a draft's `/name`
  // tokens can't become pills until the skills are known).
  const restoredTextRef = useRef("");
  // Set while applying a restore, so the attachments effect below doesn't
  // re-persist the just-loaded draft with values that haven't settled yet.
  const restoringRef = useRef(false);

  /**
   * Persist the draft: its text, its pending attachments and the answer the
   * closing choice card holds.
   *
   * The text is read with `getDraftContent()` — the answer's own pill left out,
   * because `choice` already carries it (a draft whose text repeated the answer
   * would rebuild it twice: once as text, once as the pill).
   *
   * `choiceOverride` exists because a pick writes the pill and the draft in the
   * same handler: the committed `choice` still holds the previous answer until
   * the next render, and a draft that lagged would come back stale on reload.
   */
  const saveDraft = useCallback((choiceOverride?: ChoiceAnswer | null) => {
    const key = draftKeyRef.current;
    if (!key)
      return;
    const text = editorRef.current ? editorRef.current.getDraftContent() : lastTextRef.current;
    lastTextRef.current = text;
    const answer = choiceOverride === undefined ? choiceRef.current : choiceOverride;
    saveComposerDraft(key, { attachments: attachmentsRef.current, choice: answer ?? undefined, text });
  }, [attachmentsRef, choiceRef, draftKeyRef]);

  /**
   * Put the answer in the editor and tell the transcript's card. The draft is the
   * caller's business: the draft load must not rewrite storage, and a clear that
   * leaves attachments behind persists through `saveDraft`.
   */
  const writeChoice = useCallback((rawNext: ChoiceAnswer | null) => {
    // Zero ticks is no answer (design §7, §5.2.1): the pill's whole job is to say
    // what was picked, and the transcript's card must stop marking rows for an
    // answer that no longer exists. One rule for the four entrances — a row on the
    // card, the pill's pencil, its cross, and the draft load.
    const next = answerOrNull(rawNext);
    setChoice(next);
    editorRef.current?.setChoice(next);
    onChoiceChangeRef.current?.(next);
  }, [onChoiceChangeRef]);

  /**
   * A row clicked on the thread's closing choice card. The same write the pill's
   * own pencil makes (`MentionEditor.pickChoice`); only the entrance differs.
   */
  const selectChoice = useCallback((optionId: string, card: ChoiceCardQuestion) => {
    // A locked editor (`disabled`) takes no content and its message could not be
    // sent anyway; `AgentThread` stops passing the answer surface there, so this
    // is the belt to those braces.
    if (disabled)
      return;
    const next = answerFromPick(choiceRef.current, card, optionId);
    writeChoice(next);
    saveDraft(next);
  }, [choiceRef, disabled, saveDraft, writeChoice]);

  /**
   * The pill's own pencil or cross (`MentionEditor`). The pill is already
   * rewritten there; this keeps the draft and the card's marked rows in step.
   */
  const handlePillChoiceChange = useCallback((next: ChoiceAnswer | null) => {
    writeChoice(next);
    saveDraft(next);
  }, [saveDraft, writeChoice]);

  /**
   * The card was closed without an answer (§5.9.4). Same two consumers as a pick
   * — the pill and the draft — written to "no answer", which is the state the
   * card's rows read to stop marking anything.
   */
  const clearChoice = useCallback(() => {
    writeChoice(null);
    saveDraft(null);
  }, [saveDraft, writeChoice]);

  useImperativeHandle(ref, () => ({ clearChoice, selectChoice }), [clearChoice, selectChoice]);

  const handleContextToolSelect = useCallback((toolId: string) => {
    if (toolId === "fusion") {
      const current = editorRef.current?.getContent() ?? "";
      editorRef.current?.restore(`/fusion ${fusionTask(current) ?? current}`);
      saveDraft();
      return;
    }
    if (toolId !== "compact" || !onCompactContext || compactionPending)
      return;
    const isCurrent = captureOperation();
    const result = onCompactContext();
    if (result) {
      setContextActionPending(true);
      result.catch(() => {}).finally(() => {
        if (isCurrent())
          setContextActionPending(false);
      });
    }
  }, [captureOperation, saveDraft, compactionPending, onCompactContext]);

  // Load this conversation's draft when it becomes active. Continuous saves
  // (editor onChange + the attachments effect) keep the outgoing conversation's
  // draft current, so switching in never needs to flush the previous one here.
  useEffect(() => {
    restoringRef.current = true;
    const draft = draftKey ? loadComposerDraft(draftKey) : null;
    const text = draft?.text ?? "";
    editorRef.current?.restore(text);
    lastTextRef.current = text;
    restoredTextRef.current = text;
    setAttachments(draft?.attachments ?? []);
    setAttachError(null);
    // The answer rides beside the text in its own field, so the pill is rebuilt
    // from it rather than read out of the text. Not persisted: this *is* the
    // stored draft.
    writeChoice(draft?.choice ?? null);
  }, [draftKey, setAttachError, setAttachments, writeChoice]);

  // The `/`-menu skills load after mount, so a freshly restored draft with a
  // `/name` token (e.g. the Skills page 「试试」 prefill) first renders as plain
  // text. Re-run the restore once skills arrive — but only while the editor
  // still holds the untouched restored text, so user edits are never clobbered.
  useEffect(() => {
    if (skills.length === 0)
      return;
    const current = editorRef.current?.getContent() ?? "";
    if (!restoredTextRef.current || current !== restoredTextRef.current)
      return;
    editorRef.current?.restore(restoredTextRef.current);
  }, [skills]);

  // Persist attachment edits (skip the restore-driven update, which the effect
  // above already loaded from storage).
  useEffect(() => {
    if (restoringRef.current) {
      restoringRef.current = false;
      return;
    }
    saveDraft();
  }, [attachments, saveDraft]);

  const activeModelId = modelId || (modelOptions[0] ? modelKey(modelOptions[0]) : "");
  const activeModel = modelOption(activeModelId, modelCatalog);
  // Whether the active model consumes images as vision (inline image blocks).
  // Images are always *accepted* now — a model that can't take them still gets
  // the file path and can read it with its tools — but when this is false the
  // attachment chip is flagged so the user knows the image may not be understood.
  // Unknown model (not in the catalog yet) → treat as vision-capable.
  const supportsImages = activeModel ? activeModel.supportsImages !== false : true;
  const supportsAudio = activeModel ? activeModel.supportsAudio !== false : true;
  const supportsVideo = activeModel ? activeModel.supportsVideo !== false : true;
  // The file tree's "attach to context" action inserts a mention pill into the
  // active thread's composer. editorRef is stable, so subscribe once.
  useEffect(() => onFutureEvent("attach-file-to-context", (detail) => {
    editorRef.current?.insertMention(detail);
  }), []);

  // The terminal panel asks for the caret when it collapses: the panel is gone
  // from the layout, so leaving focus on a hidden terminal would swallow the
  // next keystrokes. Declined while this composer cannot hold a caret
  // (`disabled` is a contentEditable=false editor).
  useEffect(() => onFutureEvent("focus-composer", () => {
    if (!disabled)
      editorRef.current?.focus();
  }), [disabled]);

  // Settings → Keyboard: "focus the composer" puts the caret back where typing
  // goes. Registered by the composer itself for the same reason the event above
  // is answered here — only this component knows whether it can hold a caret.
  useCommand("composer.focus", () => editorRef.current?.focus(), !disabled);
  // The paperclip from the keyboard. Same handler as the button, so a file
  // picked either way goes through the same access probe and attachment list.
  useCommand("composer.attach", () => void handleAttachFiles(), !disabled);

  // `↑`/`↓` in the box: this conversation's already-sent messages
  // (`composerHistory`). A cursor per conversation, recreated when the composer
  // switches threads — the messages belong to the thread, not to the box.
  const historyCursor = useMemo(() => createComposerHistoryCursor(draftKey), [draftKey]);

  // Autofocus so the user can type immediately: on mount, when switching
  // conversations (draftKey changes), and when a send settles. The streaming
  // lock lives on `sending` now (the editor stays editable mid-stream so the
  // user can draft the next message), so we key off `sending` here: don't steal
  // focus while a reply streams, but re-focus the moment it ends. A hard-
  // disabled editor is contentEditable=false and can't hold a caret, so only
  // focus while enabled.
  useEffect(() => {
    if (!disabled && !sending)
      editorRef.current?.focus();
  }, [disabled, sending, draftKey]);

  function handleSubmit(event: FormEvent) {
    event.preventDefault();
    submitValue();
  }

  function submitValue() {
    const trimmed = (editorRef.current?.getContent() ?? "").trim();
    if (fusionTask(trimmed) !== null && !fusionAvailable) {
      emitFutureEvent("toast", { message: t("fusion.disabled"), tone: "error" });
      return;
    }
    if (fusionTask(trimmed) === "") {
      editorRef.current?.restore("/fusion ");
      return;
    }
    // Block submission while a reply streams (the send button is already an
    // abort button then), while context compaction is running, and while an
    // async send is in flight. The editor intentionally remains enabled so the
    // next message can still be drafted during either operation.
    if (!trimmed && attachments.length === 0) {
      // Nothing to send. In the panel's input layer that is still an action: the
      // layer closes (`VIBE.md` §5.2). A key that silently does nothing is a key
      // the reader stops trusting, and a remote control has no second way in.
      if (!disabled)
        onEmptySubmit?.();
      return;
    }
    // No model to send with: hand the click to the caller instead of refusing
    // it silently. Nothing is written down here and the editor is untouched, so
    // the draft survives the detour (see `ComposerProps.sendBlocked`).
    if (sendBlocked && !disabled) {
      onSendBlocked?.();
      return;
    }
    // The conversation is still running: keep what was said instead of dropping it.
    // The panel queues it and gives it back to this box when the run ends — it is
    // never sent by itself, because a dictated sentence gets one last look.
    if (onQueue && !disabled && !compactionPending && sending && !sendPending) {
      const submittedDraftKey = draftKeyRef.current;
      const submittedAttachments = attachmentsRef.current;
      const taken = onQueue({ attachments: submittedAttachments, content: trimmed });
      if (taken) {
        // Handed over: the text now lives in the panel's queue, so this box gives it
        // up the same way a delivered message does.
        editorRef.current?.clear();
        lastTextRef.current = "";
        writeChoice(null);
        const remaining = attachmentsRef.current.filter(item => !submittedAttachments.includes(item));
        attachmentsRef.current = remaining;
        setAttachments(remaining);
        setAttachError(null);
        if (remaining.length === 0 && submittedDraftKey)
          clearComposerDraft(submittedDraftKey);
      }
      // Refused (one is already queued): the text stays here, exactly where the reader
      // can see it and decide.
      return;
    }
    // A run is streaming and this conversation keeps a send queue: sending is a
    // choice the reader has to make, so the button's menu asks it instead of the
    // draft going nowhere (`queueDraft`). The draft stays in the box until they
    // pick, and nothing is taken away from it here.
    if (onEnqueue && sending && !disabled && !compactionPending && !sendPending) {
      setQueueChoiceOpen(true);
      return;
    }
    // A compaction owns the session for as long as the summary takes — minutes
    // on a long conversation. Take the click instead of handing the prompt over:
    // the Agent would hold it in its own queue, where this window shows no sign
    // of it and the message only runs once the summary is done anyway. The draft
    // stays in the box, the button reads busy, and the words that were here when
    // it was pressed leave the moment the fence opens
    // (`holdSendThroughCompaction` / the release effect below). A second click is
    // not a second message, and a draft edited meanwhile is not sent at all.
    if (compactionPending && !sending && !disabled && !sendPending) {
      holdSendThroughCompaction(trimmed, attachmentsRef.current);
      return;
    }
    // `preparing` keeps the draft: submission is not refused as "nothing to
    // do", it is refused because the request cannot be built yet, and the
    // control row beside the button says so (`t("composer.preparing")`).
    if (
      disabled
      || preparing
      || sendPending
      || sending
      || recommendPendingRef.current
    ) {
      return;
    }

    // Skill recommendation: hold the draft while we ask the recommender. A
    // returned card keeps the draft unsubmitted until the user acts on it
    // (install, dismiss, or send again); anything else (timeout, no match,
    // error) sends normally.
    const reco = skillRecommendation;
    if (reco && fusionTask(trimmed) === null) {
      // A card is on screen and not yet acted on: a plain send means "send
      // without it" — the same thing the card's secondary button does. The
      // send button stays live here (only the recommender wait disables it),
      // so returning silently would read as a broken button.
      if (reco.card && !cardHandledRef.current) {
        dismissRecommendedSkill();
        return;
      }
      // Ask once per draft. `evaluatedDraftRef` records that this draft has been
      // asked, so the fall-through below cannot re-enter this branch and spend a
      // second call for the same message.
      if (!cardHandledRef.current && evaluatedDraftRef.current !== trimmed) {
        const isCurrent = captureOperation();
        evaluatedDraftRef.current = trimmed;
        recommendPendingRef.current = true;
        setRecommendPending(true);
        reco
          .onEvaluate(trimmed)
          .then((card) => {
            if (isCurrent() && !card)
              sendNow(trimmed);
          })
          .catch(() => {
            if (isCurrent())
              sendNow(trimmed);
          })
          .finally(() => {
            if (!isCurrent())
              return;
            recommendPendingRef.current = false;
            setRecommendPending(false);
          });
        return;
      }
    }

    sendNow();
  }

  /**
   * Take a send that landed while the context was compacting.
   *
   * Nothing leaves here: the draft stays in the box exactly as the reader sees
   * it, and the snapshot taken now is what goes out when the fence opens — if it
   * is still what was clicked on. The wait is local (a state in this composer),
   * not the Agent's queue: a held message dies with the window, which is the
   * behaviour the phone ships and the one this window matches; the browser is
   * already gone, so nobody is left waiting for it to arrive.
   */
  function holdSendThroughCompaction(text: string, submittedAttachments: readonly MessageAttachment[]) {
    // One held send at a time: the busy button is not a second message.
    if (heldSendRef.current || !editorRef.current)
      return;
    heldSendRef.current = { attachments: submittedAttachments, text };
    setHoldingSend(true);
  }

  // The same submit the click would have made, now that the fence is open. A
  // committed ref because the release effect below must call the newest one.
  const submitNowRef = useCommittedRef(submitValue);

  /**
   * The compaction fence opened: let go of the held send.
   *
   * It goes out only while the box still holds what was clicked on. Anything
   * else ends the wait without delivering, and in every one of those endings the
   * draft stays where the reader can see it:
   *
   * - the draft was edited during the wait (text, attachments or the card's
   *   answer, all of which change `getContent()`/`attachmentsRef`): the reader's
   *   own words win and are not sent on their behalf;
   * - the reader switched conversations: the `[draftKey]` reset above already
   *   dropped the snapshot, because each draft belongs to its own key and coming
   *   back must not fire a message that was clicked in another one;
   * - a run took the session in the meantime: this is not a send any more, and
   *   the composer is about to offer the queue for it;
   * - the window closed: nothing runs this effect, and the draft is already
   *   persisted for the next visit.
   */
  useEffect(() => {
    if (compactionPending)
      return;
    const held = heldSendRef.current;
    if (!held)
      return;
    heldSendRef.current = null;
    setHoldingSend(false);
    if (!editorRef.current)
      return;
    if ((editorRef.current.getContent() ?? "").trim() !== held.text
      || attachmentsRef.current !== held.attachments) {
      return;
    }
    const state = sendStateRef.current;
    if (state.disabled || state.preparing || state.sending)
      return;
    submitNowRef.current();
  }, [attachmentsRef, compactionPending, sendStateRef, submitNowRef]);

  /**
   * Take the submitted draft out of the box now that it has gone somewhere
   * else — delivered, or held by the send queue.
   *
   * Only what was submitted is dropped. The editor stays editable throughout a
   * delivery (and a queue hand-over is instant), so a revision typed meanwhile,
   * or another conversation's composer, is never touched.
   */
  function clearSubmittedDraft(submittedDraftKey: string | null | undefined, submittedAttachments: readonly MessageAttachment[]) {
    editorRef.current?.clear();
    lastTextRef.current = "";
    // The answer left with the message: it must not still mark the card, nor sit
    // in the box (or the draft) when the next message is written.
    writeChoice(null);
    const remaining = attachmentsRef.current.filter(item => !submittedAttachments.includes(item));
    attachmentsRef.current = remaining;
    setAttachments(remaining);
    setAttachError(null);
    if (remaining.length === 0 && submittedDraftKey)
      clearComposerDraft(submittedDraftKey);
  }

  /**
   * Hand the draft to this conversation's send queue, and optionally end the run
   * it is waiting for.
   *
   * The queue takes it *before* the interrupt, so the flush that runs once the
   * run settles sends exactly what was on screen: the queue joined with this
   * message, as one message. Interrupting first would race the flush against a
   * draft that had not been handed over yet.
   */
  function queueDraft(interrupt: boolean) {
    setQueueChoiceOpen(false);
    if (disabled || compactionPending || sendPending || !onEnqueue)
      return;
    const editor = editorRef.current;
    if (!editor)
      return;
    const submittedText = editor.getContent();
    const trimmed = submittedText.trim();
    const submittedDraftKey = draftKeyRef.current;
    const submittedAttachments = attachmentsRef.current;
    const submittedChoice = choiceRef.current;
    // A picked card counts as content on its own (design §6 d): the pill is in
    // `submittedText` already, and without the choice beside it the row could
    // not offer to change the pick once it waits.
    if (!trimmed && submittedAttachments.length === 0 && !submittedChoice)
      return;
    const taken = onEnqueue({
      attachments: submittedAttachments,
      content: trimmed,
      ...(submittedChoice ? { choice: submittedChoice } : {}),
    });
    // Refused (the queue is full): the text stays in the box, for the reason the
    // panel's own queue refuses a message it cannot hold.
    if (taken === false)
      return;
    clearSubmittedDraft(submittedDraftKey, submittedAttachments);
    historyCursor.push(trimmed);
    if (interrupt)
      onAbort?.();
  }

  /**
   * The real send path, reached only once no recommendation is holding the
   * draft. Kept separate from `submitValue` so the intercept can fall through to
   * it without re-running the evaluation — calling `submitValue` recursively
   * would both re-enter the intercept and be refused by the in-flight guard
   * (`recommendPendingRef`, still set while the promise chain is resolving),
   * silently swallowing the send.
   */
  function sendNow(evaluatedText?: string) {
    const state = sendStateRef.current;
    if (!editorRef.current || state.disabled || state.preparing || state.sending)
      return;
    const submittedText = editorRef.current?.getContent() ?? "";
    const trimmed = submittedText.trim();
    if (evaluatedText !== undefined && evaluatedText !== trimmed)
      return;
    const submittedDraftKey = draftKeyRef.current;
    const submittedAttachments = attachmentsRef.current;
    // The pill is already in `submittedText` (serialize writes `[question →
    // answer]`), so this does not change what is sent — it rides alongside so the
    // Agent's accepted run can still offer a different pick while it waits (§5.8).
    const submittedChoice = choiceRef.current;
    if (!trimmed && submittedAttachments.length === 0)
      return;
    const isCurrent = captureOperation();
    /**
     * Hand the submitted draft over: the caller appends the message to the
     * conversation the moment it is called (the optimistic bubble precedes the
     * agent handshake), so clearing on the delivery ACK instead left the same
     * message visible in the thread *and* sitting in the box for as long as
     * that handshake took — session setup, the pre-run git snapshot, or a run
     * already in flight could stretch it to seconds. The editor stays editable
     * during delivery, so a revised draft or another conversation's composer is
     * never touched: only what was actually submitted is dropped.
     */
    const dropSubmittedDraft = () => {
      if (!isCurrent() || !editorRef.current || draftKeyRef.current !== submittedDraftKey)
        return;
      clearSubmittedDraft(submittedDraftKey, submittedAttachments);
    };
    /**
     * Put the submitted draft back after a rejected delivery (rationale on
     * `ComposerProps.onSend`). A draft typed in the meantime wins, and so does
     * the conversation the user is now in; in both cases the rejected message
     * stays recoverable from its bubble in the thread.
     *
     * The answer comes back as the text `serialize` writes for it (§7). It is not
     * rebuilt as a pill on purpose: the text already holds it, so a pill on top
     * would send the answer twice. The card therefore stops marking the row until
     * it is picked again — the answer is visible in the box, which is where an
     * unsent message belongs.
     */
    const restoreComposer = () => {
      if (!isCurrent() || !editorRef.current || draftKeyRef.current !== submittedDraftKey)
        return;
      if ((editorRef.current.getContent() ?? "").trim().length > 0)
        return;
      editorRef.current.restore(submittedText);
      lastTextRef.current = submittedText;
      const restored = [...submittedAttachments, ...attachmentsRef.current];
      attachmentsRef.current = restored;
      setAttachments(restored);
      if (submittedDraftKey)
        saveComposerDraft(submittedDraftKey, { attachments: restored, text: submittedText });
    };
    dropSubmittedDraft();
    historyCursor.push(trimmed);
    const result = state.onSend({
      attachments: submittedAttachments,
      content: trimmed,
      ...(submittedChoice ? { choice: submittedChoice } : {}),
    });
    if (result) {
      // Async send: the caller reports the failure, and only then does the
      // draft come back.
      setSendPending(true);
      result
        .catch(restoreComposer)
        .finally(() => {
          if (isCurrent())
            setSendPending(false);
        });
    }
  }

  // Reset the handled flag whenever a fresh card appears, so its actions arm.
  const recoCardName = skillRecommendation?.card?.name ?? null;
  useEffect(() => {
    cardHandledRef.current = false;
  }, [recoCardName]);

  // Install the recommended skill, then append `/name` to the draft and send.
  // The card stays up (with its buttons disabled) while the install runs; a
  // failed install leaves the card so the user can retry or dismiss.
  async function installRecommendedSkill() {
    const reco = skillRecommendation;
    if (!reco?.card || installingSkill)
      return;
    const isCurrent = captureOperation();
    setInstallingSkill(true);
    try {
      const installed = await reco.onInstall(reco.card);
      if (!isCurrent())
        return;
      if (!installed) {
        // Install failed: tell the user and keep the card up so they can retry
        // or send without the skill. The draft is untouched.
        emitFutureEvent("toast", {
          message: t("composer.skillRecommend.installFailed"),
          tone: "error",
        });
        return;
      }
      // The token goes to the FRONT of the draft, the way the product's own
      // `/skill` insertion places it (`/` menu pills, the Skills page's 「试试」
      // prefill): a skill reads as a prefix on the sentence, and appending it
      // after the last word spliced a token into the reader's own sentence —
      // which read as the message being rewritten rather than annotated.
      const current = editorRef.current?.getContent() ?? "";
      const separator = current.length > 0 ? " " : "";
      editorRef.current?.restore(`/${reco.card.name}${separator}${current}`);
      cardHandledRef.current = true;
      reco.onDismiss();
      // The card is handled; submitValue now takes the normal send path.
      submitValue();
    }
    finally {
      if (isCurrent())
        setInstallingSkill(false);
    }
  }

  // Dismiss the card and send the original draft unchanged.
  function dismissRecommendedSkill() {
    if (!skillRecommendation?.card)
      return;
    cardHandledRef.current = true;
    skillRecommendation.onDismiss();
    submitValue();
  }

  // When the parent handles the highlight (onDragStateChange), draw neither the
  // ring nor the reject overlay here — the parent rings the whole card instead.
  const drawOwnHighlight = !onDragStateChange;

  return (
    <form
      className={cn(
        "relative rounded-lg border border-line bg-surface/95 p-2 shadow-panel backdrop-blur",
        drawOwnHighlight && dragState === "accept" && "ring-2 ring-focus",
        drawOwnHighlight && dragState === "reject" && "ring-2 ring-danger-line",
        className,
      )}
      onSubmit={handleSubmit}
    >
      {/* One-time model-picker message: the new-account hint that a default
          model is already chosen, or the upgrade notice explaining that
          non-recommended platform models are hidden, not withdrawn. Drawn as a
          bubble above the box (not a strip inside it): the composer keeps its
          height, and the pointer aims at the model chip the message is about.
          Non-blocking and dismissible; the shell decides which one (if any). */}
      {modelPickerHint
        ? (
            <div
              className="absolute right-2 bottom-full z-30 mb-2 w-64 rounded-lg border border-line bg-surface px-3 py-2 text-xs text-ink-soft shadow-panel"
              data-testid="model-picker-hint"
              role="status"
            >
              <div className="flex items-start gap-2">
                <Info className="mt-0.5 size-3.5 shrink-0 text-accent" />
                <span className="min-w-0 flex-1 leading-relaxed">{modelPickerHint.message}</span>
              </div>
              <div className="mt-2 flex items-center justify-end gap-3">
                {onOpenModels
                  ? (
                      <button
                        className="rounded px-1 font-medium text-accent transition-colors hover:bg-accent-soft"
                        onClick={onOpenModels}
                        type="button"
                      >
                        {t("composer.openModelSettings")}
                      </button>
                    )
                  : null}
                <button
                  className="rounded px-1 text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink"
                  onClick={onDismissModelPickerHint}
                  type="button"
                >
                  {t("composer.modelHintDismiss")}
                </button>
              </div>
              <span
                aria-hidden
                className="absolute -bottom-1 right-20 size-2 rotate-45 border-r border-b border-line bg-surface"
              />
            </div>
          )
        : null}
      {skillRecommendation?.card
        ? (
            <SkillRecommendCard
              description={skillRecommendation.card.description}
              installing={installingSkill}
              name={skillRecommendation.card.name}
              onDismiss={dismissRecommendedSkill}
              onInstall={() => void installRecommendedSkill()}
            />
          )
        : null}
      {drawOwnHighlight && dragState === "reject"
        ? (
            <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-lg bg-danger-soft">
              <span className="rounded-md border border-danger-line bg-surface px-2.5 py-1 text-xs font-medium text-danger">
                {t("composer.dropReject")}
              </span>
            </div>
          )
        : null}
      {attachments.length > 0
        ? (
            <div className="flex flex-wrap gap-1.5 px-1 pb-2">
              {attachments.map((attachment) => {
                // Media attached to a model that can't take it: still sent (as a
                // path the agent can read), but flagged amber so the user knows
                // it may not be understood. Reverts when switching back to a
                // capable model, since the flags are recomputed on render.
                const unsupportedMedia = (attachment.kind === "image" && !supportsImages)
                  || (attachment.kind === "audio" && !supportsAudio)
                  || (attachment.kind === "video" && !supportsVideo);
                const unsupportedHint = attachment.kind === "audio"
                  ? t("composer.attachAudioUnsupportedHint")
                  : attachment.kind === "video"
                    ? t("composer.attachVideoUnsupportedHint")
                    : t("composer.attachImageUnsupportedHint");
                // Middle-truncate: the stem shrinks with an ellipsis while the
                // extension stays pinned, so "pasted-…0000.png" keeps its suffix.
                const { stem, ext } = splitFileName(attachment.name);
                return (
                  <span
                    className={cn(
                      "inline-flex max-w-64 items-center gap-1.5 rounded-md border px-2 py-1 text-xs",
                      unsupportedMedia
                        ? "border-warning-line bg-warning-soft text-warning"
                        : "border-transparent bg-surface-subtle text-ink-soft",
                    )}
                    key={attachment.path}
                    title={unsupportedMedia ? unsupportedHint : attachment.name}
                  >
                    {unsupportedMedia
                      ? <TriangleAlert className="size-3 shrink-0" />
                      : <Paperclip className="size-3 shrink-0" />}
                    <span className="flex min-w-0 items-center">
                      <span className="truncate">{stem}</span>
                      {ext ? <span className="shrink-0">{ext}</span> : null}
                    </span>
                    <button
                      aria-label={t("composer.removeAttachment", { name: attachment.name })}
                      className={cn(
                        "inline-flex size-4 shrink-0 items-center justify-center rounded transition-colors",
                        unsupportedMedia
                          ? "text-warning hover:bg-warning-line hover:text-warning"
                          : "text-ink-muted hover:bg-surface hover:text-ink",
                      )}
                      onClick={() => removeAttachment(attachment.path)}
                      type="button"
                    >
                      <X className="size-3" />
                    </button>
                  </span>
                );
              })}
            </div>
          )
        : null}
      <MentionEditor
        ref={editorRef}
        className={textareaClassName}
        workspaceId={workspaceId}
        skills={skills}
        contextTools={contextTools}
        sessions={sessionMentions}
        // Locked while the recommender is being asked: the message about to be
        // sent must be the one that was evaluated, and a box that silently
        // ignores the send button reads as broken (the send button below spins
        // instead). `disabled` restores the caret afterwards — the autofocus
        // effect above keys off it.
        disabled={disabled || recommendPending}
        placeholder={placeholder ?? t(triggers ? "composer.placeholder" : "composer.placeholderPlain")}
        triggers={triggers}
        onSubmit={submitValue}
        onEmptyChange={setInputEmpty}
        onChange={saveDraft}
        onChoiceChange={handlePillChoiceChange}
        onContextToolSelect={handleContextToolSelect}
        onPasteAttachmentPaths={paths => void addAttachmentPaths(paths)}
        onPasteFiles={files => void attachPastedFiles(files)}
        onPasteEmpty={() => void attachNativeClipboardImage()}
        // Kept off the dictation layer: there the box holds one spoken sentence
        // at a time and the arrows belong to the remote control.
        history={triggers ? historyCursor : undefined}
      />
      {attachError
        ? <div className="px-1 pb-1 text-xs text-warning">{attachError}</div>
        : null}
      {controls === "none"
        ? null
        : (
            <>
              <ComposerControls
                disabled={disabled}
                preparing={preparing}
                sendBlocked={sendBlocked}
                modelId={modelId}
                modelCatalog={modelCatalog}
                modelOptions={modelOptions}
                portalModelMenu={portalModelMenu}
                modelsEmptyReason={modelsEmptyReason}
                onModelChange={onModelChange}
                onOpenModels={onOpenModels}
                thinkingLevel={thinkingLevel}
                onThinkingLevelChange={onThinkingLevelChange}
                approvalTier={approvalTier}
                futureSessionStatus={futureSessionStatus}
                subscriptionActive={subscriptionActive}
                onChangeApprovalTier={onChangeApprovalTier}
                sessionModes={sessionId
                  ? <SessionModesControl key={sessionId} sessionId={sessionId} disabled={disabled} />
                  : draftComputerUse
                    ? (
                        <SessionModesControl
                          disabled={disabled}
                          draft={{ ...draftComputerUse, modelSupportsImages: supportsImages }}
                        />
                      )
                    : undefined}
                sending={sending}
                onAbort={onAbort}
                handleAttachFiles={handleAttachFiles}
                inputEmpty={inputEmpty}
                attachmentCount={attachments.length}
                sendPending={sendPending}
                recommendPending={recommendPending}
                compactionPending={Boolean(compactionPending)}
                sendHolding={holdingSend}
                queue={onEnqueue
                  ? {
                      choiceOpen: queueChoiceOpen,
                      count: queueCount,
                      onChoiceOpenChange: setQueueChoiceOpen,
                      onEnqueue: () => queueDraft(false),
                      onInterruptAndSend: () => queueDraft(true),
                    }
                  : undefined}
              />
            </>
          )}
    </form>
  );
}

/**
 * Memoized: AgentThread re-renders on every streaming push, and the composer
 * subtree (MentionEditor, the three select menus, attachment list) is
 * unaffected by those pushes — with stable props (AgentThread passes
 * useCallback-wrapped onAbort/onSend) it must not re-render at all.
 */
export const Composer = memo(ComposerImpl);
