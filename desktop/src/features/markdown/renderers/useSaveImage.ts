import { save } from "@tauri-apps/plugin-dialog";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { downloadImage, exportArtifactFile } from "../../../integrations/storage/files";
import { errorMessage } from "../../../lib/errors";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { pathBasename } from "../../../lib/workspacePath";

/**
 * Save an image the user is looking at to a destination they pick.
 *
 * The webview's native "Download Image" menu item cannot download a custom
 * `asset:` URL (observed on macOS: the item does nothing), so image menus call
 * this instead: Tauri's save dialog chooses the destination and the existing
 * artifact export command copies the original bytes there. A remote image has
 * no local file behind it, so its bytes are fetched and written to the chosen
 * path instead.
 */
export function useSaveImage(
  sourcePath: string | null | undefined,
  fallbackName?: string,
  sourceUrl?: string | null,
) {
  const { t } = useTranslation("markdown");
  return useCallback(async () => {
    if (!sourcePath && !sourceUrl)
      return;
    try {
      const destinationPath = await save({
        defaultPath: sourcePath
          ? pathBasename(sourcePath) || fallbackName || t("image.defaultName")
          : imageNameFromUrl(sourceUrl) || suggestedName(fallbackName) || t("image.defaultName"),
        title: t("image.saveTitle"),
      });
      if (!destinationPath)
        return;
      if (sourcePath)
        await exportArtifactFile({ destinationPath, sourcePath });
      else
        await downloadImage({ destinationPath, url: sourceUrl! });
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: t("image.saveFailed", { detail: errorMessage(error) }),
        tone: "error",
      });
    }
  }, [sourcePath, fallbackName, sourceUrl, t]);
}

/** URL segments and Markdown alt text can both contain directory separators. */
function suggestedName(value?: string) {
  const name = pathBasename(value ?? "").replace(/[\p{Cc}:*?"<>|]/gu, "_").trim();
  return name === "." || name === ".." ? "" : name;
}

function imageNameFromUrl(url: string | null | undefined) {
  if (!url)
    return "";
  let segment: string;
  try {
    const { pathname } = new URL(url);
    segment = pathname.slice(pathname.lastIndexOf("/") + 1);
  }
  catch {
    return "";
  }
  try {
    return suggestedName(decodeURIComponent(segment));
  }
  catch {
    // A literal '%' must not bring the query string back into the filename.
    return suggestedName(segment);
  }
}
