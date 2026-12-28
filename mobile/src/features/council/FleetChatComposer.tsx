import { useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import { AppState, Keyboard, Pressable, ScrollView, Text, TextInput, View } from "react-native";
import { ArrowUp, ChevronDown, CornerUpLeft, Plus, X } from "lucide-react-native";
import type { CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import { SelectionSheet } from "../../components/SelectionSheet";
import { useGate } from "./Gate";
import { slot } from "./journal";
import { useCouncil } from "./useCouncil";
import { Action, useInk, useStyles, useWords } from "./ui";
import { QuoteEditor } from "./ChatRow";
import type { ChatFeed } from "./FleetChatHistory";

interface Props {
  feed: ChatFeed; messages: CouncilChatMessage[]; toggle?: CouncilChatMessage;
  consumed(warning?: string): void; selection(quotes?: CouncilChatQuote[]): void;
  delegate(key: string): void; sent(): void; jump(quote: CouncilChatQuote): void;
  dismissExcerpt: Ref<() => boolean>;
}

/** Only the addressed computer mounts a writer. A detail visit replaces it
 * rather than sharing a mutable outbox with a second controller. */
export function FleetChatComposer(props: Props) {
  const { feed } = props;
  const gate = useGate(feed.desktopId);
  const w = useWords(); const s = useStyles();
  if (!gate.verified || !gate.allowed || !gate.desktopOnline || !gate.readable || gate.pairId !== feed.pairId || gate.reader !== feed.reader) {
    return <View style={s.note}><Text style={s.hint}>{gate.checking ? w("正在核对…", "Checking…")
      : w("暂时无法确认这台电脑，已暂停发送。", "Cannot verify this computer. Sending paused.")}</Text></View>;
  }
  return <Composer {...props} gate={gate} />;
}

function Composer({ feed, gate, messages, toggle, consumed, selection, delegate, sent, jump, dismissExcerpt }: Props & { gate: ReturnType<typeof useGate> }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const c = useCouncil(feed.desktopId, feed.scopeId, true, gate.remote.councilRequest, undefined, gate.refresh, feed.data);
  const key = slot("chat", feed.pairId);
  const draft = c.journal?.drafts[key];
  const quotes = draft?.chatQuotes;
  const projectId = draft?.chatProject;
  const project = c.data?.projects.find(p => p.id === projectId);
  const [menu, setMenu] = useState<"options" | "project">();
  const [editing, edit] = useState<CouncilChatMessage>();
  const [warning, warn] = useState("");
  const active = useRef(false);
  useImperativeHandle(dismissExcerpt, () => () => {
    if (!editing) return false;
    edit(undefined);
    return true;
  });
  useLayoutEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  useLayoutEffect(() => { selection(quotes); return () => selection(undefined); }, [quotes, selection]);
  const chat = c.data?.chat;
  const pending = c.journal?.pending.some(p => p.slot === key);
  const paused = !chat || !c.data?.agentAvailable || gate.remote.agentAvailable === false;
  const invalid = c.fresh && ((!!projectId && !project) || quotes?.some(q => {
    const source = messages.find(m => m.id === q.id);
    return source && (source.revision !== q.revision || (!!source.projectId && !!projectId && projectId !== source.projectId));
  }));
  const blocked = paused || c.blocked(key) || !draft?.text.trim() || !!invalid;
  const change = (chatQuotes: CouncilChatQuote[]) => {
    if (!active.current || pending || c.busy) return;
    warn("");
    c.edit(key, { chatQuotes });
  };
  // A quote can itself select a computer. Wait for *that* computer's draft
  // before toggling; never import the prior recipient's text or selection.
  useEffect(() => {
    if (!toggle || !c.journal) return;
    const next = quotes ?? [];
    if (pending || c.busy) return consumed(w("请先核对上一条消息。", "Check the previous message first."));
    if (next.some(q => q.id === toggle.id)) c.edit(key, { chatQuotes: next.filter(q => q.id !== toggle.id) });
    else if (next.length >= 8) return consumed(w("最多引用 8 条消息。", "Choose up to 8 messages."));
    else if (toggle.projectId && projectId && projectId !== toggle.projectId) return consumed(w("请选择同一项目的消息。", "Choose messages from one project."));
    else c.edit(key, { chatQuotes: [...next, { id: toggle.id, revision: toggle.revision }], chatProject: projectId ?? toggle.projectId });
    consumed();
  }, [toggle, consumed, c, key, pending, quotes, projectId, w]);
  const check = c.refresh;
  const revision = feed.data.chat.revision;
  const checked = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (chat && revision > chat.revision && checked.current !== revision && !c.locked) {
      checked.current = revision;
      void check();
    }
  }, [revision, chat, c.locked, check]);
  async function send() {
    if (!active.current || blocked || !chat || !draft || !c.live() || AppState.currentState !== "active") return;
    warn(""); Keyboard.dismiss();
    const receipt = await c.send({ op: "chat", text: draft.text, revision: chat.revision, projectId,
      ...(quotes?.length && { quotes }) }, key);
    if (receipt?.status === "saved" && active.current) sent();
  }
  async function excerpt(q: CouncilChatQuote, source?: CouncilChatMessage) {
    if (!active.current || pending || c.busy) return;
    const original = source ?? (await c.inspect({ op: "chatHistory", around: q.id }))?.chat?.messages.find(m => m.id === q.id);
    if (!active.current) return;
    if (original && original.revision === q.revision) edit(original);
    else warn(w("找不到这一版原文，请重新选择。", "This version is unavailable. Choose the message again."));
  }
  const problem = c.storageError ? w("草稿存储不可用，已暂停发送。", "Draft storage unavailable. Sending paused.")
    : pending && !c.busy ? w("尚未确认送达，草稿已保留，不会重发。", "Unconfirmed. Draft kept. Will not resend.")
    : !c.loading && c.journal && !c.fresh ? w("未同步，已暂停发送。", "Not synced. Sending paused.")
    : c.fresh && paused ? w("助手暂时离线。", "Assistant unavailable.")
    : invalid ? w("项目或引用已变更，请重新选择。", "Project or quote changed. Choose again.")
    : warning || (!c.busy && draft?.text ? c.notice : "");
  const selectProject = w("选择项目", "Choose project");
  const options = w("对话选项", "Chat options");
  if (editing) return <View style={s.note}><QuoteEditor message={editing} quote={quotes?.find(q => q.id === editing.id)}
    cancel={() => edit(undefined)} save={q => { change((quotes ?? []).map(item => item.id === q.id ? q : item)); edit(undefined); }} /></View>;
  return <View style={{ gap: 4, paddingHorizontal: 10, paddingBottom: 6 }}>
    {!!problem && <View style={s.row}><Text style={[s.warn, s.fill]} accessibilityLiveRegion="polite">{problem}</Text>
      <Action compact label={w("核对", "Check")} disabled={c.busy} onPress={() => { warn(""); c.dismiss(); void (c.storageError ? c.restore() : check()); }} /></View>}
    {!!quotes?.length && <ScrollView horizontal keyboardShouldPersistTaps="handled" style={{ flexGrow: 0 }} contentContainerStyle={{ gap: 6 }}>
      {quotes.map((q, i) => {
        const original = messages.find(m => m.id === q.id && m.revision === q.revision);
        return <View style={[s.inset, s.row, { paddingVertical: 0, paddingHorizontal: 0, gap: 2 }]} key={q.id}>
          <Pressable accessibilityRole="button" accessibilityLabel={w(`跳到引用 ${i + 1}`, `Go to quote ${i + 1}`)} style={s.touch} onPress={() => jump(q)}>
            <CornerUpLeft size={15} color={ink.accent} />
          </Pressable>
          <Pressable accessibilityRole="button" accessibilityLabel={w(`编辑引用 ${i + 1}`, `Edit quote ${i + 1}`)} onPress={() => void excerpt(q, original)} style={{ maxWidth: 155, justifyContent: "center", minHeight: 42 }}>
            <Text style={s.hint} numberOfLines={1}>{q.excerpt ?? original?.text ?? w("历史消息全文", "Full message from history")}</Text>
          </Pressable>
          <Pressable accessibilityRole="button" accessibilityLabel={w(`移除引用 ${i + 1}`, `Remove quote ${i + 1}`)} style={s.touch}
            onPress={() => change(quotes.filter(x => x !== q))}><X size={15} color={ink.accent} /></Pressable>
        </View>;
      })}
    </ScrollView>}
    {!!projectId && <Pressable accessibilityRole="button" disabled={!!pending || c.busy || !chat} accessibilityLabel={selectProject} style={[s.row, { padding: 6 }]}
      onPress={() => setMenu("project")}><Text numberOfLines={1} style={project ? s.accent : s.warn}>{project?.name ?? w("项目不可用", "Unavailable")}</Text><ChevronDown color={ink.muted} size={14} /></Pressable>}
    <View style={s.inputBar}>
        <Pressable accessibilityRole="button" accessibilityLabel={options} style={s.touch} onPress={() => setMenu("options")}><Plus color={ink.accent} size={22} /></Pressable>
        <TextInput testID="chat-input" multiline editable={!!c.journal && !pending && !c.busy} style={[s.field, s.flat, { maxHeight: 100 }]} accessibilityLabel={w("对话消息", "Chat message")}
          placeholder={w(`发给 ${feed.name}`, `Message ${feed.name}`)} placeholderTextColor={ink.muted} value={draft?.text ?? ""}
          onChangeText={text => { if (active.current && !pending && !c.busy) { warn(""); c.dismiss(); c.edit(key, { text }); } }} />
        <Pressable testID="fleet-chat-send" accessibilityRole="button" accessibilityLabel={w(`发送给 ${feed.name}`, `Send to ${feed.name}`)} accessibilityState={{ disabled: blocked }} disabled={blocked}
          style={[s.touch, { backgroundColor: blocked ? ink.wash : ink.accent, borderRadius: 14 }]} onPress={() => void send()}><ArrowUp size={21} color={blocked ? ink.accent : ink.page} /></Pressable>
    </View>
    {menu && <SelectionSheet key={menu} visible title={menu === "project" ? selectProject : options} selectedValue={menu === "project" ? projectId ?? "" : null} onClose={() => setMenu(undefined)}
      options={menu === "project" ? [{ value: "", label: w("不指定项目", "No project") }, ...c.data?.projects.map(p => ({ value: p.id, label: p.name })) ?? []]
        : [{ value: "delegate", label: w("直接交代工作", "Delegate directly"), description: w("核对后直接开始，不必先聊。", "Review and start without a chat round.") }, { value: "project", label: selectProject }]}
      closeLabel={w("关闭", "Close")} emptyLabel={w("暂无项目", "No projects")}
      onSelect={value => {
        if (!active.current || c.busy || pending) return;
        if (menu === "options") {
          if (value === "project") setMenu("project");
          if (value === "delegate") {
            if (!draft?.text.trim()) warn(w("请先写下要交代的工作。", "Describe the work first."));
            else if (!blocked && c.live()) delegate(key);
          }
          return;
        }
        if (quotes?.length && projectId && value !== projectId) warn(w("请先移除当前项目的引用。", "Remove the current project’s quotes first."));
        else c.edit(key, { chatProject: value || undefined });
      }} />}
  </View>;
}
