import type { MessageAttachment } from "@future-os/thread-projection";
import type { ClipboardEvent, PointerEvent as ReactPointerEvent } from "react";
import type { AppSummary } from "./appsClient";
import { convertFileSrc } from "@tauri-apps/api/core";
import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { deleteTempAttachment, readNativeClipboardImage, savePastedImage } from "../../integrations/storage/files";
import { useThemePalette } from "../../lib/theme";
import { imageExtensionFromMime, MAX_IMAGES_PER_TURN, READ_SOURCE_MAX_BYTES } from "../agent/attachments";

function disposeTempAttachments(list: MessageAttachment[]) {
  for (const attachment of list) {
    if (attachment.temporary)
      void deleteTempAttachment(attachment.path).catch(() => {});
  }
}

/** One change request collected in the modify box. */
export interface AppAnnotation {
  /** Empty for a general request that is not anchored to one element. */
  selector: string;
  text: string;
  comment: string;
}

/**
 * Semantic tokens the element-comment overlay paints with. Its shadow root
 * lives inside the app frame (another origin or an opaque sandbox), so it
 * cannot read the app's CSS variables; the overlay samples them from the host
 * document and ships the values with the annotate message, keeping the overlay
 * on the app's theme and palette (light/dark plus whichever `data-palette` is
 * active).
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

export interface ModifyBoxProps {
  app: AppSummary;
  /** Whether the composer is shown. Closing clears collected comments and images. */
  open: boolean;
  /** Whether the framed page supports element picking. */
  annotate: boolean;
  /** Whether the frame can receive messages right now (loaded with a document). */
  frameReady: boolean;
  /** Changes whenever the document is replaced, so annotate mode is re-armed. */
  frameKey: string;
  /** Post one message to the app frame. */
  postToFrame: (message: unknown) => void;
  /** Whether a message event came from this app's frame. */
  isFrameMessage: (event: MessageEvent) => boolean;
  onClose: () => void;
  /** Send the collected change requests to the agent as one message. */
  onSend: (appId: string, prompt: string, attachments?: MessageAttachment[]) => void | Promise<void>;
}

/**
 * The in-app modification composer shared by local and remote HTML apps.
 *
 * Clicking an element in the frame opens a comment box inside the page; added
 * comments arrive here as `future-app:comment` messages and collect in the
 * list below. The bottom input also takes a general request or pasted images.
 * The box floats over the app and can be dragged aside; inputs and buttons keep
 * their own pointer behaviour.
 */
export function ModifyBox({
  app,
  open,
  annotate,
  frameReady,
  frameKey,
  postToFrame,
  isFrameMessage,
  onClose,
  onSend,
}: ModifyBoxProps) {
  const { t } = useTranslation("apps");
  const palette = useThemePalette();
  const [modifyOffset, setModifyOffset] = useState({ x: 0, y: 0 });
  const [annotations, setAnnotations] = useState<AppAnnotation[]>([]);
  const [draft, setDraft] = useState("");
  const [attachments, setAttachments] = useState<MessageAttachment[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const attachmentsRef = useRef<MessageAttachment[]>([]);
  attachmentsRef.current = attachments;

  // Leaving the composer drops what was collected for it.
  useEffect(() => {
    if (!open) {
      setAnnotations([]);
      setDraft("");
      setAttachError(null);
      setAttachments((current) => {
        disposeTempAttachments(current);
        return [];
      });
    }
  }, [open]);

  // A different app never inherits comments or images from the previous one.
  useEffect(() => {
    setAnnotations([]);
    setDraft("");
    setAttachError(null);
    setAttachments((current) => {
      disposeTempAttachments(current);
      return [];
    });
  }, [app.id]);

  // The box docks back to the bottom whenever it closes or the app behind it
  // changes.
  useEffect(() => {
    if (!open)
      setModifyOffset({ x: 0, y: 0 });
  }, [open, app.id]);

  // Element comments arrive from the app's injected runtime. Only the app's own
  // frame is accepted, so another window cannot forge one.
  useEffect(() => {
    if (!open || !annotate)
      return;
    const onMessage = (event: MessageEvent) => {
      if (!isFrameMessage(event))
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
  }, [open, annotate, isFrameMessage]);

  // Tell the frame when it is in annotation mode, and tell it again after a
  // reload: the runtime script is re-created with the document. The labels are
  // sent with it because the element comment box lives inside the frame.
  useEffect(() => {
    if (!open || !annotate || !frameReady)
      return;
    postToFrame({
      type: "future-app:annotate",
      enabled: true,
      // Sampled here, at send time, so a palette or theme switch is picked up.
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
  }, [open, annotate, frameReady, frameKey, palette, postToFrame, t]);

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

  function commitDraft() {
    const comment = draft.trim();
    if (!comment)
      return;
    setAnnotations(list => [...list, { selector: "", text: "", comment }]);
    setDraft("");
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
    setAnnotations([]);
    setDraft("");
    setAttachError(null);
    attachmentsRef.current = [];
    setAttachments([]);
    void onSend(app.id, lines.join("\n"), files.length > 0 ? files : undefined);
  }

  if (!open)
    return null;

  return (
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
          <Button aria-label={t("annotateClose")} size="xs" variant="ghost" onClick={onClose}>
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
  );
}
