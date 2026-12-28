import type { CouncilChatCard, CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import { useState } from "react";
import { PanResponder, Pressable, Text, TextInput, View } from "react-native";
import { Bookmark, Check, ChevronRight, Clock, CornerUpLeft, FileText, Folder, MessagesSquare, PackageOpen, Quote, ScrollText, Send } from "lucide-react-native";
import { Action, useInk, useStyles, useWords } from "./ui";

export function ChatRow({ message, messages, selected, highlighted, host, quote, open, jump }: {
  message: CouncilChatMessage; messages: CouncilChatMessage[]; selected: boolean; highlighted?: boolean; host?: string;
  quote(): void; open(card: CouncilChatCard): void; jump(id: string, revision?: number): void;
}) {
  const s = useStyles(); const ink = useInk(); const w = useWords();
  const mine = message.role === "user";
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
  if (message.replyTo && !links.some(q => q.id === message.replyTo)) links.unshift({ id: message.replyTo });
  const types = {
    project: [Folder, w("项目", "Project")], session: [MessagesSquare, w("会话", "Conversation")],
    result: [PackageOpen, w("成果", "Result")], brief: [ScrollText, w("奏折", "Brief")],
    memory: [Bookmark, w("记忆", "Memory")], work: [FileText, w("工作", "Work")],
    duty: [Clock, w("照看", "Duty")], delegate: [Send, w("核对委托", "Review delegation")],
  } as const;
  return <View testID={`chat-message-${message.id}`} style={{ alignItems: mine ? "flex-end" : "flex-start" }} {...gesture.panHandlers}>
    <View style={{ maxWidth: "92%", alignItems: mine ? "flex-end" : "flex-start" }}>
      <View style={[s.row, { flexDirection: mine ? "row-reverse" : "row", minHeight: 34, gap: 6 }]}>
        <Text style={s.hint} numberOfLines={1}>{[host, who, clock].filter(Boolean).join(" · ")}</Text>
        {ready && <Pressable accessibilityRole="button" accessibilityState={{ selected }} accessibilityLabel={`${action} · ${message.text}`}
          testID={`chat-quote-${message.id}`} hitSlop={6} onPress={quote} style={{ padding: 7 }}>
          {selected ? <Check color={ink.accent} size={16} /> : <Quote color={ink.muted} size={14} />}
        </Pressable>}
      </View>
      <View style={[s.panel, { gap: 7, borderRadius: 17, borderTopLeftRadius: mine ? 17 : 4, borderTopRightRadius: mine ? 4 : 17,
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
        {!!message.text && <Pressable accessible={false} onLongPress={ready ? quote : undefined}><Text style={s.text}>{message.text}</Text></Pressable>}
        {message.state === "pending" && <Text style={s.hint}>{w("正在思考…", "Thinking…")}</Text>}
        {message.state === "failed" && <Text style={s.warn}>{w("暂时无法回复", "Couldn’t reply")}</Text>}
        {message.state === "unknown" && <Text style={s.warn}>{w("尚未确认，不会重发", "Unconfirmed. Won’t resend.")}</Text>}
        {message.cards?.map((card, i) => {
          const type = types[card.kind];
          if (!type) return null;
          const [Icon, label] = type;
          return <Pressable key={`${card.kind}:${card.id}:${i}`} accessibilityRole="button" accessibilityLabel={`${label} · ${card.title}`}
            testID={`chat-card-${card.kind}-${card.id}`} onPress={() => open(card)}
            style={({ pressed }) => [s.row, s.inset, { minHeight: 50, backgroundColor: mine ? ink.card : ink.wash, gap: 9 }, pressed && s.pressed]}>
            <Icon color={ink.accent} size={19} /><View style={{ flexShrink: 1 }}>
              <Text style={s.hint}>{[label, card.buildId].filter(Boolean).join(" · ")}</Text>
              <Text style={s.accent} numberOfLines={2}>{card.title}</Text>
            </View><ChevronRight color={ink.accent} size={16} />
          </Pressable>;
        })}
      </View>
    </View>
  </View>;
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
