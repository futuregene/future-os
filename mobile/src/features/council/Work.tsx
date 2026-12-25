import type { CouncilEntry, CouncilMutation } from "@future-os/remote-protocol";
import { useState } from "react";
import { Pressable, Text, View, useWindowDimensions } from "react-native";
import { useRemoteControls } from "../../remote/RemoteContext";
import { type Draft, slot } from "./journal";
import { answerKey, composeKey, currentQuestion, projectFor, type Question, type ScreenProps, type Target } from "./routes";
import { Action, Card, Content, Field, Pick, confirmAction, labels, time, useStyles, useWords } from "./ui";

export function Focus({ c, batch, back }: ScreenProps & { batch: Question[] }) {
  const w = useWords(); const s = useStyles(); const { width, fontScale } = useWindowDimensions();
  const [index, setIndex] = useState(0);
  const [sent, setSent] = useState(0);
  const [pending, setPending] = useState(0);
  const [expanded, setExpanded] = useState(false);
  const item = batch[index];
  if (!item?.session.question) return <Content><Card>
    <Text style={s.hero}>{w("本批到这里", "End of this batch")}</Text>
    <Text style={s.text}>{w(`已送达 ${sent} · 待核对 ${pending} · 稍后 ${index - sent - pending}`, `Received ${sent} · Unconfirmed ${pending} · Later ${index - sent - pending}`)}</Text>
    <Action primary label={w("返回", "Back")} onPress={back} />
  </Card></Content>;
  const key = answerKey(item);
  const { session, projectId } = item;
  const q = item.session.question;
  const project = c.data.projects.find(p => p.id === projectId);
  const selected = c.journal.drafts[key]?.selected ?? [];
  const text = c.journal.drafts[key]?.text ?? "";
  const stale = !currentQuestion(c.data, item);
  const waiting = c.journal.pending.some(p => p.slot === key);
  const checked = q.options.filter(o => selected.includes(o.id));
  const disabled = stale || !c.data.agentAvailable || project?.paused || c.blocked(key) || !checked.length || checked.length !== selected.length;
  const pair = q.options.length === 2 && width >= 365 && fontScale <= 1.15 && !expanded;
  const next = () => { setExpanded(false); setIndex(i => i + 1); };
  async function answer() {
    if (disabled) return;
    const receipt = await c.send({ op: "answer", sessionId: session.id, questionId: q.id, selectedIds: selected, text }, key);
    if (receipt?.status === "accepted") { setSent(n => n + 1); next(); }
  }
  return <>
    <Content key={key}>
      <Text style={s.hint}>{w(`本批还剩 ${batch.length - index} 件`, `${batch.length - index} left in this batch`)}</Text>
      <Card>
        <Text style={s.hint}>{project?.name} · {session.title}</Text>
        <Text accessibilityRole="header" style={s.hero}>{q.title}</Text>
        {!!q.context && <Text selectable style={s.text}>{q.context}</Text>}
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
          <Action label={w("原会话", "Conversation")} disabled={!c.online} onPress={() => c.openSession(session.id)} />
          <Action label={w("稍后再看", "Later")} disabled={c.busy} onPress={() => { if (waiting) setPending(n => n + 1); next(); }} />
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
  const key = composeKey(target);
  const draft: Draft = c.journal.drafts[key] ?? { text: "" };
  const change = (patch: Partial<Draft>) => c.edit(key, patch);
  const { projectId, sessionId, cwd } = target;
  const project = c.data.projects.find(p => p.id === projectId);
  const session = c.data.sessions.find(item => item.id === sessionId);
  const intent = draft.intent ?? "delegate";
  const dispatch = intent === "delegate" || intent === "explore";
  const original = c.data.entries.find(x => x.id === target.workId);
  const invalid = (projectId && !project) || (sessionId && (!session || projectFor(c.data, sessionId)?.id !== projectId))
    || (target.workId && (!original || original.buildId !== target.buildId || original.sessionId !== sessionId || original.projectId !== projectId));
  const disabled = c.blocked(key) || !!invalid || !draft.text.trim() || (intent === "duty" && !project) ||
    (dispatch && (!c.data.agentAvailable || project?.paused || !!session?.question || session?.status === "approval"));
  function choose(next: Target) {
    const dest = composeKey(next);
    if (dest === key) return;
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
      phase: draft.phase ?? (intent === "explore" ? "plan" : "implement"), model: sessionId ? undefined : draft.model || undefined,
    };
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
        <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(phase => <Action key={phase} label={l[phase]} selected={phase === (draft.phase ?? (intent === "explore" ? "plan" : "implement"))} onPress={() => change({ phase })} />)}</View>
        <Field label={w("验收标准与边界（默认按原文）", "Acceptance and limits (defaults to your instructions)")} multiline value={draft.accept ?? ""} onChangeText={accept => change({ accept })} />
        {(session?.question || session?.status === "approval") && <Text style={s.warn}>{w("请先在原问题或授权页处理。", "Handle the pending question or permission first.")}</Text>}
        {project?.paused && <Text style={s.warn}>{w("项目已暂停", "Project paused")}</Text>}
      </>}
      {!!invalid && <Text style={s.warn}>{w("原目标已变更，不能发送。", "Original target changed. Sending is blocked.")}</Text>}
      <Text style={s.hint}>{w("本机草稿，只在明确提交后发往主机。", "Local draft. Nothing goes to the host until you submit.")}</Text>
      {intent === "idea" && <Text style={s.hint}>{w("只保存到主机，不启动会话。", "Saves on the host without starting a conversation.")}</Text>}
    </Content>
    <View style={[s.foot, s.row]}><Text style={[s.hint, s.fill]} numberOfLines={3}>{c.host} · {project?.name} {dispatch ? session?.title ?? cwd ?? w("新会话", "New conversation") : choices[intent]}</Text>
      <Action primary disabled={disabled} label={dispatch ? w("发送", "Send") : intent === "idea" ? w("保存想法", "Save idea") : w("继续拟定", "Continue")} onPress={() => void submit()} />
    </View>
  </>;
}

export function EntryDetail({ c, push, entry, back }: ScreenProps & { entry: CouncilEntry }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const [outcome, setOutcome] = useState<"delivered" | "verified" | "rework" | "failed">("delivered");
  const { id, projectId } = entry;
  const current = c.data.entries.find(e => e.id === id);
  const changed = !current || current.buildId !== entry.buildId || current.status !== entry.status || current.evidence !== entry.evidence;
  const revision = current?.revision ?? entry.revision;
  const feedback = slot("feedback", projectId, id, entry.buildId);
  const outcomeKey = slot("outcome", projectId, id, entry.buildId, entry.status);
  const draft = c.journal.drafts[outcomeKey];
  const evidence = draft?.evidence?.trim() ?? "";
  const fixed = outcome === "verified" || (outcome === "rework" && !!entry.buildId);
  const build = (fixed ? entry.buildId : draft?.build ?? entry.buildId)?.trim() ?? "";
  const text = c.journal.drafts[feedback]?.text ?? "";
  const mark = (flag: "seen" | "pinned" | "folded") => void c.send({ op: "mark", id, revision, [flag]: !current?.[flag] });
  return <Content>
    <Card>
      <Text style={s.hint}>{l[entry.kind]} · {l[entry.status]} · {time(entry.updatedAtMs)}</Text>
      <Text style={s.title}>{entry.title}</Text>
      {entry.text !== entry.title && <Text selectable style={s.text}>{entry.text}</Text>}
      {!!entry.buildId && <Text selectable style={s.title}>{w("构建", "Build")} · {entry.buildId}</Text>}
      {!!entry.accept && <Text selectable style={s.text}>{w("验收标准", "Acceptance")} · {entry.accept}</Text>}
      {!!entry.evidence && <Text selectable style={s.text}>{entry.evidence}</Text>}
      {!!entry.runId && <Text selectable style={s.hint}>Run · {entry.runId}</Text>}
      {entry.sessionId && <Action label={w("打开原会话与附件", "Open source conversation and files")} disabled={!c.online} onPress={() => c.openSession(entry.sessionId!)} />}
      {!!entry.buildId && <Text style={s.hint}>{w("未提供独立预览。请核对原会话中的构建版本，打开会话不代表验收。", "No separate preview. Match the build in the source conversation. Opening it does not verify it.")}</Text>}
      {!!entry.buildId && !!entry.sessionId && (entry.kind === "work" || entry.kind === "result") && <Action disabled={changed} label={w("起草试用版请求", "Draft a preview request")} onPress={() => {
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
      <Action primary label={w("提交记录", "Record outcome")} disabled={c.blocked(outcomeKey) || !build || !evidence} onPress={() => confirmAction(w, `${l[outcome]} · ${build}`, `${c.host} · ${entry.title}`, () => {
        void c.send({ op: "resolveWork", id, revision, outcome, buildId: build, evidence }, outcomeKey).then(r => { if (r) back(); });
      })} />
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
