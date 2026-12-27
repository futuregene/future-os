import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { BackHandler, Pressable, StyleSheet, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Activity, ChevronDown, ChevronLeft, Ellipsis, Folder, Plus, ScrollText } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { computerLabel } from "../../remote/deviceName";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Brand, useInk, useStyles, useWords } from "./ui";
import { ownerKey, type Origin, type Feed, type Progress, type Step, type Ticket, type Visit } from "./fleet";
import { FleetFeed, deviceKey, type Device, type Reading } from "./FleetFeed";
import { FleetBoard } from "./FleetBoard";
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
  const { desktops } = useRemoteControls();
  const devices: Device[] = desktops.filter(d => d.desktopId && d.pairId && desktops.filter(x => x.desktopId === d.desktopId).length === 1)
    .map(d => ({ desktopId: d.desktopId, pairId: d.pairId, name: computerLabel(desktops, d.desktopId) }));
  const [readings, setReadings] = useState<Map<string, Reading>>(new Map());
  const [revision, bump] = useState(0);
  const [filter, choose] = useState("");
  const [tab, selectTab] = useState<Tab>("today");
  const [menu, setMenu] = useState<Menu>();
  const [visit, show] = useState<Visit>();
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
  const open = (feed: Feed, route?: Route) => {
    if (active.current.includes(feed)) show({ owner: origin(feed), route });
  };
  const review = (tickets: Ticket[]) => {
    if (!tickets.length || tickets.some(t => !active.current.includes(t.feed))) return;
    setBatch({ targets: tickets.map(t => ({ owner: origin(t.feed), key: answerKey(t.item), run: t.item.session.runId })), results: [] });
  };
  const ready = current && identity(current.owner);
  useEffect(() => {
    if (ready) return;
    const sub = BackHandler.addEventListener("hardwareBackPress", () => { if (covered) back(); else onBack(); return true; });
    return () => sub.remove();
  }, [covered, ready, onBack]);
  const all = w("全部电脑", "All computers");
  const titles = { filter: w("筛选电脑", "Filter computers"), work: w("在哪台电脑上开始？", "Where should work start?"),
    computer: w("打开单台电脑", "Open one computer"), more: w("更多", "More"), settings: w("设置哪台电脑？", "Which computer’s settings?") };
  const status = { ready: w("已同步", "Synced"), offline: w("离线", "Offline"), blocked: w("暂无控制权", "No control"), failed: w("同步失败", "Sync failed"),
    loading: w("正在连接", "Connecting"), disabled: w("未登录或未启用", "Signed out or off"), unsupported: w("需要更新", "Update needed") };
  const options = menu === "more" ? [
    { value: "refresh", label: w("重新核对", "Refresh") }, { value: "computer", label: titles.computer },
    { value: "settings", label: w("每台电脑的设置", "Computer settings") },
  ] : [
    ...(menu === "filter" ? [{ value: "", label: all }] : []),
    ...machines.filter(m => (menu !== "work" && menu !== "computer") || m.reading.state === "ready").map(({ device, key, reading }) => ({ value: key, label: device.name, description: status[reading.state] })),
  ];
  const select = (value: string) => {
    if (menu === "more") {
      if (value === "refresh") bump(n => n + 1);
      if (value === "computer" || value === "settings") setMenu(value);
      return;
    }
    const machine = machines.find(m => m.key === value);
    if (menu === "filter") choose(value);
    else if (machine && menu === "settings") settings(machine.device);
    else if (machine?.reading.state === "ready") open(machine.reading.feed, menu === "work" ? { page: "compose", target: {} } : undefined);
  };
  const unavailable = focused ? focused.reading.state !== "ready" : feeds.length !== machines.length;
  const tabs = [["today", w("奏折", "Today"), ScrollText], ["projects", w("项目", "Projects"), Folder], ["activity", w("运行中", "Activity"), Activity]] as const;
  const padding = { paddingTop: safe.top, paddingBottom: safe.bottom, paddingLeft: safe.left, paddingRight: safe.right };
  return <View style={s.screen}>
    {machines.map(({ device, key }) => <DesktopScope key={key} desktopId={device.desktopId}>
      <FleetFeed device={device} update={update} paused={covered} revision={revision} />
    </DesktopScope>)}
    <View style={[s.screen, padding, covered && { display: "none" }]} accessibilityElementsHidden={covered} importantForAccessibility={covered ? "no-hide-descendants" : "auto"}>
      {!covered && <View style={s.head}>
        <Pressable accessibilityLabel={w("返回", "Back")} accessibilityRole="button" style={s.touch} onPress={onBack}><ChevronLeft color={ink.ink} size={22} /></Pressable>
        <Brand heading="unfold" />
        <Pressable accessibilityLabel={titles.filter} testID="fleet-filter" accessibilityRole="button" style={[s.row, s.fill, s.device]} onPress={() => setMenu("filter")}>
          <Text style={s.deviceName} numberOfLines={1}>{focused?.device.name ?? w("全部电脑", "All")}</Text><ChevronDown size={15} color={ink.accent} />
        </Pressable>
        <Pressable accessibilityLabel={titles.more} accessibilityRole="button" style={s.touch} onPress={() => setMenu("more")}><Ellipsis color={ink.ink} size={21} /></Pressable>
      </View>}
      {menu && <SelectionSheet key={menu} visible title={titles[menu]} options={options} selectedValue={menu === "filter" ? filter : null}
        onClose={() => setMenu(undefined)} onSelect={select} closeLabel={w("关闭", "Close")} emptyLabel={w("没有可用电脑", "No computers available")} />}
      <View style={[s.row, { paddingHorizontal: 15 }]}>
        <Text numberOfLines={1} style={[s.fill, unavailable ? s.warn : s.hint]}>{focused ? status[focused.reading.state] : w(`已同步 ${feeds.length}/${machines.length} 台电脑`, `${feeds.length}/${machines.length} computers synced`)}</Text>
        <Action compact label={w("新工作", "New work")} disabled={!visible.length} icon={<Plus size={16} color={ink.accent} />}
          onPress={() => { if (focused && visible[0]) open(visible[0], { page: "compose", target: {} }); else setMenu("work"); }} />
      </View>
      {unavailable && <Pressable accessibilityLabel={w("查看连接状态", "Check connections")} style={s.note} accessibilityRole="button" onPress={() => setMenu("filter")}>
        <Text style={s.hint} numberOfLines={2}>{(focused ? [focused] : machines).filter(m => m.reading.state !== "ready").map(m => `${m.device.name} · ${status[m.reading.state]}`).join("　")}</Text>
      </Pressable>}
      {visible.length ? <FleetBoard key={JSON.stringify([tab, filter])} feeds={visible} tab={tab} covered={covered || !!menu} open={open} review={review} browse={feed => open(feed)} />
        : <View style={s.fill}><Action label={w("重新核对", "Refresh")} onPress={() => bump(n => n + 1)} /></View>}
      <View style={[s.row, s.foot]}>{tabs.map(([id, label, Icon]) => <Pressable key={id} accessibilityRole="tab" accessibilityState={{ selected: id === tab }} style={[s.fill, s.touch, s.wrap]} onPress={() => selectTab(id)}>
        <Icon size={17} color={tab === id ? ink.accent : ink.muted} /><Text style={tab === id ? s.actionText : s.hint}>{label}</Text>
      </Pressable>)}</View>
    </View>
    {covered && <View style={[s.screen, StyleSheet.absoluteFill]} accessibilityViewIsModal>
      {current && ready ? detail(current, back, ready, step) : <View style={[s.inset, padding, { margin: 16 }]}>
        {batch && !target ? <><Text style={s.hero}>{w("本批到这里", "End of this batch")}</Text>
          <Text style={s.text}>{w(`已送达 ${batch.results.filter(x => x === "sent").length} · 已稍后 ${batch.results.filter(x => x === "snoozed").length} · 跳过或待核对 ${batch.results.filter(x => x === "skipped" || x === "pending").length}`,
            `Received ${batch.results.filter(x => x === "sent").length} · Snoozed ${batch.results.filter(x => x === "snoozed").length} · Skipped or unconfirmed ${batch.results.filter(x => x === "skipped" || x === "pending").length}`)}</Text></>
          : <><Text style={s.warn}>{w("来源或原题已变化，未自动转交其他电脑。", "Source or question changed. Nothing was redirected.")}</Text>
            {target && <Action label={w("跳过这一件", "Skip this item")} onPress={() => next("skipped")} />}</>}
        <Action primary label={w("返回汇总", "Back to overview")} onPress={back} />
      </View>}
    </View>}
  </View>;
}
