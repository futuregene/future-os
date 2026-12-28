import type { CouncilReviewPolicy } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { councilReviewModel } from "@future-os/remote-protocol";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Switch } from "../../components/ui/Switch";
import { HistoryItem, Insights } from "./DecisionHistory";
import { Confirm } from "./Shared";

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
  const { projects, models, autoIntent } = council.snapshot!;
  const active = projects.filter(p => !p.paused);
  const available = [...new Set(models.filter(reviewModel))];
  const [mode, setMode] = useState(quick ?? policy.mode);
  const [global, setGlobal] = useState(() => globalScope(policy));
  const [projectId, setProjectId] = useState(policy.projectId);
  const [model, setModel] = useState(() => {
    if (autoIntent)
      return councilReviewModel(council.snapshot!) ?? "";
    return policy.model || (available.includes(astra) ? astra : policy.supportsGlobal ? "" : available[0] ?? "");
  });
  const [limit, setLimit] = useState(String(policy.dailyLimit));
  const [learn, setLearn] = useState(policy.learn);
  const [semantic, setSemantic] = useState(policy.semantic);
  const dailyLimit = Number(limit);
  const valid = Number.isInteger(dailyLimit) && dailyLimit >= 1 && dailyLimit <= 30;
  const project = active.find(p => p.id === projectId);
  const scope = global ? t("briefReview.allProjects") : project?.name;
  const change = { op: "setReviewPolicy", revision: policy.revision, mode, ...(semantic !== undefined && { semantic }), ...(global ? { global: true, projectId: "" } : { projectId }), model, dailyLimit, learn } as const;
  const disable = { op: "setReviewPolicy", mode: "off", revision: policy.revision, ...(policy.semantic !== undefined && { semantic: false }), projectId: "", model: "", dailyLimit: policy.dailyLimit, learn: false } as const;
  const dirty = mode !== policy.mode || global !== !!policy.global || change.projectId !== policy.projectId || model !== policy.model || dailyLimit !== policy.dailyLimit || learn !== policy.learn || semantic !== policy.semantic;
  const disabled = !council.writable || council.locked(change);
  const execute = mode === "execute";
  const blocked = disabled || !dirty || (!global && !project) || !available.includes(model) || !valid;
  const detail = [council.host, scope, model, t(`briefReview.modes.${mode}`), t("briefReview.cap", { n: dailyLimit }), t(learn ? "briefReview.learn" : "briefReview.noLearn"), semantic && t("reflection.semanticHint"), execute && t("briefReview.executeConsent")].filter(Boolean).join(" · ");
  const stopDetail = [council.host, globalScope(policy) ? t("briefReview.allProjects") : projects.find(p => p.id === policy.projectId)?.name ?? policy.projectId, policy.model].join(" · ");
  const submit = () => {
    onClose?.();
    void council.mutate(mode === "off" ? disable : change);
  };
  return (
    <div className="cc-stack cc-review-form">
      {!quick && !autoIntent && (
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
          {!autoIntent && policy.supportsGlobal && !quick && (
            <label>
              <input type="checkbox" checked={global} onChange={event => setGlobal(event.target.checked)} />
              {t("briefReview.allProjects")}
            </label>
          )}
          {!autoIntent && (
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
                <label>
                  {t("briefReview.limit")}
                  <input type="number" min={1} max={30} step={1} value={limit} aria-invalid={!valid} onChange={event => setLimit(event.target.value)} />
                </label>
              )}
            </div>
          )}
          {!quick && (!autoIntent || policy.learn) && (
            <label className="cc-review-learn">
              <input type="checkbox" checked={learn} onChange={event => setLearn(event.target.checked)} />
              {t("briefReview.learn")}
            </label>
          )}
          {!quick && semantic !== undefined && (!autoIntent || policy.semantic) && (
            <div className="cc-context">
              <label>
                <input className="cc-semantic" type="checkbox" checked={semantic} onChange={event => setSemantic(event.target.checked)} />
                {t("reflection.semantic")}
              </label>
              <small>{t("reflection.semanticHint")}</small>
            </div>
          )}
          {((!quick && !autoIntent) || learn) && <small>{t("briefReview.learning")}</small>}
          <div className="cc-context">
            <p>{t(`briefReview.${mode}`)}</p>
            <small>{t("briefReview.data")}</small>
            {execute && <small>{t("briefReview.executeData")}</small>}
            <small>{t("briefReview.cost")}</small>
          </div>
          {!quick && <Confirm key={JSON.stringify([change, scope, project?.revision])} label={t("briefReview.save")} detail={detail} disabled={blocked} onConfirm={submit} />}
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
  const { reviewPolicy, briefReviews, projects, autoIntent } = council.snapshot!;
  const policy = reviewPolicy!;
  const project = projects.find(p => p.id === policy.projectId);
  const scope = globalScope(policy) ? t("briefReview.allProjects") : project?.name ?? policy.projectId;
  const [quick, setQuick] = useState<"execute" | "off">();
  const [editing, setEditing] = useState(false);
  const { shadow } = policy;
  const options = !autoIntent && (
    <div className="cc-stack">
      {policy.mode !== "off" && <small>{[policy.model, t("briefReview.usage", { today: policy.today, limit: policy.dailyLimit }), policy.learn && t("briefReview.examples", { n: policy.examples })].filter(Boolean).join(" · ")}</small>}
      <ReviewForm key={policy.revision} council={council} policy={policy} />
      {policy.supportsGlobal && shadow && (
        <small className="cc-review-shadow">{shadow.compared ? t("briefReview.shadow", shadow) : t("briefReview.noComparisons")}</small>
      )}
      <Insights council={council} />
      {!!briefReviews?.length && (
        <details className="cc-review-history">
          <summary>{t("briefReview.history", { n: briefReviews.length })}</summary>
          <small>{t(policy.global ? "briefReview.globalFeedback" : "briefReview.feedback")}</small>
          {briefReviews.map(review => <HistoryItem key={review.id} council={council} review={review} />)}
        </details>
      )}
    </div>
  );
  if (!autoIntent && !policy.supportsGlobal) {
    return (
      <details className="cc-advanced cc-review-settings">
        <summary>{[t("briefReview.title"), t(`briefReview.modes.${policy.mode}`), policy.mode === "off" ? t("briefReview.discover") : scope].join(" · ")}</summary>
        {options}
      </details>
    );
  }
  const { revision, mode, projectId, model, dailyLimit, learn } = policy;
  const disabled = !!quick || !council.writable || council.locked({ op: "setReviewPolicy", revision, mode, projectId, model, dailyLimit, learn });
  const unavailable = autoIntent && !councilReviewModel(council.snapshot!);
  const missingScope = autoIntent && mode !== "execute" && !globalScope(policy) && (!project || project.paused);
  return (
    <section className="cc-stack cc-review-settings">
      <div className="cc-row">
        <div className="cc-grow">
          <h3>{t("briefReview.modes.execute")}</h3>
          <small>{mode === "off" ? t("briefReview.quickHint") : [t(`briefReview.modes.${mode}`), scope, model, t("briefReview.cap", { n: dailyLimit })].join(" · ")}</small>
          {autoIntent && !quick && !editing && mode === "off" && scope && <small>{[scope, t("briefReview.cap", { n: dailyLimit })].join(" · ")}</small>}
          {autoIntent && !quick && !editing && mode !== "off" && (
            <>
              <small>{t("briefReview.cost")}</small>
              {policy.learn && <small>{[t("briefReview.learn"), t("briefReview.changes")].join(" · ")}</small>}
              {policy.semantic && <small>{t("reflection.semanticHint")}</small>}
            </>
          )}
          {missingScope && <small className="cc-warn">{t("briefReview.scopeUnavailable")}</small>}
          {unavailable && <small className="cc-warn">{t("briefReview.unavailable")}</small>}
          {autoIntent && !quick && !unavailable && mode !== "off" && (learn || policy.semantic) && <button className="cc-link" type="button" aria-expanded={editing} onClick={() => setEditing(!editing)}>{t("briefReview.preferences")}</button>}
        </div>
        <Switch
          label={t("briefReview.modes.execute")}
          checked={mode === "execute"}
          disabled={disabled || (mode !== "execute" && (unavailable || missingScope || editing))}
          onChange={value => setQuick(value ? "execute" : "off")}
        />
      </div>
      {autoIntent && !quick && (mode === "draft" || mode === "auto") && (
        <button type="button" className="cc-sub" disabled={disabled} onClick={() => setQuick("off")}>{t("briefReview.disable")}</button>
      )}
      {editing && !quick && <ReviewForm council={council} policy={policy} onClose={() => setEditing(false)} />}
      {quick
        ? <ReviewForm council={council} policy={policy} quick={quick} onClose={() => setQuick(undefined)} />
        : !autoIntent && (
            <details className="cc-review-options">
              <summary>{t("briefReview.options")}</summary>
              {options}
            </details>
          )}
    </section>
  );
}
