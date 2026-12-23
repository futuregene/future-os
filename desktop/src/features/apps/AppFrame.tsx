import type { MessageAttachment } from "@future-os/thread-projection";
import type { ClipboardEvent, PointerEvent as ReactPointerEvent, Ref } from "react";
import type { AppSummary } from "./appsClient";
import { convertFileSrc } from "@tauri-apps/api/core";
import { CircleHelp, ExternalLink, Loader2, Maximize2, Pencil, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { deleteTempAttachment, openExternalUrl, readNativeClipboardImage, savePastedImage } from "../../integrations/storage/files";
import { cn } from "../../lib/cn";
import { useResolvedTheme, useThemePalette } from "../../lib/theme";
import { imageExtensionFromMime, MAX_IMAGES_PER_TURN, READ_SOURCE_MAX_BYTES } from "../agent/attachments";
import { useCommand } from "../keyboard/commands";
import { AppHistoryButton, AppHistoryDialog, AppUndoButton } from "./AppHistoryDialog";
import { appHistory, openApp } from "./appsClient";
import { AppsGuide } from "./AppsGuide";
import { APP_MODIFY_GUIDE_KEY, hasSeenGuide, markGuideSeen } from "./appsGuideState";

const STATE_FLUSH_TIMEOUT_MS = 1_000;

/** Lets the app list release a hidden page only after its state is safe. */
export interface AppFrameHandle {
  flushState: () => Promise<boolean>;
}

interface AppFrameProps {
  app: AppSummary;
  /** Lets the app list flush page state before it releases a hidden iframe. */
  ref?: Ref<AppFrameHandle>;
  /** Whether this frame is the one on screen (kept-alive frames stay mounted hidden). */
  active: boolean;
  /** Full screen is one state for the whole app page, so the view owns it. */
  fullscreen: boolean;
  onFullscreenChange: (fullscreen: boolean) => void;
  onBack: () => void;
  /** Send the collected change requests to the agent as one message. */
  onSendModify: (appId: string, prompt: string, attachments?: MessageAttachment[]) => void | Promise<void>;
}

interface AppAnnotation {
  /** Empty for a general request that is not anchored to one element. */
  selector: string;
  text: string;
  comment: string;
}

/**
 * One app, filling the main column — or the whole window, in fullscreen.
 *
 * The iframe is a separate origin (`http://127.0.0.1:<port>`), so the app's
 * script cannot reach Tauri's IPC or this app's storage — that is the whole
 * point of hosting it outside. `sandbox` keeps it from navigating the app's own
 * window; `allow-same-origin` is required because the app's own pages and its
 * API share the port and the runtime reads its session from `sessionStorage`.
 *
 * The URL carries the session token in its fragment, which the injected runtime
 * moves into `sessionStorage` and strips from the address bar. It is minted per
 * open, so a reload reuses it (`sessionStorage` survives) and reopening the
 * app from the list mints a new one.
 *
 * Fullscreen covers both senses at once, because either one alone feels
 * broken: the page takes the window (the rail, the app's chrome and this
 * frame's own toolbar step aside) and the window goes native-fullscreen, so
 * the OS title bar goes too. The document is never remounted — only the
 * wrapper's class changes — so a app keeps its scroll position and its
 * running work. `Esc` leaves, which is the key a reader reaches for (also when
 * the app's own frame has focus: its injected runtime forwards the key up);
 * leaving the app leaves fullscreen with it.
 *
 * Modification is done in place: the injected app runtime puts an element
 * picker inside the iframe on request. Clicking an element opens a comment box
 * right beside it inside the frame (a shadow root, so the app's own CSS
 * cannot touch it); adding a comment posts the selector, text and comment up
 * here, where they collect in the list below. The box at the bottom holds
 * general requests and accepts pasted images.
 */
/**
 * Semantic tokens the element-comment overlay paints with. Its shadow root
 * lives inside the app iframe (another origin), so it cannot read the app's
 * CSS variables; the app samples them from its own root and ships the values
 * with the annotate message, keeping the overlay on the app's theme and
 * palette (light/dark plus whichever `data-palette` is active).
 */
const OVERLAY_TOKEN_VARS: Record<string, string> = {
  surface: "--color-surface",
  surfaceSubtle: "--color-surface-subtle",
  ink: "--color-ink",
  inkMuted: "--color-ink-muted",
  line: "--color-line",
  accent: "--color-accent",
  accentFill: "--color-accent-fill",
  accentFillHover: "--color-accent-fill-hover",
  accentFillDisabled: "--color-accent-fill-disabled",
  focus: "--color-focus",
  warning: "--color-warning",
  shadowDialog: "--shadow-dialog",
};

function readOverlayPalette(): Record<string, string> {
  const result: Record<string, string> = {};
  if (typeof document === "undefined" || typeof getComputedStyle !== "function")
    return result;
  const style = getComputedStyle(document.documentElement);
  for (const [key, cssVar] of Object.entries(OVERLAY_TOKEN_VARS)) {
    const value = style.getPropertyValue(cssVar).trim();
    if (value)
      result[key] = value;
  }
  const font = style.fontFamily.trim();
  if (font)
    result.font = font;
  return result;
}

/** The session token inside a freshly minted `apps_open` URL's fragment. */
function sessionTokenFromUrl(url: string): string {
  try {
    const hash = new URL(url).hash.replace(/^#/, "");
    return new URLSearchParams(hash).get("__token") ?? "";
  }
  catch {
    return "";
  }
}

export function AppFrame(
  { app, active, fullscreen, onFullscreenChange, onBack, onSendModify, ref }: AppFrameProps,
) {
  const { t } = useTranslation("apps");
  const theme = useResolvedTheme();
  const palette = useThemePalette();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [modifyOpen, setModifyOpen] = useState(false);
  /** Where the reader has dragged the modify box, relative to its docked spot. */
  const [modifyOffset, setModifyOffset] = useState({ x: 0, y: 0 });
  const [annotations, setAnnotations] = useState<AppAnnotation[]>([]);
  const [draft, setDraft] = useState("");
  const [attachments, setAttachments] = useState<MessageAttachment[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const rootRef = useRef<HTMLElement | null>(null);
  const [appGuideOpen, setAppGuideOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyUndo, setHistoryUndo] = useState(false);
  const [updateReady, setUpdateReady] = useState(false);
  const [watchingModify, setWatchingModify] = useState(false);
  const modifyBaselineRef = useRef<string | null>(null);
  /** Commit the current document was opened from, for re-entry checks. */
  const loadedCommitRef = useRef<string | null>(null);
  /** Another section hid this kept-alive frame since it was last checked. */
  const wasInactiveRef = useRef(false);
  const modifyOpenRef = useRef(false);
  const guideOpenedModifyRef = useRef(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const attachmentsRef = useRef<MessageAttachment[]>([]);
  attachmentsRef.current = attachments;
  // The URL is minted once per open/reload; a theme switch must not remint it
  // (that would reload the frame and lose its page state) — the new theme is
  // posted to the live document instead. The ref keeps the open call reading
  // the current theme without making it a dependency.
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const renewingRef = useRef(false);
  const lastRenewRef = useRef(0);
  const flushSeqRef = useRef(0);
  const pendingFlushRef = useRef(new Map<number, { resolve: (ok: boolean) => void; timer: number }>());
  // A app whose manifest still says `draft: true` is being built right now:
  // the scaffold `future app new` writes is not what the reader should see.
  // Once the agent clears the flag, the list snapshot flips `app.draft` and
  // this effect opens the real app without the reader doing anything.
  const building = app.draft === true;

  useEffect(() => {
    modifyOpenRef.current = modifyOpen;
  }, [modifyOpen]);

  // A fresh app starts without any pending update review.
  useEffect(() => {
    modifyBaselineRef.current = null;
    setWatchingModify(false);
    setUpdateReady(false);
  }, [app.id]);

  // After a modify request, keep the current page visible until the user has
  // seen the new commit. Compare against the commit that existed when the
  // request was sent, so unrelated later edits still count as an update.
  // A kept-alive frame stays mounted while another section covers it; when
  // the reader comes back, reload an app that gained a commit in the meantime
  // instead of leaving the old document on screen until a manual refresh.
  useEffect(() => {
    if (!active) {
      wasInactiveRef.current = true;
      return;
    }
    if (building)
      return;
    if (updateReady) {
      if (!wasInactiveRef.current)
        return;
      wasInactiveRef.current = false;
      modifyBaselineRef.current = null;
      setWatchingModify(false);
      setUpdateReady(false);
      setNonce(value => value + 1);
      return;
    }
    const returning = wasInactiveRef.current;
    if (!watchingModify && !returning)
      return;
    wasInactiveRef.current = false;
    let cancelled = false;
    let firstCheck = returning;
    const check = async () => {
      const commits = await appHistory(app.id, 2).catch(() => null);
      if (cancelled || !Array.isArray(commits) || commits.length === 0)
        return;
      const latest = commits[0]?.sha;
      if (!latest)
        return;
      const baseline = watchingModify ? modifyBaselineRef.current : loadedCommitRef.current;
      if (!baseline) {
        if (watchingModify)
          modifyBaselineRef.current = latest;
        else
          loadedCommitRef.current = latest;
        firstCheck = false;
        return;
      }
      if (latest === baseline) {
        firstCheck = false;
        return;
      }
      if (firstCheck) {
        // The update landed while the reader was away: show the latest version
        // straight away rather than prompting over a stale page.
        modifyBaselineRef.current = null;
        setWatchingModify(false);
        setUpdateReady(false);
        setNonce(value => value + 1);
      }
      else {
        setUpdateReady(true);
        setWatchingModify(false);
      }
    };
    void check();
    if (!watchingModify)
      return () => { cancelled = true; };
    const timer = window.setInterval(() => void check(), 3000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [active, app.id, building, updateReady, watchingModify]);

  // The modify box docks back to the bottom whenever it closes or the app
  // behind it changes.
  useEffect(() => {
    if (!modifyOpen)
      setModifyOffset({ x: 0, y: 0 });
  }, [modifyOpen, app.id]);

  /**
   * The modify box floats over the app, hiding whatever sits beneath it, so
   * its body can be dragged anywhere over the frame (inputs and buttons keep
   * their own pointer behaviour). Pointer capture keeps the move stream even
   * when the pointer is over the app's iframe.
   */
  function startModifyDrag(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0)
      return;
    const target = event.target as HTMLElement;
    if (target.closest("input,textarea,button,a,select,[contenteditable='true']"))
      return;
    event.preventDefault();
    const host = event.currentTarget;
    const startX = event.clientX;
    const startY = event.clientY;
    const origin = modifyOffset;
    const pointerId = event.pointerId;
    try {
      host.setPointerCapture(pointerId);
    }
    catch {
      // Capture is a convenience; window listeners still carry the drag.
    }
    const onMove = (moveEvent: PointerEvent) => {
      setModifyOffset({
        x: origin.x + moveEvent.clientX - startX,
        y: origin.y + moveEvent.clientY - startY,
      });
    };
    const stop = () => {
      host.removeEventListener("pointermove", onMove);
      host.removeEventListener("pointerup", stop);
      host.removeEventListener("pointercancel", stop);
      if (host.hasPointerCapture?.(pointerId))
        host.releasePointerCapture(pointerId);
    };
    host.addEventListener("pointermove", onMove);
    host.addEventListener("pointerup", stop);
    host.addEventListener("pointercancel", stop);
  }

  // First time this app is opened: introduce the modify flow (modify button →
  // pick an element → paste a screenshot → send), then stay out of the way.
  useEffect(() => {
    if (!active) {
      setAppGuideOpen(false);
      return;
    }
    if (building || error)
      return;
    if (hasSeenGuide(APP_MODIFY_GUIDE_KEY))
      return;
    setAppGuideOpen(true);
  }, [active, building, error, app.id]);

  useEffect(() => {
    let alive = true;
    if (building) {
      setUrl(null);
      setError(null);
      setLoaded(false);
      return () => {
        alive = false;
      };
    }
    setUrl(null);
    setError(null);
    setLoaded(false);
    loadedCommitRef.current = null;
    void appHistory(app.id, 1)
      .then((commits) => {
        if (alive && Array.isArray(commits) && commits[0]?.sha)
          loadedCommitRef.current = commits[0].sha;
      })
      .catch(() => {});
    openApp(app.id, themeRef.current)
      .then((next) => {
        if (alive)
          setUrl(next);
      })
      .catch((caught) => {
        if (alive)
          setError(caught instanceof Error ? caught.message : String(caught));
      });
    return () => {
      alive = false;
    };
  }, [app.id, app.draft, building, nonce]);

  const postToFrame = useCallback((message: unknown) => {
    const frame = iframeRef.current;
    if (!frame?.contentWindow || !url)
      return;
    let targetOrigin = "*";
    try {
      targetOrigin = new URL(url).origin;
    }
    catch {
      // keep the wildcard for an unparseable URL
    }
    frame.contentWindow.postMessage(message, targetOrigin);
  }, [url]);

  const isAppMessage = useCallback((event: MessageEvent) => {
    const frame = iframeRef.current;
    if (!frame || event.source !== frame.contentWindow)
      return false;
    if (url) {
      try {
        if (new URL(url).origin !== event.origin)
          return false;
      }
      catch {
        return false;
      }
    }
    return true;
  }, [url]);

  /** Ask the page to persist its state; an unanswered request is not safe to discard. */
  const flushState = useCallback(() => {
    if (!loaded || !url || building || !iframeRef.current?.contentWindow)
      return Promise.resolve(false);
    const requestId = ++flushSeqRef.current;
    return new Promise<boolean>((resolve) => {
      const timer = window.setTimeout(() => {
        pendingFlushRef.current.delete(requestId);
        resolve(false);
      }, STATE_FLUSH_TIMEOUT_MS);
      pendingFlushRef.current.set(requestId, { resolve, timer });
      postToFrame({ type: "future-app:flush-state", requestId });
    });
  }, [building, loaded, postToFrame, url]);

  useImperativeHandle(ref, () => ({ flushState }), [flushState]);

  // Settle pending flushes when this frame reloads or goes away. A missing
  // acknowledgement leaves the app warm rather than guessing it is safe.
  useEffect(() => () => {
    for (const pending of pendingFlushRef.current.values()) {
      window.clearTimeout(pending.timer);
      pending.resolve(false);
    }
    pendingFlushRef.current.clear();
  }, [url, nonce]);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (!isAppMessage(event))
        return;
      const data = event.data as { type?: unknown; requestId?: unknown; registered?: unknown; ok?: unknown } | null;
      if (data?.type !== "future-app:state" || typeof data.requestId !== "number")
        return;
      const pending = pendingFlushRef.current.get(data.requestId);
      if (!pending)
        return;
      pendingFlushRef.current.delete(data.requestId);
      window.clearTimeout(pending.timer);
      pending.resolve(data.registered === true && data.ok === true);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [isAppMessage]);

  // Keys pressed while the app's frame has focus never reach this window
  // (separate origin). Its injected runtime forwards them, and the ones the
  // page does not use itself are re-dispatched here as real keydowns so the
  // shortcut dispatcher — full screen, previous/next app, back — answers them
  // exactly as if the press had happened in the app. Only the app's own frame
  // may ask for this.
  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (!isAppMessage(event))
        return;
      const data = event.data as {
        type?: unknown;
        key?: unknown;
        code?: unknown;
        altKey?: unknown;
        ctrlKey?: unknown;
        metaKey?: unknown;
        shiftKey?: unknown;
        repeat?: unknown;
      } | null;
      if (data?.type !== "future-app:key" || typeof data.key !== "string")
        return;
      window.dispatchEvent(new KeyboardEvent("keydown", {
        key: data.key,
        code: typeof data.code === "string" ? data.code : "",
        altKey: data.altKey === true,
        ctrlKey: data.ctrlKey === true,
        metaKey: data.metaKey === true,
        shiftKey: data.shiftKey === true,
        repeat: data.repeat === true,
        bubbles: true,
        cancelable: true,
      }));
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [isAppMessage]);

  // Element comments arrive from the app's injected runtime. Only the
  // app's own frame and origin are accepted, so another window cannot forge
  // one.
  useEffect(() => {
    if (!modifyOpen)
      return;
    const onMessage = (event: MessageEvent) => {
      if (!isAppMessage(event))
        return;
      const data = event.data as { type?: unknown; selector?: unknown; text?: unknown; comment?: unknown } | null;
      if (data?.type !== "future-app:comment" || typeof data.selector !== "string" || typeof data.comment !== "string")
        return;
      const comment = data.comment.trim();
      if (!comment)
        return;
      setAnnotations(list => [
        ...list,
        { selector: data.selector as string, text: typeof data.text === "string" ? data.text : "", comment },
      ]);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [modifyOpen, isAppMessage]);

  // Tell the iframe when it is in annotation mode, and tell it again after a
  // reload: the runtime script is re-created with the document. The labels are
  // sent with it because the element comment box lives inside the frame.
  useEffect(() => {
    if (!modifyOpen || !loaded)
      return;
    postToFrame({
      type: "future-app:annotate",
      enabled: true,
      // Sampled here, at send time, so a palette or theme switch is picked up.
      // `palette` sits in the deps below only to re-run this effect on a switch.
      palette: readOverlayPalette(),
      labels: {
        placeholder: t("annotatePlaceholderSelected"),
        add: t("annotateAdd"),
        cancel: t("annotateCancel"),
      },
    });
    return () => {
      postToFrame({ type: "future-app:annotate", enabled: false });
    };
  }, [modifyOpen, loaded, url, nonce, palette, postToFrame, t]);

  // The live document follows the app's theme without a reload: its runtime
  // flips `data-theme` and dispatches `futureapp:themechange`, so switching
  // light/dark no longer remints the URL and drops the page's state.
  useEffect(() => {
    if (!loaded || !url)
      return;
    postToFrame({ type: "future-app:theme", theme });
  }, [theme, loaded, url, postToFrame]);

  // A kept-alive frame stays mounted while hidden, so the app cannot read
  // from `document.hidden` that it is off screen. Tell it explicitly; the
  // runtime exposes `futureApp.active` and fires `futureapp:visibilitychange`
  // so a well-behaved app pauses its polling until it is shown again.
  useEffect(() => {
    if (!loaded || !url)
      return;
    postToFrame({ type: "future-app:visibility", active });
  }, [active, loaded, url, postToFrame]);

  // A kept-alive app can outlive its 12 h session. Its runtime posts
  // `future-app:unauthorized` on a 401; mint a fresh session and hand the
  // new token to the same document, so the page recovers without a reload.
  useEffect(() => {
    if (building)
      return;
    const onMessage = (event: MessageEvent) => {
      if (!isAppMessage(event))
        return;
      const data = event.data as { type?: unknown } | null;
      if (data?.type !== "future-app:unauthorized")
        return;
      const now = Date.now();
      if (renewingRef.current || now - lastRenewRef.current < 5000)
        return;
      renewingRef.current = true;
      lastRenewRef.current = now;
      openApp(app.id, themeRef.current)
        .then((next) => {
          const token = sessionTokenFromUrl(next);
          if (token)
            postToFrame({ type: "future-app:token", token });
        })
        .catch(() => {})
        .finally(() => {
          renewingRef.current = false;
        });
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [isAppMessage, postToFrame, app.id, building]);

  const leaveFullscreen = useCallback(() => {
    onFullscreenChange(false);
  }, [onFullscreenChange]);

  const toggleFullscreen = useCallback(() => {
    onFullscreenChange(!fullscreen);
  }, [fullscreen, onFullscreenChange]);

  useEffect(() => {
    if (!fullscreen)
      return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" && event.key !== "Esc")
        return;
      event.preventDefault();
      leaveFullscreen();
    };
    window.addEventListener("keydown", onKeyDown, true);
    // The app is a separate origin: while its frame has focus, Escape never
    // reaches this window. Its injected runtime forwards the key as a message,
    // and only the app's own frame may ask for this.
    const onMessage = (event: MessageEvent) => {
      if (!isAppMessage(event))
        return;
      const data = event.data as { type?: string } | null;
      if (data?.type === "future-app:escape")
        leaveFullscreen();
    };
    window.addEventListener("message", onMessage);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("message", onMessage);
    };
  }, [fullscreen, leaveFullscreen, isAppMessage]);

  // Switching apps (previous/next) keeps this frame mounted so fullscreen
  // survives the switch; the modify box belongs to the app that was open.
  useEffect(() => {
    setModifyOpen(false);
    setHistoryOpen(false);
    setHistoryUndo(false);
    setAnnotations([]);
    setDraft("");
    setAttachError(null);
    setAttachments((current) => {
      removeTempAttachments(current);
      return [];
    });
  }, [app.id]);

  function removeTempAttachments(list: MessageAttachment[]) {
    for (const attachment of list) {
      if (attachment.temporary)
        void deleteTempAttachment(attachment.path).catch(() => {});
    }
  }

  const closeModify = useCallback(() => {
    setModifyOpen(false);
    setAnnotations([]);
    setDraft("");
    setAttachError(null);
    setAttachments((current) => {
      removeTempAttachments(current);
      return [];
    });
  }, []);

  const appGuideSteps = useMemo(() => [
    {
      target: "[data-testid='app-modify-button']",
      title: t("guide.app.modify.title"),
      body: t("guide.app.modify.body"),
    },
    {
      target: "[data-testid='app-frame-area']",
      title: t("guide.app.element.title"),
      body: t("guide.app.element.body"),
    },
    {
      target: "[data-testid='app-modify-app']",
      title: t("guide.app.paste.title"),
      body: t("guide.app.paste.body"),
    },
    {
      target: "[data-testid='app-modify-send']",
      title: t("guide.app.send.title"),
      body: t("guide.app.send.body"),
    },
  ], [t]);

  const handleAppGuideStep = useCallback((index: number) => {
    if (index >= 1 && !modifyOpenRef.current) {
      guideOpenedModifyRef.current = true;
      setModifyOpen(true);
    }
    if (index >= 2)
      window.requestAnimationFrame(() => textareaRef.current?.focus());
  }, []);

  const finishAppGuide = useCallback((completed: boolean) => {
    markGuideSeen(APP_MODIFY_GUIDE_KEY);
    setAppGuideOpen(false);
    // Skipping the tour restores the app as it was before the guide opened
    // the modify box; finishing leaves the box open so the reader can try it.
    if (!completed && guideOpenedModifyRef.current) {
      closeModify();
    }
    guideOpenedModifyRef.current = false;
  }, [closeModify]);

  // The app page's own keys, in the `appView` scope: `f` toggles full
  // screen and `Esc` steps back one layer at a time — full screen, then the
  // modify box, then the list.
  // Only the frame on screen answers the shared shortcut keys: frames kept
  // alive behind it are hidden, not gone.
  useCommand("apps.fullscreen", toggleFullscreen, active);
  useCommand("apps.back", () => {
    if (fullscreen) {
      leaveFullscreen();
      return;
    }
    if (modifyOpen) {
      closeModify();
      return;
    }
    onBack();
  }, active);

  // Leaving the app closes its modify composer (the app's page state stays
  // exactly as it was in the kept-alive iframe).
  useEffect(() => {
    if (!active) {
      closeModify();
      setHistoryOpen(false);
      setHistoryUndo(false);
    }
  }, [active, closeModify]);

  function commitDraft() {
    const comment = draft.trim();
    if (!comment)
      return;
    setAnnotations(list => [...list, { selector: "", text: "", comment }]);
    setDraft("");
  }

  function openModify() {
    setModifyOpen(true);
    window.requestAnimationFrame(() => textareaRef.current?.focus());
  }

  async function addSavedImages(saved: Array<{ name: string; path: string }>) {
    const accepted: Array<{ name: string; path: string }> = [];
    let limitError: string | null = null;
    let imageCount = attachmentsRef.current.filter(item => item.kind === "image").length;
    for (const item of saved) {
      if (imageCount >= MAX_IMAGES_PER_TURN) {
        limitError = t("annotateAttachLimit", { max: MAX_IMAGES_PER_TURN });
        await deleteTempAttachment(item.path).catch(() => {});
        continue;
      }
      imageCount += 1;
      accepted.push(item);
    }
    if (accepted.length > 0) {
      const next: MessageAttachment[] = accepted.map(item => ({
        kind: "image",
        name: item.name,
        path: item.path,
        temporary: true,
      }));
      attachmentsRef.current = [...attachmentsRef.current, ...next];
      setAttachments(attachmentsRef.current);
    }
    setAttachError(limitError);
  }

  async function addImageFiles(files: File[]) {
    const saved: Array<{ name: string; path: string }> = [];
    let failure: string | null = null;
    for (const file of files) {
      if (file.size > READ_SOURCE_MAX_BYTES) {
        failure = t("annotateAttachTooLarge");
        continue;
      }
      try {
        const buffer = await file.arrayBuffer();
        const result = await savePastedImage({
          bytes: Array.from(new Uint8Array(buffer)),
          extension: imageExtensionFromMime(file.type) ?? "png",
        });
        saved.push(result);
      }
      catch {
        failure = t("annotateAttachFailed");
      }
    }
    if (saved.length > 0)
      await addSavedImages(saved);
    if (failure)
      setAttachError(failure);
  }

  async function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    // Prefer text when the clipboard holds both (e.g. copied rich text with a
    // rendered image): pasting text should stay text.
    const text = event.clipboardData?.getData("text/plain") ?? "";
    const images = Array.from(event.clipboardData?.items ?? [])
      .filter(item => item.kind === "file")
      .map(item => item.getAsFile())
      .filter((file): file is File => file !== null && file.type.startsWith("image/"));
    if (text.length === 0 && images.length > 0) {
      event.preventDefault();
      await addImageFiles(images);
      return;
    }
    if (text.length === 0) {
      // Empty DataTransfer on an image copy (WebKitGTK): ask the native
      // pasteboard instead.
      const saved = await readNativeClipboardImage().catch(() => null);
      if (saved) {
        event.preventDefault();
        await addSavedImages([saved]);
      }
    }
  }

  function removeAttachment(path: string) {
    const removed = attachmentsRef.current.find(item => item.path === path);
    const next = attachmentsRef.current.filter(item => item.path !== path);
    attachmentsRef.current = next;
    setAttachments(next);
    if (removed?.temporary)
      void deleteTempAttachment(path).catch(() => {});
  }

  function sendModify() {
    const comment = draft.trim();
    const items: AppAnnotation[] = comment
      ? [...annotations, { selector: "", text: "", comment }]
      : annotations;
    const files = attachmentsRef.current;
    if (items.length === 0 && files.length === 0)
      return;
    const lines = [t("modifyPromptTitle", { title: app.title, id: app.id })];
    items.forEach((item, index) => {
      lines.push("");
      if (item.selector) {
        const hint = item.text ? t("modifyElementText", { text: item.text }) : "";
        lines.push(`${index + 1}. ${t("modifyElementLine", { selector: item.selector, hint })}`);
      }
      else {
        lines.push(`${index + 1}. ${t("modifyGeneralLine")}`);
      }
      lines.push(item.comment);
    });
    if (items.length === 0)
      lines.push("", t("modifyImageOnly"));
    setModifyOpen(false);
    setAnnotations([]);
    setDraft("");
    setAttachError(null);
    attachmentsRef.current = [];
    setAttachments([]);
    modifyBaselineRef.current = null;
    setUpdateReady(false);
    setWatchingModify(true);
    void appHistory(app.id, 1).then((commits) => {
      if (modifyBaselineRef.current === null && Array.isArray(commits) && commits[0]?.sha)
        modifyBaselineRef.current = commits[0].sha;
    }).catch(() => {});
    void onSendModify(app.id, lines.join("\n"), files.length > 0 ? files : undefined);
  }

  const clearUpdateReview = () => {
    modifyBaselineRef.current = null;
    setWatchingModify(false);
    setUpdateReady(false);
  };

  const acceptUpdate = () => {
    clearUpdateReview();
    setNonce(value => value + 1);
  };

  const back = () => {
    leaveFullscreen();
    onBack();
  };

  return (
    <section
      aria-label={app.title}
      className={cn(
        "flex flex-col bg-surface",
        fullscreen ? "fixed inset-0 z-50" : "h-full min-h-0",
      )}
      data-fullscreen={fullscreen ? "true" : undefined}
      ref={rootRef}
    >
      {fullscreen
        ? null
        : (
            <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line-soft px-3">
              <Button aria-label={t("back")} size="xs" variant="ghost" onClick={back}>
                <X className="size-4" />
              </Button>
              <div className="min-w-0 flex-1">
                <h1 className="truncate text-sm font-semibold text-ink">{app.title}</h1>
                {app.description
                  ? <p className="truncate text-xs text-ink-muted">{app.description}</p>
                  : null}
              </div>
              {building
                ? null
                : (
                    <>
                      <Button
                        aria-label={t("modify")}
                        data-testid="app-modify-button"
                        leftIcon={<Pencil className="size-3.5" />}
                        size="xs"
                        title={t("modifyNamed", { title: app.title })}
                        variant={modifyOpen ? "primary" : "ghost"}
                        onClick={() => {
                          if (modifyOpen)
                            closeModify();
                          else
                            openModify();
                        }}
                      >
                        {t("modify")}
                      </Button>
                      <AppHistoryButton
                        onClick={() => {
                          setHistoryUndo(false);
                          setHistoryOpen(true);
                        }}
                      />
                      <AppUndoButton
                        onClick={() => {
                          setHistoryUndo(true);
                          setHistoryOpen(true);
                        }}
                      />
                      <Button
                        aria-label={t("reload")}
                        size="xs"
                        variant="ghost"
                        onClick={() => setNonce(value => value + 1)}
                      >
                        <RefreshCw className="size-3.5" />
                      </Button>
                      <Button
                        aria-label={t("fullscreen")}
                        size="xs"
                        title={t("fullscreen")}
                        variant="ghost"
                        onClick={toggleFullscreen}
                      >
                        <Maximize2 className="size-3.5" />
                      </Button>
                      <Button
                        disabled={!url}
                        leftIcon={<ExternalLink className="size-3.5" />}
                        size="xs"
                        variant="ghost"
                        onClick={() => {
                          if (url)
                            void openExternalUrl(url).catch(() => {});
                        }}
                      >
                        {t("openInBrowser")}
                      </Button>
                      <Button
                        aria-label={t("guide.open")}
                        data-testid="app-guide-open"
                        size="xs"
                        title={t("guide.open")}
                        variant="ghost"
                        onClick={() => setAppGuideOpen(true)}
                      >
                        <CircleHelp className="size-3.5" />
                      </Button>
                    </>
                  )}
            </header>
          )}
      <div className="relative min-h-0 flex-1" data-testid="app-frame-area">
        {building
          ? (
              <div
                className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center"
                data-testid="app-building"
              >
                <span className="inline-flex size-12 items-center justify-center rounded-full border border-line-soft bg-surface-subtle text-accent">
                  <Loader2 className="size-5 animate-spin" />
                </span>
                <p className="text-sm font-medium text-ink">{t("building.title")}</p>
                <p className="max-w-sm text-xs leading-5 text-ink-muted">{t("building.body")}</p>
              </div>
            )
          : null}
        {!building && error
          ? (
              <div className="flex h-full items-center justify-center p-8">
                <div className="max-w-md space-y-2 text-center">
                  <p className="text-sm font-medium text-ink">{t("frameError")}</p>
                  <p className="text-xs text-ink-muted">{error}</p>
                  <Button size="sm" variant="secondary" onClick={() => setNonce(value => value + 1)}>
                    {t("retry")}
                  </Button>
                </div>
              </div>
            )
          : null}
        {!building && !error && !loaded
          ? (
              <div className="absolute inset-0 flex items-center justify-center">
                <p className="text-xs text-ink-muted">{t("loading")}</p>
              </div>
            )
          : null}
        {!building && url && !error
          ? (
              <iframe
                allow="clipboard-read; clipboard-write"
                className="size-full border-0 bg-surface"
                data-testid="app-frame"
                key={url}
                onLoad={() => setLoaded(true)}
                ref={iframeRef}
                sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
                src={url}
                title={app.title}
              />
            )
          : null}
        {active && updateReady && !building && !error
          ? (
              <div className="pointer-events-none absolute inset-x-0 top-0 z-30 flex justify-center p-3">
                <div
                  className="pointer-events-auto flex w-full max-w-2xl flex-wrap items-center gap-2 rounded-lg border border-line bg-surface/95 px-3 py-2 text-xs shadow-lg backdrop-blur-sm"
                  data-testid="app-update-banner"
                  role="status"
                >
                  <span className="min-w-0 flex-1 text-ink-soft">{t("updateReady")}</span>
                  <Button
                    data-testid="app-update-preview"
                    size="xs"
                    variant="secondary"
                    onClick={() => {
                      setHistoryUndo(true);
                      setHistoryOpen(true);
                    }}
                  >
                    {t("updatePreview")}
                  </Button>
                  <Button data-testid="app-update-accept" size="xs" variant="primary" onClick={acceptUpdate}>
                    {t("updateAccept")}
                  </Button>
                </div>
              </div>
            )
          : null}
        {modifyOpen && !building && !error
          ? (
              <div className="pointer-events-none absolute inset-x-0 bottom-0 z-20 flex justify-center p-3">
                <div
                  className="pointer-events-auto w-full max-w-3xl cursor-grab touch-none rounded-xl border border-line bg-surface/95 p-3 shadow-lg backdrop-blur-sm active:cursor-grabbing"
                  data-testid="app-modify-app"
                  onPointerDown={startModifyDrag}
                  style={{
                    transform: modifyOffset.x === 0 && modifyOffset.y === 0
                      ? undefined
                      : `translate(${modifyOffset.x}px, ${modifyOffset.y}px)`,
                  }}
                >
                  <div className="flex items-start gap-2">
                    <p className="min-w-0 flex-1 text-xs text-ink-muted">{t("annotateHint")}</p>
                    <Button aria-label={t("annotateClose")} size="xs" variant="ghost" onClick={closeModify}>
                      <X className="size-3.5" />
                    </Button>
                  </div>
                  {annotations.length > 0
                    ? (
                        <ul className="mt-2 max-h-28 space-y-1 overflow-y-auto" data-testid="app-annotation-list">
                          {annotations.map((item, index) => (
                            <li
                              className="flex items-start gap-2 rounded-md border border-line-soft bg-surface-subtle px-2 py-1 text-[11px]"
                              data-testid="app-annotation"
                              key={`${item.selector}-${index}`}
                            >
                              <span className="min-w-0 flex-1">
                                <span className="block truncate font-medium text-ink-soft" title={item.selector}>
                                  {item.selector || t("annotateGeneralLabel")}
                                </span>
                                <span className="block text-ink-muted">{item.comment}</span>
                              </span>
                              <button
                                aria-label={t("annotateRemove")}
                                className="shrink-0 rounded p-0.5 text-ink-muted hover:bg-surface hover:text-ink"
                                onClick={() => setAnnotations(list => list.filter((_, at) => at !== index))}
                                type="button"
                              >
                                <X className="size-3" />
                              </button>
                            </li>
                          ))}
                        </ul>
                      )
                    : null}
                  {attachments.length > 0
                    ? (
                        <ul className="mt-2 flex flex-wrap gap-2" data-testid="app-attachment-list">
                          {attachments.map(item => (
                            <li
                              className="relative overflow-hidden rounded-md border border-line-soft bg-surface-subtle"
                              data-testid="app-attachment"
                              key={item.path}
                            >
                              <img
                                alt={item.name}
                                className="size-14 object-cover"
                                src={convertFileSrc(item.path)}
                              />
                              <button
                                aria-label={t("annotateRemoveAttachment")}
                                className="absolute right-0.5 top-0.5 inline-flex size-4 items-center justify-center rounded-full bg-black/60 text-white hover:bg-black/80"
                                onClick={() => removeAttachment(item.path)}
                                type="button"
                              >
                                <X className="size-2.5" />
                              </button>
                            </li>
                          ))}
                        </ul>
                      )
                    : null}
                  {attachError
                    ? <p className="mt-1 text-[11px] text-warning">{attachError}</p>
                    : null}
                  <div className="mt-2 flex items-end gap-2">
                    <textarea
                      className="min-h-9 flex-1 resize-none rounded-md border border-line bg-surface px-2.5 py-1.5 text-xs text-ink outline-none focus-visible:ring-2 focus-visible:ring-focus"
                      data-testid="app-annotation-input"
                      onChange={event => setDraft(event.target.value)}
                      onPaste={event => void handlePaste(event)}
                      placeholder={t("annotatePlaceholderGeneral")}
                      ref={textareaRef}
                      rows={2}
                      value={draft}
                    />
                    <Button disabled={!draft.trim()} size="sm" variant="secondary" onClick={commitDraft}>
                      {t("annotateAdd")}
                    </Button>
                    <Button
                      data-testid="app-modify-send"
                      disabled={annotations.length === 0 && !draft.trim() && attachments.length === 0}
                      size="sm"
                      variant="primary"
                      onClick={sendModify}
                    >
                      {t("annotateSend")}
                    </Button>
                  </div>
                </div>
              </div>
            )
          : null}
      </div>
      {appGuideOpen && active && !fullscreen && !building && !error
        ? (
            <AppsGuide
              onDone={finishAppGuide}
              onStepChange={handleAppGuideStep}
              rootRef={rootRef}
              steps={appGuideSteps}
            />
          )
        : null}
      <AppHistoryDialog
        app={app}
        open={active && historyOpen && !building}
        startWithPrevious={historyUndo}
        onClose={() => {
          setHistoryOpen(false);
          setHistoryUndo(false);
        }}
        onRolledBack={() => {
          clearUpdateReview();
          setNonce(value => value + 1);
        }}
      />
    </section>
  );
}
