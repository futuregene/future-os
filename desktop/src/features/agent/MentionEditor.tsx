import type { ClipboardEvent as ReactClipboardEvent, KeyboardEvent as ReactKeyboardEvent, Ref } from "react";
import type { WorkspaceFileResult } from "../../integrations/storage/threadStore";
import type { ChoiceAnswer } from "./composer/choiceAnswer";
import type { SessionMentionOption } from "./sessionMention";
import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { searchWorkspaceFiles } from "../../integrations/storage/threadStore";
import { cn } from "../../lib/cn";
import { EMPTY_EDITOR_ATTR } from "../../lib/editableTarget";
import { emitFutureEvent } from "../../lib/futureEvents";
import { useCommittedRef } from "../../lib/useCommittedRef";
import { useImeEnterGuard } from "../../lib/useImeEnterGuard";
import { localPathsFromUriList } from "./clipboardAttachments";
import { answerOrNull, choiceAnswerLabel, parseChoiceAnswer, pickChoiceOption } from "./composer/choiceAnswer";
import { ChoicePopover } from "./composer/ChoicePopover";
import { hashContext, isEditorEmpty, mentionContext, PILL_ATTR, serialize, slashContext } from "./composer/mentionDom";
import { FileMenu, SessionMenu, SlashMenu } from "./composer/MentionMenus";
import { parseMentionSegments } from "./mentionMarkdown";
import { filterSessionMentions } from "./sessionMention";
import { buildSlashMenuGroups } from "./slashMenu";

/** A skill offered by the `/` menu; `name` is the English slash-command name. */
export interface SkillMentionOption {
  name: string;
  /** Description in the current UI language. */
  description: string;
  /** Chinese name/description, matched by the `/` search but never displayed. */
  nameZh?: string | null;
  descriptionZh?: string | null;
}

/** A non-skill action offered above skills in the `/` menu. */
export interface ContextToolOption {
  id: string;
  /** Localized display name and description. */
  name: string;
  description: string;
  /** Hidden bilingual aliases used by search. */
  searchText: string;
}

export type SlashMenuItem
  = | { kind: "context-tool"; tool: ContextToolOption }
    | { kind: "skill"; skill: SkillMentionOption };

/** The pill's pencil, expanded: the question being re-answered and where it sits. */
interface ChoiceEditorState {
  /** Pill top-left, in the wrapper's coordinates (see `ChoicePopover`). */
  anchor: { left: number; top: number };
  answer: ChoiceAnswer;
  width: number;
}

/**
 * lucide's `Pencil` and `X` path data. The pill is built with the DOM API (see
 * `MentionEditor`), so an icon component cannot be mounted inside it; these two
 * paths are the whole of what the design asks for (§5.2).
 */
const CHOICE_ICON_PATHS = {
  change: ["M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z", "m15 5 4 4"],
  remove: ["M18 6 6 18", "m6 6 12 12"],
} as const;

const SVG_NS = "http://www.w3.org/2000/svg";

/**
 * WebKit keeps a GPU compositing surface alive for as long as a focused
 * editable blinks its native caret (roughly 485–510 MiB of `owned unmapped
 * (graphics)` on macOS, regardless of window size). After a short idle period
 * we draw a composited caret. Only an unfocused editor may become read-only
 * to release the retained surface without losing focus. Any input wakes the
 * native editable synchronously before the browser's default action.
 */
const CARET_IDLE_DELAY_MS = 1500;
const CARET_IDLE_CLASS = "composer-caret-idle";

interface CaretRect {
  left: number;
  top: number;
  height: number;
}

function supportsWebkitIdleCaret(): boolean {
  if (typeof CSS === "undefined" || typeof CSS.supports !== "function")
    return false;
  if (!CSS.supports("-webkit-user-modify", "read-only"))
    return false;
  const ua = navigator.userAgent;
  return ua.includes("AppleWebKit") && !/Chrome|Chromium|Edg|OPR/.test(ua);
}

function firstTextRect(range: Range): DOMRect | null {
  const rects = range.getClientRects();
  for (const rect of rects) {
    if (rect.height > 0)
      return rect;
  }
  const rect = range.getBoundingClientRect();
  return rect.height > 0 ? rect : null;
}

function lastTextRect(range: Range): DOMRect | null {
  const rects = range.getClientRects();
  for (let index = rects.length - 1; index >= 0; index--) {
    const rect = rects[index]!;
    if (rect.height > 0)
      return rect;
  }
  const rect = range.getBoundingClientRect();
  return rect.height > 0 ? rect : null;
}

function caretInText(node: Text, offset: number): CaretRect | null {
  const length = node.data.length;
  if (length === 0)
    return null;
  const range = document.createRange();
  // The glyph after the caret gives its left edge; at the end of the node the
  // previous glyph's right edge is the caret. A zero-width space still reports
  // line height, which is what we need for a blank trailing line.
  if (offset < length) {
    range.setStart(node, offset);
    range.setEnd(node, offset + 1);
    const rect = firstTextRect(range);
    if (rect)
      return { left: rect.left, top: rect.top, height: rect.height };
  }
  if (offset > 0) {
    range.setStart(node, Math.max(0, offset - 1));
    range.setEnd(node, offset);
    const rect = lastTextRect(range);
    if (rect)
      return { left: rect.right, top: rect.top, height: rect.height };
  }
  if (offset < length) {
    range.setStart(node, offset);
    range.setEnd(node, offset + 1);
    const rect = firstTextRect(range);
    if (rect)
      return { left: rect.right, top: rect.top, height: rect.height };
  }
  return null;
}

function lastTextPoint(node: Node): { node: Text; offset: number } | null {
  if (node.nodeType === Node.TEXT_NODE) {
    const text = node as Text;
    return { node: text, offset: text.data.length };
  }
  const children = node.childNodes;
  for (let index = children.length - 1; index >= 0; index--) {
    const point = lastTextPoint(children[index]!);
    if (point)
      return point;
  }
  return null;
}

function caretAtDomPoint(container: Node, offset: number): CaretRect | null {
  if (container.nodeType === Node.TEXT_NODE)
    return caretInText(container as Text, offset);
  const next = container.childNodes[offset];
  if (next) {
    if (next.nodeType === Node.TEXT_NODE) {
      const rect = caretInText(next as Text, 0);
      if (rect)
        return rect;
    }
    const probe = document.createRange();
    probe.selectNodeContents(next);
    const rect = firstTextRect(probe);
    if (rect)
      return { left: rect.left, top: rect.top, height: rect.height };
  }
  const previous = container.childNodes[offset - 1];
  if (previous) {
    const point = lastTextPoint(previous);
    if (point)
      return caretInText(point.node, point.offset);
    const probe = document.createRange();
    probe.selectNodeContents(previous);
    const rect = lastTextRect(probe);
    if (rect)
      return { left: rect.right, top: rect.top, height: rect.height };
  }
  return null;
}

function measureIdleCaret(editor: HTMLDivElement, wrapper: HTMLDivElement): CaretRect | null {
  const editorBox = editor.getBoundingClientRect();
  const wrapperBox = wrapper.getBoundingClientRect();
  if (!editorBox.height || !wrapperBox.height)
    return null;
  const style = getComputedStyle(editor);
  const lineHeight = Number.parseFloat(style.lineHeight) || 20;
  let caret: CaretRect | null = null;
  const selection = window.getSelection();
  if (selection && selection.rangeCount > 0) {
    const range = selection.getRangeAt(0);
    const anchor = range.collapsed ? range.startContainer : range.endContainer;
    const offset = range.collapsed ? range.startOffset : range.endOffset;
    if (editor.contains(anchor))
      caret = caretAtDomPoint(anchor, offset);
  }
  if (!caret) {
    const end = document.createRange();
    end.selectNodeContents(editor);
    end.collapse(false);
    caret = caretAtDomPoint(end.startContainer, end.startOffset);
  }
  if (!caret) {
    caret = {
      left: editorBox.left + (Number.parseFloat(style.paddingLeft) || 0),
      top: editorBox.top + (Number.parseFloat(style.paddingTop) || 0),
      height: lineHeight,
    };
  }
  if (!Number.isFinite(caret.left) || !Number.isFinite(caret.top))
    return null;
  const height = Math.min(Math.max(caret.height, 8), lineHeight * 2, editorBox.height);
  // A caret scrolled outside the editor's viewport is invisible natively too;
  // leave the overlay off rather than pinning a fake caret to the edge.
  if (caret.top < editorBox.top - 1 || caret.top + height > editorBox.bottom + 1)
    return null;
  const left = Math.max(editorBox.left, Math.min(caret.left, editorBox.right - 2));
  return {
    left: left - wrapperBox.left,
    top: caret.top - wrapperBox.top,
    height,
  };
}

/** A 12px lucide-shaped glyph, built as SVG nodes (no markup strings). */
function choiceIcon(paths: readonly string[]): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  const attributes = {
    "fill": "none",
    "height": "12",
    "stroke": "currentColor",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "stroke-width": "2",
    "viewBox": "0 0 24 24",
    "width": "12",
  };
  for (const [name, value] of Object.entries(attributes))
    svg.setAttribute(name, value);
  for (const d of paths) {
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", d);
    svg.appendChild(path);
  }
  return svg;
}

export interface MentionEditorHandle {
  /** Serialize to markdown: text verbatim, each file pill → `[name](./path)`. */
  getContent: () => string;
  /**
   * The same content, minus the choice answer's pill: what the conversation
   * draft stores as its text. The answer travels in the draft's own `choice`
   * field, so carrying its plain-text form in `text` as well would put it back
   * twice on the next load (once as text, once as the rebuilt pill).
   */
  getDraftContent: () => string;
  /** Empty the editor. */
  clear: () => void;
  focus: () => void;
  /**
   * Insert a file mention pill programmatically (e.g. from the file tree),
   * without an active `@` query. `path` is workspace-relative; the pill lands at
   * the caret when it's inside the editor, otherwise appended at the end.
   */
  insertMention: (file: { path: string; name: string }) => void;
  /**
   * Set (or with `null` clear) the choice card's answer, which lives in the
   * editor as an atomic pill. That placement is the whole of §5.2.1: a pill is
   * content, so `isEditorEmpty` sees it and the send button lights up without
   * the `disabled` expression being touched. Idempotent — the box holds at most
   * one answer. Like `restore()`, it does not fire `onChange`: the caller is the
   * one that just changed the draft.
   */
  setChoice: (answer: ChoiceAnswer | null) => void;
  /**
   * Rebuild the editor from a `getContent()` markdown string (text + mention
   * pills); empty string clears it. Inverse of `getContent()` for those pill
   * kinds; does not fire `onChange`. Used to restore a persisted draft.
   */
  restore: (content: string) => void;
}

interface MentionEditorProps {
  workspaceId?: string | null;
  /** Installed skills for the `/` menu; omit/empty to disable the menu. */
  skills?: SkillMentionOption[];
  /** Common context actions shown above skills in the `/` menu. */
  contextTools?: ContextToolOption[];
  onContextToolSelect?: (toolId: string) => void;
  /** Conversations offered by the `#` menu, in menu order; omit/empty to disable it. */
  sessions?: SessionMentionOption[];
  disabled?: boolean;
  /**
   * Whether `@` / `/` / `#` open their menus while typing.
   *
   * Off for the Vibe panel's input layer (`VIBE.md` §5.3): a dictated sentence
   * arrives as one inserted run, and a recognized "slash" or a path would put a
   * menu over the transcript — worse, the next utterance's keys would feed the
   * menu instead of the sentence. The text still lands; only the popups go.
   */
  triggers?: boolean;
  placeholder: string;
  className?: string;
  /** Enter pressed (not Shift, not during IME): parent reads getContent, sends, clears. */
  onSubmit: () => void;
  /** Fires when the editor transitions between empty and non-empty. */
  onEmptyChange?: (empty: boolean) => void;
  /**
   * Fires after any user-driven content edit (typing, mention insert, newline,
   * paste) so the parent can persist a draft. NOT fired by `restore()`.
   */
  onChange?: () => void;
  /**
   * The choice card's answer was changed from inside the editor — the pill's
   * pencil picked something else, or its cross removed the answer (`null`). The
   * draft owns the value (§2); this is the write path back to it.
   */
  onChoiceChange?: (answer: ChoiceAnswer | null) => void;
  /** Local filesystem paths advertised by the clipboard's `text/uri-list`. */
  onPasteAttachmentPaths?: (paths: string[]) => void;
  /** Clipboard files without a local URI, handed to the parent for copying. */
  onPasteFiles?: (files: File[]) => void;
  /**
   * A paste that carried neither text nor files. WebKitGTK reports an empty
   * `DataTransfer` for a clipboard image, so the parent asks the native
   * pasteboard for the bytes the WebView never received.
   */
  onPasteEmpty?: () => void;
  /**
   * The conversation's sent messages, for `↑`/`↓` on an empty box.
   *
   * Omitted where walking history makes no sense (the panel's dictation layer),
   * and then the arrows are the editor's alone. See `composerHistory` for the
   * cursor the composer hands in.
   */
  history?: { next: () => string | null; previous: () => string | null };
  ref?: Ref<MentionEditorHandle>;
}

/** Marks a file pill span; `data-path` holds the `./relative/path` target. */

/**
 * `@`-mention editor. A non-controlled `contentEditable` div: React renders it
 * empty once and never re-renders its contents — all edits are imperative DOM
 * ops. This is the only way `contentEditable` coexists with IME in WebKit (our
 * Tauri macOS webview), which cancels a composition if the DOM is mutated under
 * it. File picks become `contentEditable=false` pill spans (native atomic
 * delete); on submit the DOM serializes back to `[name](./path)` markdown — the
 * exact format the plain textarea produced before.
 */
export function MentionEditor({
  workspaceId,
  skills,
  contextTools = [],
  onContextToolSelect,
  sessions: sessionOptions,
  disabled,
  triggers = true,
  placeholder,
  className,
  onSubmit,
  onEmptyChange,
  onChange,
  onPasteAttachmentPaths,
  onPasteFiles,
  onPasteEmpty,
  history,
  onChoiceChange,
  ref,
}: MentionEditorProps) {
  const { t } = useTranslation("agent");
  // The choice-card copy lives beside the card's renderer (markdown.json); the
  // pill is the same answer wearing the composer's clothes, so it reads the same
  // labels rather than a second copy of them.
  const { t: tChoice } = useTranslation("markdown");
  const editorRef = useRef<HTMLDivElement | null>(null);
  // The caret the reader last left inside the box. A choice card's row lives in
  // the transcript, not in the composer, so clicking one moves focus away and
  // the browser drops the selection — by the time the answer arrives there is no
  // live caret to insert at. The box remembers the last one instead, which is
  // what puts the pill where the reader was typing rather than at the end.
  const lastCaretRef = useRef<Range | null>(null);
  const ime = useImeEnterGuard();
  const { isComposingRef } = ime;
  // null → no active mention; "" → `@` with empty query (recents).
  const [query, setQuery] = useState<string | null>(null);
  const [results, setResults] = useState<WorkspaceFileResult[]>([]);
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState(0);
  // `/` trigger: null → inactive; "" → bare `/` (all tools and skills).
  const [slashQuery, setSlashQuery] = useState<string | null>(null);
  const [selectedSlashItem, setSelectedSlashItem] = useState(0);
  // `#` trigger: null → inactive; "" → bare `#` (every conversation).
  const [hashQuery, setHashQuery] = useState<string | null>(null);
  const [selectedSession, setSelectedSession] = useState(0);
  const [empty, setEmpty] = useState(true);
  const emptyRef = useRef(true);
  // The pill's pencil, expanded in place: the question it re-opens and where to
  // draw it. `null` while closed.
  const [choiceEditor, setChoiceEditor] = useState<ChoiceEditorState | null>(null);
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  // Whether the text in the box came from `↑` (and may be walked further) rather
  // than from the reader. Cleared by the next real edit.
  const recallingRef = useRef(false);
  // Idle native-caret suppression (see CARET_IDLE_DELAY_MS). The class lives on
  // the wrapper imperatively so a keydown can make the editor editable again
  // synchronously, before the browser inserts the first key.
  const caretTimerRef = useRef<number | null>(null);
  const caretIdleRef = useRef(false);
  const editorFocusedRef = useRef(false);
  const wakeCaretRef = useRef<(() => void) | null>(null);
  const disabledRef = useCommittedRef(Boolean(disabled));
  const [idleCaret, setIdleCaret] = useState<CaretRect | null>(null);

  const slashGroups = useMemo(
    () => slashQuery === null
      ? { contextTools: [], skills: [] }
      : buildSlashMenuGroups(slashQuery, contextTools, skills ?? []),
    [contextTools, skills, slashQuery],
  );
  const slashItems = useMemo<SlashMenuItem[]>(() => [
    ...slashGroups.contextTools.map(tool => ({ kind: "context-tool" as const, tool })),
    ...slashGroups.skills.map(skill => ({ kind: "skill" as const, skill })),
  ], [slashGroups]);
  const slashMenuOpen = slashQuery !== null && (contextTools.length > 0 || (skills?.length ?? 0) > 0);
  // Ask once per opening, including when the rail has no other loaded
  // conversations. Remote and plain editors omit the local session catalogue.
  const requestingSessions = hashQuery !== null && sessionOptions !== undefined;
  useEffect(() => {
    if (requestingSessions)
      emitFutureEvent("session-mentions-requested", undefined);
  }, [requestingSessions]);
  const sessionMenuOpen = requestingSessions && sessionOptions.length > 0;
  // The `#` menu is one list ordered by recency (see `sessionMentionOptions`),
  // unlike the rail's workspace tree — the row most recently worked in leads.
  const sessionItems = useMemo<SessionMentionOption[]>(
    () => (hashQuery === null || !sessionOptions ? [] : filterSessionMentions(sessionOptions, hashQuery)),
    [hashQuery, sessionOptions],
  );

  // Live mirror of the skills prop so the imperative restore() can rebuild
  // skill pills from `/name` tokens without re-declaring the handle.
  const skillsRef = useCommittedRef(skills);

  const syncEmpty = useCallback(() => {
    const next = isEditorEmpty(editorRef.current);
    if (emptyRef.current === next)
      return;
    emptyRef.current = next;
    setEmpty(next);
    // Notify outside the state updater: React may replay updaters, and the
    // parent must not be updated while this component is rendering.
    onEmptyChange?.(next);
  }, [onEmptyChange]);

  useEffect(() => {
    const editor = editorRef.current;
    if (!editor)
      return;
    // The browser owns this DOM. Native edits need not arrive through our
    // input handlers; reconcile from mutations too so the placeholder cannot
    // remain over existing text. Only read the DOM, preserving WebKit IME and
    // the caret. Keep explicit syncs for immediate clear/restore/paste updates.
    const observer = new MutationObserver(() => {
      wakeCaretRef.current?.();
      syncEmpty();
    });
    observer.observe(editor, { childList: true, characterData: true, subtree: true });
    syncEmpty();
    return () => observer.disconnect();
  }, [syncEmpty]);

  // Rebuild the DOM from markdown: verbatim text becomes text nodes, each
  // `[name](./path)` mention and `[title](futureos://session/<id>)` reference
  // becomes an atomic pill (same builders as a live pick), so the editor never
  // re-hydrates raw markup. Also what `↑`/`↓` recall writes (see the key
  // handler), which is why it is a local function and not only a handle method.
  function restoreContent(content: string) {
    const editor = editorRef.current;
    if (editor) {
      editor.innerHTML = "";
      for (const segment of content ? parseMentionSegments(content) : []) {
        if (segment.mention && segment.sessionId)
          editor.appendChild(buildSessionPill({ sessionId: segment.sessionId, title: segment.text }));
        else if (segment.mention && segment.path)
          editor.appendChild(buildPill({ name: segment.text, path: segment.path.replace(/^\.\//, "") }));
        else if (segment.text)
          appendTextWithSkillPills(editor, segment.text);
      }
      // Focus and park the caret at the end: a bare focus() drops the caret at
      // the start, which reads as "cursor jumped before the restored text".
      editor.focus();
      const selection = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(editor);
      range.collapse(false);
      selection?.removeAllRanges();
      selection?.addRange(range);
    }
    closeMenu();
    syncEmpty();
  }

  useImperativeHandle(ref, () => ({
    getContent: () => serialize(editorRef.current),
    getDraftContent: () => serialize(editorRef.current, { omitChoice: true }),
    clear: () => {
      if (editorRef.current)
        editorRef.current.innerHTML = "";
      closeMenu();
      syncEmpty();
    },
    focus: () => editorRef.current?.focus(),
    insertMention,
    setChoice: (answer: ChoiceAnswer | null) => {
      writeChoicePill(answer);
      if (answer)
        caretAfterChoice();
    },
    restore: restoreContent,
  }));

  function closeMenu() {
    setQuery(null);
    setOpen(false);
    setSlashQuery(null);
    setHashQuery(null);
  }

  // Refresh the active trigger (`@` file mention, `/` skill or `#` conversation)
  // at the caret.
  function updateTrigger() {
    if (!triggers) {
      // Nothing may open: see the prop's comment. Clearing the three is also what
      // closes a menu that was already open when the layer took the editor over.
      setQuery(null);
      setSlashQuery(null);
      setHashQuery(null);
      return;
    }
    const editor = editorRef.current;
    const mention = mentionContext(editor);
    if (mention) {
      setQuery(mention.query);
      setSlashQuery(null);
      setHashQuery(null);
      return;
    }
    setQuery(null);
    const slash = slashContext(editor);
    if (slash) {
      setSlashQuery(slash.query);
      setHashQuery(null);
      return;
    }
    setSlashQuery(null);
    const hash = hashContext(editor);
    setHashQuery(hash ? hash.query : null);
  }

  // Reset the highlighted slash item whenever the `/` query changes.
  useEffect(() => {
    setSelectedSlashItem(0);
  }, [slashQuery]);

  // Remember where the reader's caret is while it is in the box (see
  // `lastCaretRef`). `selectionchange` is the one event that covers every way a
  // caret lands in a contenteditable — clicking, typing, arrow keys, a programmatic
  // move — without the editor having to re-implement them.
  useEffect(() => {
    const remember = () => {
      const editor = editorRef.current;
      const selection = window.getSelection();
      if (!editor || !selection || selection.rangeCount === 0)
        return;
      const range = selection.getRangeAt(0);
      if (!editor.contains(range.commonAncestorContainer))
        return;
      lastCaretRef.current = range.cloneRange();
    };
    document.addEventListener("selectionchange", remember);
    return () => document.removeEventListener("selectionchange", remember);
  }, []);

  // Hide the native caret while idle. The CSS :not(:focus) guard is essential:
  // WebKit can blur a focused editor when user-modify becomes read-only, so
  // its own keydown listener would never receive the next keystroke.
  useEffect(() => {
    const editor = editorRef.current;
    const wrapper = wrapperRef.current;
    if (!editor || !wrapper || !supportsWebkitIdleCaret())
      return;
    let active = true;

    const clearTimer = () => {
      if (caretTimerRef.current !== null) {
        window.clearTimeout(caretTimerRef.current);
        caretTimerRef.current = null;
      }
    };

    const leaveIdle = (updateState: boolean) => {
      wrapper.classList.remove(CARET_IDLE_CLASS);
      const wasIdle = caretIdleRef.current;
      caretIdleRef.current = false;
      if (wasIdle && updateState)
        setIdleCaret(null);
    };

    const canIdle = () => active
      && !disabledRef.current
      && !isComposingRef.current
      && document.hasFocus()
      && editor.isConnected
      && editor.clientHeight > 0;

    const showOverlay = () => {
      if (document.activeElement !== editor) {
        setIdleCaret(null);
        return;
      }
      const rect = measureIdleCaret(editor, wrapper);
      setIdleCaret(rect);
    };

    const enterIdle = () => {
      clearTimer();
      if (!canIdle())
        return;
      wrapper.classList.add(CARET_IDLE_CLASS);
      caretIdleRef.current = true;
      showOverlay();
    };

    const schedule = () => {
      clearTimer();
      if (!canIdle())
        return;
      caretTimerRef.current = window.setTimeout(enterIdle, CARET_IDLE_DELAY_MS);
    };

    const wake = () => {
      // Remove read-only now, not in a later render: the browser's default
      // keydown action must see an editable box.
      leaveIdle(true);
      schedule();
    };
    wakeCaretRef.current = wake;

    const onFocus = () => {
      editorFocusedRef.current = true;
      wake();
    };
    const onBlur = () => {
      editorFocusedRef.current = false;
      // Focus moved elsewhere in the app (or to the body after activation).
      // Keep an already-idle read-only editor as it is, but drop the caret
      // overlay; if it was still editable, start the countdown now.
      if (caretIdleRef.current)
        setIdleCaret(null);
      else
        schedule();
    };
    const onWindowBlur = () => {
      clearTimer();
      leaveIdle(true);
    };
    const onWindowFocus = () => {
      if (document.hasFocus())
        schedule();
    };
    const onVisibilityChange = () => {
      if (document.hidden) {
        clearTimer();
        leaveIdle(true);
      }
      else {
        onWindowFocus();
      }
    };
    const onSelectionChange = () => {
      const selection = window.getSelection();
      if (!selection || selection.rangeCount === 0)
        return;
      const range = selection.getRangeAt(0);
      const anchor = range.collapsed ? range.startContainer : range.endContainer;
      if (!editor.contains(anchor))
        return;
      if (caretIdleRef.current) {
        // The selection moved while idle: reposition the overlay but keep the
        // native caret hidden.
        showOverlay();
        return;
      }
      wake();
    };

    if (document.hasFocus())
      schedule();

    editor.addEventListener("focus", onFocus);
    editor.addEventListener("blur", onBlur);
    const wakeEvents = [
      "pointerdown",
      "mousedown",
      "touchstart",
      "keydown",
      "beforeinput",
      "input",
      "compositionstart",
      "compositionend",
      "paste",
      "cut",
      "drop",
      "scroll",
    ];
    for (const type of wakeEvents)
      editor.addEventListener(type, wake, true);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("focus", onWindowFocus);
    window.addEventListener("resize", wake);
    document.addEventListener("visibilitychange", onVisibilityChange);
    document.addEventListener("selectionchange", onSelectionChange);

    return () => {
      active = false;
      clearTimer();
      leaveIdle(false);
      wakeCaretRef.current = null;
      editor.removeEventListener("focus", onFocus);
      editor.removeEventListener("blur", onBlur);
      for (const type of wakeEvents)
        editor.removeEventListener(type, wake, true);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("focus", onWindowFocus);
      window.removeEventListener("resize", wake);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      document.removeEventListener("selectionchange", onSelectionChange);
    };
  }, [disabledRef, isComposingRef]);

  // `disabled` toggles contentEditable and can leave focus in place without a
  // new focus event; restart the idle countdown once the box can edit again.
  useEffect(() => {
    wakeCaretRef.current?.();
  }, [disabled]);

  // Same for the `#` menu: a new query means a new (shorter) result list.
  useEffect(() => {
    setSelectedSession(0);
  }, [hashQuery]);

  // Debounced workspace-file search driven by the active-mention query.
  useEffect(() => {
    if (query === null || !workspaceId || disabled) {
      setOpen(false);
      setResults([]);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      searchWorkspaceFiles({ limit: 10, query, workspaceId })
        .then((next) => {
          if (!cancelled) {
            setResults(next);
            setSelected(0);
            setOpen(true);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setResults([]);
            setOpen(false);
          }
        });
    }, 120);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query, workspaceId, disabled]);

  // Build the atomic (contenteditable=false) pill span for a file mention. Its
  // `data-path` holds the `./relative` target that serialize() reads back.
  function buildPill(file: { path: string; name: string }): HTMLSpanElement {
    const pill = document.createElement("span");
    pill.setAttribute(PILL_ATTR, "file");
    pill.setAttribute("data-path", `./${file.path}`);
    pill.setAttribute("contenteditable", "false");
    pill.className = "text-accent";
    pill.textContent = file.name;
    return pill;
  }

  // Skill pill: same atomic/highlighted treatment as a file pill; serialize()
  // reads `data-skill` back into the `/name` token the agent understands.
  function buildSkillPill(name: string): HTMLSpanElement {
    const pill = document.createElement("span");
    pill.setAttribute(PILL_ATTR, "skill");
    pill.setAttribute("data-skill", name);
    pill.setAttribute("contenteditable", "false");
    pill.className = "text-accent";
    pill.textContent = `/${name}`;
    return pill;
  }

  // Session pill: shows the conversation's title, carries its session id.
  // serialize() writes the `futureos://session/<id>` link the agent resolves.
  function buildSessionPill(session: { sessionId: string; title: string }): HTMLSpanElement {
    const pill = document.createElement("span");
    pill.setAttribute(PILL_ATTR, "session");
    pill.setAttribute("data-session", session.sessionId);
    pill.setAttribute("data-title", session.title);
    pill.setAttribute("contenteditable", "false");
    pill.className = "text-accent";
    pill.textContent = `#${session.title}`;
    return pill;
  }

  /** The choice card's answer pill, if the box holds one. */
  function choicePill(): HTMLSpanElement | null {
    return editorRef.current?.querySelector<HTMLSpanElement>(`[${PILL_ATTR}="choice"]`) ?? null;
  }

  // Choice pill: the answer, as an atomic element *inside* the editor.
  //
  // Where it sits is the whole of §5.2.1: `isEditorEmpty` returns false for any
  // `[data-mention]`, so a picked answer lights the send button without the
  // `disabled` expression in ComposerControls ever being touched — requirement
  // (d) ("send without typing") falls out of the editor's own emptiness rule,
  // and removing the pill turns the button grey again.
  function buildChoicePill(answer: ChoiceAnswer): HTMLSpanElement {
    const pill = document.createElement("span");
    pill.setAttribute(PILL_ATTR, "choice");
    pill.setAttribute("data-choice", JSON.stringify(answer));
    pill.setAttribute("contenteditable", "false");
    // Measured look (§5.2): `accent-soft` fill, `accent` text, 0.92em, ~21px tall.
    pill.className = "mx-0.5 inline-flex h-[21px] max-w-full items-center gap-0.5 rounded bg-accent-soft py-0 pr-1 pl-1.5 align-middle text-[0.92em] leading-[21px] text-accent";
    const label = document.createElement("span");
    label.className = "max-w-[18rem] truncate";
    // The picked labels, and nothing else: `answerOrNull` keeps a pill from being
    // built for an answer with no pick, so this never has to fall back to the
    // card's question — which would print a question as if it were the answer.
    label.textContent = choiceAnswerLabel(answer);
    pill.appendChild(label);
    for (const action of ["change", "remove"] as const) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "flex size-4 shrink-0 cursor-pointer items-center justify-center rounded-sm opacity-70 hover:bg-surface hover:opacity-100";
      button.setAttribute("data-choice-action", action);
      button.setAttribute("aria-label", tChoice(action === "change" ? "choice.chip.change" : "choice.chip.remove", { title: answer.title }));
      // Keep the editor's focus and caret: the pill is what is being edited, not
      // a reason to leave the box.
      button.appendChild(choiceIcon(action === "change" ? CHOICE_ICON_PATHS.change : CHOICE_ICON_PATHS.remove));
      button.addEventListener("mousedown", event => event.preventDefault());
      button.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        if (action === "remove")
          removeChoice();
        else
          openChoiceEditor(pill);
      });
      pill.appendChild(button);
    }
    return pill;
  }

  /** Read the pill's payload and expand the question above it (§5.3). */
  function openChoiceEditor(pill: HTMLSpanElement) {
    const answer = parseChoiceAnswer(pill.getAttribute("data-choice"));
    const wrapper = wrapperRef.current;
    if (!answer || !wrapper)
      return;
    const pillRect = pill.getBoundingClientRect();
    const wrapperRect = wrapper.getBoundingClientRect();
    setChoiceEditor({
      anchor: { left: pillRect.left - wrapperRect.left, top: pillRect.top - wrapperRect.top },
      answer,
      width: wrapperRect.width,
    });
    closeMenu();
  }

  /**
   * Where a new answer goes: the caret the reader left in the box, or the end
   * when they never put one there (an untouched composer, a restored draft).
   *
   * The live selection wins when it is inside the editor — that is a caret the
   * editor still owns. Otherwise the remembered one is used, which is the case a
   * card row click produces: the transcript's button has focus by then and the
   * browser's selection is gone. A *selection* collapses to its end rather than
   * being replaced, so clicking a row never deletes the words the reader had
   * highlighted.
   */
  function choiceInsertionRange(editor: HTMLDivElement): Range {
    const live = window.getSelection();
    const candidates = [
      live && live.rangeCount > 0 ? live.getRangeAt(0) : null,
      lastCaretRef.current,
    ];
    const range = document.createRange();
    for (const candidate of candidates) {
      if (!candidate || !editor.contains(candidate.endContainer))
        continue;
      range.setStart(candidate.endContainer, candidate.endOffset);
      range.collapse(true);
      return range;
    }
    range.selectNodeContents(editor);
    range.collapse(false);
    return range;
  }

  /** Write the answer into the editor at the reader's caret, or drop it; one pill. */
  function writeChoicePill(rawAnswer: ChoiceAnswer | null) {
    const editor = editorRef.current;
    if (!editor)
      return;
    // Zero ticks is no answer, not an answer with a question and nothing in it:
    // the pill exists to say what was picked (§5.2.1), so there is nothing to
    // draw. §7 sends no tag for it either — one rule, both ends of the same
    // answer.
    const answer = answerOrNull(rawAnswer);
    const existing = choicePill();
    // Changing the answer keeps the pill where the reader put it: the box's
    // order is theirs, and re-picking a row is not a reason to move the answer
    // behind the words they typed after it.
    if (answer && existing) {
      existing.replaceWith(buildChoicePill(answer));
      syncEmpty();
      return;
    }
    // The pill owns the single space after it, so dropping the answer must not
    // leave a blank line behind.
    const trailing = existing?.nextSibling ?? null;
    existing?.remove();
    if (trailing && trailing.nodeType === Node.TEXT_NODE && (trailing.textContent ?? "") === " ")
      trailing.remove();
    if (answer) {
      // One node sequence — the pill and its editable space — inserted in one
      // `insertNode`, so the split of the text under the caret happens once and
      // the pill is left directly followed by the space it owns (the removal
      // above, and `caretAfterChoice`, both read that neighbour).
      const range = choiceInsertionRange(editor);
      const fragment = document.createDocumentFragment();
      fragment.append(buildChoicePill(answer), document.createTextNode(" "));
      range.insertNode(fragment);
    }
    syncEmpty();
  }

  /** Swap the pill's answer in place: the box's order is the reader's own. */
  function replaceChoicePill(rawAnswer: ChoiceAnswer) {
    // Unticking a multi-choice card's last row is a removal, so it goes through
    // the path that also drops the pill's own trailing space.
    const answer = answerOrNull(rawAnswer);
    if (!answer) {
      writeChoicePill(null);
      return;
    }
    const existing = choicePill();
    if (!existing) {
      writeChoicePill(answer);
      return;
    }
    existing.replaceWith(buildChoicePill(answer));
    syncEmpty();
  }

  /** Put the caret after the answer, so typing continues where the reader was. */
  function caretAfterChoice() {
    const editor = editorRef.current;
    const pill = choicePill();
    if (!editor || !pill)
      return;
    editor.focus();
    const after = document.createRange();
    after.setStartAfter(pill.nextSibling ?? pill);
    after.collapse(true);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(after);
  }

  function removeChoice() {
    writeChoicePill(null);
    setChoiceEditor(null);
    onChange?.();
    onChoiceChange?.(null);
  }

  function pickChoice(optionId: string) {
    if (!choiceEditor)
      return;
    const picked = pickChoiceOption(choiceEditor.answer, optionId);
    replaceChoicePill(picked);
    setChoiceEditor(null);
    caretAfterChoice();
    onChange?.();
    // The parent's copy is the draft: it must agree with the pill, which is gone
    // once nothing is ticked.
    onChoiceChange?.(answerOrNull(picked));
  }

  // Append plain text to the editor, upgrading every `/name` token that names
  // an installed skill into a pill (used by draft restore, where the serialized
  // markdown only carries the raw token).
  function appendTextWithSkillPills(editor: HTMLDivElement, text: string) {
    const names = new Set((skillsRef.current ?? []).map(skill => skill.name));
    if (names.size === 0) {
      editor.appendChild(document.createTextNode(text));
      return;
    }
    const token = /\/(\w[\w-]*)/g;
    let last = 0;
    for (let match = token.exec(text); match !== null; match = token.exec(text)) {
      const name = match[1]!;
      if (!names.has(name))
        continue;
      if (match.index > last)
        editor.appendChild(document.createTextNode(text.slice(last, match.index)));
      editor.appendChild(buildSkillPill(name));
      last = match.index + match[0].length;
    }
    if (last < text.length)
      editor.appendChild(document.createTextNode(text.slice(last)));
  }

  // Drop a pill (followed by an editable space) at `range`, then place the caret
  // after the space so it rests outside the atomic pill.
  function placePill(range: Range, pill: HTMLSpanElement) {
    const gap = document.createTextNode(" ");
    range.insertNode(gap);
    range.insertNode(pill);

    const after = document.createRange();
    after.setStartAfter(gap);
    after.collapse(true);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(after);

    closeMenu();
    editorRef.current?.focus();
    syncEmpty();
    onChange?.();
  }

  function insertFile(file: WorkspaceFileResult) {
    const editor = editorRef.current;
    const context = mentionContext(editor);
    if (!editor || !context)
      return;

    // Replace the typed `@query` with the pill.
    const range = document.createRange();
    range.setStart(context.textNode, context.atOffset);
    range.setEnd(context.textNode, context.caretOffset);
    range.deleteContents();
    placePill(range, buildPill(file));
  }

  // Replace the typed `/query` with an atomic, highlighted `/name` pill (same
  // treatment as a file pill; serialize() turns it back into the raw token).
  function insertSkill(skill: SkillMentionOption) {
    const editor = editorRef.current;
    const context = slashContext(editor);
    if (!editor || !context)
      return;

    const range = document.createRange();
    range.setStart(context.textNode, context.slashOffset);
    range.setEnd(context.textNode, context.caretOffset);
    range.deleteContents();
    placePill(range, buildSkillPill(skill.name));
  }

  // Replace the typed `#query` with an atomic pill carrying the session id.
  function insertSession(session: SessionMentionOption) {
    const editor = editorRef.current;
    const context = hashContext(editor);
    if (!editor || !context)
      return;

    const range = document.createRange();
    range.setStart(context.textNode, context.hashOffset);
    range.setEnd(context.textNode, context.caretOffset);
    range.deleteContents();
    placePill(range, buildSessionPill(session));
  }

  /** Remove the typed `/query` and immediately run a context action. */
  function runContextTool(tool: ContextToolOption) {
    const editor = editorRef.current;
    const context = slashContext(editor);
    if (!editor || !context)
      return;
    const range = document.createRange();
    range.setStart(context.textNode, context.slashOffset);
    range.setEnd(context.textNode, context.caretOffset);
    range.deleteContents();
    range.collapse(true);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    closeMenu();
    editor.focus();
    syncEmpty();
    onChange?.();
    onContextToolSelect?.(tool.id);
  }

  function selectSlashItem(item: SlashMenuItem) {
    if (item.kind === "context-tool")
      runContextTool(item.tool);
    else
      insertSkill(item.skill);
  }

  function insertMention(file: { path: string; name: string }) {
    const editor = editorRef.current;
    if (!editor)
      return;
    editor.focus();

    const selection = window.getSelection();
    const caret = selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
    let range: Range;
    if (caret && editor.contains(caret.commonAncestorContainer)) {
      // Caret is inside the editor — insert there.
      range = caret;
      range.deleteContents();
    }
    else {
      // No caret in the editor — append at the end, with a leading space so the
      // pill doesn't butt against existing text.
      range = document.createRange();
      range.selectNodeContents(editor);
      range.collapse(false);
      if (!isEditorEmpty(editor)) {
        const lead = document.createTextNode(" ");
        range.insertNode(lead);
        range.setStartAfter(lead);
        range.collapse(true);
      }
    }
    placePill(range, buildPill(file));
  }

  // Manual edits bypass native caret reveal, while native typing can use a
  // different scroll inset. Keep both on the same line-box geometry. Scroll
  // only this editor (not its ancestors), just far enough to expose the line.
  function revealCaret(range: Range) {
    const editor = editorRef.current;
    if (!editor || editor.clientHeight === 0 || !range.collapsed || !editor.contains(range.startContainer))
      return;
    const probe = range.cloneRange();
    // An element-boundary caret can have no rectangle. The first
    // rect of the next node locates the same line without inserting a marker or
    // changing the live selection (important for contentEditable/IME).
    const next = probe.startContainer.childNodes[probe.startOffset];
    if (next)
      probe.setEndAfter(next);
    const caret = probe.getClientRects()[0];
    if (!caret?.height)
      return;
    // Range rectangles cover glyphs, not the full line box. Keep the line and
    // editor padding visible for both manual edits and native typing. WebKit's
    // native reveal can alternate between the glyph edge and the scroll limit
    // on soft wraps; using one inset avoids that visible vertical jitter.
    const style = getComputedStyle(editor);
    const leading = Math.max(0, ((Number.parseFloat(style.lineHeight) || caret.height) - caret.height) / 2);
    const edge = editor.getBoundingClientRect().top + editor.clientTop;
    const top = edge + (Number.parseFloat(style.paddingTop) || 0);
    const bottom = edge + editor.clientHeight - (Number.parseFloat(style.paddingBottom) || 0);
    if (caret.top - leading < top)
      editor.scrollTop -= Math.ceil(top - (caret.top - leading));
    else if (caret.bottom + leading > bottom)
      editor.scrollTop += Math.ceil(caret.bottom + leading - bottom);
  }

  function insertNewline() {
    const selection = window.getSelection();
    if (!selection || selection.rangeCount === 0)
      return;
    const range = selection.getRangeAt(0);
    range.deleteContents();
    const newline = document.createTextNode("\n");
    range.insertNode(newline);
    const next = newline.nextSibling;
    if (!next || (next.nodeType === Node.TEXT_NODE && !next.textContent)) {
      // A bare trailing "\n" doesn't grow the box — the empty last line
      // collapses. insertNode can also split off an empty trailing text node.
      // Park a zero-width space after the newline so the new line renders;
      // serialize() strips ZWSPs on submit.
      const pad = document.createTextNode("\u200B");
      newline.parentNode?.insertBefore(pad, next);
      range.setStartBefore(pad);
    }
    else {
      range.setStartAfter(newline);
    }
    range.collapse(true);
    selection.removeAllRanges();
    selection.addRange(range);
    revealCaret(range);
    syncEmpty();
    onChange?.();
  }

  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (ime.shouldIgnoreKeyDown(event.nativeEvent))
      return;

    if (open && results.length > 0) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelected(index => (index + 1) % results.length);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelected(index => (index - 1 + results.length) % results.length);
        return;
      }
      if (event.key === "Enter" || event.key === "Tab") {
        event.preventDefault();
        const file = results[selected];
        if (file)
          insertFile(file);
        return;
      }
    }
    if (slashMenuOpen && slashItems.length > 0) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedSlashItem(index => (index + 1) % slashItems.length);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedSlashItem(index => (index - 1 + slashItems.length) % slashItems.length);
        return;
      }
      if (event.key === "Enter" || event.key === "Tab") {
        event.preventDefault();
        const item = slashItems[selectedSlashItem];
        if (item)
          selectSlashItem(item);
        return;
      }
    }
    if (sessionMenuOpen && sessionItems.length > 0) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedSession(index => (index + 1) % sessionItems.length);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedSession(index => (index - 1 + sessionItems.length) % sessionItems.length);
        return;
      }
      if (event.key === "Enter" || event.key === "Tab") {
        event.preventDefault();
        const item = sessionItems[selectedSession];
        if (item)
          insertSession(item);
        return;
      }
    }
    if (event.key === "Escape" && (open || slashMenuOpen || sessionMenuOpen)) {
      event.preventDefault();
      closeMenu();
      return;
    }

    // `↑`/`↓` walk the conversation's sent messages — the Codex/OpenCode
    // `history_previous` behaviour. `↑` on an **empty** box is not a caret move
    // (there is nowhere to go), which is why it can be taken at all; once a
    // message is in the box the arrows keep walking, because the reader is
    // still in the same gesture. Typing ends the gesture (`onInput` clears the
    // flag), so the caret keys are the editor's again — and `Shift`/`⌘`/`⌥`/`⌃`
    // with an arrow is a selection or a word move, never a recall.
    if (
      history
      && (event.key === "ArrowUp" || event.key === "ArrowDown")
      && !event.shiftKey && !event.metaKey && !event.altKey && !event.ctrlKey
      && (recallingRef.current || isEditorEmpty(editorRef.current))
    ) {
      const text = event.key === "ArrowUp" ? history.previous() : history.next();
      if (text !== null) {
        event.preventDefault();
        restoreContent(text);
        recallingRef.current = text.length > 0;
        // The recalled text is a draft like any other, so it must be persisted
        // as one (`restore` itself does not report a change).
        onChange?.();
        return;
      }
    }

    if (event.key !== "Enter")
      return;
    event.preventDefault();
    if (event.shiftKey || event.ctrlKey) {
      insertNewline(); // Shift+Enter / Ctrl+Enter → literal newline (whitespace-pre-wrap renders it)
      return;
    }
    onSubmit();
  }

  function handlePaste(event: ReactClipboardEvent<HTMLDivElement>) {
    // Some apps (notably PowerPoint on macOS) publish both a rendered image and
    // plain text for copied text boxes. Prefer the editable representation when
    // both are present; a clipboard that contains only images still attaches.
    const text = event.clipboardData.getData("text/plain");
    const localPaths = localPathsFromUriList(event.clipboardData.getData("text/uri-list"));
    const files = Array.from(event.clipboardData.items)
      .filter(item => item.kind === "file")
      .map(item => item.getAsFile())
      .filter((file): file is File => file !== null);
    // A file URI is an authoritative local reference, so preserve it rather
    // than copying its bytes. The parent probes access before attaching it.
    if (localPaths.length > 0) {
      event.preventDefault();
      onPasteAttachmentPaths?.(localPaths);
      return;
    }
    if (text.length === 0 && files.length > 0) {
      event.preventDefault();
      onPasteFiles?.(files);
      return;
    }

    // Nothing to insert: the WebView reported no text and no files. A clipboard
    // image is exactly this case under WebKitGTK (Linux), which dispatches the
    // paste event with an empty `DataTransfer`; the parent reads the native
    // pasteboard instead. A genuinely empty clipboard just attaches nothing.
    if (text.length === 0) {
      event.preventDefault();
      onPasteEmpty?.();
      return;
    }

    // Otherwise force plain text so pasted rich HTML can't smuggle markup or
    // block nodes into the editor.
    event.preventDefault();
    const selection = window.getSelection();
    if (!selection || selection.rangeCount === 0)
      return;
    const range = selection.getRangeAt(0);
    range.deleteContents();
    // As with a manual newline, a trailing pasted newline needs an editable
    // last line. Without a pad WebKit can measure the preceding line instead
    // (Chromium can return no rect), delaying the scroll until typing resumes.
    const node = document.createTextNode(text.endsWith("\n") ? `${text}\u200B` : text);
    // Insert through the browser's native editing command so the paste lands in
    // the document undo stack and Ctrl+Z undoes it — a raw insertNode on a
    // contentEditable is treated as script mutation and skipped by undo. The
    // browser places the caret itself; re-read it below for the reveal.
    // execCommand is absent in some environments (jsdom 30 / non-standards);
    // fall back to the manual insert there.
    const native = typeof document.execCommand === "function"
      && document.execCommand("insertText", false, node.textContent ?? "");
    if (!native) {
      range.insertNode(node);
      range.setStart(node, text.length);
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    }
    const live = window.getSelection();
    const caret = native ? (live && live.rangeCount > 0 ? live.getRangeAt(0) : null) : null;
    revealCaret(caret ?? range);
    updateTrigger();
    syncEmpty();
    onChange?.();
  }

  return (
    <div className="relative" ref={wrapperRef}>
      {idleCaret
        ? (
            <div
              aria-hidden="true"
              className="composer-idle-caret"
              style={{ left: idleCaret.left, top: idleCaret.top, height: idleCaret.height }}
            />
          )
        : null}
      {choiceEditor
        ? (
            <ChoicePopover
              anchor={choiceEditor.anchor}
              mode={choiceEditor.answer.mode}
              onClose={() => setChoiceEditor(null)}
              onPick={pickChoice}
              options={choiceEditor.answer.options}
              selectedIds={choiceEditor.answer.selectedIds}
              title={choiceEditor.answer.title}
              width={choiceEditor.width}
            />
          )
        : null}
      {open && query !== null
        ? (
            <FileMenu
              results={results}
              selectedIndex={selected}
              emptyLabel={t("composer.noFiles")}
              onSelect={insertFile}
            />
          )
        : null}
      {slashMenuOpen
        ? (
            <SlashMenu
              groups={slashGroups}
              selectedIndex={selectedSlashItem}
              emptyLabel={t("composer.noSlashMatches")}
              skillsLabel={t("composer.skillsSection")}
              onSelect={selectSlashItem}
            />
          )
        : null}
      {sessionMenuOpen
        ? (
            <SessionMenu
              items={sessionItems}
              selectedIndex={selectedSession}
              emptyLabel={t("composer.noSessionMatches")}
              workspaceLabel={t("composer.workspaceSection")}
              onSelect={insertSession}
            />
          )
        : null}
      {/* The empty-state hint, sized to the whole editor box on purpose:
          `inset-0` plus the editor's own padding, so the text still sits where
          a typed first line would, but mounting it — which always follows a
          clear — dirties every pixel of the box, and the repaint that follows
          wipes anything the clear itself left painted. WKWebView on macOS 26
          drops the editor's own invalidation for removed text: after a send the
          DOM was empty and this hint was up, yet the last line stayed on screen
          (same family as MessageBlock's will-change note). Two things keep that
          repair working — do not shrink this back to the text's own width
          (`left-2 top-1`), and do not give the editor a compositor layer of its
          own (`will-change`/`translateZ`): the hint can only erase the
          editor's stale pixels while both paint into the same layer. */}
      {empty
        ? (
            <div className="pointer-events-none absolute inset-0 select-none px-2 py-1 text-sm leading-5 text-ink-muted">
              {placeholder}
            </div>
          )
        : null}
      <div
        ref={editorRef}
        role="textbox"
        aria-multiline="true"
        aria-label={placeholder}
        autoCapitalize="none"
        autoCorrect="off"
        contentEditable={!disabled}
        spellCheck={false}
        // The editor renders empty, so it starts marked empty: an unmodified
        // arrow key belongs to the surrounding view until something is typed
        // (see `lib/editableTarget`). The mirror of `empty` keeps this honest,
        // and React patches the attribute on the same render that updates it.
        {...(empty ? { [EMPTY_EDITOR_ATTR]: "" } : {})}
        // Disable Apple Intelligence inline predictive text (macOS 14.4+/WKWebView).
        // The predictive overlay inserts and removes tentative text as you type,
        // which re-triggers input events with unstable caret geometry; revealCaret
        // then corrects scrollTop twice per word and the content visibly jumps.
        // Not yet in @types/react's HTMLAttributes, so spread as a raw attribute.
        {...{ writingsuggestions: "false" }}
        suppressContentEditableWarning
        // WebKit mismeasures the caret for mixed CJK/Latin text before our
        // trailing ZWSP with the app's optimizeLegibility shaping (e.g. type
        // 在desktop after Shift+Enter). Keep editing on its caret-safe path;
        // changing kerning/ligatures alone or using auto does not fix it.
        style={{ textRendering: "optimizeSpeed" }}
        className={cn(
          "max-h-[40vh] min-h-14 w-full overflow-y-auto whitespace-pre-wrap wrap-break-word px-2 py-1 text-sm leading-5 text-ink outline-none",
          className,
        )}
        onInput={() => {
          syncEmpty();
          recallingRef.current = false;
          if (!isComposingRef.current) {
            updateTrigger();
            const selection = window.getSelection();
            if (selection && selection.rangeCount > 0)
              revealCaret(selection.getRangeAt(0));
          }
          onChange?.();
        }}
        onKeyDown={handleKeyDown}
        onKeyUp={ime.onKeyUp}
        onBlur={ime.onBlur}
        onPaste={handlePaste}
        onCompositionStart={ime.onCompositionStart}
        onCompositionEnd={() => {
          ime.onCompositionEnd();
          wakeCaretRef.current?.();
          // After the composed text lands, re-check for an active `@`/`/` trigger.
          requestAnimationFrame(() => {
            if (!isComposingRef.current) {
              updateTrigger();
              syncEmpty();
              const selection = window.getSelection();
              if (selection && selection.rangeCount > 0)
                revealCaret(selection.getRangeAt(0));
              onChange?.();
            }
          });
        }}
      />
    </div>
  );
}
