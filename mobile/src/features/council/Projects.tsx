import type { CouncilMemory, CouncilPhase, CouncilProject } from "@future-os/remote-protocol";
import { useState } from "react";
import { scanNotice, useCouncilConfirm } from "./Decider";
import { Text, View } from "react-native";
import { Action, Card, Content, Disclosure, Field, Pick, confirmAction, labels, time, useStyles, useWords } from "./ui";
import { isResult, projectFor, questions, type ScreenProps } from "./routes";
import { dutySlot, slot } from "./journal";
import { EntryRow } from "./Board";
import { HistoryPages } from "./HistoryPages";
import { FilingSuggestions, ProjectPortrait, filingNotice } from "./ProjectOverview";
import { ManageWorkstreams, SessionWorkstreams, WorkstreamFilters, workstreamView } from "./Workstreams";

export function SessionDetail({ c, push, sessionId }: ScreenProps & { sessionId: string }) {
  const s = useStyles(); const w = useWords(); const l = labels(w);
  const session = c.data.sessions.find(x => x.id === sessionId);
  const p = projectFor(c.data, sessionId);
  const question = questions(c.data).find(item => item.session.id === sessionId);
  const incomplete = c.data.partial || c.data.moreHistory || c.page > 0 || !c.data.agentAvailable;
  if (!session && (incomplete || !p)) return <Content><Text style={s.hint}>{w("此会话不在当前记录中。请返回后翻页或刷新。", "Conversation not loaded. Go back and change pages or refresh.")}</Text></Content>;
  const title = session?.title ?? (c.data.moreHistory === undefined ? sessionId : w("会话不可用", "Conversation unavailable"));
  return <Content>
    <Text accessibilityRole="header" style={s.title}>{title}</Text>
    {session && <Card>
      <Text style={s.hint}>{l[session.status]} · {time(session.updatedAtMs)}</Text>
      <Text style={s.text}>{session.summary || w("暂无新进展", "No new progress")}</Text>
      <Text selectable style={s.hint}>{c.host} · {p?.name ?? w("未归属", "Unassigned")} · {session.cwd}</Text>
      {question && <Action primary label={w("查看问题", "Review question")} onPress={() => push({ page: "focus", batch: [question] })} />}
      <Action label={session.status === "approval" ? w("前往原会话授权", "Review permission in chat") : w("打开原会话", "Open conversation")} disabled={!c.canOpen(sessionId)} onPress={() => c.openSession(sessionId)} />
      {!question && session.status !== "approval" && <Action label={w("在此继续", "Continue here")} onPress={() => push({ page: "compose", target: { projectId: p?.id, sessionId } })} />}
    </Card>}
    <Pick title={w("所属项目", "Project membership")} value={p?.id ?? ""} disabled={c.blocked("assign")} options={[
      { label: w("未归属", "Unassigned"), value: "" }, ...c.data.projects.map(x => ({ label: x.name, value: x.id, description: x.goal })),
    ]} onSelect={value => {
      const destination = c.data.projects.find(x => x.id === value);
      if (value === (p?.id ?? "") || (value && (!destination || !session))) return;
      confirmAction(w, w("调整会话归属？历史记录不会移动。", "Reassign conversation? History will not move."),
        `${c.host} · ${title}\n${p?.name ?? "—"} → ${destination?.name ?? "—"}${destination ? `\n${filingNotice(w)}` : ""}`,
        () => void c.send({ op: "assign", sessionId, projectId: value || null, previousProjectId: p?.id ?? null }));
    }} />
    {session && p?.workstreamRevision !== undefined && (!!p.workstreams?.length || p.manualWorkstreams?.includes(sessionId)) &&
      <SessionWorkstreams key={p.id} c={c} project={p} revision={p.workstreamRevision} sessionId={sessionId} />}
    {session && <Disclosure label={w("会话详情", "Conversation details")}>
      {!!session.model && <Text selectable style={s.hint}>{w("模型", "Model")} · {session.model}</Text>}
      {!!session.runId && <Text selectable style={s.hint}>{w("运行编号", "Run")} · {session.runId}</Text>}
      <Text selectable style={s.hint}>{w("会话编号", "Conversation ID")} · {sessionId}</Text>
    </Disclosure>}
    {c.data.entries.filter(x => x.sessionId === sessionId).map(entry => <EntryRow key={entry.id} entry={entry} push={push} />)}
  </Content>;
}

export function NewProject({ c, back, created }: Pick<ScreenProps, "c" | "back"> & { created(id?: string): void }) {
  const s = useStyles(); const w = useWords();
  const [name, setName] = useState("");
  const [goal, setGoal] = useState("");
  const [description, setDescription] = useState("");
  const duplicate = c.data.projects.some(p => p.name.trim().toLowerCase() === name.trim().toLowerCase());
  const disabled = !name.trim() || duplicate || !c.data.decider || c.blocked("saveProject");
  async function save() {
    if (disabled) return;
    const receipt = await c.send({ op: "saveProject", name: name.trim(), goal: goal.trim(), description: description.trim(), brief: "", paused: false });
    if (receipt) created(receipt.entryId);
  }
  return <Content>
    <Text accessibilityRole="header" style={s.title}>{w("新建项目", "New project")}</Text>
    <Text style={s.hint}>{w("创建时不会扫描会话。保存后，在项目里点「查找相关会话」即可查看建议。", "Creating a project won’t scan history. After saving, tap Find related conversations in the project to review suggestions.")}</Text>
    <Field label={w("项目名称（必填）", "Project name (required)")} value={name} onChangeText={setName} maxLength={120} editable={!c.busy} />
    {duplicate && <Text style={s.warn}>{w("已有同名项目，请换个名称。", "That project name is already in use.")}</Text>}
    <Disclosure label={w("目标与描述（可选）", "Goal and description (optional)")} summary={!!(goal || description) && <Text style={s.hint}>{[goal, description].filter(Boolean).join(" · ")}</Text>}>
      <Field label={w("一句话目标", "Short goal")} value={goal} onChangeText={setGoal} maxLength={240} editable={!c.busy} />
      <Field label={w("描述", "Description")} value={description} onChangeText={setDescription} maxLength={1000} multiline editable={!c.busy} />
    </Disclosure>
    <Action testID="council-create-project" primary disabled={disabled} label={w("创建项目", "Create project")} onPress={() => void save()} />
    <Action label={w("取消", "Cancel")} disabled={c.busy} onPress={back} />
  </Content>;
}

type Find = (project: CouncilProject) => void;
function FindRelated({ c, project, find }: Pick<ScreenProps, "c"> & { project: CouncilProject; find?: Find }) {
  const s = useStyles(); const w = useWords();
  const label = w("查找相关会话", "Find related conversations");
  const disabled = !find || project.paused || c.locked || !c.data.agentAvailable;
  const ask = useCouncilConfirm(c, disabled);
  function confirm() {
    const message = [project.name, c.data.decider?.enabled ? scanNotice(w) : w("将替换上次建议。", "This replaces previous suggestions.")];
    ask(label, message.join("\n"), () => find!(project));
  }
  return <View style={s.inset}>
    <Action testID="council-find-related" label={label} onPress={confirm} disabled={disabled} />
    {c.data.autoOrganize !== undefined && <Text style={s.hint}>{c.data.autoOrganize
      ? w("自动整理已开启。有记忆的项目需手动确认加入。", "Automatic filing is on. Projects with memory require confirmation.")
      : w("想让新会话自动加入？在「军机处设置」中开启「自动整理会话」。", "For future conversations, turn on Organize conversations automatically in Council settings.")}</Text>}
  </View>;
}

function RemoveProject({ c, project, back, covered, empty }: Pick<ScreenProps, "c" | "back"> & {
  project: CouncilProject; covered: boolean; empty: boolean;
}) {
  const w = useWords();
  const filed = project.detachable === true;
  const disabled = covered || (!filed && !empty) || c.aging || c.blocked("removeProject");
  const ask = useCouncilConfirm(c, disabled, project);
  const label = filed ? w("删除项目", "Delete project") : w("删除空项目", "Remove empty project");
  function confirm() {
    const detail = w("将删除项目分组、工作方向和项目记忆。原会话和文件都会保留。",
      "The project grouping, workstreams and project memory will be deleted. Conversations and files will be kept.");
    ask(w("删除项目及记忆？", "Delete project and memory?"), `${project.name}\n${detail}`, () => {
      if (Date.now() - c.synced >= 60_000) return;
      const { id: projectId, revision } = project;
      void c.send(filed ? { op: "removeFiledProject", projectId, revision }
        : { op: "removeProject", id: projectId, projectId, revision }, "removeProject").then(r => { if (r?.status === "saved") back(); });
    }, label);
  }
  return <Action danger testID="council-remove-project" disabled={disabled} label={label} onPress={confirm} />;
}

export function Project({ c, projectId, push, back, covered, find }: ScreenProps & { projectId: string; covered: boolean; find?: Find }) {
  const s = useStyles(); const w = useWords(); const l = labels(w);
  const p = c.data.projects.find(x => x.id === projectId);
  const [edit, setEdit] = useState<CouncilProject>();
  const [selected, select] = useState<string>();
  if (!p) return <Content><Text style={s.warn}>{w("此项目不再可用", "Project no longer available")}</Text></Content>;
  const entries = c.data.entries.filter(x => x.projectId === projectId);
  const view = workstreamView(p, selected);
  const visibleEntries = entries.filter(x => view.visible(x.sessionId));
  const titles = new Map(c.data.sessions.map(x => [x.id, x.title]));
  const members = [...view.members].filter(view.visible);
  // Membership spans pages. Only a complete catalogue can distinguish a
  // vanished member (which the user may detach) from an unloaded session.
  const incomplete = c.data.partial || c.data.moreHistory || c.page > 0 || !c.data.agentAvailable;
  const conversations = members.filter(id => titles.has(id) || !incomplete);
  // Retired checks survive only as host-side locks, explained and removable here.
  const bindings = c.data.duties.filter(x => x.projectId === projectId && x.state !== "ended");
  const batch = questions(c.data).filter(x => x.projectId === projectId && view.visible(x.session.id));
  const decisions = batch.filter(x => !x.invitation);
  const invitations = batch.filter(x => x.invitation);
  const modes = ["delegate", "decisions", "explore", "lead"] as const;
  const overrides = c.data.phasePreferences?.filter(x => x.projectId === projectId) ?? [];
  const roles = [l[p.participation], ...overrides.map(x => `${l[x.phase]}: ${l[x.participation]}`)];
  function save({ id, revision, name, description, goal, brief, paused }: CouncilProject) {
    void c.send({ op: "saveProject", id, revision, name, description, goal, brief, paused }).then(r => { if (r) setEdit(undefined); });
  }
  const history = <>
    <Text style={s.title}>{w("项目会话", "Project conversations")}</Text>
    {members.length > conversations.length && <Text style={s.hint}>{w(`已载入 ${conversations.length} / ${members.length} 段会话`, `${conversations.length} of ${members.length} conversations loaded`)}</Text>}
    {view.active && !members.length && <Text style={s.hint}>{w("这个方向还没有会话。请在「全部」中打开会话，选择工作方向。", "No conversations in this workstream. Open a conversation under All to add it.")}</Text>}
    {conversations.map((id, index) => {
      const tags = view.streams.filter(x => x.members.has(id)).map(x => x.name);
      const title = titles.get(id) ?? (c.data.moreHistory === undefined ? id : w(`不可用的会话 ${index + 1}`, `Unavailable conversation ${index + 1}`));
      const open = <Action key={id} label={title} onPress={() => push({ page: "session", sessionId: id })} />;
      return tags.length ? <View key={id} style={s.row}>
        {open}<Text numberOfLines={1} style={[s.hint, { maxWidth: "44%" }]}>{tags.join(" · ")}</Text>
      </View> : open;
    })}
  </>;
  return <Content testID="council-project" covered={covered}>
    <Text accessibilityRole="header" style={s.title}>{p.name}</Text>
    {!!(p.goal || p.description) && <Text style={s.text}>{p.goal || p.description}</Text>}
    {p.paused && <Text style={s.warn}>{w("已暂停新委托，之前的工作可能还在进行。", "New work paused. Existing work may continue.")}</Text>}
    {!!view.streams.length && <WorkstreamFilters view={view} select={select} />}
    <View style={s.wrap}>
      <Action primary label={w("新工作", "New work")} onPress={() => push({ page: "compose", target: { projectId } })} />
      {!!decisions.length && <Action label={`${w("待决定", "Decisions")} ${decisions.length}`} onPress={() => push({ page: "focus", batch: decisions })} />}
      {!!invitations.length && <Action label={`${w("共创邀请", "Invitations")} ${invitations.length}`} onPress={() => push({ page: "focus", batch: invitations })} />}
      <Action label={w("项目记忆", "Memory")} onPress={() => push({ page: "memory", projectId })} />
    </View>
    {!view.active && <ProjectPortrait c={c} project={p} push={push} />}
    {!view.active && <FilingSuggestions c={c} project={p} push={push} covered={covered} />}
    <HistoryPages c={c} />
    {visibleEntries.filter(isResult).map(entry => <EntryRow key={entry.id} entry={entry} push={push} />)}
    {visibleEntries.filter(x => !isResult(x)).map(entry => <EntryRow key={entry.id} entry={entry} push={push} />)}
    {history}
    {c.data.decider && <FindRelated c={c} project={p} find={covered ? undefined : find} />}
    <Pick title={w("归入会话", "Assign a conversation")} value="" disabled={c.blocked("assign")} options={c.data.sessions.filter(x => !p.sessionIds.includes(x.id)).map(x => ({ label: x.title, value: x.id, description: projectFor(c.data, x.id)?.name ?? x.cwd }))}
      onSelect={sessionId => {
        const title = titles.get(sessionId);
        if (!title || view.members.has(sessionId)) return;
        confirmAction(w, w("变更归属？", "Change membership?"), `${c.host} · ${title} → ${p.name}\n${filingNotice(w)}`,
          () => void c.send({ op: "assign", sessionId, projectId, previousProjectId: projectFor(c.data, sessionId)?.id ?? null }));
      }} />
    {p.workstreamRevision !== undefined && <ManageWorkstreams c={c} project={p} revision={p.workstreamRevision} />}
    <Disclosure label={w("项目设置", "Project settings")} summary={<Text style={s.hint}>{roles.join(" · ")}</Text>}>
      <Text style={s.title}>{w("我想参与哪里", "How I participate")}</Text>
      <Text style={s.hint}>{w("选好默认方式后，也可以按阶段单独调整。不会改变工具权限。", "Choose a default, then adjust individual stages. Tool permissions stay unchanged.")}</Text>
      <Text style={s.hint}>{w("项目默认", "Project default")}</Text>
      <View style={s.wrap}>{modes.map(participation => <Action key={participation} label={l[participation]} selected={participation === p.participation}
        disabled={c.blocked("participation")} onPress={() => void c.send({ op: "participation", id: p.id, revision: p.revision, participation })} />)}</View>
      {(["plan", "implement", "review"] as const).map(phase => {
        const pref = overrides.find(x => x.phase === phase);
        const key = slot("phaseParticipation", projectId, phase);
        const revision = pref?.revision ?? 0;
        return <Pick key={`${phase}:${revision}`} title={l[phase]} disabled={c.blocked(key)} value={pref?.participation ?? ""}
          options={[...(!pref ? [{ value: "", label: `${w("跟随项目", "Project default")} · ${l[p.participation]}` }] : []), ...modes.map(value => ({ value, label: l[value] }))]}
          onSelect={value => {
            const participation = modes.find(m => m === value);
            if (participation && participation !== pref?.participation) void c.send({ op: "phaseParticipation", projectId, phase, participation, revision }, key);
          }} />;
      })}
      {!!bindings.length && <>
        <Text style={s.title}>{w("旧版会话绑定", "Legacy conversation links")}</Text>
        <Text style={s.hint}>{w("解除后将停止对应的旧版检查，保留历史记录，不影响正在运行的工作。此操作无法撤销。", "Unlinking permanently stops the old check. History and current work are unaffected.")}</Text>
        {bindings.map(item => <Action key={item.id} danger disabled={c.blocked(dutySlot(item.id))} label={`${w("解除旧版绑定", "Unlink legacy check")} · ${item.title}`}
          onPress={() => confirmAction(w, w("解除旧版会话绑定？", "Remove legacy conversation link?"), `${c.host} · ${p.name} · ${titles.get(item.sourceId) ?? item.sourceId} · ${item.title}`,
            () => void c.send({ op: "controlDuty", id: item.id, revision: item.revision, action: "end" }))} />)}
      </>}
      <RemoveProject c={c} project={p} back={back} covered={covered} empty={!p.sessionIds.length && !entries.length && !bindings.length} />
    </Disclosure>
    <Card>
      <Text style={s.title}>{w("简报与范围", "Brief and scope")}</Text>
      {edit ? <>
        <Field label={w("名称", "Name")} value={edit.name} onChangeText={name => setEdit({ ...edit, name })} />
        <Field label={w("描述", "Description")} value={edit.description} onChangeText={description => setEdit({ ...edit, description })} />
        <Field multiline label={w("目标", "Goal")} value={edit.goal} onChangeText={goal => setEdit({ ...edit, goal })} />
        <Field multiline label={w("简报", "Brief")} value={edit.brief} onChangeText={brief => setEdit({ ...edit, brief })} />
        {edit.revision !== p.revision && <Text style={s.warn}>{w("项目有新版本，请先核对。", "Project changed. Review the new revision.")}</Text>}
        <Action primary disabled={edit.revision !== p.revision || !edit.name.trim() || c.blocked("saveProject")} label={w("保存", "Save")} onPress={() => save(edit)} />
        <Action label={w("取消", "Cancel")} onPress={() => setEdit(undefined)} />
      </> : <>
        {!!p.goal && !!p.description && <Text style={s.hint}>{p.description}</Text>}
        {!!p.brief && <Text selectable style={s.text}>{p.brief}</Text>}
        <View style={s.wrap}><Action label={w("编辑", "Edit")} onPress={() => setEdit(p)} />
          <Action disabled={c.blocked("saveProject")} label={p.paused ? w("恢复项目", "Resume") : w("暂停项目", "Pause")} onPress={() => confirmAction(w,
            p.paused ? w("恢复项目？", "Resume project?") : w("暂停新派工？已开始的工作会继续。", "Pause new assignments? Work in progress continues."), `${c.host} · ${p.name}`, () => save({ ...p, paused: !p.paused }))} />
        </View>
      </>}
    </Card>
  </Content>;
}

type MemoryForm = Extract<import("@future-os/remote-protocol").CouncilMutation, { op: "saveMemory" }>["memory"];
export function Memory({ c, projectId, memoryId }: ScreenProps & { projectId: string; memoryId?: string }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const [form, setForm] = useState<MemoryForm>();
  const p = c.data.projects.find(x => x.id === projectId);
  const names = { decision: w("决定", "Decision"), fact: w("事实", "Fact"), preference: w("偏好", "Preference"), experience: w("经验", "Experience"), active: w("有效", "Active"), stale: w("过期", "Stale"), disputed: w("有争议", "Disputed"), superseded: w("已替代", "Superseded"), candidate: w("候选", "Candidate") };
  const items = c.data.memories.filter(x => x.projectId === projectId && x.access === "shareable" && (!memoryId || x.id === memoryId));
  function edit(x: CouncilMemory) {
    const { id, revision, kind, source, text, required, topic, phases, workId, build, validFrom, validUntil } = x;
    setForm({ id, revision, projectId, kind, source, text, required, topic, phases, workId, build, validFrom, validUntil, access: "shareable" });
  }
  function togglePhase(current: MemoryForm, phase: CouncilPhase) {
    const phases = current.phases ?? [];
    const next = phases.includes(phase) ? phases.filter(v => v !== phase) : [...phases, phase];
    setForm({ ...current, phases: next.length ? next : undefined });
  }
  return <Content>
    <Text accessibilityRole="header" style={s.title}>{w("项目记忆", "Project memory")}</Text>
    <Text style={s.hint}>{p?.name} · {w("记下希望助手下次沿用的决定。这里只显示可共享的内容，不要写入密码或密钥。记忆不能授予权限。", "Save decisions for next time. Only shareable records appear here. Leave out passwords and keys. Memory never grants permissions.")}</Text>
    {form ? <Card>
      <View style={s.wrap}>{(["decision", "fact", "preference", "experience"] as const).map(kind => <Action key={kind} selected={kind === form.kind} label={names[kind]} onPress={() => setForm({ ...form, kind })} />)}</View>
      <Field multiline label={w("内容", "Content")} value={form.text} onChangeText={text => setForm({ ...form, text })} />
      <Field label={w("来源依据", "Source")} value={form.source} onChangeText={source => setForm({ ...form, source })} />
      <Disclosure label={w("主题与版本", "Topic and build")} summary={!!(form.topic || form.build) && <Text style={s.hint}>{[form.topic, form.build].filter(Boolean).join(" · ")}</Text>}>
        <Field label={w("主题（可选）", "Topic (optional)")} value={form.topic ?? ""} onChangeText={topic => setForm({ ...form, topic: topic || undefined })} />
        <Field label={w("构建范围（可选）", "Build (optional)")} value={form.build ?? ""} onChangeText={build => setForm({ ...form, build: build || undefined })} />
      </Disclosure>
      <Pick title={w("限定工作", "Work scope")} value={form.workId ?? ""} onSelect={v => setForm({ ...form, workId: v || undefined })} options={[{ label: w("整个项目", "Whole project"), value: "" }, ...c.data.entries.filter(x => x.projectId === projectId && x.kind === "work").map(x => ({ label: x.title, value: x.id }))]} />
      <Text style={s.hint}>{w("适用阶段（不选表示全部）", "Phases (none selected means all)")}</Text>
      <View style={s.wrap}>{(["plan", "implement", "review"] as const).map(v => <Action key={v} label={l[v]} selected={!!form.phases?.includes(v)} onPress={() => togglePhase(form, v)} />)}</View>
      <Action selected={form.required} label={w("派工前必须核对", "Required before dispatch")} onPress={() => setForm({ ...form, required: !form.required })} />
      <Pick title={w("有效期", "Validity")} value={form.validUntil ? String(form.validUntil) : ""} options={[...(form.validUntil ? [{ label: time(form.validUntil), value: String(form.validUntil) }] : []), { value: "", label: w("长期", "No expiry") }, ...[7, 30, 90].map(n => ({ label: `${n} ${w("天", "days")}`, value: String(n) }))]}
        onSelect={value => setForm({ ...form, validUntil: !value ? undefined : Number(value) > 90 ? Number(value) : Date.now() + Number(value) * 86400000 })} />
      <Action primary label={w("保存可共享记忆", "Save shareable memory")} disabled={!form.source.trim() || !form.text.trim() || c.blocked("saveMemory")} onPress={() => {
        void c.send({ op: "saveMemory", memory: form }).then(r => { if (r) setForm(undefined); });
      }} />
      <Action label={w("取消", "Cancel")} onPress={() => setForm(undefined)} />
    </Card> : <Action primary label={w("添加记忆", "Add memory")} onPress={() => setForm({ projectId, text: "", source: "", kind: "decision", access: "shareable", required: false })} />}
    {c.memoryProject !== projectId ? <Text style={s.hint}>{w("正在核对项目记忆…", "Checking project memory…")}</Text> : items.map(x => <Card key={x.id}>
      <Text style={s.hint}>{names[x.kind]} · {names[x.state]} {x.required && w("· 必须核对", "· Required")}</Text>
      <Text selectable style={s.text}>{x.text}</Text><Text selectable style={s.hint}>{w("来源", "Source")} · {x.source}</Text>
      <Text style={s.hint}>{[x.topic, x.build, x.workId && (c.data.entries.find(e => e.projectId === projectId && e.id === x.workId)?.title ?? w("工作未载入", "Work not loaded")), x.phases?.map(v => l[v]).join(" / "), x.validUntil && time(x.validUntil)].filter(Boolean).join(" · ")}</Text>
      <View style={s.wrap}><Action label={w("纠正", "Correct")} onPress={() => edit(x)} disabled={!!form} />
        <Action danger label={w("忘记", "Forget")} disabled={!!form || c.blocked("forgetMemory")} onPress={() => confirmAction(w, w("忘记此记忆？已发送的内容无法收回。", "Forget memory? Already sent content cannot be recalled."), `${c.host} · ${p?.name}`, () => void c.send({ op: "forgetMemory", id: x.id, projectId, revision: x.revision }))} />
      </View>
    </Card>)}
  </Content>;
}
