import type { CouncilEntry, CouncilSession } from "@future-os/remote-protocol";
import type { BriefTone } from "./BriefState";
import type { Desk, Question, Tab } from "./navigation";
import { councilBriefOrder, councilOutcomes } from "@future-os/remote-protocol";
import { Activity, ArrowRight, ChevronRight, Clock3, Layers, LayoutGrid, List, ShieldCheck } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { BriefState } from "./BriefState";
import { DutyList } from "./Duties";
import { PracticeBriefs, ProjectInvite } from "./GettingStarted";
import { HistoryPager } from "./HistoryPager";
import { attention, delivered, entryTone, invitation, owner, questionFor, questionKey, questionTone } from "./navigation";
import { briefEntries } from "./orbitState";
import { Row, SourceLink } from "./Shared";
import { useBriefReading } from "./useBriefReading";
import { WorkControl } from "./WorkControl";
import "./brief-cards.css";

function deadline(item: Question) {
  const value = item.context.dueMs;
  return value && Number.isSafeInteger(value) && value > 0 && value <= 8640000000000000 ? value : undefined;
}

function LayoutSwitch({ list, toggle }: { list: boolean; toggle: () => void }) {
  const { t } = useTranslation("council");
  const Icon = list ? LayoutGrid : List;
  return (
    <button className="cc-layout" type="button" onClick={toggle}>
      <Icon size={16} />
      {t(list ? "cards.grid" : "cards.list")}
    </button>
  );
}

function useLayoutChoice({ board }: Desk) {
  const [list, setList] = useState(board.book.briefList);
  return { list, toggle: () => {
    board.book.briefList = !list;
    setList(!list);
  } };
}

function QuestionCard({ item, desk, tone }: { item: Question; desk: Desk; tone: BriefTone }) {
  const { t, i18n } = useTranslation("council");
  const { question } = item;
  const due = deadline(item);
  const context = question.context || item.context.background || item.context.request || item.summary;
  const choices = question.options.map(o => o.label).join(" / ");
  return (
    <button type="button" className="cc-panel cc-brief-card cc-task" data-tone={tone} data-brief-key={item.briefKey} onClick={() => desk.go({ kind: "review", questions: [item] })}>
      <span className="cc-card-head">
        <BriefState tone={tone} />
        <small dir="auto" title={item.project?.name ?? item.title}>{item.project?.name ?? item.title}</small>
      </span>
      <span className="cc-question">
        <strong dir="auto" title={question.title}>{question.title}</strong>
        <span className="cc-excerpt" dir="auto" title={context}>{context}</span>
      </span>
      <span className="cc-card-foot">
        {due
          ? (
              <small className="cc-due">
                <Clock3 size={14} />
                {t("cards.due", { time: formatDateTime(new Date(due).toISOString(), i18n.language) })}
              </small>
            )
          : <small dir="auto" title={choices}>{choices}</small>}
        <span className="cc-link">
          {t(tone === "queued" ? "cards.checkReply" : tone === "invite" ? "cards.join" : "reviewReply")}
          <ArrowRight size={15} />
        </span>
      </span>
    </button>
  );
}

function DeliveryCard({ desk, entry }: { desk: Desk; entry: CouncilEntry }) {
  const { t } = useTranslation("council");
  const project = desk.board.snapshot.projects.find(p => p.id === entry.projectId);
  return (
    <button type="button" className="cc-panel cc-brief-card cc-output" data-tone={entry.status} onClick={() => desk.go({ kind: "entry", entry })}>
      <span className="cc-card-head">
        <BriefState tone={entry.status} />
        <small dir="auto" title={project?.name}>{project?.name}</small>
      </span>
      <span className="cc-question">
        <strong dir="auto" title={entry.title}>{entry.title}</strong>
        <span className="cc-excerpt" dir="auto" title={entry.evidence}>{entry.evidence}</span>
      </span>
      <span className="cc-card-foot">
        <small dir="auto" title={entry.buildId}>{entry.buildId}</small>
        <span className="cc-link">
          {t("cards.result")}
          <ArrowRight size={15} />
        </span>
      </span>
    </button>
  );
}

function questionsFor(desk: Desk) {
  const questions = desk.board.snapshot.sessions.map(item => questionFor(desk.board, item)).filter((item): item is Question => !!item);
  return questions.sort((a, b) => councilBriefOrder(deadline(a), invitation(a), deadline(b), invitation(b)));
}

function Handled({ desk }: { desk: Desk }) {
  const { t, i18n } = useTranslation("council");
  const { briefReviews, sessions, projects } = desk.board.snapshot;
  // A sent review records handoff only. Even a completed session can describe
  // another run, so never derive a delivery from its current status.
  const records = briefReviews?.flatMap((review) => {
    if (review.status !== "sent" || !review.sessionId || !Number.isFinite(new Date(review.updatedAtMs).getTime()))
      return [];
    const owners = projects.filter(p => p.sessionIds.includes(review.sessionId));
    if (owners.length !== 1 || owners[0]!.id !== review.projectId || sessions.filter(s => s.id === review.sessionId).length !== 1)
      return [];
    return [{ review, project: owners[0]! }];
  }).sort((a, b) => b.review.updatedAtMs - a.review.updatedAtMs);
  if (!records?.length)
    return null;
  const rows = records.map(({ review, project }) => (
    <article key={review.id}>
      <small>{[project.name, formatDateTime(new Date(review.updatedAtMs).toISOString(), i18n.language)].join(" · ")}</small>
      <b dir="auto">{review.title}</b>
      {review.label && <p dir="auto">{t("briefReview.execution.sentChoice", { label: review.label })}</p>}
      <div className="cc-row">
        <small className="cc-grow">{t(review.execute ? "daily.accepted" : "daily.sent")}</small>
        <SourceLink desk={desk} sessionId={review.sessionId} />
      </div>
    </article>
  ));
  return (
    <details className="cc-handled">
      <summary>{t("daily.handled", { n: records.length })}</summary>
      {rows}
    </details>
  );
}

function previousWork(entries: CouncilEntry[]) {
  return new Set(entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
}

function activityIssues(desk: Desk, questionCount: number) {
  const { entries, sessions } = desk.board.snapshot;
  const previous = previousWork(entries);
  const exception = sessions.filter(item => item.status === "waiting").length !== questionCount
    || sessions.some(item => item.status === "failed" || item.status === "unknown")
    || entries.some(item => item.kind === "work" && !item.folded && !previous.has(item.id) && (["failed", "unknown", "rework"].includes(item.status)
      || item.control?.stop === "unknown" || item.control?.pending?.state === "blocked" || item.control?.pending?.state === "unknown"));
  return { exception, approvals: sessions.filter(item => item.status === "approval") };
}

export function ActivityAlerts({ desk, issues = activityIssues(desk, questionsFor(desk).length) }: { desk: Desk; issues?: ReturnType<typeof activityIssues> }) {
  const { t } = useTranslation("council");
  const { approvals, exception } = issues;
  return (
    <>
      {!!approvals.length && <button type="button" onClick={() => desk.go({ kind: "activity" })}>{t("approvalCount", { n: approvals.length })}</button>}
      {exception && <button type="button" className="cc-warn" onClick={() => desk.go({ kind: "activity" })}>{t("exceptions")}</button>}
    </>
  );
}

interface ListProps {
  desk: Desk;
  navigate: (tab: Tab) => void;
  reading: boolean;
}

export function Today({ desk, navigate, reading }: ListProps) {
  const { t, i18n } = useTranslation("council");
  const { board, go } = desk;
  const { sessions, entries, duties } = board.snapshot;
  const layout = useLayoutChoice(desk);
  const [limit, setLimit] = useState(12);
  const { listRef, markAll } = useBriefReading(board, reading, String(limit));
  const allQuestions = questionsFor(desk);
  const questions = allQuestions.filter(item => !item.reminder);
  const deferred = allQuestions.length - questions.length;
  const readable = briefEntries(board);
  const outcomes = councilOutcomes(entries);
  const deliveries = outcomes.deliveries.filter(entry => readable.includes(entry));
  const excerpts = outcomes.excerpts.filter(entry => readable.includes(entry));
  const running = sessions.some(item => item.status === "running");
  const issues = activityIssues(desk, allQuestions.length);
  const { approvals, exception } = issues;
  const cards = questions.map(item => ({ item, tone: questionTone(board, item) }));
  const queued = cards.filter(card => card.tone === "queued");
  const manual = cards.filter(card => card.tone !== "queued");
  const decisions = manual.filter(card => card.tone === "decision").map(card => card.item);
  const invites = manual.filter(card => card.tone === "invite").map(card => card.item);
  const visible = manual.slice(0, limit);
  const priority = visible.filter(card => card.tone === "decision" || deadline(card.item));
  const optional = visible.filter(card => !priority.includes(card));
  const gaps = duties.filter(attention);
  const offline = !!board.problem || !board.snapshot.agentAvailable || board.peer?.agentAvailable === false;
  const incomplete = offline || board.snapshot.partial || !!board.snapshot.historyPage;
  const quiet = !incomplete && !exception && !allQuestions.length && !approvals.length && !gaps.length && !board.book.pending.size && !board.busy;
  const layoutMode = layout.list ? "list" : "grid";
  const questionsIn = (items: typeof cards) => items.map(({ item, tone }) => (
    <QuestionCard key={questionKey(item)} item={item} desk={desk} tone={tone} />
  ));
  const date = new Intl.DateTimeFormat(i18n.language, { month: "short", day: "numeric", weekday: "short" });
  return (
    <>
      <header className="cc-row cc-today">
        <h2>
          {t("today")}
          <small>{date.format(board.at)}</small>
        </h2>
        <div className="cc-row cc-summary">
          {!!decisions.length && <button type="button" onClick={() => go({ kind: "review", questions: decisions })}>{t("decisionCount", { n: decisions.length })}</button>}
          {!!invites.length && <button type="button" onClick={() => go({ kind: "review", questions: invites })}>{t("inviteCount", { n: invites.length })}</button>}
          {!!deliveries.length && <button type="button" className="cc-result-count" onClick={() => navigate("results")}>{t("outputCount", { n: deliveries.length })}</button>}
          <ActivityAlerts desk={desk} issues={issues} />
          {!!gaps.length && <button type="button" className="cc-warn" onClick={() => go({ kind: "duties" })}>{t("gapCount", { n: gaps.length })}</button>}
          {!!deferred && <button type="button" onClick={() => navigate("all")}>{t("deferred", { n: deferred })}</button>}
          {quiet && <span>{t("quietHint")}</span>}
          {offline && <span>{t("draftOnly")}</span>}
        </div>
        <div className="cc-head cc-row cc-end cc-wall-tools">
          <button type="button" onClick={() => navigate("all")}>{t("all")}</button>
          {markAll}
          {(manual.length > 0 || deliveries.length > 0) && <LayoutSwitch {...layout} />}
          {!!manual.length && (
            <button type="button" className="cc-link" onClick={() => go({ kind: "review", questions: manual.map(card => card.item) })}>
              {t("focus")}
              <ArrowRight size={15} />
            </button>
          )}
        </div>
      </header>
      <div className="cc-board" ref={listRef}>
        {!!approvals.length && (
          <div className="cc-permissions">
            {approvals.map(item => (
              <button type="button" key={item.id} className="cc-panel cc-row cc-approval" data-tone="approval" onClick={() => go({ kind: "session", id: item.id })}>
                <BriefState tone="approval" />
                <b className="cc-grow" dir="auto">{item.title}</b>
                <small>{owner(board, item.id)?.name}</small>
                {t("cards.permission")}
                <ChevronRight size={16} />
              </button>
            ))}
          </div>
        )}
        <div className="cc-wall cc-main-wall" data-layout={layoutMode}>
          {questionsIn(priority)}
          {deliveries.slice(0, 2).map(entry => <DeliveryCard key={entry.id} desk={desk} entry={entry} />)}
          {questionsIn(optional)}
        </div>
        {manual.length > limit && <button className="cc-link cc-expand" type="button" onClick={() => setLimit(limit + 12)}>{t("daily.other", { n: Math.min(manual.length - limit, 12) })}</button>}
        <ProjectInvite desk={desk} open={() => navigate("projects")} />
        <div className="cc-care">
          <div className="cc-head cc-row">
            <h2>
              <ShieldCheck size={18} />
              {t("duties")}
            </h2>
            <button type="button" className="cc-end" onClick={() => go({ kind: "duties" })}>
              {t("seeAll")}
              <ChevronRight size={14} />
            </button>
          </div>
          {!!gaps.length && <DutyList desk={desk} duties={gaps.slice(0, 3)} />}
        </div>
        <div className="cc-notes">
          {excerpts.filter(entry => !entry.seen).slice(0, 2).map(entry => <Row key={entry.id} title={entry.title} note={t("reviewResult")} onClick={() => go({ kind: "entry", entry })} />)}
          {readable.filter(e => e.pinned && !e.folded && !delivered(e) && !excerpts.includes(e)).map(entry => <Row key={entry.id} title={entry.title} note={t(`state.${entry.status}`)} onClick={() => go({ kind: "entry", entry })} />)}
        </div>
        <div className="cc-automatic">
          {!!queued.length && (
            <details>
              <summary>{t("daily.queued", { n: queued.length })}</summary>
              <div className="cc-wall" data-layout={layoutMode}>{questionsIn(queued)}</div>
            </details>
          )}
          <Handled desk={desk} />
          <DecisionLink desk={desk} />
        </div>
        {quiet && !deliveries.length && !excerpts.length && !running && <PracticeBriefs book={board.book} />}
      </div>
    </>
  );
}

export function All({ desk, navigate, reading }: ListProps) {
  const { t } = useTranslation("council");
  const { board, go } = desk;
  const layout = useLayoutChoice(desk);
  const [query, setQuery] = useState("");
  const [project, setProject] = useState("");
  const [filter, setFilter] = useState("");
  const { entries, sessions, projects } = board.snapshot;
  const { listRef, markAll } = useBriefReading(board, reading, JSON.stringify([query, project, filter]));
  const outputs = new Set(councilOutcomes(briefEntries(board)).deliveries);
  const cards = [
    ...sessions.filter(session => session.status !== "running").map((session) => {
      const item = questionFor(board, session);
      const title = item?.question.title ?? session.title;
      const tone = item ? questionTone(board, item) : session.status;
      return {
        id: `session:${session.id}`,
        briefKey: item && !item.reminder ? item.briefKey : undefined,
        projectId: owner(board, session.id)?.id,
        tone,
        title,
        body: item?.question.context || item?.context.background || item?.context.request || session.summary,
        seen: false,
        output: false,
        pinned: false,
        open: () => item ? go({ kind: "review", questions: [item] }) : go({ kind: "session", id: session.id }),
      };
    }),
    ...briefEntries(board).filter(entry => !entry.folded).map(entry => ({
      id: `entry:${entry.id}`,
      briefKey: undefined,
      projectId: entry.projectId,
      tone: entryTone(entry),
      title: entry.title,
      body: entry.evidence || entry.text,
      seen: entry.seen,
      output: outputs.has(entry),
      pinned: !!entry.pinned,
      open: () => go({ kind: "entry", entry }),
    })),
  ].sort((a, b) => Number(b.pinned) - Number(a.pinned));
  const visible = cards.filter((card) => {
    const group = projects.find(p => p.id === card.projectId);
    return (!project || project === card.projectId) && (!["decision", "invite", "snoozed", "queued"].includes(filter) || filter === card.tone) && (filter !== "output" || card.output) && (filter !== "unseen" || !card.seen)
      && [card.title, card.body, group?.name, group?.goal].join(" ").toLowerCase().includes(query.trim().toLowerCase());
  });
  return (
    <>
      <div className="cc-row cc-filters">
        <button type="button" onClick={() => navigate("today")}>{t("today")}</button>
        <h2>{t("all")}</h2>
        {markAll}
        <select aria-label={t("project")} value={project} onChange={e => setProject(e.target.value)}>
          <option value="">{t("allProjects")}</option>
          {projects.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
        <select aria-label={t("filter")} value={filter} onChange={e => setFilter(e.target.value)}>
          {["", "decision", "invite", "snoozed", "output", "unseen"].map(value => <option value={value} key={value}>{t(value || "seeAll")}</option>)}
          <option value="queued">{t("briefReview.status.queued")}</option>
        </select>
        <LayoutSwitch {...layout} />
        <input aria-label={t("search")} className="cc-grow" type="search" placeholder={t("search")} value={query} onChange={e => setQuery(e.target.value)} />
        <button type="button" onClick={() => go({ kind: "pile" })}>
          <Layers size={16} />
          {t("pile", { n: entries.filter(item => item.folded).length })}
        </button>
      </div>
      <HistoryPager board={board} />
      <div className="cc-grid" data-layout={layout.list ? "list" : "grid"} ref={listRef}>
        {visible.map(card => (
          <button className="cc-panel cc-tile" data-tone={card.tone} type="button" key={card.id} data-brief-key={card.briefKey} onClick={card.open}>
            <span className="cc-card-head">
              <BriefState tone={card.tone} />
              <small dir="auto">{[card.pinned && t("pinned"), projects.find(p => p.id === card.projectId)?.name].filter(Boolean).join(" · ")}</small>
            </span>
            <b dir="auto" title={card.title}>{card.title}</b>
            <span dir="auto" className="cc-excerpt">{card.body}</span>
          </button>
        ))}
      </div>
      {!visible.length && <p>{t("empty")}</p>}
    </>
  );
}

function DecisionLink({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  return desk.board.snapshot.briefReviews?.length
    ? <button type="button" className="cc-decisions" onClick={() => desk.go({ kind: "decisions" })}>{t("reflection.recent")}</button>
    : null;
}

function priority(item: CouncilSession) {
  return ["approval", "failed", "unknown", "waiting", "running"].indexOf(item.status);
}

export function ActivityList({ desk }: { desk: Desk }) {
  const { t, i18n } = useTranslation("council");
  const { board, go } = desk;
  const { sessions, entries, duties } = board.snapshot;
  const active = sessions.filter(item => priority(item) !== -1).sort((a, b) => priority(a) - priority(b));
  const previous = previousWork(entries);
  const controlled = entries.filter(item => board.snapshot.workControl && item.kind === "work" && item.runId && item.sessionId && (item.control?.active || item.control?.pending || item.control?.paused));
  const outstanding = entries.filter(item => item.kind === "work" && !controlled.includes(item) && !previous.has(item.id) && ["unknown", "pending", "rework", "failed", "accepted", "delivered"].includes(item.status));
  const exceptions = duties.filter(attention);
  return (
    <>
      <div className="cc-heading cc-row">
        <h1>{t("activity")}</h1>
        <DecisionLink desk={desk} />
        <button type="button" className="cc-sub cc-end" onClick={() => go({ kind: "receipts" })}>{t("receipts")}</button>
      </div>
      {controlled.map(entry => <WorkControl key={entry.id} desk={desk} entry={entry} card />)}
      {!!exceptions.length && <DutyList desk={desk} duties={exceptions} />}
      <h2 className="cc-heading">
        <Activity size={18} />
        {t("sessions")}
      </h2>
      <div className="cc-panel cc-group">
        {active.map(item => <Row key={item.id} title={item.title} note={[owner(board, item.id)?.name, t(`state.${item.status}`), formatDateTime(new Date(item.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")} onClick={() => go({ kind: "session", id: item.id })} />)}
        {!active.length && <p className="cc-pad">{t("empty")}</p>}
      </div>
      <h2 className="cc-heading">{t("work")}</h2>
      <div className="cc-panel cc-group">
        {outstanding.map(entry => <Row key={entry.id} title={entry.title} note={t(`state.${entry.status}`)} onClick={() => go({ kind: "entry", entry })} />)}
        {!outstanding.length && <p className="cc-pad">{t("empty")}</p>}
      </div>
    </>
  );
}
