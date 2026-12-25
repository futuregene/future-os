import { useEffect, useMemo, useState } from "react";
import { ActivityIndicator, BackHandler, Keyboard, KeyboardAvoidingView, Platform, Pressable, Text, TextInput, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Activity, ArrowUp, ChevronDown, ChevronLeft, Ellipsis, Folder, Plus, RefreshCw, ScrollText, X } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { readableDeviceName } from "../../remote/deviceName";
import { useKeyboardHeight } from "../../lib/useKeyboardHeight";
import { SelectionSheet } from "../../components/SelectionSheet";
import { useGate } from "./Gate";
import { useCouncil, type Controller } from "./useCouncil";
import { Action, Brand, Card, Content, confirmAction, labels, time, useInk, useStyles, useWords } from "./ui";
import { answerKey, composeKey, questions, type Route, type ScreenProps, type Tab } from "./routes";
import { Board } from "./Board";
import { Compose, EntryDetail, Focus } from "./Work";
import { Memory, Project, SessionDetail } from "./Projects";
import { Duties, DutyForm } from "./Duties";
import { Policy } from "./Policy";

interface Props {
  desktopId: string;
  onBack(): void;
  onSwitch(id: string): void;
  onOpenSession(id: string): void;
}
export function CouncilScreen(props: Props) {
  const { desktops } = useRemoteControls();
  const desktop = desktops.find(item => item.desktopId === props.desktopId);
  // DesktopScope otherwise falls back to the open machine for an unknown ID.
  if (!desktop) return <Unavailable onBack={props.onBack} />;
  return <DesktopScope key={JSON.stringify([desktop.desktopId, desktop.pairId])} desktopId={desktop.desktopId}><BoundScreen {...props} /></DesktopScope>;
}
function Unavailable({ onBack }: Pick<Props, "onBack">) {
  const w = useWords(); const insets = useSafeAreaInsets();
  return <View style={{ paddingTop: insets.top }}><Action label={w("配对不可用，返回", "Pairing unavailable. Go back")} onPress={onBack} /></View>;
}
function BoundScreen(props: Props) {
  const gate = useGate(props.desktopId);
  const { remote, target, status, supported, desktopOnline, checking, failed, allowed } = gate;
  const standby = remote.presence?.control === "standby";
  const w = useWords(); const s = useStyles();
  const insets = useSafeAreaInsets(); const keyboardHeight = useKeyboardHeight();
  const [error, setError] = useState(false);
  const revoked = remote.phase === "revoked" || remote.phase === "unpaired";
  const active = allowed && !!status && !revoked && !standby && (!desktopOnline || supported);
  const { onBack } = props;
  useEffect(() => {
    if (active) return;
    const handler = BackHandler.addEventListener("hardwareBackPress", () => { onBack(); return true; });
    return () => handler.remove();
  }, [active, onBack]);
  const tryAction = (run: () => Promise<void>) => {
    setError(false);
    void run().catch(() => setError(true));
  };
  return <KeyboardAvoidingView behavior={Platform.OS === "ios" ? "padding" : undefined} style={s.screen}>
    <View style={[s.screen, { paddingTop: insets.top, paddingLeft: insets.left, paddingRight: insets.right, paddingBottom: Math.max(keyboardHeight, insets.bottom) }]}>
      {active ? <Workspace key={status.scopeId} {...props} gate={gate} scopeId={status.scopeId} /> : <Content>
        <Brand /><Text style={s.title}>{target}</Text>
        <Text style={s.text}>{revoked ? w("配对已失效，请重新配对。", "Access revoked. Pair again to continue.") : standby ? w("只读 · 另一设备在控制，接管前无法读取新内容。", "Read only. Another device has control. Take over to refresh.")
          : !desktopOnline ? w("主机离线", "Host offline") : !supported ? w("主机不支持军机处，请更新主机。", "This host needs an update for Council.")
          : failed ? w("无法核对主机身份。", "Cannot verify host access.") : checking ? w("正在核对…", "Checking…")
          : !status?.signedIn ? w("请在执行主机上登录 FutureOS。", "Sign in to FutureOS on the host.")
          : w("军机处未开启。请在该设备的设置中启用。", "Council is off. Enable it in this computer’s settings.")}</Text>
        {revoked ? null : standby ? <Action label={w("接管", "Take over")} onPress={() => confirmAction(w, w("接管会断开另一设备，不会批准任何工具操作。", "Taking over disconnects the other controller. It does not grant tool permissions."), target, () => tryAction(remote.takeControl))} />
          : !desktopOnline ? <Action label={w("重新连接", "Reconnect")} onPress={() => tryAction(() => remote.reconnect(props.desktopId))} />
          : supported && <Action label={w("刷新", "Refresh")} onPress={() => void gate.refresh()} />}
        {error && <Text style={s.warn}>{w("操作失败，请核对连接。", "Action failed. Check the connection.")}</Text>}
        <Action label={w("返回", "Back")} onPress={onBack} />
      </Content>}
    </View>
  </KeyboardAvoidingView>;
}

function Workspace({ gate, desktopId, scopeId, onOpenSession, onSwitch, onBack }: Props & { gate: ReturnType<typeof useGate>; scopeId: string }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [stack, setStack] = useState<Route[]>([]);
  const [tab, setTab] = useState<Tab>("today");
  const [menu, setMenu] = useState<"devices" | "more" | "intent">();
  const [keyboard, setKeyboard] = useState(false);
  const [reconnectError, setReconnectError] = useState(false);
  const route = stack[stack.length - 1];
  const remote = gate.remote;
  const projectId = route?.page === "memory" ? route.projectId : undefined;
  const state = useCouncil(desktopId, scopeId, gate.desktopOnline && gate.readable && !gate.failed, remote.councilRequest, projectId, gate.refresh);
  const push = (r: Route) => { Keyboard.dismiss(); setStack(old => [...old, r]); };
  const back = () => { Keyboard.dismiss(); if (route) setStack(old => old.slice(0, -1)); else onBack(); };
  useEffect(() => {
    const show = Keyboard.addListener("keyboardDidShow", () => setKeyboard(true));
    const hide = Keyboard.addListener("keyboardDidHide", () => setKeyboard(false));
    return () => { show.remove(); hide.remove(); };
  }, []);
  useEffect(() => {
    const sub = BackHandler.addEventListener("hardwareBackPress", () => { back(); return true; });
    return () => sub.remove();
  });
  const agentAvailable = !!state.data?.agentAvailable && remote.agentAvailable !== false;
  const data = useMemo(() => state.data && { ...state.data, agentAvailable }, [state.data, agentAvailable]);
  const canOpen = (id: string) => !!id && state.online && state.fresh && !state.busy && !state.loading && gate.allowed && gate.readable && !!desktopId
    && data?.scopeId === scopeId && remote.desktops.some(x => x.desktopId === desktopId) && data.sessions.some(x => x.id === id);
  const c: Controller | undefined = data && state.journal ? {
    ...state, data, journal: state.journal, host: gate.target, canOpen,
    openSession: id => { if (canOpen(id) && state.live()) onOpenSession(id); },
  } : undefined;
  const common = c && { c, push, back };
  const menuItems = {
    devices: remote.desktops.map(x => ({ value: x.desktopId, label: readableDeviceName(x.name) ?? x.desktopId })),
    more: [
      { value: "refresh", label: w("重新核对", "Refresh") }, { value: "drafts", label: w("本机草稿", "Local drafts") },
      { value: "receipts", label: w("投递回执", "Receipts") }, { value: "duties", label: w("长期照看", "Ongoing duties") },
      { value: "policy", label: w("分工与改进", "Routing and learning") }, { value: "exit", label: w("返回会话列表", "Back to conversations") },
    ],
    intent: [
      { value: "idea", label: w("只记想法", "Idea only") }, { value: "explore", label: w("一起探索", "Explore together") },
      { value: "delegate", label: w("一次委托", "Delegate once") }, { value: "duty", label: w("拟定职责", "Draft duty") },
    ],
  };
  const key = composeKey({});
  const draft = c?.journal.drafts[key];
  const refresh = () => { void gate.refresh(); void state.refresh(); };
  function select(value: string) {
    if (menu === "devices") { if (value !== desktopId) onSwitch(value); return; }
    if (menu === "intent") {
      if (value === "idea" || value === "explore" || value === "delegate" || value === "duty") c?.edit(key, { intent: value });
      push({ page: "compose", target: {} });
    } else if (value === "exit") onBack();
    else if (value === "refresh") refresh();
    else if (value === "policy" || value === "drafts" || value === "receipts" || value === "duties") push({ page: value });
  }
  const tabs = [["today", w("奏折", "Today"), ScrollText], ["projects", w("项目", "Projects"), Folder], ["activity", w("运行中", "Activity"), Activity]] as const;
  const pending = c?.journal.pending.length ?? 0;
  return <>
    <View style={s.head}>
      <Pressable accessibilityRole="button" accessibilityLabel={w("返回", "Back")} style={s.touch} onPress={back}><ChevronLeft size={22} color={ink.ink} /></Pressable>
      <Brand />
      <Pressable accessibilityRole="button" accessibilityLabel={`${w("执行主机", "Execution host")} · ${gate.target}`} onPress={() => setMenu("devices")} style={[s.row, s.fill, s.device]}>
        <Text numberOfLines={1} ellipsizeMode="middle" style={s.deviceName}>{gate.target}</Text><ChevronDown size={15} color={ink.accent} />
      </Pressable>
      <Pressable accessibilityRole="button" accessibilityLabel={w("更多", "More")} style={s.touch} onPress={() => setMenu("more")}><Ellipsis size={21} color={ink.ink} /></Pressable>
    </View>
    {menu && <SelectionSheet visible title={menu === "devices" ? w("执行主机", "Execution host") : menu === "intent" ? w("想做点什么？", "What would you like to do?") : w("更多", "More")}
      options={menuItems[menu]} selectedValue={menu === "devices" ? desktopId : null} onSelect={select} onClose={() => setMenu(undefined)} closeLabel={w("关闭", "Close")} emptyLabel={w("暂无可用设备", "No devices")} />}
    {state.storageError && <View style={s.note}><Text style={s.warn}>{w("本机草稿或回执无法保存或读取，已停止发送。", "Cannot read or save drafts and receipts. Sending is disabled.")}</Text><Action label={w("重试存储", "Retry storage")} onPress={() => void state.restore()} /></View>}
    {(!state.online || (!state.fresh && !state.loading && !state.storageError) || (c && (!agentAvailable || state.aging)) || pending > 0) && <View style={[s.note, s.row]}>
      <View style={s.fill}>
        {(!state.online || !state.fresh) && <Text style={s.warn}>{!gate.desktopOnline ? w("离线 · 仅保留本机草稿", "Offline · local drafts only") : w("未同步 · 暂停发送", "Not synced · sending paused")} {state.synced ? time(state.synced) : ""}</Text>}
        {c && state.fresh && state.online && state.aging && <Text style={s.hint}>{w("上次同步", "Last synced")} · {time(state.synced)}</Text>}
        {c && !agentAvailable && <Text style={s.warn}>{w("Agent 不可用，不能派工或答复。", "Agent unavailable. Cannot dispatch or answer.")}</Text>}
        {pending > 0 && <Text style={s.warn}>{w(`${pending} 条回执待核对，不会重发`, `${pending} unconfirmed. Will not resend.`)}</Text>}
        {!gate.desktopOnline && reconnectError && <Text style={s.warn}>{w("重连失败", "Reconnect failed")}</Text>}
      </View>
      <Action label={gate.desktopOnline ? w("核对", "Check") : w("重连", "Reconnect")} icon={<RefreshCw color={ink.accent} size={14} />} disabled={state.busy}
        onPress={() => gate.desktopOnline ? refresh() : void remote.reconnect(desktopId).catch(() => setReconnectError(true))} />
    </View>}
    {state.busy || (state.loading && !c) ? <ActivityIndicator color={ink.accent} /> : null}
    {!!state.notice && <View style={[s.note, s.row]}><Text accessibilityLiveRegion="polite" style={[s.text, s.fill]}>{state.notice}</Text><Pressable style={s.touch} accessibilityRole="button" accessibilityLabel={w("关闭", "Close")} onPress={state.dismiss}><X color={ink.accent} size={18} /></Pressable></View>}
    {common && c && <>
      <View style={[s.fill, route && { display: "none" }]}>
        <Board {...common} tab={tab} key={tab} />
        <View style={s.foot}>
          <View style={s.inputBar}>
            <Pressable accessibilityRole="button" accessibilityLabel={w("选择意图", "Choose intent")} style={s.touch} onPress={() => setMenu("intent")}><Plus color={ink.accent} size={22} /></Pressable>
            <TextInput style={[s.field, s.flat]} accessibilityLabel={w("本机草稿", "Local draft")} placeholder={w("想做点什么？说给我听…", "What’s on your mind?")} placeholderTextColor={ink.muted}
              value={draft?.text ?? ""} onChangeText={text => c.edit(key, { text })} />
            <Pressable accessibilityRole="button" accessibilityLabel={w("核对目标与内容", "Review target and content")} style={[s.touch, s.primary, { borderRadius: 14 }]} onPress={() => push({ page: "compose", target: {} })}><ArrowUp size={21} color={ink.page} /></Pressable>
          </View>
          {!keyboard && <View style={s.row}>{tabs.map(([name, label, Icon]) => <Pressable key={name} accessibilityRole="tab" accessibilityState={{ selected: tab === name }} onPress={() => setTab(name)} style={[s.fill, s.touch, s.wrap]}>
            <Icon size={17} color={tab === name ? ink.accent : ink.muted} /><Text style={tab === name ? s.actionText : s.hint}>{label}</Text>
          </Pressable>)}</View>}
        </View>
      </View>
      {route && <Detail key={`${stack.length}:${route.page}`} route={route} {...common} />}
    </>}
  </>;
}
function Detail({ route, ...props }: ScreenProps & { route: Route }) {
  const s = useStyles(); const w = useWords(); const l = labels(w);
  const { c, push } = props;
  switch (route.page) {
    case "focus": return <Focus {...props} batch={route.batch} />;
    case "compose": return <Compose {...props} target={route.target} />;
    case "entry": return <EntryDetail {...props} entry={route.entry} />;
    case "project": return <Project {...props} projectId={route.projectId} />;
    case "session": return <SessionDetail {...props} sessionId={route.sessionId} />;
    case "memory": return <Memory {...props} projectId={route.projectId} />;
    case "duties": return <Duties {...props} />;
    case "duty": return <Duties {...props} dutyId={route.dutyId} />;
    case "dutyForm": return <DutyForm {...props} projectId={route.projectId} dutyId={route.dutyId} />;
    case "policy": return <Policy {...props} />;
    case "receipts": return <Content>
      <Text style={s.hero}>{w("投递回执", "Receipts")}</Text>
      <Text style={s.hint}>{w("已送达不代表工作完成。", "Receipt does not mean the work is complete.")}</Text>
      <Action label={w("重新核对", "Refresh")} onPress={() => void c.refresh()} />
      {c.journal.pending.filter(x => !c.data.receipts.some(r => r.requestId === x.requestId)).map(item => <Card key={item.requestId}><Text style={s.warn}>{l.unknown}</Text><Text selectable style={s.hint}>{item.requestId}</Text></Card>)}
      {c.data.receipts.map(r => <Card key={r.requestId}><Text style={s.title}>{l[r.status]} · {c.data.entries.find(x => x.id === r.entryId)?.title ?? r.entryId}</Text>
        <Text selectable style={s.hint}>{r.requestId}</Text>
        {!!r.runId && <Text selectable style={s.hint}>Run · {r.runId}</Text>}
        {r.sessionId && <Action label={w("原会话", "Conversation")} disabled={!c.canOpen(r.sessionId)} onPress={() => c.openSession(r.sessionId!)} />}
      </Card>)}
    </Content>;
    case "drafts": return <Content>
      <Text style={s.hero}>{w("本机草稿", "Local drafts")}</Text>
      <Text style={s.hint}>{c.host} · {w("失效的原题只能查看原稿，不可重发。", "Expired questions retain notes only. They cannot be resent.")}</Text>
      {!Object.keys(c.journal.drafts).length && <Text style={s.hint}>{w("暂无草稿", "No drafts")}</Text>}
      {Object.entries(c.journal.drafts).map(([key, draft]) => {
        const item = questions(c.data).find(x => answerKey(x) === key);
        const [kind, projectId, id, version, workId, buildId] = JSON.parse(key) as (string | undefined)[];
        const entry = c.data.entries.find(x => x.id === id && x.buildId === version);
        return <Card key={key}>
          <Text selectable style={s.hint}>{[c.data.projects.find(x => x.id === projectId)?.name ?? projectId, c.data.sessions.find(x => x.id === id)?.title ?? entry?.title ?? id, version, buildId].filter(Boolean).join(" · ")}</Text>
          <Text selectable style={s.text}>{[draft.text, draft.evidence, draft.accept, draft.check, draft.target].filter(Boolean).join("\n")}</Text>
          {item && <Action label={w("回到原题", "Resume question")} onPress={() => push({ page: "focus", batch: [item] })} />}
          {kind === "compose" && <Action label={w("继续编辑", "Continue editing")} onPress={() => push({ page: "compose", target: { projectId: projectId || undefined, sessionId: id || undefined, cwd: version || undefined, workId: workId || undefined, buildId: buildId || undefined } })} />}
          {kind === "duty" && projectId && <Action label={w("继续拟定", "Continue duty")} onPress={() => push({ page: "dutyForm", projectId, dutyId: id })} />}
          {entry && <Action label={w("查看原记录", "View record")} onPress={() => push({ page: "entry", entry })} />}
          <Action danger label={w("删除草稿", "Delete draft")} disabled={c.journal.pending.some(x => x.slot === key)} onPress={() => confirmAction(w, w("删除本机草稿？", "Delete local draft?"), c.host, () => c.edit(key, null))} />
        </Card>;
      })}
    </Content>;
  }
}
