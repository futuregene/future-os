import type { LinkMenuItem } from "./LinkContextMenu";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { copyImageToClipboard } from "../../../integrations/storage/files";
import { copyText } from "../../../lib/clipboard";
import { errorMessage } from "../../../lib/errors";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { useLinkContextMenu } from "./useLinkContextMenu";
import { useSaveImage } from "./useSaveImage";

/**
 * The app-owned right-click menu for an image in a conversation or preview.
 *
 * Both WebViews ship their own image context menu, and they disagree: WebView2
 * (Windows) offers Save Image As / Copy Image / Copy Image Link in the *system*
 * language, while WKWebView (macOS) offers a different English set whose
 * "Download Image" does nothing for a Tauri `asset:` URL. One menu built here
 * keeps the buttons and their language identical on every platform, follows
 * the desktop language setting, and saves through the OS dialog.
 *
 * `sourcePath` is the local file behind the image; `src` is what the `<img>`
 * loads (an `asset:` preview URL or a remote http(s) URL).
 */
export function useImageContextMenu({
  sourcePath,
  src,
  fallbackName,
}: {
  sourcePath?: string | null;
  src?: string | null;
  fallbackName?: string;
}) {
  const { t } = useTranslation("markdown");
  const controller = useLinkContextMenu();
  const saveImage = useSaveImage(sourcePath, fallbackName, sourcePath ? null : src);

  const copyImage = useCallback(async () => {
    if (!sourcePath && !src)
      return;
    try {
      await copyImageToClipboard({
        path: sourcePath ?? null,
        url: sourcePath ? null : src ?? null,
      });
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: t("image.copyFailed", { detail: errorMessage(error) }),
        tone: "error",
      });
    }
  }, [sourcePath, src, t]);

  const copyImageLink = useCallback(async () => {
    const link = sourcePath ?? src;
    if (!link)
      return;
    try {
      await copyText(link);
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: t("image.copyLinkFailed", { detail: errorMessage(error) }),
        tone: "error",
      });
    }
  }, [sourcePath, src, t]);

  const items: LinkMenuItem[] = [
    { label: t("image.save"), onSelect: () => void saveImage() },
    { label: t("image.copy"), onSelect: () => void copyImage() },
    { label: t("image.copyLink"), onSelect: () => void copyImageLink() },
  ];

  return { controller, items };
}
