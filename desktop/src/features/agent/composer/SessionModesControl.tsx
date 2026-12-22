import { Infinity as InfinityIcon, MousePointer2, Pause, Play, Square } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invokeCommand } from "../../../integrations/tauri/invoke";

type Phase = "active" | "waiting" | "paused" | "done" | "stopped";
interface Task {
  id: string;
  revision: number;
  generation: number;
  phase: Phase;
  enabled: boolean;
  objective: string;
  progress?: string;
  rounds: number;
  spentMicros: number;
  wakeAtMs?: number;
  limits: { maxRounds: number; maxDurationMs: number; maxCreditsMicros?: number | null };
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
}

/**
 * The session's two execution modes in one composer control: Persistent Mode
 * and Computer Use. They live together so the row stays compact and the
 * per-conversation toggles are read as one place; the global Computer Use
 * setting remains the outer gate.
 */
export function SessionModesControl({
  sessionId,
  disabled,
  getDraft,
}: {
  sessionId: string;
  disabled?: boolean;
  getDraft?: () => string;
}) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [persistent, setPersistent] = useState<PersistentSnapshot | null>(null);
  const [persistentBusy, setPersistentBusy] = useState(false);
  const [expanded, setExpanded] = useState(false);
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
  const startPersistent = () => {
    const draft = getDraft?.().trim() ?? "";
    const fallback = draft || task?.objective || "";
    const objective = fallback || window.prompt(zh ? "持续执行的目标" : "Objective for persistent execution", "");
    if (!objective?.trim())
      return;
    const action = resumable && objective.trim() === task?.objective.trim() ? "resume" : "start";
    void controlPersistent({
      action,
      ...(action === "start" ? { objective: objective.trim(), rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
  };
  const phaseLabel = task?.phase === "waiting"
    ? (zh ? "等待中" : "waiting")
    : task?.phase === "paused"
      ? (zh ? "已暂停" : "paused")
      : (zh ? "持续执行中" : "persistent");

  const computerUseOn = computerUse?.effective === true;
  const computerUsePendingGlobal = computerUse?.enabled === true && computerUse.globalEnabled === false;
  const computerUseStatus = !computerUse
    ? ""
    : computerUseOn
      ? (zh ? "已开启" : "on")
      : computerUsePendingGlobal
        ? (zh ? "待全局开启" : "global off")
        : (zh ? "已关闭" : "off");
  const computerUseTitle = !computerUse
    ? (zh ? "此会话的 Computer Use 开关" : "Computer Use for this session")
    : computerUseOn
      ? (zh ? "此会话已启用 Computer Use；点击关闭" : "Computer Use is enabled for this session; click to turn off")
      : computerUsePendingGlobal
        ? (zh ? "此会话已开启，但全局 Computer Use 开关未开启，当前不会生效" : "Enabled for this session, but the global Computer Use switch is off, so it is not active yet")
        : (zh ? "为此会话开启 Computer Use（还需全局开关也开启）" : "Turn on Computer Use for this session (the global switch must also be on)");

  const iconButton = "inline-flex size-6 shrink-0 items-center justify-center rounded text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-40";

  return (
    <div
      className="relative inline-flex h-7 min-w-0 shrink-0 items-center gap-0.5 rounded-md border border-line-soft bg-surface p-0.5 text-xs text-ink-soft"
      data-testid="session-modes"
    >
      {expanded && task && (
        <div className="absolute bottom-full left-0 z-40 mb-1.5 w-72 rounded-lg border border-line-soft bg-surface p-2 text-xs text-ink-muted shadow-panel">
          <div className="truncate font-medium text-ink" title={task.objective}>{task.objective}</div>
          {task.progress && <div className="mt-1 whitespace-pre-wrap">{task.progress}</div>}
          <div className="mt-1">
            {(task.spentMicros / 1_000_000).toFixed(2)}
            {" "}
            Credits
            {typeof task.limits.maxCreditsMicros === "number" && ` / ${(task.limits.maxCreditsMicros / 1_000_000).toFixed(2)}`}
            {task.wakeAtMs !== undefined && ` · ${new Date(task.wakeAtMs).toLocaleTimeString()}`}
          </div>
          {taskShowing && (
            <button
              type="button"
              disabled={persistentBusy}
              className="mt-2 rounded px-1.5 py-0.5 text-ink-soft hover:bg-surface-subtle hover:text-ink disabled:opacity-40"
              onClick={() => void controlPersistent({ action: "off", expectedRevision: task.revision })}
              title={zh ? "关闭持续模式（本轮正常结束）" : "Turn mode off after this round"}
            >
              {zh ? "关闭持续模式（本轮正常结束）" : "Turn off Persistent Mode after this round"}
            </button>
          )}
        </div>
      )}

      {taskShowing
        ? (
            <>
              <button
                type="button"
                className="inline-flex h-6 min-w-0 items-center gap-1 rounded px-1.5 font-medium whitespace-nowrap transition-colors hover:bg-surface-subtle hover:text-ink"
                onClick={() => setExpanded(value => !value)}
                title={zh ? "查看持续任务详情" : "Show persistent task details"}
              >
                <InfinityIcon className={`size-3.5 shrink-0 ${persistentOn ? "text-primary" : ""}`} />
                <span className={persistentOn ? "text-primary" : ""}>{phaseLabel}</span>
                <span className="hidden lg:inline text-ink-muted">
                  ·
                  {" "}
                  {task.rounds}
                  /
                  {task.limits.maxRounds}
                </span>
              </button>
              {persistentOn
                ? (
                    <button
                      type="button"
                      disabled={persistentBusy}
                      aria-label={zh ? "暂停" : "Pause"}
                      className={iconButton}
                      onClick={() => void controlPersistent({ action: "pause", reason: "user_pause", expectedRevision: task?.revision })}
                      title={zh ? "暂停" : "Pause"}
                    >
                      <Pause className="size-3.5" />
                    </button>
                  )
                : paused
                  ? (
                      <button
                        type="button"
                        disabled={persistentBusy}
                        aria-label={zh ? "恢复" : "Resume"}
                        className={iconButton}
                        onClick={() => void controlPersistent({ action: "resume", expectedRevision: task.revision })}
                        title={zh ? "恢复" : "Resume"}
                      >
                        <Play className="size-3.5" />
                      </button>
                    )
                  : resumable
                    ? (
                        <button
                          type="button"
                          disabled={persistentBusy}
                          aria-label={zh ? "恢复" : "Resume"}
                          className={iconButton}
                          onClick={startPersistent}
                          title={zh ? "恢复" : "Resume"}
                        >
                          <Play className="size-3.5" />
                        </button>
                      )
                    : null}
              <button
                type="button"
                disabled={persistentBusy}
                aria-label={zh ? "停止任务" : "Stop task"}
                className={iconButton}
                onClick={() => void controlPersistent({ action: "stop", expectedRevision: task.revision })}
                title={zh ? "停止任务" : "Stop task"}
              >
                <Square className="size-3" />
              </button>
            </>
          )
        : (
            <>
              <button
                type="button"
                disabled={disabled || persistentBusy}
                aria-label={zh ? "开启持续执行" : "Start Persistent Mode"}
                className="inline-flex h-6 min-w-0 items-center gap-1 rounded px-1.5 whitespace-nowrap transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-40"
                onClick={startPersistent}
                title={zh ? "开启持续执行" : "Start Persistent Mode"}
              >
                <InfinityIcon className="size-3.5 shrink-0" />
                {task?.phase === "done"
                  ? <span className="hidden sm:inline">{zh ? "持续任务已完成" : "Persistent complete"}</span>
                  : <span className="hidden sm:inline">{zh ? "持续执行" : "Persistent"}</span>}
              </button>
            </>
          )}

      <span aria-hidden="true" className="mx-0.5 h-3.5 w-px shrink-0 bg-line-soft" />

      <button
        type="button"
        disabled={!computerUse || disabled || computerUseBusy}
        aria-pressed={computerUse?.enabled === true}
        aria-label={computerUseTitle}
        title={computerUseTitle}
        onClick={() => void toggleComputerUse()}
        className={`inline-flex h-6 min-w-0 items-center gap-1 rounded px-1.5 whitespace-nowrap transition-colors hover:bg-surface-subtle disabled:cursor-not-allowed disabled:opacity-40 ${computerUseOn ? "text-primary" : ""}`}
      >
        <MousePointer2 className="size-3.5 shrink-0" />
        <span>Computer Use</span>
        {computerUseStatus && <span className="hidden md:inline">{computerUseStatus}</span>}
      </button>
    </div>
  );
}
