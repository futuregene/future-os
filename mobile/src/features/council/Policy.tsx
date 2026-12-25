import { useState } from "react";
import { Text, View } from "react-native";
import type { CouncilPolicy, CouncilTrial } from "@future-os/remote-protocol";
import type { ScreenProps } from "./routes";
import { Action, Card, Content, Pick, confirmAction, labels, useStyles, useWords } from "./ui";

export function Policy({ c }: ScreenProps) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const { policy, trials, models } = c.data;
  const [draft, setDraft] = useState<CouncilPolicy>();
  const current = draft ?? policy;
  const conflict = current.revision !== policy.revision;
  const names = {
    fixed: w("固定", "Fixed"), suggest: w("只建议", "Suggest"), auto: w("自动分工", "Automatic"),
    off: w("关闭", "Off"), observe: w("观察", "Observe"), propose: w("提议", "Propose"), managed: w("受控试验", "Managed"),
    candidate: w("候选", "Candidate"), shadow: w("影子对照", "Shadow"), trial: w("试验中", "Trial"), stable: w("稳定", "Stable"),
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
    <Text style={s.hero}>{w("分工与改进", "Routing and learning")}</Text>
    <Text style={s.hint}>{c.host} · v{policy.revision} · {policy.frozen ? w("已冻结", "Frozen") : names[policy.learning]}</Text>
    <Action primary disabled={c.blocked("savePolicy")} label={policy.frozen ? w("解除冻结", "Unfreeze") : w("冻结策略", "Freeze policy")} onPress={() => confirmAction(w,
      policy.frozen ? w("解除冻结？", "Unfreeze policy?") : w("冻结当前策略并停止进行中的试验？", "Freeze current policy and stop active trials?"), c.host, () => save({ ...policy, frozen: !policy.frozen }))} />
    <Card>
      <Text style={s.title}>{w("新会话分工", "New conversations")}</Text>
      <Text style={s.hint}>{w("不会替换已有会话的模型，不增加工具权限。自动模式按阶段选择可用模型。", "Existing conversations keep their model and permissions. Automatic mode selects eligible models by phase.")}</Text>
      <View style={s.wrap}>{(["fixed", "suggest", "auto"] as const).map(mode => <Action key={mode} label={names[mode]} selected={mode === current.mode} onPress={() => setDraft({ ...current, mode })} />)}</View>
      <Pick title={w("协调模型", "Coordinator")} value={current.coordinatorModel} options={[{ value: "", label: w("主机默认", "Host default") }, ...options]} onSelect={coordinatorModel => setDraft({ ...current, coordinatorModel })} />
      {current.profiles.map(p => <Card key={p.model}>
        <Text style={s.title}>{p.model}</Text>
        <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(phase => <Action key={phase} label={l[phase]} selected={p.phases.includes(phase)}
          onPress={() => update(p.model, { phases: p.phases.includes(phase) ? p.phases.filter(x => x !== phase) : [...p.phases, phase] })} />)}</View>
        <Action selected={p.localOnly} label={w("限主机本地推理", "Host-local inference only")} onPress={() => update(p.model, { localOnly: !p.localOnly })} />
        <Action danger label={w("移除", "Remove")} onPress={() => update(p.model)} />
      </Card>)}
      <Pick title={w("加入模型池", "Add to model pool")} value="" options={options.filter(o => !current.profiles.some(p => p.model === o.value))}
        onSelect={model => setDraft({ ...current, profiles: [...current.profiles, { model, phases: ["plan"], localOnly: false }] })} />
      <Text style={s.title}>{w("允许的改进方式", "Learning limits")}</Text>
      <View style={s.wrap}>{(["off", "observe", "propose", "managed"] as const).map(learning => <Action key={learning} label={names[learning]} selected={learning === current.learning} onPress={() => setDraft({ ...current, learning })} />)}</View>
      {conflict && <Text style={s.warn}>{w("策略已更新，请重新核对。", "Policy changed. Check the new version.")}</Text>}
      <Action primary label={w("保存策略", "Save policy")} disabled={conflict || !draft || c.blocked("savePolicy") || current.profiles.some(p => !p.phases.length) || (current.mode === "auto" && !current.profiles.length)}
        onPress={() => confirmAction(w, w("保存会使相关试验失效。继续？", "Changes invalidate affected trials. Continue?"), `${c.host} · ${names[current.mode]} · ${names[current.learning]}`, () => save(current))} />
      {!!draft && <Action label={w("放弃改动", "Discard changes")} onPress={() => setDraft(undefined)} />}
    </Card>
    <Text style={s.title}>{w("试验与证据", "Trials and evidence")}</Text>
    {!trials.length && <Text style={s.hint}>{w("暂无试验", "No trials")}</Text>}
    {trials.map(trialRow)}
  </Content>;
}
