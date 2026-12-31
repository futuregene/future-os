import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PropsWithChildren, type ComponentRef } from "react";
import { ActivityIndicator, BackHandler, Keyboard, KeyboardAvoidingView, Platform, Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Activity, MessagesSquare, PackageOpen, ArrowUp, ChevronDown, ChevronLeft, Ellipsis, Folder, Plus, RefreshCw, ListTodo, X } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { ComputerPicker } from "./ComputerPicker";
import { useKeyboardHeight } from "../../lib/useKeyboardHeight";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Fleet } from "./CouncilFleet";
import { ownerKey, type Step } from "./fleet";
import { useGate } from "./Gate";
import { problem, useCouncil, type Controller } from "./useCouncil";
import { Action, Brand, Card, Content, Disclosure, confirmAction, labels, time, useInk, useKeyboardVisible, useStyles, useWords } from "./ui";
import { answerKey, composeKey, questions, type Route, type ScreenProps, type Tab } from "./routes";
import { Generating, useDiscovery } from "./Discovery";
import { Board } from "./Board";
import { Chat, type ChatNavigation } from "./Chat";
import { ChatDestination } from "./ChatDestination";
import { slot } from "./journal";
import { Focus } from "./Brief";
import { WorkProcess, correctionRoute } from "./WorkControl";
import { RecentReplies } from "./Review";
import { Compose, EntryDetail, workModes } from "./Work";
import { Memory, NewProject, Project, SessionDetail } from "./Projects";
import { Guide, useGuide } from "./Guide";
import { useSource, type SourceProps } from "./Source";

interface Props extends SourceProps {
  desktopId: string;
  startup?: { pairId: string; scopeId: string };
  onBack(): void;
  all?: boolean;
  initial?: Route;
  base?: CouncilSnapshot;
  label?: string;
  step?: Step;
  onSettings(desktopId?: string, pairId?: string): void;
  onSwitch(id: string): void;
}
export function CouncilScreen(props: Props) {
  const { desktops } = useRemoteControls();
  if (props.all) return <Unified {...props} />;
  const desktop = desktops.find(item => item.desktopId === props.desktopId);
  // DesktopScope otherwise falls back to the open machine for an unknown ID.
  if (!desktop || (props.startup && desktop.pairId !== props.startup.pairId)) return <Unavailable onBack={props.onBack} />;
  return <DesktopScope key={JSON.stringify([desktop.desktopId, desktop.pairId])} desktopId={desktop.desktopId}><BoundScreen {...props} /></DesktopScope>;
}
function Unified(props: Props) {
  // Startup permission belongs to the exact reader on which it was enabled.
  // Once the user is in the overview, that computer is no longer special.
  const [entered, enter] = useState(!props.startup);
  const { desktops } = useRemoteControls();
  if (!entered) {
    if (!desktops.some(d => d.desktopId === props.desktopId && d.pairId === props.startup!.pairId)) return <Unavailable onBack={props.onBack} />;
    return <DesktopScope desktopId={props.desktopId}><CheckLaunch {...props} enter={enter} /></DesktopScope>;
  }
  return <Fleet desktopId={props.desktopId} startCombined={!!props.startup} onBack={props.onBack} settings={device => props.onSettings(device.desktopId, device.pairId)}
    detail={({ owner, route }, back, feed, step) => <CouncilScreen key={JSON.stringify([ownerKey(owner), step?.index])}
      desktopId={owner.desktopId} startup={owner} initial={route} step={step} label={feed.name} base={feed.data}
      onBack={back} onSwitch={props.onSwitch} onSettings={() => props.onSettings(owner.desktopId, owner.pairId)}
      onOpenSession={props.onOpenSession} renderChat={props.renderChat} />} />;
}
function CheckLaunch({ desktopId, startup, onBack, enter }: Props & { enter(value: boolean): void }) {
  const gate = useGate(desktopId);
  const valid = gate.verified && gate.allowed && gate.readable && gate.status?.scopeId === startup!.scopeId && gate.pairId === startup!.pairId;
  useEffect(() => { if (valid) enter(true); }, [valid, enter]);
  return gate.checking ? <ActivityIndicator /> : <Unavailable onBack={onBack} />;
}
function Unavailable({ onBack }: Pick<Props, "onBack">) {
  const w = useWords(); const insets = useSafeAreaInsets();
  return <View style={{ paddingTop: insets.top }}><Action label={w("配对不可用，返回", "Pairing unavailable. Go back")} onPress={onBack} /></View>;
}
function Surface({ children, hidden = false }: PropsWithChildren<{ hidden?: boolean }>) {
  const s = useStyles();
  const insets = useSafeAreaInsets(); const keyboardHeight = useKeyboardHeight();
  const content = useRef<ComponentRef<typeof View>>(null);
  useLayoutEffect(() => {
    // Pointer events alone do not prevent tabbing into a covered web button.
    if (Platform.OS === "web") (content.current as unknown as HTMLElement).inert = hidden;
  }, [hidden]);
  return <KeyboardAvoidingView enabled={!hidden} behavior={Platform.OS === "ios" ? "padding" : undefined} style={s.screen}
    pointerEvents={hidden ? "none" : "auto"} accessibilityElementsHidden={hidden} importantForAccessibility={hidden ? "no-hide-descendants" : "auto"}>
    <View ref={content} style={[s.screen, { paddingTop: insets.top, paddingLeft: insets.left, paddingRight: insets.right, paddingBottom: Math.max(hidden ? 0 : keyboardHeight, insets.bottom) }]}>
      {children}
    </View>
  </KeyboardAvoidingView>;
}
function BoundScreen(props: Props) {
  const gate = useGate(props.desktopId);
  const { remote, target, status, supported, desktopOnline, checking, failed, allowed } = gate;
  const standby = remote.presence?.control === "standby";
  const w = useWords(); const s = useStyles();
  const [error, setError] = useState(false);
  const revoked = remote.phase === "revoked" || remote.phase === "unpaired";
  const wrongAccount = props.startup && status && props.startup.scopeId !== status.scopeId;
  const active = allowed && !!status && (!props.initial || (gate.verified && gate.readable && desktopOnline)) && !wrongAccount && !revoked && !standby && (!desktopOnline || supported);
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
  if (wrongAccount) return <Unavailable onBack={props.onBack} />;
  if (active) return <Workspace key={status.scopeId} {...props} gate={gate} scopeId={status.scopeId} />;
  return <Surface><Content>
    <Brand /><Text style={s.title}>{target}</Text>
    <Text style={s.text}>{revoked ? w("配对已失效，请重新配对。", "Access revoked. Pair again to continue.") : standby ? w("只读 · 另一设备在控制，接管前无法读取新内容。", "Read only. Another device has control. Take over to refresh.")
      : !desktopOnline ? w("电脑已离线", "Host offline") : !supported ? w("请先更新这台电脑上的 FutureOS，再打开军机处。", "This host needs an update for Council.")
      : failed ? w("暂时无法确认是哪台电脑。", "Cannot verify host access.") : checking ? w("正在核对…", "Checking…")
      : !status?.signedIn ? w("请在工作电脑上登录 FutureOS。", "Sign in to FutureOS on the host.")
      : w("军机处未开启。请在该设备的设置中启用。", "Council is off. Enable it in this computer’s settings.")}</Text>
    {revoked ? null : standby ? <Action label={w("接管", "Take over")} onPress={() => confirmAction(w, w("接管会断开另一设备，不会批准任何工具操作。", "Taking over disconnects the other controller. It does not grant tool permissions."), target, () => tryAction(remote.takeControl))} />
      : !desktopOnline ? <Action label={w("重新连接", "Reconnect")} onPress={() => tryAction(() => remote.reconnect(props.desktopId))} />
      : supported && <Action label={w("刷新", "Refresh")} onPress={() => void gate.refresh()} />}
    {error && <Text style={s.warn}>{w("操作失败，请核对连接。", "Action failed. Check the connection.")}</Text>}
    <Action label={w("返回", "Back")} onPress={onBack} />
  </Content></Surface>;
}

function Workspace({ gate, desktopId, scopeId, onOpenSession, renderChat, onSwitch, onBack, onSettings, initial, step, label, base }: Props & { gate: ReturnType<typeof useGate>; scopeId: string }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const host = label ?? gate.target;
  const [stack, setStack] = useState<Route[]>(initial ? [initial] : []);
  const [selected, setTab] = useState<Tab>();
  const chatNav = useRef<ChatNavigation>(null);
  const priorTab = useRef<Tab>("today");
  const draftKey = slot("chat", gate.pairId);
  const [examplesHidden, hideExamples] = useState(false);
  const [menu, setMenu] = useState<"devices" | "more" | "intent">();
  const keyboard = useKeyboardVisible();
  const [reconnectError, setReconnectError] = useState(false);
  const route = stack[stack.length - 1];
  const remote = gate.remote;
  // Keep the focused history page while a child route covers its project.
  // Older hosts only support project-scoped reads for the memory editor.
  const [paged, setPaged] = useState(false);
  const [scanFocus, setScanFocus] = useState<string>();
  const focus = [...stack].reverse().find(item => item.page === "memory" || (paged && item.page === "project")
    || (item.page === "chatCard" && (item.card.kind === "memory" || (paged && item.card.kind === "project"))));
  const projectId = focus?.page === "chatCard" ? (focus.card.kind === "project" ? focus.card.id : focus.card.projectId)
    : focus && "projectId" in focus ? focus.projectId : scanFocus;
  const state = useCouncil(desktopId, scopeId, gate.desktopOnline && gate.readable && !gate.failed, remote.councilRequest, projectId, gate.refresh, base, !initial && gate.status?.chatHome === true);
  const { opening } = state;
  const chat = (state.data ?? opening)?.chat;
  const tab = selected === "chat" && !chat ? "today" : selected ?? (chat ? "chat" : "today");
  if (!paged && state.data?.moreHistory !== undefined) setPaged(true);
  const source = useSource({ desktopId, remote, fleetPairId: label ? gate.pairId : undefined, onOpenSession, renderChat, refresh: state.refresh, brief: route?.page === "focus" || (route?.page === "chatCard" && route.card.kind === "brief") });
  const scan = useDiscovery({ desktopId, board: initial ? undefined : state.data, synced: state.synced, request: remote.councilRequest, refresh: state.refresh, live: state.live, setTab,
    visible: !route && !source.active && state.online && state.fresh && !state.loading && !state.busy, projects: tab === "projects" });
  // A focused scan must start on the exact board the user confirmed. A
  // navigation-triggered global refresh would invalidate it before dispatch.
  if (scanFocus && !scan.generating) setScanFocus(undefined);
  const guide = useGuide(!initial && !!state.data && !!state.journal && !scan.generating, !!scan.status && tab === "projects");
  const { anchors: { start, more, compose, brief, project, watch }, measure } = guide;
  // Only a foreground, uncovered Today/All board counts. Never acknowledge
  // the gate's status keys: the actual snapshot may have changed since then.
  const boardCovered = !!route || source.active || !!guide.visible;
  const reader = scan.enabled && !scan.generating && guide.visible === false && !menu && tab === "today"
    && gate.verified && !gate.checking && !state.locked && !state.memoryProject ? gate.reader : undefined;
  const push = (r: Route) => { Keyboard.dismiss(); setStack(old => [...old, r]); };
  const back = () => {
    Keyboard.dismiss();
    if (route && (!initial || stack.length > 1)) {
      if (route.page === "chatCard" && state.page) state.setPage(0);
      setStack(old => old.slice(0, -1));
    } else if (tab === "activity") setTab(priorTab.current);
    else if (!route && tab === "chat" && chatNav.current?.back()) return;
    else onBack();
  };
  useEffect(() => {
    if (guide.visible || source.inChat) return;
    const sub = BackHandler.addEventListener("hardwareBackPress", () => { if (source.active) source.cancel(); else back(); return true; });
    return () => sub.remove();
  });
  const agentAvailable = !!state.data?.agentAvailable && remote.agentAvailable !== false;
  const data = useMemo(() => state.data ? { ...state.data, agentAvailable } : opening, [state.data, agentAvailable, opening]);
  const canOpen = (id: string) => !!id && !source.active && state.online && state.fresh && !state.busy && !state.loading && gate.allowed && gate.readable && !!desktopId
    && data?.scopeId === scopeId && remote.desktops.some(x => x.desktopId === desktopId) && data.sessions.some(x => x.id === id);
  const c: Controller | undefined = data && state.journal ? {
    ...state, data, journal: state.journal, host, canOpen,
    openSession: id => { if (canOpen(id) && state.live()) void source.open(id); },
  } : undefined;
  const common = c && { c, push, back };
  const resumeChat = () => { setStack([]); setTab("chat"); };
  const menuItems = {
    more: [
      ...(!route && tab === "projects" ? [{ value: "new", label: w("开始一件新工作", "Start new work") }] : []),
      ...(!route && tab === "chat" ? [{ value: "search", label: w("搜索消息", "Search messages") }] : []),
      ...(chat ? [{ value: "activity", label: w("运行中", "Running") }] : []),
      { value: "refresh", label: w("重新核对", "Refresh") }, { value: "drafts", label: w("本机草稿", "Local drafts") },
      { value: "receipts", label: w("发送记录", "Receipts") },
      { value: "policy", label: w("军机处设置", "Council settings") }, { value: "guide", label: w("军机处使用指南", "Council guide") },
      { value: "exit", label: w("返回会话列表", "Back to conversations") },
    ],
    intent: workModes(w),
  };
  const key = composeKey({});
  const draft = c?.journal.drafts[key];
  const refresh = () => { void gate.refresh(); void state.refresh(); };
  function select(value: string) {
    if (menu === "intent") {
      if (value !== "idea" && value !== "explore" && value !== "delegate") return;
      c?.edit(key, { intent: value, autoIntent: false });
      push({ page: "compose", target: {} });
    } else if (value === "search" && !route && tab === "chat") chatNav.current?.search();
    else if (value === "new" && !route && tab === "projects") push({ page: "compose", target: {} });
    else if (value === "exit") onBack();
    else if (value === "activity" && chat) {
      if (tab !== "activity") priorTab.current = tab;
      if (c?.page) c.setPage(0);
      setStack([]); setTab("activity");
    }
    else if (value === "guide") guide.replay();
    else if (value === "refresh") refresh();
    else if (value === "policy") onSettings();
    else if (value === "drafts" || value === "receipts") push({ page: value });
  }
  const boardTabs = [["today", w("待办", "To-dos"), ListTodo, brief], ["projects", w("项目", "Projects"), Folder, project], ["results", w("成果", "Results"), PackageOpen, watch]] as const;
  const tabs = chat ? [["chat", w("对话", "Chat"), MessagesSquare, undefined], ...boardTabs] as const
    : [...boardTabs, ["activity", w("运行中", "Running"), Activity, undefined]] as const;
  const pending = c?.journal.pending.length ?? 0;
  // Older hosts used partial for both pagination and failed reads.
  const legacyPartial = data?.partial && data.readIncomplete === undefined;
  const readWarning = data?.readIncomplete || (legacyPartial && (
    !(data.moreHistory || data.historyPage) || data.sessions.some(session => session.status === "unknown")
  ));
  if (guide.visible === undefined) return <Surface><ActivityIndicator color={ink.accent} /></Surface>;
  return <View style={s.screen}>
    <Surface hidden={source.active || guide.visible}>
      <View style={s.head}>
        <Pressable accessibilityRole="button" accessibilityLabel={w("返回", "Back")} style={s.touch} onPress={back}><ChevronLeft size={22} color={ink.ink} /></Pressable>
        <Brand heading={guide.unfold ? "unfold" : "still"} ref={start} onLayout={measure} />
        {initial ? <Text testID="fleet-destination" numberOfLines={1} style={[s.fill, s.deviceName, { textAlign: "right", paddingHorizontal: 8 }]}>{host}</Text> : <Pressable accessibilityRole="button" accessibilityLabel={`${w("工作电脑", "Work computer")} · ${host}`} onPress={() => setMenu("devices")} style={[s.row, s.fill, s.device]}>
          <Text numberOfLines={1} ellipsizeMode="middle" style={s.deviceName}>{host}</Text><ChevronDown size={15} color={ink.accent} />
        </Pressable>}
        {!initial && !scan.generating && <Pressable disabled={!!opening} ref={more} onLayout={measure} accessibilityRole="button" accessibilityLabel={w("更多", "More")} style={s.touch} onPress={() => setMenu("more")}><Ellipsis size={21} color={ink.ink} /></Pressable>}
      </View>
      {menu === "devices" ? <ComputerPicker desktopId={desktopId} currentReady={gate.verified && gate.readable && gate.desktopOnline && gate.allowed}
        onSwitch={onSwitch} onClose={() => setMenu(undefined)} /> : menu && <SelectionSheet visible title={menu === "intent" ? w("想做点什么？", "What would you like to do?") : w("更多", "More")}
        options={menuItems[menu]} selectedValue={null} onSelect={select} onClose={() => setMenu(undefined)} closeLabel={w("关闭", "Close")} emptyLabel={w("暂无可用设备", "No devices")} />}
      {source.warning}
      {state.storageError && <View style={s.note}><Text style={s.warn}>{w("无法读写草稿或发送记录，已停止发送。", "Cannot read or save drafts and receipts. Sending is disabled.")}</Text><Action label={w("重试存储", "Retry storage")} onPress={() => void state.restore()} /></View>}
      {legacyPartial && !readWarning && <Text style={[s.inset, s.hint]}>{w("记录按页显示，部分会话可能未载入。", "History is shown in pages. Some conversations may be missing.")}</Text>}
      {(!state.online || (!state.fresh && !state.loading && !state.storageError) || (c && !opening && (!agentAvailable || state.aging || readWarning)) || pending > 0) && <View style={[s.note, s.row]}>
        <View style={s.fill}>
          {(!state.online || !state.fresh) && <Text style={s.warn}>{!gate.desktopOnline ? w("离线 · 仅保留本机草稿", "Offline · local drafts only") : w("未同步 · 暂停发送", "Not synced · sending paused")} {state.synced ? time(state.synced) : ""}</Text>}
          {c && state.fresh && state.online && state.aging && <Text style={s.hint}>{w("上次同步", "Last synced")} · {time(state.synced)}</Text>}
          {readWarning && <Text accessibilityLiveRegion="polite" style={s.warn}>{w("部分会话暂时无法核对，可能还有待办未显示。", "Only some records could be checked. Other work may still be in progress.")}</Text>}
          {c && !opening && !agentAvailable && <Text style={s.warn}>{w("助手暂时离线，无法委托或答复。", "The assistant is offline. New work and replies are paused.")}</Text>}
          {pending > 0 && <Text style={s.warn}>{w(`${pending} 条消息尚未确认送达，不会重发`, `${pending} unconfirmed. Will not resend.`)}</Text>}
          {!gate.desktopOnline && reconnectError && <Text style={s.warn}>{w("重连失败", "Reconnect failed")}</Text>}
        </View>
        <Action label={gate.desktopOnline ? w("核对", "Check") : w("重连", "Reconnect")} icon={<RefreshCw color={ink.accent} size={14} />} disabled={state.busy}
          onPress={() => gate.desktopOnline ? refresh() : void remote.reconnect(desktopId).catch(() => setReconnectError(true))} />
      </View>}
      {state.busy || (state.loading && (!c || opening)) ? <ActivityIndicator color={ink.accent} /> : null}
      {!!state.notice && <View style={[s.note, s.row]}><Text accessibilityLiveRegion="polite" style={[s.text, s.fill]}>{state.notice}</Text><Pressable style={s.touch} accessibilityRole="button" accessibilityLabel={w("关闭", "Close")} onPress={state.dismiss}><X color={ink.accent} size={18} /></Pressable></View>}
      {scan.generating ? <Generating scan={scan} /> : common && c && <View style={s.fill}>
        {!initial && <View style={[s.fill, route && !guide.visible && { display: "none" }]}>
          {chat && <View style={[s.fill, (tab !== "chat" || guide.visible) && { display: "none" }]}>
            <Chat {...common} navigation={chatNav} chat={chat} draftKey={draftKey} covered={boardCovered || tab !== "chat" || !!menu} today={() => setTab("today")} />
          </View>}
          {tab === "activity" && <Board {...common} scan={scan} tab="activity" covered={boardCovered || !!menu}
            setTab={setTab} examplesHidden={examplesHidden} hideExamples={hideExamples} />}
          {(tab !== "chat" || guide.visible) && <View style={[s.fill, tab === "activity" && { display: "none" }]}>
            <Board {...common} scan={scan} tab={tab === "activity" || tab === "chat" ? "today" : tab} key={tab === "activity" ? "today" : tab}
              reader={reader} covered={boardCovered || tab === "activity"} setTab={setTab} examplesHidden={examplesHidden} hideExamples={hideExamples} />
          </View>}
          <View style={s.foot} onLayout={measure}>
            {(guide.visible || tab === "today" || tab === "projects") && <View ref={compose} onLayout={measure} style={s.inputBar}>
              <Pressable accessibilityRole="button" accessibilityLabel={w("选择帮忙方式", "Choose intent")} style={s.touch} onPress={() => setMenu("intent")}><Plus color={ink.accent} size={22} /></Pressable>
              <TextInput style={[s.field, s.flat]} accessibilityLabel={w("本机草稿", "Local draft")} placeholder={w("想让助手做什么？", "What do you need?")} placeholderTextColor={ink.muted}
                value={draft?.text ?? ""} onChangeText={text => c.edit(key, { text, ...(!draft && { autoIntent: true }) })} />
              <Pressable accessibilityRole="button" accessibilityLabel={w("核对目标与内容", "Review target and content")} style={s.touch} onPress={() => push({ page: "compose", target: {} })}>
                <View style={{ backgroundColor: ink.accent, borderRadius: 18, padding: 8 }}><ArrowUp size={20} color={ink.page} /></View>
              </Pressable>
            </View>}
            {(!keyboard || guide.visible) && <View style={s.row}>{tabs.map(([name, label, Icon, anchor]) => <Pressable key={name} disabled={!!opening} testID={name === "activity" ? "council-activity" : `council-tab-${name}`} accessibilityLabel={name === "activity" ? label : undefined} ref={anchor} onLayout={measure} accessibilityRole="tab" accessibilityState={{ selected: tab === name }} onPress={() => { if (c.page && ((name !== tab && (name === "results" || tab === "results")) || name === "activity" || name === "chat" || (name === "today" && !c.journal.all))) c.setPage(0); setTab(name); }} style={[s.fill, s.touch]}>
              <Icon size={18} color={tab === name ? ink.accent : ink.muted} /><Text style={[s.tabText, tab === name && s.tabActive]}>{label}</Text>
            </Pressable>)}</View>}
          </View>
        </View>}
        {/* Each project visit owns its filter, draft and reading position. Keep it mounted
            behind a conversation or brief, but drop it when popped or changing hosts. */}
        {stack.map((item, index) => (item === route || item.page === "project" || (item.page === "chatCard" && item.card.kind === "project")) &&
          <View key={`${index}:${item.page}`} style={[StyleSheet.absoluteFill, item !== route && { display: "none" }, guide.visible && { opacity: 0 }]}>
            {item.page === "newProject" ? <NewProject {...common} created={id => {
              Keyboard.dismiss();
              setStack(old => old[old.length - 1] !== item ? old : id ? [{ page: "project", projectId: id }] : []);
            }} /> : <Detail draftKey={draftKey} resumeChat={resumeChat} step={step} covered={item !== route || !!source.active || !!guide.visible} route={item} {...common}
              find={scan.canFind ? project => { setScanFocus(projectId); setStack([]); setTab("projects"); scan.find(project); } : undefined} />}
          </View>)}
      </View>}
    </Surface>
    {guide.visible && <Guide guide={guide} />}
    {source.overlay}
  </View>;
}
function Detail({ route, covered, find, step, draftKey, resumeChat, ...props }: ScreenProps & {
  step?: Step; route: Route; covered: boolean; find?: ReturnType<typeof useDiscovery>["find"]; draftKey: string; resumeChat(): void;
}) {
  const s = useStyles(); const w = useWords(); const l = labels(w);
  const { c, push } = props;
  switch (route.page) {
    case "chatCard": return <ChatDestination {...props} visit={route} render={target => <Detail {...props} draftKey={draftKey} resumeChat={resumeChat} route={target} covered={covered} find={find} />} />;
    case "focus": return <Focus {...props} step={step} covered={covered} batch={route.batch} />;
    case "compose": return <Compose {...props} target={route.target} onDelivered={route.onDelivered} />;
    case "work": return <WorkProcess {...props} route={route} />;
    case "replies": return <RecentReplies {...props} reviewId={route.reviewId} />;
    case "entry": return <EntryDetail {...props} entry={route.entry} artifactId={route.artifactId} resumeChat={resumeChat} />;
    case "project": return <Project key={route.projectId} {...props} projectId={route.projectId} covered={covered} find={find} />;
    case "session": return <SessionDetail {...props} sessionId={route.sessionId} />;
    case "memory": return <Memory {...props} projectId={route.projectId} memoryId={route.memoryId} />;
    case "receipts": return <Content>
      <View style={s.row}>
        <Text style={[s.title, s.fill]}>{w("发送记录", "Receipts")}</Text>
        <Action label={w("重新核对", "Refresh")} onPress={() => void c.refresh()} />
      </View>
      <Text style={s.hint}>{w("已送达不代表工作完成。", "Receipt does not mean the work is complete.")}</Text>
      {c.journal.pending.filter(x => !c.data.receipts.some(r => r.requestId === x.requestId)).map(item => <Card key={item.requestId}><Text style={s.warn}>{l.unknown}</Text><Disclosure label={w("查看发送编号", "Delivery details")}><Text selectable style={s.hint}>{item.requestId}</Text></Disclosure></Card>)}
      {!c.data.receipts.length && !c.journal.pending.length && <Text style={s.text}>{w("还没有投递记录。", "No receipts to show yet.")}</Text>}
      {c.data.receipts.map(r => <Card key={r.requestId}><Text style={s.title}>{[l[r.status], c.data.entries.find(x => x.id === r.entryId)?.title ?? c.data.sessions.find(x => x.id === r.sessionId)?.title].filter(Boolean).join(" · ")}</Text>
        {r.status === "rejected" && r.detail === "COUNCIL_EXPIRED" && <Text style={s.hint}>{problem(w, r.detail)}</Text>}
        <Disclosure label={w("查看发送编号", "Delivery details")}><Text selectable style={s.hint}>{r.requestId}</Text>
        {!!r.runId && <Text selectable style={s.hint}>{w("运行编号", "Run")} · {r.runId}</Text>}</Disclosure>
        {r.sessionId && <Action label={w("原会话", "Conversation")} disabled={!c.canOpen(r.sessionId)} onPress={() => c.openSession(r.sessionId!)} />}
      </Card>)}
    </Content>;
    case "drafts": {
      const live = new Map(questions(c.data).map(item => [answerKey(item), item]));
      const drafts = Object.entries(c.journal.drafts).filter(([key]) => !key.startsWith('["chat",') || (c.data.chat && key === draftKey));
      return <Content>
        <Text style={s.title}>{w("本机草稿", "Local drafts")}</Text>
        <Text style={s.hint}>{w("失效的原题只能查看原稿，不可重发。", "Expired questions retain notes only. They cannot be resent.")}</Text>
        {!drafts.length && <Text style={s.hint}>{w("暂无草稿", "No drafts")}</Text>}
        {drafts.map(([key, draft]) => {
          if (key === draftKey) return <Card key={key}>
            <Text style={s.title}>{w("对话", "Chat")} · {c.host}</Text>
            <Text selectable style={s.text}>{draft.text}</Text>
            <Action label={w("继续编辑", "Continue editing")} onPress={resumeChat} />
            <Action danger label={w("删除草稿", "Delete draft")} disabled={c.journal.pending.some(x => x.slot === key)} onPress={() => confirmAction(w, w("删除本机草稿？", "Delete local draft?"), c.host, () => c.edit(key, null))} />
          </Card>;
          const item = live.get(key);
          const [kind, projectId, id, version, workId, buildId] = JSON.parse(key) as (string | undefined)[];
          if (kind === "controlWork") {
            const work = c.data.entries.find(e => e.id === projectId);
            const route = c.data.workControl && correctionRoute(key, work);
            return <Card key={key}>
              <Text style={s.title}>{w("工作补充或改向", "Work correction")}</Text>
              <Text selectable style={s.text}>{draft.text}</Text>
              {route ? <Action label={w("继续编辑", "Continue editing")} onPress={() => push(route)} /> : <Text style={s.warn}>{w("原工作已变更或未载入，只能查看。", "Original work changed or not loaded. View only.")}</Text>}
              <Action danger label={w("删除草稿", "Delete draft")} disabled={c.journal.pending.some(x => x.slot === key)} onPress={() => confirmAction(w, w("删除本机草稿？", "Delete local draft?"), c.host, () => c.edit(key, null))} />
            </Card>;
          }
          const entry = c.data.entries.find(x => x.id === id && x.buildId === version);
          return <Card key={key}>
            <Text selectable style={s.hint}>{[projectId && (c.data.projects.find(x => x.id === projectId)?.name ?? w("项目不可用", "Project unavailable")),
              id && (c.data.sessions.find(x => x.id === id)?.title ?? entry?.title ?? w("原记录未载入", "Source not loaded")), kind !== "answer" && version, buildId].filter(Boolean).join(" · ")}</Text>
            {!!draft.selected?.length && <Text selectable style={s.title}>{draft.selected.map(id => item?.session.question?.options.find(o => o.id === id)?.label ?? id).join(" · ")}</Text>}
            <Text selectable style={s.text}>{[draft.text, draft.evidence, draft.accept, draft.check, draft.target].filter(Boolean).join("\n")}</Text>
            {item && <Action label={w("回到原题", "Resume question")} onPress={() => push({ page: "focus", batch: [item] })} />}
            {kind === "compose" && <Action label={w("继续编辑", "Continue editing")} onPress={() => push({ page: "compose", target: { projectId: projectId || undefined, sessionId: id || undefined, cwd: version || undefined, workId: workId || undefined, buildId: buildId || undefined } })} />}
            {entry && <Action label={w("查看原记录", "View record")} onPress={() => push({ page: "entry", entry })} />}
            <Action danger label={w("删除草稿", "Delete draft")} disabled={c.journal.pending.some(x => x.slot === key)} onPress={() => confirmAction(w, w("删除本机草稿？", "Delete local draft?"), c.host, () => c.edit(key, null))} />
          </Card>;
        })}
      </Content>;
    }
  }
}
