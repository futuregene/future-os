import type { MessageAttachment } from "@future-os/thread-projection";
import type { ClipboardEvent } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { LoaderCircle, Paperclip, Plus, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { deleteTempAttachment, prepareImagePreviewUrl, readNativeClipboardFilePaths, readNativeClipboardImage, savePastedFile, savePastedImage } from "../../integrations/storage/files";
import { formatBytes } from "../../lib/format";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { useCommittedRef } from "../../lib/useCommittedRef";
import { useOperationLifetime } from "../../lib/useOperationLifetime";
import { classifyAttachment, fileNameFromPath, imageExtensionFromMime, MAX_IMAGES_PER_TURN, READ_SOURCE_MAX_BYTES } from "../agent/attachments";
import { localPathsFromUriList } from "../agent/clipboardAttachments";
import { FilePreviewOverlay } from "../filepreview/FilePreviewOverlay";
import "./attachments.css";

interface Options {
  files: MessageAttachment[];
  onChange: (files: MessageAttachment[]) => void;
  disabled: boolean;
  enabled: boolean;
  showSavedFiles?: boolean;
  retained?: (path: string) => boolean;
}

// Same clipboard copy budget as the chat composer. Local paths need no copy.
const COPY_COUNT = 10;
const COPY_BYTES = 10 * 1024 * 1024;
const COPY_TOTAL = 20 * 1024 * 1024;

// eslint-disable-next-line react-refresh/only-export-components -- Private renderer for the hook's returned tray.
function ImageChip({ file }: { file: MessageAttachment }) {
  const { t } = useTranslation("agent");
  const { data: src } = useAsyncResource(() => prepareImagePreviewUrl(file.path), [file.path], null);
  const [failed, setFailed] = useState(false);
  const [preview, setPreview] = useState(false);
  return (
    <>
      <button type="button" className="cc-file-preview" onClick={() => setPreview(true)} aria-label={file.name}>
        {src && !failed ? <img src={src} alt={file.name} onError={() => setFailed(true)} /> : <Paperclip size={15} />}
        <span>{file.name}</span>
      </button>
      {preview && <FilePreviewOverlay open kind="image" name={file.name} path={file.path} onClose={() => setPreview(false)} unavailableMessage={t("attachment.fileMissing", { name: file.name })} />}
    </>
  );
}

function discard(path: string) {
  void deleteTempAttachment(path).catch(() => {});
}

export function useCouncilAttachments({ files, onChange, disabled, enabled, showSavedFiles, retained }: Options) {
  const { t } = useTranslation("agent");
  const triggerRef = useRef<HTMLButtonElement>(null);
  const live = useCommittedRef(files);
  const change = useCommittedRef(onChange);
  const available = enabled && !disabled;
  const capture = useOperationLifetime(available);
  const [pending, setPending] = useState(0);
  const [error, setError] = useState<string>();
  const [dragging, setDragging] = useState(false);
  const busy = available && pending > 0;

  useLayoutEffect(() => {
    if (!available) {
      setPending(0);
      setDragging(false);
      setError(undefined);
    }
  }, [available]);

  function active() {
    const node = triggerRef.current;
    return available && node?.isConnected && !node.closest("[hidden], [inert]");
  }

  function publish(next: MessageAttachment[]) {
    live.current = next;
    change.current(next);
  }

  async function attach(source: "picker" | string[] | { clipboard: File[] }) {
    if (!active())
      return;
    const current = capture();
    const valid = () => current() && active();
    const temporary = new Map<string, string>();
    const rejected: string[] = [];
    const reject = (name: string, reason: string) => rejected.push(t("composer.attachRejectedReason", { name, reason }));
    setPending(count => count + 1);
    setError(undefined);
    try {
      let paths: string[];
      if (source === "picker") {
        const selected = await open({ multiple: true, title: t("composer.attachDialogTitle") });
        paths = selected ? Array.isArray(selected) ? selected : [selected] : [];
      }
      else if (Array.isArray(source)) {
        paths = source;
      }
      else {
        // Finder may expose opaque byte copies instead of the original URLs.
        paths = await readNativeClipboardFilePaths().catch(() => []);
        if (!valid())
          return;
        if (!paths.length) {
          const copied = source.clipboard.filter(file => !file.type.startsWith("image/"));
          const tooMany = copied.length > COPY_COUNT;
          const tooLarge = copied.slice(0, COPY_COUNT).reduce((sum, file) => sum + file.size, 0) > COPY_TOTAL;
          if (tooMany)
            rejected.push(t("composer.attachCopiedCountLimit", { count: COPY_COUNT }));
          if (tooLarge)
            rejected.push(t("composer.attachCopiedTotalLimit", { max: formatBytes(COPY_TOTAL) }));
          let count = 0;
          for (const file of source.clipboard) {
            if (!valid())
              return;
            const image = file.type.startsWith("image/");
            if (!image && (tooLarge || ++count > COPY_COUNT))
              continue;
            const limit = image ? READ_SOURCE_MAX_BYTES : COPY_BYTES;
            if (file.size > limit) {
              reject(file.name, t(image ? "attachment.imageTooLarge" : "composer.attachCopiedFileLimit", { max: formatBytes(limit) }));
              continue;
            }
            try {
              const buffer = await file.arrayBuffer();
              if (!valid())
                return;
              const bytes = Array.from(new Uint8Array(buffer));
              const saved = image
                ? await savePastedImage({ bytes, extension: imageExtensionFromMime(file.type) ?? "png" })
                : await savePastedFile({ bytes, name: file.name });
              temporary.set(saved.path, file.name || saved.name);
            }
            catch {
              reject(file.name, t("attachment.readFailed"));
            }
          }
          // WebKitGTK can expose an entirely empty DataTransfer for images.
          if (!source.clipboard.length) {
            const saved = await readNativeClipboardImage();
            if (saved)
              temporary.set(saved.path, saved.name);
          }
          paths = [...temporary.keys()];
        }
      }
      if (!valid())
        return;
      const checked = await Promise.all([...new Set(paths)].map(async path => ({ path, result: await classifyAttachment(path) })));
      if (!valid())
        return;
      // Merge against the current draft, including concurrent pastes/removals.
      const next = [...live.current];
      let images = next.filter(item => item.kind === "image").length;
      for (const { path, result } of checked) {
        const name = temporary.get(path) ?? fileNameFromPath(path);
        if (next.some(item => item.path === path))
          continue;
        if (!result.kind)
          reject(name, result.reason);
        else if (result.kind === "image" && images++ >= MAX_IMAGES_PER_TURN)
          rejected.push(t("composer.attachRejectedLimit", { name, count: MAX_IMAGES_PER_TURN }));
        else
          next.push({ path, name, kind: result.kind, ...(temporary.has(path) && { temporary: true }) });
      }
      if (next.length !== live.current.length)
        publish(next);
      if (rejected.length)
        setError(t("composer.attachIgnored", { items: rejected.join(" · ") }));
    }
    catch {
      if (valid())
        setError(t("attachment.readFailed"));
    }
    finally {
      // Accepted files belong to the parent draft even when its UI unmounts.
      for (const path of temporary.keys()) {
        if (!live.current.some(item => item.path === path))
          discard(path);
      }
      if (current())
        setPending(count => count - 1);
    }
  }

  const drop = useCommittedRef(attach);
  useEffect(() => {
    if (!available)
      return;
    let listening = true;
    let dispose: (() => void) | undefined;
    async function subscribe() {
      const stop = await getCurrentWebview().onDragDropEvent(({ payload }) => {
        if (!listening)
          return;
        const footer = triggerRef.current?.closest(".cc-footer");
        if (!footer || footer.closest("[hidden], [inert]") || payload.type === "leave") {
          setDragging(false);
          return;
        }
        // Native positions are physical pixels; hit-testing also excludes overlays.
        const { x, y } = payload.position;
        const hit = document.elementFromPoint(x / window.devicePixelRatio, y / window.devicePixelRatio);
        const inside = footer.contains(hit);
        setDragging(inside && payload.type !== "drop");
        if (inside && payload.type === "drop" && payload.paths.length)
          void drop.current(payload.paths);
      });
      if (listening)
        dispose = stop;
      else
        stop();
    }
    // Browser-only shells have no native webview.
    void subscribe().catch(() => {});
    return () => {
      listening = false;
      dispose?.();
    };
  }, [available, drop]);

  function onPaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    if (!active())
      return;
    const data = event.clipboardData;
    const paths = localPathsFromUriList(data.getData("text/uri-list"));
    if (!paths.length && !data.files?.length && data.getData("text/plain"))
      return;
    event.preventDefault();
    const clipboard = data.files?.length ? Array.from(data.files) : Array.from(data.items ?? []).flatMap(item => item.kind === "file" ? item.getAsFile() ?? [] : []);
    void attach(paths.length ? paths : { clipboard });
  }

  function remove(file: MessageAttachment, button: HTMLButtonElement) {
    if (disabled || !button.isConnected || button.closest("[hidden], [inert]"))
      return;
    publish(live.current.filter(item => item.path !== file.path));
    if (file.temporary && !retained?.(file.path))
      discard(file.path);
    setError(undefined);
  }

  const pick = () => void attach("picker");
  const button = enabled
    ? (
        <button ref={triggerRef} className="cc-toggle" type="button" disabled={disabled || busy} aria-busy={busy} data-cc-drop={dragging || undefined} title={t("composer.attachFiles")} aria-label={t("composer.attachFiles")} onClick={pick}>
          {busy ? <LoaderCircle size={18} className="animate-spin" /> : <Plus size={18} />}
        </button>
      )
    : null;
  const tray = (enabled || showSavedFiles) && (files.length || error)
    ? (
        <div className="cc-attachments">
          {files.map(file => (
            <span className="cc-file-chip" key={file.path} title={file.path}>
              {file.kind === "image"
                ? <ImageChip file={file} />
                : (
                    <>
                      <Paperclip size={15} />
                      <span>{file.name}</span>
                    </>
                  )}
              <button type="button" disabled={disabled} aria-label={t("composer.removeAttachment", { name: file.name })} onClick={e => remove(file, e.currentTarget)}><X size={14} /></button>
            </span>
          ))}
          {error && <small className="cc-warn" role="alert">{error}</small>}
        </div>
      )
    : null;
  // A combined options button can anchor paste and drop while its picker is closed.
  return { button, tray, onPaste, busy, triggerRef, dragging, pick };
}
