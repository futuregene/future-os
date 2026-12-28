import type { CouncilChatMessage } from "@future-os/remote-protocol";
import { useEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import type { Controller } from "./useCouncil";
import { Action, Card, Content, Pick as Picker, useStyles, useWords } from "./ui";

/** An explicit worker handoff. Never use a model's description as the task,
 * infer consent from opening a card, or run a second intent/model check. */
export function ChatDelegate({ c, draftKey, original, back }: {
  c: Controller;
  draftKey: string; original?: CouncilChatMessage; back(): void;
}) {
  const w = useWords(); const s = useStyles();
  const draft = original ? undefined : c.journal.drafts[draftKey];
  const text = original?.text ?? draft?.text;
  const quotes = original?.quotes ?? draft?.chatQuotes;
  const [projectId, select] = useState(original?.projectId ?? draft?.chatProject);
  const project = c.data.projects.find(p => p.id === projectId);
  const participation = c.data.phasePreferences?.find(p => p.projectId === projectId && p.phase === "implement")?.participation ?? project?.participation;
  const restricted = participation === "lead" || participation === "explore";
  // Full quotes outside the latest page must be visible at confirmation too.
  // Resolve one address per read and never replace a stale version with a new one.
  const [prior, setPrior] = useState<CouncilChatMessage[]>([]);
  const [missing, setMissing] = useState(false);
  const fetching = useRef(false);
  const messages = [...c.data.chat?.messages ?? [], ...prior];
  const need = quotes?.find(q => !q.excerpt && !messages.some(m => m.id === q.id));
  useEffect(() => {
    if (!need || fetching.current || missing || c.locked || !c.live()) return;
    fetching.current = true;
    void c.inspect({ op: "chatHistory", around: need.id }).then(result => {
      fetching.current = false;
      const item = result?.chat?.messages.find(m => m.id === need.id && m.revision === need.revision);
      if (item) setPrior(old => [...old, item]); else setMissing(true);
    });
  }, [c, need, missing]);
  const stale = quotes?.some(q => {
    const m = messages.find(item => item.id === q.id);
    return m && (m.revision !== q.revision || m.projectId !== projectId || (q.excerpt && !m.text.includes(q.excerpt)));
  });
  const invalid = !text?.trim() || !c.data.chat || (original && original.role !== "user") || (projectId && !project) || stale || missing;
  const disabled = !!invalid || !!need || c.blocked(draftKey) || !c.data.agentAvailable || project?.paused;
  async function submit() {
    if (disabled || !text || !c.live()) return;
    const receipt = await c.send({ op: "submit", text, intent: "delegate", phase: "implement", accept: "", projectId,
      ...(original && { chatSource: original.id }), ...(c.data.workControl && { involvement: "delegate" }), ...(quotes?.length && { chatQuotes: quotes }) }, draftKey);
    if (receipt?.status === "accepted") back();
  }
  return <Content>
    <Text style={s.title}>{w("确认委托", "Review delegation")}</Text>
    <Text style={s.accent}>{c.host} · {w("新会话", "New conversation")}</Text>
    <Card>
      <Text style={s.hint}>{w("你的原话", "Your original request")}</Text>
      <Text selectable style={s.text}>{text}</Text>
      {quotes?.map((q, i) => <View key={q.id} style={s.inset}>
        <Text style={s.hint}>{w(`引用 ${i + 1}`, `Quote ${i + 1}`)}</Text>
        <Text selectable style={s.text}>{q.excerpt ?? messages.find(m => m.id === q.id && m.revision === q.revision)?.text ?? (missing ? w("引用不可用", "Quote unavailable") : w("正在核对原文…", "Checking original…"))}</Text>
      </View>)}
    </Card>
    <Picker title={w("交给哪个项目", "Destination project")} value={projectId ?? ""} disabled={!!original?.projectId || !!quotes?.length || c.blocked(draftKey)}
      options={[{ value: "", label: w("新建项目", "New project") }, ...c.data.projects.map(p => ({ value: p.id, label: p.name }))]}
      onSelect={value => select(value || undefined)} />
    <Text style={s.hint}>{restricted ? w("按项目设置，这一步只讨论，不用工具。", "Project settings limit this stage to discussion without tools.")
      : w("确认后会直接开始工作，可在已有权限内修改文件。需要新授权时，请在原会话中处理。", "Confirmation starts work. Files may change within existing permissions. Review new permission requests in the conversation.")}</Text>
    {!!quotes?.length && <Text style={s.warn}>{w("所选引用的内容会一起发送给接收项目。", "The destination project will receive the selected quotes.")}</Text>}
    {project?.paused && <Text style={s.warn}>{w("项目已暂停", "Project paused")}</Text>}
    {!!invalid && <Text style={s.warn}>{w("原消息或项目已变更，请返回核对。", "Message or project changed. Go back to check.")}</Text>}
    <Action primary disabled={disabled} label={w("确认并交代工作", "Confirm and start work")} onPress={() => void submit()} />
    <Action label={w("返回对话", "Back to chat")} onPress={back} />
  </Content>;
}
