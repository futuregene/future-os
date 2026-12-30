import { useMemo, useState, type ReactNode } from "react";
import { Pressable, ScrollView, StyleSheet, Text, View, useWindowDimensions } from "react-native";
import { Archive, ChevronDown } from "lucide-react-native";
import { councilOutcomes, councilProjectIdeas, councilProjectList, type CouncilEntry, type CouncilProject } from "@future-os/remote-protocol";
import { Suggestions, type useDiscovery } from "./Discovery";
import { IdeaList } from "./IdeaList";
import { Examples, type ExampleState } from "./GettingStarted";
import { SelectionSheet } from "../../components/SelectionSheet";
import { Action, Card, Content, Disclosure, Field, Pick, labels, time, useFleetOutline, useInk, useStyles, useWords } from "./ui";
import { answerKey, isResult, projectFor, questions, useReminderClock, wakeAt, type ScreenProps, type Tab } from "./routes";
import { WorkCard } from "./WorkControl";
import { OutcomeRow } from "./Outcomes";
import { Running } from "./Running";
import { DailyBriefing } from "./DailyBriefing";
import { HistoryPages } from "./HistoryPages";
import { useBriefReader } from "./useBriefReader";
import { briefStatus, entryStatus, StatusCard } from "./StatusCard";

export type ProjectOrder = "recent" | "name" | "size";
type ProjectRow = { hideHost?: boolean; key: string; project: CouncilProject; host?: string; open(): void };

export function ProjectList({ sorted, create, empty }: {
  sorted(order: ProjectOrder): ProjectRow[]; create?: ReactNode; empty: string;
}) {
  const s = useStyles(); const w = useWords(); const outline = useFleetOutline(); const ink = useInk();
  const [sorting, setSorting] = useState(false);
  const [order, sort] = useState<ProjectOrder>("size");
  const [limit, setLimit] = useState(10);
  const rows = sorted(order);
  const choices = { size: w("会话最多", "Most chats"), recent: w("最近活跃", "Recent"), name: w("名称", "Name") };
  const divider = { backgroundColor: "transparent", borderColor: ink.line, borderRadius: 0, borderWidth: 0,
    borderBottomWidth: StyleSheet.hairlineWidth, paddingHorizontal: 2, paddingVertical: 7 };
  return <View testID="council-project-list">
    <View style={[s.row, { minHeight: 44 }]}>
      <Text accessibilityRole="header" style={[s.title, s.fill]}>{w("项目", "Projects")} · {rows.length}</Text>
      {rows.length > 1 && <Pressable testID="council-sort" accessibilityRole="button" accessibilityLabel={w("项目排序", "Sort projects")}
        accessibilityValue={{ text: choices[order] }} onPress={() => setSorting(true)} style={[s.row, s.control]}>
        <Text numberOfLines={1} style={s.hint}>{choices[order]}</Text><ChevronDown size={15} color={ink.muted} />
      </Pressable>}
      {create}
    </View>
    {sorting && <SelectionSheet visible title={w("项目排序", "Sort projects")} selectedValue={order}
      options={Object.entries(choices).map(([value, label]) => ({ value, label }))}
      onClose={() => setSorting(false)} onSelect={value => {
        if (value === "name" || value === "size" || value === "recent") sort(value);
      }} closeLabel={w("关闭", "Close")} emptyLabel={w("暂无项目", "No projects")} />}
    {!rows.length ? <Text style={s.hint}>{empty}</Text> : <>
      {rows.slice(0, limit).map(({ key, project, host, hideHost, open }) => {
        const count = new Set(project.sessionIds).size;
        const size = w(`${count} 段会话`, count === 1 ? "1 chat" : `${count} chats`);
        const status = project.paused ? w("已暂停", "Paused") : undefined;
        return <Card key={key} label={host ? `${host} · ${project.name}` : project.name} value={[status, size].filter(Boolean).join(" · ")}
          surface={host ? { ...divider, ...outline } : divider} onPress={open}>
          <View style={s.row}>
            <View style={s.fill}>
              <Text style={s.text} numberOfLines={2}>{project.name}</Text>
              {!!host && !hideHost && <Text numberOfLines={1} style={s.hint}>{host}</Text>}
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
    {entry.evidence && <Text numberOfLines={2} style={s.summary}>{entry.evidence}</Text>}
    <Text style={s.hint}>{new Date(entry.updatedAtMs).toLocaleDateString()}</Text>
  </StatusCard>;
}

export function todayTitle(w: ReturnType<typeof useWords>, count: number) {
  const title = w("今日待办", "Today’s to-dos");
  return count ? `${title} · ${count}` : title;
}

export function Board({ c, push, tab, scan, reader, covered, setTab, examplesHidden, hideExamples }: ScreenProps & ExampleState & {
  scan: ReturnType<typeof useDiscovery>; tab: Tab; reader?: string; covered: boolean; setTab(tab: Tab): void;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk(); const l = labels(w);
  const { width, fontScale } = useWindowDimensions();
  const [filter, setFilter] = useState<"all" | "questions" | "invitations" | "later" | "records" | "seen" | "approval">("all");
  const [projectId, setProjectId] = useState("");
  const [query, setQuery] = useState("");
  const [tray, setTray] = useState(false);
  const [picking, setPicking] = useState(false);
  const [limit, setLimit] = useState(30);
  const all = !!c.journal.all;
  const records = all && (filter === "records" || filter === "seen");
  const inlineFilters = width >= 340 && fontScale <= 1.15 && s.text.fontSize <= 17;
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
  const { deliveries: results, excerpts, previews } = useMemo(() => tab === "results"
    ? councilOutcomes(data.entries.filter(entry => !entry.control?.active))
    : { deliveries: [], excerpts: [], previews: [] }, [tab, data.entries]);
  const exceptions = live.filter(x => x.status === "failed" || x.status === "unknown" || (x.status === "waiting" && !x.question?.id));
  const previous = new Set(data.entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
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
  const layout = JSON.stringify([all, tiles,
    shownBatch.map(x => [answerKey(x), x.session.briefKey, wakeAt(x) > now])]);
  const reading = useBriefReader(data, covered || tray || picking || records ? undefined : reader, layout);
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
  const suggestions = data.discovery && <Suggestions c={c} scan={scan} />;
  if (tab === "projects") return <Content key={scan.landing} covered={covered}>
    {!!scan.landing && suggestions}
    <ProjectList empty={w("从一次委托开始，无需先建项目。", "Start with an assignment. No project form required.")}
      create={data.decider && <Action testID="council-new-project" label={w("新建项目", "New project")} disabled={c.blocked("saveProject")} onPress={() => push({ page: "newProject" })} />}
      sorted={order => councilProjectList(data, order).map(project => ({ key: project.id, project, open: () => push({ page: "project", projectId: project.id }) }))} />
    {!scan.landing && suggestions}
    {!!ideas.length && <View testID="council-project-ideas" style={s.group}>
      <Text style={s.title}>{w("项目建议", "Project suggestions")} · {ideas.length}</Text>
      <IdeaList c={c} groups={ideas} />
    </View>}
    {!!unassigned.length && <Disclosure label={`${w("未归属的会话", "Unassigned conversations")} · ${unassigned.length}`}>
      {unassigned.slice(0, limit).map(sessionRow)}
      {unassigned.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
    </Disclosure>}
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
  const filters = { all: w("全部", "All"), questions: w("待决定", "Decisions"), invitations: w("共创邀请", "Invitations"), later: w("稍后", "Snoozed"), approval: w("授权", "Permissions"), records: w("历史记录", "History"), seen: w("已阅记录", "Read records") };
  const history = all && filter === "records" && data.moreHistory !== undefined ? data.sessions.filter(x => {
    const id = projectFor(data, x.id)?.id;
    return (x.status === "completed" || x.status === "idle") && include(id) && (matches(x.title, x.summary) || projectMatch(id));
  }) : [];
  const activeRuns = new Set(live.filter(x => x.status === "running" && x.runId).map(x => JSON.stringify([x.id, x.runId])));
  const entries = records ? data.entries.filter(x => !x.folded && !x.control?.active && !activeRuns.has(JSON.stringify([x.sessionId, x.runId])) && include(x.projectId) && (filter === "records" || x.seen) && (matches(x.title, x.text, x.buildId, x.evidence) || projectMatch(x.projectId))).sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)) : [];
  const issues = all ? exceptions.filter(x => filter === "all" && include(projectFor(data, x.id)?.id) && matches(x.title, x.summary)) : exceptions;
  const permissions = all ? approvals.filter(x => ["all", "approval"].includes(filter) && include(projectFor(data, x.id)?.id) && matches(x.title, x.summary)) : approvals;
  const markAll = !records && reading.available && <>
    <Action compact label={reading.marked ? w("已全部标为看过", "All to-dos marked seen") : w("全部待办标为看过", "Mark all to-dos seen")}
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
      {!!(item.session.question?.context || item.session.question?.background) && <Text style={s.summary} numberOfLines={2}>{item.session.question.context || item.session.question.background}</Text>}
      {c.journal.drafts[answerKey(item)] && <Text style={s.actionText}>{w("继续草稿 →", "Continue draft →")}</Text>}
    </StatusCard>
  </View>);
  const count = manual.length + approvals.length;
  const clear = !partial && !c.locked && !c.journal.pending.length && !batch.length && !approvals.length && !exceptions.length;
  const hasReplies = data.briefReviews?.some(row => row.status === "sent");
  // Don't repeat a single visible question as an entire briefing below it.
  const showBriefing = batch.length > 1 || !!approvals.length || !!later || !!queued.length || hasReplies || partial;
  const title = records ? filters.records : all ? w("全部待办", "All to-dos") : todayTitle(w, count);
  const narrow = width < 380 || fontScale > 1.1 || s.text.fontSize > 17;
  return <Content testID="council-inbox" covered={covered} onViewport={reading.onViewport}>
    <View style={[s.wrap, { minHeight: 44 }]}><Text style={[s.title, { marginRight: "auto" }]}>{title}</Text>
      <Action compact label={all ? w("今日", "Today") : w("全部待办", "All to-dos")} onPress={() => {
        if (!all) { show("all"); return; }
        if (c.page) c.setPage(0);
        c.preference({ all: false });
      }} />
      {!!reviewBatch.length && (!narrow || reviewBatch.length > 1) && <Action compact label={w("逐件看 →", "Review →")} onPress={() => push({ page: "focus", batch: reviewBatch })} />}
    </View>
    {all && <>
      <HistoryPages c={c} />
      <View style={inlineFilters ? s.row : s.group}>
        <View style={inlineFilters && s.fill}><Field label={w("搜索事项或项目", "Search items or projects")} value={query} onChangeText={setQuery} /></View>
        <View style={inlineFilters && s.fill}><Pick title={w("项目", "Project")} value={projectId} onSelect={setProjectId} onOpenChange={setPicking} options={[{ value: "", label: w("所有项目", "All projects") }, ...data.projects.map(x => ({ value: x.id, label: x.name }))]} /></View>
      </View>
      <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={s.row}>{(Object.keys(filters) as (keyof typeof filters)[]).map(f => <Action compact key={f} label={filters[f]} selected={filter === f} onPress={() => setFilter(f)} />)}
        {canTile && <Action label={tiles ? w("单列", "List") : w("双列", "Grid")} onPress={() => c.preference({ tiles: !tiles })} />}
        <Action icon={<Archive size={16} color={ink.accent} />} label={`${w("已收起", "Folded")} ${folded.length}`} onPress={() => setTray(true)} />
      </ScrollView>
      {tray && <SelectionSheet visible title={w("已收起", "Folded")} selectedValue={null} closeLabel={w("关闭", "Close")} emptyLabel={w("没有收起的记录", "No folded items")} onClose={() => setTray(false)}
        options={folded.map(x => ({ label: x.title, value: x.id, description: l[x.status] }))} onSelect={id => { const entry = folded.find(x => x.id === id); if (entry) push({ page: "entry", entry }); }} />}
    </>}
    {permissions.map(sessionRow)}
    {issues.map(sessionRow)}
    {!all && clear && <Text style={s.hint}>{w("暂时没有需要你决定的事。", "Nothing needs your decision right now.")}</Text>}
    {(!all || !!shownBatch.length) && <View key={reading.layout} testID="council-brief-list" onLayout={reading.onGroup} style={tiles ? s.tiles : s.group}>
      {briefCards}
    </View>}
    {!all && manual.length > shownBatch.length && <Action label={w(`另有 ${manual.length - shownBatch.length} 件`, `${manual.length - shownBatch.length} more items`)} onPress={() => show("all")} />}
    {!!entries.length && <View style={tiles ? s.tiles : s.group}>{entries.slice(0, limit).map(entry => <View key={entry.id} style={tiles && s.boardTile}><EntryRow entry={entry} push={push} /></View>)}</View>}
    {entries.length > limit && <Action label={w("查看更多", "Show more")} onPress={() => setLimit(limit + 30)} />}
    {!!history.length && <Text style={s.title}>{w("会话记录", "Conversation history")}</Text>}
    {history.slice(0, limit).map(sessionRow)}
    {history.length > limit && <Action label={w("更多会话", "More conversations")} onPress={() => setLimit(limit + 30)} />}
    {all && !shownBatch.length && !permissions.length && !issues.length && !entries.length && !history.length && <Text style={s.hint}>{partial
      ? w("本页没有匹配的记录", "No matches on this page") : w("没有匹配的记录", "No matching records")}</Text>}
    {!all && showBriefing && <DailyBriefing c={c}>
      {!!approvals.length && <Action compact danger label={`${approvals.length} ${w("需授权", approvals.length === 1 ? "permission" : "permissions")} ›`} onPress={() => show("approval")} />}
      {!!decisions && <Action compact label={`${decisions} ${w("待定", "to decide")} ›`} onPress={() => show("questions")} />}
      {!!invitations && <Action compact label={`${invitations} ${w("邀请", invitations === 1 ? "invitation" : "invitations")} ›`} onPress={() => show("invitations")} />}
      {!!queued.length && <Action compact label={w(`${queued.length} 件待自动批复 ›`, `${queued.length} auto-replies pending ›`)} onPress={() => push({ page: "focus", batch: queued })} />}
      {!!later && <Action compact label={`${w("稍后", "Snoozed")} ${later} ›`} onPress={() => show("later")} />}
    </DailyBriefing>}
    {markAll}
    {!all && !data.projects.length && <Action testID="council-open-projects" label={ideas.length || scan.status?.count ? w("查看建议项目 →", "See suggested projects →") : w("前往项目 →", "Go to projects →")} onPress={() => setTab("projects")} />}
    {!all && clear && !live.length && !data.entries.length && !hasReplies && <Examples examplesHidden={examplesHidden} hideExamples={hideExamples} />}
  </Content>;
}
