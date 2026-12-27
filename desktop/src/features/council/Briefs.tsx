import type { CouncilSession } from "@future-os/remote-protocol";
import type { Desk, Question, Tab } from "./navigation";
import { councilBriefOrder } from "@future-os/remote-protocol";
import { Activity, ArrowRight, CheckCheck, ChevronRight, FileText, Layers, LayoutGrid, Package, ShieldAlert, ShieldCheck, SquareChartGantt } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { DutyList } from "./Duties";
import { PracticeBriefs, ProjectInvite } from "./GettingStarted";
import { HistoryPager } from "./HistoryPager";
import { Landscape } from "./Landscape";
import { attention, delivered, invitation, needsReview, owner, questionFor, questionKey } from "./navigation";
import { Row, SourceLink } from "./Shared";
import { useBriefReading } from "./useBriefReading";

function deadline(item: Question) {
  const value = item.context.dueMs;
  return value && Number.isSafeInteger(value) && value > 0 && value <= 8640000000000000 ? value : undefined;
}

function QuestionCard({ item, desk, queued }: { item: Question; desk: Desk; queued: boolean }) {
  const { t, i18n } = useTranslation("council");
  const { question } = item;
  const invite = invitation(item);
  const due = deadline(item);
  return (
    <button type="button" className="cc-panel cc-task" data-brief-key={item.briefKey} onClick={() => desk.go({ kind: "review", questions: [item] })}>
      <span className="cc-grow">
        <span className="cc-row">
          <span className={invite || queued ? "cc-pill cc-optional" : "cc-pill"}>{t(queued ? "briefReview.status.queued" : invite ? "invite" : "decision")}</span>
          <small>{item.project?.name ?? item.title}</small>
          {due && <small className="cc-warn">{t("due", { time: formatDateTime(new Date(due).toISOString(), i18n.language) })}</small>}
        </span>
        <strong>{question.title}</strong>
        <span className="cc-excerpt">{question.context || item.context.background || item.context.request || item.summary}</span>
        <span className="cc-link">
          {t("compare")}
          <ArrowRight size={15} />
        </span>
      </span>
      <span className="cc-samples" aria-hidden="true">
        {question.options.slice(0, 2).map(option => <span key={option.id}>{option.label}</span>)}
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
    <div className="cc-panel cc-handled">
      <h2>
        <CheckCheck size={17} />
        {t("daily.handled", { n: records.length })}
      </h2>
      {rows[0]}
      {rows.length > 1 && (
        <details>
          <summary>{t("daily.other", { n: rows.length - 1 })}</summary>
          {rows.slice(1)}
        </details>
      )}
    </div>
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
  const { listRef, markAll } = useBriefReading(board, reading);
  const allQuestions = questionsFor(desk);
  const questions = allQuestions.filter(item => !item.reminder);
  const deferred = allQuestions.length - questions.length;
  const previous = new Set(entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
  const review = entries.filter(item => !item.seen && !item.folded && !previous.has(item.sourceId) && needsReview(item, entries));
  const approvals = sessions.filter(item => item.status === "approval");
  const queued = questions.filter(item => board.snapshot.briefReviews?.some(r => r.status === "queued" && r.sessionId === item.id && r.questionId === item.question.id && r.projectId === item.project?.id));
  const decisions = questions.filter(item => !invitation(item) && !queued.includes(item));
  const invites = questions.filter(item => invitation(item) && !queued.includes(item));
  const outputs = entries.filter(item => delivered(item) && !item.folded && (!item.seen || item.pinned));
  const active = duties.filter(d => d.state === "active" || d.state === "expired").sort((a, b) => Number(attention(b)) - Number(attention(a)));
  const gaps = active.filter(attention).length;
  const offline = !!board.problem || !board.snapshot.agentAvailable || board.peer?.agentAvailable === false;
  const due = questions[0] && deadline(questions[0]);
  // Partial sync remains visible in Status, but it must not obscure a known
  // deadline or make an incomplete, empty catalogue sound like an all-clear.
  function headline() {
    if (due)
      return t(due <= (board.at ?? 0) ? "daily.overdue" : "daily.deadline", { time: formatDateTime(new Date(due).toISOString(), i18n.language) });
    if (decisions.length)
      return t("headline.decide");
    if (approvals.length)
      return t("headline.permission");
    if (invites.length)
      return t("headline.create");
    if (queued.length)
      return t("briefReview.status.queued");
    if (deferred)
      return t("headline.deferred");
    if (gaps)
      return t("headline.gap");
    if (outputs.length || review.length)
      return t("headline.ready");
    return t(board.snapshot.partial ? "headline.partial" : offline ? "headline.uncertain" : "headline.quiet");
  }
  const date = new Intl.DateTimeFormat(i18n.language, { month: "long", day: "numeric", weekday: "long" });
  return (
    <>
      <div className="cc-hero">
        <Landscape />
        <div>
          <small>{date.format(board.at)}</small>
          <h1>{headline()}</h1>
          <div className="cc-row cc-summary">
            {!!decisions.length && <button type="button" onClick={() => go({ kind: "review", questions: decisions })}>{t("decisionCount", { n: decisions.length })}</button>}
            {!!invites.length && <button type="button" onClick={() => go({ kind: "review", questions: invites })}>{t("inviteCount", { n: invites.length })}</button>}
            {!!queued.length && <button type="button" onClick={() => go({ kind: "review", questions: queued })}>{t("daily.queued", { n: queued.length })}</button>}
            {!!approvals.length && <button type="button" onClick={() => navigate("activity")}>{t("approvalCount", { n: approvals.length })}</button>}
            {!!deferred && <button type="button" onClick={() => navigate("all")}>{t("deferred", { n: deferred })}</button>}
            {!!gaps && <button type="button" className="cc-warn" onClick={() => go({ kind: "duties" })}>{t("gapCount", { n: gaps })}</button>}
            {!!outputs.length && <button type="button" onClick={() => navigate("all")}>{t("outputCount", { n: outputs.length })}</button>}
            {!board.snapshot.partial && !allQuestions.length && !approvals.length && !gaps && !outputs.length && !review.length && <span>{t(offline ? "draftOnly" : "quietHint")}</span>}
          </div>
        </div>
      </div>
      <div className="cc-board" ref={listRef}>
        <section>
          <div className="cc-head cc-row">
            <h2>
              <SquareChartGantt size={17} />
              {t("today")}
            </h2>
            <button type="button" className="cc-end" onClick={() => navigate("all")}>
              {t("all")}
              <LayoutGrid size={15} />
            </button>
            {markAll}
            {!!questions.length && (
              <button type="button" className="cc-link" onClick={() => go({ kind: "review", questions })}>
                {t("focus")}
                <ArrowRight size={15} />
              </button>
            )}
          </div>
          {questions.slice(0, 2).map(item => <QuestionCard key={questionKey(item)} item={item} desk={desk} queued={queued.includes(item)} />)}
          {questions.length > 2 && <button className="cc-link" type="button" onClick={() => navigate("all")}>{t("more", { n: questions.length - 2 })}</button>}
          {approvals.slice(0, 1).map(item => (
            <button type="button" key={item.id} className="cc-panel cc-pad cc-row cc-approval" onClick={() => go({ kind: "session", id: item.id })}>
              <ShieldAlert size={20} />
              {t("state.approval")}
              <b className="cc-grow">{item.title}</b>
              <ChevronRight size={16} />
            </button>
          ))}
          <Handled desk={desk} />
          {!allQuestions.length && !approvals.length && !review.length && !outputs.length && (offline
            ? <div className="cc-panel cc-pad"><p>{t("agentOffline")}</p></div>
            : <PracticeBriefs book={board.book} />)}
          {review.slice(0, 2).map(entry => <Row key={entry.id} title={entry.title} note={t("reviewResult")} onClick={() => go({ kind: "entry", entry })} />)}
          {entries.filter(e => e.pinned && !e.folded && !delivered(e) && !review.includes(e)).map(entry => <Row key={entry.id} title={entry.title} note={t(`state.${entry.status}`)} onClick={() => go({ kind: "entry", entry })} />)}
        </section>
        <section>
          <ProjectInvite desk={desk} open={() => navigate("projects")} />
          <div className="cc-head cc-row">
            <h2>
              <Package size={18} />
              {t("outputs")}
            </h2>
            <button type="button" className="cc-end" onClick={() => navigate("all")}>{t("outputCount", { n: outputs.length })}</button>
          </div>
          <div className="cc-panel cc-group">
            {outputs.slice(0, 2).map(entry => (
              <button className="cc-item cc-output" type="button" key={entry.id} onClick={() => go({ kind: "entry", entry })}>
                <span className="cc-thumb"><FileText size={30} strokeWidth={1.3} /></span>
                <span className="cc-grow">
                  <b>{entry.title}</b>
                  <small>
                    {entry.buildId}
                    {" "}
                    ·
                    {" "}
                    {t(`state.${entry.status}`)}
                  </small>
                </span>
                <ChevronRight size={16} />
              </button>
            ))}
            {!outputs.length && <p className="cc-pad">{t("noOutputs")}</p>}
          </div>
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
          <DutyList desk={desk} duties={active.slice(0, 3)} />
        </section>
      </div>
    </>
  );
}

export function All({ desk, navigate, reading }: ListProps) {
  const { t } = useTranslation("council");
  const { board, go } = desk;
  const [query, setQuery] = useState("");
  const [project, setProject] = useState("");
  const [filter, setFilter] = useState("");
  const { entries, sessions, projects } = board.snapshot;
  const { listRef, markAll } = useBriefReading(board, reading, JSON.stringify([query, project, filter]));
  const cards = [
    ...sessions.map((session) => {
      const item = questionFor(board, session);
      const title = item?.question.title ?? session.title;
      const state = item ? [t(invitation(item) ? "invite" : "decision"), item.reminder && t("snoozed")].filter(Boolean).join(" · ") : t(`state.${session.status}`);
      return {
        id: `session:${session.id}`,
        briefKey: item && !item.reminder ? item.briefKey : undefined,
        projectId: owner(board, session.id)?.id,
        state,
        title,
        body: item?.question.context || item?.context.background || item?.context.request || session.summary,
        decision: !!item && !invitation(item),
        invite: !!item && invitation(item),
        deferred: !!item?.reminder,
        seen: false,
        output: false,
        pinned: false,
        open: () => item ? go({ kind: "review", questions: [item] }) : go({ kind: "session", id: session.id }),
      };
    }),
    ...entries.filter(entry => !entry.folded).map(entry => ({
      id: `entry:${entry.id}`,
      briefKey: undefined,
      projectId: entry.projectId,
      state: t(`state.${entry.status}`),
      title: entry.title,
      body: entry.evidence || entry.text,
      decision: false,
      invite: false,
      deferred: false,
      seen: entry.seen,
      output: delivered(entry),
      pinned: !!entry.pinned,
      open: () => go({ kind: "entry", entry }),
    })),
  ].sort((a, b) => Number(b.pinned) - Number(a.pinned));
  const visible = cards.filter((card) => {
    const group = projects.find(p => p.id === card.projectId);
    return (!project || project === card.projectId) && (filter !== "decision" || card.decision) && (filter !== "invite" || card.invite)
      && (filter !== "snoozed" || card.deferred) && (filter !== "output" || card.output) && (filter !== "unseen" || !card.seen)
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
        </select>
        <input aria-label={t("search")} className="cc-grow" type="search" placeholder={t("search")} value={query} onChange={e => setQuery(e.target.value)} />
        <button type="button" onClick={() => go({ kind: "pile" })}>
          <Layers size={16} />
          {t("pile", { n: entries.filter(item => item.folded).length })}
        </button>
      </div>
      <HistoryPager board={board} />
      <div className="cc-grid" ref={listRef}>
        {visible.map(card => (
          <button className="cc-panel cc-tile" type="button" key={card.id} data-brief-key={card.briefKey} onClick={card.open}>
            <small>{[card.pinned && t("pinned"), card.state, projects.find(p => p.id === card.projectId)?.name].filter(Boolean).join(" · ")}</small>
            <b>{card.title}</b>
            <span>{card.body}</span>
          </button>
        ))}
      </div>
      {!visible.length && <p>{t("empty")}</p>}
    </>
  );
}

function priority(item: CouncilSession) {
  return ["approval", "failed", "unknown", "waiting", "running"].indexOf(item.status);
}

export function ActivityList({ desk }: { desk: Desk }) {
  const { t, i18n } = useTranslation("council");
  const { board, go } = desk;
  const { sessions, entries, duties } = board.snapshot;
  const active = sessions.filter(item => priority(item) !== -1).sort((a, b) => priority(a) - priority(b));
  const previous = new Set(entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
  const outstanding = entries.filter(item => item.kind === "work" && !previous.has(item.id) && ["unknown", "pending", "rework", "failed", "accepted", "delivered"].includes(item.status));
  const exceptions = duties.filter(attention);
  return (
    <>
      <div className="cc-heading cc-row">
        <h1>{t("activity")}</h1>
        <button type="button" className="cc-sub cc-end" onClick={() => go({ kind: "receipts" })}>{t("receipts")}</button>
      </div>
      {!!exceptions.length && <DutyList desk={desk} duties={exceptions} />}
      <h2 className="cc-heading">
        <Activity size={18} />
        {t("sessions")}
      </h2>
      <div className="cc-panel cc-group">
        {active.map(item => <Row key={item.id} title={item.title} note={[t(`state.${item.status}`), item.model, formatDateTime(new Date(item.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")} onClick={() => go({ kind: "session", id: item.id })} />)}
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
