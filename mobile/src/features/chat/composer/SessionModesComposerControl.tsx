import type { TFunction } from "i18next";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { PersistentSnapshot, SessionComputerUseState } from "../../../remote/types";
import { Infinity as InfinityIcon, MousePointer2, SlidersHorizontal } from "lucide-react-native";
import { useCallback, useEffect, useState } from "react";
import { AppState, Modal, Pressable, Text, TextInput, View } from "react-native";
import { useTheme } from "../../../theme/ThemeContext";

/**
 * One compact icon for the phone composer's two execution modes: Persistent
 * Mode and Computer Use. The host owns the task and schedule; this surface only
 * reads snapshots and sends explicit actions or toggles.
 */
export function SessionModesComposerControl({
  disabled,
  draft,
  remote,
  t,
}: {
  disabled?: boolean;
  draft: string;
  remote: RemoteControls;
  t: TFunction;
}) {
  const { colors } = useTheme();
  const sessionId = remote.selectedSessionId;
  const persistentSupported = remote.capabilities?.has("persistent_v1") === true
    && typeof remote.getPersistent === "function";
  const computerUseSupported = remote.capabilities?.has("computer_use_v1") === true
    && typeof remote.getSessionComputerUse === "function"
    && typeof remote.setSessionComputerUse === "function";
  const [snapshot, setSnapshot] = useState<PersistentSnapshot | null>(null);
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [open, setOpen] = useState(false);
  const [starting, setStarting] = useState(false);
  const [objective, setObjective] = useState("");
  const [busy, setBusy] = useState(false);
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadPersistent = useCallback(() => {
    if (!persistentSupported || !sessionId) {
      setSnapshot(null);
      return;
    }
    void remote.getPersistent(sessionId).then(setSnapshot).catch(() => setSnapshot(null));
  }, [remote, sessionId, persistentSupported]);

  const loadComputerUse = useCallback(() => {
    if (!computerUseSupported || !sessionId || !remote.getSessionComputerUse) {
      setComputerUse(null);
      return;
    }
    void remote.getSessionComputerUse(sessionId).then(setComputerUse).catch(() => setComputerUse(null));
  }, [computerUseSupported, remote, sessionId]);

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- initial snapshot read is the external subscription
    loadPersistent();
    loadComputerUse();
    const sub = AppState.addEventListener("change", (state) => {
      if (state === "active") {
        loadPersistent();
        loadComputerUse();
      }
    });
    return () => sub.remove();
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

  const control = async (input: Record<string, unknown>) => {
    setBusy(true);
    setError(null);
    try {
      const next = await remote.controlPersistent(sessionId, input);
      setSnapshot(next);
      if (next.task?.clarification) {
        setObjective("");
        setStarting(true);
        setOpen(true);
      }
      else {
        setOpen(false);
        setStarting(false);
      }
      return next;
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : t("chat.persistentFailed"));
      return null;
    }
    finally {
      setBusy(false);
    }
  };

  const begin = () => {
    const value = draft.trim();
    setObjective(value);
    setStarting(false);
    setError(null);
    const action = resumable && value && value === task?.objective.trim() ? "resume" : "start";
    void control({
      action,
      ...(action === "start" ? { ...(value ? { objective: value } : {}), rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
  };

  const submitStart = () => {
    const value = objective.trim();
    if (!value)
      return;
    if (clarification) {
      void control({
        action: "start",
        answer: value,
        rootUserEntryId: "composer",
        expectedRevision: task?.revision,
      });
      return;
    }
    const action = resumable && value === task?.objective.trim() ? "resume" : "start";
    void control({
      action,
      ...(action === "start" ? { objective: value, rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
  };

  const toggleComputerUse = async () => {
    if (!computerUse || !remote.setSessionComputerUse)
      return;
    setComputerUseBusy(true);
    setError(null);
    try {
      setComputerUse(await remote.setSessionComputerUse(sessionId, !computerUse.enabled));
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : t("chat.computerUseFailed"));
    }
    finally {
      setComputerUseBusy(false);
    }
  };

  const label = awaitingObjective
    ? clarification
      ? t("chat.persistentNeedsInput")
      : t("chat.persistentAwaitingGoal")
    : task?.phase === "waiting"
      ? t("chat.persistentWaiting")
      : task?.phase === "paused"
        ? t("chat.persistentPaused")
        : task?.phase === "done"
          ? t("chat.persistentDone")
          : task?.phase === "stopped"
            ? t("chat.persistentOffStatus")
            : task
              ? t("chat.persistentActive")
              : t("chat.persistentOffStatus");
  const persistentStatus = persistentSupported ? label : t("chat.persistentUnavailable");
  const computerUseOn = computerUse?.effective === true;
  const pendingGlobal = computerUse?.enabled === true && computerUse.globalEnabled === false;
  const computerUseStatus = !computerUse
    ? t("chat.computerUseUnavailable")
    : computerUseOn
      ? t("chat.computerUseOn")
      : pendingGlobal
        ? t("chat.computerUseGlobalOff")
        : t("chat.computerUseOff");
  const computerUseHint = computerUseOn
    ? t("chat.computerUseHintOn")
    : pendingGlobal
      ? t("chat.computerUseHintPending")
      : t("chat.computerUseHintOff");
  const lit = on || paused || computerUse?.enabled === true;

  const action = (name: string, input: Record<string, unknown>, text = t(`chat.persistentAction.${name}`)) => (
    <Pressable
      accessibilityRole="button"
      disabled={busy}
      key={name}
      onPress={() => void control(input)}
      style={{ paddingVertical: 8, opacity: busy ? 0.5 : 1 }}
    >
      <Text style={{ color: name === "stop" ? colors.danger : colors.ink }}>{text}</Text>
    </Pressable>
  );

  return (
    <>
      <Pressable
        accessibilityLabel={t("chat.sessionModesTrigger", {
          persistent: persistentStatus,
          computerUse: computerUseSupported ? computerUseStatus : t("chat.computerUseUnavailable"),
        })}
        accessibilityRole="button"
        accessibilityState={{ expanded: open }}
        disabled={disabled}
        onPress={() => {
          if (!open) {
            loadPersistent();
            loadComputerUse();
          }
          setOpen(true);
        }}
        style={{ paddingHorizontal: 6, alignItems: "center", opacity: disabled ? 0.4 : 1 }}
      >
        <View>
          <SlidersHorizontal color={lit ? colors.accent : colors.inkSoft} size={18} />
          {lit && (
            <View
              style={{
                position: "absolute",
                top: -2,
                right: -2,
                width: 6,
                height: 6,
                borderRadius: 3,
                backgroundColor: colors.accent,
              }}
            />
          )}
        </View>
      </Pressable>
      <Modal animationType="fade" onRequestClose={() => setOpen(false)} transparent visible={open}>
        <Pressable onPress={() => setOpen(false)} style={{ flex: 1, backgroundColor: "#0008", justifyContent: "flex-end" }}>
          <Pressable onPress={() => {}} style={{ backgroundColor: colors.surface, borderTopLeftRadius: 16, borderTopRightRadius: 16, padding: 18, gap: 10 }}>
            <Text style={{ color: colors.ink, fontSize: 17, fontWeight: "600" }}>{t("chat.sessionModesTitle")}</Text>

            {persistentSupported && (
              <View style={{ gap: 6 }}>
                <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                  <InfinityIcon color={on || paused ? colors.accent : colors.inkSoft} size={18} />
                  <Text style={{ color: colors.ink, flex: 1, fontWeight: "600" }}>{t("chat.persistentTitle")}</Text>
                  <Text style={{ color: on || paused ? colors.accent : colors.inkMuted, fontSize: 12 }}>{persistentStatus}</Text>
                </View>
                {taskShowing && !starting && !clarification && (
                  <>
                    {task?.objective ? <Text style={{ color: colors.ink }}>{task.objective}</Text> : null}
                    {awaitingObjective && <Text style={{ color: colors.inkMuted }}>{t("chat.persistentAwaitingHint")}</Text>}
                    {task?.progress ? <Text style={{ color: colors.inkMuted }}>{task.progress}</Text> : null}
                    <Text style={{ color: colors.inkMuted }}>
                      {task?.rounds}
                      /
                      {task?.limits.maxRounds}
                      {" · "}
                      {(task!.spentMicros / 1_000_000).toFixed(2)}
                      {" Credits"}
                      {task!.reservedMicros ? ` + ${(task!.reservedMicros / 1_000_000).toFixed(2)} reserved` : ""}
                      {typeof task!.limits.maxCreditsMicros === "number" ? ` / ${(task!.limits.maxCreditsMicros / 1_000_000).toFixed(2)}` : ""}
                      {task!.softLimitWarned ? " · soft limit" : ""}
                    </Text>
                    {task?.pauseReason ? <Text style={{ color: colors.inkMuted }}>{task.pauseReason}</Text> : null}
                  </>
                )}
                {(starting || clarification) && (
                  <>
                    {clarification && <Text style={{ color: colors.ink }}>{clarification}</Text>}
                    <Text style={{ color: colors.inkMuted }}>
                      {clarification ? t("chat.persistentClarifyHint") : t("chat.persistentObjective")}
                    </Text>
                    <TextInput
                      onChangeText={setObjective}
                      placeholder={clarification ? t("chat.persistentAnswerPlaceholder") : t("chat.persistentObjective")}
                      placeholderTextColor={colors.inkMuted}
                      style={{ borderColor: colors.line, borderRadius: 8, borderWidth: 1, color: colors.ink, padding: 10 }}
                      value={objective}
                    />
                    <Pressable
                      accessibilityRole="button"
                      disabled={busy || !objective.trim()}
                      onPress={submitStart}
                      style={{ backgroundColor: colors.accent, borderRadius: 8, opacity: busy || !objective.trim() ? 0.4 : 1, padding: 10 }}
                    >
                      <Text style={{ color: colors.surface, textAlign: "center" }}>
                        {clarification ? t("chat.persistentAnswerSubmit") : t("chat.persistentStart")}
                      </Text>
                    </Pressable>
                  </>
                )}
                {!starting && taskShowing && (
                  <>
                    {on && action("pause", { action: "pause", reason: "user_pause", expectedRevision: task.revision })}
                    {(paused || resumable) && action("resume", { action: "resume", expectedRevision: task?.revision })}
                    {action("off", { action: "off", expectedRevision: task?.revision })}
                    {action("stop", { action: "stop", expectedRevision: task?.revision })}
                  </>
                )}
                {!starting && !taskShowing && (
                  <Pressable
                    accessibilityRole="button"
                    disabled={busy}
                    onPress={begin}
                    style={{ paddingVertical: 8 }}
                  >
                    <Text style={{ color: colors.accent }}>{t("chat.persistentStart")}</Text>
                  </Pressable>
                )}
                {!starting && task && !taskShowing && task.phase === "done" && (
                  <Text style={{ color: colors.inkMuted }}>{t("chat.persistentDone")}</Text>
                )}
              </View>
            )}

            {persistentSupported && computerUseSupported && (
              <View style={{ backgroundColor: colors.line, height: 1 }} />
            )}

            {computerUseSupported && (
              <View style={{ gap: 4 }}>
                <Pressable
                  accessibilityLabel={computerUseOn
                    ? t("chat.computerUseToggleOn")
                    : pendingGlobal
                      ? t("chat.computerUsePendingTitle")
                      : t("chat.computerUseToggleOff")}
                  accessibilityRole="switch"
                  accessibilityState={{ checked: computerUse?.enabled === true, disabled: disabled || !computerUse }}
                  disabled={disabled || computerUseBusy || !computerUse}
                  onPress={() => void toggleComputerUse()}
                  style={{ flexDirection: "row", alignItems: "center", gap: 8, paddingVertical: 6, opacity: disabled || !computerUse ? 0.5 : 1 }}
                >
                  <MousePointer2 color={computerUseOn ? colors.accent : colors.inkSoft} size={18} />
                  <View style={{ flex: 1 }}>
                    <Text style={{ color: colors.ink, fontWeight: "600" }}>{t("chat.computerUseTitle")}</Text>
                    <Text style={{ color: computerUseOn ? colors.accent : colors.inkMuted, fontSize: 12 }}>{computerUseStatus}</Text>
                  </View>
                  <View
                    style={{
                      width: 34,
                      height: 20,
                      borderRadius: 10,
                      backgroundColor: computerUse?.enabled === true ? colors.accent : colors.line,
                      justifyContent: "center",
                      paddingHorizontal: 2,
                      alignItems: computerUse?.enabled === true ? "flex-end" : "flex-start",
                    }}
                  >
                    <View style={{ width: 16, height: 16, borderRadius: 8, backgroundColor: colors.surface }} />
                  </View>
                </Pressable>
                <Text style={{ color: colors.inkMuted, fontSize: 12 }}>{computerUseHint}</Text>
              </View>
            )}

            {error && <Text style={{ color: colors.danger }}>{error}</Text>}
          </Pressable>
        </Pressable>
      </Modal>
    </>
  );
}
