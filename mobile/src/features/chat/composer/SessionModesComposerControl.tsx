import type { TFunction } from "i18next";
import type { RemoteControls } from "../../../remote/RemoteContext";
import { multiAgentSupported } from "../../../remote/multiAgent";
import { MousePointer2, SlidersHorizontal, Users } from "lucide-react-native";
import { useCallback, useEffect, useRef, useState } from "react";
import { AppState, Keyboard, Modal, Pressable, ScrollView, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { useTheme } from "../../../theme/ThemeContext";

/** Refresh on foreground and menu open. A late read must never undo a toggle. */
function useSessionMode<T extends { enabled: boolean }>(
  sessionId: string,
  read?: (id: string) => Promise<T>,
  write?: (id: string, enabled: boolean) => Promise<T>,
) {
  const [state, setState] = useState<T | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const pendingRead = useRef<Promise<T> | null>(null);
  const writing = useRef(false);
  const reload = useCallback(() => {
    if (!read || !sessionId || writing.current) return;
    const request = read(sessionId);
    pendingRead.current = request;
    void request.then(next => {
      if (request === pendingRead.current) setState(next);
    }).catch(() => {
      if (request === pendingRead.current) setState(null);
    });
  }, [read, sessionId]);
  useEffect(() => {
    if (!read || !sessionId) return;
    reload();
    const sub = AppState.addEventListener("change", phase => {
      if (phase === "active") reload();
    });
    return () => {
      pendingRead.current = null;
      sub.remove();
    };
  }, [read, reload, sessionId]);
  const toggle = async () => {
    if (!sessionId || !state || !write || writing.current) return;
    writing.current = true;
    pendingRead.current = null;
    setBusy(true);
    setFailed(false);
    try {
      setState(await write(sessionId, !state.enabled));
    } catch {
      setFailed(true);
    } finally {
      writing.current = false;
      setBusy(false);
    }
  };
  return { state: sessionId ? state : null, busy, failed, reload, toggle };
}

function ModeRow({ icon: Icon, title, hint, status, label, enabled, disabled, onPress }: {
  icon: typeof MousePointer2;
  title: string;
  hint: string;
  status: string;
  label: string;
  enabled: boolean;
  disabled: boolean;
  onPress(): void;
}) {
  const { colors } = useTheme();
  return (
    <View style={{ gap: 4 }}>
      <Pressable
        accessibilityLabel={label}
        accessibilityRole="switch"
        aria-checked={enabled}
        accessibilityState={{ disabled, checked: enabled }}
        disabled={disabled}
        onPress={onPress}
        style={{ flexDirection: "row", alignItems: "center", gap: 8, minHeight: 44, paddingVertical: 6, opacity: disabled ? 0.5 : 1 }}
      >
        <Icon color={enabled ? colors.accent : colors.inkSoft} size={18} />
        <View style={{ flex: 1 }}>
          <Text style={{ color: colors.ink, fontWeight: "600" }}>{title}</Text>
          <Text style={{ color: enabled ? colors.accent : colors.inkMuted, fontSize: 12 }}>{status}</Text>
        </View>
        <View style={{ width: 34, height: 20, borderRadius: 10, backgroundColor: enabled ? colors.accent : colors.line,
          justifyContent: "center", paddingHorizontal: 2, alignItems: enabled ? "flex-end" : "flex-start" }}>
          <View style={{ width: 16, height: 16, borderRadius: 8, backgroundColor: colors.surface }} />
        </View>
      </Pressable>
      <Text style={{ color: colors.inkMuted, fontSize: 12 }}>{hint}</Text>
    </View>
  );
}

export function SessionModesComposerControl({ disabled, remote, t }: {
  disabled?: boolean;
  remote: RemoteControls;
  t: TFunction;
}) {
  const { colors } = useTheme();
  const insets = useSafeAreaInsets();
  const [open, setOpen] = useState(false);
  const sessionId = remote.selectedSessionId;
  const draft = remote.draft && !sessionId;
  const supported = multiAgentSupported(remote.capabilities);
  const team = useSessionMode(supported ? sessionId : "", remote.getSessionMultiAgent, remote.setSessionMultiAgent);
  const computer = useSessionMode(
    remote.capabilities?.has("computer_use_v1") && remote.setSessionComputerUse ? sessionId : "",
    remote.getSessionComputerUse,
    remote.setSessionComputerUse,
  );
  const showTeam = supported && (draft || team.state?.available === true);
  const showComputer = computer.state?.globalEnabled === true && computer.state.modelSupportsImages !== false;
  if (!showTeam && !showComputer) return null;

  const teamOn = showTeam && (draft ? remote.draftMultiAgent : team.state?.enabled === true);
  const computerOn = showComputer && computer.state?.effective === true;
  const teamStatus = t(teamOn ? "chat.multiAgentOn" : "chat.multiAgentOff");
  const computerStatus = t(computerOn ? "chat.computerUseOn" : "chat.computerUseOff");
  const label = showTeam
    ? t(showComputer ? "chat.sessionModesTriggerBoth" : "chat.sessionModesTriggerTeam", { team: teamStatus, computerUse: computerStatus })
    : t("chat.sessionModesTriggerComputerUse", { computerUse: computerStatus });
  const active = teamOn || computerOn;
  return (
    <>
      <Pressable
        accessibilityLabel={label}
        accessibilityRole="button"
        accessibilityState={{ expanded: open }}
        disabled={disabled}
        onPress={() => {
          Keyboard.dismiss();
          team.reload();
          computer.reload();
          setOpen(true);
        }}
        style={{ paddingHorizontal: 6, alignItems: "center", opacity: disabled ? 0.4 : 1 }}
      >
        <View>
          <SlidersHorizontal color={active ? colors.accent : colors.inkSoft} size={18} />
          {active && <View style={{ position: "absolute", top: -2, right: -2, width: 6, height: 6, borderRadius: 3, backgroundColor: colors.accent }} />}
        </View>
      </Pressable>
      <Modal animationType="fade" onRequestClose={() => setOpen(false)} transparent visible={open}>
        <View style={{ flex: 1, backgroundColor: "#0008", justifyContent: "flex-end" }}>
          <Pressable accessible={false} onPress={() => setOpen(false)} style={{ flex: 1 }} />
          <ScrollView
            style={{ flexGrow: 0, maxHeight: "90%", backgroundColor: colors.surface, borderTopLeftRadius: 16, borderTopRightRadius: 16 }}
            contentContainerStyle={{ padding: 18, paddingBottom: Math.max(18, insets.bottom + 8), gap: 10 }}
          >
            <Text style={{ color: colors.ink, fontSize: 17, fontWeight: "600" }}>{t("chat.sessionModesTitle")}</Text>
            {showTeam && (
              <ModeRow
                icon={Users}
                title={t("chat.multiAgentTitle")}
                hint={t("chat.multiAgentHint")}
                status={teamStatus}
                enabled={teamOn}
                disabled={!!disabled || team.busy}
                label={t(teamOn ? "chat.multiAgentDisable" : "chat.multiAgentEnable")}
                onPress={() => draft ? remote.setDraftMultiAgent(!teamOn) : void team.toggle()}
              />
            )}
            {showComputer && (
              <ModeRow
                icon={MousePointer2}
                title={t("chat.computerUseTitle")}
                hint={t("chat.computerUseHint")}
                status={computerStatus}
                enabled={computerOn}
                disabled={!!disabled || computer.busy}
                label={t(computerOn ? "chat.computerUseToggleOn" : "chat.computerUseToggleOff")}
                onPress={() => void computer.toggle()}
              />
            )}
            {(team.failed || computer.failed) && (
              <Text accessibilityRole="alert" style={{ color: colors.danger }}>{t("chat.sessionModeFailed")}</Text>
            )}
          </ScrollView>
        </View>
      </Modal>
    </>
  );
}
