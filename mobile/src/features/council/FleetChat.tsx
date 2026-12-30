import { useCallback, useImperativeHandle, useLayoutEffect, useRef, useState, type ComponentRef, type Ref } from "react";
import { Keyboard, KeyboardAvoidingView, Platform, Pressable, ScrollView, Text, TextInput, View } from "react-native";
import { ArrowDown, ChevronDown, X } from "lucide-react-native";
import type { CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import { DesktopScope } from "../../remote/RemoteContext";
import { useKeyboardHeight } from "../../lib/useKeyboardHeight";
import { SelectionSheet } from "../../components/SelectionSheet";
import type { ChatNavigation } from "./Chat";
import { ChatRow } from "./ChatRow";
import { ChatIntro } from "./ChatComposer";
import { Action, Content, Disclosure, Pick, useInk, useStyles, useWords } from "./ui";
import { combine, lineKey, useFleetHistory, useHostSearch, type ChatFeed, type Line } from "./FleetChatHistory";
import { FleetChatComposer } from "./FleetChatComposer";
import type { Feed, HistoryReader } from "./fleet";
import type { Route } from "./routes";

interface Props {
  feeds: ChatFeed[]; single: boolean; covered: boolean; approvals: number; navigation: Ref<ChatNavigation>;
  open(feed: Feed, route: Route): void; refresh(feed: Feed): void;
}
interface Focus { reader: HistoryReader; id: string; messages?: CouncilChatMessage[] }

export function FleetChat({ feeds, single, covered, approvals, navigation, open, refresh }: Props) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const keyboard = useKeyboardHeight();
  const { sources, lines, earlier } = useFleetHistory(feeds, covered);
  // Never fall back to a different computer just because the chosen one left.
  const [destination, choose] = useState(single ? feeds[0]?.reader : undefined);
  const [picker, pick] = useState<"chat" | "search">();
  const [request, toggle] = useState<Line>();
  const [selected, select] = useState<CouncilChatQuote[]>();
  const [warning, warn] = useState("");
  const [stack, visit] = useState<Focus[]>([]);
  const [limit, show] = useState(48);
  const [away, setAway] = useState(false);
  const target = feeds.find(f => f.reader === destination);
  const search = useHostSearch(target);
  const focus = stack.at(-1);
  const source = sources.find(x => x.feed.history === focus?.reader);
  const index = sources.find(x => x.feed === target);
  const hidden = covered || !!source || !!search.visible;
  const scroll = useRef<ComponentRef<typeof ScrollView>>(null);
  const dismissExcerpt = useRef<(() => boolean) | null>(null);
  const position = useRef({ top: 0, follow: true });
  const live = useRef<ChatFeed[]>([]);
  const consumed = useCallback((message = "") => { toggle(undefined); warn(message); }, []);
  const current = (feed: ChatFeed) => live.current.includes(feed);
  const home = () => {
    position.current.follow = true;
    scroll.current?.scrollToEnd({ animated: false });
    setAway(false);
  };
  const restore = () => {
    if (hidden) return;
    if (position.current.follow) scroll.current?.scrollToEnd({ animated: false });
    else scroll.current?.scrollTo({ y: position.current.top, animated: false });
  };
  if (focus && !source) visit([]);
  if (request && (covered || request.feed.history !== target?.history)) toggle(undefined);
  useLayoutEffect(() => {
    live.current = covered ? [] : feeds;
    return () => { live.current = []; };
  }, [covered, feeds]);
  const goBack = () => {
    Keyboard.dismiss();
    if (dismissExcerpt.current?.()) return true;
    if (focus) visit(stack.slice(0, -1));
    else if (search.visible) search.close();
    else return false;
    return true;
  };
  useImperativeHandle(navigation, () => ({
    back: goBack,
    search() {
      if (source || search.visible) return;
      if (target) search.start(); else pick("search");
    },
  }));
  useLayoutEffect(restore, [hidden]);
  const more = sources.some(x => x.page.before !== undefined);
  const loading = more && sources.every(x => x.page.before === undefined || x.page.loading);
  const failure = sources.filter(x => x.page.failed).map(x => x.feed.name).join(" · ");
  const quote = (line: Line) => {
    if (!current(line.feed)) return;
    if (target && line.feed !== target) {
      warn(w(`请先切换到「${line.feed.name}」。不能跨电脑引用。`, `Switch to ${line.feed.name} first. Quotes stay on one computer.`));
      return;
    }
    choose(line.feed.reader); warn(""); toggle(line);
  };
  const jump = async (feed: ChatFeed, id: string, revision?: number) => {
    if (!current(feed)) return;
    const local = sources.find(x => x.feed === feed)!.messages;
    const next: Focus = { reader: feed.history, id };
    const found = local.findIndex(m => m.id === id);
    const resolve = (messages: CouncilChatMessage[]) => {
      const i = messages.findIndex(m => m.id === id && (revision === undefined || m.revision === revision));
      return i < 0 ? [] : messages.slice(i, i + 6);
    };
    if (found >= 0) next.messages = resolve(local);
    visit([...stack, next]);
    if (found < 0) {
      const chat = await feed.history({ around: id });
      const messages = chat ? resolve(chat.messages) : [];
      visit(old => old.map(item => item === next ? { ...item, messages } : item));
    }
  };
  function row(line: Line, messages: CouncilChatMessage[], highlighted = false, adjacent = false) {
    const { feed, message } = line;
    return <ChatRow key={lineKey(line)} host={feed.name} hideHost={single} adjacent={adjacent} message={message} messages={messages} highlighted={highlighted}
      selected={feed === target && !!selected?.some(q => q.id === message.id && q.revision === message.revision)}
      quote={() => quote(line)} jump={(id, revision) => void jump(feed, id, revision)}
      open={card => { if (current(feed)) open(feed, { page: "chatCard", card, message }); }} />;
  }
  const header = w("选择工作电脑", "Choose a computer");
  return <KeyboardAvoidingView enabled={!covered} behavior={Platform.OS === "ios" ? "padding" : undefined} style={s.fill}>
    <View style={[s.fill, { paddingBottom: covered ? 0 : keyboard }]}>
      {((!single && target) || source || search.visible) && <View style={[s.row, { paddingHorizontal: 12 }]}>
        {!single && target && <Pressable testID="fleet-chat-target" accessibilityRole="button" accessibilityLabel={header} accessibilityValue={{ text: target.name }}
          style={[s.row, s.fill, { minHeight: 44 }]} onPress={() => pick("chat")}>
          <Text style={s.accent} numberOfLines={1}>{w(`发给 ${target.name}`, `To ${target.name}`)}</Text><ChevronDown size={16} color={ink.accent} />
        </Pressable>}
        {(source || search.visible) && <Action compact label={source ? w("返回原处", "Return") : w("返回对话", "Back to chat")} onPress={goBack} />}
      </View>}
      {approvals > 0 && <Text style={[s.warn, { paddingHorizontal: 12 }]}>{w(`${approvals} 项需要授权，请在「待办」查看。`, `Permission needed: ${approvals}. Review in To-dos.`)}</Text>}
      <View style={[s.fill, (source || search.visible) && { display: "none" }]}>
        <ScrollView style={s.fill} testID="fleet-chat-thread" ref={scroll} scrollEventThrottle={32} keyboardShouldPersistTaps="handled" keyboardDismissMode="on-drag"
          onContentSizeChange={restore} onLayout={restore} onScroll={({ nativeEvent: e }) => {
            if (hidden || e.layoutMeasurement.height <= 0) return;
            const top = Math.max(0, e.contentOffset.y);
            const follow = top + e.layoutMeasurement.height >= e.contentSize.height - 60;
            position.current = { top, follow }; setAway(!follow);
          }} contentContainerStyle={{ paddingHorizontal: 14, width: "100%", maxWidth: 840, alignSelf: "center", paddingTop: 8, paddingBottom: 12, gap: 8 }}>
          {(more || limit < lines.length) && <Action compact label={loading ? w("正在载入…", "Loading…") : w("更早的消息", "Earlier messages")} disabled={loading} onPress={() => {
            position.current.follow = false;
            if (limit >= lines.length) earlier();
            show(n => n + 40 * feeds.length);
          }} />}
          {!!failure && <Text style={s.warn}>{w(`未能载入历史：${failure}`, `History unavailable: ${failure}`)}</Text>}
          {!lines.length && target && <ChatIntro chat={target.data.chat} />}
          {lines.slice(-limit).map((line, i, visible) => {
            const date = new Date(line.message.atMs).toLocaleDateString();
            const previous = visible[i - 1];
            return <View key={lineKey(line)}>
              {(!previous || date !== new Date(previous.message.atMs).toLocaleDateString()) && <Text style={[s.hint, { textAlign: "center" }]}>{date}</Text>}
              {row(line, sources.find(x => x.feed === line.feed)!.messages, false,
                previous?.feed === line.feed && previous.message.id === line.message.replyTo)}
            </View>;
          })}
        </ScrollView>
        {away && <Pressable accessibilityRole="button" accessibilityLabel={w("回到最新消息", "Latest messages")} onPress={home}
          style={[s.touch, s.inset, { position: "absolute", bottom: 8, right: 12 }]}><ArrowDown color={ink.accent} size={18} /></Pressable>}
      </View>
      {target && search.visible && <View style={[s.fill, !!source && { display: "none" }]}>
        <SearchPanel key={target.reader} feed={target} search={search} covered={covered || !!source} jump={m => void jump(target, m.id, m.revision)}
          selected={selected} quote={message => quote({ feed: target, message })} />
      </View>}
      {focus && source && <Content key={JSON.stringify([focus.id, stack.length])} covered={covered}>
        {!focus.messages ? <Text style={s.hint}>{w("正在载入…", "Loading…")}</Text>
          : !focus.messages.length ? <Text style={s.warn}>{w("这版原消息已不可用。", "This version is unavailable.")}</Text>
          : focus.messages.map(message => row({ feed: source.feed, message }, combine(focus.messages!, source.messages), message.id === focus.id))}
      </Content>}
      {!!warning && <View style={[s.row, s.note]}><Text style={[s.warn, s.fill]}>{warning}</Text>
        <Pressable accessibilityRole="button" accessibilityLabel={w("关闭", "Dismiss")} style={s.touch} onPress={() => warn("")}><X size={16} color={ink.muted} /></Pressable></View>}
      {!covered && (target && index ? <DesktopScope key={target.reader} desktopId={target.desktopId}>
        <FleetChatComposer feed={target} dismissExcerpt={dismissExcerpt} messages={combine(search.visible?.page?.messages ?? [], source === index ? focus?.messages ?? [] : [], index.messages)}
          toggle={request?.feed.history === target.history ? request.message : undefined} consumed={consumed} selection={select}
          jump={q => void jump(target, q.id, q.revision)}
          sent={() => { refresh(target); visit([]); search.close(); home(); }} />
      </DesktopScope> : <Pressable accessibilityRole="button" accessibilityLabel={header} onPress={() => pick("chat")}
        style={[s.inputBar, { marginHorizontal: 10, marginBottom: 6, paddingHorizontal: 14, minHeight: 50 }]}>
        <Text style={[s.hint, s.fill]}>{w("选择工作电脑，开始对话…", "Choose a computer to start chatting…")}</Text><ChevronDown color={ink.accent} size={17} />
      </Pressable>)}
    </View>
    {picker && <SelectionSheet visible title={picker === "chat" ? header : w("搜索哪台电脑？", "Which computer to search?")}
      options={feeds.map(f => ({ value: f.reader, label: f.name }))} selectedValue={target?.reader ?? null}
      onClose={() => pick(undefined)} closeLabel={w("关闭", "Close")} emptyLabel={w("没有可用电脑", "No computers available")}
      onSelect={value => {
        const next = feeds.find(f => f.reader === value);
        if (!next || !current(next)) return;
        Keyboard.dismiss(); visit([]); warn(""); toggle(undefined); choose(value);
        if (picker === "search") search.start(next.history); else search.close();
      }} />}
  </KeyboardAvoidingView>;
}

function SearchPanel({ feed, search, covered, jump, selected, quote }: {
  feed: ChatFeed; search: ReturnType<typeof useHostSearch>; covered: boolean; jump(m: CouncilChatMessage): void;
  selected?: CouncilChatQuote[]; quote(m: CouncilChatMessage): void;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const [text, type] = useState(""); const [projectId, project] = useState(""); const [day, date] = useState("");
  const { page, query } = search.visible!;
  const run = () => { Keyboard.dismiss(); void search.find({ query: text.trim() || undefined, projectId: projectId || undefined, day: day.trim() || undefined }); };
  return <Content covered={covered}>
    <View style={s.row}>
      <TextInput autoFocus style={[s.field, s.fill]} accessibilityLabel={w("搜索历史消息", "Search history")} placeholder={w(`搜索 ${feed.name}`, `Search ${feed.name}`)}
        placeholderTextColor={ink.muted} value={text} onChangeText={value => { search.start(); type(value); }} returnKeyType="search" onSubmitEditing={run} />
      <Action compact label={w("搜索", "Search")} onPress={run} />
    </View>
    <Disclosure label={w("项目和日期", "Project and date")}>
      <Pick title={w("项目", "Project")} value={projectId} onSelect={value => { search.start(); project(value); }} options={[{ value: "", label: w("全部项目", "All projects") }, ...feed.data.projects.map(p => ({ value: p.id, label: p.name }))]} />
      <TextInput style={s.field} accessibilityLabel={w("日期", "Date")} placeholder="YYYY-MM-DD" placeholderTextColor={ink.muted} value={day} maxLength={10} onChangeText={value => { search.start(); date(value); }} />
    </Disclosure>
    {page?.loading && <Text style={s.hint}>{w("正在载入…", "Loading…")}</Text>}
    {page?.failed && <Text style={s.warn}>{w("暂时无法查询，请核对连接和日期。", "Search unavailable. Check connection and date.")}</Text>}
    {page && !page.loading && !page.failed && !page.messages.length && <Text style={s.hint}>{w("没有匹配的消息", "No matches")}</Text>}
    {page?.before !== undefined && <Action compact label={w("更早的匹配", "Earlier matches")} disabled={page.loading} onPress={() => void search.find(query, page)} />}
    {page?.messages.map(m => <View key={m.id} style={s.panel}>
      <Pressable accessibilityRole="button" accessibilityLabel={m.text} onPress={() => jump(m)}>
        <Text style={s.hint}>{m.role === "user" ? w("我", "You") : w("军机处", "Council")} · {new Date(m.atMs).toLocaleString()}</Text>
        <Text style={s.text} numberOfLines={3}>{m.text}</Text>
      </Pressable>
      <View style={s.row}>
        <Action compact label={w("查看上下文", "View in chat")} onPress={() => jump(m)} />
        {!!m.text && (!m.state || m.state === "sent") && <Action compact label={w("引用", "Quote")} selected={selected?.some(q => q.id === m.id && q.revision === m.revision)} onPress={() => quote(m)} />}
      </View>
    </View>)}
  </Content>;
}
