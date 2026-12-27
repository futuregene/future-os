import { councilCreateProject, councilExamples, type CouncilDiscovery, type CouncilQuestion } from "@future-os/remote-protocol";
import { ChevronDown } from "lucide-react-native";
import { useLayoutEffect, useRef, useState } from "react";
import { Pressable, Text, View } from "react-native";
import { Estimate } from "./Estimate";
import type { ScreenProps } from "./routes";
import { Action, Card, Field, confirmAction, useInk, useStyles, useWords } from "./ui";

// These cards deliberately have no controller, draft slot or route into a real brief.
function Example({ question, index }: { question: CouncilQuestion; index: number }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [choice, choose] = useState<string>();
  const [open, toggle] = useState(false);
  const label = `${w("示例", "Example")} ${index + 1}`;
  const option = question.options.find(o => o.id === choice);
  return <View style={[s.panel, { paddingVertical: 8 }]}>
    <Pressable testID={`council-example-${index}`} accessibilityRole="button" accessibilityState={{ expanded: open }}
      accessibilityLabel={`${label} · ${question.title}`} onPress={() => toggle(!open)} style={[s.row, s.control]}>
      <Text style={s.accent}>{label}</Text>
      <Text style={[s.title, s.fill]}>{question.title}</Text>
      <ChevronDown color={ink.accent} size={18} style={{ transform: [{ rotate: open ? "180deg" : "0deg" }] }} />
    </Pressable>
    {open && <>
      <Text style={s.hint}>{question.context}</Text>
      {!!question.brief && <Estimate question={question} example />}
      <View style={s.wrap}>
        {question.options.map((o, i) => <Action key={o.id} testID={`council-example-${index}-option-${i}`} label={o.label} selected={choice === o.id} onPress={() => choose(o.id)} />)}
      </View>
      {option && <Text accessibilityLiveRegion="polite" style={s.accent}>{option.note}</Text>}
    </>}
  </View>;
}

export interface ExampleState { examplesHidden: boolean; hideExamples(hidden: boolean): void }
export function Examples({ examplesHidden, hideExamples }: ExampleState) {
  const w = useWords(); const s = useStyles();
  if (examplesHidden) return <Action label={w("显示示例奏折", "Show examples")} onPress={() => hideExamples(false)} />;
  return <View testID="council-examples" style={s.group}>
    <View style={s.row}>
      <Text style={[s.hint, s.fill]}>{w("试选一下，不会发送，也不计入待办。", "Try a choice. Nothing is sent or added to your tasks.")}</Text>
      <Action label={w("隐藏示例", "Hide examples")} onPress={() => hideExamples(true)} />
    </View>
    {councilExamples(w("zh", "en") === "zh").map((question, index) => <Example key={question.id} question={question} index={index} />)}
  </View>;
}

type Suggestion = CouncilDiscovery["groups"][number];
export function ProjectIdea({ c, name, sessions, projectId, projectRevision, generation, workstreams, minNewSessions }: Pick<ScreenProps, "c"> & Suggestion & { minNewSessions?: number }) {
  const w = useWords(); const s = useStyles();
  // A rescan can replace this group without replacing the board snapshot.
  // A native confirmation for the previous generation must expire with it.
  const current = useRef(false);
  useLayoutEffect(() => {
    current.current = true;
    return () => { current.current = false; };
  }, []);
  const [draft, rename] = useState(name);
  const [excluded, exclude] = useState<string[]>([]);
  const selected = sessions.filter(x => x.submitStamp && !excluded.includes(x.id));
  const adding = projectId !== undefined;
  const target = c.data.projects.find(p => p.id === projectId);
  const stale = adding && (!target || target.revision !== projectRevision || target.paused);
  const title = adding ? target?.name ?? name : draft;
  const duplicate = !adding && c.data.projects.some(p => p.name.trim().toLowerCase() === title.trim().toLowerCase());
  const minimum = adding ? 1 : minNewSessions ?? 1;
  const disabled = stale || duplicate || !title.trim() || !selected.length || selected.length < minimum || !c.data.agentAvailable || c.aging || c.blocked("createFromSessions");
  function create() {
    if (disabled) return;
    const preview = [c.host, title.trim(), ...selected.map(x => `• ${x.title}`)].join("\n");
    const question = adding ? w(`将所选会话加入「${title}」？`, `Add these conversations to ${title}?`) : w("创建项目并归入这些会话？", "Create project with these conversations?");
    confirmAction(w, question, preview, () => {
      // A confirmation may outlive the freshness window. send also checks the
      // exact snapshot, authority and connection that produced the preview.
      if (current.current && Date.now() - c.synced < 60_000) void c.send({
        ...councilCreateProject(title, selected),
        ...(projectId !== undefined && { projectId }),
        ...(projectRevision !== undefined && { projectRevision }),
        ...(generation !== undefined && { generation }),
      });
    });
  }
  return <Card>
    {adding ? <Text style={s.title}>{title}</Text> : <Field label={w("项目名称", "Project name")} value={title} onChangeText={rename} maxLength={120} />}
    {stale && <Text style={s.warn}>{w("项目已变更或暂停，请先核对。", "Project changed or paused. Refresh before adding conversations.")}</Text>}
    {!!workstreams?.length && <Text style={s.hint}>{w("建议方向", "Suggested workstreams")} · {workstreams.join(" · ")}</Text>}
    {duplicate && <Text style={s.warn}>{w("已有同名项目，请换个名称。", "That project name is already in use.")}</Text>}
    <Text style={s.hint}>{w("选择要归入的会话", "Choose conversations")} · {selected.length}/{sessions.length}</Text>
    {minimum > 1 && <Text style={selected.length < minimum ? s.warn : s.hint}>{w(`首次整理时，至少选 ${minimum} 段会话才能新建项目。`, `For initial setup, select at least ${minimum} conversations to create a project.`)}</Text>}
    {sessions.map(x => {
      if (!x.submitStamp) return <View key={x.id} style={[s.control, s.row]}>
        <Text style={[s.text, s.fill]}>{x.title}</Text><Text style={s.hint}>{w("只读", "Read only")}</Text>
      </View>;
      const checked = !excluded.includes(x.id);
      return <Pressable key={x.id} accessibilityRole="checkbox" accessibilityState={{ checked }} accessibilityLabel={x.title}
        style={[s.control, s.row]} onPress={() => exclude(checked ? [...excluded, x.id] : excluded.filter(id => id !== x.id))}>
        <Text style={s.actionText}>{checked ? "☑" : "☐"}</Text><Text style={[s.text, s.fill]}>{x.title}</Text>
      </Pressable>;
    })}
    {c.aging && <Text style={s.warn}>{w("请先点「核对」更新会话。", "Tap Check to refresh conversations first.")}</Text>}
    <Action primary label={adding ? w(`加入「${title}」`, `Add to ${title}`) : w("创建项目", "Create project")} disabled={disabled} onPress={create} />
  </Card>;
}
