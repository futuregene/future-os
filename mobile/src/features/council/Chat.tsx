import type { CouncilChat, CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ComponentRef, type Ref } from "react";
import { AppState, Keyboard, Pressable, ScrollView, Text, TextInput, View } from "react-native";
import { ArrowDown, ArrowUp, CornerUpLeft, Plus, Search, Send, X } from "lucide-react-native";
import { SelectionSheet } from "../../components/SelectionSheet";
import { ChatRow, QuoteEditor } from "./ChatRow";
import { destination } from "./ChatDestination";
import type { ScreenProps } from "./routes";
import { Action, Card, Content, Field, Pick, time, useInk, useStyles, useWords } from "./ui";

type Page = { messages: CouncilChatMessage[]; more: boolean; before?: number };
type Filters = { query?: string; projectId?: string; day?: string };
type Place = { page?: Page; highlight?: string; y: number; search: boolean };
export type ChatNavigation = { back(): boolean };

// A history read is not a new board. Keep an around-window separate from the
// live tail: concatenating the two could silently leave a hole in the thread.
function merge(older: CouncilChatMessage[], latest: CouncilChatMessage[]) {
  const byId = new Map(older.map(m => [m.id, m]));
  for (const m of latest) byId.set(m.id, m);
  return [...byId.values()].sort((a, b) => a.atMs - b.atMs);
}
function day(ms: number) {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}
export function Chat({ c, push, chat, draftKey, covered, navigation, today }: ScreenProps & {
  chat: CouncilChat; draftKey: string; covered: boolean; navigation: Ref<ChatNavigation>; today(): void;
}) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const draft = c.journal.drafts[draftKey];
  const reserved = c.journal.pending.some(p => p.slot === draftKey);
  const quotes = draft?.chatQuotes ?? [];
  const project = c.data.projects.find(p => p.id === draft?.chatProject);
  const [history, setHistory] = useState<Page>();
  const [page, setPage] = useState<Page>();
  const [highlight, mark] = useState<string>();
  const [places, remember] = useState<Place[]>([]);
  const [search, showSearch] = useState(false);
  const [filters, filter] = useState<Filters>({});
  const [results, found] = useState<Page>();
  const [error, warn] = useState("");
  const [editor, edit] = useState<CouncilChatMessage>();
  const [options, showOptions] = useState(false);
  const [picking, pick] = useState(false);
  const [sources, keep] = useState<CouncilChatMessage[]>([]);
  const [away, setAway] = useState(false);
  const tail = useMemo(() => history ? merge(history.messages, chat.messages) : chat.messages, [chat.messages, history]);
  const rows = page?.messages ?? tail;
  const known = useMemo(() => merge([...sources, ...results?.messages ?? [], ...page?.messages ?? []], tail), [sources, results, page, tail]);
  const scroll = useRef<ComponentRef<typeof ScrollView>>(null);
  const positions = useRef(new Map<string, number>());
  const offset = useRef(0);
  const follow = useRef(true);
  const target = useRef<string | number | undefined>(undefined);
  const request = useRef(0);
  const hidden = covered || search || !!editor;
  const missing = w("原消息已变更或无法载入。", "The original message changed or is unavailable.");
  const failure = w("未能载入历史消息，请重试。", "Couldn’t load history. Try again.");
  const pending = chat.messages.some(m => m.state === "pending");
  const approvals = c.data.sessions.filter(session => session.status === "approval").length;
  const refresh = c.refresh;
  const paused = hidden || c.locked || options || picking;
  useEffect(() => {
    if (paused) return;
    const timer = setTimeout(() => { if (AppState.currentState === "active") void refresh(); }, pending ? 4000 : 30000);
    return () => clearTimeout(timer);
  }, [paused, pending, refresh, c.synced]);
  useLayoutEffect(() => () => { request.current++; }, [covered]);

  const position = useCallback(() => {
    if (hidden) return;
    const id = target.current;
    if (id !== undefined) {
      const y = typeof id === "number" ? id : positions.current.get(id);
      if (y === undefined) return;
      offset.current = Math.max(0, y - (typeof id === "number" ? 0 : 6));
      scroll.current?.scrollTo({ y: offset.current, animated: false });
      target.current = undefined;
    } else if (follow.current) scroll.current?.scrollToEnd({ animated: false });
  }, [hidden]);
  useLayoutEffect(() => {
    if (hidden) return;
    if (target.current === undefined && !follow.current) target.current = offset.current;
    const frame = requestAnimationFrame(position);
    return () => cancelAnimationFrame(frame);
  }, [hidden, highlight, page, position]);
  function latest() {
    request.current++; warn(""); remember([]); mark(undefined); setPage(undefined); showSearch(false); edit(undefined);
    target.current = undefined; follow.current = true; setAway(false);
    scroll.current?.scrollToEnd({ animated: false });
  }
  function goBack() {
    request.current++; warn(""); Keyboard.dismiss();
    if (editor) { edit(undefined); return true; }
    if (search) { showSearch(false); return true; }
    const prev = places.at(-1);
    if (!prev) return false;
    if (prev.page !== page) positions.current.clear();
    target.current = prev.y; follow.current = false;
    setPage(prev.page); mark(prev.highlight); showSearch(prev.search); remember(places.slice(0, -1));
    return true;
  }
  useImperativeHandle(navigation, () => ({ back: goBack }));
  async function read(query: Filters & { before?: number; around?: string }) {
    const seq = ++request.current;
    warn("");
    const result = await c.inspect({ op: "chatHistory", ...query });
    if (request.current !== seq) return;
    if (!result?.chat) warn(failure);
    return result?.chat;
  }
  async function older() {
    const current = page ?? history ?? chat;
    const earlier = await read({ before: current.before });
    if (!earlier) return;
    if (earlier.more && earlier.before === current.before) { warn(failure); return; }
    const combined = { ...earlier, messages: merge(earlier.messages, rows) };
    follow.current = false; target.current = rows[0]?.id;
    positions.current.clear();
    if (page) setPage(combined); else setHistory(combined);
  }
  async function jump(id: string, revision?: number) {
    Keyboard.dismiss(); warn("");
    const matches = (m: CouncilChatMessage) => m.id === id && (revision === undefined || m.revision === revision);
    const context = rows.some(matches) ? page : await read({ around: id });
    if (!rows.some(matches) && !context) return;
    if (!(context?.messages ?? tail).some(matches)) { warn(missing); return; }
    remember([...places, { page, highlight, y: offset.current, search }]);
    if (context !== page) positions.current.clear();
    target.current = id; follow.current = false;
    setPage(context); mark(id); showSearch(false);
    if (context === page && !search) position();
  }
  async function find(append = false) {
    Keyboard.dismiss();
    const data = await read({ query: filters.query?.trim() || undefined, day: filters.day || undefined, projectId: filters.projectId || undefined,
      before: append ? results?.before : undefined });
    if (data) found(append && results ? { ...data, messages: merge(data.messages, results.messages) } : data);
  }
  function changeFilters(patch: Filters) {
    request.current++; found(undefined); warn(""); filter({ ...filters, ...patch });
  }
  function changeQuotes(next: CouncilChatQuote[], source?: CouncilChatMessage) {
    warn("");
    if (next.length > 8) { warn(w("一次最多引用 8 条消息。", "Quote up to 8 messages at a time.")); return; }
    if (reserved) return;
    const projects = new Set(next.map(q => known.find(m => m.id === q.id) ?? (source?.id === q.id ? source : undefined)).filter(m => !!m).map(m => m.projectId));
    if (draft?.chatProject) projects.add(draft.chatProject);
    if (projects.size > 1 && next.length >= quotes.length) { warn(w("请只引用同一个项目的消息。", "Use quotes from one project only.")); return; }
    keep(merge(sources, source ? [source] : []).filter(m => next.some(q => q.id === m.id)));
    c.edit(draftKey, { chatQuotes: next, chatProject: draft?.chatProject ?? source?.projectId });
  }
  function toggle(m: CouncilChatMessage) {
    if (quotes.some(q => q.id === m.id)) changeQuotes(quotes.filter(q => q.id !== m.id));
    else changeQuotes([...quotes, { id: m.id, revision: m.revision }], m);
  }
  async function excerpt(q: CouncilChatQuote) {
    Keyboard.dismiss();
    const matches = (m: CouncilChatMessage) => m.id === q.id && m.revision === q.revision;
    const m = known.find(matches) ?? (await read({ around: q.id }))?.messages.find(matches);
    if (m) edit(m); else warn(missing);
  }
  const invalid = (!!draft?.chatProject && !project) || quotes.some(q => {
    const source = known.find(m => m.id === q.id);
    return source && (source.revision !== q.revision || (source.projectId && draft?.chatProject && source.projectId !== draft.chatProject));
  });
  const disabled = c.blocked(draftKey) || !c.data.agentAvailable || !draft?.text.trim() || invalid || !!project?.paused;
  async function send() {
    if (disabled || !draft) return;
    const receipt = await c.send({ op: "chat", text: draft.text, revision: chat.revision, projectId: draft.chatProject, ...(quotes.length && { quotes }) }, draftKey);
    if (receipt?.status === "saved") { keep([]); latest(); }
  }
  const projects = c.data.projects.map(p => ({ value: p.id, label: p.name }));
  const selectProject = w("选择项目", "Choose project");
  const delegate = w("直接交代工作", "Delegate directly");
  const searchLabel = w("搜索历史消息", "Search history");
  const backLabel = w("返回原处", "Return to previous position");
  const close = w("关闭", "Close");
  return <View style={s.fill} testID="council-chat">
    <View style={[s.fill, (search || !!editor) && { display: "none" }]}>
      <View style={[s.row, { paddingHorizontal: 12, justifyContent: "space-between" }]}>
        {places.length ? <Action compact label={backLabel} icon={<CornerUpLeft size={16} color={ink.accent} />} onPress={goBack} />
          : <Text style={s.title}>{w("对话", "Chat")}</Text>}
        <View style={s.row}>
          {(away || page || places.length > 0) && <Pressable accessibilityRole="button" accessibilityLabel={w("回到最新", "Jump to latest")} onPress={latest} style={s.touch}><ArrowDown color={ink.accent} size={19} /></Pressable>}
          <Pressable accessibilityRole="button" accessibilityLabel={searchLabel} testID="chat-search" style={s.touch} onPress={() => { warn(""); showSearch(true); }}><Search size={19} color={ink.ink} /></Pressable>
        </View>
      </View>
      {approvals > 0 && <Pressable accessibilityRole="button" onPress={today} style={s.note}>
        <Text style={s.warn}>{w(`${approvals} 项需要授权，请到「奏折」查看 ›`, `${approvals} need permission. Review in Today ›`)}</Text>
      </Pressable>}
      <ScrollView ref={scroll} style={s.fill} testID="chat-thread" keyboardShouldPersistTaps="handled" keyboardDismissMode="on-drag" scrollEventThrottle={32}
        contentContainerStyle={{ paddingHorizontal: 14, paddingBottom: 16, gap: 9, width: "100%", maxWidth: 840, alignSelf: "center" }}
        onContentSizeChange={position} onLayout={position} onScroll={e => {
          if (hidden || target.current !== undefined) return;
          const { contentOffset, layoutMeasurement, contentSize } = e.nativeEvent;
          if (layoutMeasurement.height <= 0) return;
          offset.current = Math.max(0, contentOffset.y);
          follow.current = !page && contentOffset.y + layoutMeasurement.height >= contentSize.height - 48;
          setAway(!follow.current);
        }}>
        {(page ?? history ?? chat).more && <Action label={w("更早的消息", "Earlier messages")} onPress={() => void older()} disabled={c.locked} />}
        {!rows.length && <View style={[s.group, { paddingVertical: 36 }]}>
          <Text style={s.hero}>{w("想先聊点什么？", "What’s on your mind?")}</Text>
          <Text style={s.text}>{w("这里可以一起想办法，不会修改文件。要直接开工，点输入框旁的加号。", "Talk through ideas here without changing files. Tap + to delegate work directly.")}</Text>
        </View>}
        {rows.map((m, i) => <View key={m.id} onLayout={e => {
          if (hidden) return;
          positions.current.set(m.id, e.nativeEvent.layout.y);
          if (target.current === m.id) position();
        }}>
          {(!i || day(rows[i - 1]!.atMs) !== day(m.atMs)) && <Text style={[s.hint, { textAlign: "center" }]}>{day(m.atMs) === day(c.synced) ? w("今天", "Today") : day(m.atMs)}</Text>}
          <ChatRow message={m} messages={known} selected={quotes.some(q => q.id === m.id)} highlighted={highlight === m.id} quote={() => toggle(m)}
            open={card => {
              if (covered) return;
              if (card.kind === "session" && destination(c.data, card)?.page === "session" && c.canOpen(card.id) && c.live()) c.openSession(card.id);
              else push({ page: "chatCard", card, message: m });
            }} jump={(id, rev) => void jump(id, rev)} />
        </View>)}
      </ScrollView>
    </View>
    {editor ? <Content><QuoteEditor message={editor} quote={quotes.find(q => q.id === editor.id)} cancel={() => edit(undefined)}
      save={quote => { changeQuotes(quotes.map(q => q.id === quote.id ? quote : q), editor); edit(undefined); }} /></Content> : null}
    {(search || places.some(place => place.search)) && <View style={[s.fill, !search && { display: "none" }]}><Content covered={!search || covered}>
      <View style={s.row}><Text style={[s.title, s.fill]}>{searchLabel}</Text><Action label={close} onPress={goBack} /></View>
      <Field label={w("关键词", "Keywords")} value={filters.query ?? ""} onChangeText={query => changeFilters({ query })} returnKeyType="search" onSubmitEditing={() => void find()} />
      <View style={s.row}>
        <View style={s.fill}><Pick title={w("项目", "Project")} options={[{ value: "", label: w("全部项目", "All projects") }, ...projects]} value={filters.projectId ?? ""} onSelect={projectId => changeFilters({ projectId })} /></View>
        <View style={s.fill}><Field label={w("日期", "Date")} placeholder="YYYY-MM-DD" maxLength={10} value={filters.day ?? ""} onChangeText={day => changeFilters({ day })} /></View>
      </View>
      <Action label={w("搜索", "Search")} primary disabled={c.locked} onPress={() => void find()} />
      {results && !results.messages.length && <Text style={s.hint}>{w("没有找到相关消息", "No matching messages")}</Text>}
      {results?.messages.slice().reverse().map(m => <Card key={m.id}>
        <Text style={s.hint}>{m.role === "user" ? w("我", "You") : w("军机处", "Council")} · {time(m.atMs)}</Text>
        <Text style={s.text} numberOfLines={4}>{m.text}</Text>
        <View style={s.row}>
          <Action label={w("查看上下文", "View in chat")} disabled={c.locked} onPress={() => void jump(m.id, m.revision)} />
          <Action selected={quotes.some(q => q.id === m.id)} label={w("引用", "Quote")} onPress={() => toggle(m)} />
        </View>
      </Card>)}
      {results?.more && <Action label={w("更多结果", "More matches")} disabled={c.locked} onPress={() => void find(true)} />}
    </Content></View>}
    {!!error && <Text accessibilityRole="alert" style={[s.warn, s.note]}>{error}</Text>}
    {!editor && !search && <View style={[s.foot, { borderTopWidth: 0, paddingVertical: 6 }]}>
      {project?.paused && <Text style={s.warn}>{w("项目已暂停", "Project paused")}</Text>}
      {invalid && <Text style={s.warn}>{w("项目或引用已变更，请重新选择。", "Project or quote changed. Choose again.")}</Text>}
      {!!draft?.chatProject && <Pressable accessibilityRole="button" accessibilityLabel={selectProject} disabled={reserved} onPress={() => pick(true)} style={{ padding: 6 }}><Text style={s.accent} numberOfLines={1}>{project?.name ?? selectProject} ﹀</Text></Pressable>}
      {!!quotes.length && <ScrollView keyboardShouldPersistTaps="handled" style={{ maxHeight: 112 }}>
        {quotes.map(q => {
          const source = known.find(m => m.id === q.id && m.revision === q.revision);
          const label = q.excerpt ?? source?.text ?? w("历史消息", "Earlier message");
          return <View key={q.id} style={[s.row, { gap: 3 }]}>
            <Pressable accessibilityRole="button" style={s.touch} accessibilityLabel={w("跳到引用", "Go to quote")} onPress={() => void jump(q.id, q.revision)}><CornerUpLeft color={ink.accent} size={16} /></Pressable>
            <Pressable accessibilityRole="button" style={[s.fill, s.control]} testID={`chat-edit-${q.id}`} accessibilityLabel={`${w("引用片段", "Edit excerpt")} · ${label}`} onPress={() => void excerpt(q)}>
              <Text numberOfLines={1} style={s.hint}>{label}</Text>
            </Pressable>
            <Pressable accessibilityRole="button" accessibilityLabel={w("移除引用", "Remove quote")} style={s.touch} onPress={() => changeQuotes(quotes.filter(x => x.id !== q.id))}><X color={ink.muted} size={17} /></Pressable>
          </View>;
        })}
      </ScrollView>}
      <View style={s.inputBar}>
        <Pressable accessibilityRole="button" accessibilityLabel={w("对话选项", "Chat options")} style={s.touch} onPress={() => showOptions(true)}><Plus color={ink.accent} size={22} /></Pressable>
        <TextInput testID="chat-input" editable={!reserved} style={[s.field, s.flat, { maxHeight: 128 }]} multiline accessibilityLabel={w("对话消息", "Chat message")} value={draft?.text ?? ""}
          placeholder={w("和军机处聊聊…", "Message Council…")} placeholderTextColor={ink.muted} onChangeText={text => c.edit(draftKey, { text })} />
        {!!draft?.text.trim() && <Pressable accessibilityRole="button" accessibilityLabel={delegate} style={s.touch} disabled={disabled}
          onPress={() => { if (!disabled && c.live()) push({ page: "chatDelegate", draftKey }); }}><Send color={ink.accent} size={18} /></Pressable>}
        <Pressable testID="chat-send" accessibilityRole="button" accessibilityLabel={w("发送消息", "Send message")} disabled={disabled} accessibilityState={{ disabled }}
          style={[s.touch, { backgroundColor: disabled ? ink.wash : ink.accent, borderRadius: 14 }]} onPress={() => void send()}><ArrowUp size={21} color={disabled ? ink.accent : ink.page} /></Pressable>
      </View>
    </View>}
    {(options || picking) && <SelectionSheet key={picking ? "project" : "options"} visible title={picking ? selectProject : w("对话选项", "Chat options")} closeLabel={close} emptyLabel={w("暂无项目", "No projects")} selectedValue={picking ? draft?.chatProject ?? "" : null}
      options={picking ? [{ value: "", label: w("不指定项目", "No project") }, ...projects] : [{ value: "delegate", label: delegate, description: w("核对后直接开始，不必先聊。", "Review and start without a chat round.") }, { value: "project", label: selectProject }]}
      onClose={() => { if (picking) pick(false); else showOptions(false); }} onSelect={value => {
        if (reserved) return;
        if (picking && quotes.length && value !== (draft?.chatProject ?? "")) warn(w("切换项目前，请先移除已选引用。", "Remove the quotes before changing projects."));
        else if (picking) c.edit(draftKey, { chatProject: value || undefined });
        else if (value === "project") pick(true);
        else if (!disabled && c.live()) push({ page: "chatDelegate", draftKey });
        else warn(w("请先写下要交代的工作。", "Describe the work first."));
      }} />}
  </View>;
}
