import type { CouncilPolicy, CouncilTrial } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { councilAutomationNotice, councilComparison, councilPhaseModel, councilPolicyValid, councilSetPhaseModel } from "@future-os/remote-protocol";
import { ChevronDown, ClipboardList, Layers, ListChecks, PenLine, ShieldCheck, Sprout } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Switch } from "../../components/ui/Switch";
import { chatMode } from "./chat";
import { ReviewSettings } from "./ReviewSettings";
import { Confirm, HostPicker, Phases, Status } from "./Shared";
import "./council.css";
import "./council-settings.css";

const modelHint = { legacy: "chat.modelHint", automatic: "chat.automaticModelHint", routing: "chat.routingModelHint" } as const;

const actions = {
  candidate: ["shadow", "reject"],
  shadow: ["start", "reject"],
  trial: ["promote", "revoke"],
  stable: ["revoke"],
  rejected: [],
  revoked: [],
} as const;

function Trial({ council, trial }: { council: Council; trial: CouncilTrial }) {
  const { t } = useTranslation("council");
  const { id, revision, projectId, title, evidence, status } = trial;
  const project = council.snapshot?.projects.find(item => item.id === projectId);
  return (
    <article className="cc-panel cc-pad cc-stack">
      <h3>{title}</h3>
      <small>{[project?.name ?? projectId, t(`state.${status}`)].join(" · ")}</small>
      <p>{evidence || t("noEvidence")}</p>
      <div className="cc-row">
        {actions[status]?.map(action => (
          <Confirm
            key={action}
            disabled={!council.writable || (council.snapshot?.policy.frozen && action !== "revoke" && action !== "reject")}
            label={t(`action.${action}`)}
            detail={`${council.host} · ${title}`}
            onConfirm={() => void council.mutate({ op: "trialControl", action, id, revision })}
          />
        ))}
      </div>
    </article>
  );
}

function Improvements({ council }: { council: Council }) {
  const { t, i18n } = useTranslation("council");
  const { improvements, projects, policy } = council.snapshot!;
  return improvements?.map((item) => {
    const { id, revision, state, kind, phase, projectId, sampleCount, problemCount } = item;
    const comparison = councilComparison(item, i18n.language.startsWith("zh")).map(line => <small key={line}>{line}</small>);
    const project = projects.find(item => item.id === projectId);
    if (!project)
      return null;
    if (state === "withdrawn") {
      return (
        <details key={id} className="cc-advanced">
          <summary>{[project.name, t(phase), item.result ? t("studyEnded") : t("state.revoked")].join(" · ")}</summary>
          <p>{t(`improve.${kind}`)}</p>
          {comparison}
          <small>{t("improve.basis", { samples: sampleCount, problems: problemCount })}</small>
        </details>
      );
    }
    const active = state === "active";
    const change = { op: "improvement", id, revision, action: active ? "withdraw" : "adopt" } as const;
    const available = !project.paused && !policy.frozen && ["propose", "managed"].includes(policy.learning);
    const title = t(`improve.${kind}`);
    return (
      <article className="cc-panel cc-pad cc-stack cc-change" key={`${id}:${revision}`}>
        <div className="cc-row">
          <span className="cc-pill">{t(!active ? "improve.suggested" : available ? "improve.active" : "state.paused")}</span>
          <small>{[project.name, t(phase)].join(" · ")}</small>
        </div>
        <h3>{title}</h3>
        <p>{t("improve.basis", { samples: sampleCount, problems: problemCount })}</p>
        <small>{t("improve.scope")}</small>
        {comparison}
        {!active && !available && <small>{t(project.paused ? "state.paused" : policy.frozen ? "improve.frozen" : "improve.disabled")}</small>}
        <Confirm
          label={t(`improve.${change.action}`)}
          detail={[council.host, project.name, t(phase), title].join(" · ")}
          disabled={!council.writable || (!active && !available) || council.locked(change)}
          onConfirm={() => void council.mutate(change)}
        />
      </article>
    );
  });
}

const roles = [["plan", ClipboardList], ["implement", PenLine], ["review", ListChecks]] as const;

function ModelStats({ council }: { council: Council }) {
  const { t, i18n } = useTranslation("council");
  const { modelStats } = council.snapshot!;
  if (!modelStats?.length)
    return null;
  const credits = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 6 });
  return (
    <details className="cc-model-stats">
      <summary>{t("modelStats.title")}</summary>
      <small>{t("modelStats.hint")}</small>
      {modelStats.map(({ model, phase, attempts, failed, rework, verified, knownCosts, totalCostMicros }) => (
        <div className="cc-stat" key={JSON.stringify([model, phase])}>
          <strong>{[model, t(phase)].join(" · ")}</strong>
          <small>{t("modelStats.counts", { attempts, failed, rework, verified })}</small>
          <small>{knownCosts ? t("modelStats.cost", { knownCosts, credits: credits.format(totalCostMicros / 1_000_000) }) : t("modelStats.unknown")}</small>
        </div>
      ))}
    </details>
  );
}

function Policy({ council, policy }: { council: Council; policy: CouncilPolicy }) {
  const { t } = useTranslation("council");
  const [draft, setDraft] = useState(policy);
  const { models, trials, improvements, decider, reviewPolicy, autoOrganize, organizeLocalOnly, autoIntent } = council.snapshot!;
  const authority = [council.binding, council.peer?.bridgeInstanceId, council.problem];
  const choices = Array.from(new Set([...draft.profiles.map(p => p.model), ...models, draft.coordinatorModel].filter(Boolean)));
  const options = choices.map(model => (
    <option key={model} value={model} disabled={!models.includes(model)}>
      {draft.profiles.some(p => p.model === model && p.localOnly) ? t("localModel", { model }) : model}
    </option>
  ));
  const invalid = !councilPolicyValid(draft, models);
  const dirty = JSON.stringify(policy) !== JSON.stringify(draft);
  const advancedDirty = dirty && JSON.stringify({ ...policy, coordinatorModel: draft.coordinatorModel }) !== JSON.stringify(draft);
  const save = { op: "savePolicy", policy: draft } as const;
  const freeze = { op: "savePolicy", policy: { ...policy, frozen: !policy.frozen } } as const;
  function editProfile(next: CouncilPolicy["profiles"][number]) {
    setDraft({ ...draft, profiles: draft.profiles.map(p => p.model === next.model ? next : p) });
  }
  return (
    <div className="cc-stack cc-policy">
      <label className="cc-coordinator">
        <span className="cc-grow">
          <strong>{t("coordinator")}</strong>
          <small>{t(draft.mode === "auto" ? "coordinatorAuto" : "policyHint")}</small>
        </span>
        <select aria-label={t("coordinator")} value={draft.coordinatorModel} onChange={event => setDraft({ ...draft, coordinatorModel: event.target.value })}>
          <option value="">{t("defaultModel")}</option>
          {options}
        </select>
      </label>
      {!autoIntent && reviewPolicy && (
        <ReviewSettings
          key={JSON.stringify([...authority, reviewPolicy.supportsGlobal && reviewPolicy.revision, reviewPolicy.supportsGlobal])}
          council={council}
        />
      )}
      <details className="cc-advanced cc-settings-advanced" open={autoIntent}>
        <summary>
          {t(autoIntent ? "existingRules" : "settingsAdvanced")}
          {advancedDirty && ` · ${t("settingsUnsaved")}`}
        </summary>
        <div className="cc-stack">
          {!autoIntent && autoOrganize !== undefined && <Filing key={JSON.stringify([...authority, autoOrganize, organizeLocalOnly, decider?.revision])} council={council} />}
          {!autoIntent && decider && <Decider key={JSON.stringify([...authority, decider.revision, organizeLocalOnly])} council={council} />}
          <section className="cc-stack cc-panel cc-pad cc-models">
            <h2>
              <Layers size={19} />
              {t("models")}
            </h2>
            <label>
              {t("mode")}
              <select aria-label={t("mode")} value={draft.mode} onChange={event => setDraft({ ...draft, mode: event.target.value as CouncilPolicy["mode"] })}>
                {["fixed", "suggest", "auto"].map(mode => <option key={mode} value={mode}>{t(`modeLabel.${mode}`)}</option>)}
              </select>
            </label>
            <small>{t(decider?.enabled && draft.mode !== "fixed" ? `decider.${draft.mode}` : `modeHint.${draft.mode}`)}</small>
            <div className="cc-divider">
              <h3>{t("phaseModels")}</h3>
              <small>{t("phaseHint")}</small>
            </div>
            <div className="cc-model-grid cc-roles">
              {roles.map(([phase, Icon]) => (
                <label key={phase}>
                  <span className="cc-row">
                    <Icon size={17} />
                    {t(phase)}
                  </span>
                  <select aria-label={t(phase)} value={councilPhaseModel(draft, phase)} onChange={event => setDraft(councilSetPhaseModel(draft, phase, event.target.value))}>
                    <option value="">{t("noAssignment")}</option>
                    {options}
                  </select>
                </label>
              ))}
            </div>
            {!models.length && <small className="cc-warn">{t("noModels")}</small>}
            <details className="cc-advanced cc-profiles">
              <summary>{t("profiles")}</summary>
              <div className="cc-stack">
                <small>{t("profileHint")}</small>
                <small className="cc-row">
                  <ShieldCheck size={16} />
                  {t("localHint")}
                </small>
                {choices.map((model) => {
                  const profile = draft.profiles.find(p => p.model === model);
                  const rest = draft.profiles.filter(p => p.model !== model);
                  return (
                    <div key={model} className="cc-panel cc-pad cc-stack">
                      <label>
                        <input
                          type="checkbox"
                          checked={!!profile}
                          disabled={!profile && !models.includes(model)}
                          onChange={e => setDraft({ ...draft, profiles: e.target.checked ? [...rest, { model, phases: ["implement"], localOnly: true }] : rest })}
                        />
                        {model}
                      </label>
                      {profile && (
                        <>
                          <Phases value={profile.phases} onChange={phases => editProfile({ ...profile, phases })} />
                          <label>
                            <input type="checkbox" checked={profile.localOnly} onChange={e => editProfile({ ...profile, localOnly: e.target.checked })} />
                            {t("localOnly")}
                          </label>
                        </>
                      )}
                    </div>
                  );
                })}
              </div>
            </details>
            {!autoIntent && <ModelStats council={council} />}
          </section>
          <section className="cc-stack cc-panel cc-pad cc-learning">
            <div className="cc-row">
              <h2 className="cc-grow">
                <Sprout size={19} />
                {t("learning")}
              </h2>
              <select aria-label={t("learning")} value={draft.learning} onChange={event => setDraft({ ...draft, learning: event.target.value as CouncilPolicy["learning"] })}>
                {["off", "observe", "propose", "managed"].map(mode => <option key={mode} value={mode}>{t(`modeLabel.${mode}`)}</option>)}
              </select>
            </div>
            <small>{t("learningHint")}</small>
            <Confirm label={t(policy.frozen ? "unfreeze" : "freeze")} detail={council.host} disabled={!council.writable || dirty || council.locked(freeze)} onConfirm={() => void council.mutate(freeze)} />
          </section>
          {!!improvements?.length && (
            <>
              <h2>{t("improve.title")}</h2>
              <Improvements council={council} />
            </>
          )}
          {!!trials.length && (
            <details className="cc-advanced cc-trials">
              <summary>{t("trials")}</summary>
              {trials.map(trial => <Trial key={`${trial.id}:${trial.revision}`} trial={trial} council={council} />)}
            </details>
          )}
        </div>
      </details>
      <div className="cc-row cc-save-policy" data-clean={!dirty && !invalid}>
        <small className="cc-grow">{council.host}</small>
        {invalid && <small className="cc-warn" role="alert">{t("policyError")}</small>}
        {dirty && <button type="button" onClick={() => setDraft(policy)}>{t("resetPolicy")}</button>}
        <button className="cc-primary" type="button" disabled={!council.writable || invalid || !dirty || council.locked(save)} onClick={() => void council.mutate(save)}>{t("savePolicy")}</button>
      </div>
    </div>
  );
}

function Filing({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { autoOrganize, organizeLocalOnly, decider, autoIntent } = council.snapshot!;
  const [confirming, setConfirming] = useState(false);
  // Explicit enable, even when already on, opts out of local-only analysis.
  // Never send it just to acknowledge a newly provisioned account's default.
  const change = { op: "setAutoOrganize", enabled: true } as const;
  const disabled = !council.writable || council.locked(change);
  const local = autoOrganize && organizeLocalOnly;
  return (
    <section className="cc-filing cc-stack">
      <div className="cc-row">
        <div className="cc-grow">
          <h3>{t("autoOrganize")}</h3>
          {!autoIntent && <p>{t("autoOrganizeHint")}</p>}
          <small>{t(local || (!autoIntent && !autoOrganize && organizeLocalOnly !== undefined) ? "filingLocal" : "filingModels")}</small>
          {autoOrganize && !local && decider?.enabled && <small>{t("decider.history")}</small>}
        </div>
        <Switch
          label={t("autoOrganize")}
          checked={!!autoOrganize}
          disabled={disabled || confirming}
          onChange={(value) => {
            if (value && !autoIntent && organizeLocalOnly !== undefined)
              void council.mutate({ op: "resumeLocalFiling" });
            else if (value && (autoIntent || decider?.enabled))
              setConfirming(true);
            else
              void council.mutate({ op: "setAutoOrganize", enabled: value });
          }}
        />
      </div>
      {!autoIntent && autoOrganize && organizeLocalOnly === false && <button type="button" className="cc-sub" disabled={disabled} onClick={() => void council.mutate({ op: "resumeLocalFiling" })}>{t("restoreLocal")}</button>}
      {!autoIntent && local && !confirming && <button className="cc-sub" type="button" disabled={disabled} onClick={() => setConfirming(true)}>{t("filingAllow")}</button>}
      {confirming && (
        <div className="cc-panel cc-pad cc-stack">
          <strong>{t("filingAsk", { host: council.host })}</strong>
          <p>{t("filingConsent")}</p>
          {decider?.enabled && <small>{t("decider.background")}</small>}
          <div className="cc-row">
            <button type="button" onClick={() => setConfirming(false)}>{t("cancel")}</button>
            <button
              type="button"
              className="cc-primary"
              disabled={disabled}
              onClick={() => {
                setConfirming(false);
                void council.mutate(change);
              }}
            >
              {t("confirm", { label: t(autoIntent ? "autoOrganize" : "filingAllow") })}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}

function Decider({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const [confirming, setConfirming] = useState(false);
  const { autoIntent, decider, autoOrganize, organizeLocalOnly } = council.snapshot!;
  const { enabled, revision } = decider!;
  const change = { op: "setDecider", enabled: !enabled, revision } as const;
  const disabled = !council.writable || council.locked(change);
  return (
    <section className="cc-decider cc-stack">
      <div className="cc-row">
        <div className="cc-grow">
          <h3>{t("decider.title")}</h3>
          {!confirming && (autoIntent ? <small>{t("decider.intent")}</small> : <p>{t("decider.hint")}</p>)}
        </div>
        <Switch
          label={t("decider.title")}
          checked={enabled}
          disabled={disabled || confirming}
          onChange={value => value ? setConfirming(true) : void council.mutate(change)}
        />
      </div>
      {confirming && (
        <div className="cc-panel cc-pad cc-stack">
          <strong>{t("decider.ask", { host: council.host })}</strong>
          {autoIntent && <p>{t("decider.intent")}</p>}
          <p>{t("decider.consent")}</p>
          {autoOrganize && <small>{t(organizeLocalOnly ? "filingLocal" : "decider.background")}</small>}
          <div className="cc-row">
            <button type="button" onClick={() => setConfirming(false)}>{t("cancel")}</button>
            <button
              type="button"
              className="cc-primary"
              disabled={disabled}
              onClick={() => {
                setConfirming(false);
                void council.mutate(change);
              }}
            >
              {t("decider.enable")}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}

function Permissions({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { policy, trials, improvements, reviewPolicy, decider, autoOrganize, organizeLocalOnly, projects, models, automationRevision } = council.snapshot!;
  const [manage, setManage] = useState(false);
  // Default policy is fixed to the host default with passive observation. Do not
  // offer new overrides, but keep existing restrictions and grants manageable.
  const custom = policy.frozen || policy.coordinatorModel || policy.profiles.length || policy.mode !== "fixed" || policy.learning !== "observe"
    || trials.some(trial => actions[trial.status].length) || improvements?.some(item => item.state === "active");
  if (automationRevision !== undefined && !custom)
    return null;
  const project = projects.find(p => p.id === reviewPolicy?.projectId);
  // Changes to paid consent invalidate an open confirmation, not just its text.
  // Do not reset it on ordinary polling of usage counters or review history.
  const authority = [council.host, council.problem, decider, autoOrganize, organizeLocalOnly, reviewPolicy?.revision];
  const reviewKey = reviewPolicy && JSON.stringify([...authority, reviewPolicy.supportsGlobal, reviewPolicy.mode, reviewPolicy.model, reviewPolicy.global, reviewPolicy.projectId, reviewPolicy.dailyLimit, reviewPolicy.learn, reviewPolicy.semantic, models, project?.name, project?.revision, project?.paused]);
  return (
    <div className="cc-stack cc-permissions">
      {automationRevision === undefined && (
        <>
          {reviewPolicy && <ReviewSettings key={reviewKey} council={council} />}
          {decider && <Decider key={JSON.stringify(["decider", ...authority])} council={council} />}
          {autoOrganize !== undefined && <Filing key={JSON.stringify(["filing", ...authority])} council={council} />}
        </>
      )}
      {!!custom && (
        <>
          <button className="cc-sub" type="button" aria-expanded={manage} onClick={() => setManage(!manage)}>{t("manageRules")}</button>
          {manage && <Policy council={council} policy={policy} />}
        </>
      )}
    </div>
  );
}

function Activation({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { automationRevision } = council;
  const enable = { op: "enable", enabled: true } as const;
  const disabled = !council.writable || council.locked(enable);
  return (
    <section className="cc-activation cc-stack cc-panel cc-pad">
      <h3>{t("activation.title", { host: council.host })}</h3>
      <p>{t(automationRevision === undefined ? "activation.filing" : "activation.routing")}</p>
      <p>{t(council.reviewFollowsMain ? "activation.mainReview" : "activation.review")}</p>
      <p>{t(council.reviewFollowsMain ? "activation.mainCost" : "activation.cost")}</p>
      <div className="cc-row">
        <button type="button" className="cc-primary" disabled={disabled} onClick={() => void council.mutate({ ...enable, automationDefaults: true, automationRevision })}>
          {t(automationRevision === undefined ? "activation.enable" : "enable")}
        </button>
        {automationRevision === undefined && <button type="button" className="cc-sub" disabled={disabled} onClick={() => void council.mutate(enable)}>{t("activation.local")}</button>}
      </div>
    </section>
  );
}

export function CouncilSettings({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { enabled, setSettings, snapshot } = council;
  const notice = snapshot && councilAutomationNotice(snapshot);
  const key = JSON.stringify([council.binding, council.peer?.bridgeInstanceId, snapshot?.policy.revision]);
  useEffect(() => {
    setSettings(true);
    return () => setSettings(false);
  }, [setSettings]);
  return (
    <div className="cc cc-stack cc-settings">
      <div className="cc-row">
        <HostPicker council={council} />
        <button type="button" onClick={council.refresh}>{t("refresh")}</button>
      </div>
      {council.automationDefaults
        ? <Activation key={key} council={council} />
        : (
            <div className="cc-row">
              <div className="cc-grow">
                <h3>{t("enable")}</h3>
                {!enabled && <p>{t("intro")}</p>}
                {enabled && <small>{t("disableHint")}</small>}
                {notice && <small>{t(notice === "waitingForModel" && snapshot?.reviewFollowsMain ? "activation.waitingForMain" : `activation.${notice}`)}</small>}
                {enabled && !snapshot?.autoIntent && snapshot?.autoOrganize && <small>{t(snapshot.organizeLocalOnly ? "filingLocalStatus" : "filingModelStatus")}</small>}
              </div>
              <Switch checked={enabled} label={t("enable")} disabled={!council.writable || council.locked({ op: "enable", enabled: !enabled })} onChange={value => void council.mutate({ op: "enable", enabled: value })} />
            </div>
          )}
      {enabled && (
        <div className="cc-row">
          <div className="cc-grow">
            <h3>{t("startup")}</h3>
            <small>{t("startupHint", { host: council.host })}</small>
          </div>
          <Switch label={t("startup")} checked={council.home} disabled={!council.writable} onChange={council.setHome} />
        </div>
      )}
      {enabled && snapshot?.chat && (
        <label className="cc-coordinator cc-main-model">
          <strong>{t("chat.model")}</strong>
          <span className="cc-model-picker">
            <select
              aria-label={t("chat.model")}
              value={snapshot.chat.model}
              disabled={!council.writable || council.locked({ op: "setChatModel", model: "", revision: snapshot.chat.revision })}
              onChange={event => void council.mutate({ op: "setChatModel", model: event.target.value, revision: snapshot.chat!.revision })}
            >
              <option value="">{t("defaultModel")}</option>
              {snapshot.chat.model && !(snapshot.chat.models ?? snapshot.models).includes(snapshot.chat.model) && <option disabled value={snapshot.chat.model}>{snapshot.chat.model}</option>}
              {(snapshot.chat.models ?? snapshot.models).map(model => <option key={model}>{model}</option>)}
            </select>
            <ChevronDown size={16} aria-hidden />
          </span>
          <span className="cc-model-description">
            <small>{t(modelHint[chatMode(snapshot.chat)], { host: council.host })}</small>
            {snapshot.reviewFollowsMain && <small>{t("chat.mainReviewHint")}</small>}
          </span>
        </label>
      )}
      <Status council={council} />
      {enabled && snapshot && (snapshot.autoIntent === true
        ? <Permissions key={key} council={council} />
        : <Policy key={key} council={council} policy={snapshot.policy} />)}
    </div>
  );
}
