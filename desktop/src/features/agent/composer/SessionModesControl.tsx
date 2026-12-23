import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionModesMenu } from "../../../components/ui/SessionModesMenu";
import { invokeCommand } from "../../../integrations/tauri/invoke";

type Phase = "active" | "waiting" | "paused" | "done" | "stopped";
interface Task {
  id: string;
  revision: number;
  generation: number;
  phase: Phase;
  enabled: boolean;
  objective: string;
  clarification?: string;
  progress?: string;
  rounds: number;
  spentMicros: number;
  reservedMicros?: number;
  softLimitWarned?: boolean;
  wakeAtMs?: number;
  pauseReason?: string;
  limits: { maxRounds: number; maxDurationMs: number; maxCreditsMicros?: number | null; softCreditLimitMicros?: number | null };
  finishSummary?: string;
}
interface PersistentSnapshot { enabled: boolean; task?: Task | null }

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
 * One compact icon for the conversation's execution modes: Persistent Mode and
 * Computer Use. Both are plain switches; stopping the session turns Persistent
 * Mode off server-side. The global Computer Use setting remains the outer gate.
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
  const [persistent, setPersistent] = useState<PersistentSnapshot | null>(null);
  const [persistentBusy, setPersistentBusy] = useState(false);
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [computerUseBusy, setComputerUseBusy] = useState(false);

  const loadPersistent = useCallback(() => {
    invokeCommand<PersistentSnapshot>("persistent_get", { sessionId })
      .then(setPersistent)
      .catch(() => setPersistent(null));
  }, [sessionId]);

  const loadComputerUse = useCallback(() => {
    invokeCommand<SessionComputerUseState>("get_session_computer_use", { sessionId })
      .then((next) => {
        if (next && typeof next.enabled === "boolean")
          setComputerUse(next);
      })
      .catch(() => setComputerUse(null));
  }, [sessionId]);

  useEffect(() => {
    loadPersistent();
    loadComputerUse();
    const onAgentEvent = (raw: Event) => {
      const detail = (raw as CustomEvent<{
        sessionId?: string;
        eventType?: string;
        payload?: PersistentSnapshot | Partial<SessionComputerUseState>;
      }>).detail;
      if (detail?.sessionId !== sessionId || !detail.payload)
        return;
      if (detail.eventType === "persistent_changed")
        setPersistent(detail.payload as PersistentSnapshot);
      if (detail.eventType === "session_computer_use_changed") {
        const payload = detail.payload as Partial<SessionComputerUseState>;
        setComputerUse({
          enabled: !!payload.enabled,
          globalEnabled: !!payload.globalEnabled,
          effective: !!payload.effective,
          modelSupportsImages: payload.modelSupportsImages,
        });
      }
    };
    const onFocus = () => {
      loadPersistent();
      loadComputerUse();
    };
    const onGlobalChange = () => loadComputerUse();
    window.addEventListener("future:agent-event", onAgentEvent);
    window.addEventListener("focus", onFocus);
    window.addEventListener("future:computer-use-changed", onGlobalChange);
    return () => {
      window.removeEventListener("future:agent-event", onAgentEvent);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("future:computer-use-changed", onGlobalChange);
    };
  }, [loadComputerUse, loadPersistent, sessionId]);

  const controlPersistent = async (input: Record<string, unknown>) => {
    setPersistentBusy(true);
    try {
      const next = await invokeCommand<{ task: Task }>("persistent_control", { sessionId, input });
      setPersistent({ enabled: next.task.enabled, task: next.task });
      return next.task;
    }
    finally {
      setPersistentBusy(false);
    }
  };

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

  const task = persistent?.task;
  const persistentOn = !!task
    && (task.phase === "active" || task.phase === "waiting")
    && task.enabled;
  const paused = task?.phase === "paused" && task.enabled;
  const resumable = task?.phase === "paused" && !task.enabled;
  const taskShowing = !!task && task.phase !== "done" && task.phase !== "stopped";
  const awaitingObjective = persistentOn && !task?.objective?.trim();
  const clarification = task?.clarification;
  const startPersistent = () => void controlPersistent({
    action: "start",
    rootUserEntryId: "composer",
    expectedRevision: task?.revision,
  });
  const resumePersistent = () => void controlPersistent({ action: "resume", expectedRevision: task?.revision });
  const phaseLabel = awaitingObjective
    ? clarification
      ? (zh ? "等待回答" : "needs answer")
      : (zh ? "等待目标" : "awaiting goal")
    : task?.phase === "waiting"
      ? (zh ? "等待中" : "waiting")
      : task?.phase === "paused"
        ? (zh ? "已暂停" : "paused")
        : (zh ? "持续执行中" : "persistent");
  const persistentStatus = taskShowing
    ? `${phaseLabel} · ${task?.rounds}/${task?.limits.maxRounds}`
    : task?.phase === "done"
      ? (zh ? "已完成" : "complete")
      : (zh ? "未开启" : "off");

  const showComputerUse = computerUse?.globalEnabled === true && computerUse?.modelSupportsImages !== false;
  const computerUseOn = computerUse?.effective === true;
  const computerUseStatus = !computerUse
    ? (zh ? "不可用" : "unavailable")
    : computerUseOn
      ? (zh ? "已开启" : "on")
      : (zh ? "已关闭" : "off");
  const computerUseTitle = !computerUse
    ? (zh ? "此会话的 Computer Use 开关" : "Computer Use for this session")
    : computerUseOn
      ? (zh ? "此会话已启用 Computer Use；点击关闭" : "Computer Use is enabled for this session; click to turn off")
      : (zh ? "为此会话开启 Computer Use" : "Turn on Computer Use for this session");
  const computerUseHint = zh
    ? "开启后，助手可以查看屏幕并操作鼠标和键盘来完成任务；仅对当前会话生效。"
    : "When on, the assistant can view the screen and control the mouse and keyboard to complete tasks. Applies to this conversation only.";

  const triggerLabel = showComputerUse
    ? zh
      ? `会话模式：持续执行${persistentStatus}，Computer Use ${computerUseStatus}`
      : `Session modes: Persistent ${persistentStatus}, Computer Use ${computerUseStatus}`
    : zh
      ? `会话模式：持续执行${persistentStatus}`
      : `Session modes: Persistent ${persistentStatus}`;

  return (
    <span data-testid="session-modes">
      <SessionModesMenu
        disabled={disabled}
        label={zh ? "会话模式" : "Session modes"}
        triggerLabel={triggerLabel}
        persistent={{
          title: zh ? "持续执行" : "Persistent Mode",
          status: persistentStatus,
          active: persistentOn,
          paused,
          resumable,
          running: taskShowing,
          busy: persistentBusy,
          objective: task?.objective,
          hint: awaitingObjective
            ? clarification
              ? (zh ? "在对话中回答澄清问题" : "Answer the clarification in the chat")
              : (zh ? "发消息后，助手会根据对话自动确定目标" : "After you send a message, the assistant will infer the goal from the conversation.")
            : undefined,
          tip: zh
            ? "开启后，助手会围绕一个目标连续做多轮，直到完成、需要你决定或达到上限。适合步骤多、需要反复验证的任务。"
            : "When on, the assistant keeps working toward one goal over multiple rounds until it's done, needs your decision, or hits a limit. Best for multi-step tasks that need repeated checks.",
          progress: task?.progress,
          meta: taskShowing
            ? `${(task.spentMicros / 1_000_000).toFixed(2)} Credits${task.reservedMicros ? ` + ${(task.reservedMicros / 1_000_000).toFixed(2)} reserved` : ""}${typeof task.limits.maxCreditsMicros === "number" ? ` / ${(task.limits.maxCreditsMicros / 1_000_000).toFixed(2)}` : ""}${task.softLimitWarned ? " · soft limit" : ""}${task.wakeAtMs !== undefined ? ` · ${new Date(task.wakeAtMs).toLocaleTimeString()}` : ""}`
            : undefined,
          pauseReason: task?.pauseReason ? (zh ? `暂停原因：${task.pauseReason}` : `Paused: ${task.pauseReason}`) : undefined,
          startLabel: zh ? "开启持续执行" : "Start Persistent Mode",
          resumeLabel: zh ? "恢复" : "Resume",
          offLabel: zh ? "关闭持续模式（本轮正常结束）" : "Turn mode off after this round",
          startDisabled: disabled,
          onStart: startPersistent,
          onResume: resumePersistent,
          onOff: () => void controlPersistent({ action: "off", expectedRevision: task?.revision }),
        }}
        computerUse={showComputerUse
          ? {
              title: "Computer Use",
              status: computerUseStatus,
              hint: computerUseHint,
              enabled: computerUse?.enabled === true,
              effective: computerUseOn,
              busy: computerUseBusy,
              disabled: !computerUse || disabled,
              toggleLabel: computerUseTitle,
              onToggle: () => void toggleComputerUse(),
            }
          : undefined}
      />
    </span>
  );
}
