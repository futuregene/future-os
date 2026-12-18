import { save } from "@tauri-apps/plugin-dialog";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { exportArtifactFile } from "../../../integrations/storage/files";
import { errorMessage } from "../../../lib/errors";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { pathBasename } from "../../../lib/workspacePath";

/**
 * Save a local image the user is looking at to a destination they pick.
 *
 * The webview's native "Download Image" menu item cannot download a custom
 * `asset:` URL (observed on macOS: the item does nothing), so local-image menus
 * call this instead: Tauri's save dialog chooses the destination and the
 * existing artifact export command copies the original bytes there.
 */
export function useSaveImage(sourcePath: string | null | undefined, fallbackName?: string) {
  const { t } = useTranslation("markdown");
  return useCallback(async () => {
    if (!sourcePath)
      return;
    try {
      const destinationPath = await save({
        defaultPath: pathBasename(sourcePath) || fallbackName || t("image.defaultName"),
        title: t("image.saveTitle"),
      });
      if (!destinationPath)
        return;
      await exportArtifactFile({ destinationPath, sourcePath });
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: t("image.saveFailed", { detail: errorMessage(error) }),
        tone: "error",
      });
    }
  }, [sourcePath, fallbackName, t]);
}
