import type { SessionComputerUseState } from "../agent/composer/SessionModesControl";
import type { RemotePeer } from "./remotePeerClient";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { SessionModesMenu } from "../../components/ui/SessionModesMenu";
import { requestRemotePeer } from "./remotePeerClient";

type Phase = "active" | "waiting" | "paused" | "done" | "stopped";
interface Task {
  revision: number;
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
}
interface Snapshot { enabled: boolean; task?: Task | null }

/**
 * The paired desktop's two execution modes behind one compact icon: Persistent
 * Mode and Computer Use. The host owns authoritative state and scheduling; this
 * control only reads snapshots and sends explicit actions.
 */
export function RemoteSessionModesControl({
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
  const persistentSupported = peer?.features.includes("persistent_v1") === true;
  const computerUseSupported = peer?.features.includes("computer_use_v1") === true;
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [persistentBusy, setPersistentBusy] = useState(false);
  const [clarificationDraft, setClarificationDraft] = useState<{ question: string; answer: string } | null>(null);
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  const generationRef = useRef(0);

  const loadPersistent = useCallback(() => {
    if (!persistentSupported || !peer?.connected || !sessionId)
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
  }, [desktopId, peer?.connected, persistentSupported, sessionId]);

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
    loadPersistent();
    loadComputerUse();
    const onFocus = () => {
      loadPersistent();
      loadComputerUse();
    };
    window.addEventListener("focus", onFocus);
    return () => {
      generationRef.current += 1;
      window.removeEventListener("focus", onFocus);
    };
  }, [loadComputerUse, loadPersistent]);

  if ((!persistentSupported && !computerUseSupported) || !sessionId)
    return null;

  const task = snapshot?.task;
  const on = !!task && (task.phase === "active" || task.phase === "waiting") && task.enabled;
  const paused = task?.phase === "paused" && task.enabled;
  const resumable = task?.phase === "paused" && !task.enabled;
  const taskShowing = !!task && task.phase !== "done" && task.phase !== "stopped";
  const awaitingObjective = taskShowing && !task?.objective?.trim();
  const clarification = task?.clarification;
  const clarificationAnswer = clarification && clarificationDraft?.question === clarification
    ? clarificationDraft.answer
    : "";
  const setClarificationAnswer = (answer: string) => {
    if (clarification)
      setClarificationDraft({ question: clarification, answer });
  };

  const controlPersistent = async (input: Record<string, unknown>) => {
    setPersistentBusy(true);
    try {
      const next = await requestRemotePeer<{ task: Task }>(
        desktopId,
        { type: "persistent_control", sessionId, persistent: input },
        "list",
      );
      setSnapshot({ enabled: next.task.enabled, task: next.task });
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

  const start = async () => {
    const draft = getDraft?.().trim() ?? "";
    const objective = draft || (resumable ? task?.objective.trim() ?? "" : "");
    const action = resumable && objective && objective === task?.objective.trim() ? "resume" : "start";
    setClarificationDraft(null);
    const started = await controlPersistent({
      action,
      ...(action === "start" ? { ...(objective ? { objective } : {}), rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
    return !started?.clarification;
  };
  const submitClarification = async () => {
    const answer = clarificationAnswer.trim();
    if (!answer || !task)
      return;
    setClarificationDraft(null);
    await controlPersistent({
      action: "start",
      answer,
      rootUserEntryId: "composer",
      expectedRevision: task.revision,
    });
  };
  const resume = () => {
    if (paused)
      void controlPersistent({ action: "resume", expectedRevision: task?.revision });
    else
      void start();
  };

  const label = awaitingObjective
    ? clarification
      ? t("persistentNeedsInput")
      : t("persistentAwaitingGoal")
    : task?.phase === "waiting"
      ? t("persistentWaiting")
      : task?.phase === "paused"
        ? t("persistentPaused")
        : t("persistentActive");
  const persistentStatus = !persistentSupported
    ? t("persistentUnavailable")
    : taskShowing
      ? `${label} · ${task?.rounds}/${task?.limits.maxRounds}`
      : task?.phase === "done"
        ? t("persistentCompleteStatus")
        : t("persistentOffStatus");
  const computerUseOn = computerUse?.effective === true;
  const pendingGlobal = computerUse?.enabled === true && computerUse.globalEnabled === false;
  const computerUseStatus = !computerUse
    ? t("computerUseUnavailable")
    : computerUseOn
      ? t("computerUseOn")
      : pendingGlobal
        ? t("computerUseGlobalOff")
        : t("computerUseOff");
  const computerUseHint = computerUseOn
    ? t("computerUseHintOn")
    : pendingGlobal
      ? t("computerUseHintPending")
      : t("computerUseHintOff");

  return (
    <SessionModesMenu
      disabled={disabled}
      label={t("sessionModes")}
      triggerLabel={t("sessionModesTrigger", {
        persistent: persistentStatus,
        computerUse: computerUseSupported ? computerUseStatus : t("computerUseUnavailable"),
      })}
      computerUse={computerUseSupported
        ? {
            title: t("computerUse"),
            status: computerUseStatus,
            hint: computerUseHint,
            enabled: computerUse?.enabled === true,
            effective: computerUseOn,
            busy: computerUseBusy,
            disabled: disabled || !computerUse,
            toggleLabel: computerUseOn
              ? t("computerUseToggleOn")
              : pendingGlobal
                ? t("computerUsePendingTitle")
                : t("computerUseToggleOff"),
            onToggle: () => void toggleComputerUse(),
          }
        : undefined}
      persistent={{
        title: t("persistentTitle"),
        status: persistentStatus,
        active: on,
        paused,
        resumable,
        running: taskShowing,
        busy: persistentBusy,
        objective: task?.objective,
        clarification,
        answer: clarificationAnswer,
        answerPlaceholder: t("persistentAnswerPlaceholder"),
        answerSubmitLabel: t("persistentAnswerSubmit"),
        onAnswerChange: setClarificationAnswer,
        onAnswerSubmit: () => void submitClarification(),
        hint: awaitingObjective && !clarification ? t("persistentAwaitingHint") : undefined,
        progress: task?.progress,
        meta: taskShowing
          ? `${(task.spentMicros / 1_000_000).toFixed(2)} Credits${task.reservedMicros ? ` + ${(task.reservedMicros / 1_000_000).toFixed(2)} reserved` : ""}${typeof task.limits.maxCreditsMicros === "number" ? ` / ${(task.limits.maxCreditsMicros / 1_000_000).toFixed(2)}` : ""}${task.softLimitWarned ? " · soft limit" : ""}${task.wakeAtMs !== undefined ? ` · ${new Date(task.wakeAtMs).toLocaleTimeString()}` : ""}`
          : undefined,
        pauseReason: task?.pauseReason ? t("persistentPausedReason", { reason: task.pauseReason }) : undefined,
        startLabel: t("persistentStart"),
        pauseLabel: t("persistentPause"),
        resumeLabel: t("persistentResume"),
        offLabel: t("persistentOff"),
        stopLabel: t("persistentStop"),
        startDisabled: disabled || !persistentSupported,
        onStart: start,
        onPause: () => void controlPersistent({ action: "pause", reason: "user_pause", expectedRevision: task?.revision }),
        onResume: resume,
        onOff: () => void controlPersistent({ action: "off", expectedRevision: task?.revision }),
        onStop: () => void controlPersistent({ action: "stop", expectedRevision: task?.revision }),
      }}
      onOpen={() => {
        loadPersistent();
        loadComputerUse();
      }}
    />
  );
}
