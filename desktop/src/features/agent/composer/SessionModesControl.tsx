import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionModesMenu } from "../../../components/ui/SessionModesMenu";
import { invokeCommand } from "../../../integrations/tauri/invoke";

export interface SessionComputerUseState {
  /** This conversation's opt-in. */
  enabled: boolean;
  /** Master `computerUse.enabled` setting. */
  globalEnabled: boolean;
  /** True only when both switches are on. */
  effective: boolean;
  /** Whether the session's model declares image input; absent on older agents. */
  modelSupportsImages?: boolean;
}

/**
 * One compact icon for the conversation's Computer Use switch. Persistent Mode
 * is shelved and no longer reachable from the composer. The global Computer Use
 * setting remains the outer gate.
 */
export function SessionModesControl({
  sessionId,
  disabled,
}: {
  sessionId: string;
  disabled?: boolean;
}) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [computerUseBusy, setComputerUseBusy] = useState(false);

  const loadComputerUse = useCallback(() => {
    invokeCommand<SessionComputerUseState>("get_session_computer_use", { sessionId })
      .then((next) => {
        if (next && typeof next.enabled === "boolean")
          setComputerUse(next);
      })
      .catch(() => setComputerUse(null));
  }, [sessionId]);

  useEffect(() => {
    loadComputerUse();
    const onAgentEvent = (raw: Event) => {
      const detail = (raw as CustomEvent<{
        sessionId?: string;
        eventType?: string;
        payload?: Partial<SessionComputerUseState>;
      }>).detail;
      if (detail?.sessionId !== sessionId || !detail.payload)
        return;
      if (detail.eventType === "session_computer_use_changed") {
        const payload = detail.payload;
        setComputerUse({
          enabled: !!payload.enabled,
          globalEnabled: !!payload.globalEnabled,
          effective: !!payload.effective,
          modelSupportsImages: payload.modelSupportsImages,
        });
      }
    };
    const onFocus = () => loadComputerUse();
    const onGlobalChange = () => loadComputerUse();
    window.addEventListener("future:agent-event", onAgentEvent);
    window.addEventListener("focus", onFocus);
    window.addEventListener("future:computer-use-changed", onGlobalChange);
    return () => {
      window.removeEventListener("future:agent-event", onAgentEvent);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("future:computer-use-changed", onGlobalChange);
    };
  }, [loadComputerUse, sessionId]);

  const toggleComputerUse = async () => {
    if (!computerUse)
      return;
    setComputerUseBusy(true);
    try {
      const next = await invokeCommand<SessionComputerUseState>("set_session_computer_use", {
        sessionId,
        enabled: !computerUse.enabled,
      });
      if (next && typeof next.enabled === "boolean")
        setComputerUse(next);
    }
    finally {
      setComputerUseBusy(false);
    }
  };

  const showComputerUse = computerUse?.globalEnabled === true && computerUse?.modelSupportsImages !== false;
  if (!showComputerUse)
    return null;

  const computerUseOn = computerUse.effective === true;
  const computerUseStatus = !computerUse
    ? (zh ? "不可用" : "unavailable")
    : computerUseOn
      ? (zh ? "已开启" : "on")
      : (zh ? "已关闭" : "off");
  const computerUseTitle = computerUseOn
    ? (zh ? "此会话已启用 Computer Use；点击关闭" : "Computer Use is enabled for this session; click to turn off")
    : (zh ? "为此会话开启 Computer Use" : "Turn on Computer Use for this session");
  const computerUseHint = zh
    ? "开启后，助手可以查看屏幕并操作鼠标和键盘来完成任务；仅对当前会话生效。"
    : "When on, the assistant can view the screen and control the mouse and keyboard to complete tasks. Applies to this conversation only.";
  const triggerLabel = zh
    ? `会话模式：Computer Use ${computerUseStatus}`
    : `Session modes: Computer Use ${computerUseStatus}`;

  return (
    <span data-testid="session-modes">
      <SessionModesMenu
        disabled={disabled}
        label={zh ? "会话模式" : "Session modes"}
        triggerLabel={triggerLabel}
        computerUse={{
          title: "Computer Use",
          status: computerUseStatus,
          hint: computerUseHint,
          enabled: computerUse.enabled === true,
          effective: computerUseOn,
          busy: computerUseBusy,
          disabled,
          toggleLabel: computerUseTitle,
          onToggle: () => void toggleComputerUse(),
        }}
      />
    </span>
  );
}
