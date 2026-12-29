import { useState } from "react";
import { Text, View } from "react-native";
import { councilNeedsAttention, type CouncilDuty, type CouncilSnapshot } from "@future-os/remote-protocol";
import { Action, Card, Content, Field, Pick, confirmAction, time, useStyles, useWords, type Words } from "./ui";
import type { ScreenProps } from "./routes";
import { StatusCard } from "./StatusCard";
import { dutySlot, slot, type Draft } from "./journal";

const hour = 3_600_000;
const day = 24 * hour;
const runCheck = { check: "council:run-health:v1", target: "run-health" };
const watchesRuns = (duty: Pick<CouncilDuty, "check" | "target">) => duty.check === runCheck.check && duty.target === runCheck.target;
type DutyDraft = Draft & { custom?: Pick<Draft, "target" | "check"> };
function boundSource(data: CouncilSnapshot, projectId: string, sourceId: string) {
  const owners = data.projects.filter(p => p.sessionIds.includes(sourceId));
  return owners.length === 1 && owners[0]!.id === projectId && data.sessions.filter(s => s.id === sourceId).length === 1;
}
export const needsAttention = councilNeedsAttention;
const names = (w: Words) => ({
  watch: w("留意运行报错", "Watch for run errors"),
  scope: w("启用后，只看军机处新派给所选会话的最近一次工作有没有运行报错。不判断成果是否正确，不自动修复、付费或部署。", "After activation, Council watches for run errors in the latest job it sends to the selected conversation. It doesn’t verify the result, start repairs, spend credits or deploy anything."),
  unsupported: w("请更新工作电脑上的 FutureOS，再启用运行报错检查。", "Update the work computer to watch for run errors."),
  unavailable: w("请刷新并核对来源会话是否仍属于这个项目。", "Refresh and check that the source conversation still belongs to this project."),
  clear: w("未报告运行错误", "No run error reported"),
  draft: w("草案", "Draft"), active: w("已启用", "Active"), paused: w("已暂停", "Paused"), expired: w("已到期", "Expired"), ended: w("已结束", "Ended"),
  unknown: w("尚无法判断", "Unknown"), suspect: w("待查", "Suspect"), deviated: w("已偏离", "Deviated"), recovering: w("恢复中", "Recovering"), healthy: w("符合要求", "Healthy"),
  baseline: w("等待首份证据", "Awaiting baseline"), fresh: w("有近期证据", "Recent evidence"), missing: w("缺少报告", "Missing report"),
  activate: w("启用照看", "Activate"), pause: w("暂停照看", "Pause"), resume: w("恢复照看", "Resume"), end: w("结束照看", "End duty"),
});
export function DutyRow({ duty, push }: Pick<ScreenProps, "push"> & { duty: CouncilDuty }) {
  const w = useWords(); const s = useStyles(); const l = names(w);
  const auto = watchesRuns(duty);
  const health = duty.coverage !== "fresh" ? l.unknown : auto && duty.health === "healthy" ? l.clear : l[duty.health];
  const open = () => push({ page: "duty", dutyId: duty.id });
  const body = <>
    <Text style={s.title}>{duty.title}</Text>
    <Text style={needsAttention(duty) ? s.warn : s.hint}>{l[duty.state]}{duty.state === "active" && ` · ${l[duty.coverage]} · ${health}`}</Text>
    <Text style={s.hint}>{auto ? l.watch : duty.target} · {duty.lastCheckMs !== undefined ? time(duty.lastCheckMs) : w("尚无检查记录", "No check recorded")}</Text>
  </>;
  return needsAttention(duty) ? <StatusCard status="check" onPress={open}>{body}</StatusCard> : <Card onPress={open}>{body}</Card>;
}
export function Duties({ c, push, dutyId }: ScreenProps & { dutyId?: string }) {
  const w = useWords(); const s = useStyles(); const l = names(w);
  const d = c.data.duties.find(x => x.id === dutyId);
  if (!d) return <Content>
    <Text accessibilityRole="header" style={s.title}>{w("长期照看", "Ongoing duties")}</Text>
    {c.data.runHealth === true && c.data.projects.some(p => !p.paused) ? <View style={s.inset}>
      <Pick title={w("选择项目，拟定照看职责", "Draft a duty for a project")} value="" options={c.data.projects.filter(p => !p.paused).map(p => ({ value: p.id, label: p.name }))}
        onSelect={projectId => push({ page: "dutyForm", projectId })} />
      <Text style={s.hint}>{w("可留意运行报错，或自定义版本检查。保存后要另行启用。", "Watch for run errors or check a specific version. Activate separately after saving.")}</Text>
    </View> : !c.data.duties.length && <Text style={s.text}>{w("从项目拟定，明确启用后才开始照看。", "Draft a duty from a project. Nothing starts until you activate it.")}</Text>}
    {[...c.data.duties].sort((a, b) => Number(needsAttention(b)) - Number(needsAttention(a))).map(duty => <DutyRow key={duty.id} duty={duty} push={push} />)}
  </Content>;
  const p = c.data.projects.find(x => x.id === d.projectId);
  const controls = ({ draft: ["activate", "end"], paused: ["resume", "end"], active: ["pause", "end"], expired: ["end"], ended: [] } as const)[d.state];
  const incidents = c.data.incidents.filter(x => x.dutyId === d.id);
  const investigate = incidents.some(x => x.closedAtMs === undefined);
  const auto = watchesRuns(d);
  const unsupported = auto && c.data.runHealth !== true;
  const sourceAvailable = boundSource(c.data, d.projectId, d.sourceId);
  const source = sourceAvailable ? c.data.sessions.find(x => x.id === d.sourceId)!.title : d.sourceId;
  const current = d.state === "active" && d.coverage === "fresh" && c.online && c.fresh && !unsupported && sourceAvailable;
  const health = !current ? l.unknown : auto && d.health === "healthy" ? l.clear : l[d.health];
  return <Content>
    <Text style={s.hint}>{c.host} · {p?.name} · {l[d.state]}</Text>
    <Text accessibilityRole="header" style={s.title}>{d.title}</Text>
    <Card>
      <Text style={s.title}>{auto ? l.watch : d.target}</Text><Text style={s.text}>{auto ? l.scope : d.check}</Text>
      {unsupported && <Text style={s.warn}>{l.unsupported}</Text>}
      <Text style={s.hint}>{w("来源", "Source")} · {source}</Text>
      <Text style={s.hint}>{w("报告在几小时内有效", "Report valid for (hours)")} · {d.freshnessMs / hour} · {w("到期", "Expires")} · {time(d.expiresAtMs)}</Text>
      <View style={s.inset}>
        <Text style={s.title}>{auto ? w("最近一次运行报告", "Latest run report") : w("验收记录", "Review evidence")}</Text>
        {d.state === "active" && <Text style={needsAttention(d) ? s.warn : s.text}>{l[d.coverage]} · {health}</Text>}
        {d.lastCheckMs !== undefined && <Text style={s.hint}>{time(d.lastCheckMs)}</Text>}
        {!!d.evidence && <Text selectable style={s.text}>{d.evidence}</Text>}
        {(!d.evidence || !current) && <Text style={s.hint}>{w("目前没有有效报告，不能据此判断工作已成功。", "No current report. This doesn’t mean the job succeeded.")}</Text>}
        {investigate && <Text style={s.warn}>{w("按异常时间在原会话里找到对应的运行，查看报错和待授权事项，再决定是否重试。", "Compare the incident time with the run in the source conversation. Check the error and any pending permissions before deciding whether to retry.")}</Text>}
        <Action label={investigate ? w("去原会话排查", "Investigate in conversation") : w("打开原会话", "Open conversation")}
          disabled={!sourceAvailable || !c.canOpen(d.sourceId)} onPress={() => { if (sourceAvailable) c.openSession(d.sourceId); }} />
        {!sourceAvailable && <Text style={s.warn}>{l.unavailable}</Text>}
      </View>
      <Text style={s.hint}>{auto ? w("暂停不会取消已开始的工作。", "Pausing won’t cancel work already started.") : w("只看这个会话对指定版本的验收记录。不自动修复、付费或发布。暂停不会取消已开始的工作。", "Tracks reviews of this version in this conversation only. No automatic fixes, spending or publishing. Pausing won’t cancel work already started.")}</Text>
      <View style={s.wrap}>{controls.map(action => {
        const starting = action === "activate" || action === "resume";
        const disabled = c.blocked(dutySlot(d.id)) || (starting && (!!p?.paused || unsupported || !sourceAvailable));
        return <Action key={action} label={l[action]} primary={action !== "end"} danger={action === "end"} disabled={disabled} onPress={() => {
          if (disabled) return;
          confirmAction(w, `${l[action]}?`, `${c.host} · ${p?.name} · ${d.title} · ${source} · ${auto ? l.watch : d.target}`,
            () => void c.send({ op: "controlDuty", id: d.id, revision: d.revision, action }));
        }} />;
      })}</View>
      {d.state !== "ended" && <Action label={w("修改并重新拟定", "Revise as draft")} onPress={() => push({ page: "dutyForm", projectId: d.projectId, dutyId: d.id })} />}
    </Card>
    {!!incidents.length && <Text style={s.title}>{w("异常记录", "Incidents")}</Text>}
    {incidents.map(x => <Card key={x.id}><Text style={s.hint}>{time(x.openedAtMs)} → {x.closedAtMs !== undefined ? time(x.closedAtMs) : w("未结束", "Open")}</Text><Text selectable style={s.text}>{x.evidence}</Text></Card>)}
  </Content>;
}
export function DutyForm({ c, back, projectId, dutyId }: ScreenProps & { projectId: string; dutyId?: string }) {
  const w = useWords(); const s = useStyles(); const l = names(w);
  const [base] = useState(() => c.data.duties.find(x => x.id === dutyId && x.projectId === projectId));
  const p = c.data.projects.find(x => x.id === projectId);
  const key = base ? slot("duty", projectId, base.id, base.revision) : slot("duty", projectId);
  const draft: DutyDraft | undefined = c.journal.drafts[key];
  const title = draft?.text ?? base?.title ?? "";
  const sourceId = draft?.sourceId ?? base?.sourceId ?? "";
  const target = draft?.target ?? base?.target ?? "";
  const check = draft?.check ?? base?.check ?? "";
  const hours = draft?.hours ?? String(base ? base.freshnessMs / hour : 24);
  const days = draft?.days ?? (base ? "" : "30");
  const auto = watchesRuns({ check, target });
  const supported = c.data.runHealth === true;
  const sourceAvailable = boundSource(c.data, projectId, sourceId);
  const current = !dutyId || (!!base && c.data.duties.some(d => d.id === base.id && d.projectId === projectId && d.revision === base.revision && d.state !== "ended"));
  const valid = !!p && !p.paused && current && !!title.trim() && !!check.trim() && !!target.trim() && p.sessionIds.includes(sourceId)
    && (auto ? supported && sourceAvailable : check !== runCheck.check)
    && Number(hours) > 0 && Number.isSafeInteger(Number(hours) * hour) && Number(days) > 0 && Number.isSafeInteger(Number(days) * day);
  return <Content>
    <Text accessibilityRole="header" style={s.title}>{w("拟定长期职责", "Draft an ongoing duty")}</Text>
    <Text style={s.hint}>{c.host} · {p?.name}</Text>
    {(supported || auto) && <View style={s.wrap}>
      <Action label={l.watch} selected={auto} disabled={!supported} onPress={() => {
        if (auto || !supported) return;
        // Keep only the user's custom edits; the base already lives on the host.
        const patch: DutyDraft = { ...runCheck, text: title.trim() ? title : l.watch, custom: { target: draft?.target, check: draft?.check } };
        c.edit(key, patch);
      }} />
      <Action label={w("自定义版本检查", "Custom version check")} selected={!auto} onPress={() => {
        if (!auto) return;
        const reset = base && watchesRuns(base) ? "" : undefined;
        const patch: DutyDraft = { text: title, custom: undefined, check: draft?.custom?.check ?? reset, target: draft?.custom?.target ?? reset };
        c.edit(key, patch);
      }} />
    </View>}
    {auto && <View style={s.inset}>
      <Text style={s.text}>{l.scope}</Text>
      {!supported && <Text style={s.warn}>{l.unsupported}</Text>}
    </View>}
    <Field label={w("守住什么", "What to protect")} value={title} onChangeText={text => c.edit(key, { text })} />
    <Pick title={w("证据来源会话", "Evidence conversation")} value={sourceId} onSelect={value => c.edit(key, { sourceId: value, text: title })}
      options={(p?.sessionIds ?? []).map(value => ({ value, label: c.data.sessions.find(x => x.id === value)?.title ?? value }))} />
    {!p?.sessionIds.length && <Text style={s.warn}>{w("请先把来源会话归入此项目。", "Assign a source conversation to this project first.")}</Text>}
    {auto && !!sourceId && !sourceAvailable && <Text style={s.warn}>{l.unavailable}</Text>}
    {!auto && <>
      <Field label={w("要照看的版本编号", "Version to watch (exact build ID)")} value={target} onChangeText={value => c.edit(key, { target: value, text: title })} />
      <Field multiline label={w("检查标准", "Check criteria")} value={check} onChangeText={value => c.edit(key, { check: value, text: title })} />
    </>}
    <Field label={w("报告在几小时内有效", "Report valid for (hours)")} keyboardType="decimal-pad" value={hours} onChangeText={value => c.edit(key, { hours: value, text: title })} />
    <Field label={w("从保存起几天到期", "Days until expiry from save")} keyboardType="number-pad" value={days} onChangeText={value => c.edit(key, { days: value, text: title })} />
    <Text style={s.hint}>{auto ? w("保存或修改草案后需单独启用。没有近期报告时，状态未知。", "Activate separately after saving or revising. Without a recent report, the status is unknown.") : w("只看所选会话对这个版本的验收记录，不会自动检查、修改或发布。保存后需要另行启用，修改后也一样。", "This tracks reviews of this version in the selected conversation. It won’t run checks, edit or publish. Activate after saving or revising.")}</Text>
    <Action primary disabled={!valid || c.blocked(key)} label={w("保存草案", "Save draft")} onPress={() => {
      if (!valid) return;
      void c.send({ op: "saveDuty", duty: { id: base?.id, revision: base?.revision, title, projectId, sourceId, target, check, freshnessMs: Number(hours) * hour, expiresAtMs: Date.now() + Number(days) * day } }, key).then(r => { if (r) back(); });
    }} />
  </Content>;
}
