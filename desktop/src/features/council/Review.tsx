import type { Desk, Question } from "./navigation";
import { ArrowRight, Check, MessageSquareText } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { Estimate } from "./Estimate";
import { invitation, questionFor, questionKey } from "./navigation";
import { useCouncilDraft } from "./useCouncil";

type Progress = "later" | "snoozed" | "accepted" | "pending";

function Decision({ desk, item, next, advance }: { desk: Desk; item: Question; next: boolean; advance: (progress: Progress) => void }) {
  const { board } = desk;
  const { t, i18n } = useTranslation("council");
  const { question, project } = item;
  const focusRef = useRef<HTMLHeadingElement>(null);
  const key = questionKey(item);
  const [draft, update] = useCouncilDraft(board, key, { selectedIds: [] as string[], text: "" });
  const current = board.snapshot.sessions.find(session => session.id === item.id);
  const fresh = current && questionFor(board, current);
  const stale = !fresh || questionKey(fresh) !== key;
  const answer = { op: "answer" as const, sessionId: item.id, questionId: question.id, ...draft };
  const reminder = { op: "snooze" as const, sessionId: item.id, questionId: question.id, untilMs: 0 };
  const locked = stale || fresh?.project?.paused || board.locked(answer) || board.locked(reminder) || board.busy;
  const pick = (id: string) => {
    const ids = draft.selectedIds;
    const selectedIds = ids.includes(id) ? ids.filter(value => value !== id) : question.mode === "multi" ? [...ids, id] : [id];
    update({ ...draft, selectedIds });
  };
  const selected = question.options.filter(option => draft.selectedIds.includes(option.id)).map(option => option.label);
  useLayoutEffect(() => {
    focusRef.current?.focus();
  }, []);

  async function snooze(untilMs: number) {
    const receipt = await board.mutate({ ...reminder, untilMs, kind: invitation(fresh ?? item) ? "invitation" : "decision", dueMs: fresh?.reminder?.dueMs });
    if (receipt?.status === "saved" && untilMs)
      advance("snoozed");
  }

  async function send() {
    const receipt = await board.mutate(answer, key);
    if (!receipt || receipt.status === "rejected")
      return;
    advance(receipt.status === "accepted" ? "accepted" : "pending");
  }

  return (
    <>
      <div className="cc-scroll">
        <article className="cc-wrap cc-tight cc-panel cc-detail cc-stack">
          <div className="cc-row">
            <span className="cc-pill">{t(invitation(item) ? "invite" : "decision")}</span>
            <small>{project?.name ?? item.title}</small>
            <button className="cc-end" type="button" disabled={!!board.problem} onClick={() => desk.conversation(item.id)}>
              <MessageSquareText size={16} />
              {t("conversation")}
            </button>
          </div>
          <h1 tabIndex={-1} ref={focusRef}>{question.title}</h1>
          <p>{question.context || item.summary}</p>
          {!stale && question.brief && <Estimate question={question} />}
          {project?.brief && (
            <details>
              <summary>{t("brief")}</summary>
              <p>{project.brief}</p>
            </details>
          )}
          {stale && (
            <p role="alert" className="cc-warn">
              {t("staleQuestion")}
              {fresh && ` · ${fresh.question.title}`}
            </p>
          )}
          <small>{t(question.mode === "multi" ? "multi" : "single")}</small>
          <div className="cc-options">
            {question.options.map((option) => {
              const picked = draft.selectedIds.includes(option.id);
              return (
                <button key={option.id} className="cc-option" type="button" disabled={locked} aria-pressed={picked} onClick={() => pick(option.id)}>
                  <span className="cc-grow">
                    <b>{option.label}</b>
                    {option.note && <small>{option.note}</small>}
                  </span>
                  {picked && <Check size={20} />}
                </button>
              );
            })}
          </div>
          <textarea aria-label={t("supplement")} placeholder={t("supplement")} rows={3} disabled={locked} value={draft.text} onChange={e => update({ ...draft, text: e.target.value })} />
          <small>{t("answerHint")}</small>
          <div className="cc-row">
            {!stale && fresh?.reminder
              ? (
                  <>
                    <small>{t("remindAt", { time: formatDateTime(new Date(fresh.reminder.untilMs).toISOString(), i18n.language) })}</small>
                    <button type="button" disabled={locked || !board.canSend} onClick={() => void snooze(0)}>{t("unsnooze")}</button>
                  </>
                )
              : <button type="button" className="cc-sub" disabled={locked || !board.canSend} onClick={() => void snooze(Date.now() + 3600000)}>{t("snooze")}</button>}
          </div>
        </article>
      </div>
      <footer className="cc-answer">
        <div className="cc-wrap cc-tight cc-row">
          <div className="cc-grow">
            <b>{selected.join(" · ") || t("unselected")}</b>
            <small>{[board.host, project?.name, item.title].filter(Boolean).join(" · ")}</small>
          </div>
          <button type="button" disabled={board.busy} onClick={() => advance("later")}>{t("later")}</button>
          <button type="button" className="cc-primary" disabled={locked || !board.canSend || selected.length === 0} onClick={() => void send()}>
            {t(next ? "sendNext" : "sendAnswer")}
            <ArrowRight size={16} />
          </button>
        </div>
      </footer>
    </>
  );
}

/** The set and its order are frozen when the reader starts the batch. */
export function Review({ desk, questions }: { desk: Desk; questions: Question[] }) {
  const { t } = useTranslation("council");
  const [done, setDone] = useState<Progress[]>([]);
  const item = questions[done.length];
  if (!item) {
    return (
      <div className="cc-wrap cc-tight cc-panel cc-detail cc-stack">
        <h1>{t("batchEnd")}</h1>
        <p>{t("summary", { accepted: done.filter(s => s === "accepted").length, pending: done.filter(s => s === "pending").length, later: done.filter(s => s === "later").length })}</p>
        {done.includes("snoozed") && <p>{t("deferred", { n: done.filter(s => s === "snoozed").length })}</p>}
        <button type="button" className="cc-primary" onClick={desk.back}>{t("back")}</button>
      </div>
    );
  }
  return <Decision key={questionKey(item)} desk={desk} item={item} next={done.length + 1 < questions.length} advance={result => setDone([...done, result])} />;
}
