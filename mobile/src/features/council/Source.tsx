import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { ActivityIndicator, Keyboard, StyleSheet, Text, View } from "react-native";
import type { RemoteControls } from "../../remote/RemoteContext";
import { Action, useInk, useStyles, useWords } from "./ui";

export interface SourceProps {
  onOpenSession(id: string): Promise<void>;
  renderChat(returnAction: ReactNode): ReactNode;
}

// Unlike DesktopScope's controls, the timeline always follows the app's active
// machine. Keep the board mounted, but never expose chat until BOTH point at
// the exact pairing and session. An interrupted visit cannot reopen itself.
export function useSource({ desktopId, remote, onOpenSession, renderChat, refresh, brief }: SourceProps & {
  remote: RemoteControls; desktopId: string; refresh(): Promise<void>; brief: boolean;
}) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  type Visit = { sessionId: string };
  const [target, setTarget] = useState<Visit>();
  const [failed, setFailed] = useState(false);
  const opening = useRef<Visit | undefined>(undefined);
  const visited = useRef(false);
  const pair = remote.desktops.find(d => d.desktopId === desktopId);
  const match = !!target && remote.activeDesktopId === desktopId && !!pair && pair.pairId === remote.credentials?.pairId
    && remote.credentials.expectedDesktopId === desktopId && !remote.draft && remote.selectedSessionId === target.sessionId
    && remote.connectionPresentation.level !== "disconnected";
  const finish = useCallback((visit: Visit, error = false) => {
    if (opening.current !== visit) return;
    opening.current = undefined;
    visited.current = false;
    setFailed(error);
    setTarget(undefined);
    // Invalidate all old callbacks synchronously before showing the composer.
    void refresh();
  }, [refresh]);
  useLayoutEffect(() => {
    if (match) visited.current = true;
    else if (target && visited.current) finish(target);
  }, [target, match, finish]);
  useEffect(() => {
    if (!target || match) return;
    const timer = setTimeout(() => finish(target, true), 15_000);
    return () => clearTimeout(timer);
  }, [target, match, finish]);
  useLayoutEffect(() => () => { opening.current = undefined; }, []);
  async function open(id: string) {
    if (opening.current) return;
    const visit = { sessionId: id };
    Keyboard.dismiss();
    opening.current = visit;
    setTarget(visit);
    setFailed(false);
    try { await onOpenSession(id); }
    catch { finish(visit, true); }
  }
  const returnAction = <View style={{ backgroundColor: ink.wash }}>
    <Action label={brief ? w("返回奏折", "Back to brief") : w("返回军机处", "Back to Council")} testID="return-to-brief" onPress={() => {
      if (!target || opening.current !== target) return;
      Keyboard.dismiss();
      if (match) remote.closeConversation();
      finish(target);
    }} />
  </View>;
  const overlay = target && <View style={[StyleSheet.absoluteFill, { backgroundColor: ink.page }]} accessibilityViewIsModal>
    {match ? renderChat(returnAction) : <View style={[s.fill, { justifyContent: "center", gap: 16 }]}>
      <ActivityIndicator color={ink.accent} />{returnAction}
    </View>}
  </View>;
  const warning = failed && <View style={[s.row, s.note]}>
    <Text accessibilityRole="alert" style={[s.warn, s.fill]}>{w("无法打开原会话，请检查与所选电脑的连接。", "Could not open the conversation. Check the selected computer’s connection.")}</Text>
    <Action label={w("关闭", "Close")} onPress={() => setFailed(false)} />
  </View>;
  return { open, overlay, warning, active: !!target, inChat: match, cancel: () => target && finish(target) };
}
