import { Infinity as InfinityIcon } from "lucide-react-native";
import { useCallback, useEffect, useState } from "react";
import type { TFunction } from "i18next";
import { AppState, Modal, Pressable, Text, TextInput } from "react-native";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { PersistentSnapshot } from "../../../remote/types";
import { useTheme } from "../../../theme/ThemeContext";

/**
 * Compact Persistent Mode control for the phone composer. The host owns the
 * task and schedule; this surface only reads snapshots and sends actions.
 */
export function PersistentComposerControl({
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
  const supported = remote.capabilities?.has("persistent_v1") === true && typeof remote.getPersistent === "function";
  const [snapshot, setSnapshot] = useState<PersistentSnapshot | null>(null);
  const [open, setOpen] = useState(false);
  const [starting, setStarting] = useState(false);
  const [objective, setObjective] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!supported || !sessionId) {
      setSnapshot(null);
      return;
    }
    void remote.getPersistent(sessionId).then(setSnapshot).catch(() => setSnapshot(null));
  }, [remote, sessionId, supported]);

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- initial snapshot read is the external subscription
    load();
    const sub = AppState.addEventListener("change", (state) => {
      if (state === "active") load();
    });
    return () => sub.remove();
  }, [load]);

  if (!supported || !sessionId)
    return null;

  const task = snapshot?.task;
  const on = !!task && (task.phase === "active" || task.phase === "waiting") && task.enabled;
  const paused = task?.phase === "paused" && task.enabled;
  const resumable = task?.phase === "paused" && !task.enabled;

  const control = async (input: Record<string, unknown>) => {
    setBusy(true);
    setError(null);
    try {
      const next = await remote.controlPersistent(sessionId, input);
      setSnapshot(next);
      setOpen(false);
      setStarting(false);
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : t("chat.persistentFailed"));
    }
    finally {
      setBusy(false);
    }
  };

  const begin = () => {
    const initial = draft.trim() || task?.objective || "";
    setObjective(initial);
    setStarting(true);
    setError(null);
    setOpen(true);
  };

  const submitStart = () => {
    const value = objective.trim();
    if (!value)
      return;
    const action = resumable && value === task?.objective.trim() ? "resume" : "start";
    void control({
      action,
      ...(action === "start" ? { objective: value, rootUserEntryId: "composer" } : {}),
      expectedRevision: task?.revision,
    });
  };

  const startWithDraft = () => {
    const value = (draft.trim() || task?.objective || "").trim();
    if (!value || (resumable && task?.objective.trim() !== value)) {
      begin();
      return;
    }
    if (resumable) {
      void control({ action: "resume", expectedRevision: task?.revision });
      return;
    }
    setObjective(value);
    setStarting(true);
    void control({ action: "start", objective: value, rootUserEntryId: "composer", expectedRevision: task?.revision });
  };

  const label = task?.phase === "waiting"
    ? t("chat.persistentWaiting")
    : task?.phase === "paused"
      ? t("chat.persistentPaused")
      : t("chat.persistentActive");

  const action = (name: string, input: Record<string, unknown>) => (
    <Pressable
      accessibilityRole="button"
      disabled={busy}
      onPress={() => void control(input)}
      style={{ paddingVertical: 8, opacity: busy ? 0.5 : 1 }}
    >
      <Text style={{ color: name === "stop" ? colors.danger : colors.ink }}>{t(`chat.persistentAction.${name}`)}</Text>
    </Pressable>
  );

  return (
    <>
      <Pressable
        accessibilityLabel={t("chat.persistentTitle")}
        accessibilityRole="button"
        disabled={disabled}
        onPress={() => (task ? setOpen(true) : startWithDraft())}
        style={{ paddingHorizontal: 6, alignItems: "center", opacity: disabled ? 0.4 : 1 }}
      >
        <InfinityIcon color={on || paused ? colors.accent : colors.inkSoft} size={18} />
      </Pressable>
      <Modal animationType="fade" onRequestClose={() => setOpen(false)} transparent visible={open}>
        <Pressable onPress={() => setOpen(false)} style={{ flex: 1, backgroundColor: "#0008", justifyContent: "flex-end" }}>
          <Pressable onPress={() => {}} style={{ backgroundColor: colors.surface, borderTopLeftRadius: 16, borderTopRightRadius: 16, padding: 18, gap: 10 }}>
            <Text style={{ color: colors.ink, fontSize: 17, fontWeight: "600" }}>{t("chat.persistentTitle")}</Text>
            {task && task.phase !== "done" && task.phase !== "stopped" && !starting && (
              <>
                <Text style={{ color: colors.ink }}>{task.objective}</Text>
                {task.progress ? <Text style={{ color: colors.inkMuted }}>{task.progress}</Text> : null}
                <Text style={{ color: colors.inkMuted }}>
                  {label}
                  {" · "}
                  {task.rounds}
                  /
                  {task.limits.maxRounds}
                  {" · "}
                  {(task.spentMicros / 1_000_000).toFixed(2)}
                  {" Credits"}
                </Text>
                {task.pauseReason ? <Text style={{ color: colors.inkMuted }}>{task.pauseReason}</Text> : null}
              </>
            )}
            {starting && (
              <>
                <Text style={{ color: colors.inkMuted }}>{t("chat.persistentObjective")}</Text>
                <TextInput
                  onChangeText={setObjective}
                  placeholder={t("chat.persistentObjective")}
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
                  <Text style={{ color: colors.surface, textAlign: "center" }}>{t("chat.persistentStart")}</Text>
                </Pressable>
              </>
            )}
            {task && !starting && task.phase !== "done" && task.phase !== "stopped" && (
              <>
                {on && action("pause", { action: "pause", reason: "user_pause", expectedRevision: task.revision })}
                {(paused || resumable) && action("resume", { action: "resume", expectedRevision: task.revision })}
                {action("off", { action: "off", expectedRevision: task.revision })}
                {action("stop", { action: "stop", expectedRevision: task.revision })}
              </>
            )}
            {!task && !starting && (
              <Pressable accessibilityRole="button" onPress={begin} style={{ paddingVertical: 8 }}>
                <Text style={{ color: colors.accent }}>{t("chat.persistentStart")}</Text>
              </Pressable>
            )}
            {task?.phase === "done" && !starting && (
              <Pressable accessibilityRole="button" onPress={begin} style={{ paddingVertical: 8 }}>
                <Text style={{ color: colors.inkMuted }}>{t("chat.persistentDone")}</Text>
              </Pressable>
            )}
            {task?.phase === "stopped" && !starting && (
              <Pressable accessibilityRole="button" onPress={begin} style={{ paddingVertical: 8 }}>
                <Text style={{ color: colors.accent }}>{t("chat.persistentStart")}</Text>
              </Pressable>
            )}
            {error && <Text style={{ color: colors.danger }}>{error}</Text>}
          </Pressable>
        </Pressable>
      </Modal>
    </>
  );
}
