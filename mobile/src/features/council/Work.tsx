import type { CouncilEntry, CouncilMutation } from "@future-os/remote-protocol";
import { useState } from "react";
import { Pressable, Text, View, useWindowDimensions } from "react-native";
import { useRemoteControls } from "../../remote/RemoteContext";
import { Estimate } from "./Estimate";
import { Preview, sameEntry, useProof } from "./Preview";
import { ReferencePicker, referenceScope, Suggestion } from "./Routing";
import { type Draft, slot } from "./journal";
import { answerKey, composeKey, currentQuestion, projectFor, questions, useReminderClock, wakeAt, type Question, type ScreenProps, type Target } from "./routes";
import { Action, Card, Content, Field, Pick, confirmAction, labels, time, useStyles, useWords } from "./ui";

export function Focus({ c, batch, back }: ScreenProps & { batch: Question[] }) {
  const w = useWords(); const s = useStyles(); const { width, fontScale } = useWindowDimensions();
  const [index, setIndex] = useState(0);
  const [sent, setSent] = useState(0);
  const [pending, setPending] = useState(0);
  const [snoozed, setSnoozed] = useState(0);
  const live = questions(c.data);
  const now = useReminderClock(live, c.synced);
  const [expanded, setExpanded] = useState(false);
  const item = batch[index];
  if (!item?.session.question) return <Content><Card>
    <Text style={s.hero}>{w("本批到这里", "End of this batch")}</Text>
    <Text style={s.text}>{w(`已送达 ${sent} · 待核对 ${pending} · 已稍后 ${snoozed} · 跳过 ${index - sent - pending - snoozed}`, `Received ${sent} · Unconfirmed ${pending} · Snoozed ${snoozed} · Skipped ${index - sent - pending - snoozed}`)}</Text>
    {!!snoozed && <Text style={s.hint}>{w("稍后不代表答复，可在全部奏折中恢复。", "Snoozed questions are unanswered. Find them in All items.")}</Text>}
    <Action primary label={w("返回", "Back")} onPress={back} />
  </Card></Content>;
  const key = answerKey(item);
  const { session, projectId } = item;
  const q = item.session.question;
  const project = c.data.projects.find(p => p.id === projectId);
  const selected = c.journal.drafts[key]?.selected ?? [];
  const text = c.journal.drafts[key]?.text ?? "";
  const stale = !currentQuestion(c.data, item);
  const current = live.find(x => answerKey(x) === key) ?? item;
  const wake = wakeAt(current);
  const sleeping = wake > now;
  const dueMs = current.reminder?.dueMs;
  const tooLate = !sleeping && dueMs !== undefined && dueMs <= now + 3_600_000;
  const reminderKey = slot("snooze", session.id, q.id);
  const waiting = c.journal.pending.some(p => p.slot === key || p.slot === reminderKey);
  const noSnooze = stale || waiting || tooLate || !c.data.agentAvailable || c.blocked(reminderKey);
  const checked = q.options.filter(o => selected.includes(o.id));
  const disabled = stale || waiting || !c.data.agentAvailable || project?.paused || c.blocked(key) || !checked.length || checked.length !== selected.length;
  const pair = q.options.length === 2 && width >= 365 && fontScale <= 1.15 && !expanded;
  const next = () => { setExpanded(false); setIndex(i => i + 1); };
  async function remind() {
    if (noSnooze) return;
    const untilMs = sleeping ? 0 : Date.now() + 3_600_000;
    const receipt = await c.send({ op: "snooze", sessionId: session.id, questionId: q.id, untilMs,
      kind: current.invitation ? "invitation" : "decision", dueMs }, reminderKey);
    if (receipt?.status === "saved" && untilMs) { setSnoozed(n => n + 1); next(); }
  }
  async function answer() {
    if (disabled) return;
    const receipt = await c.send({ op: "answer", sessionId: session.id, questionId: q.id, selectedIds: selected, text }, key);
    if (receipt?.status === "accepted") { setSent(n => n + 1); next(); }
  }
  return <>
    <Content key={key}>
      <Text style={s.hint}>{w(`本批还剩 ${batch.length - index} 件`, `${batch.length - index} left in this batch`)}</Text>
      <Card>
        <Text style={s.hint}>{current.invitation ? w("共创邀请", "Invitation") : w("待决定", "Decision")} · {project?.name ?? session.title}</Text>
        {sleeping && <Text style={s.hint}>{w("稍后至", "Snoozed until")} {time(wake)}</Text>}
        {dueMs !== undefined && <Text style={s.warn}>{w("截止", "Due")} {time(dueMs)}{tooLate && w(" · 一小时后会错过期限", " · An hour would miss the deadline")}</Text>}
        <Text accessibilityRole="header" style={s.hero}>{q.title}</Text>
        {!!q.context && <Text selectable style={s.text}>{q.context}</Text>}
        {!stale && q.brief && <Estimate key={key} question={q} />}
        {stale && <Text style={s.warn}>{w("原题已失效或归属已变更。保留原稿，不沿用选择。", "The question or its project changed. Draft retained; selections won’t carry over.")}</Text>}
        <Text style={s.hint}>{q.mode === "multi" ? w("可多选", "Choose one or more") : w("单选", "Choose one")}</Text>
        <View style={pair ? s.tiles : s.group}>{q.options.map(option => {
          const active = selected.includes(option.id);
          return <Pressable key={option.id} accessibilityRole={q.mode === "multi" ? "checkbox" : "radio"} accessibilityState={{ checked: active }}
            disabled={stale || waiting || c.busy} style={[s.panel, pair && s.tile, active && s.picked]}
            onPress={() => c.edit(key, { selected: active ? selected.filter(id => id !== option.id) : q.mode === "multi" ? [...selected, option.id] : [option.id] })}>
            <Text style={s.title}>{active ? "✓ " : "○ "}{option.label}</Text>
            {!!option.note && <Text style={s.text}>{option.note}</Text>}
          </Pressable>;
        })}</View>
        <Field multiline label={w("补充一句", "Add a note")} value={text} editable={!c.busy} onChangeText={value => c.edit(key, { text: value })} />
        <View style={s.wrap}>
          {q.options.length === 2 && width >= 365 && fontScale <= 1.15 && <Action label={expanded ? w("并排看", "Side by side") : w("展开对比", "Expand")} onPress={() => setExpanded(!expanded)} />}
          <Action label={w("原会话", "Conversation")} disabled={!c.canOpen(session.id)} onPress={() => c.openSession(session.id)} />
          <Action label={sleeping ? w("取消稍后", "Unsnooze") : w("一小时后提醒", "Snooze for 1 hour")} disabled={noSnooze} onPress={() => void remind()} />
          <Action label={w("本批跳过", "Skip this time")} disabled={c.busy} onPress={() => { if (waiting) setPending(n => n + 1); next(); }} />
        </View>
      </Card>
    </Content>
    <View style={[s.foot, s.row]}>
      <View style={s.fill}><Text numberOfLines={2} style={s.title}>{checked.map(o => o.label).join(" · ") || w("尚未选择", "Nothing selected")}</Text>
        <Text style={s.hint} numberOfLines={2}>{c.host} · {project?.name ?? session.title}</Text></View>
      <Action primary testID="answer-council" label={waiting ? w("待核对", "Unconfirmed") : index + 1 < batch.length ? w("提交并看下一件 →", "Submit & next →") : w("提交答复", "Submit answer")} disabled={disabled} onPress={() => void answer()} />
    </View>
  </>;
}

export function Compose({ c, back, push, target: initial }: ScreenProps & { target: Target }) {
  const w = useWords(); const l = labels(w); const s = useStyles();
  const { workspaces } = useRemoteControls();
  const [target, setTarget] = useState(initial);
  const [consent, setConsent] = useState<string>();
  const [occupied, setOccupied] = useState(false);
  const key = composeKey(target);
  const draft: Draft = c.journal.drafts[key] ?? { text: "" };
  const change = (patch: Partial<Draft>) => c.edit(key, patch);
  const { projectId, sessionId, cwd } = target;
  const project = c.data.projects.find(p => p.id === projectId);
  const session = c.data.sessions.find(item => item.id === sessionId);
  const intent = draft.intent ?? "delegate";
  const dispatch = intent === "delegate" || intent === "explore";
  const phase = draft.phase ?? (intent === "explore" ? "plan" : "implement");
  const refs = draft.references ?? [];
  const { references, stale, crosses, needsTarget } = referenceScope(c.data, refs, target);
  const consentKey = slot(key, draft.version, project?.revision, session?.model, draft.model, ...refs.map(r => c.data.entries.find(e => e.id === r.id)?.revision));
  const approved = consent === consentKey;
  const original = c.data.entries.find(x => x.id === target.workId);
  const invalid = (projectId && !project) || (sessionId && (!session || projectFor(c.data, sessionId)?.id !== projectId))
    || (target.workId && (!original || original.buildId !== target.buildId || original.sessionId !== sessionId || original.projectId !== projectId));
  const disabled = c.blocked(key) || !!invalid || !draft.text.trim() || (intent === "duty" && !project) ||
    (dispatch && (!c.data.agentAvailable || project?.paused || !!session?.question || session?.status === "approval" || stale || needsTarget || (crosses && !approved)
      || (!sessionId && !!draft.model && !c.data.models.includes(draft.model))));
  function applySuggestion(next: Target, model?: string) {
    const dest = composeKey(next);
    const patch = model ? { model } : {};
    if (key !== dest && !c.moveDraft(key, dest, patch)) { setOccupied(true); return; }
    if (key === dest && model) change(patch);
    setOccupied(false); setConsent(undefined); setTarget(next);
  }
  function choose(next: Target) {
    const dest = composeKey(next);
    if (dest === key || c.busy) return;
    setConsent(undefined); setOccupied(false);
    if (draft.text && !c.journal.drafts[dest] && (target.projectId || target.sessionId || target.cwd)) {
      const name = c.data.sessions.find(x => x.id === next.sessionId)?.title ?? c.data.projects.find(x => x.id === next.projectId)?.name ?? "";
      confirmAction(w, w("把草稿移到新目标？", "Move this draft to the new target?"), `${c.host} · ${name} ${next.cwd ?? ""}`, () => { c.moveDraft(key, dest); setTarget(next); });
    } else { c.moveDraft(key, dest); setTarget(next); }
  }
  async function submit() {
    if (disabled) return;
    if (intent === "duty") {
      if (!projectId) return;
      c.moveDraft(key, slot("duty", projectId));
      push({ page: "dutyForm", projectId });
      return;
    }
    const mutation: CouncilMutation = intent === "idea" ? { op: "saveEntry", kind: "idea", text: draft.text, projectId } : {
      op: "submit", projectId, sessionId, cwd: sessionId ? undefined : cwd, text: draft.text, accept: draft.accept ?? "", intent,
      phase, model: sessionId ? undefined : draft.model || undefined, references, crossProject: crosses && approved ? true : undefined,
    };
    if (crosses) setConsent(undefined);
    if (await c.send(mutation, key)) back();
  }
  const choices = { idea: w("只记想法", "Idea only"), explore: l.explore, delegate: w("一次委托", "Delegate once"), duty: w("拟定职责", "Draft duty") };
  return <>
    <Content>
      <View style={s.wrap}>{(["idea", "explore", "delegate", "duty"] as const).map(v => <Action key={v} selected={intent === v} label={choices[v]} onPress={() => change({ intent: v })} />)}</View>
      <Field label={choices[intent]} multiline value={draft.text} editable={!c.busy} onChangeText={text => change({ text })} />
      {!!target.workId && <Text style={s.title}>{original?.title} · {target.buildId}</Text>}
      <Pick title={w("所属项目", "Project")} disabled={!!target.workId} value={projectId ?? ""} onSelect={id => choose({ projectId: id || undefined })} options={[
        { label: intent === "delegate" ? w("新工作", "New work") : w("未归属", "Unassigned"), value: "" },
        ...c.data.projects.map(p => ({ value: p.id, label: p.name, description: p.goal })),
      ]} />
      {!!project?.goal && <Text style={s.hint}>{project.goal}</Text>}
      {intent === "duty" && !project && <Text style={s.hint}>{w("请先选择项目。保存职责草案并不会开始照看。", "Select a project. Saving a draft does not activate it.")}</Text>}
      {dispatch && <>
        {!project && !sessionId && <Text style={s.hint}>{w("新会话会按这次工作建立项目。", "A new conversation will create a project for this work.")}</Text>}
        <Pick title={w("接收会话", "Conversation")} disabled={!!target.workId} value={sessionId ?? ""} onSelect={id => choose({ projectId, sessionId: id || undefined })} options={[
          { value: "", label: w("新会话", "New conversation") },
          ...c.data.sessions.filter(x => projectFor(c.data, x.id)?.id === projectId).map(x => ({ label: x.title, description: `${l[x.status]} · ${x.cwd}`, value: x.id })),
        ]} />
        {sessionId ? <Text style={s.hint}>{session?.cwd} · {session?.model}</Text> : <>
          <Pick title={w("执行工作区", "Workspace on host")} value={cwd ?? ""} options={[{ value: "", label: w("独立的临时工作区", "Fresh private workspace") }, ...workspaces.filter(x => !x.archived && !!x.path).map(x => ({ value: x.path, label: x.name, description: x.path }))]} onSelect={path => choose({ projectId, cwd: path || undefined })} />
          {!!cwd && <Text style={s.hint}>{cwd}</Text>}
          <Pick title={w("模型", "Model")} value={draft.model ?? ""} options={[{ label: w("主机策略", "Host policy"), value: "" }, ...c.data.models.map(value => ({ label: value, value }))]} onSelect={model => change({ model })} />
        </>}
        <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(v => <Action key={v} label={l[v]} selected={phase === v} onPress={() => change({ phase: v })} />)}</View>
        <Field label={w("验收标准与边界（默认按原文）", "Acceptance and limits (defaults to your instructions)")} multiline value={draft.accept ?? ""} onChangeText={accept => change({ accept })} />
        <ReferencePicker c={c} refs={refs} change={references => { setConsent(undefined); change({ references }); }} />
        {stale ? <Text style={s.warn}>{w("参考已变更或不可用，请移除后重新选择。", "A reference changed or is unavailable. Remove and reselect it.")}</Text>
          : needsTarget ? <Text style={s.warn}>{w("请先明确选择接收项目，再发送参考。", "Select an explicit destination project before sending references.")}</Text>
          : crosses && project && <Card>
            <Text style={s.warn}>{w("跨项目仅发送参考编号和标题，不传正文。接收方：", "Only reference IDs and titles cross projects, not their contents. Recipient:")}</Text>
            <Text style={s.text}>{c.host} · {project.name} · {session?.title ?? cwd ?? w("新会话", "New conversation")}</Text>
            <Action label={approved ? w("撤销跨项目许可", "Withdraw cross-project consent") : w("同意本次跨项目引用", "Allow cross-project references once")} selected={approved}
              disabled={c.locked || !!invalid} onPress={() => setConsent(approved ? undefined : consentKey)} />
          </Card>}
        {!target.workId && <Suggestion key={slot(key, draft.version)} c={c} target={target} text={draft.text} intent={intent} phase={phase} references={references}
          disabled={!!invalid || stale || !draft.text.trim() || c.blocked(key)} apply={applySuggestion} />}
        {occupied && <Text style={s.warn}>{w("该目标已有草稿或待核对记录，未移动原稿。", "The target already has a draft or pending receipt. Your draft was not moved.")}</Text>}
        {!sessionId && !!draft.model && !c.data.models.includes(draft.model) && <Text style={s.warn}>{w("原模型不再可用，请重新选择。", "The original model is unavailable. Choose another.")}</Text>}
        {(session?.question || session?.status === "approval") && <Text style={s.warn}>{w("请先在原问题或授权页处理。", "Handle the pending question or permission first.")}</Text>}
        {project?.paused && <Text style={s.warn}>{w("项目已暂停", "Project paused")}</Text>}
      </>}
      {!!invalid && <Text style={s.warn}>{w("原目标已变更，不能发送。", "Original target changed. Sending is blocked.")}</Text>}
      <Text style={s.hint}>{w("草稿保存在本机，不自动发送。", "Drafts stay on this device. No automatic sends.")}</Text>
      {intent === "idea" && <Text style={s.hint}>{w("只保存到主机，不启动会话。", "Saves on the host without starting a conversation.")}</Text>}
    </Content>
    <View style={[s.foot, s.row]}><Text style={[s.hint, s.fill]} numberOfLines={3}>{c.host} · {project?.name} {dispatch ? session?.title ?? cwd ?? w("新会话", "New conversation") : choices[intent]}</Text>
      <Action primary disabled={disabled} label={dispatch ? w("发送", "Send") : intent === "idea" ? w("保存想法", "Save idea") : w("继续拟定", "Continue")} onPress={() => void submit()} />
    </View>
  </>;
}

export function EntryDetail({ c, push, entry, back }: ScreenProps & { entry: CouncilEntry }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const [outcome, setOutcome] = useState<"delivered" | "verified" | "rework" | "failed">(entry.status === "delivered" ? "verified" : "delivered");
  const [manual, setManual] = useState(false);
  const { id, projectId } = entry;
  const current = c.data.entries.find(e => e.id === id);
  const changed = !sameEntry(entry, current);
  const proof = useProof(c, entry, changed);
  const revision = entry.revision;
  const feedback = slot("feedback", projectId, id, entry.buildId);
  const outcomeKey = slot("outcome", projectId, id, entry.buildId, entry.status, revision, entry.runId);
  const draft = c.journal.drafts[outcomeKey];
  const evidence = draft?.evidence?.trim() ?? "";
  const fixed = outcome === "verified" || (outcome === "rework" && !!entry.buildId);
  const build = (fixed ? entry.buildId : draft?.build ?? entry.buildId)?.trim() ?? "";
  const bound = entry.artifactId !== undefined || entry.artifactDigest !== undefined;
  const sameBuild = build === entry.buildId;
  const requireBound = bound && (outcome === "verified" || (outcome === "delivered" && sameBuild));
  const canBind = outcome === "delivered" && !requireBound && !!entry.artifacts?.length && !(sameBuild && ["delivered", "verified"].includes(entry.status));
  const selected = proof.selected;
  const mismatch = requireBound && (!selected || selected.id !== entry.artifactId || selected.digest !== entry.artifactDigest);
  const attachment = (requireBound || (canBind && !manual)) && selected ? { artifactId: selected.id, artifactDigest: selected.digest } : undefined;
  const blocked = c.blocked(outcomeKey) || !build || !evidence || mismatch || (canBind && !manual && !selected);
  const text = c.journal.drafts[feedback]?.text ?? "";
  const mark = (flag: "seen" | "pinned" | "folded") => void c.send({ op: "mark", id, revision, [flag]: !current?.[flag] });
  return <Content>
    <Card>
      <Text style={s.hint}>{entry.kind === "result" && entry.status === "saved" ? w("运行摘要 · 非交付", "Run excerpt · not delivered") : `${l[entry.kind]} · ${l[entry.status]}`} · {time(entry.updatedAtMs)}</Text>
      <Text style={s.title}>{entry.title}</Text>
      {entry.text !== entry.title && <Text selectable style={s.text}>{entry.text}</Text>}
      {!!entry.buildId && <Text selectable style={s.title}>{w("构建", "Build")} · {entry.buildId}</Text>}
      {!entry.buildId && ["work", "result"].includes(entry.kind) && <Text style={s.hint}>{w("尚无构建记录", "No build recorded")}</Text>}
      {!!entry.accept && <Text selectable style={s.text}>{w("验收标准", "Acceptance")} · {entry.accept}</Text>}
      {!!entry.evidence && <Text selectable style={s.text}>{entry.evidence}</Text>}
      {!!entry.runId && <Text selectable style={s.hint}>Run · {entry.runId}</Text>}
      {entry.sessionId && <Action label={w("打开原会话与附件", "Open source conversation and files")} disabled={changed || !c.canOpen(entry.sessionId)} onPress={() => c.openSession(entry.sessionId!)} />}
      {!!entry.buildId && !!entry.sessionId && (entry.kind === "work" || entry.kind === "result") && <Action disabled={changed || !c.canOpen(entry.sessionId) || projectFor(c.data, entry.sessionId)?.id !== projectId} label={w("起草试用版请求", "Draft a preview request")} onPress={() => {
        const target = { projectId, sessionId: entry.sessionId, workId: entry.id, buildId: entry.buildId };
        const key = composeKey(target);
        if (!c.journal.drafts[key]) c.edit(key, {
          intent: "explore", phase: "review",
          text: w(`请提供构建 ${entry.buildId} 可在手机查看的预览或录屏，不要发布。`, `Please provide a phone-friendly preview or recording of build ${entry.buildId}. Do not publish.`),
        });
        push({ page: "compose", target });
      }} />}
      {projectId && <Action label={w("查看项目", "View project")} onPress={() => push({ page: "project", projectId })} />}
    </Card>
    {!changed && ["work", "result"].includes(entry.kind) && <Preview c={c} entry={entry} proof={proof} />}
    {changed && <Text style={s.warn}>{w("版本或状态已变更，保留原稿。请返回查看最新记录。", "Version or status changed. Draft retained. Go back for the current record.")}</Text>}
    {entry.buildId && ["work", "result"].includes(entry.kind) && ["delivered", "verified", "rework"].includes(entry.status) && <Card>
      <Field multiline label={`${w("反馈", "Feedback")} · ${entry.buildId}`} value={text} onChangeText={value => c.edit(feedback, { text: value })} />
      <Action primary label={w("记录反馈，不派工", "Record feedback only")} disabled={!text.trim() || changed || c.blocked(feedback)} onPress={() => void c.send({ op: "feedback", sourceId: id, revision, buildId: entry.buildId!, text }, feedback)} />
    </Card>}
    {entry.kind === "work" && !!entry.runId && !changed && <Card>
      <Text style={s.title}>{w("记录交付与验收", "Record delivery and verification")}</Text>
      <View style={s.wrap}>{(["delivered", "verified", "rework", "failed"] as const).map(v => <Action key={v} label={l[v]} selected={outcome === v} disabled={v === "verified" && entry.status !== "delivered"} onPress={() => setOutcome(v)} />)}</View>
      <Field label={w("构建标识", "Build ID")} value={fixed ? build : draft?.build ?? entry.buildId ?? ""} editable={!fixed} onChangeText={value => c.edit(outcomeKey, { build: value })} />
      <Field label={w("实际证据与环境", "Evidence and environment")} multiline value={draft?.evidence ?? ""} onChangeText={value => c.edit(outcomeKey, { evidence: value })} />
      {canBind && <Action label={w("仅凭手动证据交付，不绑定预览", "Manual delivery without a preview")} selected={manual} onPress={() => setManual(!manual)} />}
      {mismatch ? <Text style={s.warn}>{w("请打开并选中原交付的同一份预览，摘要值必须吻合。", "Open and select the bound preview with the exact delivered digest.")}</Text>
        : attachment ? <Text selectable style={s.hint}>{w("绑定本次记录", "Bound to this record")} · {selected?.title} · {attachment.artifactDigest}</Text>
        : canBind && !manual ? <Text style={s.hint}>{w("请先打开预览，或选择手动交付。", "Preview a version first, or choose manual delivery.")}</Text>
        : ["delivered", "verified"].includes(outcome) && <Text style={s.hint}>{w("本记录不绑定预览，仅依据手动证据。", "Manual evidence only. No preview is bound.")}</Text>}
      <Action primary label={w("提交记录", "Record outcome")} disabled={blocked} onPress={() => {
        if (blocked) return;
        confirmAction(w, `${l[outcome]} · ${build}`, [c.host, entry.title, attachment?.artifactDigest].filter(Boolean).join(" · "), () => {
          void c.send({ op: "resolveWork", id, revision, outcome, buildId: build, evidence, ...attachment }, outcomeKey).then(r => { if (r) back(); });
        });
      }} />
    </Card>}
    <View style={s.wrap}>
      <Action label={current?.seen ? w("标为未阅", "Mark unread") : w("标为已阅", "Mark read")} disabled={changed || c.blocked("mark")} onPress={() => mark("seen")} />
      <Action label={current?.pinned ? w("取消置顶", "Unpin") : w("置顶", "Pin")} disabled={changed || c.blocked("mark")} onPress={() => mark("pinned")} />
      <Action label={current?.folded ? w("移出牌堆", "Unfold") : w("收进牌堆", "Fold")} disabled={changed || c.blocked("mark")} onPress={() => mark("folded")} />
      <Action danger label={w("忘记记录", "Forget record")} disabled={changed || c.blocked("forgetEntry")} onPress={() => confirmAction(w, w("忘记记录？不会撤回已发送的内容。", "Forget record? Sent messages won’t be recalled."), `${c.host} · ${entry.title}`, () => {
        void c.send({ op: "forgetEntry", id, projectId: projectId ?? "", revision }).then(r => { if (r) back(); });
      })} />
    </View>
  </Content>;
}
