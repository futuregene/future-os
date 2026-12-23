import type { ReactNode } from "react";
import type { StoredFile } from "../../../integrations/storage/types";
import type { RemotePreviewFile } from "../../remote-peer/remotePeerClient";
import { useCallback, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { openPath, revealPath } from "../../../integrations/storage/files";
import { copyText } from "../../../lib/clipboard";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { FilePreviewOverlay } from "../../filepreview/FilePreviewOverlay";
import { previewKindForPath } from "../../filepreview/previewKind";
import { useRemoteAttachmentOrigin } from "../../remote-peer/RemoteAttachmentOrigin";
import { previewRemoteFile } from "../../remote-peer/remotePeerClient";
import { usePreviewMarkdown } from "../PreviewMarkdownContext";
import { LinkContextMenu } from "./LinkContextMenu";
import { useLinkContextMenu } from "./useLinkContextMenu";

/**
 * A `file://` URL for the drag/hover affordance. POSIX absolute paths already
 * form a valid URL; Windows paths (`C:\a`, backslashes, no leading slash) need
 * the separators flipped and a leading slash so `file://C:\a` doesn't malform.
 */
function toFileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return normalized.startsWith("/") ? `file://${normalized}` : `file:///${normalized}`;
}

/**
 * A local-file link (from a plain markdown path link) rendered inline as an
 * anchor. In the chat stream, previewable types (image / markdown) left-click
 * into a fullscreen in-app preview and every other type opens with the OS
 * default handler; right click opens a context menu (preview / copy / open).
 * In preview mode (see `PreviewMarkdownContext`) a previewable target opens one
 * level deeper in the overlay's own stack when the host provides that
 * capability (`openPreview`), so a manual's chapters stay clipped together;
 * everything else, and every target when there is nowhere to nest, opens with
 * the OS default handler. Preview mode has no custom menu.
 * The `file://` href is only a hover/drag affordance — navigation is prevented
 * so the click always routes through our handlers. In-workspace files show
 * their workspace-relative path, files written elsewhere (e.g. `~/Desktop`)
 * show the full path.
 *
 * A link inside a remote transcript names a file on the host's disk
 * (`RemoteAttachmentOrigin`): click fetches it through `previewRemoteFile` and
 * then previews / opens the fetched copy here, the same way an attachment chip
 * does. Opening the host path directly would look on this machine's disk.
 */
export function FileLink({ file, children }: { file: StoredFile; children?: ReactNode }) {
  const { t } = useTranslation("markdown");
  const menu = useLinkContextMenu();
  const preview = usePreviewMarkdown();
  const origin = useRemoteAttachmentOrigin();
  const [previewing, setPreviewing] = useState(false);
  const [fetched, setFetched] = useState<RemotePreviewFile | null>(null);
  const remoteRequestRef = useRef<Promise<RemotePreviewFile | null> | null>(null);

  const display = file.insideWorkspace && file.relativePath ? file.relativePath : file.path;
  const previewKind = previewKindForPath(file.path);

  // Stable identities so `FilePreviewOverlay` (and its `handleError`) don't get a
  // fresh callback every render — that churn would re-fire the preview loaders.
  const openLocal = useCallback(async (path: string) => {
    try {
      await openPath(path);
    }
    catch {
      emitFutureEvent("toast", { message: t("fileLink.notFound", { name: file.name }), tone: "error" });
    }
  }, [file.name, t]);

  const open = useCallback(() => openLocal(file.path), [openLocal, file.path]);

  const fetchRemoteFile = useCallback((): Promise<RemotePreviewFile | null> => {
    if (fetched)
      return Promise.resolve(fetched);
    if (remoteRequestRef.current)
      return remoteRequestRef.current;
    if (!origin)
      return Promise.resolve(null);
    const request = previewRemoteFile({
      desktopId: origin.desktopId,
      path: file.path,
      name: file.name,
      sessionId: origin.sessionId,
    }).then((value) => {
      setFetched(value);
      return value;
    }).catch(() => {
      emitFutureEvent("toast", { message: t("fileLink.remoteUnavailable", { name: file.name }), tone: "error" });
      return null;
    }).finally(() => {
      remoteRequestRef.current = null;
    });
    remoteRequestRef.current = request;
    return request;
  }, [fetched, origin, file.path, file.name, t]);

  const openExternal = useCallback(() => {
    if (origin) {
      void fetchRemoteFile().then(value => value ? openLocal(value.path) : undefined);
      return;
    }
    void open();
  }, [fetchRemoteFile, open, openLocal, origin]);
  const closePreview = useCallback(() => setPreviewing(false), []);
  const openPreview = useCallback(() => {
    if (origin) {
      void fetchRemoteFile().then(async (value) => {
        if (!value)
          return;
        if (previewKindForPath(value.name))
          setPreviewing(true);
        else
          await openLocal(value.path);
      });
      return;
    }
    setPreviewing(true);
  }, [fetchRemoteFile, openLocal, origin]);

  // Reveal is best-effort and silent on failure: the menu entry exists so a user
  // looking at a file name can find the file, and a folder window that will not
  // open is not worth a toast over the message they were reading.
  const reveal = useCallback(() => {
    if (origin) {
      void fetchRemoteFile().then(value => value ? revealPath(value.path).catch(() => {}) : undefined);
      return;
    }
    void revealPath(file.path).catch(() => {});
  }, [fetchRemoteFile, file.path, origin]);

  function activate() {
    if (origin) {
      openPreview();
      return;
    }
    // In preview mode a previewable target opens one level deeper in the
    // overlay's stack, so the reader walks back out with Escape instead of
    // leaving the app. Everything else — and any target when the host has
    // nowhere to nest — goes to the OS default handler.
    if (preview?.openPreview && previewKind) {
      preview.openPreview({ name: file.name, path: file.path });
      return;
    }
    if (!preview && previewKind) {
      openPreview();
      return;
    }
    openExternal();
  }

  const items = [
    ...(previewKind
      ? [{ label: t("fileLink.preview"), onSelect: openPreview }]
      : []),
    { label: t("fileLink.copyPath"), onSelect: () => void copyText(file.path) },
    ...(file.insideWorkspace && file.relativePath
      ? [{ label: t("fileLink.copyRelativePath"), onSelect: () => void copyText(file.relativePath ?? "") }]
      : []),
    { label: t("fileLink.copyFilename"), onSelect: () => void copyText(file.name) },
    { divider: true, label: t("fileLink.revealInFolder"), onSelect: reveal },
    { label: t("fileLink.open"), onSelect: openExternal },
  ];

  const fetchedKind = fetched ? previewKindForPath(fetched.name) : null;

  return (
    <>
      <a
        className="max-w-full break-all align-baseline font-medium text-accent underline-offset-2 hover:underline"
        href={toFileUrl(file.path)}
        onClick={(event) => {
          event.preventDefault();
          activate();
        }}
        onContextMenu={preview ? event => event.preventDefault() : menu.open}
        title={file.path}
      >
        {children ?? display}
      </a>
      {preview ? null : <LinkContextMenu controller={menu} items={items} />}
      {origin
        ? (fetched && fetchedKind
            ? (
                <FilePreviewOverlay
                  kind={fetchedKind}
                  name={fetched.name}
                  onClose={closePreview}
                  onOpenExternal={() => void openLocal(fetched.path)}
                  open={previewing}
                  path={fetched.path}
                />
              )
            : null)
        : (!preview && previewKind
            ? (
                <FilePreviewOverlay
                  kind={previewKind}
                  name={file.name}
                  onClose={closePreview}
                  onOpenExternal={openExternal}
                  open={previewing}
                  path={file.path}
                />
              )
            : null)}
    </>
  );
}
