import type { ReactNode } from "react";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { useKeyboardOwner } from "../../lib/keyboardOwners";
import { useOverlayLayer } from "./overlayStack";

/**
 * Full-screen modal scaffold: a dimmed backdrop that closes on click or
 * Escape, with the dialog content centered on top. Shared by every modal so
 * the backdrop tint, z-index, and escape handling live in one place.
 */
export function Overlay({
  backdropBlur = "default",
  children,
  onClose,
  onNewChat,
  open,
}: {
  /** File/image previews can request a stronger blur without affecting dialogs. */
  backdropBlur?: "default" | "strong";
  children: ReactNode;
  onClose: () => void;
  /** Image previews can dismiss themselves for the new conversation command. */
  onNewChat?: () => void;
  open: boolean;
}) {
  const { t } = useTranslation("common");
  const { isTop } = useOverlayLayer(open);
  // A modal holds the keyboard for as long as it is up: the transcript behind it
  // must not answer an unmodified arrow key (see `lib/keyboardOwners`).
  useKeyboardOwner(open, onNewChat);

  useEffect(() => {
    if (!open) {
      return;
    }
    function handleKeyDown(event: KeyboardEvent) {
      // Only the topmost overlay closes on Escape, so a nested dialog's Escape
      // doesn't also dismiss its parent.
      if (event.key === "Escape" && isTop()) {
        onClose();
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isTop, onClose, open]);

  if (!open) {
    return null;
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-6">
      <button
        aria-label={t("close")}
        className={`absolute inset-0 cursor-default bg-overlay ${backdropBlur === "strong" ? "backdrop-blur-md" : "backdrop-blur-sm"}`}
        onClick={onClose}
        type="button"
      />
      {children}
    </div>
  );
}
