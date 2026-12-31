import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionModesMenu } from "../../../components/ui/SessionModesMenu";
import { invokeCommand } from "../../../integrations/tauri/invoke";
import { useBuildInfo } from "../../../integrations/tauri/useBuildInfo";
import { MULTI_AGENT_HIDDEN } from "../../../lib/featureFlags";
import { useAsyncResource } from "../../../lib/useAsyncResource";

interface MultiAgentState { enabled: boolean; available: boolean }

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
 * New-conversation mode: no agent session exists until the first message
 * creates one, so the switch edits a draft opt-in that the first prompt carries
 * to the session it creates (see `ComposerSendPayload.computerUseEnabled`).
 */
export interface DraftComputerUseState {
  multiAgentEnabled?: boolean;
  onMultiAgentChange?: (enabled: boolean) => void;
  enabled: boolean;
  /** Whether the selected model declares image input; Computer Use needs vision. */
  modelSupportsImages?: boolean;
  onChange: (enabled: boolean) => void;
}

/**
 * Multi-agent collaboration is independent of Computer Use and vision support.
 *
 * With `draft` instead of `sessionId` (the new-conversation screen) the switch
 * edits the caller's draft opt-in, and reads only the saved master switch —
 * never the status probe, which would launch the helper before the reader asked
 * for anything.
 */
export function SessionModesControl({
  sessionId,
  draft,
  disabled,
}: {
  sessionId?: string;
  draft?: DraftComputerUseState;
  disabled?: boolean;
}) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [sessionComputerUse, setSessionComputerUse] = useState<SessionComputerUseState | null>(null);
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  const draftMode = !sessionId && draft !== undefined;
  const build = useBuildInfo();
  // Collaboration is hidden every build for now; test builds keep its switch
  // when the held-back flag is off.
  const showMultiAgent = build.data?.isRelease === false && !MULTI_AGENT_HIDDEN;
  const [team, setTeam] = useState<MultiAgentState | null>(null);
  const [teamBusy, setTeamBusy] = useState(false);
  const [teamError, setTeamError] = useState(false);
  useEffect(() => {
    if (!sessionId || !showMultiAgent)
      return;
    let cancelled = false;
    invokeCommand<MultiAgentState>("session_multi_agent", { sessionId }).then((state) => {
      if (!cancelled)
        setTeam(state);
    }).catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [sessionId, showMultiAgent]);
  const showTeam = showMultiAgent && (sessionId ? team?.available === true : !!draft?.onMultiAgentChange);
  const teamOn = (sessionId ? team?.enabled : draft?.multiAgentEnabled) === true;
  const toggleTeam = async () => {
    if (!sessionId) {
      draft?.onMultiAgentChange?.(!teamOn);
      return;
    }
    setTeamBusy(true);
    setTeamError(false);
    try {
      setTeam(await invokeCommand<MultiAgentState>("session_multi_agent", { sessionId, enabled: !teamOn }));
    }
    catch {
      setTeamError(true);
    }
    finally {
      setTeamBusy(false);
    }
  };
  // A slow focus read must not undo a newer master-switch change.
  const { data: draftGlobalEnabled, reload: reloadDraft } = useAsyncResource(async () => {
    if (!draftMode)
      return null;
    const setting = await invokeCommand<{ enabled: boolean }>("get_computer_use_setting").catch(() => null);
    return setting?.enabled === true;
  }, [draftMode], null);

  const loadComputerUse = useCallback(() => {
    if (sessionId) {
      invokeCommand<SessionComputerUseState>("get_session_computer_use", { sessionId })
        .then((next) => {
          if (next && typeof next.enabled === "boolean")
            setSessionComputerUse(next);
        })
        .catch(() => setSessionComputerUse(null));
      return;
    }
    if (draftMode)
      reloadDraft();
  }, [draftMode, reloadDraft, sessionId]);

  useEffect(() => {
    if (sessionId)
      loadComputerUse();
    const onAgentEvent = (raw: Event) => {
      if (!sessionId)
        return;
      const detail = (raw as CustomEvent<{
        sessionId?: string;
        eventType?: string;
        payload?: Partial<SessionComputerUseState>;
      }>).detail;
      if (detail?.sessionId !== sessionId || !detail.payload)
        return;
      if (detail.eventType === "session_computer_use_changed") {
        const payload = detail.payload;
        setSessionComputerUse({
          enabled: !!payload.enabled,
          globalEnabled: !!payload.globalEnabled,
          effective: !!payload.effective,
          modelSupportsImages: payload.modelSupportsImages,
        });
      }
    };
    const onFocus = () => loadComputerUse();
    const onGlobalChange = () => loadComputerUse();
    if (sessionId)
      window.addEventListener("future:agent-event", onAgentEvent);
    window.addEventListener("focus", onFocus);
    window.addEventListener("future:computer-use-changed", onGlobalChange);
    return () => {
      if (sessionId)
        window.removeEventListener("future:agent-event", onAgentEvent);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("future:computer-use-changed", onGlobalChange);
    };
  }, [loadComputerUse, sessionId]);

  // In draft mode the opt-in and the model's capability come from the caller;
  // only the machine-wide switch is read here.
  const computerUse: SessionComputerUseState | null = sessionId
    ? sessionComputerUse
    : draft && draftGlobalEnabled !== null
      ? {
          enabled: draft.enabled,
          globalEnabled: draftGlobalEnabled,
          effective: draft.enabled && draftGlobalEnabled,
          modelSupportsImages: draft.modelSupportsImages,
        }
      : null;

  const toggleComputerUse = async () => {
    if (!computerUse)
      return;
    if (!sessionId) {
      draft?.onChange(!computerUse.enabled);
      return;
    }
    setComputerUseBusy(true);
    try {
      const next = await invokeCommand<SessionComputerUseState>("set_session_computer_use", {
        sessionId,
        enabled: !computerUse.enabled,
      });
      if (next && typeof next.enabled === "boolean")
        setSessionComputerUse(next);
    }
    finally {
      setComputerUseBusy(false);
    }
  };

  const showComputerUse = computerUse?.globalEnabled === true && computerUse?.modelSupportsImages !== false;
  // The first prompt reads the parent's draft, not this menu. Never send an
  // opt-in the reader can no longer see or turn off. Leave live sessions alone.
  useEffect(() => {
    if (draftMode && draft?.enabled && (draftGlobalEnabled === false || draft.modelSupportsImages === false))
      draft.onChange(false);
  }, [draft, draftMode, draftGlobalEnabled]);
  useEffect(() => {
    if (draftMode && !showMultiAgent && draft?.multiAgentEnabled)
      draft.onMultiAgentChange?.(false);
  }, [draft, draftMode, showMultiAgent]);
  if (!showComputerUse && !showTeam)
    return null;

  const computerUseOn = computerUse?.effective === true;
  const computerUseStatus = computerUseOn
    ? (zh ? "已开启" : "on")
    : (zh ? "已关闭" : "off");
  const computerUseTitle = computerUseOn
    ? (zh ? "此会话已启用 Computer Use；点击关闭" : "Computer Use is enabled for this session; click to turn off")
    : (zh ? "为此会话开启 Computer Use" : "Turn on Computer Use for this session");
  const computerUseHint = zh
    ? "开启后，助手可以查看屏幕并操作鼠标和键盘来完成任务；仅对当前会话生效。"
    : "When on, the assistant can view the screen and control the mouse and keyboard to complete tasks. Applies to this conversation only.";
  const teamTitle = zh ? "多智能体协作" : "Multi-agent collaboration";
  const teamStatus = teamOn ? (zh ? "已开启" : "on") : (zh ? "已关闭" : "off");
  const summary = [
    showTeam && `${teamTitle} ${teamStatus}`,
    showComputerUse && `Computer Use ${computerUseStatus}`,
  ].filter(Boolean).join(zh ? "，" : ", ");
  const triggerLabel = zh ? `会话模式：${summary}` : `Session modes: ${summary}`;

  return (
    <span data-testid="session-modes">
      <SessionModesMenu
        disabled={disabled}
        label={zh ? "会话模式" : "Session modes"}
        triggerLabel={triggerLabel}
        multiAgent={showTeam
          ? {
              title: teamTitle,
              status: teamStatus,
              hint: teamError
                ? (zh ? "设置未保存，请重试。" : "Could not save. Please try again.")
                : (zh ? "自动拆分任务，按需启动多个子智能体并行处理，由主会话检查并汇总结果。" : "Split tasks and start multiple sub-agents in parallel as needed. The main conversation checks and combines their results."),
              enabled: teamOn,
              effective: teamOn,
              busy: teamBusy,
              disabled,
              toggleLabel: zh ? `${teamOn ? "关闭" : "开启"}${teamTitle}` : `Turn ${teamOn ? "off" : "on"} ${teamTitle}`,
              onToggle: () => void toggleTeam(),
            }
          : undefined}
        computerUse={showComputerUse
          ? {
              title: "Computer Use",
              status: computerUseStatus,
              hint: computerUseHint,
              enabled: computerUse.enabled === true,
              effective: computerUseOn,
              busy: computerUseBusy,
              disabled,
              toggleLabel: computerUseTitle,
              onToggle: () => void toggleComputerUse(),
            }
          : undefined}
      />
    </span>
  );
}
