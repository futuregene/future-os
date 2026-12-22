import type { RemotePeer } from "./remotePeerClient";
import { Infinity as InfinityIcon, Pause, Play, Square } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { SelectMenu, SelectMenuItem } from "../../components/ui/SelectMenu";
import { requestRemotePeer } from "./remotePeerClient";

type Phase = "active" | "waiting" | "paused" | "done" | "stopped";
interface Task {
  revision: number;
  phase: Phase;
  enabled: boolean;
  objective: string;
  progress?: string;
  rounds: number;
  spentMicros: number;
  wakeAtMs?: number;
  pauseReason?: string;
  limits: { maxRounds: number; maxDurationMs: number; maxCreditsMicros?: number | null };
}
interface Snapshot { enabled: boolean; task?: Task | null }

/**
 * Persistent Mode on a paired desktop. The host owns all scheduling; this
 * control only reads authoritative state and sends explicit actions.
 */
export function RemotePersistentControl({
  desktopId,
  disabled,
  getDraft,
  peer,
  sessionId,
}: {
  desktopId: string;
  disabled?: boolean;
  getDraft?: () => string;
  peer: RemotePeer | undefined;
  sessionId: string;
}) {
  const { t } = useTranslation("remotePeer");
  const supported = peer?.features.includes("persistent_v1") === true;
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const generationRef = useRef(0);

  const load = useCallback(() => {
    if (!supported || !peer?.connected || !sessionId)
      return;
    const current = ++generationRef.current;
    void requestRemotePeer<Snapshot>(desktopId, { type: "get_persistent", sessionId }, "list")
      .then((next) => {
        if (current === generationRef.current)
          setSnapshot(next);
      })
      .catch(() => {
        if (current === generationRef.current)
          setSnapshot(null);
      });
  }, [desktopId, peer?.connected, sessionId, supported]);

  useEffect(() => {
    load();
    const onFocus = () => load();
    window.addEventListener("focus", onFocus);
    return () => {
      generationRef.current += 1;
      window.removeEventListener("focus", onFocus);
    };
  }, [load]);

  if (!supported || !sessionId)
    return null;

  const task = snapshot?.task;
  const on = !!task && (task.phase === "active" || task.phase === "waiting") && task.enabled;
  const paused = task?.phase === "paused" && task.enabled;
  const resumable = task?.phase === "paused" && !task.enabled;

  const control = async (input: Record<string, unknown>) => {
    setBusy(true);
    try {
      const next = await requestRemotePeer<{ task: Task }>(desktopId, { type: "persistent_control", sessionId, persistent: input }, "list");
      setSnapshot({ enabled: next.task.enabled, task: next.task });
      setOpen(false);
    }
    finally {
      setBusy(false);
    }
  };

  const start = () => {
    const draft = getDraft?.().trim() ?? "";
    const fallback = draft || task?.objective || "";
    const objective = fallback || window.prompt(t("persistentObjective"), "");
    if (!objective?.trim())
      return;
    const action = resumable && objective.trim() === task?.objective.trim() ? "resume" : "start";
    void control({
      action,
      ...(action === "start" ? { objective: objective.trim(), rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
  };

  const label = task?.phase === "waiting"
    ? t("persistentWaiting")
    : task?.phase === "paused"
      ? t("persistentPaused")
      : t("persistentActive");

  return (
    <SelectMenu
      align="left"
      open={open}
      onDismiss={() => setOpen(false)}
      panelClassName="w-72 overflow-hidden"
      trigger={(
        <button
          aria-label={t("persistentTitle")}
          className="inline-flex h-7 max-w-40 min-w-0 items-center gap-1 rounded-md px-2 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:opacity-40"
          disabled={disabled || busy}
          onClick={() => setOpen(value => !value)}
          title={task ? `${label} · ${task.rounds}/${task.limits.maxRounds}` : t("persistentTitle")}
          type="button"
        >
          <InfinityIcon className="size-3.5 shrink-0" />
          {task && task.phase !== "done" && task.phase !== "stopped" && (
            <span className="truncate">
              {label}
              {" "}
              {task.rounds}
              /
              {task.limits.maxRounds}
            </span>
          )}
        </button>
      )}
    >
      {task && task.phase !== "done" && task.phase !== "stopped" && (
        <div className="space-y-1 border-b border-border px-3 py-2 text-xs">
          <div className="line-clamp-2 font-medium text-ink" title={task.objective}>{task.objective}</div>
          {task.progress && <div className="line-clamp-2 text-ink-muted">{task.progress}</div>}
          <div className="text-ink-muted">
            {(task.spentMicros / 1_000_000).toFixed(2)}
            {" Credits"}
            {task.wakeAtMs !== undefined && ` · ${new Date(task.wakeAtMs).toLocaleTimeString()}`}
          </div>
          {task.pauseReason && (
            <div className="text-ink-muted">
              {t("persistentPausedReason", { reason: task.pauseReason })}
            </div>
          )}
        </div>
      )}
      {on && (
        <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void control({ action: "pause", reason: "user_pause", expectedRevision: task?.revision })}>
          <Pause className="size-3.5" />
          {t("persistentPause")}
        </SelectMenuItem>
      )}
      {paused && (
        <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void control({ action: "resume", expectedRevision: task?.revision })}>
          <Play className="size-3.5" />
          {t("persistentResume")}
        </SelectMenuItem>
      )}
      {(!task || resumable || (task.phase !== "done" && task.phase !== "stopped")) && (
        <SelectMenuItem className="py-1.5" selected={false} onSelect={start}>
          <InfinityIcon className="size-3.5" />
          {resumable ? t("persistentResume") : t("persistentStart")}
        </SelectMenuItem>
      )}
      {task && task.phase !== "done" && task.phase !== "stopped" && (
        <>
          <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void control({ action: "off", expectedRevision: task.revision })}>
            {t("persistentOff")}
          </SelectMenuItem>
          <SelectMenuItem className="py-1.5" selected={false} onSelect={() => void control({ action: "stop", expectedRevision: task.revision })}>
            <Square className="size-3" />
            {t("persistentStop")}
          </SelectMenuItem>
        </>
      )}
      {task?.phase === "done" && (
        <div className="px-3 py-2 text-xs text-ink-muted">{t("persistentDone")}</div>
      )}
    </SelectMenu>
  );
}
