import { useMemo, useState, type ReactNode } from "react";
import { ScrollView, StyleSheet, Text, View, useWindowDimensions } from "react-native";
import { Archive, PackageOpen, ScrollText } from "lucide-react-native";
import { councilOutcomes, councilProjectIdeas, councilProjectList, type CouncilEntry, type CouncilProject } from "@future-os/remote-protocol";
import { Suggestions, type useDiscovery } from "./Discovery";
import { IdeaList } from "./IdeaList";
import { Examples, type ExampleState } from "./GettingStarted";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Card, Content, Disclosure, Field, Pick, labels, time, useFleetOutline, useInk, useStyles, useWords } from "./ui";
import { answerKey, isResult, projectFor, questions, useReminderClock, wakeAt, type ScreenProps, type Tab } from "./routes";
import { DutyRow, needsAttention } from "./Duties";
import { WorkCard } from "./WorkControl";
import { OutcomeRow } from "./Outcomes";
import { Running } from "./Running";
import { DailyBriefing } from "./DailyBriefing";
import { HistoryPages } from "./HistoryPages";
import { useBriefReader } from "./useBriefReader";
import { briefStatus, entryStatus, StatusCard } from "./StatusCard";

type ProjectOrder = "recent" | "name" | "size";
type ProjectRow = { key: string; project: CouncilProject; host?: string; open(): void };

export function ProjectList({ sorted, create, empty }: {
  sorted(order: ProjectOrder): ProjectRow[]; create?: ReactNode; empty: string;
}) {
  const s = useStyles(); const w = useWords(); const outline = useFleetOutline(); const ink = useInk();
  const [order, sort] = useState<ProjectOrder>("recent");
  const [limit, setLimit] = useState(10);
  const rows = sorted(order);
  const choices = { recent: w("最近活跃", "Recent"), name: w("名称", "Name"), size: w("会话最多", "Most chats") };
  const divider = { backgroundColor: "transparent", borderColor: ink.line, borderRadius: 0, borderWidth: 0,
    borderBottomWidth: StyleSheet.hairlineWidth, paddingHorizontal: 2, paddingVertical: 7 };
  return <View testID="council-project-list">
    <View style={s.row}>
      <Text accessibilityRole="header" style={[s.title, s.fill]}>{w("项目", "Projects")} · {rows.length}</Text>
      {create}
    </View>
    {!rows.length ? <Text style={s.hint}>{empty}</Text> : <>
      <View style={s.wrap}>
        <Text style={s.hint}>{w("排序", "Sort by")}</Text>
        {(Object.keys(choices) as ProjectOrder[]).map(value => <Action key={value} compact testID={`council-sort-${value}`}
          label={choices[value]} selected={order === value} onPress={() => sort(value)} />)}
      </View>
      {rows.slice(0, limit).map(({ key, project, host, open }) => {
        const count = new Set(project.sessionIds).size;
        const size = w(`${count} 段会话`, count === 1 ? "1 chat" : `${count} chats`);
        const status = project.paused ? w("已暂停", "Paused") : undefined;
        return <Card key={key} label={host ? `${host} · ${project.name}` : project.name} value={[status, size].filter(Boolean).join(" · ")}
          surface={host ? { ...divider, ...outline } : divider} onPress={open}>
          <View style={s.row}>
            <View style={s.fill}>
              <Text style={s.text} numberOfLines={2}>{project.name}</Text>
              {!!host && <Text style={s.hint}>{host}</Text>}
            </View>
            {status && <Text style={s.hint}>{status}</Text>}
            <Text style={s.hint}>{size}</Text><Text style={s.hint}>›</Text>
          </View>
        </Card>;
      })}
      {limit < rows.length && <Action label={w("更多项目", "Show more · Projects")} onPress={() => setLimit(limit + 12)} />}
    </>}
  </View>;
}

export function EntryRow({ entry, push }: Pick<ScreenProps, "push"> & { entry: CouncilEntry }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const meta = [entry.pinned && w("置顶", "Pinned"), l[entry.kind], entry.buildId, entry.seen && w("已阅", "Read")].filter(Boolean).join(" · ");
  return <StatusCard status={entryStatus(entry)} source={<Text style={s.hint}>{meta}</Text>} onPress={() => push({ page: "entry", entry })}>
    <Text numberOfLines={3} style={s.title}>{entry.title}</Text>
    {entry.evidence && <Text numberOfLines={2} style={s.text}>{entry.evidence}</Text>}
    <Text style={s.hint}>{time(entry.updatedAtMs)}  ›</Text>
  </StatusCard>;
}

export function Board({ c, push, tab, scan, reader, covered, setTab, examplesHidden, hideExamples }: ScreenProps & ExampleState & {
  scan: ReturnType<typeof useDiscovery>; tab: Tab; reader?: string; covered: boolean; setTab(tab: Tab): void;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk(); const l = labels(w);
  const { width, fontScale } = useWindowDimensions();
  const [filter, setFilter] = useState<"all" | "questions" | "invitations" | "later" | "results" | "seen" | "approval">("all");
  const [projectId, setProjectId] = useState("");
  const [query, setQuery] = useState("");
  const [tray, setTray] = useState(false);
  const [picking, setPicking] = useState(false);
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
  const queued = today.filter(x => data.briefReviews?.some(r => r.status === "queued" && r.projectId === x.projectId && r.sessionId === x.session.id && r.questionId === x.session.question!.id));
  const manual = today.filter(x => !queued.includes(x));
  const invitations = manual.filter(x => x.invitation).length;
  const decisions = manual.length - invitations;
  const live = data.sessions.filter(x => ["approval", "failed", "unknown", "waiting", "running"].includes(x.status));
  const approvals = live.filter(x => x.status === "approval");
  const unassigned = data.sessions.filter(x => !projectFor(data, x.id));
  const partial = !!(data.partial || data.moreHistory || data.historyPage || c.page || !data.agentAvailable || !c.online || !c.fresh || c.aging);
  const { deliveries: results, excerpts, previews } = useMemo(() => councilOutcomes(data.entries.filter(entry => !entry.control?.active)), [data.entries]);
  const exceptions = live.filter(x => x.status === "failed" || x.status === "unknown" || (x.status === "waiting" && !x.question?.id));
  const previous = new Set(data.entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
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
  const ordered = [...manual, ...queued, ...batch.filter(x => wakeAt(x) > now)];
  const shownBatch = all ? ordered.filter(x => (filter === "all" || (!queued.includes(x) && filter === (wakeAt(x) > now ? "later" : x.invitation ? "invitations" : "questions")))
    && include(x.projectId) && (projectMatch(x.projectId) || matches(x.session.title, x.session.question?.title, x.session.question?.context, x.session.question?.background))) : manual.slice(0, 3);
  // Showing queued and deferred work for inspection does not invite a second
  // reply. Only an explicit visit to Snoozed includes deferred questions.
  const reviewBatch = all ? shownBatch.filter(item => filter === "later" || manual.includes(item)) : manual;
  // Re-measure on changes of order, layout and question identity. Never reuse
  // a previous card's coordinates for a replacement at the same list index.
  // Deadlines sort first. Keep those and decisions ahead of deliveries,
  // then show optional invitations without disturbing the All-items grid.
  const leading = all ? shownBatch.length : shownBatch.filter(x => !x.invitation || x.reminder?.dueMs !== undefined).length;
  const layout = JSON.stringify([all, tiles, leading, results.slice(0, 2).map(x => x.id),
    shownBatch.map(x => [answerKey(x), x.session.briefKey, wakeAt(x) > now])]);
  const reading = useBriefReader(data, covered || tray || picking ? undefined : reader, layout);
  const sessionRow = (x: typeof data.sessions[number]) => <StatusCard key={x.id} status={x.status}
    source={<Text style={s.hint}>{projectFor(data, x.id)?.name ?? x.cwd}</Text>} onPress={() => push({ page: "session", sessionId: x.id })}>
    <Text style={s.title}>{x.title}</Text>
    <Text numberOfLines={2} style={s.text}>{x.summary || w("暂无新进展", "No new progress")}</Text>
    <Text style={s.hint}>{time(x.updatedAtMs)}</Text>
  </StatusCard>;
  const outcome = (entry: CouncilEntry) => <OutcomeRow key={entry.id} data={data} host={c.host} entry={entry} onPress={() => push({ page: "entry", entry })} />;
  const rows = Math.max(results.length, previews.length, excerpts.length);
  const canLoad = rows > 0 && data.moreHistory && !c.locked && !c.memoryProject && (data.historyPage ?? 0) === c.page;
  if (tab === "results") return <Content testID="council-results" covered={covered} end={rows > limit
    ? { key: `rows:${limit}`, load: () => setLimit(limit + 30) }
    : canLoad ? { key: `history:${c.page}`, load: () => c.setPage(c.page + 1, true) } : undefined}>
    <Text accessibilityRole="header" style={s.title}>{w("成果", "Results")} · {results.length}</Text>
    {!results.length && <Text style={s.hint}>{w("已载入的记录里还没有交付的成果。", "No deliveries in the loaded records.")}</Text>}
    {results.slice(0, limit).map(outcome)}
    {!!previews.length && <Text accessibilityRole="header" style={s.title}>{w("可查看的预览 · 尚未交付", "Available previews · Not delivered")}</Text>}
    {previews.slice(0, limit).map(outcome)}
    {!!excerpts.length && <Text accessibilityRole="header" style={s.title}>{w("回复摘录 · 未核实", "Reply excerpts · unverified")}</Text>}
    {excerpts.slice(0, limit).map(outcome)}
    {c.loading && c.page > 0 && <Text accessibilityLiveRegion="polite" style={s.hint}>{w("正在加载…", "Loading…")}</Text>}
  </Content>;
  if (tab === "projects") return <Content covered={covered}>
    <ProjectList empty={w("从一次委托开始，无需先建项目。", "Start with an assignment. No project form required.")}
      create={data.decider && <Action testID="council-new-project" label={w("新建项目", "New project")} disabled={c.blocked("saveProject")} onPress={() => push({ page: "newProject" })} />}
      sorted={order => councilProjectList(data, order).map(project => ({ key: project.id, project, open: () => push({ page: "project", projectId: project.id }) }))} />
    {data.discovery && <Suggestions c={c} scan={scan} />}
    {!!ideas.length && <View testID="council-project-ideas" style={s.group}>
      <Text style={s.title}>{w("项目建议", "Project suggestions")} · {ideas.length}</Text>
      <IdeaList c={c} groups={ideas} />
    </View>}
    {!!unassigned.length && <Disclosure label={`${w("未归属的会话", "Unassigned conversations")} · ${unassigned.length}`}>
      {unassigned.slice(0, limit).map(sessionRow)}
      {unassigned.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
    </Disclosure>}
    <Action label={w("开始一件新工作", "Start new work")} onPress={() => push({ page: "compose", target: {} })} />
  </Content>;
  if (tab === "activity") {
    const rank = ["approval", "failed", "unknown", "waiting", "running"];
    const work = data.entries.filter(x => x.kind === "work" && !x.folded && !previous.has(x.id) && !isResult(x) && x.status !== "verified");
    const inWork = new Set(work.map(x => JSON.stringify([x.sessionId, x.runId])));
    const replies = data.reviewPolicy && data.briefReviews?.filter(r => r.status === "sent");
    const details = () => <>
      <Action label={w("发送记录", "Receipts")} onPress={() => push({ page: "receipts" })} />
      {!partial && !live.length && !work.length && <Text style={s.hint}>{w("暂无新进展", "No new progress")}</Text>}
      {work.map(entry => data.workControl && entry.control ? <WorkCard key={entry.id} entry={entry} host={c.host} project={data.projects.find(p => p.id === entry.projectId)?.name}
        open={view => push({ page: "work", entry, view })} /> : <EntryRow key={entry.id} entry={entry} push={push} />)}
      {!!replies?.length && <Action testID="council-replies" label={w(`最近自动答复 · ${replies.length} ›`, `Recent auto-replies · ${replies.length} ›`)} onPress={() => push({ page: "replies" })} />}
      {live.sort((a, b) => rank.indexOf(a.status) - rank.indexOf(b.status)).filter(x => x.status !== "running" || !x.runId || !inWork.has(JSON.stringify([x.id, x.runId]))).map(sessionRow)}
    </>;
    return <Content covered={covered}>
      <Running partial={partial} covered={covered} details={details} refresh={c.online && !c.busy && !c.loading ? c.refresh : undefined}
        sources={c.online && c.fresh && !c.aging && !data.historyPage ? [{ data, name: c.host, reader: data.scopeId, open: sessionId => push({ page: "session", sessionId }) }] : []} />
    </Content>;
  }
  const filters = { all: w("全部", "All"), questions: w("待决定", "Decisions"), invitations: w("共创邀请", "Invitations"), later: w("稍后", "Snoozed"), results: w("成果", "Results"), seen: w("已阅", "Read"), approval: w("授权", "Permissions") };
  const history = all && filter === "all" && data.moreHistory !== undefined ? data.sessions.filter(x => {
    const id = projectFor(data, x.id)?.id;
    return x.status !== "running" && x.status !== "approval" && !(x.status === "waiting" && x.question?.id) && include(id) && (matches(x.title, x.summary) || projectMatch(id));
  }) : [];
  const activeRuns = new Set(live.filter(x => x.status === "running" && x.runId).map(x => JSON.stringify([x.id, x.runId])));
  const entries = all ? data.entries.filter(x => !x.folded && !x.control?.active && !activeRuns.has(JSON.stringify([x.sessionId, x.runId])) && include(x.projectId) && (filter === "all" || (filter === "seen" && x.seen) || (filter === "results" && results.includes(x))) && (matches(x.title, x.text, x.buildId, x.evidence) || projectMatch(x.projectId))).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)) : [];
  const permissions = all ? approvals.filter(x => ["all", "approval"].includes(filter) && include(projectFor(data, x.id)?.id) && matches(x.title, x.summary)) : approvals;
  const markAll = reading.available && <>
    <Action compact label={reading.marked ? w("已全部标为看过", "All briefs marked seen") : w("全部奏折标为看过", "Mark all briefs seen")}
      disabled={!reader || reading.marked || tray || picking} onPress={reading.markAll} />
    {reading.failed && <Text style={s.warn}>{w("未能保存阅读状态，请重试。", "Could not save reading status. Try again.")}</Text>}
  </>;
  const briefCards = shownBatch.map(item => <View key={answerKey(item)} testID="council-brief-card" style={tiles && s.boardTile}
      onLayout={item.session.briefKey && wakeAt(item) <= now ? reading.onCard(item.session.briefKey) : undefined}>
    <StatusCard status={briefStatus(wakeAt(item) > now, queued.includes(item), item.invitation)} onPress={() => push({ page: "focus", batch: [item] })}
      source={<Text style={s.hint}>{projectFor(data, item.session.id)?.name ?? item.session.title}</Text>}>
      {wakeAt(item) > now && <Text style={s.hint}>{w("稍后至", "Snoozed until")} {time(wakeAt(item))}</Text>}
      {item.reminder?.dueMs !== undefined && <Text style={manual.includes(item) ? s.warn : s.hint}>{w("截止", "Due")} {time(item.reminder.dueMs)}</Text>}
      <View style={s.row}><Text style={[s.title, s.fill]}>{item.session.question?.title}</Text><Text style={s.hint}>›</Text></View>
      {!!(item.session.question?.context || item.session.question?.background) && <Text style={s.text} numberOfLines={3}>{item.session.question.context || item.session.question.background}</Text>}
      {c.journal.drafts[answerKey(item)] && <Text style={s.actionText}>{w("继续草稿 →", "Continue draft →")}</Text>}
    </StatusCard>
  </View>);
  const latest = !all && <>
    {!!results.length && <View style={s.row}><PackageOpen size={18} color={ink.accent} /><Text style={s.title}>{w("最新成果", "Latest results")}</Text></View>}
    {results.slice(0, 2).map(outcome)}
  </>;
  const clear = !partial && !c.locked && !c.journal.pending.length && !batch.length && !approvals.length && !exceptions.length && !gaps.length;
  const hasReplies = data.briefReviews?.some(row => row.status === "sent");
  // Don't repeat a count below the same result cards on a quiet day.
  const showBriefing = !clear || duties.length > 0 || hasReplies;
  return <Content testID="council-inbox" covered={covered} onViewport={reading.onViewport}>
    <View style={s.wrap}><ScrollText size={18} color={ink.accent} /><Text style={s.title}>{all ? w("全部奏折", "All items") : w("今日奏折", "Today")}</Text>
      <Action label={all ? w("今日", "Today") : w("全部奏折", "All items")} onPress={() => {
        if (!all) { show("all"); return; }
        if (c.page) c.setPage(0);
        c.preference({ all: false });
      }} />
      {!!reviewBatch.length && <Action label={w("逐件看 →", "Review →")} onPress={() => push({ page: "focus", batch: reviewBatch })} />}
    </View>
    {all && <>
      {markAll}
      <HistoryPages c={c} />
      <Field label={w("搜索目标、决定、成果或项目", "Search goals, decisions, results or projects")} value={query} onChangeText={setQuery} />
      <Pick title={w("项目", "Project")} value={projectId} onSelect={setProjectId} onOpenChange={setPicking} options={[{ value: "", label: w("所有项目", "All projects") }, ...data.projects.map(x => ({ value: x.id, label: x.name }))]} />
      <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={s.row}>{(Object.keys(filters) as (keyof typeof filters)[]).map(f => <Action compact key={f} label={filters[f]} selected={filter === f} onPress={() => setFilter(f)} />)}
        {canTile && <Action label={tiles ? w("单列", "List") : w("双列", "Grid")} onPress={() => c.preference({ tiles: !tiles })} />}
        <Action icon={<Archive size={16} color={ink.accent} />} label={`${w("已收起", "Folded")} ${folded.length}`} onPress={() => setTray(true)} />
      </ScrollView>
      {tray && <SelectionSheet visible title={w("已收起", "Folded")} selectedValue={null} closeLabel={w("关闭", "Close")} emptyLabel={w("没有收起的记录", "No folded items")} onClose={() => setTray(false)}
        options={folded.map(x => ({ label: x.title, value: x.id, description: l[x.status] }))} onSelect={id => { const entry = folded.find(x => x.id === id); if (entry) push({ page: "entry", entry }); }} />}
    </>}
    {permissions.map(sessionRow)}
    {!all && exceptions.map(sessionRow)}
    {!all && clear && <Text style={s.hint}>{w("暂时没有需要你决定的事。", "Nothing needs your decision right now.")}</Text>}
    {(!all || !!shownBatch.length) && <View key={reading.layout} testID="council-brief-list" onLayout={reading.onGroup} style={tiles ? s.tiles : s.group}>
      {briefCards.slice(0, leading)}
      {latest}
      {briefCards.slice(leading)}
    </View>}
    {!all && manual.length > shownBatch.length && <Action label={w(`另有 ${manual.length - shownBatch.length} 件`, `${manual.length - shownBatch.length} more items`)} onPress={() => show("all")} />}
    {!!entries.length && <View style={tiles ? s.tiles : s.group}>{entries.slice(0, limit).map(entry => <View key={entry.id} style={tiles && s.boardTile}><EntryRow entry={entry} push={push} /></View>)}</View>}
    {entries.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
    {!all && gaps.slice(0, 2).map(duty => <DutyRow key={duty.id} duty={duty} push={push} />)}
    {!!history.length && <Text style={s.title}>{w("会话记录", "Conversation history")}</Text>}
    {history.slice(0, limit).map(sessionRow)}
    {history.length > limit && <Action label={w("更多会话", "More conversations")} onPress={() => setLimit(limit + 30)} />}
    {all && !shownBatch.length && !permissions.length && !entries.length && !history.length && <Text style={s.hint}>{partial
      ? w("本页没有匹配的记录", "No matches on this page") : w("没有匹配的记录", "No matching records")}</Text>}
    {!all && showBriefing && <DailyBriefing c={c}>
      {!!approvals.length && <Action compact danger label={`${approvals.length} ${w("需授权", approvals.length === 1 ? "permission" : "permissions")} ›`} onPress={() => show("approval")} />}
      {!!decisions && <Action compact label={`${decisions} ${w("待定", "to decide")} ›`} onPress={() => show("questions")} />}
      {!!invitations && <Action compact label={`${invitations} ${w("邀请", invitations === 1 ? "invitation" : "invitations")} ›`} onPress={() => show("invitations")} />}
      {!!queued.length && <Action compact label={w(`${queued.length} 件待自动批复 ›`, `${queued.length} auto-replies pending ›`)} onPress={() => push({ page: "focus", batch: queued })} />}
      {!!later && <Action compact label={`${w("稍后", "Snoozed")} ${later} ›`} onPress={() => show("later")} />}
      {!!results.length && <Action compact label={`${results.length} ${w("成果", results.length === 1 ? "result" : "results")} ›`} onPress={() => setTab("results")} />}
      {!!duties.length && <Action compact danger={!!gaps.length} label={`${duties.length} ${w("照看", duties.length === 1 ? "duty" : "duties")}${gaps.length ? ` · ${w("待核对", "check")} ${gaps.length}` : ""} ›`} onPress={() => push({ page: "duties" })} />}
    </DailyBriefing>}
    {!all && markAll}
    {!all && !data.projects.length && <Action testID="council-open-projects" label={ideas.length || scan.status?.count ? w("查看建议项目 →", "See suggested projects →") : w("前往项目 →", "Go to projects →")} onPress={() => setTab("projects")} />}
    {!all && clear && !live.length && !data.entries.length && !hasReplies && <Examples examplesHidden={examplesHidden} hideExamples={hideExamples} />}
  </Content>;
}
