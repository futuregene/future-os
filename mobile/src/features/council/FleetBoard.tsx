import { Fragment, useMemo, useState, type ReactNode } from "react";
import { Pressable, Text, View } from "react-native";
import { CircleHelp, X } from "lucide-react-native";
import { ProjectList } from "./Board";
import { OutcomeRow } from "./Outcomes";
import { Running } from "./Running";
import { WorkCard } from "./WorkControl";
import { useTips } from "./Guide";
import { briefStatus, entryStatus, StatusCard, type CardStatus } from "./StatusCard";
import { councilBriefOrder, councilNeedsAttention, councilOutcomes, councilProjectActivity, type CouncilEntry, type CouncilSession, type CouncilSnapshot } from "@future-os/remote-protocol";
import { projectKey, type Feed, type Ticket } from "./fleet";
import { readableKey, useFleetReader } from "./FleetBoardReader";
import { answerKey, isResult, projectFor, questions, useReminderClock, wakeAt, type Question, type Route, type Tab } from "./routes";
import { Action, Card, Content, Disclosure, time, useFleetOutline, useInk, useStyles, useWords } from "./ui";

export const fleetTipsKey = "futureos.council.fleet.tips.1";

type Props = {
  feeds: Feed[]; tab: Tab; covered: boolean; unavailable: boolean;
  open(feed: Feed, route: Route): void; review(items: Ticket[]): void; browse(feed: Feed): void;
};
type Row<T> = { feed: Feed; item: T };
function collect<T>(feeds: Feed[], select: (data: CouncilSnapshot) => T[]): Row<T>[] {
  return feeds.flatMap(feed => select(feed.data).map(item => ({ feed, item })));
}
const pageSize = 4;
const newest = (a: Row<{ updatedAtMs: number }>, b: Row<{ updatedAtMs: number }>) => b.item.updatedAtMs - a.item.updatedAtMs;
const key = (feed: Feed, id: string) => JSON.stringify([feed.reader, id]);
const projectName = (feed: Feed, id?: string) => feed.data.projects.find(p => p.id === id)?.name;

// Supersession and run identity only make sense inside one snapshot.
function workInProgress(data: CouncilSnapshot) {
  const previous = new Set(data.entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
  return data.entries.filter(e => e.kind === "work" && !e.folded && !previous.has(e.id) && !isResult(e) && e.status !== "verified");
}
function queued({ feed, item }: Ticket) {
  return feed.data.briefReviews?.some(r => r.status === "queued" && r.projectId === item.projectId
    && r.sessionId === item.session.id && r.questionId === item.session.question!.id);
}

function OriginCard({ feed, title, project, detail, note, warning, status, onPress }: {
  feed: Feed; title: string; project?: string; detail?: string; note?: string; warning?: boolean; status?: CardStatus; onPress(): void;
}) {
  const s = useStyles();
  const outline = useFleetOutline();
  const label = `${feed.name} · ${title}`;
  const source = <Text style={s.hint}>{feed.name}{!!project && <Text style={s.hint}> · {project}</Text>}</Text>;
  const body = <>
    <View style={s.row}><Text style={[s.title, s.fill]} numberOfLines={3}>{title}</Text><Text style={s.hint}>›</Text></View>
    {!!detail && <Text style={s.hint} numberOfLines={2}>{detail}</Text>}
    {!!note && <Text style={warning ? s.warn : s.hint}>{note}</Text>}
  </>;
  return status ? <StatusCard neutral label={label} status={status} source={source} onPress={onPress}>{body}</StatusCard>
    : <Card surface={outline} label={label} onPress={onPress}>{source}{body}</Card>;
}

export function FleetBoard(props: Props) {
  if (!props.feeds.length) return null;
  return <Board key={props.tab} {...props} />;
}

function Board({ feeds, tab, covered, unavailable, open, review, browse }: Props) {
  const s = useStyles(); const w = useWords();
  const [limits, setLimits] = useState<Record<string, number>>({});
  const [resultLimit, setResultLimit] = useState(12);
  const tips = useTips(fleetTipsKey); const ink = useInk(); const outline = useFleetOutline();
  const partialFeed = feeds.some(({ data }) => data.partial || data.moreHistory || data.historyPage || !data.agentAvailable);
  const partial = unavailable || partialFeed;
  const today = tab === "today";
  const tickets = useMemo(() => today ? collect<Question>(feeds, questions).sort((a, b) =>
    councilBriefOrder(a.item.reminder?.dueMs, a.item.invitation, b.item.reminder?.dueMs, b.item.invitation)) : [], [feeds, today]);
  const now = useReminderClock(tickets.map(t => t.item), Math.max(...feeds.map(f => f.synced)));
  const manual: Ticket[] = [], auto: Ticket[] = [], later: Ticket[] = [];
  for (const t of tickets) {
    if (wakeAt(t.item) > now) later.push(t);
    else if (queued(t)) auto.push(t);
    else manual.push(t);
  }
  const decisions = manual.filter(t => !t.item.invitation);
  const deadlines = manual.filter(t => t.item.invitation && t.item.reminder?.dueMs !== undefined);
  const invitations = manual.filter(t => t.item.invitation && t.item.reminder?.dueMs === undefined);
  const approvals = tab === "projects" ? [] : collect(feeds, d => d.sessions.filter(session => session.status === "approval")).sort(newest);
  // IDs, continuation links and evidence are local to one computer.
  const outcomes = feeds.map(feed => ({ feed, ...councilOutcomes(feed.data.entries.filter(entry => !entry.control?.active)) }));
  const results = outcomes.flatMap(({ feed, deliveries }) => deliveries.map(item => ({ feed, item }))).sort(newest);
  const previews = outcomes.flatMap(({ feed, previews }) => previews.map(item => ({ feed, item }))).sort(newest);
  const excerpts = outcomes.flatMap(({ feed, excerpts }) => excerpts.map(item => ({ feed, item }))).sort(newest);
  const failures = collect(feeds, d => d.sessions.filter(x => x.status === "failed")).sort(newest);
  const unknown = collect(feeds, d => d.sessions.filter(x => x.status === "unknown")).sort(newest);
  const waiting = collect(feeds, d => d.sessions.filter(x => x.status === "waiting" && !x.question?.id));
  const duties = tab === "projects" ? [] : collect(feeds, d => d.duties.filter(duty => duty.state !== "ended" && (!today || councilNeedsAttention(duty))))
    .sort((a, b) => Number(councilNeedsAttention(b.item)) - Number(councilNeedsAttention(a.item)));

  // Bound native views, not the review queue. Expanding one section shouldn't
  // mount every loaded conversation, duty and result on every computer.
  function section<T>(id: string, title: string, rows: T[], render: (row: T) => ReactNode, size = pageSize) {
    if (!rows.length) return null;
    const limit = tab === "results" ? resultLimit : limits[id] ?? size;
    return <Fragment key={id}>
      {id !== "decisions" && <Text accessibilityRole="header" style={s.title}>{title} · {rows.length}</Text>}
      {rows.slice(0, limit).map(render)}
      {tab !== "results" && limit < rows.length && <Action label={`${w("查看更多", "Show more")} · ${title}`} onPress={() => setLimits({ ...limits, [id]: limit + 12 })} />}
    </Fragment>;
  }
  const signature = (t: Ticket) => [t.feed.reader, answerKey(t.item), t.item.session.runId, readableKey(t)];
  // Never apply positions captured before showing or dismissing the inline tip.
  const reading = useFleetReader(covered || !today || tips.requested !== false, JSON.stringify([
    tips.requested, partial, approvals.slice(0, limits.permissions ?? pageSize).map(r => key(r.feed, r.item.id)),
    deadlines.slice(0, limits.deadlines ?? pageSize).map(signature),
    decisions.slice(0, limits.decisions ?? pageSize).map(signature), invitations.slice(0, limits.invitations ?? pageSize).map(signature),
    waiting.slice(0, limits.waiting ?? pageSize).map(r => key(r.feed, r.item.id)),
    failures.slice(0, limits.failures ?? pageSize).map(r => key(r.feed, r.item.id)),
    unknown.slice(0, limits.unknown ?? pageSize).map(r => key(r.feed, r.item.id)),
    results.slice(0, limits.latest ?? 2).map(r => key(r.feed, r.item.id)),
    limits.auto, auto.slice(0, limits.auto ?? pageSize).map(signature),
  ]));
  const brief = (ticket: Ticket) => {
    const { feed, item } = ticket; const { session, reminder } = item;
    const q = session.question!; const until = wakeAt(item); const snoozed = until > now;
    const automatic = auto.includes(ticket);
    const note = [snoozed && `${w("稍后至", "Snoozed until")} ${time(until)}`,
      reminder?.dueMs !== undefined && `${w("截止", "Due")} ${time(reminder.dueMs)}`].filter(Boolean).join(" · ");
    return <View key={key(feed, answerKey(item))} testID="council-fleet-brief-card" onLayout={snoozed ? undefined : reading.onCard(ticket)}>
      <OriginCard feed={feed} project={projectName(feed, item.projectId) ?? session.title} title={q.title} detail={q.context || q.background}
        status={briefStatus(snoozed, automatic, item.invitation)} note={note} warning={!snoozed && !automatic} onPress={() => review([ticket])} />
    </View>;
  };
  const sessionRow = ({ feed, item }: Row<CouncilSession>) => <OriginCard key={key(feed, item.id)} feed={feed} title={item.title}
    project={projectFor(feed.data, item.id)?.name} detail={item.summary} status={item.status} note={time(item.updatedAtMs)}
    onPress={() => open(feed, { page: "session", sessionId: item.id })} />;
  const entryRow = ({ feed, item }: Row<CouncilEntry>) => <OriginCard key={key(feed, item.id)} feed={feed} title={item.title}
    project={projectName(feed, item.projectId)} detail={item.evidence || item.text}
    status={entryStatus(item)} note={[item.pinned && w("置顶", "Pinned"), item.buildId, item.seen && w("已阅", "Read"), time(item.updatedAtMs)].filter(Boolean).join(" · ")}
    onPress={() => open(feed, { page: "entry", entry: item })} />;

  const outcome = ({ feed, item }: Row<CouncilEntry>) => <OutcomeRow key={key(feed, item.id)} fleet data={feed.data} host={feed.name} entry={item}
    onPress={() => open(feed, { page: "entry", entry: item })} />;
  function inbox() {
    const count = decisions.length;
    return <>
      <View testID="council-fleet-daily" style={[outline, { gap: 2 }]}>
        <View style={s.row}>
          <Text accessibilityRole="header" style={[s.title, s.fill]}>
            {count ? w(`${count} 件待决定`, `Decisions · ${count} waiting`) : w("今日奏折", "Today")}
          </Text>
          {tips.requested === false && <Pressable testID="council-fleet-tips" accessibilityRole="button" accessibilityLabel={w("查看提示", "Show tips")} onPress={tips.replay} style={s.touch}>
            <CircleHelp color={ink.muted} size={18} />
          </Pressable>}
          {!!manual.length && <Action testID="council-fleet-review" primary={!!count} label={w("开始答复", "Review →")} onPress={() => review(manual)} />}
        </View>
        {!!tips.requested && <View style={s.row}>
          <Text style={[s.hint, s.fill]}>{w("先看电脑名。提交才会回复原电脑，邀请可跳过。", "Check the computer. Only Submit sends a reply. Invitations are optional.")}</Text>
          <Pressable testID="council-fleet-tips" accessibilityRole="button" accessibilityLabel={w("关闭提示", "Hide tips")} onPress={tips.close} style={s.touch}>
            <X color={ink.muted} size={18} />
          </Pressable>
        </View>}
        {!partial && !tickets.length && !approvals.length && !failures.length && !unknown.length && !waiting.length && !duties.length &&
          <Text style={s.hint}>{w("暂时没有需要你决定的事。", "Nothing needs your decision right now.")}</Text>}
      </View>
      <Fragment key={reading.layout}>
        {section("permissions", w("需要授权", "Permissions"), approvals, sessionRow)}
        {section("deadlines", w("有时限的邀请", "Invitations with deadlines"), deadlines, brief)}
        {section("decisions", w("需要你决定", "Decisions"), decisions, brief)}
        {section("failures", w("未能完成", "Failed"), failures, sessionRow)}
        {section("unknown", w("待核对", "Unconfirmed"), unknown, sessionRow)}
        {section("waiting", w("等待回复", "Waiting"), waiting, sessionRow)}
        {section("latest", w("最新成果", "Latest results"), results, outcome, 2)}
        {section("invitations", w("共创邀请（可选）", "Invitations (optional)"), invitations, brief)}
        {!!auto.length && (limits.auto ? section("auto", w("等待自动批复", "Auto-reply pending"), auto, brief) :
          <Action compact label={`${w("等待自动批复", "Auto-reply pending")} · ${auto.length}`} onPress={() => setLimits({ ...limits, auto: pageSize })} />)}
      </Fragment>
      {section("later", w("稍后", "Snoozed"), later, brief, 2)}
    </>;
  }

  function projects() {
    // Resolve activity inside each snapshot before combining rows: both
    // session IDs and project IDs can be repeated on another computer.
    const rows = feeds.flatMap(feed => {
      const activity = councilProjectActivity(feed.data);
      return feed.data.projects.map(project => ({
        key: projectKey(feed, project.id), project, host: feed.name,
        recent: activity.get(project.id)!, size: new Set(project.sessionIds).size,
        open: () => open(feed, { page: "project", projectId: project.id }),
      }));
    });
    const loose = collect(feeds, d => d.sessions.filter(x => !projectFor(d, x.id))).sort(newest);
    const title = w("未归属的会话", "Unassigned conversations");
    const limit = limits.loose ?? pageSize;
    return <>
      <ProjectList empty={w("已载入的记录里暂无项目", "No projects in the loaded records")} sorted={order => [...rows].sort((a, b) =>
        (order === "name" ? 0 : b[order] - a[order]) || a.project.name.localeCompare(b.project.name) || a.host.localeCompare(b.host))} />
      {!!loose.length && <Disclosure label={`${title} · ${loose.length}`}>
        {loose.slice(0, limit).map(sessionRow)}
        {loose.length > limit && <Action label={`${w("查看更多", "Show more")} · ${title}`}
          onPress={() => setLimits({ ...limits, loose: limit + 12 })} />}
      </Disclosure>}
    </>;
  }

  function activity() {
    const work = collect(feeds, workInProgress).sort(newest);
    const runs = new Set(work.map(({ feed, item }) => JSON.stringify([feed.reader, item.sessionId, item.runId])));
    const live = collect(feeds, d => d.sessions.filter(x => ["failed", "unknown", "waiting", "running"].includes(x.status)))
      .filter(({ feed, item }) => item.status !== "running" || !item.runId || !runs.has(JSON.stringify([feed.reader, item.id, item.runId])))
      .sort((a, b) => Number(b.item.status === "failed") - Number(a.item.status === "failed") || newest(a, b));
    const receipts = collect(feeds, d => d.receipts);
    const sent = collect(feeds, d => d.reviewPolicy && d.briefReviews ? d.briefReviews.filter(r => r.status === "sent") : []).sort(newest);
    return <>
      {!partial && !approvals.length && !work.length && !live.length && <Text style={s.hint}>{w("已载入的记录里暂无进行中的工作", "No active work in the loaded records")}</Text>}
      {section("permissions", w("需要授权", "Permissions"), approvals, sessionRow)}
      {section("work", w("工作进展", "Work in progress"), work, row => row.feed.data.workControl && row.item.control ?
        <WorkCard key={key(row.feed, row.item.id)} entry={row.item} host={row.feed.name} project={projectName(row.feed, row.item.projectId)}
          open={view => open(row.feed, { page: "work", view, entry: row.item })} /> : entryRow(row))}
      {section("sent", w("最近自动答复", "Recent auto-replies"), sent, ({ feed, item }) => <OriginCard key={key(feed, item.id)} feed={feed} project={projectName(feed, item.projectId)}
        title={[item.title, item.label].filter(Boolean).join(" → ")} detail={item.reason} note={time(item.updatedAtMs)} onPress={() => open(feed, { page: "replies", reviewId: item.id })} />)}
      {section("live", w("活跃会话", "Active conversations"), live, sessionRow)}
      <View style={s.wrap}>{feeds.map(feed => <Action key={feed.reader} label={`${w("发送记录", "Receipts")} · ${feed.name}`}
        onPress={() => open(feed, { page: "receipts" })} />)}</View>
      {section("receipts", w("发送记录", "Receipts"), receipts, ({ feed, item: r }) => {
        const title = feed.data.entries.find(e => e.id === r.entryId)?.title ?? feed.data.sessions.find(x => x.id === r.sessionId)?.title;
        return <OriginCard key={key(feed, r.requestId)} feed={feed} title={title ?? w("发送记录", "Receipt")} note={w("发送记录", "Receipt")} status={r.status} onPress={() => open(feed, { page: "receipts" })} />;
      })}
    </>;
  }

  const contents = () => <>
    {partialFeed && <Text style={s.hint}>{w("仅显示已载入的记录", "Loaded records only")}</Text>}
    {today ? inbox() : tab === "activity" ? activity() : tab === "projects" ? projects() : <>
      {!results.length && <Text style={s.hint}>{w("已载入的记录里还没有交付的成果。", "No deliveries in the loaded records.")}</Text>}
      {section("results", w("成果", "Results"), results, outcome)}
      {section("previews", w("可查看的预览 · 尚未交付", "Available previews · Not delivered"), previews, outcome)}
      {section("excerpts", w("回复摘录 · 未核实", "Reply excerpts · unverified"), excerpts, outcome)}
    </>}
    {(today || tab === "activity") && <>
      {section("duties", today ? w("请看看这些情况", "Duties to check") : w("长期照看", "Ongoing duties"), duties, ({ feed, item: d }) => {
        const states = { active: w("已启用", "Active"), draft: w("草案", "Draft"), expired: w("已到期", "Expired"), paused: w("已暂停", "Paused"), ended: w("已结束", "Ended") };
        const check = councilNeedsAttention(d);
        return <OriginCard key={key(feed, d.id)} feed={feed} title={d.title} project={projectName(feed, d.projectId)} status={check ? "check" : undefined}
          note={[states[d.state], d.lastCheckMs && time(d.lastCheckMs)].filter(Boolean).join(" · ")}
          onPress={() => open(feed, { page: "duty", dutyId: d.id })} />;
      }, 2)}
    </>}
    <View style={s.rule} />
    <View style={s.wrap}>{feeds.map(feed => <Action key={feed.reader} label={`${w("打开", "Open")} · ${feed.name}`} onPress={() => browse(feed)} />)}</View>
  </>;
  const moreResults = tab === "results" && Math.max(results.length, previews.length, excerpts.length) > resultLimit;
  return <Content testID="council-fleet-board" covered={covered} onViewport={today ? reading.onViewport : undefined}
    end={moreResults ? { key: `rows:${resultLimit}`, load: () => setResultLimit(resultLimit + 12) } : undefined}>
    {tab === "activity" ? <Running covered={covered} partial={partial} details={contents} sources={feeds.map(feed => ({
      ...feed, open: sessionId => open(feed, { page: "session", sessionId }),
    }))} /> : contents()}
  </Content>;
}
