import type { ReactNode } from "react";
import type { SkillCandidate } from "../../integrations/skills/skillsClient";
import type { ChoiceAnswer, ChoiceCardQuestion } from "../agent/composer/choiceAnswer";
import type { SendQueueChoiceItem } from "../agent/SendQueuePanel";
import type { RemoteSessionRow } from "./mergeConversations";
import type { RemoteCommand, RemoteSkillChoice, RemoteSlashItem } from "./remoteCommands";
import type { RemotePeer, RemoteSkillInfo, RemoteUpload } from "./remotePeerClient";
import type { PendingPrompt } from "./remotePromptOutbox";
import type { RemoteQueueAttachment } from "./remoteQueue";
import type { RemoteReferenceMap, RemoteReferenceOption } from "./remoteSessionReference";
import { fusionTask } from "@future-os/thread-projection";
import { open } from "@tauri-apps/plugin-dialog";
import { ArrowUp, Loader2, Paperclip, Square, X } from "lucide-react";
import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { SelectMenu, SelectMenuItem } from "../../components/ui/SelectMenu";
import { openPath, readNativeClipboardFilePaths, readNativeClipboardImage, savePastedFile, savePastedImage } from "../../integrations/storage/threadStore";
import { cn } from "../../lib/cn";
import { EMPTY_EDITOR_ATTR } from "../../lib/editableTarget";
import { errorMessage } from "../../lib/errors";
import { onFutureEvent } from "../../lib/futureEvents";
import { useImeEnterGuard } from "../../lib/useImeEnterGuard";
import { rewriteQueuedChoiceText } from "../agent/agentQueue";
import { imageExtensionFromMime, splitFileName } from "../agent/attachments";
import { answerFromPick, answerOrNull, choiceAnswerText } from "../agent/composer/choiceAnswer";
import { SendQueuePanel } from "../agent/SendQueuePanel";
import { SkillRecommendCard } from "../agent/SkillRecommendCard";
import { FilePreviewOverlay } from "../filepreview/FilePreviewOverlay";
import { previewKindForPath } from "../filepreview/previewKind";
import { RemoteApprovalMenu } from "./RemoteApprovalMenu";
import { RemoteChoiceChip } from "./RemoteChoiceChip";
import { buildRemoteSlashMenu, insertRemoteSkill, remoteSlashItems, slashQuery, withoutSlashWord } from "./remoteCommands";
import { clearRemoteComposerDraft, loadRemoteComposerDraft, saveRemoteComposerDraft } from "./remoteComposerDraft";
import { abortRemoteRun, listRemoteInstalledSkills, previewRemoteFile, uploadRemoteFile } from "./remotePeerClient";
import { getRemoteOutbox, isRecoverableSendError, recoverRemoteOutbox, sendRemotePrompt } from "./remotePromptOutbox";
import {
  cancelRemoteQueuedRun,
  editRemoteQueuedRun,
  isParkedRemoteQueueRow,
  QUEUED_SEND_POLICY,
  releaseRemoteQueuedRun,
  remoteQueueNoticeReason,
  useRemoteQueue,
} from "./remoteQueue";
import { RemoteSessionMenu } from "./RemoteSessionMenu";
import { RemoteSessionModesControl } from "./RemoteSessionModesControl";
import {
  completeRemoteReference,
  expandRemoteReferences,
  filterRemoteReferenceOptions,
  pruneRemoteReferences,
  remoteReferenceOptions,
  sessionReferenceQuery,
} from "./remoteSessionReference";
import { RemoteSlashMenu } from "./RemoteSlashMenu";
import { probeMark, probeStart } from "./sendTiming";
import { useRemoteFusionAvailability } from "./useRemoteFusionAvailability";

/** How many files one paste may stage. The rest are reported, not silently dropped. */
const MAX_PASTED_FILES = 4;

/**
 * The field's ceiling, as the local editor's is: 40% of the window.
 *
 * A `<textarea>` does not grow with its content the way the local contenteditable
 * editor does, so the height is set from `scrollHeight` on every edit. The
 * ceiling is the sheet's own `max-h-[40vh]`; measuring in pixels here keeps one
 * number in one place (a computed style read would duplicate it).
 */
const MAX_FIELD_HEIGHT_RATIO = 0.4;

function growToContent(node: HTMLTextAreaElement): void {
  // `auto` first: with the current height still applied, `scrollHeight` would be
  // the *larger* of the content and the box, and a field never shrinks again.
  node.style.height = "auto";
  const ceiling = window.innerHeight * MAX_FIELD_HEIGHT_RATIO;
  node.style.height = `${Math.min(node.scrollHeight, ceiling)}px`;
}

/**
 * Whether the host answered a command it does not have.
 *
 * Two machines are updated on their own schedules, so a command this build sends
 * can reach a paired computer that predates it; that host says "Unsupported
 * command", which is not a failure of the reader's action but the absence of the
 * verb. Callers use it to fall back to what an older host can do, instead of
 * reporting an error for a feature it simply does not know.
 */
function isUnsupportedCommandError(error: unknown): boolean {
  return errorMessage(error).includes("Unsupported command");
}

/**
 * The commands this composer offers after `/`, built from what is available.
 *
 * A command whose operation is unavailable is left out rather than shown
 * disabled, because a slash menu is a list of things you can ask for: compact
 * is asked of the host and only when it would accept it, while "reference a
 * conversation" is the phone's hand-off to the `#` menu and needs only another
 * conversation to point at. On a host with no commands and no skills installed
 * that row is the whole menu — without it `/` would open nothing at all.
 */
function useRemoteCommands({
  canCompact,
  canFusion,
  canReference,
  onCompact,
}: {
  canCompact: boolean;
  canFusion: boolean;
  canReference: boolean;
  onCompact: () => void;
}): RemoteCommand[] {
  const { t } = useTranslation("remotePeer");
  const { t: agentT } = useTranslation("agent");
  return [
    ...(canFusion ? [{ id: "fusion", label: "/fusion", description: agentT("fusion.enableDescription"), insert: "/fusion " }] : []),
    ...(canReference
      ? [{
          description: t("referenceConversationDescription"),
          id: "reference",
          insert: "#",
          label: t("referenceConversation"),
        }]
      : []),
    ...(canCompact
      ? [{
          description: t("compactHint"),
          id: "compact",
          label: t("compact"),
          run: onCompact,
        }]
      : []),
  ];
}

/**
 * The skills the host has installed, for the `/` menu.
 *
 * Read while the menu is open rather than once at mount, for the reason the
 * phone reloads its picker on every open: the list belongs to the other machine,
 * and a skill installed there a minute ago belongs in the menu now. What was
 * read last stays on screen while the fresh read is in flight, so the menu does
 * not flicker empty between keystrokes.
 *
 * `enabled` is the caller's answer to "could this host have skills to offer" —
 * the capability it declared, and whether a menu is open at all — so a host that
 * predates the feature is never asked and a closed menu never costs a request.
 */
function useRemoteSkills({
  desktopId,
  enabled,
}: {
  desktopId: string;
  enabled: boolean;
}): RemoteSkillChoice[] {
  const { i18n } = useTranslation("remotePeer");
  const [skills, setSkills] = useState<RemoteSkillInfo[]>([]);

  useEffect(() => {
    if (!enabled)
      return;
    let cancelled = false;
    void listRemoteInstalledSkills(desktopId)
      .then((rows) => {
        if (!cancelled)
          setSkills(rows);
      })
      .catch(() => {
        // A host that will not answer has no skills to offer this time. The menu
        // still shows what it has (the commands), which is better than an error
        // about a list the user never asked to see.
      });
    return () => {
      cancelled = true;
    };
  }, [desktopId, enabled]);

  // The name is the host's invocation name — the one `/` has to name — while the
  // description follows this app's language, and the other language's is kept
  // for the search. That is the phone's own rule (its row prints the English
  // command with a localized description), and the local composer's.
  const chinese = i18n.language.startsWith("zh");
  return useMemo(
    () => skills.map(skill => ({
      name: skill.name,
      description: chinese
        ? skill.descriptionZh || skill.description
        : skill.description || skill.descriptionZh || "",
      descriptionZh: skill.descriptionZh ?? null,
    })),
    [chinese, skills],
  );
}

/**
 * What a skill recommendation holds the message for.
 *
 * The same contract this app's own composer uses (`SkillRecommendationProp`),
 * reduced to the four things a remote composer can act on.
 */
export interface RemoteSkillRecommendation {
  card: SkillCandidate | null;
  /** Resolve with the card to show (the send is held), or null to send normally. */
  onEvaluate: (draft: string) => Promise<SkillCandidate | null>;
  /** Install the skill on that host. True sends the message with `/name` appended. */
  onInstall: (card: SkillCandidate) => Promise<boolean>;
  onDismiss: () => void;
}

/**
 * The composer for a remote conversation.
 *
 * Deliberately plainer than the local one: no `@` file mentions (a file is
 * attached with the paperclip, and the host receives it by id). A `#`
 * conversation reference is offered, but as the phone writes it rather than as
 * the local editor's pill: a textarea cannot hold a chip, so the draft shows a
 * `#title` token and the send expands it into the link the agent resolves (see
 * `remoteSessionReference`). What the three share is what a reader compares:
 * the same shell, the same control row, the same `/` menu — the host's commands,
 * its installed skills, and the reference hand-off the phone also has — which is
 * what makes the placeholder read like this app's own.
 *
 * It does carry the two controls that a conversation cannot be used without:
 * sending (with an empty `sessionId` for a conversation that does not exist yet)
 * and stopping a run that is in flight.
 */
export interface RemoteComposerHandle {
  /** Pick one row of a choice card in the transcript: the chip's own pencil write. */
  selectChoice: (optionId: string, card: ChoiceCardQuestion) => void;
  /** The card was closed without an answer (§5.9.4): the chip goes with it. */
  clearChoice: () => void;
}

export function RemoteComposer({
  archived = false,
  canCompact = false,
  className,
  controls,
  conversations = [],
  desktopId,
  freshModelId = null,
  freshThinkingLevel = null,
  onCompact,
  onCreated,
  onChoiceChange,
  onSent,
  peer,
  ref,
  sessionId,
  skillRecommendation,
  streaming = false,
  workspaceId = null,
}: {
  /**
   * The draft's answer changed — a row clicked on the transcript's card, or the
   * chip's own pencil, cross or removal.
   *
   * The caller keeps it because the *card* lives in the transcript, not in this
   * box: the reply's rows need the picked ids to mark themselves, and a card in
   * the transcript cannot read this component's state (design §5.4).
   */
  onChoiceChange?: (answer: ChoiceAnswer | null) => void;
  /** React 19: `ref` is an ordinary prop; the handle is `RemoteComposerHandle`. */
  ref?: React.Ref<RemoteComposerHandle>;
  /**
   * This conversation is shelved on its host.
   *
   * The host refuses a prompt into an archived conversation, so the composer is
   * closed here instead of on the wire: the same rule `held` applies for a
   * machine another device drives. The transcript stays readable — opening a
   * shelved conversation from the archived view is the point — and restoring it
   * is a row action, not something to hunt for in the composer.
   */
  archived?: boolean;
  /**
   * Extra controls for the control row, before the machine hint and the send
   * button: the host's own model and thinking level, which this app's composer
   * also keeps beside the button that sends with them.
   */
  controls?: ReactNode;
  /**
   * Layout from the caller, as this app's own composer takes it.
   *
   * The conversation frame decides where the composer sits — the band over the
   * transcript's foot owns the width and the padding — so the composer must not
   * carry its own margins, or the two frames drift apart again the moment one of
   * them moves.
   */
  className?: string;
  /**
   * Whether the host would accept a request to compact this conversation's
   * context: false for a draft (nothing to compact yet) and while a run is in
   * flight (a host answering one prompt at a time refuses one then).
   */
  canCompact?: boolean;
  /**
   * That host's conversations, for the `#` menu: its own catalogue, read by the
   * caller from the same snapshot that fills the list, so the two agree about
   * what exists there without a second request.
   */
  conversations?: RemoteSessionRow[];
  desktopId: string;
  /** Ask the host to compact this conversation's context (the `/` menu's job). */
  onCompact?: () => void;
  /**
   * Called only when the prompt *created* the conversation (the draft case),
   * with the ids the host chose. Opening the conversation is the caller's job:
   * the composer knows what to send, not what the user should be looking at.
   */
  onCreated?: (sessionId: string) => void;
  onSent: () => void;
  peer: RemotePeer | undefined;
  /** Empty means "a conversation that does not exist yet" — the host's own signal. */
  sessionId: string;
  /** Skill recommendation from that host, if the caller wired it. */
  skillRecommendation?: RemoteSkillRecommendation;
  streaming?: boolean;
  /**
   * The workspace to create the conversation in, for a draft started from a
   * workspace heading. Null for a conversation with no workspace of its own.
   */
  workspaceId?: string | null;
  /**
   * The model and thinking level the picker is showing for a *draft*.
   *
   * Sent with the first prompt so the conversation is created with what the
   * reader saw: it does not exist on the host yet, so there is nothing there to
   * set beforehand, and the values cannot be applied afterwards without a second
   * round trip that races the run.
   */
  freshModelId?: string | null;
  freshThinkingLevel?: string | null;
}) {
  const { t } = useTranslation("remotePeer");
  const { t: fusionT } = useTranslation("agent");
  const fusionAvailable = useRemoteFusionAvailability(peer);
  const [text, setText] = useState("");
  /**
   * Whether another paired device drives the host, which is what closes every
   * write this composer offers.
   *
   * The fact that decides is `control`, not `connected`: while another device
   * holds the machine the host refuses this client's business commands with
   * `superseded`, and a press that reaches the wire is a press that ends in a
   * transport refusal over a message the reader expected to go. So the send
   * control, the attachment staging and the `/compact` command are closed here
   * instead — and the notice above the composer says why, with the way back.
   * A host too old to report `control` says nothing and is treated as its own,
   * as everywhere else.
   */
  const held = peer?.control === "standby";
  // Every write path below closes for either reason; they differ only in the
  // sentence that explains it (the notice above the field).
  const locked = held || archived;
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const ime = useImeEnterGuard();
  const [busy, setBusy] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /**
   * A file of a waiting message, fetched so this window can show it.
   *
   * The path in the host's queue belongs to the host, so looking at it means
   * pulling the bytes into this app's preview cache first — the same overlay a
   * transcript chip opens, one transfer later.
   */
  const [queuePreview, setQueuePreview] = useState<{ name: string; path: string } | null>(null);
  const [installingSkill, setInstallingSkill] = useState(false);
  const [evaluating, setEvaluating] = useState(false);
  /**
   * Files already staged on the host, waiting to be attached to a message.
   *
   * Held here rather than in the parent because they are not part of the
   * conversation until they are sent: abandoning the composer abandons them,
   * and the host discards an unreferenced upload by itself.
   */
  const [uploads, setUploads] = useState<RemoteUpload[]>([]);
  const [uploading, setUploading] = useState(false);
  /**
   * A prompt that was queued because the host was unreachable. The UI shows the
   * user that something is waiting to be sent.
   */
  const [pendingPrompt, setPendingPrompt] = useState<PendingPrompt | null>(null);
  /**
   * The messages this conversation's run has behind it, read from the host that
   * holds them, and whether the send button's menu is asking what a send means
   * while it streams.
   *
   * The rows are the session's own: a send made behind a streaming reply is
   * handed over with `QUEUED_SEND_POLICY` (see `sendNow`) and the host queues it,
   * so nothing here is a copy of this window's memory. Removing a row cancels it
   * on the host, editing one cancels and re-sends it, and a parked row is started
   * by `release`.
   */
  const queue = useRemoteQueue(desktopId, sessionId, streaming);
  const [queueChoiceOpen, setQueueChoiceOpen] = useState(false);
  /**
   * The answer to this conversation's closing `futureos-choice` card.
   *
   * Held beside the text rather than in it, because a `textarea` cannot carry an
   * atomic element and the answer must not be spliced into the words the reader
   * typed. Everything that asks "is there anything to send" reads this too — see
   * `hasDraft` below, which is why picking an option and pressing Send works
   * (design §5.4).
   */
  const [choice, setChoice] = useState<ChoiceAnswer | null>(null);
  /** Whether the chip's pencil is showing the card's other rows. */
  const [choiceMenuOpen, setChoiceMenuOpen] = useState(false);

  /**
   * Write the answer and tell the caller, which is what keeps the transcript's
   * card and this box's chip showing the same thing.
   *
   * `onChoiceChange` rides in a ref so the callbacks below stay stable: a
   * changing prop must not re-create the handle on every render of a transcript
   * that re-renders on every streaming delta.
   */
  const onChoiceChangeRef = useRef(onChoiceChange);
  onChoiceChangeRef.current = onChoiceChange;
  const writeChoice = useCallback((rawNext: ChoiceAnswer | null) => {
    // Zero ticks is no answer (design §7): the chip exists to say what was picked,
    // so unticking a multi-choice answer's last row drops it rather than leaving a
    // chip that only names the question.
    const next = answerOrNull(rawNext);
    setChoice(next);
    onChoiceChangeRef.current?.(next);
  }, []);

  /**
   * A row clicked on the transcript's closing card. The same write the chip's
   * pencil makes; only the entrance differs (design §5.4, requirement b).
   */
  const selectChoice = useCallback((optionId: string, card: ChoiceCardQuestion) => {
    // A shelved conversation refuses every prompt, and a locked one could not
    // send the message the answer belongs to; the card stays read-only there.
    if (archived || locked)
      return;
    setChoice((current) => {
      const next = answerOrNull(answerFromPick(current, card, optionId));
      onChoiceChangeRef.current?.(next);
      return next;
    });
  }, [archived, locked]);

  /**
   * The card was closed without an answer (§5.9.4). Same write as unticking the
   * last row: the chip goes, and the draft's own effect persists the empty
   * answer. Nothing is sent to the host.
   */
  const clearChoice = useCallback(() => {
    writeChoice(null);
  }, [writeChoice]);

  useImperativeHandle(ref, () => ({ clearChoice, selectChoice }), [clearChoice, selectChoice]);

  /**
   * The conversations this draft points at, keyed by the token standing in for
   * each one (`remoteSessionReference`). The draft shows `#title`; this is the
   * id that makes it a reference, and it is kept with the draft for that reason.
   */
  const [references, setReferences] = useState<RemoteReferenceMap>({});
  /**
   * Where the caret is, or null while text is selected.
   *
   * A textarea reports no "word being typed", so the `#` trigger is read from
   * the caret against the text: a `#` earlier in the draft says nothing about
   * what is at the caret, and a drag-selection must not open a menu over it.
   * Updated by the field's own selection events, never synthesized.
   */
  const [caret, setCaret] = useState<number | null>(0);
  /** Escape closed the `#` menu; the next keystroke may open it again. */
  const [referenceDismissed, setReferenceDismissed] = useState(false);
  /**
   * A caret to place after the *next* render.
   *
   * Inserting a token is a state change, and the browser puts the caret at the
   * end of the value it renders — which is the wrong end whenever something
   * followed the word in the draft. This carries the intended position across
   * the render instead of reading a stale `selectionStart`.
   */
  const pendingCaretRef = useRef<number | null>(null);

  // Load the draft for this host+conversation on mount / when the conversation
  // changes, and persist edits as they happen. The key includes desktopId so
  // the same session id on two different hosts does not share a draft.
  useEffect(() => {
    const draft = loadRemoteComposerDraft(desktopId, sessionId);
    setText(draft?.text ?? "");
    setUploads(draft?.uploads ?? []);
    setReferences(draft?.references ?? {});
    // A draft saved before this rule can hold an answer with nothing ticked; it
    // is not an answer, so it neither draws a chip nor marks the card.
    const restored = answerOrNull(draft?.choice ?? null);
    setChoice(restored);
    // The restored answer is the card's too: a draft reopened must mark the same
    // row it marked before the reader left.
    onChoiceChangeRef.current?.(restored);
    const outbox = getRemoteOutbox(desktopId, sessionId);
    setPendingPrompt(outbox.prompt);
  }, [desktopId, sessionId]);

  useEffect(() => {
    saveRemoteComposerDraft(desktopId, sessionId, {
      text,
      uploads,
      references,
      ...(choice ? { choice } : {}),
    });
  }, [desktopId, sessionId, text, uploads, references, choice]);

  /**
   * Autofocus so the user can type immediately, which is the rule this app's own
   * composer follows (`Composer.tsx`): on mount, when the conversation changes —
   * the caller re-keys this composer per desktop+session, and the host+session
   * deps repeat that here for a caller that does not — and when a run settles. A
   * run in flight is what `streaming` reports, so the caret is not taken from
   * whatever the reader is doing while the host answers; it comes back when the
   * answer ends.
   *
   * This is what makes "New conversation" usable: for a draft the field is the
   * only thing on the screen a prompt can be typed into, and a field without the
   * caret swallows the first keystrokes without saying so.
   */
  useEffect(() => {
    if (!streaming)
      textareaRef.current?.focus();
  }, [desktopId, sessionId, streaming]);

  /**
   * The caret comes back on request, the way this app's own composer answers the
   * same event.
   *
   * The device dialog holds the caret while it asks which machine the question
   * belongs to, so closing it has to hand the caret back — and that flow can
   * land on a draft *already on screen* (`⌘N` pressed again): same desktop, same
   * session, so nothing remounts and the mount-time autofocus above never runs
   * again. Without this, Enter in the dialog would leave the field unfocused and
   * swallow the question typed next.
   */
  useEffect(() => onFutureEvent("focus-composer", () => {
    if (!streaming)
      textareaRef.current?.focus();
  }), [streaming]);

  // When the link comes back, try to flush any queued prompt/continuation.
  useEffect(() => {
    if (!peer?.connected)
      return;
    // From the module, not a lazy `import()` of it: the composer and the host
    // shell both import the outbox statically, so a dynamic import cannot move
    // it into another chunk and only earns an INEFFECTIVE_DYNAMIC_IMPORT warning.
    // The flag still guards the awaited recovery, which can settle after unmount.
    let active = true;
    void recoverRemoteOutbox(desktopId, sessionId).then(() => {
      if (!active)
        return;
      setPendingPrompt(getRemoteOutbox(desktopId, sessionId).prompt);
    });
    return () => {
      active = false;
    };
  }, [peer?.connected, desktopId, sessionId]);

  /**
   * Stage a file on the host.
   *
   * The bytes travel at *attach* time rather than at send time so a large upload
   * is not made to share a click with the prompt: the user can see it land, and a
   * failed transfer leaves their message intact.
   *
   * No in-flight guard: the control that calls this is disabled while an upload
   * is outstanding, so a second call cannot be produced, and a guard no test can
   * reach is a guard no test can trust.
   */
  async function attach() {
    // Staging a file writes to the host, so a machine another device drives is
    // closed here for the same reason sending is (`held`, above).
    if (locked)
      return;
    setUploading(true);
    setError(null);
    try {
      const picked = await open({ multiple: false });
      const path = typeof picked === "string" ? picked : null;
      if (!path)
        return;
      const staged = await uploadRemoteFile({ desktopId, path });
      setUploads(current => [...current, staged]);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setUploading(false);
    }
  }

  /**
   * Stage whatever the clipboard carried.
   *
   * The same sources the local composer reads — a Finder copy arrives as opaque
   * `File`s whose original paths have to be recovered, a screenshot as image
   * bytes — and the difference is only where the bytes end up: on the *host*,
   * because that is the machine that will read the file. Text pastes are left to
   * the field.
   */
  async function pasteFiles(event: React.ClipboardEvent<HTMLTextAreaElement>) {
    const data = event.clipboardData;
    if (!data || busy || uploading || locked)
      return;
    const files = [...data.files];
    const text = data.getData("text/plain");
    const hasUriList = data.types.includes("text/uri-list") && !!data.getData("text/uri-list");
    if (files.length === 0 && !hasUriList && text.length === 0) {
      // The one payload the webview cannot report: WebKitGTK dispatches a paste
      // event with an empty DataTransfer for a clipboard image, so the native
      // pasteboard is asked for it. A text paste still belongs to the field.
      const image = await readNativeClipboardImage().catch(() => null);
      if (!image)
        return;
      event.preventDefault();
      await stage([image.path]);
      return;
    }
    // Recovered paths are used when the platform hid them (WKWebView turns a
    // Finder copy into `File`s with no `path`), and image bytes are written to a
    // temporary file first because the host's upload command takes a path.
    //
    // The recovered paths win outright rather than being added to the `File`s
    // that produced them: those `File`s are the *same* files, so processing them
    // too would stage every copied file twice — once by path, once by bytes. The
    // local composer takes the same shortcut for the same reason.
    const nativePaths = await readNativeClipboardFilePaths().catch(() => []);
    const paths = [...nativePaths];
    if (nativePaths.length === 0) {
      for (const file of files) {
        if (paths.length >= MAX_PASTED_FILES)
          break;
        try {
          const bytes = Array.from(new Uint8Array(await file.arrayBuffer()));
          const saved = file.type.startsWith("image/")
            ? await savePastedImage({ bytes, extension: imageExtensionFromMime(file.type) ?? "png" })
            : await savePastedFile({ bytes, name: file.name });
          paths.push(saved.path);
        }
        catch {
          setError(t("pasteUnreadable", { name: file.name }));
          return;
        }
      }
    }
    if (paths.length === 0)
      return;
    // Only now, with something to send: a paste of text or a link must still
    // reach the field it was aimed at.
    event.preventDefault();
    await stage(paths);
  }

  /**
   * Upload local paths to the host and list them as pending attachments.
   *
   * The count is decided before the uploads start, and the message is set with
   * the reset rather than before it: setting it and then calling
   * `setError(null)` wiped the warning in the same tick, so a paste of ten
   * files staged four of them and said nothing at all about the other six.
   */
  async function stage(paths: string[]) {
    const staged = paths.slice(0, MAX_PASTED_FILES);
    const overLimit = paths.length > MAX_PASTED_FILES;
    setUploading(true);
    setError(overLimit ? t("pasteTooMany", { max: MAX_PASTED_FILES }) : null);
    try {
      const uploads: RemoteUpload[] = [];
      for (const path of staged)
        uploads.push(await uploadRemoteFile({ desktopId, path }));
      setUploads(current => [...current, ...uploads]);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setUploading(false);
    }
  }

  /**
   * Send one message, once nothing is holding the draft.
   *
   * `override` carries the text after a skill was installed and used
   * (`/name …`); the state update that follows is only so the field shows it.
   *
   * `busyPolicy` is what this send means if the host's session still has a run in
   * flight. A send behind a streaming reply names `QUEUED_SEND_POLICY`: the
   * message is handed to the session there and then, and the panel above reads
   * it back from the host's own queue. Everything else leaves the host's legacy
   * refusal in place, which is the honest answer for a send that arrived while a
   * reply was still on screen from this window's point of view only.
   *
   * Answers whether the host took it, so a caller that also stops the run (an
   * interrupt) can leave a refused draft alone instead of ending the reply for a
   * message that never left.
   */
  async function sendNow(
    message: string,
    uploadsForSend: RemoteUpload[],
    busyPolicy?: string,
  ): Promise<boolean> {
    probeMark("send-now");
    setBusy(true);
    setError(null);
    try {
      // The outbox generates a stable command id, persists the prompt, and
      // clears it once the host accepts. If the prompt is queued because the
      // link is down, the outbox leaves it for recovery.
      // The answer to the closing choice card joins the message here, on the one
      // path that puts text on the wire, so every caller (a plain send, the queue
      // hand-off, a skill install, the recommendation card's dismiss) sends it
      // once and in the same place. The references are expanded after it: what
      // the reader typed is a token, and what the agent resolves is the link it
      // stands for.
      const ack = await sendRemotePrompt(desktopId, sessionId, {
        text: expandRemoteReferences(messageWithChoice(message), references),
        attachments: uploadsForSend,
        workspaceId,
        freshModelId,
        freshThinkingLevel,
        ...(busyPolicy ? { busyPolicy } : {}),
      });
      probeMark("ack", `session=${ack.sessionId ? "yes" : "no"}`);
      // Cleared only after the host accepted it: a prompt that failed on the
      // wire must not cost the user the paragraph they wrote or the file they
      // staged.
      setText("");
      setUploads([]);
      setReferences({});
      // The answer was sent with the words above, so it leaves the draft in the
      // same breath: a chip that outlived its message would make the next send
      // repeat it.
      writeChoice(null);
      clearRemoteComposerDraft(desktopId, sessionId);
      setPendingPrompt(null);
      if (!sessionId)
        onCreated?.(ack.sessionId);
      onSent();
      // Accepted into the queue rather than run: the panel is the host's, so it
      // is asked for its rows instead of being handed this one.
      probeMark("sent-handled");
      if (busyPolicy)
        queue.refresh();
      return true;
    }
    catch (err) {
      probeMark("send-failed", err instanceof Error ? err.message : String(err));
      if (isRecoverableSendError(err)) {
        const outbox = getRemoteOutbox(desktopId, sessionId);
        setPendingPrompt(outbox.prompt);
        setError(t("promptQueued"));
      }
      else {
        // A refusal the reader has to see: `session_busy` here means this client
        // sent without naming what a send means (or the host is older than the
        // policy), and anything else is the host saying no to this message.
        setError(err instanceof Error ? err.message : String(err));
      }
      return false;
    }
    finally {
      setBusy(false);
    }
  }

  /**
   * Take one waiting message back out of the host's queue.
   *
   * The panel's bin, and the first half of an edit: the host has no "change this
   * row's text" command, so what a reader considers an edit is a removal and a
   * re-send (`replaceQueued`).
   */
  async function cancelQueued(runId: string) {
    setError(null);
    try {
      await cancelRemoteQueuedRun(desktopId, sessionId, runId);
      // The reader's own bin: its terminal ack is confirmation, not news.
      queue.forget(runId);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      queue.refresh();
    }
  }

  /**
   * Start a parked row now, because the reader asked for it.
   *
   * The host parks a row that waited too long rather than spend credits on a
   * message the conversation has moved past, and only a person can start it
   * again — which is why this is a control and not a retry.
   */
  async function releaseQueued(runId: string) {
    setError(null);
    try {
      await releaseRemoteQueuedRun(desktopId, sessionId, runId);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      queue.refresh();
    }
  }

  /**
   * Change which option a waiting message's answer picked (design §5.8.2).
   *
   * The chip is the button, and what it sends is one statement, exactly as on a
   * local conversation: the row's text names the chosen option and the queue
   * sends that text, so a new pick with the old sentence would send the old one.
   * Both go in a single `edit_queued_run`, which the host applies where the row
   * already waits — its place in the queue, its files and its frozen settings are
   * untouched.
   *
   * No cancel-and-resend fallback here, deliberately: the chip is only drawn for a
   * row whose host *reports* its answer, and reporting it and accepting it landed
   * in the same host change, so a host that draws the chip can change it. A failure
   * is said, and the row is left exactly as it was.
   */
  async function changeQueuedChoice(runId: string, choice: SendQueueChoiceItem) {
    const row = queue.rows.find(item => item.runId === runId);
    if (!row)
      return;
    setError(null);
    try {
      await editRemoteQueuedRun(
        desktopId,
        sessionId,
        runId,
        rewriteQueuedChoiceText(row.text, choice),
        choice,
      );
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      queue.refresh();
    }
  }

  /**
   * Change a waiting message: correct its words where it already waits.
   *
   * The host edits the accepted prompt in place, so the row keeps its place in
   * the queue and the files it carries. That is the whole point: an edit used to
   * be a removal plus a re-send, and a re-send enters at the back — fixing a typo
   * in the second of four messages sent it after the fourth, an order the reader
   * never chose (reported 2026-11-14).
   *
   * A host too old to know the command answers "Unsupported command", and is
   * edited the only way that version can: [`replaceQueuedByResend`]. The panel's
   * editor already warns about the files such a host cannot carry, which is why
   * that has not become a silent difference between two machines.
   */
  async function replaceQueued(runId: string, content: string) {
    const next = content.trim();
    if (!next) {
      await cancelQueued(runId);
      return;
    }
    setError(null);
    try {
      await editRemoteQueuedRun(desktopId, sessionId, runId, next);
      queue.refresh();
      return;
    }
    catch (err) {
      if (!isUnsupportedCommandError(err)) {
        setError(errorMessage(err));
        queue.refresh();
        return;
      }
    }
    await replaceQueuedByResend(runId, next);
  }

  /**
   * The edit an older host understands: take the waiting message back out of its
   * queue, then send the new text behind the same running turn.
   *
   * Removed first, deliberately: a re-send that failed while the old row was
   * still queued would leave the reader with two copies of one message and no way
   * to tell which will run. An emptied row is not an edit — the panel's own rule
   * — so it is only removed.
   *
   * The row's files travel with the correction. A host path is not something this
   * machine can upload, so each one is fetched and staged back — the same round
   * trip the phone makes, and the only way to keep a photo in a message whose typo
   * is being fixed. They are fetched BEFORE the row is cancelled: a row taken back
   * while its files were still coming down would lose them. A host too old to
   * report them sends the words alone, and the panel's editor says so before
   * saving.
   *
   * If the re-send is refused after the removal, the words are put back in the
   * box: the row is gone on the host, and losing the text as well would leave the
   * reader nothing to retry with.
   */
  async function replaceQueuedByResend(runId: string, next: string) {
    const row = queue.rows.find(item => item.runId === runId);
    setError(null);
    let carried: RemoteUpload[] = [];
    try {
      carried = await Promise.all((row?.attachments ?? []).map(attachment =>
        carryQueuedAttachment(attachment)));
    }
    catch (err) {
      // Nothing has been cancelled yet, so the row is exactly as it was: the
      // failure is said, and the reader can try again or edit the words alone.
      setError(errorMessage(err));
      return;
    }
    try {
      await cancelRemoteQueuedRun(desktopId, sessionId, runId);
      queue.forget(runId);
      await sendRemotePrompt(desktopId, sessionId, {
        text: next,
        attachments: carried,
        workspaceId,
        freshModelId,
        freshThinkingLevel,
        busyPolicy: QUEUED_SEND_POLICY,
      });
      onSent();
    }
    catch (err) {
      setError(errorMessage(err));
      // The row is gone from the host by now. A link failure left the prompt in
      // the outbox, which will send it when the link returns; a refusal left it
      // nowhere, so the words go back in the box instead of being lost.
      if (!isRecoverableSendError(err))
        setText(current => current.trim() ? current : next);
    }
    finally {
      queue.refresh();
    }
  }

  /**
   * One file of a waiting message, as this client can send it again.
   *
   * The host's path is only readable there, so the bytes are fetched into this
   * app's transfer cache and staged back to the host, which is what mints the
   * upload id a prompt names.
   */
  async function carryQueuedAttachment(attachment: RemoteQueueAttachment): Promise<RemoteUpload> {
    const fetched = await previewRemoteFile({
      desktopId,
      name: attachment.name,
      path: attachment.path,
      sessionId,
    });
    return uploadRemoteFile({ desktopId, name: fetched.name, path: fetched.path });
  }

  /**
   * Look at one file a waiting message carries, before the run takes it.
   *
   * The path is the host's, so nothing here can open it directly: the bytes are
   * fetched into this app's preview cache and shown by the same overlay a
   * transcript chip uses. A file the overlay has no reader for is handed to the
   * OS instead of being refused.
   */
  async function previewQueued(attachment: RemoteQueueAttachment) {
    setError(null);
    try {
      const fetched = await previewRemoteFile({
        desktopId,
        name: attachment.name,
        path: attachment.path,
        sessionId,
      });
      if (previewKindForPath(fetched.name))
        setQueuePreview(fetched);
      else
        await openPath(fetched.path);
    }
    catch (err) {
      setError(errorMessage(err));
    }
  }

  /**
   * Whether this draft holds anything worth sending: words, files, or an answer
   * to a choice card.
   *
   * One predicate instead of three copies of `text.trim()`, because the three
   * call sites that ask it (the send button's `disabled`, `send()`'s own guard,
   * and the menu trigger) disagreeing is exactly how the answer stops being
   * sendable — the chip is drawn but the button stays grey (design §5.4).
   */
  const hasDraft = text.trim().length > 0 || uploads.length > 0 || choice !== null;

  /**
   * What the answer adds to the message on its way out (design §7).
   *
   * The answer leads and the typed words follow, matching the local editor's
   * document order, so the same draft sends the same bytes from either surface.
   * A lone answer sends the serialized form alone — plain text, because it has
   * to be readable by the TUI, an IM bot and the host's own transcript.
   */
  function messageWithChoice(words: string): string {
    if (!choice)
      return words;
    const answer = choiceAnswerText(choice);
    return words ? `${answer} ${words}` : answer;
  }

  async function send() {
    const message = text.trim();
    // An attachment with no words is still a message, which is how a file is
    // handed over without writing a prompt around it. An answer with no words is
    // a message too — that is requirement (d), and the reason this reads
    // `hasDraft` rather than the two older halves separately.
    //
    // A run in flight is the other thing that holds the send here: the host
    // answers one prompt at a time and refuses a second with "This session is
    // still running; wait for it to finish or abort it first". It no longer has
    // to: a send can name what it means (`busy_policy`), and `handOff` names it.
    // So a send while it streams is a choice — queue behind the reply, or stop
    // the reply and let the queue start — and the send button's menu asks it.
    // Enter reaches this function too, so the choice is asked here, where both
    // paths meet.
    if (!hasDraft || busy || evaluating || locked)
      return;
    // TEMPORARY probe: zero is the press, everything below is measured from it.
    probeStart();
    if (streaming) {
      setQueueChoiceOpen(true);
      return;
    }

    // Skill recommendation, from *that* host: the draft is held while it is
    // asked, and a returned card keeps it unsubmitted until the user acts
    // (install, dismiss, or send again). A timeout, no match or a refusal sends
    // normally — recommendation is best-effort.
    const task = fusionTask(message);
    if (task !== null && !peer?.features.includes("fusion_v1")) {
      setError(fusionT("fusion.unavailable"));
      return;
    }
    if (task !== null && !fusionAvailable) {
      setError(fusionT("fusion.disabled"));
      return;
    }
    if (task === "") {
      setText("/fusion ");
      return;
    }
    const reco = task === null ? skillRecommendation : undefined;
    if (reco && message) {
      // A card on screen and not yet acted on: a plain send means "send without
      // it", which is what the card's secondary button does. The send button
      // stays live in that state (only the recommend wait closes it), so
      // returning without sending would read as a broken button.
      if (reco.card) {
        reco.onDismiss();
        await sendNow(message, uploads);
        return;
      }
      setEvaluating(true);
      let card: SkillCandidate | null = null;
      try {
        card = await reco.onEvaluate(message);
      }
      finally {
        setEvaluating(false);
      }
      if (card)
        return;
    }

    await sendNow(message, uploads);
  }

  /**
   * Install the suggested skill on that host, then send the message with it
   * selected.
   *
   * A failed install leaves the card up and the draft untouched: the message was
   * written for a skill that is not there, and sending it anyway would be a
   * different message from the one the user agreed to.
   */
  async function installRecommended(reco: RemoteSkillRecommendation, card: SkillCandidate) {
    setInstallingSkill(true);
    setError(null);
    try {
      if (!await reco.onInstall(card))
        return;
      // The token leads, matching the `/skill` placement the app's own mention
      // menu and the Skills page prefill produce: it annotates the sentence
      // rather than being spliced in after the reader's last word.
      const withSkill = `/${card.name}${text.trim() ? ` ${text.trim()}` : ""}`;
      setText(withSkill);
      const staged = uploads;
      reco.onDismiss();
      await sendNow(withSkill.trim(), staged);
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setInstallingSkill(false);
    }
  }

  /**
   * Hand the draft to the conversation's session, and optionally end the run it
   * is waiting behind.
   *
   * The message is sent *now*, with `QUEUED_SEND_POLICY`, so what the reader
   * wrote is on the host before anything else happens to the run — an interrupt
   * that raced the text would otherwise be a lost paragraph. Its references are
   * expanded here exactly as `sendNow` expands them: a `#title` is a stand-in for
   * a link, and only the link means anything to the host.
   *
   * "Interrupt" is the reader's other answer to a send made behind a running
   * reply: stop that run, which is what makes the rows behind it start. The
   * interrupt comes second on purpose — the queued prompt is safe either way, and
   * a send that failed must still leave the draft in the field.
   *
   * This used to be the client's own queue: the draft went into this window's
   * store and was flushed as one joined message when the host reported the run
   * over. That flush existed only because a prompt could not be queued remotely;
   * now it can, so the session holds the row (and folds the consecutive ones into
   * one turn) and this window merely reads it back.
   */
  async function handOff(interrupt: boolean) {
    setQueueChoiceOpen(false);
    if (busy || locked || evaluating)
      return;
    const message = text.trim();
    if (!message && uploads.length === 0)
      return;
    const handedOver = await sendNow(message, uploads, QUEUED_SEND_POLICY);
    // Only a message that actually left is worth ending the reply for: a refusal
    // leaves the draft in the field, and stopping the run on top of it would cost
    // the reader both the paragraph and the answer they were waiting for.
    if (interrupt && handedOver)
      void stop();
  }

  async function stop() {
    setStopping(true);
    setError(null);
    try {
      await abortRemoteRun(desktopId, sessionId);
      onSent();
    }
    catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
    finally {
      setStopping(false);
    }
  }

  // Bound here rather than read inside the handlers: the card is only rendered
  // with one, so an install cannot be asked for without it — which is a fact
  // the types should carry rather than a guard that can never fire.
  const recommendationCard = skillRecommendation?.card ?? null;

  // The conversations a `#` reference can point at: that host's catalogue,
  // less the one being composed in.
  const referenceOptions = useMemo(
    () => remoteReferenceOptions(conversations, sessionId),
    [conversations, sessionId],
  );

  const commands = useRemoteCommands({
    canFusion: fusionAvailable,
    // A compact request is a command to the host too, and a host another device
    // drives refuses it. Left out of the menu rather than drawn disabled: a
    // slash menu is a list of things you can ask for.
    canCompact: canCompact && !busy && !evaluating && !locked,
    canReference: referenceOptions.length > 0,
    onCompact: () => onCompact?.(),
  });
  const query = slashQuery(text);
  /**
   * Whether this host could have skills to put in the menu.
   *
   * The capability it declared, not a guess: a host that never announced
   * `skills_v1` is a host whose `/` menu is commands only, and one that never had
   * the feature is never asked for a list it cannot send.
   */
  const supportsSkills = peer?.features.includes("skills_v1") === true;
  const hostSkills = useRemoteSkills({ desktopId, enabled: query !== null && supportsSkills });
  const slashGroups = query === null ? { commands: [], skills: [] } : buildRemoteSlashMenu(query, commands, hostSkills);
  // The flat order the keyboard walks, from the same function the menu draws
  // from: a highlight is only meaningful if it indexes the rows on screen.
  const slashItems = remoteSlashItems(slashGroups);
  const [activeItem, setActiveItem] = useState(0);

  /**
   * The `#` reference being typed at the caret, or null.
   *
   * `/` wins when both could apply at one caret — the order the phone's
   * composer keeps, and the local one's — so a draft is never offered two menus
   * for one keystroke. An Escape that closed the menu keeps it closed for the
   * word it was opened by; the next edit may open it again.
   */
  const referenceQuery = query === null && !referenceDismissed
    ? sessionReferenceQuery(text, caret)
    : null;
  const referenceSearch = referenceQuery === null ? "" : referenceQuery.query;
  const referenceItems = referenceQuery === null
    ? []
    : filterRemoteReferenceOptions(referenceOptions, referenceQuery.query);
  // The menu exists only where it can offer something: a `#` with no other
  // conversation to point at opens nothing rather than an empty panel.
  const referenceMenuOpen = referenceQuery !== null && referenceOptions.length > 0;
  const [activeReference, setActiveReference] = useState(0);
  // A new query means a new (shorter) list, so the highlight goes back to the row
  // the reader is about to see at the top.
  useEffect(() => {
    setActiveReference(0);
  }, [referenceSearch]);

  // A draft that arrived from somewhere other than a keystroke — the skill card's
  // insert, a cleared field, a chosen reference — has to be measured too, or the
  // box keeps the height of the text it no longer holds. An insert also has a
  // caret to place, which the browser would otherwise put at the end of the
  // value instead of where the word it replaced was.
  useEffect(() => {
    const node = textareaRef.current;
    if (!node)
      return;
    growToContent(node);
    const pending = pendingCaretRef.current;
    if (pending === null)
      return;
    pendingCaretRef.current = null;
    node.setSelectionRange(pending, pending);
    setCaret(pending);
  }, [text]);

  /**
   * Take the chosen item.
   *
   * A command runs and takes its word out of the draft; a skill leaves its own
   * name behind for the host to resolve when the prompt arrives, which is the
   * only thing `/name` means to the host. A command that hands over instead of
   * running (the reference row) leaves the token it names — the `#` — where the
   * slash word was, so the conversation menu opens in its place.
   */
  function chooseSlashItem(item: RemoteSlashItem) {
    setActiveItem(0);
    if (item.kind === "command") {
      const withoutWord = withoutSlashWord(text);
      if (item.command.id === "fusion") {
        const placed = `/fusion ${fusionTask(withoutWord) ?? withoutWord}`;
        setText(placed);
        pendingCaretRef.current = placed.length;
        textareaRef.current?.focus();
        return;
      }
      if (item.command.insert) {
        // A token is a word: it needs the space the slash word sat after, or
        // `hello#` would be typed where `hello #` was meant.
        const placed = withoutWord && !/\s$/.test(withoutWord)
          ? `${withoutWord} ${item.command.insert}`
          : `${withoutWord}${item.command.insert}`;
        setText(placed);
        pendingCaretRef.current = placed.length;
        setReferenceDismissed(false);
        textareaRef.current?.focus();
        return;
      }
      setText(withoutWord);
      item.command.run?.();
      return;
    }
    setText(insertRemoteSkill(text, item.skill.name));
  }

  /**
   * Take the picked conversation: leave its compact token where the `#` word
   * was, and remember the id the send expands it to.
   *
   * The menu has answered its question, so it stays closed for the token just
   * written (the caret sits after it, where nothing is being queried).
   */
  function chooseReference(option: RemoteReferenceOption) {
    if (!referenceQuery)
      return;
    const next = completeRemoteReference(text, referenceQuery, option, references);
    setText(next.text);
    // Pruned first: the token being replaced is gone from the new text, and a
    // dropped reference's entry must not outlive it.
    setReferences(current => ({
      ...pruneRemoteReferences(current, next.text),
      [next.token]: { sessionId: option.sessionId, title: option.title },
    }));
    pendingCaretRef.current = next.caret;
    setReferenceDismissed(true);
    textareaRef.current?.focus();
  }

  /**
   * What Enter means.
   *
   * One function for both paths that can produce it — the field's own handler and
   * the form's submit — because they disagreed: the form knew about the slash
   * menu and the field did not, so Enter while the menu was open sent the draft
   * (including the word that opened it) instead of running the command. The `#`
   * menu is here for the same reason.
   */
  function submit() {
    const highlighted = slashItems[activeItem];
    if (highlighted) {
      chooseSlashItem(highlighted);
      return;
    }
    const reference = referenceMenuOpen ? referenceItems[activeReference] : undefined;
    if (reference) {
      chooseReference(reference);
      return;
    }
    void send();
  }

  return (
    // The same shell as this app's own composer (`Composer.tsx`): the caller
    // supplies the layout (`className`), and what is fixed here is the shell
    // itself — `rounded-lg`/`border-line`/`p-2`/`shadow-panel`/`backdrop-blur`,
    // which is the box a reader recognises as "where I type".
    <form
      className={cn(
        "relative rounded-lg border border-line bg-surface/95 p-2 shadow-panel backdrop-blur",
        className,
      )}
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      {query !== null
        ? (
            <RemoteSlashMenu
              activeIndex={activeItem}
              groups={slashGroups}
              onChoose={chooseSlashItem}
            />
          )
        : null}
      {/* The `#` menu takes the same place, and the two cannot be open at once:
          a draft at one caret is asking one question. */}
      {referenceMenuOpen
        ? (
            <RemoteSessionMenu
              activeIndex={activeReference}
              emptyLabel={t("noSessionMatches")}
              items={referenceItems}
              onChoose={chooseReference}
              title={t("sessionMenuTitle")}
            />
          )
        : null}
      {error ? <p className="mb-2 text-xs text-danger">{error}</p> : null}
      {/* Why this conversation cannot be written in. Above the field, in the same
          place the queue notices sit: the reader is looking at the box they
          cannot use, and the reason belongs there rather than in the header. */}
      {archived
        ? (
            <p className="mb-2 text-xs text-ink-muted" data-testid="composer-archived-notice">
              {t("archivedReadOnly")}
            </p>
          )
        : null}
      {pendingPrompt
        ? (
            <p className="mb-2 text-xs text-warning">
              {t("promptPending")}
            </p>
          )
        : null}
      {/* A row that left the queue without running — folded into the turn ahead,
          taken back on another device, or lost with a deleted conversation — is
          not an event the host announces. Its terminal ack is the only trace, so
          it is said here; without it the row would simply disappear and the
          reader would believe the message had been sent. It lives outside the
          panel because it matters most when the panel is empty. */}
      {queue.notice
        ? (
            <p className="mb-2 text-xs text-ink-muted" data-queue-notice="">
              {fusionT(`composer.queue.notice.${remoteQueueNoticeReason(queue.notice.reason)}`, {
                reason: queue.notice.reason,
              })}
              {queue.notice.count > 1
                ? ` · ${fusionT("composer.queue.notice.more", { count: queue.notice.count })}`
                : ""}
            </p>
          )
        : null}
      {/* What is waiting behind this conversation's run on that host, in its own
          order. Above the box and below the notices, because it is the next thing
          to be sent, not something already in the transcript.
          The rows are the host's (`get_queue`), not this window's: the bin cancels
          one there, an edit is a cancel plus a re-send, and a parked row gets the
          "start it now" control only because the host parked it — a queue this
          client still held could not offer that, which is why `failed`/`onRetry`
          are not passed: there is no delivery of this client's to retry. */}
      {queue.rows.length > 0
        ? (
            <div className="mb-2">
              <SendQueuePanel
                // A host older than the field answers without a row's files: that
                // row's editor then says an edit sends the words alone. A row that
                // does report them shows them, and carries them into the re-send.
                attachmentsUnreported
                items={queue.rows.map(row => ({
                  attachments: row.attachments,
                  choice: row.choice,
                  content: row.text,
                  id: row.runId,
                  parked: isParkedRemoteQueueRow(row),
                }))}
                onPreviewAttachment={attachment => void previewQueued(attachment)}
                onRelease={id => void releaseQueued(id)}
                onRemove={id => void cancelQueued(id)}
                onUpdate={(id, content) => void replaceQueued(id, content)}
                // The chip re-offers the row's own answer; it is drawn only when
                // the host reported one (§5.8.2), so no `choice` travelling here
                // means no chip to press rather than an empty one.
                onUpdateChoice={(id, choice) => void changeQueuedChoice(id, choice)}
              />
            </div>
          )
        : null}
      {/* The recommendation, above the box it is holding: it names a skill on
          that computer and offers to install it there. */}
      {skillRecommendation && recommendationCard
        ? (
            <SkillRecommendCard
              description={recommendationCard.description}
              installing={installingSkill}
              name={recommendationCard.name}
              onDismiss={() => {
                skillRecommendation.onDismiss();
                void sendNow(text.trim(), uploads);
              }}
              onInstall={() => void installRecommended(skillRecommendation, recommendationCard)}
            />
          )
        : null}
      {/* What is about to be sent, named, with a way back out: an attachment the
          user cannot see is one they cannot remove. The local composer's own
          chip — same height, same radius, same transparent border (the chip is
          not a control), the same 16px remove button, and the same
          middle-truncation so the suffix stays visible while the stem shrinks. */}
      {choice
        ? (
            <div className="mb-2 flex flex-wrap items-center gap-1.5 px-1" data-choice-row>
              <SelectMenu
                align="left"
                open={choiceMenuOpen}
                onDismiss={() => setChoiceMenuOpen(false)}
                panelClassName="w-72 overflow-hidden"
                portal
                trigger={(
                  <RemoteChoiceChip
                    answer={choice}
                    onChange={() => setChoiceMenuOpen(true)}
                    onRemove={() => writeChoice(null)}
                  />
                )}
              >
                {choice.options.map(option => (
                  <SelectMenuItem
                    className="py-1.5"
                    key={option.id}
                    onSelect={() => {
                      setChoice((current) => {
                        if (!current)
                          return current;
                        // The answer already carries its question and every row, so
                        // the card is not asked again: `answerFromPick` needs the
                        // question without a pick, which is exactly the other three
                        // fields.
                        const { mode, options, title } = current;
                        const next = answerOrNull(answerFromPick(current, { mode, options, title }, option.id));
                        onChoiceChangeRef.current?.(next);
                        return next;
                      });
                      setChoiceMenuOpen(false);
                    }}
                    selected={choice.selectedIds.includes(option.id)}
                  >
                    <span className="min-w-0 flex-1 truncate">{option.label}</span>
                  </SelectMenuItem>
                ))}
              </SelectMenu>
            </div>
          )
        : null}
      {uploads.length > 0
        ? (
            <div className="mb-2 flex flex-wrap items-center gap-1.5 px-1">
              {uploads.map((upload) => {
                // Middle-truncate: the stem shrinks with an ellipsis while the
                // extension stays pinned, so "pasted-…0000.png" keeps its suffix.
                const { stem, ext } = splitFileName(upload.name);
                return (
                  <span
                    className="inline-flex max-w-64 items-center gap-1.5 rounded-md border border-transparent bg-surface-subtle px-2 py-1 text-xs text-ink-soft"
                    key={upload.uploadId}
                    title={upload.name}
                  >
                    <Paperclip aria-hidden className="size-3 shrink-0" />
                    <span className="flex min-w-0 items-center">
                      <span className="truncate">{stem}</span>
                      {ext ? <span className="shrink-0">{ext}</span> : null}
                    </span>
                    <button
                      aria-label={t("removeAttachment", { name: upload.name })}
                      className="inline-flex size-4 shrink-0 items-center justify-center rounded text-ink-muted transition-colors hover:bg-surface hover:text-ink"
                      onClick={() => setUploads(current => current.filter(item => item.uploadId !== upload.uploadId))}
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
      {/* The field is the local composer's, wrapped around a plain textarea.
            The local editor is a contenteditable div — it has the `@`, `/` and
            `#` menus built into it — so the markup cannot be shared; what can
            be shared is everything a reader sees: no inner border (the box's
            own border is the shell's), the same padding and type, and the same
            growth up to 40% of the window. A bordered `TextInput` inside a
            bordered shell put a control inside a control and made the two
            composers look like two different products. */}
      <textarea
        aria-label={t("composerLabel")}
        // A shelved conversation is read-only: its host refuses the prompt, and
        // a field that accepted the words first would offer a send that ends in
        // an error over text the reader had already written.
        readOnly={archived}
        // A bare textarea holds no placeholder attribute to carry this, and the
        // empty state is what decides whether the transcript behind may answer
        // an arrow key (see `lib/editableTarget`): the field autofocuses, so
        // without the marker a remote conversation would have no keyboard way
        // to page. An empty field is not somewhere anyone is typing *in*.
        {...(text === "" ? { [EMPTY_EDITOR_ATTR]: "" } : {})}
        // `block`, not the default `inline-block`: an inline-block textarea sits
        // on a text baseline, so its line box keeps room for the descender below
        // it — about 6px of empty space the local editor (a block-level `div`)
        // does not pay. The two composers were then 6px apart in height with
        // nothing visible to explain it.
        className="block max-h-[40vh] min-h-14 w-full resize-none overflow-y-auto whitespace-pre-wrap wrap-break-word bg-transparent px-2 py-1 text-sm leading-5 text-ink outline-none placeholder:text-ink-muted"
        onChange={(event) => {
          const value = event.target.value;
          setText(value);
          // A reference whose token the user edited away is no longer a
          // reference. Pruned here, on the edit that removed it, and not in an
          // effect on `text`: an effect also runs for text the composer put
          // there itself, and the first render after a draft is restored would
          // then prune the map against the empty text it replaced.
          setReferences(current => pruneRemoteReferences(current, value));
          // The caret the edit left: derived from the browser rather than
          // assumed at the end, so the `#` trigger follows a mid-draft edit.
          setCaret(event.target.selectionStart);
          setReferenceDismissed(false);
          growToContent(event.currentTarget);
        }}
        // Caret moves that are not edits — clicks, arrows — come through here.
        // A drag-selection reports a range, and a `#` under a selected range is
        // text being replaced, not a query.
        onSelect={(event) => {
          const node = event.currentTarget;
          setCaret(node.selectionStart === node.selectionEnd ? node.selectionStart : null);
        }}
        onPaste={event => void pasteFiles(event)}
        onCompositionStart={ime.onCompositionStart}
        onCompositionEnd={ime.onCompositionEnd}
        onKeyUp={ime.onKeyUp}
        onBlur={ime.onBlur}
        onKeyDown={(event) => {
          if (ime.shouldIgnoreKeyDown(event.nativeEvent))
            return;
          // The slash menu owns the arrows and Enter while it is open: the
          // word being typed is a command, not a sentence.
          if (query !== null && slashItems.length > 0) {
            if (event.key === "ArrowDown") {
              event.preventDefault();
              setActiveItem(index => (index + 1) % slashItems.length);
              return;
            }
            if (event.key === "ArrowUp") {
              event.preventDefault();
              setActiveItem(index => (index - 1 + slashItems.length) % slashItems.length);
              return;
            }
            if (event.key === "Escape") {
              event.preventDefault();
              setText(withoutSlashWord(text));
              return;
            }
          }
          // The conversation menu owns them in the same way: a `#` word is the
          // name of a conversation, and Enter on it chooses rather than sends.
          if (referenceMenuOpen) {
            if (referenceItems.length > 0) {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setActiveReference(index => (index + 1) % referenceItems.length);
                return;
              }
              if (event.key === "ArrowUp") {
                event.preventDefault();
                setActiveReference(index => (index - 1 + referenceItems.length) % referenceItems.length);
                return;
              }
            }
            if (event.key === "Escape") {
              // Escape closes the menu without taking the word away: what was
              // typed may be text the user wants (a markdown heading), and the
              // next keystroke offers the menu again.
              event.preventDefault();
              setReferenceDismissed(true);
              return;
            }
          }
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            submit();
          }
        }}
        placeholder={t(canCompact ? "composerPlaceholder" : "composerPlaceholderSkills")}
        ref={textareaRef}
        rows={1}
        value={text}
      />
      {/* The control row, in this app's own arrangement: attachment and the
          host's approval mode at the left, the host's model and thinking level
          beside the send button at the right. The same slots in the same order
          as the local composer, because these are the same four decisions —
          what goes with the message, how much the host may do on its own, and
          which model reasons about it. */}
      <div className="flex flex-wrap items-center justify-between gap-y-1 pt-1">
        <div className="flex min-w-0 items-center gap-1">
          <button
            aria-label={t("attach")}
            className="inline-flex size-7 items-center justify-center rounded-md text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-40"
            disabled={uploading || locked}
            onClick={() => void attach()}
            title={held ? t("heldSendBlocked") : archived ? t("archivedReadOnly") : t("attach")}
            type="button"
          >
            <Paperclip className="size-3.5" />
          </button>
          <RemoteSessionModesControl
            desktopId={desktopId}
            disabled={locked || archived}
            getDraft={() => text}
            peer={peer}
            sessionId={sessionId}
          />
          <RemoteApprovalMenu desktopId={desktopId} peer={peer} />
        </div>
        <div className="ms-auto flex min-w-0 items-center gap-2">
          {controls}
          {/* The run in flight takes the send button's meaning, and what is in
              the field decides which meaning it has. With a draft, the button
              asks what "send" should mean — hold it in the queue, or interrupt
              the run and send it now — because the host answers one prompt at a
              time and a second one is refused *after* it was written down. With
              an empty field, the one control in this slot is the Stop that ends
              the run; and with a queue waiting behind it, that Stop sends the
              queue as soon as the run is over.
              The button is disabled while an abort is outstanding, so `disabled`
              is the single guard against a second abort. Icon buttons, at the
              local composer's size and colour: the same two controls in the same
              place on both screens. */}
          {streaming
            ? (hasDraft && !locked
                ? (
                    <SelectMenu
                      align="right"
                      open={queueChoiceOpen}
                      onDismiss={() => setQueueChoiceOpen(false)}
                      panelClassName="w-72 overflow-hidden"
                      trigger={(
                        <button
                          aria-label={t("queueChoose")}
                          className="inline-flex size-7 items-center justify-center rounded-md bg-accent-fill text-white transition-colors hover:bg-accent-fill-hover disabled:cursor-not-allowed disabled:opacity-50"
                          disabled={busy || evaluating}
                          onClick={() => setQueueChoiceOpen(open => !open)}
                          title={t("queueChoose")}
                          type="button"
                        >
                          <ArrowUp className="size-3.5" />
                        </button>
                      )}
                    >
                      <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void handOff(false)}>
                        <span className="min-w-0 flex-1 space-y-0.5">
                          <span className="block truncate font-medium leading-tight text-ink">
                            {t("queueAdd")}
                          </span>
                          <span className="block text-xs leading-tight text-ink-muted">
                            {t("queueAddHint")}
                          </span>
                        </span>
                      </SelectMenuItem>
                      <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void handOff(true)}>
                        <span className="min-w-0 flex-1 space-y-0.5">
                          <span className="block truncate font-medium leading-tight text-ink">
                            {t(queue.rows.length > 0 ? "queueInterruptAll" : "queueInterrupt")}
                          </span>
                          <span className="block text-xs leading-tight text-ink-muted">
                            {t(queue.rows.length > 0 ? "queueInterruptAllHint" : "queueInterruptHint")}
                          </span>
                        </span>
                      </SelectMenuItem>
                    </SelectMenu>
                  )
                : (
                    <button
                      aria-label={stopping
                        ? t("stopping")
                        : queue.rows.length > 0 ? t("stopAndSendQueue") : t("stop")}
                      className="inline-flex size-7 items-center justify-center rounded-md bg-ink text-surface transition-colors hover:bg-ink-soft disabled:cursor-not-allowed disabled:opacity-50"
                      disabled={stopping}
                      onClick={() => void stop()}
                      title={stopping
                        ? t("stopping")
                        : queue.rows.length > 0 ? t("stopAndSendQueue") : t("stop")}
                      type="button"
                    >
                      {stopping ? <Loader2 className="size-3.5 animate-spin" /> : <Square className="size-3 fill-current" />}
                    </button>
                  ))
            : (
                <button
                  aria-label={busy ? t("sending") : t("send")}
                  className="inline-flex size-7 items-center justify-center rounded-md bg-accent-fill text-white transition-colors hover:bg-accent-fill-hover disabled:bg-accent-fill-disabled"
                  // `held` is not a state the button is briefly in (busy): it is the
                  // machine being someone else's, and the reason travels with the
                  // closed control rather than only in the banner above it.
                  disabled={!hasDraft || busy || uploading || evaluating || locked}
                  title={held ? t("heldSendBlocked") : archived ? t("archivedReadOnly") : busy ? t("sending") : t("send")}
                  type="submit"
                >
                  {busy ? <Loader2 className="size-3.5 animate-spin" /> : <ArrowUp className="size-3.5" />}
                </button>
              )}
        </div>
      </div>
      {/* A file of a waiting message, opened from its chip: the same overlay a
          transcript attachment opens, reading the copy this window just fetched. */}
      <FilePreviewOverlay
        kind={previewKindForPath(queuePreview?.name ?? "") ?? "text"}
        name={queuePreview?.name ?? ""}
        onClose={() => setQueuePreview(null)}
        open={queuePreview !== null}
        path={queuePreview?.path ?? ""}
      />
    </form>
  );
}
