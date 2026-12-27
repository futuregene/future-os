import { councilAutoIntent, type CouncilIntent, type CouncilPhase, type CouncilReference, type CouncilSnapshot, type CouncilSuggestion } from "@future-os/remote-protocol";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { Text, View } from "react-native";
import { SelectionSheet } from "../../components/SelectionSheet";
import type { Draft } from "./journal";
import { useCouncilConfirm } from "./Decider";
import { projectFor, type Target } from "./routes";
import { Action, Card, useStyles, useWords, type Words } from "./ui";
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

export function suggestionNotice(w: Words) {
  return w("你已开启 Decider。请求建议时，Future 平台可能收到部分草稿、工作阶段、项目名、会话标题和候选模型名，并扣除积分。开启自动分工时，即使不请求建议，发送新工作也可能分享部分草稿和候选模型名并扣费。",
    "Decider may send draft excerpts, the work stage, project names, conversation titles and candidate model names to the Future platform for suggestions. Automatic model selection can also share draft excerpts and model names when you send new work, even if you don’t ask for a suggestion. Both use credits.");
}

export function automaticNotice(w: Words) {
  return w("发送时，Decider 可能将草稿片段、阶段和项目名发给 Future 平台并扣费。自动分工还可能发送候选模型名并另扣费。",
    "On send, Decider may share draft excerpts, stage and project names with Future and use credits. Automatic model selection may also share model names and cost extra.");
}

/** Only a matching explicit send may continue after inspection. The controller
 * guards the host generation; the editor also guards navigation and edits. */
export function useIntentCheck(c: Controller, target: Target) {
  const editor = useMemo(() => ({ target, data: c.data, journal: c.journal, storageError: c.storageError }), [target, c.data, c.journal, c.storageError]);
  const [result, setResult] = useState<{ editor: typeof editor; decision: ReturnType<typeof councilAutoIntent> }>();
  const review = result?.editor === editor ? result : undefined;
  // Once review replaces Send, a queued tap on the old button is no longer valid.
  const step = review ?? editor;
  const active = useRef<typeof step | undefined>(undefined);
  useLayoutEffect(() => {
    active.current = step;
    return () => { active.current = undefined; };
  }, [step]);
  const live = () => active.current === step && c.live();
  async function check(text: string, phase: CouncilPhase, intent: CouncilIntent, deciderRevision: number) {
    const projectId = target.projectId;
    const reply = await c.inspect({ op: "suggest", automatic: true, deciderRevision, text, phase, intent: "delegate", projectId });
    if (!live()) return false;
    const decision = councilAutoIntent(c.data, reply, text, projectId);
    if (decision && decision.intent === intent && decision.projectId === projectId) return true;
    setResult({ editor, decision });
    return false;
  }
  return { live, review, check };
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
  const warning = suggestionNotice(w);
  const reasons = {
    explicit: w("沿用所选项目", "Selected project"), reference: w("根据参考记录", "Based on references"), name: w("提到了项目名", "Project named in your text"),
    ambiguous: w("匹配多个项目，请手动选择", "Several matches. Choose a project manually"), none: w("未匹配到项目", "No project matched"),
  };
  const project = c.data.projects.find(p => p.id === suggestion?.projectId);
  const session = c.data.sessions.find(x => x.id === (target.sessionId ?? suggestion?.sessionId));
  const continuing = !!target.sessionId || !!suggestion?.sessionId;
  const model = continuing ? undefined : suggestion?.model;
  return <Card>
    <Text style={s.hint}>{w("不确定放在哪个项目？这台电脑会根据草稿、工作方式、阶段、项目和参考资料的编号与标题给出建议，不会开始工作。", "Not sure where to send it? Ask this computer for a suggestion. It gets your draft, stage, intent, project and reference IDs and titles. No work starts.")}</Text>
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
