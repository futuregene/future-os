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
  rounds: number;
  spentMicros: number;
  wakeAtMs?: number;
  limits: { maxRounds: number; maxDurationMs: number };
  finishSummary?: string;
}

interface Snapshot {
  enabled: boolean;
  task?: Task | null;
}

/** Session-level Persistent Mode control: the server owns scheduling, this only reflects and steers it. */
export function PersistentControl({ sessionId, disabled }: { sessionId?: string; disabled?: boolean }) {
  const { i18n } = useTranslation("agent");
  const zh = i18n.language.startsWith("zh");
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    if (!sessionId)
      return;
    invokeCommand<Snapshot>("persistent_get", { sessionId }).then(setSnapshot).catch(() => setSnapshot(null));
  }, [sessionId]);
  useEffect(() => {
    load();
    const timer = window.setInterval(load, 5000);
    return () => window.clearInterval(timer);
  }, [load]);
  const control = async (input: Record<string, unknown>) => {
    if (!sessionId)
      return;
    setBusy(true);
    try {
      const next = await invokeCommand<{ task: Task }>("persistent_control", { sessionId, input });
      setSnapshot({ enabled: next.task.enabled, task: next.task });
    }
    finally {
      setBusy(false);
    }
  };
  if (!sessionId)
    return null;
  const task = snapshot?.task;
  const on = !!task && (task.phase === "active" || task.phase === "waiting") && task.enabled;
  const start = () => {
    const objective = window.prompt(zh ? "持续执行的目标" : "Objective for persistent execution", task?.objective ?? "");
    if (objective?.trim())
      void control({ action: "start", objective: objective.trim(), rootUserEntryId: "composer" });
  };
  return (
    <div className="pointer-events-auto mx-auto mb-1 flex w-full max-w-3xl items-center justify-end gap-1 text-xs text-muted-foreground">
      {task && task.phase !== "done" && task.phase !== "stopped" && (
        <span className="mr-auto truncate" title={task.objective}>
          ∞
          {" "}
          {task.phase === "waiting"
            ? (zh ? "等待中" : "waiting")
            : task.phase === "paused"
              ? (zh ? "已暂停" : "paused")
              : (zh ? "持续执行中" : "persistent")}
          {" · "}
          {task.rounds}
          /
          {task.limits.maxRounds}
          {" · "}
          {(task.spentMicros / 1_000_000).toFixed(2)}
          {" "}
          Credits
        </span>
      )}
      {on
        ? (
            <button type="button" disabled={busy} className="rounded px-1.5 py-0.5 hover:bg-muted" onClick={() => void control({ action: "pause", reason: "user_pause", expectedRevision: task?.revision })} title={zh ? "暂停" : "Pause"}>
              <Pause className="size-3.5" />
            </button>
          )
        : (
            <button type="button" disabled={disabled || busy} className="rounded px-1.5 py-0.5 hover:bg-muted" onClick={start} title={zh ? "开启持续执行" : "Start Persistent Mode"}>
              <InfinityIcon className="size-3.5" />
            </button>
          )}
      {task?.phase === "paused" && task.enabled && (
        <button type="button" disabled={busy} className="rounded px-1.5 py-0.5 hover:bg-muted" onClick={() => void control({ action: "resume", expectedRevision: task.revision })} title={zh ? "恢复" : "Resume"}>
          <Play className="size-3.5" />
        </button>
      )}
      {task && task.phase !== "done" && task.phase !== "stopped" && (
        <>
          <button type="button" disabled={busy} className="rounded px-1.5 py-0.5 hover:bg-muted" onClick={() => void control({ action: "off", expectedRevision: task.revision })} title={zh ? "关闭持续模式（本轮正常结束）" : "Turn mode off after this round"}>
            {zh ? "关闭" : "Off"}
          </button>
          <button type="button" disabled={busy} className="rounded px-1.5 py-0.5 hover:bg-muted" onClick={() => void control({ action: "stop", expectedRevision: task.revision })} title={zh ? "停止任务" : "Stop task"}>
            <Square className="size-3" />
          </button>
        </>
      )}
      {task?.phase === "done" && <span className="mr-auto">{zh ? "持续任务已完成" : "Persistent task complete"}</span>}
    </div>
  );
}
