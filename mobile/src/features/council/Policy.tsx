import { useState } from "react";
import { Text, View } from "react-native";
import type { CouncilImprovement, CouncilPolicy, CouncilTrial } from "@future-os/remote-protocol";
import type { ScreenProps } from "./routes";
import { Action, Card, Content, Disclosure, Pick, confirmAction, labels, useStyles, useWords } from "./ui";

function Improvement({ c, item }: Pick<ScreenProps, "c"> & { item: CouncilImprovement }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const { id, projectId, phase, revision, sampleCount, problemCount, kind, state } = item;
  const project = c.data.projects.find(p => p.id === projectId);
  const active = state === "active";
  const action = active ? "withdraw" : "adopt";
  const title = {
    handoff: w("先列交接清单", "Start with a handoff checklist"),
    verification: w("对照原要求逐项检查", "Check each original requirement"),
    simplify: w("已有计划就不再重做", "Skip a second round of planning"),
  }[kind];
  const change = {
    handoff: w("下次开始前，先列出目标、限制、已有材料和验收要求，找出缺口。", "Before starting, list goals, limits, available materials and requirements. Flag what’s missing."),
    verification: w("请助手说明每一项要求有什么证据，哪些还没有验证。", "Ask the assistant to show evidence for each requirement and flag anything untested."),
    simplify: w("要求已经清楚时，请助手沿用原计划，直接开始下一步。", "When the requirements are clear, ask the assistant to use the existing plan and move on."),
  }[kind];
  const label = active ? w("撤回改进", "Undo change") : w("采用建议", "Use suggestion");
  const scope = [project?.name ?? w("原项目暂不可见", "Project unavailable"), l[phase]].join(" · ");
  const slot = `improvement:${id}`;
  const paused = c.data.policy.frozen || !["propose", "managed"].includes(c.data.policy.learning) || !project || project.paused;
  const blocked = c.blocked(slot) || (!active && paused);
  return <View testID="council-improvement" style={s.panel}>
    <Text style={s.accent}>{scope} · {active ? w("已采用", "Adopted") : state === "withdrawn" ? w("已撤回", "Withdrawn") : w("建议", "Suggestion")}</Text>
    <Text accessibilityRole="header" style={s.title}>{title}</Text>
    <Text style={s.text}>{change}</Text>
    <Text style={s.hint}>{w(`依据：${sampleCount} 次记录中，${problemCount} 次遇到问题。`, `Based on ${sampleCount} records, ${problemCount} with problems.`)}</Text>
    {paused && state !== "withdrawn" && <Text style={s.hint}>{w("改进已暂停，请核对项目和下方的改进设置。", "Changes paused. Check the project and improvement settings below.")}</Text>}
    {state !== "withdrawn" && <Action primary={!active} label={label} disabled={blocked} onPress={() => {
      if (blocked) return;
      const effect = active ? w("以后的委托不再附上这条要求。正在进行的工作不变。", "Future requests will no longer include this step. Work in progress won’t change.") : change;
      confirmAction(w, label, `${c.host} · ${scope}\n${title}\n${effect}`, () => void c.send({ op: "improvement", id, revision, action }, slot));
    }} />}
  </View>;
}

export function Policy({ c }: ScreenProps) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const { policy, trials, models, improvements } = c.data;
  const [draft, setDraft] = useState<CouncilPolicy>();
  const current = draft ?? policy;
  const conflict = current.revision !== policy.revision;
  const names = {
    fixed: w("固定", "Fixed"), suggest: w("只建议", "Suggest"), auto: w("自动分工", "Automatic"),
    off: w("关闭", "Off"), observe: w("观察", "Observe"), propose: w("提出建议", "Suggest improvements"), managed: w("限范围试用", "Managed"),
    candidate: w("候选", "Candidate"), shadow: w("只做对照", "Compare only"), trial: w("试验中", "Trial"), stable: w("稳定", "Stable"),
    rejected: w("已拒绝", "Rejected"), revoked: w("已撤回", "Revoked"), start: w("开始试验", "Start trial"), promote: w("转为稳定", "Promote"), reject: w("拒绝", "Reject"), revoke: w("撤回", "Revoke"),
  };
  const options = models.map(value => ({ label: value, value }));
  function update(model: string, patch?: Partial<CouncilPolicy["profiles"][number]>) {
    const profiles = patch ? current.profiles.map(p => p.model === model ? { ...p, ...patch } : p) : current.profiles.filter(p => p.model !== model);
    setDraft({ ...current, profiles });
  }
  function save(next: CouncilPolicy) {
    void c.send({ op: "savePolicy", policy: next }).then(r => { if (r) setDraft(undefined); });
  }
  function trialRow(t: CouncilTrial) {
    const actions = ({ candidate: ["shadow", "reject"], shadow: ["start", "reject"], trial: ["promote", "reject", "revoke"], stable: ["revoke"], rejected: [], revoked: [] } as const)[t.status];
    return <Card key={t.id}>
      <Text style={s.hint}>{c.data.projects.find(x => x.id === t.projectId)?.name} · {names[t.status]} · v{t.revision}</Text>
      <Text style={s.title}>{t.title}</Text><Text selectable style={s.text}>{t.evidence}</Text>
      <View style={s.wrap}>{actions.map(action => <Action key={action} label={names[action]} disabled={c.blocked("trialControl") || (policy.frozen && action !== "revoke" && action !== "reject")}
        onPress={() => confirmAction(w, `${names[action]}?`, `${c.host} · ${t.title}`, () => void c.send({ op: "trialControl", id: t.id, revision: t.revision, action }))} />)}</View>
    </Card>;
  }
  return <Content>
    <Text accessibilityRole="header" style={s.hero}>{w("分工与改进", "Work settings")}</Text>
    <Text style={s.hint}>{c.host} · {names[policy.mode]} · {policy.frozen ? w("改进已暂停", "Frozen") : names[policy.learning]}</Text>
    {!!improvements?.length && <>
      <Text style={s.text}>{w("采用后，只调整这个项目同一阶段的新工作。最多试 6 次或 30 天，遇到返工、失败或中断就停。不换助手，不增加权限，可随时撤回。", "Only new work in this project and stage changes. Try it for up to six assignments or 30 days. Rework, failure or interruption stops it. No new permissions or change of assistant. Undo it any time.")}</Text>
      {improvements.map(item => <Improvement key={item.id} c={c} item={item} />)}
    </>}
    <Action disabled={c.blocked("savePolicy")} label={policy.frozen ? w("恢复改进", "Resume improvements") : w("暂停改进", "Pause improvements")} onPress={() => confirmAction(w,
      policy.frozen ? w("恢复改进？", "Resume improvements?") : w("暂停改进并停止正在进行的试用？", "Pause improvements and stop active trials?"), c.host, () => save({ ...policy, frozen: !policy.frozen }))} />
    <Card>
      <Disclosure label={w("高级设置：模型与分工", "Advanced: models and roles")}>
      <Text style={s.title}>{w("新会话分工", "New conversations")}</Text>
      <Text style={s.hint}>{w("不会替换已有会话的模型，不增加工具权限。自动模式按阶段选择可用模型。", "Existing conversations keep their model and permissions. Automatic mode selects eligible models by phase.")}</Text>
      <View style={s.wrap}>{(["fixed", "suggest", "auto"] as const).map(mode => <Action key={mode} label={names[mode]} selected={mode === current.mode} onPress={() => setDraft({ ...current, mode })} />)}</View>
      <Pick title={w("协调模型", "Coordinator")} value={current.coordinatorModel} options={[{ value: "", label: w("电脑默认", "Computer default") }, ...options]} onSelect={coordinatorModel => setDraft({ ...current, coordinatorModel })} />
      {current.profiles.map(p => <Card key={p.model}>
        <Text style={s.title}>{p.model}</Text>
        <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(phase => <Action key={phase} label={l[phase]} selected={p.phases.includes(phase)}
          onPress={() => update(p.model, { phases: p.phases.includes(phase) ? p.phases.filter(x => x !== phase) : [...p.phases, phase] })} />)}</View>
        <Action selected={p.localOnly} label={w("只在这台电脑上运行", "Run only on this computer")} onPress={() => update(p.model, { localOnly: !p.localOnly })} />
        <Action danger label={w("移除", "Remove")} onPress={() => update(p.model)} />
      </Card>)}
      <Pick title={w("加入模型池", "Add to model pool")} value="" options={options.filter(o => !current.profiles.some(p => p.model === o.value))}
        onSelect={model => setDraft({ ...current, profiles: [...current.profiles, { model, phases: ["plan"], localOnly: false }] })} />
      </Disclosure>
      <View style={s.rule} />
      <Text style={s.title}>{w("允许的改进方式", "How to improve")}</Text>
      <Text style={s.hint}>{w("只观察不会改变做法。选择提出建议后，可以逐条决定是否采用。", "Observation alone changes nothing. Turn on suggestions to review each proposed change.")}</Text>
      <View style={s.wrap}>{(["off", "observe", "propose", "managed"] as const).map(learning => <Action key={learning} label={names[learning]} selected={learning === current.learning} onPress={() => setDraft({ ...current, learning })} />)}</View>
      {conflict && <Text style={s.warn}>{w("设置已变更，请核对后再保存。", "Policy changed. Check the new version.")}</Text>}
      <Action primary label={w("保存设置", "Save settings")} disabled={conflict || !draft || c.blocked("savePolicy") || current.profiles.some(p => !p.phases.length) || (current.mode === "auto" && !current.profiles.length)}
        onPress={() => confirmAction(w, w("保存会使相关试验失效。继续？", "Changes invalidate affected trials. Continue?"), `${c.host} · ${names[current.mode]} · ${names[current.learning]}`, () => save(current))} />
      {!!draft && <Action label={w("放弃改动", "Discard changes")} onPress={() => setDraft(undefined)} />}
    </Card>
    {!!trials.length && <Disclosure label={w("试验与证据", "Trials and evidence")}>
      {trials.map(trialRow)}
    </Disclosure>}
  </Content>;
}
