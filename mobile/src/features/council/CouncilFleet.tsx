import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { BackHandler, Keyboard, Pressable, StyleSheet, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Activity, MessagesSquare, PackageOpen, ChevronDown, ChevronLeft, Ellipsis, Folder, ListTodo } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Brand, Content, useFleetOutline, useInk, useKeyboardVisible, useStyles, useWords } from "./ui";
import { ownerKey, type Origin, type Feed, type Progress, type Step, type Ticket, type Visit } from "./fleet";
import { FleetFeed, councilDevices, deviceKey, type Device, type Reading } from "./FleetFeed";
import { readLastComputer, rememberComputer } from "./reader";
import { ReviewSummary } from "./ReviewSummary";
import { Running } from "./Running";
import { FleetBoard } from "./FleetBoard";
import type { ChatNavigation } from "./Chat";
import { FleetChat } from "./FleetChat";
import { hasThread } from "./FleetChatHistory";
import { answerKey, questions, type Route, type Tab } from "./routes";

// Freeze identity and order, never a menu index, selected desktop or transcript.
interface Target { owner: Origin; key: string; run?: string }
interface Batch { targets: Target[]; results: Progress[] }
const origin = ({ desktopId, pairId, scopeId }: Feed): Origin => ({ desktopId, pairId, scopeId });
type Menu = "filter" | "more" | "settings" | "work" | "computer";
export function Fleet({ onBack, settings, detail, desktopId, startCombined }: {
  startCombined: boolean;
  desktopId: string;
  onBack(): void;
  settings(device: Device): void;
  detail(visit: Visit, back: () => void, feed: Feed, step?: Step): ReactNode;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk(); const safe = useSafeAreaInsets();
  const outline = useFleetOutline();
  const { desktops } = useRemoteControls();
  const devices = councilDevices(desktops);
  const [readings, setReadings] = useState<Map<string, Reading>>(new Map());
  const [revision, bump] = useState(0);
  // Undefined while restoring, null only for an explicitly combined view. Never
  // redirect an open composer to a different machine when its owner disconnects.
  const [filter, choose] = useState<string | null | undefined>(startCombined ? null : undefined);
  const [saved, restore] = useState<string | null>();
  const [waited, setWaited] = useState(false);
  useEffect(() => {
    if (filter !== undefined) return;
    void readLastComputer().then(restore);
    // A sleeping preferred host must not block a working one indefinitely.
    const timer = setTimeout(() => setWaited(true), 1200);
    return () => clearTimeout(timer);
  }, [filter]);
  const [chosen, selectTab] = useState<Tab>();
  const [sentTo, setSentTo] = useState<Record<string, number>>({});
  const chatNav = useRef<ChatNavigation>(null);
  const keyboard = useKeyboardVisible();
  const [menu, setMenu] = useState<Menu>();
  const [visit, show] = useState<Visit>();
  const [notice, notify] = useState<{ owner: Origin; kind: "idea" | "work" }>();
  const [batch, setBatch] = useState<Batch>();
  const update = useCallback((key: string, value?: Reading) => {
    setReadings(current => {
      const next = new Map(current);
      if (value) next.set(key, value);
      else next.delete(key);
      return next;
    });
  }, []);
  const machines = devices.map(device => {
    const key = deviceKey(device);
    return { device, key, reading: readings.get(key) ?? { state: "loading" as const } };
  });
  const feeds = machines.flatMap(m => m.reading.state === "ready" ? [m.reading.feed] : []);
  const preferred = machines.find(m => m.key === saved) ?? machines.find(m => m.device.desktopId === desktopId);
  if (filter === undefined && feeds.length && (waited || (saved !== undefined && preferred?.reading.state !== "loading"))) {
    choose(preferred?.reading.state === "ready" ? preferred.key : deviceKey(feeds[0]!));
  }
  const combined = filter === null;
  const focused = feeds.find(f => deviceKey(f) === filter);
  const visible = combined ? feeds : focused ? [focused] : [];
  const chats = visible.filter(hasThread);
  const hasChat = chats.length > 0;
  const tab = !chosen || (chosen === "chat" && !hasChat) ? (hasChat ? "chat" : "today") : chosen;
  const active = useRef<Feed[]>([]);
  useLayoutEffect(() => { active.current = feeds; return () => { active.current = []; }; });
  const identity = (o: Origin) => feeds.find(f => ownerKey(f) === ownerKey(o));
  const target = batch?.targets[batch.results.length];
  const feed = target && identity(target.owner);
  const item = feed && questions(feed.data).find(q => answerKey(q) === target.key && q.session.runId === target.run);
  const current = target && item ? { owner: target.owner, route: { page: "focus" as const, batch: [item] } } : visit;
  const covered = !!(batch || visit);
  const back = () => {
    show(undefined); setBatch(undefined); bump(n => n + 1);
  };
  const next = (result: Progress) => setBatch(prev => prev && prev === batch ? { ...prev, results: [...prev.results, result] } : prev);
  const step = batch && target && feed ? { reader: feed.reader, index: batch.results.length, total: batch.targets.length, next } : undefined;
  const recipient = notice && visible.find(f => ownerKey(f) === ownerKey(notice.owner));
  const open = (feed: Feed, route?: Route) => {
    if (!active.current.includes(feed)) return;
    Keyboard.dismiss();
    notify(undefined);
    const owner = origin(feed);
    show({ owner, route: route?.page === "compose" ? { ...route, onDelivered: kind => notify({ owner, kind }) } : route });
  };
  const review = (tickets: Ticket[]) => {
    if (!tickets.length || tickets.some(t => !active.current.includes(t.feed))) return;
    notify(undefined);
    setBatch({ targets: tickets.map(t => ({ owner: origin(t.feed), key: answerKey(t.item), run: t.item.session.runId })), results: [] });
  };
  const ready = current && identity(current.owner);
  const sent = batch?.results.filter(x => x === "sent").length ?? 0;
  const leave = () => {
    if (tab === "chat" && chatNav.current?.back()) return;
    if (tab === "activity") selectTab(undefined); else onBack();
  };
  useEffect(() => {
    if (ready) return;
    const sub = BackHandler.addEventListener("hardwareBackPress", () => { if (covered) back(); else leave(); return true; });
    return () => sub.remove();
  });
  const merged = w("合并查看", "Combined view");
  const name = combined ? merged : focused?.name ?? w("选择电脑", "Choose computer");
  const titles = { filter: w("选择电脑", "Choose computer"), work: w("在哪台电脑上开始？", "Where should work start?"),
    computer: w("打开单台电脑", "Open one computer"), more: w("更多", "More"), settings: w("设置哪台电脑？", "Which computer’s settings?") };
  const options = menu === "more" ? [
    ...(tab === "chat" ? [{ value: "search", label: w("搜索消息", "Search messages") }] : []),
    ...(visible.length ? [{ value: "new", label: w("交代工作", "New work") }] : []),
    ...(!combined && feeds.length > 1 ? [{ value: "combined", label: merged }] : []),
    ...(hasChat ? [{ value: "activity", label: w("运行中", "Running") }] : []),
    { value: "refresh", label: w("刷新", "Refresh") }, { value: "computer", label: titles.computer },
    { value: "settings", label: w("每台电脑的设置", "Computer settings") },
  ] : (menu === "settings" ? devices : feeds).map(device => ({ value: deviceKey(device), label: device.name }));
  const select = (value: string) => {
    if (menu === "more") {
      if (value === "search" && tab === "chat") chatNav.current?.search();
      if (value === "new" && visible.length) {
        if (focused) open(focused, { page: "compose", target: {} });
        else setMenu("work");
      }
      if (value === "combined" && feeds.length > 1) choose(null);
      if (value === "refresh") bump(n => n + 1);
      if (value === "activity") selectTab("activity");
      if (value === "computer" || value === "settings") setMenu(value);
      return;
    }
    const machine = machines.find(m => m.key === value);
    if (menu === "filter") {
      if (machine?.reading.state !== "ready") return;
      choose(value);
      rememberComputer(value);
    } else if (machine && menu === "settings") settings(machine.device);
    else if (machine?.reading.state === "ready") {
      if (menu === "computer") rememberComputer(value);
      open(machine.reading.feed, menu === "work" ? { page: "compose", target: {} } : undefined);
    }
  };
  const unavailable = combined && feeds.length !== machines.length;
  const board = { feeds: visible, unavailable, open, review, single: !combined };
  const tabs = [
    ...(hasChat ? [["chat", w("对话", "Chat"), MessagesSquare] as const] : []),
    ["today", w("待办", "To-dos"), ListTodo], ["projects", w("项目", "Projects"), Folder], ["results", w("成果", "Results"), PackageOpen],
    ...(!hasChat ? [["activity", w("运行中", "Running"), Activity] as const] : []),
  ] as const;
  const padding = { paddingTop: safe.top, paddingBottom: safe.bottom, paddingLeft: safe.left, paddingRight: safe.right };
  return <View style={s.fleetScreen}>
    {machines.map(({ device, key }) => <DesktopScope key={key} desktopId={device.desktopId}>
      <FleetFeed device={device} update={update} paused={covered} revision={revision + (sentTo[key] ?? 0)} />
    </DesktopScope>)}
    <View style={[s.fleetScreen, padding, covered && { display: "none" }]} accessibilityElementsHidden={covered} importantForAccessibility={covered ? "no-hide-descendants" : "auto"}>
      {!covered && <View style={[s.head, outline]}>
        <Pressable accessibilityLabel={w("返回", "Back")} accessibilityRole="button" style={s.touch} onPress={leave}><ChevronLeft color={ink.ink} size={22} /></Pressable>
        <Brand heading="unfold" />
        <Pressable accessibilityLabel={titles.filter} accessibilityValue={{ text: name }} testID="fleet-filter" accessibilityRole="button" style={[s.row, s.fill, s.device]} onPress={() => setMenu("filter")}>
          <Text style={s.deviceName} numberOfLines={1} ellipsizeMode="middle">{name}</Text>
          <ChevronDown size={15} color={ink.accent} />
        </Pressable>
        <Pressable accessibilityLabel={titles.more} accessibilityRole="button" style={s.touch} onPress={() => setMenu("more")}><Ellipsis color={ink.ink} size={21} /></Pressable>
      </View>}
      {menu && <SelectionSheet key={menu} visible title={titles[menu]} options={options} selectedValue={menu === "filter" && focused ? deviceKey(focused) : null}
        onClose={() => setMenu(undefined)} onSelect={select} closeLabel={w("关闭", "Close")} emptyLabel={w("没有可用电脑", "No computers available")} />}
      {recipient && <View style={[s.note, s.row, outline]}>
        <Text style={[s.accent, s.fill]} accessibilityLiveRegion="polite">{notice.kind === "idea"
          ? w(`想法已保存在「${recipient.name}」，没有开始工作。`, `Idea saved on ${recipient.name}. No work started.`)
          : w(`「${recipient.name}」已收到。交付后可在「成果」查看。`, `${recipient.name} received your request. Deliveries will appear in Results.`)}</Text>
        <Action compact label={w("知道了", "Dismiss")} onPress={() => notify(undefined)} />
      </View>}
      {tab === "chat" ? <FleetChat key={focused?.reader ?? "combined"} feeds={chats} single={!combined} covered={covered} navigation={chatNav} open={open}
        approvals={visible.reduce((total, f) => total + f.data.sessions.filter(x => x.status === "approval").length, 0)}
        refresh={feed => { const key = deviceKey(feed); setSentTo(old => ({ ...old, [key]: (old[key] ?? 0) + 1 })); }} /> : visible.length ? <>
        {tab === "activity" && <FleetBoard key={filter} {...board} tab="activity" covered={covered || !!menu} />}
        <View style={[s.fill, tab === "activity" && { display: "none" }]}>
          <FleetBoard key={filter} {...board} tab={tab === "activity" ? "today" : tab} covered={covered || !!menu || tab === "activity"} />
        </View>
      </> : <Content>
        <Text style={s.hint}>{feeds.length ? w("请选择工作电脑", "Choose a work computer")
          : machines.some(m => m.reading.state === "loading") ? w("正在连接…", "Connecting…")
          : w("暂无可用电脑", "No computers available")}</Text>
        {tab === "activity" && <Running sources={[]} partial covered={covered || !!menu} />}
        <Action label={w("刷新", "Refresh")} onPress={() => bump(n => n + 1)} />
      </Content>}
      {(!keyboard || tab !== "chat") && <View style={[s.row, s.foot, outline]}>{tabs.map(([id, label, Icon]) => <Pressable key={id} testID={id === "activity" ? "council-activity" : `council-tab-${id}`} accessibilityLabel={id === "activity" ? label : undefined} accessibilityRole="tab" accessibilityState={{ selected: id === tab }} style={[s.fill, s.touch]} onPress={() => { Keyboard.dismiss(); selectTab(id); }}>
        <Icon size={18} color={tab === id ? ink.accent : ink.muted} /><Text style={[s.tabText, tab === id && s.tabActive]}>{label}</Text>
      </Pressable>)}</View>}
    </View>
    {covered && <View style={[s.fleetScreen, StyleSheet.absoluteFill]} accessibilityViewIsModal>
      {current && ready ? detail(current, back, ready, step) : <View style={[s.fleetScreen, padding]}><Content><View style={[s.inset, outline, { gap: 16, borderWidth: 1 }]}>
        {batch && !target ? <ReviewSummary sent={sent}
          snoozed={batch.results.filter(x => x === "snoozed").length} pending={batch.results.filter(x => x === "pending").length}
          skipped={batch.results.filter(x => x === "skipped").length} />
          : <><Text style={s.warn}>{w("暂时打不开原问题。没有把答复发给别的电脑。", "Source or question changed. Nothing was redirected.")}</Text>
            {target && <Action label={w("跳过这一件", "Skip this item")} onPress={() => next("skipped")} />}</>}
        <Action primary label={w("返回首页", "Back to overview")} onPress={back} />
        {!target && !!sent && <Action label={w("查看工作进展", "View progress")} onPress={() => { selectTab("activity"); back(); }} />}
      </View></Content></View>}
    </View>}
  </View>;
}
