import type { CouncilChatCard, CouncilChatMessage, CouncilChatQuote, CouncilWorkReturn } from "@future-os/remote-protocol";
import { useState } from "react";
import { PanResponder, Pressable, Text, TextInput, View } from "react-native";
import { Bookmark, Check, ChevronDown, ChevronRight, CornerUpLeft, FileText, Folder, MessagesSquare, PackageOpen, Quote, ListTodo, Send } from "lucide-react-native";
import { basename } from "../../remote/localPath";
import { MarkdownText } from "../../components/MarkdownText";
import { Action, labels, useInk, useStyles, useWords, type Words } from "./ui";

export function ChatRow({ message, messages, selected, highlighted, host, hideHost, adjacent, quote, open, jump }: {
  message: CouncilChatMessage; messages: CouncilChatMessage[]; selected: boolean; highlighted?: boolean; host?: string; hideHost?: boolean; adjacent?: boolean;
  quote(): void; open(card: CouncilChatCard): void; jump(id: string, revision?: number): void;
}) {
  const s = useStyles(); const ink = useInk(); const w = useWords();
  const mine = message.role === "user";
  const work = mine ? message.workReturn : undefined;
  const who = mine ? w("我", "You") : w("军机处", "Council");
  const date = new Date(message.atMs);
  const clock = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const action = selected ? w("取消引用", "Unquote") : w("引用", "Quote");
  const ready = !!message.text && (mine || !message.state || message.state === "sent");
  const gesture = PanResponder.create({
    onMoveShouldSetPanResponderCapture: (_, g) => ready && Math.abs(g.dx) > 20 && Math.abs(g.dx) > Math.abs(g.dy) * 2,
    onPanResponderRelease: (_, g) => { if (Math.abs(g.dx) > 48 && Math.abs(g.dy) < 45) quote(); },
  });
  const links: { id: string; revision?: number; excerpt?: string }[] = [...message.quotes ?? []];
  // A direct reply to the line just above needs a jump target, not a second
  // copy of the question. Explicit quotes and non-adjacent replies stay intact.
  const implicit = message.replyTo && !links.some(q => q.id === message.replyTo) ? message.replyTo : undefined;
  const previous = adjacent && implicit ? messages.find(m => m.id === implicit) : undefined;
  if (implicit && !previous) links.unshift({ id: implicit });
  const types = {
    project: [Folder, w("项目", "Project")], session: [MessagesSquare, w("会话", "Conversation")],
    result: [PackageOpen, w("成果", "Result")], brief: [ListTodo, w("待办", "To-do")],
    memory: [Bookmark, w("记忆", "Memory")], work: [FileText, w("工作", "Work")],
    delegate: [Send, w("核对委托", "Review delegation")],
  } as const;
  return <View testID={`chat-message-${message.id}`} style={{ alignItems: mine ? "flex-end" : "flex-start" }} {...gesture.panHandlers}>
    <View style={{ maxWidth: "92%", alignItems: mine ? "flex-end" : "flex-start" }}>
      <View style={[s.row, { flexDirection: mine ? "row-reverse" : "row", minHeight: 30, gap: 4 }]}>
        <Text style={s.hint} numberOfLines={1}>{[!hideHost && host, who, clock].filter(Boolean).join(" · ")}</Text>
        {previous && <Pressable accessibilityRole="button" accessibilityLabel={`${w("跳到原消息", "Jump to original")} · ${previous.text}`}
          testID={`chat-jump-${message.id}-${previous.id}`} hitSlop={5} onPress={() => jump(previous.id)} style={{ padding: 8 }}>
          <CornerUpLeft size={14} color={ink.muted} />
        </Pressable>}
        {ready && <Pressable accessibilityRole="button" accessibilityState={{ selected }} accessibilityLabel={`${action} · ${message.text}`}
          testID={`chat-quote-${message.id}`} hitSlop={6} onPress={quote} style={{ padding: 7 }}>
          {selected ? <Check color={ink.accent} size={16} /> : <Quote color={ink.muted} size={14} />}
        </Pressable>}
      </View>
      <View style={[s.panel, { gap: 6, minHeight: 0, paddingVertical: 8, borderRadius: 15, borderTopLeftRadius: mine ? 15 : 4, borderTopRightRadius: mine ? 4 : 15,
        backgroundColor: mine ? ink.wash : ink.card, borderColor: highlighted || selected ? ink.accent : mine ? ink.wash : ink.line }]}>
        {links.map((link, i) => {
          const original = messages.find(m => m.id === link.id && (link.revision === undefined || m.revision === link.revision));
          const title = link.excerpt ?? original?.text ?? w("查看原消息", "Show original");
          return <Pressable key={`${link.id}:${i}`} accessibilityRole="button" accessibilityLabel={`${w("跳到原消息", "Jump to original")} · ${title}`}
            testID={`chat-jump-${message.id}-${link.id}`} style={[s.row, { borderLeftWidth: 2, borderLeftColor: ink.accent, paddingLeft: 8, minHeight: 30 }]}
            onPress={() => jump(link.id, link.revision)}>
            <CornerUpLeft size={13} color={ink.accent} /><Text style={s.hint} numberOfLines={1}>{title}</Text>
          </Pressable>;
        })}
        {!!message.text && <Pressable accessible={false} onLongPress={ready ? quote : undefined}><MarkdownText text={message.text} /></Pressable>}
        {!work && message.state === "pending" && <Text style={s.hint}>{w("正在思考…", "Thinking…")}</Text>}
        {!work && message.state === "failed" && <Text style={s.warn}>{w("暂时无法回复", "Couldn’t reply")}</Text>}
        {!work && message.state === "unknown" && <Text style={s.warn}>{w("尚未确认，不会重发", "Unconfirmed. Won’t resend.")}</Text>}
        <ChatLinks key={work?.workId} id={message.id} work={work} cards={message.cards} open={open}>{(card, i) => {
          const type = types[card.kind];
          if (!type) return null;
          const [Icon, label] = type;
          return <Pressable key={`${card.kind}:${card.id}:${i}`} accessibilityRole="button" accessibilityLabel={`${label} · ${card.title}`}
            testID={`chat-card-${card.kind}-${card.id}`} onPress={() => open(card)}
            style={({ pressed }) => [s.row, { minHeight: 44, paddingTop: 5, borderTopWidth: 1, borderColor: ink.line }, pressed && s.pressed]}>
            <Icon color={ink.accent} size={16} /><View style={{ flexShrink: 1 }}>
              <Text style={s.hint}>{[label, card.buildId].filter(Boolean).join(" · ")}</Text>
              <Text style={s.accent} numberOfLines={2}>{card.title}</Text>
            </View><ChevronRight color={ink.accent} size={16} />
          </Pressable>;
        }}</ChatLinks>
      </View>
    </View>
  </View>;
}

function workStatus(w: Words, work: CouncilWorkReturn) {
  const l = labels(w);
  switch (work.phase) {
    case "queued": return w("排队中", "Queued");
    case "running": return l.running;
    case "waiting": return w("待答复", "Needs a reply");
    case "approval": return l.approval;
    case "ended": case "delivered": case "verified":
      if (work.phase === "ended" || work.deliveryRegistered !== true) return w("运行结束 · 未验收", "Ended · Not verified");
      return work.phase === "verified" && work.verified === true ? l.verified : l.delivered;
    case "failed": return l.failed;
    case "rework": return l.rework;
    case "blocked": return w("受阻", "Blocked");
    case "cancelled": return w("已取消", "Cancelled");
    default: return w("尚未确认，不会重发", "Unconfirmed. Won’t resend.");
  }
}

// Only host cards can navigate. Decisions and recorded writes are plain text,
// not permission to answer, open a path or choose a version on the user's behalf.
function ChatLinks({ id, work, cards = [], open, children }: {
  id: string; work?: CouncilWorkReturn; cards?: CouncilChatCard[]; open(card: CouncilChatCard): void;
  children(card: CouncilChatCard, i: number): React.ReactNode;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const [expanded, expand] = useState(false);
  if (!work) return <>{cards.map(children)}</>;
  const decisions = Array.isArray(work.decisions) ? work.decisions.filter(d => typeof d?.title === "string"
    && Array.isArray(d.selected) && d.selected.every(label => typeof label === "string")) : [];
  const files = Array.isArray(work.files) ? work.files.map(file => typeof file?.name === "string" ? basename(file.name) : "")
    .filter(name => name && !/[\\/]/.test(name)) : [];
  const primary = work.phase === "waiting" ? cards.find(c => c.kind === "brief")
    : work.phase === "approval" || work.phase === "blocked" ? cards.find(c => c.kind === "session")
    : !decisions.length && !files.length && cards.length === 1 && (cards[0]?.kind === "work" || cards[0]?.kind === "result") ? cards[0] : undefined;
  const others = cards.filter(card => card !== primary);
  const details = !!(others.length || decisions.length || files.length);
  const status = workStatus(w, work);
  const summary = [status,
    decisions.length && w(`${decisions.length} 项决定`, `${decisions.length} ${decisions.length === 1 ? "decision" : "decisions"}`),
    files.length && w(`${files.length} 个文件`, `${files.length} ${files.length === 1 ? "file" : "files"}`),
    others.length && !decisions.length && !files.length && w("详情", "Details"),
  ].filter(Boolean).join(" · ");
  const warning = ["failed", "blocked", "rework", "unknown"].includes(work.phase);
  return <>
    <View style={[s.row, { gap: 4 }]} accessibilityLiveRegion="polite">
      {primary && <Pressable testID={`chat-card-${primary.kind}-${primary.id}`} accessibilityRole="button"
        accessibilityLabel={`${status} · ${primary.title}`} onPress={() => open(primary)} hitSlop={4}
        style={[s.row, { minHeight: 40, flexShrink: 1, gap: 4 }]}>
        <Text numberOfLines={1} style={warning ? s.warn : s.accent}>{status} · {primary.title}</Text>
        <ChevronRight color={ink.accent} size={16} />
      </Pressable>}
      {details ? <Pressable testID={`chat-work-details-${id}`} accessibilityRole="button" accessibilityState={{ expanded }}
        accessibilityLabel={`${w("工作详情", "Work details")} · ${summary}`} onPress={() => expand(!expanded)} hitSlop={4}
        style={[s.row, { minHeight: 40, minWidth: 40, justifyContent: "center", gap: 4, flexShrink: primary ? 0 : 1 }]}>
        {!primary && <Text style={warning ? s.warn : s.accent} numberOfLines={1}>{summary}</Text>}
        <ChevronDown color={ink.accent} size={16} style={{ transform: [{ rotate: expanded ? "180deg" : "0deg" }] }} />
      </Pressable> : !primary && <Text style={warning ? s.warn : s.hint}>{status}</Text>}
    </View>
    {expanded && <>
      {decisions.map((decision, i) => <Text key={i} style={s.hint}>{decision.title} · {decision.selected.join(w("、", ", "))}</Text>)}
      {files.map((name, i) => <View key={i} style={s.row}><FileText color={ink.muted} size={15} /><Text style={s.hint}>{name}</Text></View>)}
      {others.map(children)}
    </>}
  </>;
}

/** Trim a message or select an exact range. Never pass edited text off as a quote. */
export function QuoteEditor({ message, quote, save, cancel }: {
  message: CouncilChatMessage; quote?: CouncilChatQuote; save(q: CouncilChatQuote): void; cancel(): void;
}) {
  const s = useStyles(); const w = useWords();
  const [text, change] = useState(quote?.excerpt ?? message.text);
  const [selection, select] = useState("");
  const excerpt = selection || text;
  const valid = !!excerpt.trim() && message.text.includes(excerpt);
  return <View style={s.group}>
    <Text style={s.title}>{w("引用片段", "Quote an excerpt")}</Text>
    <Text style={s.hint}>{w("选中要引用的文字，或删掉前后不需要的部分。", "Select a passage or trim the text at either end.")}</Text>
    <TextInput style={[s.field, { minHeight: 90, maxHeight: 180, textAlignVertical: "top" }]} multiline accessibilityLabel={w("引用原文", "Quoted text")}
      value={text} onChangeText={value => { change(value); select(""); }} onSelectionChange={event => {
        const { start, end } = event.nativeEvent.selection;
        select(text.slice(start, end));
      }} />
    {!valid && <Text style={s.warn}>{w("请选择原文中的连续片段。", "Choose a continuous passage from the original.")}</Text>}
    <View style={s.wrap}>
      <Action label={w("取消", "Cancel")} onPress={cancel} />
      <Action label={w("全文", "Full text")} onPress={() => save({ id: message.id, revision: message.revision })} />
      <Action primary label={w("引用片段", "Use excerpt")} disabled={!valid} onPress={() => {
        if (valid) save({ id: message.id, revision: message.revision, ...(excerpt !== message.text && { excerpt }) });
      }} />
    </View>
  </View>;
}
