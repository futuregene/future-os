import type { SessionComputerUseState } from "../agent/composer/SessionModesControl";
import type { RemotePeer } from "./remotePeerClient";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionModesMenu } from "../../components/ui/SessionModesMenu";
import { requestRemotePeer } from "./remotePeerClient";

/**
 * The paired desktop's Computer Use switch. Persistent Mode is shelved and no
 * longer offered here. The host owns authoritative state; this control only
 * reads a snapshot and sends explicit toggles.
 */
export function RemoteSessionModesControl({
  desktopId,
  disabled,
  peer,
  sessionId,
}: {
  desktopId: string;
  disabled?: boolean;
  peer: RemotePeer | undefined;
  sessionId: string;
}) {
  const { t } = useTranslation("remotePeer");
  const computerUseSupported = peer?.features.includes("computer_use_v1") === true;
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [computerUseBusy, setComputerUseBusy] = useState(false);

  const loadComputerUse = useCallback(() => {
    if (!computerUseSupported || !peer?.connected || !sessionId)
      return;
    void requestRemotePeer<SessionComputerUseState>(desktopId, { type: "get_session_computer_use", sessionId }, "list")
      .then((next) => {
        if (next && typeof next.enabled === "boolean")
          setComputerUse(next);
      })
      .catch(() => setComputerUse(null));
  }, [computerUseSupported, desktopId, peer?.connected, sessionId]);

  useEffect(() => {
    loadComputerUse();
    const onFocus = () => loadComputerUse();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [loadComputerUse]);

  const showComputerUse = computerUseSupported && computerUse?.globalEnabled === true && computerUse?.modelSupportsImages !== false;

  if (!showComputerUse || !sessionId)
    return null;

  const toggleComputerUse = async () => {
    if (!computerUse)
      return;
    setComputerUseBusy(true);
    try {
      const next = await requestRemotePeer<SessionComputerUseState>(
        desktopId,
        { type: "set_session_computer_use", sessionId, enabled: !computerUse.enabled },
        "list",
      );
      if (next && typeof next.enabled === "boolean")
        setComputerUse(next);
    }
    finally {
      setComputerUseBusy(false);
    }
  };

  const computerUseOn = computerUse?.effective === true;
  const computerUseStatus = !computerUse
    ? t("computerUseUnavailable")
    : computerUseOn
      ? t("computerUseOn")
      : t("computerUseOff");
  const computerUseHint = t("computerUseHint");

  return (
    <SessionModesMenu
      disabled={disabled}
      label={t("sessionModes")}
      triggerLabel={t("sessionModesTriggerComputerUse", { computerUse: computerUseStatus })}
      computerUse={{
        title: t("computerUse"),
        status: computerUseStatus,
        hint: computerUseHint,
        enabled: computerUse?.enabled === true,
        effective: computerUseOn,
        busy: computerUseBusy,
        disabled: disabled || !computerUse,
        toggleLabel: computerUseOn ? t("computerUseToggleOn") : t("computerUseToggleOff"),
        onToggle: () => void toggleComputerUse(),
      }}
    />
  );
}
