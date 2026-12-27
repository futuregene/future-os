import type { CouncilBriefReview, CouncilReviewPolicy } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { ReviewResult } from "./BriefReview";
import { Confirm } from "./Shared";

function HistoryItem({ council, review }: { council: Council; review: CouncilBriefReview }) {
  const { t, i18n } = useTranslation("council");
  const project = council.snapshot!.projects.find(p => p.id === review.projectId);
  return (
    <article className="cc-review-result">
      <small>{[project?.name ?? review.projectId, formatDateTime(new Date(review.updatedAtMs).toISOString(), i18n.language)].join(" · ")}</small>
      <h3 dir="auto">{review.title}</h3>
      <ReviewResult council={council} review={review} />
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
        </div>
      )}
    </article>
  );
}

// Keep the picker aligned with the host's reviewer::critic::allowed_model.
function reviewModel(model: string) {
  const id = model.slice("future/".length);
  return model.startsWith("future/") && /^[\w.-]{1,96}$/.test(id)
    && !id.toLowerCase().split(/[-._]/).some(part => ["", "cli", "decider", "systemone"].includes(part));
}

function ReviewForm({ council, policy }: { council: Council; policy: CouncilReviewPolicy }) {
  const { t } = useTranslation("council");
  const { projects, models } = council.snapshot!;
  const active = projects.filter(p => !p.paused);
  const available = [...new Set(models.filter(reviewModel))];
  const astra = "future/gpt-6.3-astra";
  const [mode, setMode] = useState(policy.mode);
  const [projectId, setProjectId] = useState(policy.projectId);
  const [model, setModel] = useState(policy.model || (available.includes(astra) ? astra : available[0] ?? ""));
  const [limit, setLimit] = useState(String(policy.dailyLimit));
  const [learn, setLearn] = useState(policy.learn);
  const dailyLimit = Number(limit);
  const valid = Number.isInteger(dailyLimit) && dailyLimit >= 1 && dailyLimit <= 30;
  const project = active.find(p => p.id === projectId);
  const change = { op: "setReviewPolicy", revision: policy.revision, mode, projectId, model, dailyLimit, learn } as const;
  const dirty = mode !== policy.mode || projectId !== policy.projectId || model !== policy.model || dailyLimit !== policy.dailyLimit || learn !== policy.learn;
  const disabled = !council.writable || council.locked(change);
  const execute = mode === "execute";
  return (
    <div className="cc-stack cc-review-form">
      <label>
        {t("briefReview.mode")}
        <select value={mode} onChange={event => setMode(event.target.value as CouncilReviewPolicy["mode"])}>
          {(["off", "draft", "auto", "execute"] as const).map(value => <option key={value} value={value}>{t(`briefReview.modes.${value}`)}</option>)}
        </select>
      </label>
      {execute && <strong className="cc-warn">{t("briefReview.executeWarning")}</strong>}
      <small>{t("briefReview.scope")}</small>
      {policy.mode !== "off" && <small>{t("briefReview.changes")}</small>}
      {mode === "off"
        ? policy.mode !== "off" && (
          <button type="button" className="cc-sub" disabled={disabled} onClick={() => void council.mutate({ op: "setReviewPolicy", mode, revision: policy.revision, projectId: "", model: "", dailyLimit: policy.dailyLimit, learn: false })}>{t("briefReview.disable")}</button>
        )
        : (
            <>
              <div className="cc-model-grid">
                <label>
                  {t("project")}
                  <select value={project ? projectId : ""} onChange={event => setProjectId(event.target.value)}>
                    <option value="">{t(active.length ? "briefReview.choose" : "briefReview.noProject")}</option>
                    {active.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
                  </select>
                </label>
                <label>
                  {t("briefReview.model")}
                  <select value={available.includes(model) ? model : ""} onChange={event => setModel(event.target.value)}>
                    <option value="">{t(available.length ? "briefReview.chooseModel" : "briefReview.noModel")}</option>
                    {available.map(id => <option key={id} value={id}>{id}</option>)}
                  </select>
                </label>
                <label>
                  {t("briefReview.limit")}
                  <input type="number" min={1} max={30} step={1} value={limit} aria-invalid={!valid} onChange={event => setLimit(event.target.value)} />
                </label>
                <label className="cc-review-learn">
                  <input type="checkbox" checked={learn} onChange={event => setLearn(event.target.checked)} />
                  {t("briefReview.learn")}
                </label>
              </div>
              <small>{t("briefReview.learning")}</small>
              <div className="cc-context">
                <p>{t(`briefReview.${mode}`)}</p>
                <small>{t("briefReview.data")}</small>
                {execute && <small>{t("briefReview.executeData")}</small>}
                <small>{t("briefReview.cost")}</small>
              </div>
              <Confirm
                key={JSON.stringify([change, project?.name])}
                label={t("briefReview.save")}
                detail={[council.host, project?.name, model, t(`briefReview.modes.${mode}`), t("briefReview.cap", { n: dailyLimit }), t(learn ? "briefReview.learn" : "briefReview.noLearn"), execute && t("briefReview.executeConsent")].filter(Boolean).join(" · ")}
                disabled={disabled || !dirty || !project || !available.includes(model) || !valid}
                onConfirm={() => void council.mutate(change)}
              />
            </>
          )}
    </div>
  );
}

export function ReviewSettings({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { reviewPolicy, briefReviews, projects } = council.snapshot!;
  const policy = reviewPolicy!;
  const project = projects.find(p => p.id === policy.projectId);
  return (
    <details className="cc-advanced cc-review-settings">
      <summary>{[t("briefReview.title"), t(`briefReview.modes.${policy.mode}`), policy.mode === "off" ? t("briefReview.discover") : project?.name ?? policy.projectId].join(" · ")}</summary>
      <div className="cc-stack">
        {policy.mode !== "off" && <small>{[policy.model, t("briefReview.usage", { today: policy.today, limit: policy.dailyLimit }), policy.learn && t("briefReview.examples", { n: policy.examples })].filter(Boolean).join(" · ")}</small>}
        <ReviewForm key={policy.revision} council={council} policy={policy} />
        {!!briefReviews?.length && (
          <details className="cc-review-history">
            <summary>{t("briefReview.history", { n: briefReviews.length })}</summary>
            <small>{t("briefReview.feedback")}</small>
            {briefReviews.map(review => <HistoryItem key={review.id} council={council} review={review} />)}
          </details>
        )}
      </div>
    </details>
  );
}
