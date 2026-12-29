import type { Desk, Question } from "./navigation";
import { councilPick } from "@future-os/remote-protocol";
import { ArrowRight, Check, Quote } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { BriefReview } from "./BriefReview";
import { BriefState } from "./BriefState";
import { Estimate } from "./Estimate";
import { questionFor, questionKey, questionTone } from "./navigation";
import { Fact, SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

type Progress = "later" | "snoozed" | "accepted" | "pending";

function Decision({ desk, item, position, total, advance }: { desk: Desk; item: Question; position: number; total: number; advance: (progress: Progress) => void }) {
  const { board } = desk;
  const { t, i18n } = useTranslation("council");
  const { question, context } = item;
  const { goal, brief, request, accept, sourceTitle, phase, projectName } = context;
  const background = context.background || (!question.context && !request && item.summary);
  const next = position < total;
  const focusRef = useRef<HTMLHeadingElement>(null);
  const key = questionKey(item);
  const [draft, update] = useCouncilDraft(board, key, { selectedIds: [] as string[], text: "" });
  const current = board.snapshot.sessions.find(session => session.id === item.id);
  const fresh = current && questionFor(board, current);
  const stale = !fresh || questionKey(fresh) !== key || fresh.runId !== item.runId || board.snapshot.sessions.filter(s => s.id === item.id).length !== 1;
  const source = board.snapshot.chat?.messages.find(message => message.cards?.some(card => card.kind === "brief" && card.id === question.id && card.sessionId === item.id && (!card.runId || card.runId === item.runId)));
  const execution = board.snapshot.briefReviews?.find(r => r.execute && r.sessionId === item.id && r.questionId === question.id && r.projectId === item.project?.id);
  const queued = !stale && execution?.status === "queued";
  const handedOff = execution?.status === "sent";
  const due = fresh?.context.dueMs;
  const canSnooze = !due || due > (board.at ?? 0) + 3600000;
  const answer = { op: "answer" as const, sessionId: item.id, questionId: question.id, ...draft };
  // The batch freezes the displayed question, not its current reminder policy.
  const reminder = { op: "snooze" as const, sessionId: item.id, questionId: question.id, untilMs: 0, kind: fresh?.context.kind, dueMs: due };
  const locked = stale || fresh?.project?.paused || board.locked(answer) || board.locked(reminder) || board.busy;
  const pick = (id: string) => {
    const selectedIds = councilPick(question, draft.selectedIds, id);
    update({ ...draft, selectedIds });
  };
  const selected = question.options.filter(option => draft.selectedIds.includes(option.id)).map(option => option.label);
  useLayoutEffect(() => {
    focusRef.current?.focus({ preventScroll: true });
  }, []);

  async function snooze(untilMs: number) {
    const receipt = await board.mutate({ ...reminder, untilMs });
    if (receipt?.status === "saved" && untilMs)
      advance("snoozed");
  }

  async function send() {
    const receipt = await board.mutate(answer, key);
    if (!receipt || receipt.status === "rejected")
      return;
    advance(receipt.status === "accepted" ? "accepted" : "pending");
  }

  if (handedOff) {
    return (
      <article className="cc-wrap cc-tight cc-panel cc-detail cc-stack cc-brief">
        <h1 dir="auto">{question.title}</h1>
        <strong role="status">{t("briefReview.execution.sent")}</strong>
        {execution.label && <p>{t("briefReview.execution.sentChoice", { label: execution.label })}</p>}
        <SourceLink desk={desk} sessionId={item.id} />
        <button type="button" className="cc-primary" onClick={() => advance("accepted")}>{t("briefReview.execution.continue")}</button>
      </article>
    );
  }

  return (
    <>
      <div className="cc-scroll">
        <article className="cc-wrap cc-tight cc-panel cc-detail cc-stack cc-brief">
          <div className="cc-row cc-byline">
            <BriefState tone={questionTone(board, fresh ?? item)} />
            <small className="cc-grow">{[projectName || sourceTitle, phase && t(phase), total > 1 && t("position", { position, total })].filter(Boolean).join(" · ")}</small>
            {desk.quote && source && !stale && (
              <button type="button" className="cc-link" onClick={() => desk.quote?.(source)}>
                <Quote size={15} />
                {t("chat.discuss")}
              </button>
            )}
            <SourceLink desk={desk} sessionId={item.id} />
          </div>
          <div>
            <h1 tabIndex={-1} ref={focusRef} dir="auto">{question.title}</h1>
            {question.context && <p className="cc-lead" dir="auto">{question.context}</p>}
            {!stale && due && <small className="cc-warn">{t("due", { time: formatDateTime(new Date(due).toISOString(), i18n.language) })}</small>}
          </div>
          {(background || request || accept || goal || brief) && (
            <section className="cc-context" aria-label={t("background")}>
              <Fact label={t("request")} text={request} />
              <Fact label={t("background")} text={background || undefined} />
              <Fact label={t("accept")} text={accept} />
              {(goal || brief) && (
                <details>
                  <summary>{t("brief")}</summary>
                  <Fact label={t("goal")} text={goal} />
                  {brief && <p>{brief}</p>}
                </details>
              )}
            </section>
          )}
          {!stale && board.snapshot.reviewPolicy && <BriefReview board={board} item={item} locked={locked} apply={id => update({ ...draft, selectedIds: [id] })} />}
          {!stale && question.brief && <Estimate question={question} />}
          {stale && (
            <p role="alert" className="cc-warn">
              {t("staleQuestion")}
              {fresh && ` · ${fresh.question.title}`}
            </p>
          )}
          <div className="cc-row">
            <h2>{t("compare")}</h2>
            <small>{t(question.mode === "multi" ? "multi" : "single")}</small>
          </div>
          <div className="cc-options" role="group" aria-label={question.title}>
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
          <textarea aria-label={t("supplement")} placeholder={t("supplement")} rows={2} readOnly={locked} value={draft.text} onChange={e => update({ ...draft, text: e.target.value })} />
          <div className="cc-row">
            {!stale && fresh?.reminder
              ? (
                  <>
                    <small>{t("remindAt", { time: formatDateTime(new Date(fresh.reminder.untilMs).toISOString(), i18n.language) })}</small>
                    <button type="button" disabled={locked || !board.canSend} onClick={() => void snooze(0)}>{t("unsnooze")}</button>
                  </>
                )
              : <button type="button" className="cc-sub" disabled={locked || !board.canSend || !canSnooze} onClick={() => void snooze(Date.now() + 3600000)}>{t("snooze")}</button>}
          </div>
        </article>
      </div>
      <footer className="cc-answer">
        <div className="cc-wrap cc-tight cc-row">
          <div className="cc-grow">
            <b>{selected.join(" · ") || t(queued ? "briefReview.execution.pending" : "unselected")}</b>
            <small>{[board.host, projectName !== sourceTitle && projectName, sourceTitle].filter(Boolean).join(" · ")}</small>
            <small>{t("answerHint")}</small>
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
    const counts = (["accepted", "pending", "later", "snoozed"] as const).map((status) => {
      const n = done.filter(result => result === status).length;
      return n ? t(status === "snoozed" ? "deferred" : `summary.${status}`, { n }) : null;
    });
    return (
      <div className="cc-wrap cc-tight cc-panel cc-detail cc-stack">
        <h1>{t("batchEnd")}</h1>
        <div role="status">
          <strong>{counts.filter(Boolean).join(" · ")}</strong>
          <p>{t(done.includes("pending") ? "checkDelivery" : done.includes("accepted") ? "checkProgress" : "reviewLater")}</p>
        </div>
        <button type="button" className="cc-primary" onClick={desk.back}>{t("backPrevious")}</button>
      </div>
    );
  }
  return <Decision key={questionKey(item)} desk={desk} item={item} position={done.length + 1} total={questions.length} advance={result => setDone([...done, result])} />;
}
