import { useState } from "react";
import { Text, View } from "react-native";
import { councilNeedsAttention, type CouncilDuty } from "@future-os/remote-protocol";
import { Action, Card, Content, Field, Pick, confirmAction, time, useStyles, useWords, type Words } from "./ui";
import type { ScreenProps } from "./routes";
import { dutySlot, slot } from "./journal";

const hour = 3_600_000;
const day = 24 * hour;
export const needsAttention = councilNeedsAttention;
const names = (w: Words) => ({
  draft: w("草案", "Draft"), active: w("已启用", "Active"), paused: w("已暂停", "Paused"), expired: w("已到期", "Expired"), ended: w("已结束", "Ended"),
  unknown: w("尚无法判断", "Unknown"), suspect: w("待查", "Suspect"), deviated: w("已偏离", "Deviated"), recovering: w("恢复中", "Recovering"), healthy: w("符合要求", "Healthy"),
  baseline: w("等待首份证据", "Awaiting baseline"), fresh: w("有近期证据", "Recent evidence"), missing: w("缺少报告", "Missing report"),
  activate: w("启用照看", "Activate"), pause: w("暂停照看", "Pause"), resume: w("恢复照看", "Resume"), end: w("结束照看", "End duty"),
});
export function DutyRow({ duty, push }: Pick<ScreenProps, "push"> & { duty: CouncilDuty }) {
  const w = useWords(); const s = useStyles(); const l = names(w);
  return <Card onPress={() => push({ page: "duty", dutyId: duty.id })}>
    <Text style={s.title}>{duty.title}</Text>
    <Text style={needsAttention(duty) ? s.warn : s.hint}>{l[duty.state]}{duty.state === "active" && ` · ${l[duty.coverage]} · ${l[duty.health]}`}</Text>
    <Text style={s.hint}>{duty.target} · {duty.lastCheckMs ? time(duty.lastCheckMs) : w("尚无检查记录", "No check recorded")}</Text>
  </Card>;
}
export function Duties({ c, push, dutyId }: ScreenProps & { dutyId?: string }) {
  const w = useWords(); const s = useStyles(); const l = names(w);
  const d = c.data.duties.find(x => x.id === dutyId);
  if (!d) return <Content>
    <Text style={s.hero}>{w("长期照看", "Ongoing duties")}</Text>
    {!c.data.duties.length && <Text style={s.text}>{w("从项目拟定，明确启用后才开始照看。", "Draft a duty from a project. Nothing starts until you activate it.")}</Text>}
    {[...c.data.duties].sort((a, b) => Number(needsAttention(b)) - Number(needsAttention(a))).map(duty => <DutyRow key={duty.id} duty={duty} push={push} />)}
  </Content>;
  const p = c.data.projects.find(x => x.id === d.projectId);
  const controls = ({ draft: ["activate", "end"], paused: ["resume", "end"], active: ["pause", "end"], expired: ["end"], ended: [] } as const)[d.state];
  const incidents = c.data.incidents.filter(x => x.dutyId === d.id);
  return <Content>
    <Text style={s.hint}>{p?.name} · {l[d.state]} · v{d.revision}</Text>
    <Text style={s.hero}>{d.title}</Text>
    <Card>
      <Text style={s.title}>{d.target}</Text><Text style={s.text}>{d.check}</Text>
      <Text style={s.hint}>{w("来源", "Source")} · {c.data.sessions.find(x => x.id === d.sourceId)?.title ?? d.sourceId}</Text>
      <Text style={s.hint}>{w("报告在几小时内有效", "Report valid for (hours)")} · {d.freshnessMs / hour}</Text>
      <Text style={s.hint}>{w("到期", "Expires")} · {time(d.expiresAtMs)}</Text>
      {d.state === "active" && <Text style={needsAttention(d) ? s.warn : s.text}>{l[d.coverage]} · {l[d.health]}</Text>}
      <Text style={s.text}>{d.evidence || w("未收到证据，不代表正常。", "No evidence yet. Health is not established.")}</Text>
      {d.lastCheckMs && <Text style={s.hint}>{time(d.lastCheckMs)}</Text>}
      <Text style={s.hint}>{w("只看这个会话对指定版本的验收记录。不自动修复、付费或发布。暂停不会取消已开始的工作。", "Tracks reviews of this version in this conversation only. No automatic fixes, spending or publishing. Pausing won’t cancel work already started.")}</Text>
      <View style={s.wrap}>{controls.map(action => <Action key={action} label={l[action]} primary={action !== "end"} danger={action === "end"}
        disabled={c.blocked(dutySlot(d.id)) || (!!p?.paused && (action === "activate" || action === "resume"))}
        onPress={() => confirmAction(w, `${l[action]}?`, `${c.host} · ${p?.name} · ${d.title} · ${d.target}`, () => void c.send({ op: "controlDuty", id: d.id, revision: d.revision, action }))} />)}</View>
      {d.state !== "ended" && <Action label={w("修改并重新拟定", "Revise as draft")} onPress={() => push({ page: "dutyForm", projectId: d.projectId, dutyId: d.id })} />}
    </Card>
    {!!incidents.length && <Text style={s.title}>{w("异常记录", "Incidents")}</Text>}
    {incidents.map(x => <Card key={x.id}><Text style={s.hint}>{time(x.openedAtMs)} → {x.closedAtMs ? time(x.closedAtMs) : w("未结束", "Open")}</Text><Text selectable style={s.text}>{x.evidence}</Text></Card>)}
  </Content>;
}
export function DutyForm({ c, back, projectId, dutyId }: ScreenProps & { projectId: string; dutyId?: string }) {
  const w = useWords(); const s = useStyles();
  const [base] = useState(() => c.data.duties.find(x => x.id === dutyId && x.projectId === projectId));
  const p = c.data.projects.find(x => x.id === projectId);
  const key = base ? slot("duty", projectId, base.id, base.revision) : slot("duty", projectId);
  const draft = c.journal.drafts[key];
  const title = draft?.text ?? base?.title ?? "";
  const sourceId = draft?.sourceId ?? base?.sourceId ?? "";
  const target = draft?.target ?? base?.target ?? "";
  const check = draft?.check ?? base?.check ?? "";
  const hours = draft?.hours ?? String(base ? base.freshnessMs / hour : 24);
  const days = draft?.days ?? (base ? "" : "30");
  const valid = !!p && !p.paused && (!dutyId || !!base) && !!title.trim() && !!check.trim() && !!target.trim() && p.sessionIds.includes(sourceId)
    && Number(hours) > 0 && Number.isSafeInteger(Number(hours) * hour) && Number(days) > 0 && Number.isSafeInteger(Number(days) * day);
  return <Content>
    <Text style={s.hero}>{w("拟定长期职责", "Draft an ongoing duty")}</Text>
    <Text style={s.hint}>{c.host} · {p?.name}</Text>
    <Field label={w("守住什么", "What to protect")} value={title} onChangeText={text => c.edit(key, { text })} />
    <Pick title={w("证据来源会话", "Evidence conversation")} value={sourceId} onSelect={value => c.edit(key, { sourceId: value, text: title })}
      options={(p?.sessionIds ?? []).map(value => ({ value, label: c.data.sessions.find(x => x.id === value)?.title ?? value }))} />
    {!p?.sessionIds.length && <Text style={s.warn}>{w("请先把来源会话归入此项目。", "Assign a source conversation to this project first.")}</Text>}
    <Field label={w("要照看的版本编号", "Version to watch (exact build ID)")} value={target} onChangeText={value => c.edit(key, { target: value, text: title })} />
    <Field multiline label={w("检查标准", "Check criteria")} value={check} onChangeText={value => c.edit(key, { check: value, text: title })} />
    <Field label={w("报告在几小时内有效", "Report valid for (hours)")} keyboardType="decimal-pad" value={hours} onChangeText={value => c.edit(key, { hours: value, text: title })} />
    <Field label={w("从保存起几天到期", "Days until expiry from save")} keyboardType="number-pad" value={days} onChangeText={value => c.edit(key, { days: value, text: title })} />
    <Text style={s.hint}>{w("只看所选会话对这个版本的验收记录，不会自动检查、修改或发布。保存后需要另行启用，修改后也一样。", "This tracks reviews of this version in the selected conversation. It won’t run checks, edit or publish. Activate after saving or revising.")}</Text>
    <Action primary disabled={!valid || c.blocked(key)} label={w("保存草案", "Save draft")} onPress={() => {
      void c.send({ op: "saveDuty", duty: { id: base?.id, revision: base?.revision, title, projectId, sourceId, target, check, freshnessMs: Number(hours) * hour, expiresAtMs: Date.now() + Number(days) * day } }, key).then(r => { if (r) back(); });
    }} />
  </Content>;
}
