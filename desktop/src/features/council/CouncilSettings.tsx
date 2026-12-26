import type { CouncilPolicy, CouncilTrial } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Switch } from "../../components/ui/Switch";
import { Confirm, HostPicker, Phases, Status } from "./Shared";
import "./council.css";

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
      <small>{[project?.name ?? projectId, t(`state.${status}`), t("revision", { n: revision })].join(" · ")}</small>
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
  const { t } = useTranslation("council");
  const { improvements, projects, policy } = council.snapshot!;
  return improvements?.map(({ id, revision, state, kind, phase, projectId, sampleCount, problemCount }) => {
    const project = projects.find(item => item.id === projectId);
    if (!project)
      return null;
    if (state === "withdrawn") {
      return (
        <details key={id} className="cc-advanced">
          <summary>{[project.name, t(phase), t("state.revoked")].join(" · ")}</summary>
          <p>{t(`improve.${kind}`)}</p>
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

function Policy({ council, policy }: { council: Council; policy: CouncilPolicy }) {
  const { t } = useTranslation("council");
  const [draft, setDraft] = useState(policy);
  const models = council.snapshot!.models;
  const choices = Array.from(new Set([...models, ...draft.profiles.map(p => p.model), draft.coordinatorModel].filter(Boolean)));
  const invalid = draft.profiles.some(p => !p.phases.length || !models.includes(p.model)) || (!!draft.coordinatorModel && !models.includes(draft.coordinatorModel));
  return (
    <div className="cc-stack">
      <h2 className="cc-divider">{t("improve.title")}</h2>
      <Improvements council={council} />
      <h3>{t("learning")}</h3>
      <small>{t("learningHint")}</small>
      <select aria-label={t("learning")} value={draft.learning} onChange={event => setDraft({ ...draft, learning: event.target.value as CouncilPolicy["learning"] })}>
        {["off", "observe", "propose", "managed"].map(mode => <option key={mode} value={mode}>{t(`modeLabel.${mode}`)}</option>)}
      </select>
      <details className="cc-advanced">
        <summary>{t("models")}</summary>
        <div className="cc-stack">
          <small>{t("policyHint")}</small>
          <label>
            {t("coordinator")}
            <select value={draft.coordinatorModel} onChange={event => setDraft({ ...draft, coordinatorModel: event.target.value })}>
              <option value="">{t("defaultModel")}</option>
              {choices.map(model => <option key={model} disabled={!models.includes(model)}>{model}</option>)}
            </select>
          </label>
          <label>
            {t("mode")}
            <select value={draft.mode} onChange={event => setDraft({ ...draft, mode: event.target.value as CouncilPolicy["mode"] })}>
              {["fixed", "suggest", "auto"].map(mode => <option key={mode} value={mode}>{t(`modeLabel.${mode}`)}</option>)}
            </select>
          </label>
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
                    <Phases value={profile.phases} onChange={phases => setDraft({ ...draft, profiles: [...rest, { ...profile, phases }] })} />
                    <label>
                      <input type="checkbox" checked={profile.localOnly} onChange={e => setDraft({ ...draft, profiles: [...rest, { ...profile, localOnly: e.target.checked }] })} />
                      {t("localOnly")}
                    </label>
                  </>
                )}
              </div>
            );
          })}
          {!models.length && <small>{t("noModels")}</small>}
        </div>
      </details>
      <div className="cc-row">
        <button className="cc-primary" type="button" disabled={!council.writable || invalid} onClick={() => void council.mutate({ op: "savePolicy", policy: draft })}>{t("savePolicy")}</button>
        <Confirm label={t(policy.frozen ? "unfreeze" : "freeze")} detail={council.host} disabled={!council.writable} onConfirm={() => void council.mutate({ op: "savePolicy", policy: { ...policy, frozen: !policy.frozen } })} />
        <small>{t("revision", { n: policy.revision })}</small>
      </div>
      {invalid && <small>{t("modelError")}</small>}
      {!!council.snapshot!.trials.length && (
        <details className="cc-advanced">
          <summary>{t("trials")}</summary>
          {council.snapshot!.trials.map(trial => <Trial key={`${trial.id}:${trial.revision}`} trial={trial} council={council} />)}
        </details>
      )}
    </div>
  );
}

export function CouncilSettings({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const { enabled, setSettings, snapshot } = council;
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
      <div className="cc-row">
        <div className="cc-grow">
          <h3>{t("enable")}</h3>
          <p>{t("intro")}</p>
        </div>
        <Switch checked={enabled} label={t("enable")} disabled={!council.writable} onChange={value => void council.mutate({ op: "enable", enabled: value })} />
      </div>
      <small>{t("disableHint")}</small>
      <Status council={council} />
      {enabled && snapshot && <Policy key={`${council.binding}:${snapshot.policy.revision}`} council={council} policy={snapshot.policy} />}
    </div>
  );
}
