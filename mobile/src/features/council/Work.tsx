import { councilLocalIntent, type CouncilEntry, type CouncilMutation } from "@future-os/remote-protocol";
import { useState } from "react";
import { Text, View } from "react-native";
import { useRemoteControls } from "../../remote/RemoteContext";
import { involvementOptions } from "./WorkControl";
import { Preview, sameEntry, useProof } from "./Preview";
import { automaticNotice, ReferencePicker, referenceScope, Suggestion, suggestionNotice, useIntentCheck } from "./Routing";
import { type Draft, slot } from "./journal";
import { composeKey, projectFor, workQuestion, type Route, type ScreenProps, type Target } from "./routes";
import { Action, Card, Content, Disclosure, Field, Pick, confirmAction, labels, time, useStyles, useWords, type Words } from "./ui";

export const workModes = (w: Words) => [
  { value: "delegate", label: w("帮我完成", "Do the work"), description: w("发送后，助手可以在已有权限内修改文件。", "Start work when sent. Files may change within existing permissions.") },
  { value: "explore", label: w("先聊方案", "Discuss first"), description: w("只讨论，不改文件。", "Discuss options without changing files.") },
  { value: "idea", label: w("只记想法", "Save an idea"), description: w("只保存这条想法，不开始工作。", "Save a note without starting work.") },
  { value: "duty", label: w("长期照看", "Keep watch"), description: w("先拟一份计划，确认启用后才开始照看。", "Draft a plan first. Monitoring starts only when you enable it.") },
] satisfies { value: NonNullable<Draft["intent"]>; label: string; description: string }[];

export function Compose({ c, back, push, target: initial, onDelivered }: ScreenProps & Omit<Extract<Route, { page: "compose" }>, "page">) {
  const w = useWords(); const l = labels(w); const s = useStyles();
  const { workspaces } = useRemoteControls();
  const [target, setTarget] = useState(initial);
  const [consent, setConsent] = useState<string>();
  const [occupied, setOccupied] = useState(false);
  const key = composeKey(target);
  const draft: Draft = c.journal.drafts[key] ?? { text: "", autoIntent: true };
  const change = (patch: Partial<Draft>) => c.edit(key, { autoIntent: draft.autoIntent, ...patch });
  const { projectId, sessionId, cwd } = target;
  const project = c.data.projects.find(p => p.id === projectId);
  const session = c.data.sessions.find(item => item.id === sessionId);
  const refs = draft.references ?? [];
  const canAuto = !sessionId && !cwd && !target.workId && !refs.length;
  const auto = canAuto && draft.autoIntent === true && !draft.intent;
  const intent = draft.intent ?? (auto ? councilLocalIntent(draft.text) : "delegate");
  const decider = auto && c.data.autoIntent === true && c.data.decider?.enabled ? c.data.decider : undefined;
  const { check, review, live } = useIntentCheck(c, target);
  const proposal = review?.decision;
  const dispatch = intent === "delegate" || intent === "explore";
  const options = involvementOptions(w);
  const involvement = draft.involvement ?? "delegate";
  const unsupported = !c.data.workControl && involvement !== "delegate";
  const phase = draft.phase ?? (intent === "explore" ? "plan" : "implement");
  const participation = c.data.phasePreferences?.find(p => p.projectId === projectId && p.phase === phase)?.participation ?? project?.participation;
  const restricted = participation === "lead" || participation === "explore";
  const { references, stale, crosses, needsTarget } = referenceScope(c.data, refs, target);
  const consentKey = slot(key, draft.version, project?.revision, session?.model, session?.submitStamp, draft.model, ...refs.map(r => c.data.entries.find(e => e.id === r.id)?.revision));
  const approved = consent === consentKey;
  const original = c.data.entries.find(x => x.id === target.workId);
  const invalid = (projectId && !project) || (sessionId && (!session || projectFor(c.data, sessionId)?.id !== projectId))
    || (target.workId && (!original || original.buildId !== target.buildId || original.sessionId !== sessionId || original.projectId !== projectId));
  const disabled = c.blocked(key) || !!invalid || !draft.text.trim() || (intent === "duty" && !project && !decider) ||
    (dispatch && (unsupported || !c.data.agentAvailable || project?.paused || !!session?.question || session?.status === "approval" || stale || needsTarget || (crosses && !approved)
      || (!sessionId && !!draft.model && !c.data.models.includes(draft.model))));
  function applySuggestion(next: Target, model?: string, chosen = intent) {
    const dest = composeKey(next);
    const patch = { intent: chosen, ...(model && { model }) };
    if (key !== dest && !c.moveDraft(key, dest, patch)) { setOccupied(true); return; }
    if (key === dest) change(patch);
    setOccupied(false); setConsent(undefined); setTarget(next);
  }
  function choose(next: Target, pin = true) {
    const dest = composeKey(next);
    if (c.busy) return;
    const patch = pin ? { intent } : {};
    if (dest === key) { if (pin) change(patch); return; }
    setConsent(undefined); setOccupied(false);
    if (draft.text && !c.journal.drafts[dest] && (target.projectId || target.sessionId || target.cwd)) {
      const name = c.data.sessions.find(x => x.id === next.sessionId)?.title ?? c.data.projects.find(x => x.id === next.projectId)?.name ?? "";
      confirmAction(w, w("把草稿移到新目标？", "Move this draft to the new target?"), `${c.host} · ${name} ${next.cwd ?? ""}`, () => {
        if (c.moveDraft(key, dest, patch)) setTarget(next);
        else setOccupied(true);
      });
    } else { c.moveDraft(key, dest, patch); setTarget(next); }
  }
  async function submit() {
    if (disabled || review || !live()) return;
    if (decider && (!await check(draft.text, phase, intent, decider.revision) || !live())) return;
    if (intent === "duty") {
      // The intent is settled. Choosing a project must not buy a second check.
      if (!projectId) { change({ intent }); return; }
      if (!c.moveDraft(key, slot("duty", projectId))) { setOccupied(true); return; }
      push({ page: "dutyForm", projectId });
      return;
    }
    const mutation: CouncilMutation = intent === "idea" ? { op: "saveEntry", kind: "idea", text: draft.text, projectId } : {
      op: "submit", projectId, sessionId, sessionStamp: session?.submitStamp, cwd: sessionId ? undefined : cwd, text: draft.text, accept: draft.accept ?? "", intent,
      ...(c.data.workControl && { involvement }), phase, model: sessionId ? undefined : draft.model || undefined, references, crossProject: crosses && approved ? true : undefined,
    };
    if (crosses) setConsent(undefined);
    if (await c.send(mutation, key)) {
      onDelivered?.(intent === "idea" ? "idea" : "work");
      back();
    }
  }
  const modes = workModes(w);
  const mode = modes.find(m => m.value === intent)!;
  const suggestedMode = modes.find(m => m.value === proposal?.intent);
  const suggestedProject = c.data.projects.find(p => p.id === proposal?.projectId);
  const offerAuto = canAuto && !review;
  const modeChoice = <Pick title={review ? w("手动选择", "Choose manually") : w("怎么帮你", "How to help")} value={review ? "" : auto ? "auto" : intent}
    options={offerAuto ? [{ value: "auto", label: w("自动判断", "Auto") }, ...modes] : modes} disabled={c.busy} onSelect={value => {
      if (value === "auto" && offerAuto) change({ autoIntent: true, intent: undefined });
      const selected = modes.find(m => m.value === value);
      if (selected) change({ intent: selected.value });
    }} />;
  const examples = {
    delegate: w("例如：帮我写一份周末徒步的行李清单。", "For example: Make a packing list for a weekend hike."),
    explore: w("例如：下雨的话，周末亲子活动怎么安排？", "For example: What could we do with the kids if it rains?"),
    idea: w("例如：下期封面试试手绘地图。", "For example: Try a hand-drawn map on the next cover."),
    duty: w("例如：留意这个项目有没有工作出错。", "For example: Watch for tasks that fail in this project."),
  };
  const details = [session?.title, session?.cwd ?? cwd, session ? session.model : draft.model, draft.phase && l[phase], draft.accept,
    ...refs.map(r => `${c.data.projects.find(p => p.id === r.projectId)?.name ?? r.projectId ?? w("未归属", "Unassigned")} · ${r.title}`)].filter(Boolean).join(" · ");
  const submitLabel = {
    delegate: w("交代工作", "Send"), explore: w("开始讨论", "Discuss"),
    idea: w("保存想法", "Save idea"), duty: w("下一步", "Continue"),
  };
  return <>
    <Content>
      <Field label={w("你想做什么？", "What do you need?")} placeholder={examples[intent]} multiline value={draft.text} editable={!c.busy} onChangeText={text => change({ text })} />
      {review ? <Card>
        {suggestedMode ? <>
          <Text accessibilityLiveRegion="polite" style={s.title}>{[w("建议", "Suggested"), suggestedMode.label, suggestedProject?.name].filter(Boolean).join(" · ")}</Text>
          <Text style={s.hint}>{suggestedMode.description} {w("采用后仍需你确认，尚未发送。", "You’ll review it before sending.")}</Text>
        </> : <Text accessibilityLiveRegion="polite" style={s.warn}>{w("未能确定你的意思，尚未发送。请手动选择。", "Decider couldn’t tell what you meant. Nothing sent. Choose how to proceed.")}</Text>}
        {modeChoice}
      </Card> : dispatch && (restricted || unsupported || involvement !== "delegate") ? <View testID="council-work-contract" style={s.group}>
        <Text style={s.hint}>{l[phase]} · {options.find(option => option.value === involvement)?.description} {involvement !== "lead" && (restricted ? w("按项目设置，这一步只讨论，不用工具。", "Project settings limit this stage to discussion without tools.") : mode.description)}</Text>
        {unsupported && <Text style={s.warn}>{w("电脑不支持草稿里的参与方式，请先更新电脑。", "Update this computer to honor the role in your draft.")}</Text>}
      </View> : <Text style={s.hint}>{auto && intent === "delegate" ? w("自动判断 · 仅在已有权限内修改文件。", "Auto · Files may change within existing permissions.") : mode.description}</Text>}
      {!!target.workId && <Text style={s.title}>{original?.title} · {target.buildId}</Text>}
      {intent === "duty" && !project && !decider && <Text style={s.hint}>{w("请在「更多选项」中选择项目。保存职责草案并不会开始照看。", "Select a project in More options. Saving a draft does not activate it.")}</Text>}
      {occupied && <Text style={s.warn}>{intent === "duty" ? w("该项目已有草稿或待核对记录。可在更多里查看。", "This project already has a draft or an unconfirmed receipt. Find it in More.") : w("该目标已有草稿或待核对记录，未移动原稿。", "The target already has a draft or pending receipt. Your draft was not moved.")}</Text>}
      {dispatch && !decider && c.data.decider?.enabled && <Text style={s.warn}>{suggestionNotice(w)}</Text>}
      <Disclosure label={w("更多选项", "More options")} summary={dispatch && details ? <Text style={s.hint}>{details}</Text> : undefined}>
        {!review && modeChoice}
        <Pick title={w("放在哪个项目", "Project")} disabled={!!target.workId || c.busy} value={projectId ?? ""} onSelect={id => choose({ projectId: id || undefined }, !id)} options={[
          { label: dispatch && !sessionId ? w("自动新建项目", "Create a new project") : w("未归属", "Unassigned"), value: "" },
          ...c.data.projects.map(p => ({ value: p.id, label: p.name, description: p.goal })),
        ]} />
        {!!project?.goal && <Text style={s.hint}>{project.goal}</Text>}
        {dispatch && <>
          <Field label={w("怎样算做好？（可不填）", "What counts as done? (optional)")} editable={!c.busy} multiline value={draft.accept ?? ""} onChangeText={accept => change({ accept })} />
          {(c.data.workControl || unsupported) && <Pick title={w("我怎么参与", "My role")} disabled={c.busy || unsupported} options={[...options]} value={involvement} onSelect={value => {
            const selected = options.find(option => option.value === value);
            if (selected) change({ involvement: selected.value });
          }} />}
          <Pick title={w("接着哪段对话做", "Conversation")} disabled={!!target.workId || c.busy} value={sessionId ?? ""} onSelect={id => choose({ projectId, sessionId: id || undefined })} options={[
            { value: "", label: w("新会话", "New conversation") },
            ...c.data.sessions.filter(x => projectFor(c.data, x.id)?.id === projectId).map(x => ({ label: x.title, description: `${l[x.status]} · ${x.cwd}`, value: x.id })),
          ]} />
          {sessionId ? <Text style={s.hint}>{session?.cwd} · {session?.model}</Text> : <>
            <Pick title={w("在哪个文件夹工作", "Workspace on host")} disabled={c.busy} value={cwd ?? ""} options={[{ value: "", label: w("新建临时文件夹", "Fresh private workspace") }, ...workspaces.filter(x => !x.archived && !!x.path).map(x => ({ value: x.path, label: x.name, description: x.path }))]} onSelect={path => choose({ projectId, cwd: path || undefined })} />
            {!!cwd && <Text style={s.hint}>{cwd}</Text>}
            <Pick title={w("模型", "Model")} disabled={c.busy} value={draft.model ?? ""} options={[{ label: w("按这台电脑的设置", "Computer default"), value: "" }, ...Array.from(new Set(c.data.models), value => ({ label: value, value }))]} onSelect={model => change({ model })} />
          </>}
          <Text style={s.hint}>{w("这次要做哪一步", "Stage of work")}</Text>
          <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(v => <Action key={v} label={l[v]} disabled={c.busy} selected={phase === v} onPress={() => change({ phase: v })} />)}</View>
          <ReferencePicker c={c} refs={refs} change={references => { setConsent(undefined); change({ references, intent }); }} />
          {!target.workId && <Suggestion key={slot(key, draft.version)} c={c} target={target} text={draft.text} intent={intent} phase={phase} references={references}
            disabled={!!invalid || stale || !draft.text.trim() || c.blocked(key)} apply={applySuggestion} />}
        </>}
      </Disclosure>
      {dispatch && <>
        {stale ? <Text style={s.warn}>{w("参考已变更或不可用，请移除后重新选择。", "A reference changed or is unavailable. Remove and reselect it.")}</Text>
          : needsTarget ? <Text style={s.warn}>{w("请先明确选择接收项目，再发送参考。", "Select an explicit destination project before sending references.")}</Text>
          : crosses && project && <Card>
            <Text style={s.warn}>{w("跨项目仅发送参考编号和标题，不传正文。接收方：", "Only reference IDs and titles cross projects, not their contents. Recipient:")}</Text>
            <Text style={s.text}>{c.host} · {project.name} · {session?.title ?? cwd ?? w("新会话", "New conversation")}</Text>
            <Action label={approved ? w("撤销跨项目许可", "Withdraw cross-project consent") : w("同意本次跨项目引用", "Allow cross-project references once")} selected={approved}
              disabled={c.locked || !!invalid} onPress={() => setConsent(approved ? undefined : consentKey)} />
          </Card>}
        {!sessionId && !!draft.model && !c.data.models.includes(draft.model) && <Text style={s.warn}>{w("原模型不再可用，请重新选择。", "The original model is unavailable. Choose another.")}</Text>}
        {(session?.question || session?.status === "approval") && <Text style={s.warn}>{w("请先在原问题或授权页处理。", "Handle the pending question or permission first.")}</Text>}
        {project?.paused && <Text style={s.warn}>{w("项目已暂停", "Project paused")}</Text>}
      </>}
      {!!invalid && <Text style={s.warn}>{w("原目标已变更，不能发送。", "Original target changed. Sending is blocked.")}</Text>}
    </Content>
    <View style={s.foot}>
      {decider && !review && <Text style={s.warn}>{automaticNotice(w)}</Text>}
      <View style={s.row}>
        <Text style={[s.hint, s.fill]} numberOfLines={3}>{[c.host, project?.name, dispatch ? session?.title ?? cwd ?? w("新会话", "New conversation") : mode.label].filter(Boolean).join(" · ")}</Text>
        {proposal ? <Action primary disabled={disabled} label={w("采用建议", "Use suggestion")} onPress={() => {
          if (!disabled && live()) applySuggestion({ projectId: proposal.projectId ?? projectId }, undefined, proposal.intent);
        }} /> : !review && <Action primary disabled={disabled} label={submitLabel[intent]} onPress={() => void submit()} />}
      </View>
    </View>
  </>;
}

export function EntryDetail({ c, push, entry, back }: ScreenProps & { entry: CouncilEntry }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const [outcome, setOutcome] = useState<"delivered" | "verified" | "rework" | "failed">(entry.status === "delivered" ? "verified" : "delivered");
  const [manual, setManual] = useState(false);
  const { id, projectId } = entry;
  const project = projectId ? c.data.projects.find(p => p.id === projectId)?.name ?? w("项目不可用", "Project unavailable") : w("未归属", "Unassigned");
  const current = c.data.entries.find(e => e.id === id);
  const changed = !sameEntry(entry, current);
  const question = !changed && workQuestion(c.data, entry);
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
    {changed && <Text style={s.warn}>{w("版本或状态已变更，保留原稿。请返回查看最新记录。", "Version or status changed. Draft retained. Go back for the current record.")}</Text>}
    <Card>
      <Text style={s.accent}>{project} · {entry.kind === "result" && entry.status === "saved" ? w("助手回复摘录 · 还不是成品", "Run excerpt · not delivered") : `${l[entry.kind]} · ${l[entry.status]}`} · {time(entry.updatedAtMs)}</Text>
      <Text accessibilityRole="header" style={s.title}>{entry.title}</Text>
      {entry.text !== entry.title && <Text selectable style={s.text}>{entry.text}</Text>}
      {!!entry.buildId && <Text selectable style={s.title}>{w("版本", "Version")} · {entry.buildId}</Text>}
      {!entry.buildId && ["work", "result"].includes(entry.kind) && <Text style={s.hint}>{w("还没有交付版本", "No build recorded")}</Text>}
      {!!entry.accept && <Text selectable style={s.text}>{w("怎样才算做好", "What you asked for")} · {entry.accept}</Text>}
      {!!entry.evidence && <Text selectable style={s.text}>{entry.evidence}</Text>}
      <View style={s.wrap}>
        {c.data.workControl && entry.control && entry.kind === "work" && <Action label={w("看进展", "Progress")} disabled={changed} onPress={() => push({ page: "work", entry, view: "progress" })} />}
        {entry.sessionId && <Action label={w("打开原会话与附件", "Open source conversation and files")} disabled={changed || !c.canOpen(entry.sessionId)} onPress={() => c.openSession(entry.sessionId!)} />}
        {projectId && <Action label={w("查看项目", "View project")} onPress={() => push({ page: "project", projectId })} />}
      </View>
    </Card>
    {!changed && ["work", "result"].includes(entry.kind) && <Preview c={c} entry={entry} proof={proof} />}
    {!!entry.buildId && !!entry.sessionId && (entry.kind === "work" || entry.kind === "result") && <Action disabled={changed || !c.canOpen(entry.sessionId) || projectFor(c.data, entry.sessionId)?.id !== projectId} label={w("起草试用版请求", "Draft a preview request")} onPress={() => {
      const target = { projectId, sessionId: entry.sessionId, workId: entry.id, buildId: entry.buildId };
      const key = composeKey(target);
      if (!c.journal.drafts[key]) c.edit(key, {
        intent: "explore", phase: "review",
        text: w(`请提供版本 ${entry.buildId} 可在手机查看的预览或录屏，不要发布。`, `Please provide a phone-friendly preview or recording of build ${entry.buildId}. Do not publish.`),
      });
      push({ page: "compose", target });
    }} />}
    {entry.buildId && ["work", "result"].includes(entry.kind) && ["delivered", "verified", "rework"].includes(entry.status) && <Card>
      <Field multiline label={`${w("反馈", "Feedback")} · ${entry.buildId}`} value={text} onChangeText={value => c.edit(feedback, { text: value })} />
      <Action primary label={w("只记下意见，先不修改", "Record feedback only")} disabled={!text.trim() || changed || c.blocked(feedback)} onPress={() => void c.send({ op: "feedback", sourceId: id, revision, buildId: entry.buildId!, text }, feedback)} />
    </Card>}
    {question && <Card>
      <Text style={s.text}>{w("这项工作正在等你答复。请先回答问题，再记录交付或验收结果。", "This work is waiting for your answer. Reply before recording an outcome.")}</Text>
      <Action primary label={w("打开待答问题", "Open question")} onPress={() => push({ page: "focus", batch: [question] })} />
    </Card>}
    {entry.kind === "work" && !!entry.runId && !changed && !question && <Card>
      <Disclosure label={w("记录交付与验收（可选）", "Record delivery and verification (optional)")}>
        <View style={s.wrap}>{(["delivered", "verified", "rework", "failed"] as const).map(v => <Action key={v} label={l[v]} selected={outcome === v} disabled={v === "verified" && entry.status !== "delivered"} onPress={() => setOutcome(v)} />)}</View>
        <Field label={w("版本编号", "Build ID")} value={fixed ? build : draft?.build ?? entry.buildId ?? ""} editable={!fixed} onChangeText={value => c.edit(outcomeKey, { build: value })} />
        <Field label={w("在哪里试过？结果如何？", "Evidence and environment")} multiline value={draft?.evidence ?? ""} onChangeText={value => c.edit(outcomeKey, { evidence: value })} />
        {canBind && <Action label={w("只提交我的检查记录，不附预览", "Manual delivery without a preview")} selected={manual} onPress={() => setManual(!manual)} />}
        {mismatch ? <Text style={s.warn}>{w("请选中当时交付的那份预览。系统会核对文件是否一致。", "Select the original delivery preview. We’ll check that the files match.")}</Text>
          : attachment ? <Text selectable style={s.hint}>{w("本次记录使用", "Included in this record")} · {selected?.title}</Text>
          : canBind && !manual ? <Text style={s.hint}>{w("请先打开预览，或选择手动交付。", "Preview a version first, or choose manual delivery.")}</Text>
          : ["delivered", "verified"].includes(outcome) && <Text style={s.hint}>{w("本次只记录你填写的检查结果，不附预览。", "Manual evidence only. No preview is bound.")}</Text>}
        <Action primary label={w("提交记录", "Record outcome")} disabled={blocked} onPress={() => {
          if (blocked) return;
          confirmAction(w, `${l[outcome]} · ${build}`, [c.host, entry.title, attachment?.artifactDigest].filter(Boolean).join(" · "), () => {
            void c.send({ op: "resolveWork", id, revision, outcome, buildId: build, evidence, ...attachment }, outcomeKey).then(r => { if (r) back(); });
          });
        }} />
      </Disclosure>
    </Card>}
    <Disclosure label={w("管理记录", "Manage record")}>
      {!!entry.runId && <Text selectable style={s.hint}>{w("运行编号", "Run")} · {entry.runId}</Text>}
      <View style={s.wrap}>
        <Action label={current?.seen ? w("标为未阅", "Mark unread") : w("标为已阅", "Mark read")} disabled={changed || c.blocked("mark")} onPress={() => mark("seen")} />
        <Action label={current?.pinned ? w("取消置顶", "Unpin") : w("置顶", "Pin")} disabled={changed || c.blocked("mark")} onPress={() => mark("pinned")} />
        <Action label={current?.folded ? w("展开记录", "Unfold") : w("收起记录", "Fold")} disabled={changed || c.blocked("mark")} onPress={() => mark("folded")} />
        <Action danger label={w("忘记记录", "Forget record")} disabled={changed || c.blocked("forgetEntry")} onPress={() => confirmAction(w, w("忘记记录？不会撤回已发送的内容。", "Forget record? Sent messages won’t be recalled."), `${c.host} · ${entry.title}`, () => {
          void c.send({ op: "forgetEntry", id, projectId: projectId ?? "", revision }).then(r => { if (r) back(); });
        })} />
      </View>
    </Disclosure>
  </Content>;
}
