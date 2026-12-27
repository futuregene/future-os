import type { CouncilProject } from "@future-os/remote-protocol";
import { Pressable, Text, View } from "react-native";
import { useCouncilConfirm } from "./Decider";
import { projectFor, type ScreenProps } from "./routes";
import { Action, useStyles, useWords, type Words } from "./ui";

type Props = Pick<ScreenProps, "c" | "push"> & { project: CouncilProject };

export function ProjectPortrait({ c, push, project }: Props) {
  const s = useStyles(); const w = useWords();
  const portrait = project.portrait;
  if (!portrait) return null;
  const { focus, recent, workCount, delivered } = portrait;
  return <View testID="council-portrait" style={s.inset}>
    <Text style={s.hint}>{w("项目概览 · 自动整理", "Project overview · Automatic")}</Text>
    {!!focus.length && <Text style={s.title} numberOfLines={2}>{focus.join("  ·  ")}</Text>}
    <Text style={s.text}>{w(`${project.sessionIds.length} 段会话 · ${workCount} 项工作 · 已交付 ${delivered}`,
      `Conversations ${project.sessionIds.length} · Work ${workCount} · Delivered ${delivered}`)}</Text>
    {!!recent.length && <Text style={s.hint}>{w("最近的工作与想法 · 点开核对原记录", "Recent work and ideas · View sources")}</Text>}
    {recent.map(source => {
      const entry = c.data.entries.find(e => e.id === source.id && e.projectId === project.id && !e.folded
        && (e.kind === "idea" || e.kind === "work") && e.title === source.title);
      if (!entry) return <Text key={source.id} style={s.hint} numberOfLines={2}>{source.title} · {w("原记录未载入", "Source not loaded")}</Text>;
      return <Pressable key={entry.id} accessibilityRole="button" accessibilityLabel={`${w("原记录", "Source")} · ${entry.title}`}
        style={({ pressed }) => [s.row, s.control, pressed && s.pressed]} onPress={() => push({ page: "entry", entry })}>
        <Text style={[s.accent, s.fill]} numberOfLines={2}>{entry.title}</Text><Text style={s.actionText}>›</Text>
      </Pressable>;
    })}
  </View>;
}

export const filingNotice = (w: Words) => w("加入后，今后委托可能使用适用的可共享项目记忆。不会发送消息或授予工具权限。",
  "Future assignments may use applicable shareable project memory. Joining sends no message and grants no tool permissions.");

export function FilingSuggestions({ c, push, project, covered }: Props & { covered: boolean }) {
  const s = useStyles(); const w = useWords();
  const disabled = covered || c.blocked("assign") || c.aging || !c.data.agentAvailable;
  const ask = useCouncilConfirm(c, disabled);
  if (project.paused || !c.data.filingSuggestions?.length) return null;
  const suggested = new Map(c.data.filingSuggestions.filter(x => x.projectId === project.id && x.stamp).map(x => [x.sessionId, x.stamp]));
  const sessions = c.data.sessions.filter(x => suggested.has(x.id) && x.title.trim() && !projectFor(c.data, x.id)
    && !x.question && ["idle", "completed", "failed"].includes(x.status));
  if (!sessions.length) return null;
  return <View testID="council-filing-suggestions" style={s.panel}>
    <Text style={s.title}>{w("建议加入的会话", "Suggested conversations")}</Text>
    <Text style={s.hint}>{w("此项目有记忆，需逐条确认。", "This project has memory. Confirm each addition.")}{" "}{filingNotice(w)}</Text>
    {sessions.map(session => <View key={session.id} style={s.row}>
      <View style={s.fill}>
        <Action label={session.title} onPress={() => push({ page: "session", sessionId: session.id })} />
      </View>
      <Action label={w("确认加入", "Review addition")} disabled={disabled} onPress={() => ask(w("将会话加入项目？", "Add conversation to project?"),
        `${session.title} → ${project.name}\n${filingNotice(w)}`,
        () => void c.send({ op: "confirmFiling", sessionId: session.id, projectId: project.id, stamp: suggested.get(session.id)! }, "assign"))} />
    </View>)}
  </View>;
}
