import type { ReactNode } from "react";
import { Infinity as InfinityIcon, Pause, Play, Square } from "lucide-react";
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
  limits: { maxRounds: number; maxDurationMs: number; maxCreditsMicros?: number };
  finishSummary?: string;
}
interface Snapshot { enabled: boolean; task?: Task | null }

/**
 * Session-level Persistent Mode control. The server owns scheduling and state;
 * this surface reflects authoritative snapshots and sends explicit actions.
 */
export function PersistentControl({
  sessionId,
  disabled,
  getDraft,
  companion,
}: {
  sessionId: string;
  disabled?: boolean;
  getDraft?: () => string;
  /** Optional session-level control rendered in the same composer row. */
  companion?: ReactNode;
}) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const load = useCallback(() => {
    invokeCommand<Snapshot>("persistent_get", { sessionId })
      .then(setSnapshot)
      .catch(() => setSnapshot(null));
  }, [sessionId]);

  useEffect(() => {
    load();
    const onEvent = (raw: Event) => {
      const detail = (raw as CustomEvent<{
        sessionId?: string;
        eventType?: string;
        payload?: Snapshot;
      }>).detail;
      if (detail?.eventType === "persistent_changed" && detail.sessionId === sessionId && detail.payload)
        setSnapshot(detail.payload);
    };
    const onFocus = () => load();
    window.addEventListener("future:agent-event", onEvent);
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener("future:agent-event", onEvent);
      window.removeEventListener("focus", onFocus);
    };
  }, [load, sessionId]);

  const control = async (input: Record<string, unknown>) => {
    setBusy(true);
    try {
      const next = await invokeCommand<{ task: Task }>("persistent_control", { sessionId, input });
      setSnapshot({ enabled: next.task.enabled, task: next.task });
    }
    finally {
      setBusy(false);
    }
  };
  const task = snapshot?.task;
  const on = !!task && (task.phase === "active" || task.phase === "waiting") && task.enabled;
  const paused = task?.phase === "paused" && task.enabled;
  const resumable = task?.phase === "paused" && !task.enabled;
  const start = () => {
    const draft = getDraft?.().trim() ?? "";
    const fallback = draft || task?.objective || "";
    const objective = fallback || window.prompt(zh ? "持续执行的目标" : "Objective for persistent execution", "");
    if (!objective?.trim())
      return;
    const action = resumable && objective.trim() === task?.objective.trim() ? "resume" : "start";
    void control({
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
  const details = expanded && task && (
    <div className="mx-auto mb-1 w-full max-w-3xl rounded border border-border bg-background p-2 text-xs text-muted-foreground">
      <div className="truncate" title={task.objective}>{task.objective}</div>
      {task.progress && <div className="mt-1 whitespace-pre-wrap">{task.progress}</div>}
      <div className="mt-1">
        {(task.spentMicros / 1_000_000).toFixed(2)}
        {" "}
        Credits
        {task.limits.maxCreditsMicros !== undefined && ` / ${(task.limits.maxCreditsMicros / 1_000_000).toFixed(2)}`}
        {task.wakeAtMs !== undefined && ` · ${new Date(task.wakeAtMs).toLocaleTimeString()}`}
      </div>
    </div>
  );
  return (
    <>
      {details}
      <div className="pointer-events-auto mx-auto mb-1 flex w-full max-w-3xl items-center justify-end gap-1 text-xs text-muted-foreground">
        {task && task.phase !== "done" && task.phase !== "stopped" && (
          <button
            type="button"
            className="mr-auto truncate hover:underline"
            onClick={() => setExpanded(value => !value)}
            title={zh ? "查看持续任务详情" : "Show persistent task details"}
          >
            ∞
            {" "}
            {phaseLabel}
            {" · "}
            {task.rounds}
            /
            {task.limits.maxRounds}
            {" · "}
            {(task.spentMicros / 1_000_000).toFixed(2)}
            {" Credits"}
          </button>
        )}
        {companion}
        {on
          ? (
              <button
                type="button"
                disabled={busy}
                aria-label={zh ? "暂停" : "Pause"}
                className="rounded px-1.5 py-0.5 hover:bg-muted"
                onClick={() => void control({ action: "pause", reason: "user_pause", expectedRevision: task?.revision })}
                title={zh ? "暂停" : "Pause"}
              >
                <Pause className="size-3.5" />
              </button>
            )
          : paused
            ? (
                <button
                  type="button"
                  disabled={busy}
                  aria-label={zh ? "恢复" : "Resume"}
                  className="rounded px-1.5 py-0.5 hover:bg-muted"
                  onClick={() => void control({ action: "resume", expectedRevision: task.revision })}
                  title={zh ? "恢复" : "Resume"}
                >
                  <Play className="size-3.5" />
                </button>
              )
            : (
                <button
                  type="button"
                  disabled={disabled || busy}
                  aria-label={zh ? "开启持续执行" : "Start Persistent Mode"}
                  className="rounded px-1.5 py-0.5 hover:bg-muted"
                  onClick={start}
                  title={zh ? "开启持续执行" : "Start Persistent Mode"}
                >
                  <InfinityIcon className="size-3.5" />
                </button>
              )}
        {task && task.phase !== "done" && task.phase !== "stopped" && (
          <>
            <button
              type="button"
              disabled={busy}
              className="rounded px-1.5 py-0.5 hover:bg-muted"
              onClick={() => void control({ action: "off", expectedRevision: task.revision })}
              title={zh ? "关闭持续模式（本轮正常结束）" : "Turn mode off after this round"}
            >
              {zh ? "关闭" : "Off"}
            </button>
            <button
              type="button"
              disabled={busy}
              aria-label={zh ? "停止任务" : "Stop task"}
              className="rounded px-1.5 py-0.5 hover:bg-muted"
              onClick={() => void control({ action: "stop", expectedRevision: task.revision })}
              title={zh ? "停止任务" : "Stop task"}
            >
              <Square className="size-3" />
            </button>
          </>
        )}
        {task?.phase === "done" && <span className="mr-auto">{zh ? "持续任务已完成" : "Persistent task complete"}</span>}
      </div>
    </>
  );
}
