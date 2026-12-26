import type { CouncilSession } from "@future-os/remote-protocol";
import type { Desk, Question, Tab } from "./navigation";
import { councilBriefOrder } from "@future-os/remote-protocol";
import { Activity, ArrowRight, ChevronRight, FileText, Layers, LayoutGrid, Package, ShieldAlert, ShieldCheck, SquareChartGantt } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { DutyList } from "./Duties";
import { PracticeBriefs, ProjectInvite } from "./GettingStarted";
import { attention, delivered, invitation, needsReview, owner, questionFor, questionKey } from "./navigation";
import { Row } from "./Shared";

// Decorative contour lines are static; regenerating them on each poll or keypress is costly.
const ridges = Array.from({ length: 36 }, (_, i) => {
  const layer = Math.floor(i / 12);
  const row = i % 12;
  const peaks = [[224, 414, 513], [284, 465, 564], [165, 361, 553]][layer]!;
  return Array.from({ length: 161 }, (_, j) => {
    const x = j * 4;
    const height = peaks.reduce((sum, peak, n) => sum + (n === layer || n === 1 - layer ? 48 : 21) * Math.exp(-(((x - peak) / (n === 1 ? 52 : 76)) ** 2)), 0);
    const y = 128 + 7 * layer + row * 1.45 - height * (1 - row / 16) + 4 * Math.sin(x / 17 + layer + row / 7) + Math.cos(x / 6 + row / 6);
    return `${j ? "L" : "M"}${x} ${y.toFixed(1)}`;
  }).join("");
});

export function Landscape() {
  return (
    <svg viewBox="0 0 640 180" aria-hidden="true" className="cc-landscape">
      <circle cx="464" cy="65" r="29" fill="var(--cc-vermilion)" opacity="0.77" />
      <g stroke="currentColor" fill="none" strokeWidth="0.85" opacity="0.36">
        {ridges.map(d => <path key={d} d={d} />)}
      </g>
      <path stroke="currentColor" fill="none" strokeWidth="1.8" d="M302 62q7-2 11 3 2-6 10-7M331 45q6-1 9 3 1-5 8-6M352 64q4-1 7 2 2-4 7-4" />
      <path fill="currentColor" d="M394 146h37l-6 4h-25zM410 142l7-18v18zM419 129l8 13h-8z" />
    </svg>
  );
}

function QuestionCard({ item, desk }: { item: Question; desk: Desk }) {
  const { t, i18n } = useTranslation("council");
  const { question } = item;
  const invite = invitation(item);
  return (
    <button type="button" className="cc-panel cc-task" onClick={() => desk.go({ kind: "review", questions: [item] })}>
      <span className="cc-grow">
        <span className="cc-row">
          <span className={invite ? "cc-pill cc-hot" : "cc-pill"}>{t(invite ? "invite" : "decision")}</span>
          <small>{item.project?.name ?? item.title}</small>
          {item.context.dueMs && <small className="cc-warn">{t("due", { time: formatDateTime(new Date(item.context.dueMs).toISOString(), i18n.language) })}</small>}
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
  return questions.sort((a, b) => councilBriefOrder(a.context.dueMs, invitation(a), b.context.dueMs, invitation(b)));
}

export function Today({ desk, navigate }: { desk: Desk; navigate: (tab: Tab) => void }) {
  const { t, i18n } = useTranslation("council");
  const { board, go } = desk;
  const { sessions, entries, duties } = board.snapshot;
  const allQuestions = questionsFor(desk);
  const questions = allQuestions.filter(item => !item.reminder);
  const deferred = allQuestions.length - questions.length;
  const previous = new Set(entries.filter(e => e.kind === "work" && e.runId && e.sourceId).map(e => e.sourceId));
  const review = entries.filter(item => !item.seen && !item.folded && !previous.has(item.sourceId) && needsReview(item, entries));
  const approvals = sessions.filter(item => item.status === "approval");
  const inviteCount = questions.filter(invitation).length;
  const outputs = entries.filter(item => delivered(item) && !item.folded && (!item.seen || item.pinned));
  const active = duties.filter(d => d.state === "active" || d.state === "expired").sort((a, b) => Number(attention(b)) - Number(attention(a)));
  const gaps = active.filter(attention).length;
  const offline = !!board.problem || !board.snapshot.agentAvailable || board.peer?.agentAvailable === false;
  const headline = board.snapshot.partial ? "partial" : offline ? "uncertain" : approvals.length ? "permission" : !questions.length && deferred ? "deferred" : questions.length > inviteCount ? "decide" : inviteCount ? "create" : outputs.length ? "ready" : gaps ? "gap" : "quiet";
  const date = new Intl.DateTimeFormat(i18n.language, { month: "long", day: "numeric", weekday: "long" });
  return (
    <>
      <div className="cc-hero">
        <Landscape />
        <div>
          <small>{date.format(board.at)}</small>
          <h1>{t(`headline.${headline}`)}</h1>
          <div className="cc-row cc-summary">
            {questions.length > inviteCount && <button type="button" onClick={() => go({ kind: "review", questions: questions.filter(item => !invitation(item)) })}>{t("decisionCount", { n: questions.length - inviteCount })}</button>}
            {!!inviteCount && <button type="button" onClick={() => go({ kind: "review", questions: questions.filter(invitation) })}>{t("inviteCount", { n: inviteCount })}</button>}
            {!!approvals.length && <button type="button" onClick={() => navigate("activity")}>{t("approvalCount", { n: approvals.length })}</button>}
            {!!deferred && <button type="button" onClick={() => navigate("all")}>{t("deferred", { n: deferred })}</button>}
            {!!gaps && <button type="button" className="cc-warn" onClick={() => go({ kind: "duties" })}>{t("gapCount", { n: gaps })}</button>}
            {!board.snapshot.partial && !allQuestions.length && !approvals.length && !gaps && <span>{t(offline ? "draftOnly" : "quietHint")}</span>}
          </div>
        </div>
      </div>
      <div className="cc-board">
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
            {!!questions.length && (
              <button type="button" className="cc-link" onClick={() => go({ kind: "review", questions })}>
                {t("focus")}
                <ArrowRight size={15} />
              </button>
            )}
          </div>
          {approvals.slice(0, 1).map(item => (
            <button type="button" key={item.id} className="cc-panel cc-pad cc-row cc-approval" onClick={() => go({ kind: "session", id: item.id })}>
              <ShieldAlert size={20} />
              {t("state.approval")}
              <b className="cc-grow">{item.title}</b>
              <ChevronRight size={16} />
            </button>
          ))}
          {questions.slice(0, 2).map(item => <QuestionCard key={questionKey(item)} item={item} desk={desk} />)}
          {!allQuestions.length && !approvals.length && !review.length && !outputs.length && (offline
            ? <div className="cc-panel cc-pad"><p>{t("agentOffline")}</p></div>
            : <PracticeBriefs book={board.book} />)}
          {questions.length > 2 && <button className="cc-link" type="button" onClick={() => navigate("all")}>{t("more", { n: questions.length - 2 })}</button>}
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

export function All({ desk, navigate }: { desk: Desk; navigate: (tab: Tab) => void }) {
  const { t } = useTranslation("council");
  const { board, go } = desk;
  const [query, setQuery] = useState("");
  const [project, setProject] = useState("");
  const [filter, setFilter] = useState("");
  const { entries, sessions, projects } = board.snapshot;
  const cards = [
    ...sessions.map((session) => {
      const item = questionFor(board, session);
      const title = item?.question.title ?? session.title;
      const state = item ? [t(invitation(item) ? "invite" : "decision"), item.reminder && t("snoozed")].filter(Boolean).join(" · ") : t(`state.${session.status}`);
      return {
        id: `session:${session.id}`,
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
      <div className="cc-grid">
        {visible.map(card => (
          <button className="cc-panel cc-tile" type="button" key={card.id} onClick={card.open}>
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
