import type { CouncilBriefReview, CouncilReviewPolicy } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Switch } from "../../components/ui/Switch";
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

const astra = "future/gpt-6.3-astra";

// An existing project grant stays project-only, even if that project is no
// longer available. Only an unconfigured policy starts with the global offer.
function globalScope(policy: CouncilReviewPolicy) {
  return policy.supportsGlobal === true && !policy.projectId && (policy.global === true || policy.mode === "off");
}

function ReviewForm({ council, policy, quick, onClose }: { council: Council; policy: CouncilReviewPolicy; quick?: "execute" | "off"; onClose?: () => void }) {
  const { t } = useTranslation("council");
  const { projects, models } = council.snapshot!;
  const active = projects.filter(p => !p.paused);
  const available = [...new Set(models.filter(reviewModel))];
  const [mode, setMode] = useState(quick ?? policy.mode);
  const [global, setGlobal] = useState(() => globalScope(policy));
  const [projectId, setProjectId] = useState(policy.projectId);
  const [model, setModel] = useState(policy.model || (available.includes(astra) ? astra : policy.supportsGlobal ? "" : available[0] ?? ""));
  const [limit, setLimit] = useState(String(policy.dailyLimit));
  const [learn, setLearn] = useState(policy.learn);
  const dailyLimit = Number(limit);
  const valid = Number.isInteger(dailyLimit) && dailyLimit >= 1 && dailyLimit <= 30;
  const project = active.find(p => p.id === projectId);
  const scope = global ? t("briefReview.allProjects") : project?.name;
  const change = { op: "setReviewPolicy", revision: policy.revision, mode, ...(global ? { global: true, projectId: "" } : { projectId }), model, dailyLimit, learn } as const;
  const disable = { op: "setReviewPolicy", mode: "off", revision: policy.revision, projectId: "", model: "", dailyLimit: policy.dailyLimit, learn: false } as const;
  const dirty = mode !== policy.mode || global !== !!policy.global || change.projectId !== policy.projectId || model !== policy.model || dailyLimit !== policy.dailyLimit || learn !== policy.learn;
  const disabled = !council.writable || council.locked(change);
  const execute = mode === "execute";
  const blocked = disabled || !dirty || (!global && !project) || !available.includes(model) || !valid;
  const detail = [council.host, scope, model, t(`briefReview.modes.${mode}`), t("briefReview.cap", { n: dailyLimit }), t(learn ? "briefReview.learn" : "briefReview.noLearn"), execute && t("briefReview.executeConsent")].filter(Boolean).join(" · ");
  const stopDetail = [council.host, globalScope(policy) ? t("briefReview.allProjects") : projects.find(p => p.id === policy.projectId)?.name ?? policy.projectId, policy.model].join(" · ");
  const submit = () => {
    onClose?.();
    void council.mutate(mode === "off" ? disable : change);
  };
  return (
    <div className="cc-stack cc-review-form">
      {!quick && (
        <label>
          {t("briefReview.mode")}
          <select value={mode} onChange={event => setMode(event.target.value as CouncilReviewPolicy["mode"])}>
            {(["off", "draft", "auto", "execute"] as const).map(value => <option key={value} value={value}>{t(`briefReview.modes.${value}`)}</option>)}
          </select>
        </label>
      )}
      {execute && <strong className="cc-warn">{t("briefReview.executeWarning")}</strong>}
      {(!quick || execute) && <small>{t(policy.supportsGlobal ? "briefReview.eligibility" : "briefReview.scope")}</small>}
      {policy.mode !== "off" && <small>{t("briefReview.changes")}</small>}
      {mode === "off" && policy.mode !== "off" && !quick && (
        policy.supportsGlobal
          ? <Confirm label={t("briefReview.disable")} detail={stopDetail} disabled={disabled} onConfirm={submit} />
          : <button type="button" className="cc-sub" disabled={disabled} onClick={submit}>{t("briefReview.disable")}</button>
      )}
      {mode !== "off" && (
        <>
          {policy.supportsGlobal && !quick && (
            <label>
              <input type="checkbox" checked={global} onChange={event => setGlobal(event.target.checked)} />
              {t("briefReview.allProjects")}
            </label>
          )}
          <div className={quick && global ? "cc-model-grid cc-solo" : "cc-model-grid"}>
            {!global && (
              <label>
                {t("project")}
                <select disabled={!!quick} value={project ? projectId : ""} onChange={event => setProjectId(event.target.value)}>
                  <option value="">{t(active.length ? "briefReview.choose" : "briefReview.noProject")}</option>
                  {active.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
                </select>
              </label>
            )}
            <label>
              {t("briefReview.model")}
              <select aria-label={t("briefReview.model")} value={available.includes(model) ? model : ""} onChange={event => setModel(event.target.value)}>
                <option value="">{t(available.length ? "briefReview.chooseModel" : "briefReview.noModel")}</option>
                {available.map(id => <option key={id} value={id}>{policy.supportsGlobal && id === astra ? t("briefReview.recommended", { model: id }) : id}</option>)}
              </select>
            </label>
            {!quick && (
              <>
                <label>
                  {t("briefReview.limit")}
                  <input type="number" min={1} max={30} step={1} value={limit} aria-invalid={!valid} onChange={event => setLimit(event.target.value)} />
                </label>
                <label className="cc-review-learn">
                  <input type="checkbox" checked={learn} onChange={event => setLearn(event.target.checked)} />
                  {t("briefReview.learn")}
                </label>
              </>
            )}
          </div>
          {(!quick || learn) && <small>{t("briefReview.learning")}</small>}
          <div className="cc-context">
            <p>{t(`briefReview.${mode}`)}</p>
            <small>{t("briefReview.data")}</small>
            {execute && <small>{t("briefReview.executeData")}</small>}
            <small>{t("briefReview.cost")}</small>
          </div>
          {!quick && <Confirm key={JSON.stringify([change, scope])} label={t("briefReview.save")} detail={detail} disabled={blocked} onConfirm={submit} />}
        </>
      )}
      {quick && (
        <div className="cc-row">
          <strong>{execute ? detail : stopDetail}</strong>
          <button type="button" onClick={onClose}>{t("cancel")}</button>
          <button type="button" className="cc-primary" disabled={execute ? blocked : disabled} onClick={submit}>
            {t("confirm", { label: t(execute ? "briefReview.modes.execute" : "briefReview.disable") })}
          </button>
        </div>
      )}
    </div>
  );
}

export function ReviewSettings({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { reviewPolicy, briefReviews, projects } = council.snapshot!;
  const policy = reviewPolicy!;
  const project = projects.find(p => p.id === policy.projectId);
  const scope = globalScope(policy) ? t("briefReview.allProjects") : project?.name ?? policy.projectId;
  const [quick, setQuick] = useState<"execute" | "off">();
  const { shadow } = policy;
  const options = (
    <div className="cc-stack">
      {policy.mode !== "off" && <small>{[policy.model, t("briefReview.usage", { today: policy.today, limit: policy.dailyLimit }), policy.learn && t("briefReview.examples", { n: policy.examples })].filter(Boolean).join(" · ")}</small>}
      <ReviewForm key={policy.revision} council={council} policy={policy} />
      {policy.supportsGlobal && shadow && (
        <small className="cc-review-shadow">{shadow.compared ? t("briefReview.shadow", shadow) : t("briefReview.noComparisons")}</small>
      )}
      {!!briefReviews?.length && (
        <details className="cc-review-history">
          <summary>{t("briefReview.history", { n: briefReviews.length })}</summary>
          <small>{t(policy.global ? "briefReview.globalFeedback" : "briefReview.feedback")}</small>
          {briefReviews.map(review => <HistoryItem key={review.id} council={council} review={review} />)}
        </details>
      )}
    </div>
  );
  if (!policy.supportsGlobal) {
    return (
      <details className="cc-advanced cc-review-settings">
        <summary>{[t("briefReview.title"), t(`briefReview.modes.${policy.mode}`), policy.mode === "off" ? t("briefReview.discover") : scope].join(" · ")}</summary>
        {options}
      </details>
    );
  }
  const { revision, mode, projectId, model, dailyLimit, learn } = policy;
  return (
    <section className="cc-stack cc-review-settings">
      <div className="cc-row">
        <div className="cc-grow">
          <h3>{t("briefReview.modes.execute")}</h3>
          <small>{mode === "off" ? t("briefReview.quickHint") : [t(`briefReview.modes.${mode}`), scope, model, t("briefReview.cap", { n: dailyLimit })].join(" · ")}</small>
        </div>
        <Switch
          label={t("briefReview.modes.execute")}
          checked={mode === "execute"}
          disabled={!!quick || !council.writable || council.locked({ op: "setReviewPolicy", revision, mode, projectId, model, dailyLimit, learn })}
          onChange={value => setQuick(value ? "execute" : "off")}
        />
      </div>
      {quick
        ? <ReviewForm council={council} policy={policy} quick={quick} onClose={() => setQuick(undefined)} />
        : (
            <details className="cc-review-options">
              <summary>{t("briefReview.options")}</summary>
              {options}
            </details>
          )}
    </section>
  );
}
