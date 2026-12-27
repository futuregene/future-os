import { useMemo, useState } from "react";
import { Text, View, useWindowDimensions } from "react-native";
import { Archive, PackageOpen, ScrollText } from "lucide-react-native";
import { councilProjectIdeas, type CouncilEntry } from "@future-os/remote-protocol";
import { Suggestions, type useDiscovery } from "./Discovery";
import { Examples, ProjectIdea, type ExampleState } from "./GettingStarted";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Card, Content, Field, Pick, labels, time, useInk, useStyles, useWords } from "./ui";
import { answerKey, isResult, projectFor, questions, useReminderClock, wakeAt, type ScreenProps, type Tab } from "./routes";
import { DutyRow, needsAttention } from "./Duties";

export function EntryRow({ entry, push }: Pick<ScreenProps, "push"> & { entry: CouncilEntry }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  return <Card onPress={() => push({ page: "entry", entry })}>
    <Text style={s.hint}>{entry.pinned ? `${w("置顶", "Pinned")} · ` : ""}{entry.kind === "result" && entry.status === "saved" ? w("助手回复摘录 · 还不是成品", "Run excerpt · not delivered") : `${l[entry.kind]} · ${l[entry.status]}`} {entry.buildId} {entry.seen && w("· 已阅", "· Read")}</Text>
    <Text numberOfLines={3} style={s.title}>{entry.title}</Text>
    {entry.evidence && <Text numberOfLines={2} style={s.text}>{entry.evidence}</Text>}
    <Text style={s.hint}>{time(entry.updatedAtMs)}  ›</Text>
  </Card>;
}

export function Board({ c, push, tab, scan, openProjects, examplesHidden, hideExamples }: ScreenProps & ExampleState & { scan: ReturnType<typeof useDiscovery>; tab: Tab; openProjects(): void }) {
  const w = useWords(); const s = useStyles(); const ink = useInk(); const l = labels(w);
  const { width, fontScale } = useWindowDimensions();
  const [filter, setFilter] = useState<"all" | "questions" | "invitations" | "later" | "results" | "seen" | "approval">("all");
  const [projectId, setProjectId] = useState("");
  const [query, setQuery] = useState("");
  const [tray, setTray] = useState(false);
  const [limit, setLimit] = useState(30);
  const all = !!c.journal.all;
  const canTile = width >= 360 && fontScale <= 1.1 && s.text.fontSize <= 17;
  const tiles = all && !!c.journal.tiles && canTile;
  const data = c.data;
  const batch = useMemo(() => questions(data), [data]);
  const ideas = useMemo(() => data.discovery ? [] : councilProjectIdeas(data), [data]);
  const now = useReminderClock(batch, c.synced);
  const today = batch.filter(x => wakeAt(x) <= now);
  const later = batch.length - today.length;
  const invitations = batch.filter(x => x.invitation).length;
  const decisions = batch.length - invitations;
  const live = data.sessions.filter(x => ["approval", "failed", "waiting", "running"].includes(x.status));
  const approvals = live.filter(x => x.status === "approval");
  const unassigned = data.sessions.filter(x => !projectFor(data, x.id));
  const results = data.entries.filter(isResult);
  const recent = results.filter(x => !x.folded && (!x.seen || x.pinned));
  const previous = new Set(data.entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
  const review = data.entries.filter(e => e.kind === "result" && e.status === "saved" && !e.seen && !e.folded && !previous.has(e.sourceId));
  const duties = data.duties.filter(d => d.state !== "ended");
  const gaps = duties.filter(needsAttention);
  const folded = data.entries.filter(x => x.folded);
  const needle = query.trim().toLocaleLowerCase();
  const matches = (...parts: (string | undefined)[]) => !needle || parts.some(p => p?.toLocaleLowerCase().includes(needle));
  const projectMatch = (id?: string) => {
    const p = data.projects.find(item => item.id === id);
    return !!p && matches(p.name, p.goal, p.description, p.brief);
  };
  const include = (id?: string) => !projectId || id === projectId;
  const show = (next: typeof filter) => { setQuery(""); setProjectId(""); setFilter(next); c.preference({ all: true }); };
  const sessionRow = (x: typeof data.sessions[number]) => <Card key={x.id} onPress={() => push({ page: "session", sessionId: x.id })}>
    <Text style={x.status === "approval" || x.status === "failed" ? s.warn : s.hint}>{l[x.status]} · {projectFor(data, x.id)?.name ?? x.cwd}</Text>
    <Text style={s.title}>{x.title}</Text>
    <Text numberOfLines={2} style={s.text}>{x.summary || w("暂无新进展", "No new progress")}</Text>
    <Text style={s.hint}>{time(x.updatedAtMs)}</Text>
  </Card>;
  if (tab === "projects") return <Content>
    <View style={s.row}>
      <Text accessibilityRole="header" style={[s.hero, s.fill]}>{w("项目", "Projects")}</Text>
      {data.decider && <Action testID="council-new-project" label={w("新建项目", "New project")} disabled={c.blocked("saveProject")} onPress={() => push({ page: "newProject" })} />}
    </View>
    {data.discovery && <Suggestions c={c} scan={scan} />}
    <Action primary label={w("开始一件新工作", "Start new work")} onPress={() => push({ page: "compose", target: {} })} />
    {!data.projects.length && <Text style={s.hint}>{w("从一次委托开始，无需先建项目。", "Start with an assignment. No project form required.")}</Text>}
    {data.projects.map(p => <Card key={p.id} onPress={() => push({ page: "project", projectId: p.id })}>
      <Text style={s.title}>{p.name}</Text><Text style={s.text}>{p.goal || p.description}</Text>
      <Text style={s.hint}>{p.paused ? w("已暂停", "Paused") : l[p.participation]} · {w("成果", "Results")} {results.filter(x => x.projectId === p.id).length} · {w("照看", "Duties")} {duties.filter(d => d.projectId === p.id).length}</Text>
    </Card>)}
    {!!ideas.length && <View testID="council-project-ideas" style={s.group}>
      <Text style={s.title}>{w("建议创建的项目", "Suggested projects")}</Text>
      <Text style={s.hint}>{w("按标题和文件夹整理。确认后才会创建，不移动原会话。", "Grouped by title and folder. Confirm to create a project. History stays in place.")}</Text>
      {ideas.map(idea => <ProjectIdea key={JSON.stringify([idea.name, idea.sessions.map(x => [x.id, x.submitStamp])])} c={c} {...idea} />)}
    </View>}
    {!!unassigned.length && <Text style={s.title}>{w("未归属的会话", "Unassigned conversations")}</Text>}
    {unassigned.slice(0, limit).map(sessionRow)}
    {unassigned.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
  </Content>;
  if (tab === "activity") {
    const rank = ["approval", "failed", "waiting", "running"];
    const work = data.entries.filter(x => x.kind === "work" && !previous.has(x.id) && !isResult(x) && x.status !== "verified");
    const inWork = new Set(work.map(x => x.runId).filter(Boolean));
    return <Content>
      <View style={s.row}><Text accessibilityRole="header" style={[s.hero, s.fill]}>{w("运行中", "Activity")}</Text><Action label={w("发送记录", "Receipts")} onPress={() => push({ page: "receipts" })} /></View>
      {!data.partial && !live.length && !work.length && <Text style={s.hint}>{w("暂无新进展", "No new progress")}</Text>}
      {live.sort((a, b) => rank.indexOf(a.status) - rank.indexOf(b.status)).filter(x => x.status !== "running" || !x.runId || !inWork.has(x.runId)).map(sessionRow)}
      {work.map(entry => <EntryRow key={entry.id} entry={entry} push={push} />)}
    </Content>;
  }
  const filters = { all: w("全部", "All"), questions: w("待决定", "Decisions"), invitations: w("共创邀请", "Invitations"), later: w("稍后", "Snoozed"), results: w("成果", "Results"), seen: w("已阅", "Read"), approval: w("授权", "Permissions") };
  const shownBatch = all ? batch.filter(x => (filter === "all" || filter === (x.invitation ? "invitations" : "questions") || (filter === "later" && wakeAt(x) > now))
    && include(x.projectId) && (projectMatch(x.projectId) || matches(x.session.title, x.session.question?.title, x.session.question?.context, x.session.question?.background))) : today.slice(0, 3);
  const entries = all ? data.entries.filter(x => !x.folded && include(x.projectId) && (filter === "all" || (filter === "seen" && x.seen) || (filter === "results" && isResult(x))) && (matches(x.title, x.text, x.buildId, x.evidence) || projectMatch(x.projectId))).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)) : recent.slice(0, 3);
  const permissions = all ? approvals.filter(x => ["all", "approval"].includes(filter) && include(projectFor(data, x.id)?.id) && matches(x.title, x.summary)) : approvals;
  function headline() {
    if (!c.fresh || !c.online || c.aging) return w("上次同步时", "At last sync");
    if (!data.agentAvailable) return w("正在等助手重新连接", "Waiting for the assistant");
    if (approvals.length) return w("有操作需要你授权", "Your permission is needed");
    if (today.some(x => x.reminder?.dueMs !== undefined && x.reminder.dueMs <= now + 3_600_000)) return w("请先看看有时限的事", "Check deadlines first");
    if (today.some(x => !x.invitation)) return w("有件事，想听听你的选择。", "A choice for you.");
    if (today.length) return w("一起选一选？", "Want to choose together?");
    if (later) return w("还有问题留到稍后", "Some questions are snoozed");
    if (recent.length) return w("有新成果可以看了。", "New results to review.");
    if (gaps.length) return w("有照看事项需要核对", "Some ongoing checks need a look");
    return data.partial ? w("目前看到的进展", "What we can see so far") : w("暂时没有需要你决定的事", "No decisions right now");
  }
  return <Content>
    {!all && <View style={[s.inset, { gap: 8 }]}>
      <Text style={s.hint}>{new Date(c.synced).toLocaleDateString()}</Text>
      <Text accessibilityRole="header" style={s.hero}>{headline()}</Text>
      <View style={s.wrap}>
        {(!!decisions || (!data.partial && !invitations)) && <Action label={`${decisions} ${w("待定", "to decide")} ›`} onPress={() => show("questions")} />}
        {!!invitations && <Action label={`${invitations} ${w("邀请", invitations === 1 ? "invitation" : "invitations")} ›`} onPress={() => show("invitations")} />}
        {!!later && <Action label={`${w("其中稍后", "Snoozed")} ${later} ›`} onPress={() => show("later")} />}
        {(!data.partial || !!results.length) && <Action label={`${results.length} ${w("成果", results.length === 1 ? "result" : "results")} ›`} onPress={() => show("results")} />}
        <Action danger={!!gaps.length} label={`${duties.length} ${w("照看", duties.length === 1 ? "duty" : "duties")}${gaps.length ? ` · ${w("待核对", "check")} ${gaps.length}` : ""} ›`} onPress={() => push({ page: "duties" })} />
        {!!approvals.length && <Action label={`${approvals.length} ${w("需授权", approvals.length === 1 ? "permission" : "permissions")} ›`} onPress={() => show("approval")} />}
      </View>
    </View>}
    <View style={s.wrap}><ScrollText size={18} color={ink.accent} /><Text style={s.title}>{all ? w("全部奏折", "All items") : w("今日奏折", "Today")}</Text>
      <Action label={all ? w("今日", "Today") : w("全部奏折", "All items")} onPress={() => all ? c.preference({ all: false }) : show("all")} />
      {!!shownBatch.length && <Action label={w("逐件看 →", "Review →")} onPress={() => push({ page: "focus", batch: shownBatch })} />}
    </View>
    {all && <>
      <Field label={w("搜索目标、决定、成果或项目", "Search goals, decisions, results or projects")} value={query} onChangeText={setQuery} />
      <Pick title={w("项目", "Project")} value={projectId} onSelect={setProjectId} options={[{ value: "", label: w("所有项目", "All projects") }, ...data.projects.map(x => ({ value: x.id, label: x.name }))]} />
      <View style={s.wrap}>{(Object.keys(filters) as (keyof typeof filters)[]).map(f => <Action key={f} label={filters[f]} selected={filter === f} onPress={() => setFilter(f)} />)}
        {canTile && <Action label={tiles ? w("单列", "List") : w("双列", "Grid")} onPress={() => c.preference({ tiles: !tiles })} />}
        <Action icon={<Archive size={16} color={ink.accent} />} label={`${w("已收起", "Folded")} ${folded.length}`} onPress={() => setTray(true)} />
      </View>
      {tray && <SelectionSheet visible title={w("已收起", "Folded")} selectedValue={null} closeLabel={w("关闭", "Close")} emptyLabel={w("没有收起的记录", "No folded items")} onClose={() => setTray(false)}
        options={folded.map(x => ({ label: x.title, value: x.id, description: l[x.status] }))} onSelect={id => { const entry = folded.find(x => x.id === id); if (entry) push({ page: "entry", entry }); }} />}
    </>}
    {permissions.map(sessionRow)}
    {!!shownBatch.length && <View style={tiles ? s.tiles : s.group}>{shownBatch.map(item => <View key={answerKey(item)} style={tiles && s.tile}>
      <Card onPress={() => push({ page: "focus", batch: [item] })}>
        <Text style={s.hint}>{item.invitation ? w("一起选", "Invitation") : w("待决定", "Decision")} · {projectFor(data, item.session.id)?.name ?? item.session.title}</Text>
        {wakeAt(item) > now && <Text style={s.hint}>{w("稍后至", "Snoozed until")} {time(wakeAt(item))}</Text>}
        {item.reminder?.dueMs !== undefined && <Text style={s.warn}>{w("截止", "Due")} {time(item.reminder.dueMs)}</Text>}
        <Text style={s.title}>{item.session.question?.title}</Text>
        {!!item.session.question?.context && <Text style={s.text} numberOfLines={3}>{item.session.question.context}</Text>}
        <Text style={s.actionText}>{c.journal.drafts[answerKey(item)] ? w("继续草稿 →", "Continue draft →") : w("打开奏折 →", "Open brief →")}</Text>
      </Card>
    </View>)}</View>}
    {!all && today.length > shownBatch.length && <Action label={w(`另有 ${today.length - shownBatch.length} 件`, `${today.length - shownBatch.length} more items`)} onPress={() => show("all")} />}
    {!all && review.slice(0, 2).map(entry => <EntryRow key={entry.id} entry={entry} push={push} />)}
    {!all && !!entries.length && <View style={s.row}><PackageOpen size={19} color={ink.accent} /><Text style={s.title}>{w("新成果", "New results")}</Text></View>}
    {!!entries.length && <View style={tiles ? s.tiles : s.group}>{entries.slice(0, limit).map(entry => <View key={entry.id} style={tiles && s.tile}><EntryRow entry={entry} push={push} /></View>)}</View>}
    {entries.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
    {!all && gaps.slice(0, 2).map(duty => <DutyRow key={duty.id} duty={duty} push={push} />)}
    {all && !data.partial && !shownBatch.length && !permissions.length && !entries.length && <Text style={s.hint}>{w("没有匹配的记录", "No matching records")}</Text>}
    {!all && !data.projects.length && <Action testID="council-open-projects" label={ideas.length || scan.status?.count ? w("查看建议项目 →", "See suggested projects →") : w("前往项目 →", "Go to projects →")} onPress={openProjects} />}
    {!all && c.online && c.fresh && data.agentAvailable && !batch.length && !approvals.length && !review.length && !recent.length && <Examples examplesHidden={examplesHidden} hideExamples={hideExamples} />}
  </Content>;
}
