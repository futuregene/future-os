import { MousePointer2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invokeCommand } from "../../../integrations/tauri/invoke";

export interface SessionComputerUseState {
  /** This conversation's opt-in. */
  enabled: boolean;
  /** Master `computerUse.enabled` setting. */
  globalEnabled: boolean;
  /** True only when both switches are on. */
  effective: boolean;
}

/**
 * Session-level Computer Use opt-in, paired with PersistentControl in the
 * composer. The global setting stays the master switch: this session can use
 * Computer Use only while both are enabled, so turning the global switch on
 * does not inject the tool schema and prompt into every other conversation.
 */
export function SessionComputerUseControl({
  sessionId,
  disabled,
}: {
  sessionId: string;
  disabled?: boolean;
}) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [state, setState] = useState<SessionComputerUseState | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    invokeCommand<SessionComputerUseState>("get_session_computer_use", { sessionId })
      .then((next) => {
        if (next && typeof next.enabled === "boolean")
          setState(next);
      })
      .catch(() => setState(null));
  }, [sessionId]);

  useEffect(() => {
    load();
    const onEvent = (raw: Event) => {
      const detail = (raw as CustomEvent<{
        sessionId?: string;
        eventType?: string;
        payload?: Partial<SessionComputerUseState>;
      }>).detail;
      if (
        detail?.eventType === "session_computer_use_changed"
        && detail.sessionId === sessionId
        && detail.payload
      ) {
        setState({
          enabled: !!detail.payload.enabled,
          globalEnabled: !!detail.payload.globalEnabled,
          effective: !!detail.payload.effective,
        });
      }
    };
    const onFocus = () => load();
    const onGlobalChange = () => load();
    window.addEventListener("future:agent-event", onEvent);
    window.addEventListener("focus", onFocus);
    window.addEventListener("future:computer-use-changed", onGlobalChange);
    return () => {
      window.removeEventListener("future:agent-event", onEvent);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("future:computer-use-changed", onGlobalChange);
    };
  }, [load, sessionId]);

  const toggle = async () => {
    if (!state)
      return;
    setBusy(true);
    try {
      const next = await invokeCommand<SessionComputerUseState>("set_session_computer_use", {
        sessionId,
        enabled: !state.enabled,
      });
      if (next && typeof next.enabled === "boolean")
        setState(next);
    }
    finally {
      setBusy(false);
    }
  };

  const on = state?.effective === true;
  const pendingGlobal = state?.enabled === true && state.globalEnabled === false;
  const label = !state
    ? "Computer Use"
    : on
      ? (zh ? "Computer Use 已开启" : "Computer Use on")
      : pendingGlobal
        ? (zh ? "Computer Use（待全局开启）" : "Computer Use (global off)")
        : (zh ? "Computer Use 已关闭" : "Computer Use off");
  const title = !state
    ? (zh ? "此会话的 Computer Use 开关" : "Computer Use for this session")
    : on
      ? (zh ? "此会话已启用 Computer Use；点击关闭" : "Computer Use is enabled for this session; click to turn off")
      : pendingGlobal
        ? (zh ? "此会话已开启，但全局 Computer Use 开关未开启，当前不会生效" : "Enabled for this session, but the global Computer Use switch is off, so it is not active yet")
        : (zh ? "为此会话开启 Computer Use（还需全局开关也开启）" : "Turn on Computer Use for this session (the global switch must also be on)");

  return (
    <button
      type="button"
      disabled={!state || disabled || busy}
      aria-pressed={state?.enabled === true}
      aria-label={title}
      title={title}
      onClick={() => void toggle()}
      className={`flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-muted ${on ? "text-primary" : ""}`}
    >
      <MousePointer2 className="size-3.5" />
      <span>{label}</span>
    </button>
  );
}
