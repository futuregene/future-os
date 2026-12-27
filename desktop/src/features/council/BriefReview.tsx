import type { CouncilBriefReview } from "@future-os/remote-protocol";
import type { Question } from "./navigation";
import type { Board, Council } from "./useCouncil";
import { useTranslation } from "react-i18next";

export function ReviewResult({ council, review }: { council: Council; review: CouncilBriefReview }) {
  const { t } = useTranslation("council");
  const { id, model, status, label, reason } = review;
  const stop = { op: "stopReview", id } as const;
  // The record, not the current policy, tells us what the original assignment authorized.
  const execution = review.execute && (status === "queued" || status === "sent");
  const settled = status === "sent" || status === "answered";
  const explanation = (
    <>
      {reason && <p dir="auto">{reason}</p>}
      {review.basis && <small dir="auto">{t("reflection.basis", { basis: review.basis })}</small>}
    </>
  );
  return (
    <>
      <div className="cc-row">
        <strong>{t(execution ? `briefReview.execution.${status}` : `briefReview.status.${status}`)}</strong>
        {!settled && <small className="cc-grow">{model}</small>}
        {(status === "checking" || status === "queued") && (
          <button type="button" className="cc-sub" disabled={!council.writable || council.locked(stop)} onClick={() => void council.mutate(stop)}>
            {t(status === "queued" ? "briefReview.stop" : "briefReview.cancel")}
          </button>
        )}
      </div>
      {label && <b dir="auto">{t(execution ? `briefReview.execution.${status}Choice` : "briefReview.suggestion", { label })}</b>}
      {settled
        ? (
            <details>
              <summary>{t("reflection.reviewDetails")}</summary>
              <small>{model}</small>
              {explanation}
            </details>
          )
        : explanation}
      {status === "queued" && <small className="cc-warn">{t(execution ? "briefReview.execution.wait" : "briefReview.wait")}</small>}
    </>
  );
}

export function BriefReview({ board, item, locked, apply }: { board: Board; item: Question; locked: boolean; apply: (id: string) => void }) {
  const { t } = useTranslation("council");
  const { question } = item;
  const review = board.snapshot.briefReviews?.find(r => r.sessionId === item.id && r.questionId === question.id && r.projectId === item.project?.id);
  if (!review || question.mode !== "single")
    return null;
  // Only a unique, still-visible choice can be copied into the user's draft.
  const options = question.options.filter(option => option.id === review.selectedId);
  const choice = options[0];
  return (
    <section className="cc-review-result" aria-label={t("briefReview.title")}>
      <ReviewResult council={board} review={review} />
      {choice && options.length === 1 && (!review.label || review.label === choice.label) && ["draft", "queued", "stopped"].includes(review.status) && !(review.execute && review.status === "queued") && (
        <button type="button" className="cc-link" disabled={locked} onClick={() => apply(choice.id)}>{t("briefReview.apply", { label: choice.label })}</button>
      )}
    </section>
  );
}
