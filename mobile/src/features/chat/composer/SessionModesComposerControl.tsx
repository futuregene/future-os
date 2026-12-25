import type { TFunction } from "i18next";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { SessionComputerUseState } from "../../../remote/types";
import { MousePointer2, SlidersHorizontal } from "lucide-react-native";
import { useCallback, useEffect, useState } from "react";
import { AppState, Modal, Pressable, Text, View } from "react-native";
import { useTheme } from "../../../theme/ThemeContext";

/**
 * One compact icon for the phone composer's Computer Use switch. Persistent
 * Mode is shelved and no longer offered here. The host owns the switch; this
 * surface only reads a snapshot and sends an explicit toggle.
 */
export function SessionModesComposerControl({
  disabled,
  remote,
  t,
}: {
  disabled?: boolean;
  remote: RemoteControls;
  t: TFunction;
}) {
  const { colors } = useTheme();
  const sessionId = remote.selectedSessionId;
  const computerUseSupported = !!sessionId && remote.capabilities?.has("computer_use_v1") === true
    && typeof remote.getSessionComputerUse === "function"
    && typeof remote.setSessionComputerUse === "function";
  const [computerUse, setComputerUse] = useState<SessionComputerUseState | null>(null);
  const [open, setOpen] = useState(false);
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadComputerUse = useCallback(() => {
    if (!computerUseSupported || !sessionId || !remote.getSessionComputerUse) {
      setComputerUse(null);
      return;
    }
    void remote.getSessionComputerUse(sessionId).then(setComputerUse).catch(() => setComputerUse(null));
  }, [computerUseSupported, remote, sessionId]);

  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- initial snapshot read is the external subscription
    loadComputerUse();
    const sub = AppState.addEventListener("change", (state) => {
      if (state === "active")
        loadComputerUse();
    });
    return () => sub.remove();
  }, [loadComputerUse]);

  const showComputerUse = computerUseSupported && computerUse?.globalEnabled === true && computerUse?.modelSupportsImages !== false;

  if (!showComputerUse)
    return null;

  const computerUseOn = computerUse?.effective === true;
  const computerUseStatus = !computerUse
    ? t("chat.computerUseUnavailable")
    : computerUseOn
      ? t("chat.computerUseOn")
      : t("chat.computerUseOff");
  const computerUseHint = t("chat.computerUseHint");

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

  return (
    <>
      <Pressable
        accessibilityLabel={t("chat.sessionModesTriggerComputerUse", { computerUse: computerUseStatus })}
        accessibilityRole="button"
        accessibilityState={{ expanded: open }}
        disabled={disabled}
        onPress={() => {
          if (!open)
            loadComputerUse();
          setOpen(true);
        }}
        style={{ paddingHorizontal: 6, alignItems: "center", opacity: disabled ? 0.4 : 1 }}
      >
        <View>
          <SlidersHorizontal color={computerUseOn ? colors.accent : colors.inkSoft} size={18} />
          {computerUseOn && (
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

            <View style={{ gap: 4 }}>
              <Pressable
                accessibilityLabel={computerUseOn ? t("chat.computerUseToggleOn") : t("chat.computerUseToggleOff")}
                accessibilityRole="switch"
                aria-checked={computerUse?.enabled === true}
                accessibilityState={{ disabled: disabled || !computerUse }}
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

            {error && <Text style={{ color: colors.danger }}>{error}</Text>}
          </Pressable>
        </Pressable>
      </Modal>
    </>
  );
}
