import type { CouncilPhase, CouncilReference, CouncilSnapshot, CouncilSuggestion } from "@future-os/remote-protocol";
import { useState } from "react";
import { Text, View } from "react-native";
import { SelectionSheet } from "../../components/SelectionSheet";
import type { Draft } from "./journal";
import { useCouncilConfirm } from "./Decider";
import { projectFor, type Target } from "./routes";
import { Action, Card, useStyles, useWords } from "./ui";
import type { Controller } from "./useCouncil";

type References = NonNullable<Draft["references"]>;
export function referenceScope(data: CouncilSnapshot, refs: References, target: Target) {
  const stale = refs.length > 32 || new Set(refs.map(r => r.id)).size !== refs.length || refs.some(r =>
    !data.entries.some(e => e.id === r.id && e.title === r.title && e.projectId === r.projectId));
  const crosses = refs.some(r => r.projectId !== target.projectId);
  const needsTarget = !!refs.length && !target.projectId && (crosses || !target.sessionId);
  const references = refs.length ? refs.map(({ id, title }) => ({ id, title })) : undefined;
  return { stale, crosses, needsTarget, references };
}

export function ReferencePicker({ c, refs, change }: { c: Controller; refs: References; change(next: References): void }) {
  const w = useWords(); const s = useStyles();
  const [open, setOpen] = useState(false);
  const name = (id?: string) => c.data.projects.find(p => p.id === id)?.name ?? id ?? w("未归属", "Unassigned");
  function toggle(id: string) {
    if (c.busy) return;
    if (refs.some(x => x.id === id)) { change(refs.filter(x => x.id !== id)); return; }
    const entry = c.data.entries.find(e => e.id === id);
    if (entry && refs.length < 32) change([...refs, { id, title: entry.title, projectId: entry.projectId }]);
  }
  return <View>
    <Action label={`${w("选择参考", "References")} · ${refs.length}`} onPress={() => setOpen(true)} disabled={c.busy || !c.data.entries.length} />
    {open && <SelectionSheet visible closeOnSelect={false} title={w("选择参考（最多 32 条）", "References (up to 32)")} closeLabel={w("完成", "Done")} emptyLabel={w("未找到记录", "No matching records")}
      searchPlaceholder={w("搜索参考", "Search references")} selectedValue={null} selectedValues={refs.map(r => r.id)} onClose={() => setOpen(false)} onSelect={toggle}
      options={c.data.entries.map(e => ({ value: e.id, label: e.title, description: `${name(e.projectId)} · ${e.buildId ?? e.id}`, disabled: refs.length >= 32 && !refs.some(x => x.id === e.id) }))} />}
    {refs.map(r => <View style={s.row} key={r.id}>
      <Text style={[s.text, s.fill]}>{name(r.projectId)} · {r.title}</Text>
      <Action disabled={c.busy} label={w("移除", "Remove")} onPress={() => toggle(r.id)} />
    </View>)}
  </View>;
}

interface Props {
  c: Controller; target: Target; text: string; phase: CouncilPhase; intent: "delegate" | "explore";
  references?: CouncilReference[]; disabled: boolean; apply(next: Target, model?: string): void;
}
// The suggestion projection is read-only. Never patch the live board with it,
// or offer a receiver whose identity or membership changed during the request.
function checkedSuggestion(before: CouncilSnapshot, reply: CouncilSnapshot, target: Target, phase: CouncilPhase, references?: CouncilReference[]) {
  const v = reply.suggestion;
  if (!v || !Array.isArray(v.alternatives) || !["explicit", "reference", "name", "ambiguous", "none"].includes(v.reason)) return;
  if (before.decider?.revision !== reply.decider?.revision || before.policy.revision !== reply.policy.revision) return;
  if (references?.some(ref => {
    const entry = before.entries.find(x => x.id === ref.id);
    return !entry || !reply.entries.some(x => x.id === ref.id && x.title === ref.title && x.projectId === entry.projectId);
  })) return;
  const projectId = v.projectId ?? target.projectId;
  if (projectId) {
    const previous = before.projects.find(p => p.id === projectId);
    const latest = reply.projects.find(p => p.id === projectId);
    if (!previous || !latest || latest.paused || previous.revision !== latest.revision || (target.projectId && target.projectId !== projectId)) return;
  }
  const receiver = target.sessionId ?? v.sessionId;
  if (receiver) {
    if (v.sessionId && v.sessionId !== receiver) return;
    for (const snapshot of [before, reply]) {
      const session = snapshot.sessions.find(x => x.id === receiver);
      if (!session || session.question || session.status === "approval" || projectFor(snapshot, receiver)?.id !== (v.projectId ?? target.projectId)) return;
    }
  } else if (v.model) {
    for (const snapshot of [before, reply]) {
      const profile = snapshot.policy.profiles.find(p => p.model === v.model);
      if (!snapshot.models.includes(v.model) || (profile && (profile.localOnly || !profile.phases.includes(phase)))) return;
    }
  }
  return v;
}

/** Remount for each draft version. A late suggestion can never retarget later edits. */
export function Suggestion({ c, text, target, phase, intent, references, disabled, apply }: Props) {
  const w = useWords(); const s = useStyles();
  const [result, setResult] = useState<{ data: CouncilSnapshot; value?: CouncilSuggestion }>();
  const suggestion = result?.data === c.data ? result.value : undefined;
  async function request() {
    if (disabled || c.locked) return;
    setResult(undefined);
    const reply = await c.inspect({ op: "suggest", text, phase, intent, projectId: target.projectId, references });
    setResult({ data: c.data, value: reply && checkedSuggestion(c.data, reply, target, phase, references) });
  }
  const ask = useCouncilConfirm(c, disabled || c.locked);
  const label = w("建议项目与模型", "Suggest project and model");
  const warning = w("请求建议时，Decider 可将草稿片段、工作阶段、项目名称、会话标题和候选模型名称发给 Future 平台，消耗账号额度。「自动分工」模式下，即使不请求建议，发送新工作时也可能提交草稿片段和候选模型名称，供 Decider 自动选派模型。",
    "For suggestions, Decider may send draft excerpts, the work stage, project names, conversation titles and candidate model names to the Future platform. In Automatic mode, sending new work can also share draft excerpts and candidate model names for automatic selection, even if you don’t ask for a suggestion. This uses account credits.");
  const reasons = {
    explicit: w("沿用所选项目", "Selected project"), reference: w("根据参考记录", "Based on references"), name: w("提到了项目名", "Project named in your text"),
    ambiguous: w("匹配多个项目，请手动选择", "Several matches. Choose a project manually"), none: w("未匹配到项目", "No project matched"),
  };
  const project = c.data.projects.find(p => p.id === suggestion?.projectId);
  const session = c.data.sessions.find(x => x.id === (target.sessionId ?? suggestion?.sessionId));
  const continuing = !!target.sessionId || !!suggestion?.sessionId;
  const model = continuing ? undefined : suggestion?.model;
  return <Card>
    <Text style={s.hint}>{w("不确定发到哪里？点下面的按钮，把草稿、阶段、意图、所选项目和参考的编号与标题发给这台电脑。只给建议，不开始工作。", "Not sure where to send it? Ask this computer for a suggestion. It gets your draft, stage, intent, project and reference IDs and titles. No work starts.")}</Text>
    {c.data.decider?.enabled && <Text style={s.warn}>{warning}</Text>}
    <Action label={label} disabled={disabled || c.locked} onPress={() => c.data.decider?.enabled ? ask(label, warning, request) : void request()} />
    {result?.data === c.data && !suggestion && <Text style={s.warn}>{w("建议不可用，请核对项目、会话和参考。", "Suggestion unavailable. Check the project, conversation and references.")}</Text>}
    {suggestion && <>
      <Text style={s.title}>{suggestion.decider ? w("Decider 优化的建议", "Refined by Decider") : reasons[suggestion.reason]}</Text>
      {!project && suggestion.alternatives.map(id => <Text key={id} style={s.text}>{c.data.projects.find(p => p.id === id)?.name ?? id}</Text>)}
      {project && <Text style={s.text}>{c.host} · {project.name} · {session?.title ?? w("新会话", "New conversation")}</Text>}
      {continuing ? <Text style={s.hint}>{w("原会话保留原模型", "Existing conversation keeps its model")} · {session?.model ?? "—"}</Text>
        : !!model && <Text style={s.text}>{w("模型", "Model")} · {model}</Text>}
      {(suggestion.reason !== "ambiguous" || (suggestion.decider && project)) && (project || model) && <Action label={w("确认采用建议", "Confirm suggestion")} disabled={disabled || c.locked}
        onPress={() => {
          if (!c.live() || disabled) return;
          const sessionId = target.sessionId ?? suggestion.sessionId;
          apply({ projectId: project?.id ?? target.projectId, sessionId, cwd: sessionId ? undefined : target.cwd }, model);
          setResult(undefined);
        }} />}
    </>}
  </Card>;
}
