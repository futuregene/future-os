import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useRef, useState } from "react";
import { AppState, Pressable, ScrollView, Text, View } from "react-native";
import { ChevronRight } from "lucide-react-native";
import { randomId } from "../../remote/codec";
import { readableDeviceName } from "../../remote/deviceName";
import { useRemoteControls } from "../../remote/RemoteContext";
import { SettingsSwitch, useSettingsStyles } from "../settings/SettingsPrimitives";
import { Action, Brand, useInk, useStyles, useWords } from "./ui";

// The lightweight probe is the only passive request. Never persist a signed-in
// bit or infer access from a pairing, the agent, or a successful past mutation.
type Status = Pick<CouncilSnapshot, "scopeId" | "enabled" | "signedIn">;
export function useGate(desktopId: string) {
  const remote = useRemoteControls();
  const { councilRequest, desktopReadable, desktopOnline, desktopSettingsRevision } = remote;
  const supported = !!remote.capabilities?.has("council_v1");
  const desktop = remote.desktops.find(item => item.desktopId === desktopId);
  const target = readableDeviceName(desktop?.name) ?? desktopId;
  const [status, setStatus] = useState<Status>();
  const [checking, setChecking] = useState(true);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  const readable = Boolean(desktop && desktopReadable && supported && remote.phase !== "revoked" && remote.phase !== "unpaired" && remote.presence?.control !== "standby");
  const refresh = useCallback(async () => {
    if (!readable) return;
    const seq = ++generation.current;
    setChecking(true);
    try {
      const { signedIn, enabled, scopeId } = await councilRequest(desktopId, { op: "status" });
      if (seq !== generation.current) return;
      setStatus({ signedIn, enabled, scopeId });
      setFailed(false);
    } catch {
      if (seq === generation.current) setFailed(true);
    } finally {
      if (seq === generation.current) setChecking(false);
    }
  }, [councilRequest, desktopId, readable]);
  useEffect(() => {
    const check = () => { void refresh(); };
    const handle = setTimeout(check, 0);
    const foreground = AppState.addEventListener("change", state => { if (state === "active") check(); });
    const interval = setInterval(() => { if (AppState.currentState === "active") check(); }, 45_000);
    return () => { generation.current += 1; clearInterval(interval); clearTimeout(handle); foreground.remove(); };
  }, [refresh, desktopSettingsRevision]);
  const allowed = status?.signedIn === true && status.enabled === true && !!status.scopeId;
  return { remote, target, supported, readable, status, checking, refresh, failed, allowed, desktopOnline };
}

export function CouncilEntryPoint({ desktopId, onOpen }: { desktopId: string; onOpen(id: string): void }) {
  const gate = useGate(desktopId);
  const s = useStyles(); const c = useInk(); const w = useWords();
  if (!gate.allowed || !gate.readable || gate.failed) return null;
  return <Pressable accessibilityRole="button" testID="open-council" onPress={() => onOpen(desktopId)}
    style={({ pressed }) => [s.row, { minHeight: 48, marginHorizontal: 16 }, pressed && s.pressed]}>
    <Brand /><View style={s.fill} /><Text style={s.hint} numberOfLines={1}>{w("远程", "Remote")} · {gate.target}</Text><ChevronRight color={c.accent} size={18} />
  </Pressable>;
}

export function CouncilSettings({ desktopId }: { desktopId: string }) {
  const { status, readable, supported, failed, target, remote, refresh, checking } = useGate(desktopId);
  const w = useWords(); const s = useSettingsStyles();
  const [lastChange, setLastChange] = useState<{ scope: string; enabled: boolean; confirmed: boolean }>();
  const notice = lastChange && lastChange.scope === status?.scopeId
    ? lastChange.confirmed && lastChange.enabled === status.enabled ? "saved" : "unknown"
    : undefined;
  const [saving, setSaving] = useState(false);
  const lock = useRef(false);
  const canEdit = !!status?.signedIn && !!status.scopeId && readable && !checking && !failed && !saving;
  async function toggle(enabled: boolean) {
    if (!status || !canEdit || lock.current) return;
    lock.current = true;
    setSaving(true);
    const requestId = randomId("council");
    try {
      const reply = await remote.councilRequest(desktopId, { op: "enable", enabled, scopeId: status.scopeId, requestId });
      const confirmed = reply.scopeId === status.scopeId && reply.receipt?.requestId === requestId && reply.receipt.status === "saved";
      setLastChange({ scope: status.scopeId, enabled, confirmed });
    } catch { setLastChange({ scope: status.scopeId, enabled, confirmed: false }); }
    finally { await refresh(); lock.current = false; setSaving(false); }
  }
  return <ScrollView contentContainerStyle={s.content}>
    <Text style={s.label}>{target}</Text>
    <Text style={s.description}>{w("把几件事交给助手一起跟进。你可以随时看进展、选方案，也可以接回想亲自做的部分。", "Let the assistant follow several projects. Check progress, choose between options or take back the parts you want to do yourself.")}</Text>
    <SettingsSwitch label={w("启用军机处", "Enable Council")} value={!!status?.enabled && !!status.signedIn} disabled={!canEdit} onChange={value => void toggle(value)}
      description={w("在这台电脑上开启后，从会话列表进入。关闭不会终止已开始的工作。", "Open Council from the conversation list once enabled on this host. Turning it off does not stop existing work.")} />
    <Text style={s.description}>{!supported ? w("请更新工作电脑上的 FutureOS。", "Update the host to use Council.")
      : !readable || failed ? w("暂时无法连接这台电脑。", "Cannot verify host access right now.")
      : checking ? w("正在核对…", "Checking…")
      : !status?.signedIn ? w("请先在这台电脑上登录 FutureOS 账号，再刷新。配对不等于登录。", "Sign in to FutureOS on this computer, then refresh. Pairing is not sign-in.")
      : notice === "unknown" ? w("尚未确认设置是否保存，请检查开关状态。", "Receipt unavailable. Check the switch state.")
      : notice === "saved" ? w("已在电脑上保存", "Saved on host") : w("已登录", "Signed in")}</Text>
    <Action label={w("刷新", "Refresh")} disabled={!readable || saving} onPress={() => void refresh()} />
  </ScrollView>;
}
