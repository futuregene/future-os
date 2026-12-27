import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppState, Pressable, ScrollView, Text, View } from "react-native";
import { ChevronRight } from "lucide-react-native";
import { randomId } from "../../remote/codec";
import { readableDeviceName } from "../../remote/deviceName";
import { useRemoteControls } from "../../remote/RemoteContext";
import { SettingsSwitch, useSettingsStyles } from "../settings/SettingsPrimitives";
import { useTheme } from "../../theme/ThemeContext";
import { hasNewBriefs, readerKey, readStartup, saveStartup } from "./reader";
import { Policy } from "./Policy";
import { DeciderSwitch } from "./Decider";
import { useCouncil } from "./useCouncil";
import { Action, Brand, useInk, useStyles, useWords } from "./ui";

// The lightweight probe is the only passive request. Never persist a signed-in
// bit or infer access from a pairing, the agent, or a successful past mutation.
type Status = Pick<CouncilSnapshot, "scopeId" | "enabled" | "signedIn" | "briefKeys">;
export function useGate(desktopId: string) {
  const remote = useRemoteControls();
  const { councilRequest, desktopReadable, desktopOnline, desktopSettingsRevision } = remote;
  const supported = !!remote.capabilities?.has("council_v1");
  const desktop = remote.desktops.find(item => item.desktopId === desktopId);
  const target = readableDeviceName(desktop?.name) ?? desktopId;
  const pairId = desktop?.pairId;
  const [probe, setProbe] = useState<{ status: Status; binding: { desktopId: string; pairId?: string } }>();
  const [checking, setChecking] = useState(true);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  const readable = Boolean(desktop && desktopReadable && supported && remote.phase !== "revoked" && remote.phase !== "unpaired" && remote.presence?.control !== "standby");
  const binding = useMemo(() => ({ desktopId, pairId, readable, desktopSettingsRevision }), [desktopId, pairId, readable, desktopSettingsRevision]);
  const status = probe?.binding.desktopId === desktopId && probe.binding.pairId === pairId ? probe.status : undefined;
  const verified = probe?.binding === binding && !failed;
  const refresh = useCallback(async () => {
    if (!readable) return;
    const seq = ++generation.current;
    setChecking(true);
    try {
      const { signedIn, enabled, scopeId, briefKeys } = await councilRequest(desktopId, { op: "status" });
      if (seq !== generation.current) return;
      setProbe({ status: { signedIn, enabled, scopeId, briefKeys }, binding });
      setFailed(false);
    } catch {
      if (seq === generation.current) setFailed(true);
    } finally {
      if (seq === generation.current) setChecking(false);
    }
  }, [councilRequest, desktopId, readable, binding]);
  useEffect(() => {
    const check = () => { void refresh(); };
    const handle = setTimeout(check, 0);
    const foreground = AppState.addEventListener("change", state => { if (state === "active") check(); });
    const interval = setInterval(() => { if (AppState.currentState === "active") check(); }, 45_000);
    return () => { generation.current += 1; clearInterval(interval); clearTimeout(handle); foreground.remove(); };
  }, [refresh, desktopSettingsRevision]);
  const allowed = status?.signedIn === true && status.enabled === true && !!status.scopeId;
  const reader = allowed && pairId ? readerKey(desktopId, pairId, status.scopeId) : undefined;
  return { remote, target, supported, readable, status, checking, refresh, failed, allowed, desktopOnline, verified, reader, pairId };
}

export type CouncilStartup = (desktopId: string, pairId: string, scopeId?: string) => void;
export function CouncilEntryPoint({ desktopId, onOpen, onStartup }: { desktopId: string; onOpen(id: string): void; onStartup?: CouncilStartup }) {
  const { reader, readable, verified, status, target, pairId, failed, checking } = useGate(desktopId);
  const s = useStyles(); const c = useInk(); const w = useWords(); const { colors } = useTheme();
  const [unread, setUnread] = useState<Status>();
  const offered = useRef(false);
  useEffect(() => {
    if (!onStartup || offered.current || !pairId || checking || (!verified && !failed)) return;
    const offer = (enabled: boolean) => {
      offered.current = true;
      onStartup(desktopId, pairId, enabled ? status?.scopeId : undefined);
    };
    if (!reader || !verified) { offer(false); return; }
    let current = true;
    void readStartup(reader).catch(() => false).then(enabled => { if (current) offer(enabled); });
    return () => { current = false; };
  }, [checking, desktopId, failed, onStartup, pairId, reader, status, verified]);
  useEffect(() => {
    if (!reader || !verified || !status?.briefKeys?.length) return;
    let current = true;
    void hasNewBriefs(reader, status.briefKeys).then(value => { if (current && value) setUnread(status); }).catch(() => {});
    return () => { current = false; };
  }, [reader, status, verified]);
  if (!reader || !readable || !verified) return null;
  const dot = unread === status;
  return <Pressable accessibilityRole="button" testID="open-council" onPress={() => onOpen(desktopId)}
    accessibilityLabel={`${dot ? w("军机处，有新奏折", "Council, new briefs") : w("军机处", "Council")} · ${target}`}
    style={({ pressed }) => [s.row, { minHeight: 48, marginHorizontal: 16 }, pressed && s.pressed]}>
    <Brand />{dot && <View testID="council-new-briefs" style={{ width: 8, height: 8, borderRadius: 4, backgroundColor: colors.success }} />}
    <View style={s.fill} /><Text style={s.hint} numberOfLines={1}>{w("远程", "Remote")} · {target}</Text><ChevronRight color={c.accent} size={18} />
  </Pressable>;
}

export function CouncilSettings({ desktopId, targetInHeader }: { desktopId: string; targetInHeader?: boolean }) {
  const gate = useGate(desktopId);
  const { status, readable, supported, failed, target, remote, refresh, checking } = gate;
  const w = useWords(); const s = useSettingsStyles();
  const [lastChange, setLastChange] = useState<{ scope: string; enabled: boolean; confirmed: boolean }>();
  const notice = lastChange && lastChange.scope === status?.scopeId
    ? lastChange.confirmed && lastChange.enabled === status.enabled ? "saved" : "unknown"
    : undefined;
  const [saving, setSaving] = useState(false);
  const lock = useRef(false);
  const canEdit = !!status?.signedIn && !!status.scopeId && gate.verified && readable && !checking && !saving;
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
  return <ScrollView testID="council-device-settings" contentContainerStyle={s.content}>
    {!targetInHeader && <Text style={s.label} numberOfLines={1}>{w("工作电脑", "Work computer")} · {target}</Text>}
    <Text style={s.description}>{w("首次进入时，工作电脑根据工作区、标题和你写的需求整理项目建议，不读助手回复。你确认后才会创建项目或加入会话。", "The first scan uses the workspace, titles and your requests, not assistant replies. You confirm before creating projects or adding conversations.")}</Text>
    <SettingsSwitch label={w("启用军机处", "Enable Council")} value={gate.verified && gate.allowed} disabled={!canEdit} onChange={value => void toggle(value)}
      description={w("在这台电脑上开启后，从会话列表进入。关闭不会终止已开始的工作。", "Open Council from the conversation list once enabled on this host. Turning it off does not stop existing work.")} />
    <Text style={s.description}>{!supported ? w("请更新工作电脑上的 FutureOS。", "Update the host to use Council.")
      : !readable || failed ? w("暂时无法连接这台电脑。", "Cannot verify host access right now.")
      : checking ? w("正在核对…", "Checking…")
      : !status?.signedIn ? w("请先在这台电脑上登录 FutureOS 账号，再刷新。配对不等于登录。", "Sign in to FutureOS on this computer, then refresh. Pairing is not sign-in.")
      : notice === "unknown" ? w("尚未确认设置是否保存，请检查开关状态。", "Receipt unavailable. Check the switch state.")
      : notice === "saved" ? w("已在电脑上保存", "Saved on host") : w("已登录", "Signed in")}</Text>
    {status && gate.reader && readable && gate.verified && !saving
      ? <DevicePolicy key={gate.reader} reader={gate.reader} desktopId={desktopId} scopeId={status.scopeId} gate={gate} />
      : <Action label={w("刷新", "Refresh")} disabled={!readable || saving} onPress={() => void refresh()} />}
  </ScrollView>;
}

function DevicePolicy({ desktopId, scopeId, gate, reader }: { desktopId: string; scopeId: string; gate: ReturnType<typeof useGate>; reader: string }) {
  const w = useWords(); const s = useStyles();
  const c = useCouncil(desktopId, scopeId, gate.desktopOnline, gate.remote.councilRequest, undefined, gate.refresh);
  const [startup, setStartup] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => { void readStartup(reader).then(setStartup, () => setError(true)); }, [reader]);
  async function changeStartup(value: boolean) {
    setSaving(true);
    try { await saveStartup(reader, value); setStartup(value); setError(false); }
    catch { setError(true); }
    finally { setSaving(false); }
  }
  return <View style={s.group}>
    <SettingsSwitch label={w("启动时打开军机处", "Open Council on startup")} value={!!startup} disabled={startup === undefined || saving || gate.checking}
      description={w("仅在这部手机上生效。下次启动时，如果当前连接的是这台电脑，就打开军机处。", "Only on this phone. Next time you start the app with this computer selected, Council opens first.")}
      onChange={value => void changeStartup(value)} />
    {error && <Text accessibilityRole="alert" style={s.warn}>{w("无法读写手机上的启动设置，请稍后再试。", "Couldn’t access startup settings on this phone. Try again later.")}</Text>}
    {c.data?.decider && <DeciderSwitch c={c} host={gate.target} checking={gate.checking} setting={c.data.decider} />}
    {c.data?.autoOrganize !== undefined && <SettingsSwitch label={w("自动整理会话", "Organize conversations automatically")} value={c.data.autoOrganize}
      disabled={gate.checking || c.blocked("setAutoOrganize")} onChange={enabled => void c.send({ op: "setAutoOrganize", enabled })}
      description={w("首次整理后，工作电脑约每 15 分钟检查一批会话。你说明一次需求后，未归属的会话就可能加入已有项目或新建项目。已有会话只更新工作方向，不换项目。", "After the first scan, your computer checks conversations about every 15 minutes. One request can be enough to file an unassigned conversation in a new or existing project. It can update workstreams but never moves conversations between projects.")} />}
    {c.data?.decider?.enabled && c.data.autoOrganize !== undefined && <Text style={s.hint}>{w("自动整理时，Decider 可将会话和项目信息片段发给 Future 平台，消耗账号额度。", "During automatic filing, Decider may send request excerpts and project details to the Future platform and use account credits.")}</Text>}
    {!!c.notice && <Text accessibilityLiveRegion="polite" style={s.accent}>{c.notice}</Text>}
    <View style={s.row}>
      <Text style={[s.title, s.fill]}>{w("模型与分工", "Models and roles")}</Text>
      <Action label={w("刷新", "Refresh")} disabled={!c.online || c.busy || c.loading} onPress={() => { void gate.refresh(); void c.refresh(); }} />
    </View>
    {c.storageError && <Action label={w("重试存储", "Retry storage")} onPress={() => void c.restore()} />}
    {!c.fresh && !c.loading && <Text style={s.warn}>{w("模型设置尚未同步。", "Model settings not synced.")}</Text>}
    {c.data && <Policy c={{ ...c, data: c.data, host: gate.target }} />}
  </View>;
}
