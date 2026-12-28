import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { BackHandler, Keyboard, Pressable, StyleSheet, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Activity, MessagesSquare, PackageOpen, ChevronDown, ChevronLeft, Ellipsis, Folder, Plus, ScrollText } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { computerLabel } from "../../remote/deviceName";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Brand, Content, useCompactHeader, useFleetOutline, useInk, useStyles, useWords } from "./ui";
import { ownerKey, type Origin, type Feed, type Progress, type Step, type Ticket, type Visit } from "./fleet";
import { FleetFeed, deviceKey, type Device, type Reading } from "./FleetFeed";
import { ReviewSummary } from "./ReviewSummary";
import { Running } from "./Running";
import { FleetBoard } from "./FleetBoard";
import { FleetChat } from "./FleetChat";
import { hasThread } from "./FleetChatHistory";
import { answerKey, questions, type Route, type Tab } from "./routes";

// Freeze identity and order, never a menu index, selected desktop or transcript.
interface Target { owner: Origin; key: string; run?: string }
interface Batch { targets: Target[]; results: Progress[] }
const origin = ({ desktopId, pairId, scopeId }: Feed): Origin => ({ desktopId, pairId, scopeId });
type Menu = "filter" | "more" | "settings" | "work" | "computer";
export function Fleet({ onBack, settings, detail }: {
  onBack(): void;
  settings(device: Device): void;
  detail(visit: Visit, back: () => void, feed: Feed, step?: Step): ReactNode;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk(); const safe = useSafeAreaInsets();
  const outline = useFleetOutline();
  const { desktops } = useRemoteControls();
  const devices: Device[] = desktops.filter(d => d.desktopId && d.pairId && desktops.filter(x => x.desktopId === d.desktopId).length === 1)
    .map(d => ({ desktopId: d.desktopId, pairId: d.pairId, name: computerLabel(desktops, d.desktopId) }));
  const [readings, setReadings] = useState<Map<string, Reading>>(new Map());
  const [revision, bump] = useState(0);
  const [filter, choose] = useState("");
  const [chosen, selectTab] = useState<Tab>();
  const [sentTo, setSentTo] = useState<Record<string, number>>({});
  const chatBack = useRef<(() => boolean) | undefined>(undefined);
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
  const focused = machines.find(m => m.key === filter);
  const visible = focused ? feeds.filter(f => deviceKey(f) === filter) : feeds;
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
    if (tab === "chat" && chatBack.current?.()) return;
    if (tab === "activity") selectTab(undefined); else onBack();
  };
  useEffect(() => {
    if (ready) return;
    const sub = BackHandler.addEventListener("hardwareBackPress", () => { if (covered) back(); else leave(); return true; });
    return () => sub.remove();
  });
  const all = w("全部电脑", "All computers");
  const titles = { filter: w("筛选电脑", "Filter computers"), work: w("在哪台电脑上开始？", "Where should work start?"),
    computer: w("打开单台电脑", "Open one computer"), more: w("更多", "More"), settings: w("设置哪台电脑？", "Which computer’s settings?") };
  const status = { ready: w("已连接", "Connected"), offline: w("离线", "Offline"), blocked: w("暂时无法查看", "No control"), failed: w("没能获取最新消息", "Couldn’t refresh"),
    loading: w("正在连接", "Connecting"), disabled: w("未登录或未启用", "Signed out or off"), unsupported: w("需要更新", "Update needed") };
  const compact = useCompactHeader();
  const synced = `${feeds.length}/${machines.length}`;
  const connection = focused ? status[focused.reading.state] : w(`已连接 ${synced} 台电脑`, `${synced} computers synced`);
  const indicator = compact && !focused ? w(`${synced} 已连接`, `${synced} synced`) : connection;
  const options = menu === "more" ? [
    ...(hasChat ? [{ value: "activity", label: w("运行中", "Running") }] : []),
    { value: "refresh", label: w("刷新", "Refresh") }, { value: "computer", label: titles.computer },
    { value: "settings", label: w("每台电脑的设置", "Computer settings") },
  ] : [
    ...(menu === "filter" ? [{ value: "", label: all }] : []),
    ...machines.filter(m => (menu !== "work" && menu !== "computer") || m.reading.state === "ready").map(({ device, key, reading }) => ({ value: key, label: device.name, description: status[reading.state] })),
  ];
  const select = (value: string) => {
    if (menu === "more") {
      if (value === "refresh") bump(n => n + 1);
      if (value === "activity") selectTab("activity");
      if (value === "computer" || value === "settings") setMenu(value);
      return;
    }
    const machine = machines.find(m => m.key === value);
    if (menu === "filter") choose(value);
    else if (machine && menu === "settings") settings(machine.device);
    else if (machine?.reading.state === "ready") open(machine.reading.feed, menu === "work" ? { page: "compose", target: {} } : undefined);
  };
  const unavailable = focused ? focused.reading.state !== "ready" : feeds.length !== machines.length;
  const board = { feeds: visible, unavailable, open, review, browse: (feed: Feed) => open(feed) };
  const tabs = [
    ...(hasChat ? [["chat", w("对话", "Chat"), MessagesSquare] as const] : []),
    ["today", w("奏折", "Today"), ScrollText], ["projects", w("项目", "Projects"), Folder], ["results", w("成果", "Results"), PackageOpen],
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
        <Pressable accessibilityLabel={titles.filter} accessibilityValue={{ text: `${focused?.device.name ?? all} · ${connection}` }} testID="fleet-filter" accessibilityRole="button" style={[s.row, s.fill, s.device]} onPress={() => setMenu("filter")}>
          <View style={{ flexShrink: 1 }}>
            <Text style={s.deviceName} numberOfLines={1} ellipsizeMode="middle">{focused?.device.name ?? w("全部电脑", "All")}</Text>
            <Text style={s.hint} numberOfLines={1}>{indicator}</Text>
          </View>
          <ChevronDown size={15} color={ink.accent} />
        </Pressable>
        {tab !== "chat" && <Pressable testID="fleet-new-work" accessibilityRole="button" accessibilityLabel={w("交代工作", "New work")} accessibilityState={{ disabled: !visible.length }}
          style={[s.touch, !visible.length && s.disabled]} disabled={!visible.length}
          onPress={() => { if (focused && visible[0]) open(visible[0], { page: "compose", target: {} }); else setMenu("work"); }}>
          <Plus size={21} color={ink.accent} />
        </Pressable>}
        <Pressable accessibilityLabel={titles.more} accessibilityRole="button" style={s.touch} onPress={() => setMenu("more")}><Ellipsis color={ink.ink} size={21} /></Pressable>
      </View>}
      {menu && <SelectionSheet key={menu} visible title={titles[menu]} options={options} selectedValue={menu === "filter" ? filter : null}
        onClose={() => setMenu(undefined)} onSelect={select} closeLabel={w("关闭", "Close")} emptyLabel={w("没有可用电脑", "No computers available")} />}
      {recipient && <View style={[s.note, s.row, outline]}>
        <Text style={[s.accent, s.fill]} accessibilityLiveRegion="polite">{notice.kind === "idea"
          ? w(`想法已保存在「${recipient.name}」，没有开始工作。`, `Idea saved on ${recipient.name}. No work started.`)
          : w(`「${recipient.name}」已收到。交付后可在「成果」查看。`, `${recipient.name} received your request. Deliveries will appear in Results.`)}</Text>
        <Action compact label={w("知道了", "Dismiss")} onPress={() => notify(undefined)} />
      </View>}
      {unavailable && <Pressable accessibilityLabel={w("查看连接状态", "Check connections")} style={[s.control, s.note, outline]} accessibilityRole="button" onPress={() => setMenu("filter")}>
        <Text style={s.hint} numberOfLines={2}>{(focused ? [focused] : machines).filter(m => m.reading.state !== "ready").map(m => `${m.device.name} · ${status[m.reading.state]}`).join("　")}</Text>
      </Pressable>}
      {tab === "chat" ? <FleetChat key={filter} feeds={chats} single={!!focused || machines.length === 1} covered={covered} back={chatBack} open={open}
        approvals={visible.reduce((total, f) => total + f.data.sessions.filter(x => x.status === "approval").length, 0)}
        refresh={feed => { const key = deviceKey(feed); setSentTo(old => ({ ...old, [key]: (old[key] ?? 0) + 1 })); }} /> : visible.length ? <>
        {tab === "activity" && <FleetBoard key={filter} {...board} tab="activity" covered={covered || !!menu} />}
        <View style={[s.fill, tab === "activity" && { display: "none" }]}>
          <FleetBoard key={filter} {...board} tab={tab === "activity" ? "today" : tab} covered={covered || !!menu || tab === "activity"} />
        </View>
      </> : <Content>
        {tab === "activity" && <Running sources={[]} partial covered={covered || !!menu} />}
        <Action label={w("刷新", "Refresh")} onPress={() => bump(n => n + 1)} />
      </Content>}
      <View style={[s.row, s.foot, outline]}>{tabs.map(([id, label, Icon]) => <Pressable key={id} testID={id === "activity" ? "council-activity" : `council-tab-${id}`} accessibilityLabel={id === "activity" ? label : undefined} accessibilityRole="tab" accessibilityState={{ selected: id === tab }} style={[s.fill, s.touch]} onPress={() => { Keyboard.dismiss(); selectTab(id); }}>
        <Icon size={17} color={tab === id ? ink.accent : ink.muted} /><Text style={tab === id ? s.actionText : s.hint}>{label}</Text>
      </Pressable>)}</View>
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
