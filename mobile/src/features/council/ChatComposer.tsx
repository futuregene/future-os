import type { CouncilChat, CouncilMutation, CouncilSnapshot } from "@future-os/remote-protocol";
import { ArrowUp, ChevronDown, Plus } from "lucide-react-native";
import { Pressable, Text, TextInput, useWindowDimensions, View } from "react-native";
import { SelectionSheet } from "../../components/SelectionSheet";
import { routesWork, routingNotice } from "./chatWork";
import type { Draft } from "./journal";
import { useInk, useStyles, useWords } from "./ui";

export function ChatIntro({ chat }: { chat: CouncilChat }) {
  const w = useWords(); const s = useStyles();
  return <View style={[s.group, { paddingVertical: 36 }]}>
    <Text style={s.hero}>{w("想聊点什么？", "What’s on your mind?")}</Text>
    <Text style={s.text}>{routesWork(chat)
      ? w("可以问「周报写到哪了？」，也可以说「给周报加一张图」。军机处可能立即开始新任务或继续之前的工作，并消耗积分。",
        "Ask “How’s the report going?” or say “Add a chart to the report.” Council may start or continue work immediately and use credits.")
      : chat.automatic === true
        ? w("问「进度怎么样了？」就能了解近况。说「帮我写周报」，军机处就会开始工作，可能消耗积分。", "Ask “How’s it going?” for an update. A request like “Write my weekly report” starts work and may use credits.")
        : w("可以提问，也可以一起想办法。如果收到工作建议，确认后才会开工。", "Ask a question or talk through an idea. If Council proposes work, it waits for your confirmation.")}</Text>
    {routesWork(chat) && <Text style={s.hint}>{routingNotice(w)}</Text>}
    <Text style={s.hint}>{w("点 + 可以指定项目。", "Tap + to choose a project.")}</Text>
  </View>;
}

export type ChatRequest = Extract<CouncilMutation, { op: "chat" }>;
interface Props {
  data?: CouncilSnapshot; draft?: Draft; target?: string;
  editable: boolean; disabled: boolean; picking: boolean;
  pick(open: boolean): void; edit(patch: Partial<Draft>): void;
  warn(message: string): void; send(request: ChatRequest): void;
}

// Use the addressed writer's snapshot for both the hint and the request. A
// search result, another computer or a restored draft cannot opt into work.
export function ChatComposer({ data, draft, target, editable, disabled, picking, pick, edit, warn, send }: Props) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const chat = data?.chat;
  const automatic = chat?.automatic === true;
  const routing = routesWork(chat);
  const projectId = draft?.chatProject;
  const project = data?.projects.find(p => p.id === projectId);
  const choose = w("选择项目", "Choose project");
  const { width, fontScale } = useWindowDimensions();
  const narrow = width < 380 || fontScale > 1.1 || s.text.fontSize > 17;
  const placeholder = narrow && (automatic || routing) ? w("提问或交代任务", "Ask or start a task…")
    : routing ? w("问进度，开始或继续任务", "Ask, start or continue a task…")
    : automatic ? w("有问就答，交代任务就开工", "Get answers or start a task…")
    : target ? w(`发给 ${target}`, `Message ${target}`) : w("和军机处聊聊…", "Message Council…");
  const submit = () => {
    if (disabled || !chat || !draft?.text.trim()) return;
    send({ op: "chat", revision: chat.revision, text: draft.text, projectId,
      ...(automatic && { automatic: true }), ...(routing && { routing: true }), ...(draft.chatQuotes?.length && { quotes: draft.chatQuotes }) });
  };
  return <>
    {!!projectId && data && <Pressable accessibilityRole="button" disabled={!editable || !chat} accessibilityLabel={w("更换项目", "Change project")}
      accessibilityValue={{ text: project?.name }} style={[s.row, { padding: 6 }]} onPress={() => pick(true)}>
      <Text numberOfLines={1} style={[project ? s.accent : s.warn, { flexShrink: 1 }]}>{project?.name ?? w("项目不可用", "Unavailable")}</Text>
      <ChevronDown color={ink.muted} size={14} />
    </Pressable>}
    <View style={s.inputBar}>
      <Pressable accessibilityRole="button" accessibilityLabel={choose} disabled={!editable || !chat} style={s.touch} onPress={() => pick(true)}><Plus color={ink.accent} size={22} /></Pressable>
      <TextInput testID="chat-input" multiline editable={editable} style={[s.field, s.flat, { paddingVertical: 6, maxHeight: 112 }]} accessibilityLabel={w("对话消息", "Chat message")}
        placeholder={placeholder} placeholderTextColor={ink.muted} value={draft?.text ?? ""} onChangeText={text => edit({ text })} />
      <Pressable testID={target ? "fleet-chat-send" : "chat-send"} accessibilityRole="button" accessibilityLabel={target ? w(`发送给 ${target}`, `Send to ${target}`) : w("发送消息", "Send message")}
        disabled={disabled} accessibilityState={{ disabled }} style={s.touch} onPress={submit}>
        <View style={{ backgroundColor: disabled ? ink.wash : ink.accent, borderRadius: 18, padding: 8 }}>
          <ArrowUp size={20} color={disabled ? ink.muted : ink.page} />
        </View>
      </Pressable>
    </View>
    {picking && <SelectionSheet visible title={choose} closeLabel={w("关闭", "Close")} emptyLabel={w("暂无项目", "No projects")} selectedValue={projectId ?? ""}
      options={[{ value: "", label: w("不指定项目", "No project") }, ...data?.projects.map(p => ({ value: p.id, label: p.name })) ?? []]}
      onClose={() => pick(false)} onSelect={value => {
        if (!editable || !chat) return;
        if (draft?.chatQuotes?.length && value !== (projectId ?? "")) warn(w("切换项目前，请先移除已选引用。", "Remove the quotes before changing projects."));
        else edit({ chatProject: value || undefined });
      }} />}
  </>;
}
