import { useLayoutEffect, useRef, useState, type PropsWithChildren } from "react";
import { Text, View } from "react-native";
import { councilComparison, councilPhaseModel, councilPolicyValid, councilSetPhaseModel, type CouncilImprovement, type CouncilPolicy, type CouncilTrial } from "@future-os/remote-protocol";
import { useAppDialog } from "../../components/useAppDialog";
import type { Controller } from "./useCouncil";
import { ReviewSettings } from "./Review";
import { Action, Card, Disclosure, Pick, labels, useStyles, useWords } from "./ui";

type PolicyProps = { c: Pick<Controller, "host" | "data" | "send" | "blocked"> };
type Confirm = (title: string, message: string, onPress: () => void) => void;

function Improvement({ c, item, confirm }: PolicyProps & { item: CouncilImprovement; confirm: Confirm }) {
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
    <Text style={s.accent}>{scope} · {active ? w("已采用", "Adopted") : state === "withdrawn" ? item.result ? w("试用已结束", "Trial ended") : w("已撤回", "Withdrawn") : w("建议", "Suggestion")}</Text>
    <Text accessibilityRole="header" style={s.title}>{title}</Text>
    <Text style={s.text}>{change}</Text>
    <Text style={s.hint}>{w(`依据：${sampleCount} 次记录中，${problemCount} 次遇到问题。`, `Based on ${sampleCount} records, ${problemCount} with problems.`)}</Text>
    {councilComparison(item, w("zh", "en") === "zh").map(line => <Text key={line} style={s.hint}>{line}</Text>)}
    {paused && state !== "withdrawn" && <Text style={s.hint}>{w("改进已暂停，请核对项目和改进设置。", "Changes paused. Check the project and improvement settings.")}</Text>}
    {state !== "withdrawn" && <Action primary={!active} label={label} disabled={blocked} onPress={() => {
      if (blocked) return;
      const effect = active ? w("以后的委托不再附上这条要求。正在进行的工作不变。", "Future requests will no longer include this step. Work in progress won’t change.") : change;
      confirm(label, `${c.host} · ${scope}\n${title}\n${effect}`, () => void c.send({ op: "improvement", id, revision, action }, slot));
    }} />}
  </View>;
}

export function Policy({ c, children }: PropsWithChildren<PolicyProps>) {
  const w = useWords(); const s = useStyles();
  // Device settings may already be in a native modal. Present confirmations inside it.
  const { alert, dialog } = useAppDialog();
  const confirm: Confirm = (title, message, onPress) => alert(title, message, [
    { text: w("取消", "Cancel"), style: "cancel" }, { text: w("确认", "Confirm"), onPress },
  ]);
  const { policy, trials, improvements, reviewPolicy, autoIntent } = c.data;
  const review = c.data.automationRevision === undefined && reviewPolicy && <ReviewSettings c={c} policy={reviewPolicy} confirm={confirm} />;
  // Observation is the host default. Historical results alone don't require an editor.
  const custom = policy.mode !== "fixed" || policy.coordinatorModel || policy.profiles.length || policy.frozen || policy.learning !== "observe"
    || trials.some(t => t.status !== "rejected" && t.status !== "revoked") || improvements?.some(i => i.state === "active");
  return <View testID="council-settings" style={s.group}>
    {dialog}
    {autoIntent === true ? <>
      {review}
      {children}
      {!!custom && <Disclosure label={w("管理已有规则", "Manage existing rules")}>
        <ModelPolicy c={c} confirm={confirm} />
      </Disclosure>}
    </> : <ModelPolicy c={c} confirm={confirm} review={review}>{children}</ModelPolicy>}
  </View>;
}

function ModelPolicy({ c, children, confirm: ask, review }: PropsWithChildren<PolicyProps & { confirm: Confirm; review?: React.ReactNode }>) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const { policy, trials, models, improvements } = c.data;
  const [draft, setDraft] = useState<CouncilPolicy>();
  const ticket = useRef(0);
  const blocked = c.blocked("savePolicy");
  useLayoutEffect(() => () => { ticket.current++; }, [c.data, c.host, draft, blocked]);
  const confirm: Confirm = (title, message, proceed) => {
    const id = ++ticket.current;
    ask(title, message, () => {
      if (ticket.current !== id) return;
      ticket.current++;
      proceed();
    });
  };
  const current = draft ?? policy;
  const conflict = current.revision !== policy.revision;
  const names = {
    fixed: w("固定", "Fixed"), suggest: w("只建议", "Suggest"), auto: w("自动分工", "Automatic"),
    off: w("关闭", "Off"), observe: w("观察", "Observe"), propose: w("提出建议", "Suggest improvements"), managed: w("限范围试用", "Managed"),
    candidate: w("候选", "Candidate"), shadow: w("只做对照", "Compare only"), trial: w("试验中", "Trial"), stable: w("稳定", "Stable"),
    rejected: w("已拒绝", "Rejected"), revoked: w("已撤回", "Revoked"), start: w("开始试验", "Start trial"), promote: w("转为稳定", "Promote"), reject: w("拒绝", "Reject"), revoke: w("撤回", "Revoke"),
  };
  const phases = ["plan", "implement", "review"] as const;
  const valid = councilPolicyValid(current, models);
  const options = [...new Set(models)].map(value => ({
    label: current.profiles.some(p => p.model === value && p.localOnly) ? `${value} · ${w("仅本机", "Local only")}` : value,
    value,
  }));
  const unassigned = phases.filter(phase => !councilPhaseModel(current, phase));
  const explanation = {
    fixed: w("新会话使用默认模型，不会替换已有会话的模型。", "New conversations use the default model. Existing ones keep their model."),
    suggest: w("按阶段建议模型，但新会话仍使用默认模型。已有会话不变。", "Suggest a model by phase, but use the default for new conversations. Existing ones keep their model."),
    auto: c.data.decider?.enabled
      ? w("新会话有多个适用模型时，Decider 可根据草稿片段选择模型，消耗账号额度。已有会话不变。", "If several models fit the phase, Decider can use a draft excerpt to choose one for a new conversation. This uses account credits. Existing conversations keep their model.")
      : w("新会话按阶段从可用候选中选择，不使用总管模型。已有会话不变。", "New conversations use eligible phase models, not the coordinator. Existing ones keep their model."),
  };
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
      <Text style={s.hint}>{c.data.projects.find(x => x.id === t.projectId)?.name} · {names[t.status]}</Text>
      <Text style={s.title}>{t.title}</Text><Text selectable style={s.text}>{t.evidence}</Text>
      <View style={s.wrap}>{actions.map(action => <Action key={action} label={names[action]} disabled={c.blocked("trialControl") || (policy.frozen && action !== "revoke" && action !== "reject")}
        onPress={() => confirm(`${names[action]}?`, `${c.host} · ${t.title}`, () => void c.send({ op: "trialControl", id: t.id, revision: t.revision, action }))} />)}</View>
    </Card>;
  }
  return <>
    <Pick title={w("总管模型", "Coordinator model")} value={current.coordinatorModel} options={[{ value: "", label: w("电脑默认", "Computer default") }, ...options]} onSelect={coordinatorModel => setDraft({ ...current, coordinatorModel })} />
    <Text style={s.hint}>{current.mode === "auto" ? w("自动分工已开启，新会话使用各阶段的模型，不用总管。", "Automatic is on. New conversations use phase models instead of the coordinator.") : explanation[current.mode]}</Text>
    {review}
    <Disclosure label={w("高级设置", "Advanced settings")} summary={current.mode === "auto" && c.data.decider?.enabled && <Text style={s.warn}>{explanation.auto}</Text>}>
      {children}
      <View style={s.rule} />
      <Text style={s.title}>{w("按阶段选模型", "Models by phase")}</Text>
      <View style={s.wrap}>{(["fixed", "suggest", "auto"] as const).map(mode => <Action key={mode} label={names[mode]} selected={mode === current.mode} onPress={() => setDraft({ ...current, mode })} />)}</View>
      <Text style={s.hint}>{explanation[current.mode]}</Text>
      <Text style={s.hint}>{w("选择后会开启自动分工，并替换该阶段的所有候选模型。", "A quick pick switches to Automatic and replaces all candidates for that phase.")}</Text>
      {phases.map(phase => <Pick key={phase} title={l[phase]} value={councilPhaseModel(current, phase)}
        options={[{ value: "", label: w("未指定", "Unassigned") }, ...options]}
        onSelect={model => setDraft(councilSetPhaseModel(current, phase, model))} />)}
      {!models.length && <Text style={s.warn}>{w("电脑未列出可选模型，请检查电脑上的模型设置。", "No models listed. Check model settings on the computer.")}</Text>}
      {current.mode === "auto" && !!unassigned.length && <Text style={s.warn}>{w("未指定模型的阶段无法自动派工。", "Unassigned phases cannot start work automatically.")}</Text>}
      {!c.data.autoIntent && !!c.data.modelStats?.length && <Disclosure label={w("模型表现与费用", "Model results and costs")}>
        <Text style={s.hint}>{w("按模型和阶段统计。运行结束不代表已验收，费用只汇总有账单的记录。", "By model and phase. Finished work isn’t necessarily verified. Costs include only known charges.")}</Text>
        {c.data.modelStats.map(({ model, phase, attempts, failed, rework, verified, knownCosts, totalCostMicros }) => <View key={`${phase}:${model}`} style={s.inset}>
          <Text selectable style={s.accent}>{l[phase]} · {model}</Text>
          <Text style={s.text}>{w(`${attempts} 次 · 已验收 ${verified} · 返工 ${rework} · 失败 ${failed}`, `${attempts} attempts · ${verified} verified · ${rework} rework · ${failed} failed`)}</Text>
          <Text style={s.hint}>{knownCosts ? w(`已知费用：${totalCostMicros / 1_000_000} 积分（${knownCosts}/${attempts} 次）`, `Known cost: ${totalCostMicros / 1_000_000} credits (${knownCosts}/${attempts})`) : w("费用未知", "Cost unknown")}</Text>
        </View>)}
      </Disclosure>}
      <Disclosure label={w("高级设置：模型与分工", "Advanced: models and roles")}>
        <Text style={s.hint}>{w("可为同一阶段添加多个模型。阶段限制也适用于默认和手选模型。仅本机运行需要电脑确认模型在本地执行，不增加工具权限。", "Add multiple models per phase. Phase limits also apply to default and manual choices. Local-only models require verified local execution. Tool permissions stay unchanged.")}</Text>
        {current.profiles.map(p => <Card key={p.model}>
          <Text style={s.title}>{p.model}</Text>
          <View style={s.wrap}>{phases.map(phase => <Action key={phase} label={l[phase]} selected={p.phases.includes(phase)}
            onPress={() => update(p.model, { phases: p.phases.includes(phase) ? p.phases.filter(x => x !== phase) : [...p.phases, phase] })} />)}</View>
          <Action selected={p.localOnly} label={w("只在这台电脑上运行", "Run only on this computer")} onPress={() => update(p.model, { localOnly: !p.localOnly })} />
          <Action danger label={w("移除", "Remove")} onPress={() => update(p.model)} />
        </Card>)}
        <Pick title={w("加入模型池", "Add to model pool")} value="" options={options.filter(o => !current.profiles.some(p => p.model === o.value))}
          onSelect={model => setDraft({ ...current, profiles: [...current.profiles, { model, phases: ["plan"], localOnly: false }] })} />
      </Disclosure>
      <View style={s.rule} />
      <Disclosure label={w("允许的改进方式", "How to improve")} summary={<Text style={s.hint}>{policy.frozen ? w("改进已暂停", "Frozen") : names[policy.learning]}</Text>}>
        <Text style={s.hint}>{w("只观察不会改变做法。选择提出建议后，可以逐条决定是否采用。", "Observation alone changes nothing. Turn on suggestions to review each proposed change.")}</Text>
        <View style={s.wrap}>{(["off", "observe", "propose", "managed"] as const).map(learning => <Action key={learning} label={names[learning]} selected={learning === current.learning} onPress={() => setDraft({ ...current, learning })} />)}</View>
        {!!improvements?.length && <>
          <Text style={s.text}>{w("采用后，只调整这个项目同一阶段的新工作。最多试 6 次或 30 天，遇到返工、失败或中断就停。不换助手，不增加权限，可随时撤回。", "Only new work in this project and stage changes. Try it for up to six assignments or 30 days. Rework, failure or interruption stops it. No new permissions or change of assistant. Undo it any time.")}</Text>
          {improvements.map(item => <Improvement key={item.id} c={c} item={item} confirm={confirm} />)}
        </>}
      </Disclosure>
      <Action disabled={!!draft || blocked} label={policy.frozen ? w("恢复改进", "Resume improvements") : w("暂停改进", "Pause improvements")} onPress={() => confirm(
        policy.frozen ? w("恢复改进？", "Resume improvements?") : w("暂停改进并停止正在进行的试用？", "Pause improvements and stop active trials?"), c.host, () => save({ ...policy, frozen: !policy.frozen }))} />
      {!!trials.length && <Disclosure label={w("试验与证据", "Trials and evidence")}>
        {trials.map(trialRow)}
      </Disclosure>}
    </Disclosure>
    {!valid && <Text style={s.warn}>{w("请检查模型是否可用。模型池中的每个模型至少要选一个阶段，自动分工至少需要一个模型。", "Check model availability. Assign each model in the pool to a phase. Automatic needs at least one model.")}</Text>}
    {conflict && <Text style={s.warn}>{w("设置已变更，请核对后再保存。", "Policy changed. Check the new version.")}</Text>}
    {!!draft && <View style={s.group}>
      <Text style={s.hint}>{w("待保存", "Unsaved")} · {names[current.mode]} · {names[current.learning]}</Text>
      <View style={s.wrap}>
        <Action primary label={w("保存设置", "Save settings")} disabled={conflict || blocked || !valid}
          onPress={() => confirm(w("保存会使相关试验失效。继续？", "Changes invalidate affected trials. Continue?"), `${c.host} · ${current.coordinatorModel || w("电脑默认", "Computer default")} · ${names[current.mode]} · ${names[current.learning]}`, () => save(current))} />
        <Action label={w("放弃改动", "Discard changes")} onPress={() => setDraft(undefined)} />
      </View>
    </View>}
  </>;
}
