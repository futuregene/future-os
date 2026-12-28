import { useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import { AppState, Keyboard, Pressable, ScrollView, Text, View } from "react-native";
import { CornerUpLeft, X } from "lucide-react-native";
import type { CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import { ChatComposer, type ChatRequest } from "./ChatComposer";
import { useGate } from "./Gate";
import { slot } from "./journal";
import { useCouncil } from "./useCouncil";
import { Action, useInk, useStyles, useWords } from "./ui";
import { QuoteEditor } from "./ChatRow";
import type { ChatFeed } from "./FleetChatHistory";

interface Props {
  feed: ChatFeed; messages: CouncilChatMessage[]; toggle?: CouncilChatMessage;
  consumed(warning?: string): void; selection(quotes?: CouncilChatQuote[]): void;
  sent(): void; jump(quote: CouncilChatQuote): void;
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

function Composer({ feed, gate, messages, toggle, consumed, selection, sent, jump, dismissExcerpt }: Props & { gate: ReturnType<typeof useGate> }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const c = useCouncil(feed.desktopId, feed.scopeId, true, gate.remote.councilRequest, undefined, gate.refresh, feed.data);
  const key = slot("chat", feed.pairId);
  const draft = c.journal?.drafts[key];
  const quotes = draft?.chatQuotes;
  const projectId = draft?.chatProject;
  const project = c.data?.projects.find(p => p.id === projectId);
  const [picking, pick] = useState(false);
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
    return source && (source.revision !== q.revision || (!!projectId && projectId !== source.projectId));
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
    else if ((projectId || next.length) && projectId !== toggle.projectId) return consumed(w("请选择同一项目的消息。", "Choose messages from one project."));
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
  async function send(request: ChatRequest) {
    if (!active.current || blocked || !chat || !draft || !c.live() || AppState.currentState !== "active") return;
    warn(""); Keyboard.dismiss();
    const receipt = await c.send(request, key);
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
    <ChatComposer data={c.data} draft={draft} target={feed.name} editable={!!c.journal && !pending && !c.busy} disabled={blocked}
      picking={picking} pick={pick} warn={warn} send={send} edit={patch => {
        if (active.current && !pending && !c.busy) { warn(""); c.dismiss(); c.edit(key, patch); }
      }} />
  </View>;
}
