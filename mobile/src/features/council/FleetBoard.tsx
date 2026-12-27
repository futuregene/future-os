import { Fragment, useMemo, useState, type ReactNode } from "react";
import { Pressable, Text, View } from "react-native";
import { CircleHelp, X } from "lucide-react-native";
import { WorkCard } from "./WorkControl";
import { useTips } from "./Guide";
import { briefStatus, entryStatus, StatusCard, type CardStatus } from "./StatusCard";
import { councilBriefOrder, councilNeedsAttention, type CouncilEntry, type CouncilSession, type CouncilSnapshot } from "@future-os/remote-protocol";
import { projectKey, type Feed, type Ticket } from "./fleet";
import { readableKey, useFleetReader } from "./FleetBoardReader";
import { answerKey, isResult, projectFor, questions, useReminderClock, wakeAt, type Question, type Route, type Tab } from "./routes";
import { Action, Card, Content, labels, time, useFleetOutline, useInk, useStyles, useWords } from "./ui";

export const fleetTipsKey = "futureos.council.fleet.tips.1";

type Props = {
  feeds: Feed[]; tab: Tab; covered: boolean;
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

function Board({ feeds, tab, covered, open, review, browse }: Props) {
  const s = useStyles(); const w = useWords(); const l = labels(w);
  const [limits, setLimits] = useState<Record<string, number>>({});
  const tips = useTips(fleetTipsKey); const ink = useInk(); const outline = useFleetOutline();
  const partial = feeds.some(({ data }) => data.partial || data.moreHistory || data.historyPage || !data.agentAvailable);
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
  const invitations = manual.filter(t => t.item.invitation);
  const approvals = tab === "projects" ? [] : collect(feeds, d => d.sessions.filter(session => session.status === "approval")).sort(newest);
  const results = tab === "projects" ? [] : collect(feeds, d => d.entries.filter(e => !e.folded && isResult(e))).sort((a, b) =>
    Number(!!b.item.pinned) - Number(!!a.item.pinned) || Number(!!a.item.seen) - Number(!!b.item.seen) || newest(a, b));
  const duties = tab === "projects" ? [] : collect(feeds, d => d.duties.filter(duty => duty.state !== "ended" && (!today || councilNeedsAttention(duty))))
    .sort((a, b) => Number(councilNeedsAttention(b.item)) - Number(councilNeedsAttention(a.item)));

  // Bound native views, not the review queue. Expanding one section shouldn't
  // mount every loaded conversation, duty and result on every computer.
  function section<T>(id: string, title: string, rows: T[], render: (row: T) => ReactNode, size = pageSize) {
    if (!rows.length) return null;
    const limit = limits[id] ?? size;
    return <Fragment key={id}>
      <Text accessibilityRole="header" style={s.title}>{title} · {rows.length}</Text>
      {rows.slice(0, limit).map(render)}
      {limit < rows.length && <Action label={`${w("查看更多", "Show more")} · ${title}`} onPress={() => setLimits({ ...limits, [id]: limit + 12 })} />}
    </Fragment>;
  }
  const signature = (t: Ticket) => [t.feed.reader, answerKey(t.item), t.item.session.runId, readableKey(t)];
  // Never apply positions captured before showing or dismissing the inline tip.
  const reading = useFleetReader(covered || !today || tips.requested !== false, JSON.stringify([
    tips.requested, partial, approvals.slice(0, limits.permissions ?? pageSize).map(r => key(r.feed, r.item.id)),
    decisions.slice(0, limits.decisions ?? pageSize).map(signature), invitations.slice(0, limits.invitations ?? pageSize).map(signature),
    auto.slice(0, limits.auto ?? pageSize).map(signature),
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

  function inbox() {
    const sent = collect(feeds, d => d.briefReviews?.filter(r => r.status === "sent") ?? []).sort(newest);
    const latest = sent[0];
    const count = manual.length;
    const summary = [approvals.length && w(`${approvals.length} 项需要授权`, `Permissions: ${approvals.length}`),
      auto.length && w(`${auto.length} 件助手会答复`, `Auto-replies pending: ${auto.length}`),
      later.length && w(`${later.length} 件稍后提醒`, `Snoozed: ${later.length}`),
      results.length && w(`${results.length} 份成果`, `Results: ${results.length}`),
      duties.length && w(`${duties.length} 件照看事项请核对`, `Checks to review: ${duties.length}`)].filter(Boolean).join(" · ");
    return <>
      <View testID="council-fleet-daily" style={[s.inset, outline, { borderWidth: 1 }]}>
        <View style={s.row}>
          <Text accessibilityRole="header" style={[s.hint, s.fill]}>
            {new Date(now).toLocaleDateString()}
            {!!count && w(` · ${count} 件待答`, ` · ${count} waiting`)}
          </Text>
          {tips.requested === false && <Pressable testID="council-fleet-tips" accessibilityRole="button" accessibilityLabel={w("查看提示", "Show tips")} onPress={tips.replay} style={s.touch}>
            <CircleHelp color={ink.muted} size={18} />
          </Pressable>}
          {!!count && <Action testID="council-fleet-review" primary label={w("开始答复", "Review →")} onPress={() => review(manual)} />}
        </View>
        {!!summary && <Text style={s.hint}>{summary}</Text>}
        {!!tips.requested && <View style={s.row}>
          <Text style={[s.hint, s.fill]}>{w("先看电脑名。点开奏折比较选项，提交后才会把答复发回原电脑。", "Check the computer name. Open a brief to compare options. Only Submit sends your reply back to that computer.")}</Text>
          <Pressable testID="council-fleet-tips" accessibilityRole="button" accessibilityLabel={w("关闭提示", "Hide tips")} onPress={tips.close} style={s.touch}>
            <X color={ink.muted} size={18} />
          </Pressable>
        </View>}
        {!count && !summary && <Text style={s.hint}>{w("已收到的消息里，暂时没有需要你处理的事。点「交代工作」就可以开始。", "No pending items in the loaded records. Tap New work to get started.")}</Text>}
        {latest && <Text style={s.hint} numberOfLines={3}>{w(`最近自动答复 ${sent.length} 条 · 发送不代表完成`, `Recent auto-replies: ${sent.length} · Sent, not proof of completion`)}{"\n"}
          {latest.feed.name} · {latest.item.title}{latest.item.label && ` → ${latest.item.label}`}</Text>}
      </View>
      <Fragment key={reading.layout}>
        {section("permissions", w("需要授权", "Permissions"), approvals, sessionRow)}
        {section("decisions", w("需要你决定", "Decisions"), decisions, brief)}
        {section("invitations", w("想和你一起选", "Invitations"), invitations, brief)}
        {section("auto", w("等待自动批复", "Auto-reply pending"), auto, brief)}
      </Fragment>
      {section("later", w("稍后", "Snoozed"), later, brief, 2)}
    </>;
  }

  function projects() {
    const rows = collect(feeds, d => d.projects);
    const loose = collect(feeds, d => d.sessions.filter(x => !projectFor(d, x.id))).sort(newest);
    return <>
      {!rows.length && <Text style={s.hint}>{w("已载入的记录里暂无项目", "No projects in the loaded records")}</Text>}
      {section("projects", w("项目", "Projects"), rows, ({ feed, item: p }) => {
        const count = p.portrait?.delivered ?? feed.data.entries.filter(e => e.projectId === p.id && isResult(e)).length;
        const checks = feed.data.duties.filter(d => d.projectId === p.id && d.state !== "ended").length;
        return <OriginCard key={projectKey(feed, p.id)} feed={feed} title={p.name} project={p.paused ? w("已暂停", "Paused") : l[p.participation]}
          detail={p.goal || p.description || p.brief} note={`${w("会话", "Conversations")} ${p.sessionIds.length} · ${w("成果", "Results")} ${count} · ${w("照看", "Duties")} ${checks}`}
          onPress={() => open(feed, { page: "project", projectId: p.id })} />;
      }, 10)}
      {section("loose", w("未归属的会话", "Unassigned conversations"), loose, sessionRow)}
    </>;
  }

  function activity() {
    const work = collect(feeds, workInProgress).sort(newest);
    const runs = new Set(work.map(({ feed, item }) => JSON.stringify([feed.reader, item.sessionId, item.runId])));
    const live = collect(feeds, d => d.sessions.filter(x => ["failed", "waiting", "running"].includes(x.status)))
      .filter(({ feed, item }) => item.status !== "running" || !item.runId || !runs.has(JSON.stringify([feed.reader, item.id, item.runId])))
      .sort((a, b) => Number(b.item.status === "failed") - Number(a.item.status === "failed") || newest(a, b));
    const receipts = collect(feeds, d => d.receipts);
    const sent = collect(feeds, d => d.reviewPolicy && d.briefReviews ? d.briefReviews.filter(r => r.status === "sent") : []).sort(newest);
    return <>
      <View style={s.wrap}>{feeds.map(feed => <Action key={feed.reader} label={`${w("发送记录", "Receipts")} · ${feed.name}`}
        onPress={() => open(feed, { page: "receipts" })} />)}</View>
      {!approvals.length && !work.length && !live.length && <Text style={s.hint}>{w("已载入的记录里暂无进行中的工作", "No active work in the loaded records")}</Text>}
      {section("permissions", w("需要授权", "Permissions"), approvals, sessionRow)}
      {section("work", w("工作进展", "Work in progress"), work, row => row.feed.data.workControl && row.item.control ?
        <WorkCard key={key(row.feed, row.item.id)} entry={row.item} host={row.feed.name} project={projectName(row.feed, row.item.projectId)}
          open={view => open(row.feed, { page: "work", view, entry: row.item })} /> : entryRow(row))}
      {section("sent", w("最近自动答复", "Recent auto-replies"), sent, ({ feed, item }) => <OriginCard key={key(feed, item.id)} feed={feed} project={projectName(feed, item.projectId)}
        title={[item.title, item.label].filter(Boolean).join(" → ")} detail={item.reason} note={time(item.updatedAtMs)} onPress={() => open(feed, { page: "replies", reviewId: item.id })} />)}
      {section("live", w("活跃会话", "Active conversations"), live, sessionRow)}
      {section("receipts", w("发送记录", "Receipts"), receipts, ({ feed, item: r }) => {
        const title = feed.data.entries.find(e => e.id === r.entryId)?.title ?? feed.data.sessions.find(x => x.id === r.sessionId)?.title;
        return <OriginCard key={key(feed, r.requestId)} feed={feed} title={title ?? w("发送记录", "Receipt")} note={w("发送记录", "Receipt")} status={r.status} onPress={() => open(feed, { page: "receipts" })} />;
      })}
    </>;
  }

  return <Content testID="council-fleet-board" covered={covered} onViewport={today ? reading.onViewport : undefined}>
    {partial && <Text style={s.hint}>{w("这里只显示部分记录。想看更早的内容，请打开对应电脑。", "Loaded records only. Open a computer for more history.")}</Text>}
    {today ? inbox() : tab === "activity" ? activity() : projects()}
    {tab !== "projects" && <>
      {section("duties", today ? w("请看看这些情况", "Duties to check") : w("长期照看", "Ongoing duties"), duties, ({ feed, item: d }) => {
        const states = { active: w("已启用", "Active"), draft: w("草案", "Draft"), expired: w("已到期", "Expired"), paused: w("已暂停", "Paused"), ended: w("已结束", "Ended") };
        const check = councilNeedsAttention(d);
        return <OriginCard key={key(feed, d.id)} feed={feed} title={d.title} project={projectName(feed, d.projectId)} status={check ? "check" : undefined}
          note={[states[d.state], d.lastCheckMs && time(d.lastCheckMs)].filter(Boolean).join(" · ")}
          onPress={() => open(feed, { page: "duty", dutyId: d.id })} />;
      }, 2)}
      {section("results", w("成果", "Results"), results, entryRow)}
    </>}
    <View style={s.rule} />
    <View style={s.wrap}>{feeds.map(feed => <Action key={feed.reader} label={`${w("打开", "Open")} · ${feed.name}`} onPress={() => browse(feed)} />)}</View>
  </Content>;
}
