import type { CouncilBriefReview, CouncilEntry, CouncilMutation, CouncilSession } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import type { Council } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { ReviewResult } from "./BriefReview";
import { Confirm, SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

function categoryKey(category: string) {
  return `reflection.category.${["length", "layout", "order", "format", "prototype"].includes(category) ? category : "other"}`;
}

export function Insights({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { projects, reviewPolicy } = council.snapshot!;
  const rows = reviewPolicy?.insights?.map((row) => {
    const project = projects.find(p => p.id === row.projectId);
    return (
      <div key={JSON.stringify([row.projectId, row.category])} className="cc-context">
        <b>{[project?.name ?? row.projectId, t(categoryKey(row.category)), row.ask && t("reflection.asking")].filter(Boolean).join(" · ")}</b>
        <small>{t("reflection.counts", { compared: row.compared, agreed: row.agreed, repeated: row.repeated })}</small>
      </div>
    );
  });
  return rows?.length
    ? (
        <details className="cc-insights">
          <summary>{t("reflection.comparisons")}</summary>
          <div className="cc-stack">{rows}</div>
        </details>
      )
    : null;
}

// Correct a decision only in the exact concluded conversation. An active run
// uses its own controls instead; neither path silently re-targets on refresh.
function Correction({ desk, entry, session }: { desk: Desk; entry: CouncilEntry; session: CouncilSession }) {
  const { board } = desk;
  const { t } = useTranslation("council");
  const [stamp, setStamp] = useState<string>();
  const key = JSON.stringify(["correction", entry.projectId, entry.id, entry.revision, entry.runId, session.id, stamp]);
  const [text, update] = useCouncilDraft(board, key, "");
  const stale = stamp !== session.submitStamp;
  const change: CouncilMutation = { op: "submit", sessionId: session.id, sessionStamp: stamp, projectId: entry.projectId, text, accept: "", intent: "explore", involvement: "lead", phase: "review" };
  if (!stamp)
    return <button type="button" className="cc-link" onClick={() => setStamp(session.submitStamp)}>{t("reflection.correct")}</button>;
  return (
    <div className="cc-work-confirm">
      <b>{[board.host, session.title, t("steer.noTools")].join(" · ")}</b>
      <textarea rows={3} aria-label={t("reflection.correct")} value={text} disabled={board.busy || stale} onChange={event => update(event.target.value)} />
      {stale && <small role="alert">{t("conflict")}</small>}
      <div className="cc-row">
        <Confirm
          key={text}
          label={t("reflection.send")}
          detail={t("reflection.correctHint", { title: session.title })}
          disabled={stale || !text.trim() || !board.canSend || board.locked(change)}
          onConfirm={async () => {
            if ((await board.mutate(change, key))?.status === "accepted")
              setStamp(undefined);
          }}
        />
        <button type="button" onClick={() => setStamp(undefined)}>{t("back")}</button>
      </div>
    </div>
  );
}

function DecisionSource({ desk, review }: { desk: Desk; review: CouncilBriefReview }) {
  const { t } = useTranslation("council");
  const { sessions, projects, entries, workControl } = desk.board.snapshot;
  const matches = sessions.filter(s => s.id === review.sessionId);
  const owners = projects.filter(p => p.sessionIds.includes(review.sessionId));
  if (matches.length !== 1 || owners.length !== 1 || owners[0]!.id !== review.projectId)
    return null;
  const session = matches[0]!;
  const work = entries.filter(item => item.id === (review.nextWorkId ?? review.workId));
  const entry = work.length === 1 && work[0]!.kind === "work" && work[0]!.sessionId === session.id && work[0]!.projectId === review.projectId ? work[0] : undefined;
  return (
    <>
      <div className="cc-row">
        <SourceLink desk={desk} sessionId={session.id} />
        {entry && <button type="button" className="cc-link" onClick={() => desk.go({ kind: "entry", entry })}>{t("reflection.work", { title: entry.title })}</button>}
      </div>
      {workControl && entry?.control && !entry.control.active && !entry.control.pending && !entry.control.paused && entry.runId && session.runId === entry.runId && session.submitStamp && !owners[0]!.paused && !session.question && ["completed", "idle"].includes(session.status) && ["sent", "answered"].includes(review.status) && (
        <Correction key={JSON.stringify([entry.id, entry.revision, entry.runId])} desk={desk} entry={entry} session={session} />
      )}
    </>
  );
}

export function HistoryItem({ council, review, desk }: { council: Council; review: CouncilBriefReview; desk?: Desk }) {
  const { t, i18n } = useTranslation("council");
  const project = council.snapshot!.projects.find(p => p.id === review.projectId);
  const preference = { op: "reviewPreference", id: review.id, action: review.preference === "ask" ? "reset" : "ask" } as const;
  return (
    <article className="cc-review-result">
      <small>{[project?.name ?? review.projectId, review.category && t(categoryKey(review.category)), formatDateTime(new Date(review.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
      <h3 dir="auto">{review.title}</h3>
      <ReviewResult council={council} review={review} />
      {review.shadow && <small>{t(`reflection.${review.shadow}`)}</small>}
      {desk && <DecisionSource desk={desk} review={review} />}
      {(review.status === "sent" || review.status === "answered") && (
        <div className="cc-row">
          {(["good", "bad"] as const).map((feedback) => {
            const change = { op: "reviewFeedback", id: review.id, feedback } as const;
            return (
              <button key={feedback} type="button" className="cc-sub" aria-pressed={review.feedback === feedback} disabled={!council.writable || !!review.feedback || council.locked(change)} onClick={() => void council.mutate(change)}>
                {t(`briefReview.${feedback}`)}
              </button>
            );
          })}
          {review.category && project && (
            <Confirm
              key={preference.action}
              label={t(`reflection.${preference.action}`)}
              detail={[council.host, project.name, t(categoryKey(review.category)), t(`reflection.${preference.action}Hint`)].join(" · ")}
              disabled={!council.writable || council.locked(preference)}
              onConfirm={() => void council.mutate(preference)}
            />
          )}
        </div>
      )}
    </article>
  );
}

export function RecentDecisions({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { briefReviews, reviewPolicy } = board.snapshot;
  return (
    <>
      <h1>{t("reflection.recent")}</h1>
      <small>{t(reviewPolicy?.global ? "briefReview.globalFeedback" : "briefReview.feedback")}</small>
      <Insights council={board} />
      {briefReviews?.slice().sort((a, b) => b.updatedAtMs - a.updatedAtMs).map(review => <HistoryItem key={review.id} council={board} review={review} desk={desk} />)}
    </>
  );
}
