import type { CouncilEntry, CouncilSession } from "@future-os/remote-protocol";
import type { BriefTone } from "./BriefState";
import type { Desk, Question, Tab } from "./navigation";
import { councilBriefOrder } from "@future-os/remote-protocol";
import { Activity, ArrowRight, ChevronRight, Clock3, Ellipsis, Layers, LayoutGrid, List, Trash2 } from "lucide-react";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { useDismissableLayer } from "../../lib/useDismissableLayer";
import { BriefState } from "./BriefState";
import { PracticeBriefs, ProjectInvite } from "./GettingStarted";
import { HistoryPager } from "./HistoryPager";
import { entryTone, invitation, owner, questionFor, questionKey, questionTone } from "./navigation";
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

function ApprovalActions({ desk, session }: { desk: Desk; session: CouncilSession }) {
  const { t } = useTranslation("council");
  const [open, setOpen] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const close = () => {
    setOpen(false);
    setConfirm(false);
  };
  const layer = useDismissableLayer<HTMLDivElement>({
    enabled: open,
    onDismiss: close,
    onEscapeDismiss: () => {
      close();
      buttonRef.current?.focus();
    },
  });
  return (
    <div className="cc-approval-actions" ref={layer}>
      <button
        ref={buttonRef}
        className="cc-approval-more"
        type="button"
        aria-label={t("approvalOptions", { title: session.title })}
        aria-expanded={open}
        onClick={() => {
          setConfirm(false);
          setOpen(!open);
        }}
      >
        <Ellipsis size={19} />
      </button>
      <div className="cc-result-options cc-approval-options" hidden={!open} role="menu">
        {confirm
          ? (
              <div className="cc-stack cc-delete-confirm" role="group" aria-label={t("deleteApproval")}>
                <small>{t("deleteApprovalHint")}</small>
                <div className="cc-row">
                  <button
                    className="cc-primary"
                    type="button"
                    onClick={() => {
                      desk.board.book.hideApproval(session);
                      close();
                    }}
                  >
                    {t("confirm", { label: t("deleteApproval") })}
                  </button>
                  <button type="button" onClick={() => setConfirm(false)}>{t("cancel")}</button>
                </div>
              </div>
            )
          : (
              <button className="cc-delete" type="button" role="menuitem" onClick={() => setConfirm(true)}>
                <Trash2 size={15} />
                {t("deleteApproval")}
              </button>
            )}
      </div>
    </div>
  );
}

function ApprovalCard({ item, desk }: { item: CouncilSession; desk: Desk }) {
  const { t } = useTranslation("council");
  return (
    <div className="cc-approval-item cc-panel" data-tone="approval">
      <button type="button" className="cc-approval cc-row" data-tone="approval" onClick={() => desk.go({ kind: "session", id: item.id })}>
        <BriefState tone="approval" />
        <b className="cc-grow" dir="auto">{item.title}</b>
        <small>{owner(desk.board, item.id)?.name}</small>
        {t("cards.permission")}
        <ChevronRight size={16} />
      </button>
      <ApprovalActions desk={desk} session={item} />
    </div>
  );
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
  return { exception, approvals: sessions.filter(item => item.status === "approval" && !desk.board.book.approvalHidden(item)) };
}

interface ListProps {
  desk: Desk;
  navigate: (tab: Tab) => void;
  reading: boolean;
}

export function Today({ desk, navigate, reading }: ListProps) {
  const { t, i18n } = useTranslation("council");
  const { board, go } = desk;
  const { sessions, entries } = board.snapshot;
  const layout = useLayoutChoice(desk);
  const [limit, setLimit] = useState(12);
  const { listRef, markAll } = useBriefReading(board, reading, String(limit));
  const allQuestions = questionsFor(desk);
  const questions = allQuestions.filter(item => !item.reminder);
  const deferred = allQuestions.length - questions.length;
  const running = sessions.some(item => item.status === "running");
  const { approvals, exception } = activityIssues(desk, allQuestions.length);
  const cards = questions.map(item => ({ item, tone: questionTone(board, item) }));
  const queued = cards.filter(card => card.tone === "queued");
  const manual = cards.filter(card => card.tone !== "queued");
  const decisions = manual.filter(card => card.tone === "decision").map(card => card.item);
  const invites = manual.filter(card => card.tone === "invite").map(card => card.item);
  const visible = manual.slice(0, limit);
  const count = manual.length + approvals.length;
  const offline = !!board.problem || !board.snapshot.agentAvailable || board.peer?.agentAvailable === false;
  const incomplete = offline || board.snapshot.partial || board.snapshot.moreHistory || !!board.snapshot.historyPage;
  const quiet = !incomplete && !exception && !allQuestions.length && !approvals.length && !board.book.pending.size && !board.busy;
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
          {count > 0 && ` · ${count}`}
          <small>{date.format(board.at)}</small>
        </h2>
        <div className="cc-row cc-summary">
          {!!decisions.length && <button type="button" onClick={() => go({ kind: "review", questions: decisions })}>{t("decisionCount", { n: decisions.length })}</button>}
          {!!invites.length && <button type="button" onClick={() => go({ kind: "review", questions: invites })}>{t("inviteCount", { n: invites.length })}</button>}
          {!!approvals.length && <button type="button" onClick={() => go({ kind: "activity" })}>{t("approvalCount", { n: approvals.length })}</button>}
          {!!deferred && <button type="button" onClick={() => navigate("all")}>{t("deferred", { n: deferred })}</button>}
          {quiet && <span>{t("quietHint")}</span>}
          {offline && <span>{t("draftOnly")}</span>}
        </div>
        <div className="cc-head cc-row cc-end cc-wall-tools">
          <button type="button" onClick={() => navigate("all")}>{t("all")}</button>
          {markAll}
          {manual.length > 0 && <LayoutSwitch {...layout} />}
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
              <ApprovalCard key={item.id} item={item} desk={desk} />
            ))}
          </div>
        )}
        <div className="cc-wall cc-main-wall" data-layout={layoutMode}>
          {questionsIn(visible)}
        </div>
        {manual.length > limit && <button className="cc-link cc-expand" type="button" onClick={() => setLimit(limit + 12)}>{t("daily.other", { n: Math.min(manual.length - limit, 12) })}</button>}
        <ProjectInvite desk={desk} open={() => navigate("projects")} />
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
        {quiet && !entries.length && !running && <PracticeBriefs book={board.book} />}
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
  const history = filter === "records" || filter === "unseen";
  const { listRef, markAll } = useBriefReading(board, reading && !history, JSON.stringify([query, project, filter]));
  const rows = sessions.filter(session => !board.book.approvalHidden(session) && (history
    ? session.status === "completed" || session.status === "idle"
    : ["approval", "waiting", "failed", "unknown"].includes(session.status)));
  const cards = [
    ...rows.map((session) => {
      const item = questionFor(board, session);
      const title = item?.question.title ?? session.title;
      const tone = item ? questionTone(board, item) : session.status;
      return {
        id: `session:${session.id}`,
        session,
        briefKey: item && !item.reminder ? item.briefKey : undefined,
        projectId: owner(board, session.id)?.id,
        tone,
        title,
        body: item?.question.context || item?.context.background || item?.context.request || session.summary,
        seen: false,
        pinned: false,
        open: () => item ? go({ kind: "review", questions: [item] }) : go({ kind: "session", id: session.id }),
      };
    }),
    ...(history ? briefEntries(board) : []).filter(entry => !entry.folded).map(entry => ({
      id: `entry:${entry.id}`,
      session: undefined,
      briefKey: undefined,
      projectId: entry.projectId,
      tone: entryTone(entry),
      title: entry.title,
      body: entry.evidence || entry.text,
      seen: entry.seen,
      pinned: !!entry.pinned,
      open: () => go({ kind: "entry", entry }),
    })),
  ].sort((a, b) => Number(b.pinned) - Number(a.pinned));
  const visible = cards.filter((card) => {
    const group = projects.find(p => p.id === card.projectId);
    return (!project || project === card.projectId) && (!filter || history || filter === card.tone) && (filter !== "unseen" || !card.seen)
      && [card.title, card.body, group?.name, group?.goal].join(" ").toLowerCase().includes(query.trim().toLowerCase());
  });
  return (
    <>
      <div className="cc-row cc-filters">
        <button type="button" onClick={() => navigate("today")}>{t("today")}</button>
        <h2>{t(history ? "records" : "all")}</h2>
        {!history && markAll}
        <select aria-label={t("project")} value={project} onChange={e => setProject(e.target.value)}>
          <option value="">{t("allProjects")}</option>
          {projects.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
        <select aria-label={t("filter")} value={filter} onChange={e => setFilter(e.target.value)}>
          {["", "decision", "invite", "snoozed"].map(value => <option value={value} key={value}>{t(value || "seeAll")}</option>)}
          <option value="approval">{t("state.approval")}</option>
          <option value="queued">{t("briefReview.status.queued")}</option>
          <option value="records">{t("records")}</option>
          <option value="unseen">{t("unseen")}</option>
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
        {visible.map(card => card.tone === "approval" && card.session
          ? (
              <div className="cc-tile-item" key={card.id}>
                <button className="cc-panel cc-tile" data-tone={card.tone} type="button" data-brief-key={card.briefKey} onClick={card.open}>
                  <span className="cc-card-head">
                    <BriefState tone={card.tone} />
                    <small dir="auto">{[card.pinned && t("pinned"), projects.find(p => p.id === card.projectId)?.name].filter(Boolean).join(" · ")}</small>
                  </span>
                  <b dir="auto" title={card.title}>{card.title}</b>
                  <span dir="auto" className="cc-excerpt">{card.body}</span>
                </button>
                <ApprovalActions desk={desk} session={card.session} />
              </div>
            )
          : (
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
  const { sessions, entries } = board.snapshot;
  const active = sessions.filter(item => priority(item) !== -1).sort((a, b) => priority(a) - priority(b));
  const previous = previousWork(entries);
  const controlled = entries.filter(item => board.snapshot.workControl && item.kind === "work" && item.runId && item.sessionId && (item.control?.active || item.control?.pending || item.control?.paused));
  const outstanding = entries.filter(item => item.kind === "work" && !controlled.includes(item) && !previous.has(item.id) && ["unknown", "pending", "rework", "failed", "accepted", "delivered"].includes(item.status));
  return (
    <>
      <div className="cc-heading cc-row">
        <h1>{t("activity")}</h1>
        <DecisionLink desk={desk} />
        <button type="button" className="cc-sub cc-end" onClick={() => go({ kind: "receipts" })}>{t("receipts")}</button>
      </div>
      {controlled.map(entry => <WorkControl key={entry.id} desk={desk} entry={entry} card />)}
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
