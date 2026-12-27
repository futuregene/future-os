import type { CouncilPhase, CouncilReference, CouncilSuggestion } from "@future-os/remote-protocol";
import type { Reference } from "./navigation";
import type { Board } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { councilError } from "./client";
import { reference, sameReference } from "./navigation";
import { Confirm } from "./Shared";

export function Routing({ board, invalid, projectId, text, phase, intent, refs, onChange, crossProject, onShare, onChoose, onModel }: {
  board: Board;
  invalid: boolean;
  onModel?: (model: string) => void;
  projectId?: string;
  text: string;
  phase: CouncilPhase;
  intent: "delegate" | "explore";
  refs: Reference[];
  onChange: (next: Reference[]) => void;
  crossProject: boolean;
  onShare: (share: boolean) => void;
  onChoose?: (projectId: string, sessionId: string) => boolean;
}) {
  const { t } = useTranslation("council");
  const { projects, sessions, entries, decider } = board.snapshot;
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ suggestion: CouncilSuggestion; query: string }>();
  const references: CouncilReference[] = refs.map(({ id, title }) => ({ id, title }));
  const query = JSON.stringify([projectId, text, phase, intent, refs, board.snapshot.policy.revision, decider?.revision]);
  const disabled = busy || invalid || !board.writable || !text.trim();
  const suggestion = !invalid && result?.query === query ? result.suggestion : undefined;
  const model = suggestion?.model;
  const candidates = suggestion?.projectId ? [suggestion.projectId] : suggestion?.alternatives ?? [];
  const crosses = refs.some(item => !projectId || item.projectId !== projectId);
  async function suggest() {
    setBusy(true);
    setError("");
    setResult(undefined);
    try {
      const response = await board.inspect({ op: "suggest", projectId, text, phase, intent, references }, (view) => {
        const route = view.suggestion;
        const profile = view.policy.profiles.find(p => p.model === route?.model);
        if (!route || !Array.isArray(route.alternatives) || (route.model && !view.models.includes(route.model))
          || (profile && (profile.localOnly || !profile.phases.includes(phase)))
          || view.decider?.revision !== decider?.revision || view.policy.revision !== board.snapshot.policy.revision
          || refs.some(ref => !view.entries.some(item => sameReference(ref, item)))) {
          throw new Error("COUNCIL_STALE");
        }
        const ids = route.projectId ? [route.projectId] : route.alternatives;
        if ((projectId && route.projectId !== projectId) || ids.some(id => !view.projects.some(p => p.id === id))
          || (route.sessionId && (!route.projectId || !view.projects.find(p => p.id === route.projectId)?.sessionIds.includes(route.sessionId)
            || !view.sessions.some(s => s.id === route.sessionId && !s.question && s.status !== "approval")))) {
          throw new Error("COUNCIL_STALE");
        }
        return route;
      });
      setResult({ suggestion: response, query });
    }
    catch (error) {
      const code = councilError(error);
      setError(code === "unconfirmed" ? "loadError" : code);
    }
    finally {
      setBusy(false);
    }
  }
  return (
    <div className="cc-routing cc-stack">
      <div className="cc-row">
        <select
          className="cc-grow"
          aria-label={t("references")}
          disabled={refs.length >= 32}
          value=""
          onChange={(e) => {
            const selected = entries.find(item => item.id === e.target.value);
            if (selected)
              onChange([...refs, reference(selected)]);
          }}
        >
          <option value="">{t("references")}</option>
          {entries.filter(item => !refs.some(ref => ref.id === item.id)).map(item => (
            <option key={item.id} value={item.id}>{[projects.find(p => p.id === item.projectId)?.name, item.title, item.buildId].filter(Boolean).join(" · ")}</option>
          ))}
        </select>
        {decider?.enabled
          ? <Confirm key={query} label={t("suggest")} detail={t("decider.routing", { host: board.host })} disabled={disabled} onConfirm={() => void suggest()} />
          : <button type="button" className="cc-sub" disabled={disabled} onClick={() => void suggest()}>{t(busy ? "checking" : "suggest")}</button>}
      </div>
      {!!refs.length && (
        <div className="cc-row">
          {refs.map(item => <button type="button" className="cc-sub" key={item.id} onClick={() => onChange(refs.filter(ref => ref.id !== item.id))}>{t("removeRef", { title: item.title })}</button>)}
          {crosses && projectId && (
            <label>
              <input type="checkbox" disabled={invalid || !board.writable} checked={crossProject} onChange={e => onShare(e.target.checked)} />
              {t("cross", { project: projects.find(p => p.id === projectId)?.name })}
            </label>
          )}
          <small>{t(crosses && !projectId ? "chooseProject" : "refHint")}</small>
        </div>
      )}
      {error && <small role="alert">{t(error)}</small>}
      {suggestion && (
        <div className="cc-row">
          <small>{t(suggestion.decider ? "decider.improved" : `suggestion.${suggestion.reason}`)}</small>
          {model && onModel && (
            <button type="button" className="cc-sub" disabled={!board.writable || !board.snapshot.models.includes(model)} onClick={() => onModel(model)}>
              {t("useModel", { model })}
            </button>
          )}
          {candidates.map((id) => {
            const project = projects.find(p => p.id === id);
            const session = sessions.find(item => item.id === suggestion.sessionId && project?.sessionIds.includes(item.id));
            if (!project || (suggestion.sessionId && (!session || session.question || session.status === "approval")))
              return <small key={id}>{t("conflict")}</small>;
            const destination = [project.name, session?.title].filter(Boolean).join(" · ");
            return onChoose && (id !== projectId || session)
              ? (
                  <button
                    key={id}
                    className="cc-sub"
                    type="button"
                    disabled={!board.writable || project.paused}
                    onClick={() => {
                      if (!onChoose(id, session?.id ?? ""))
                        setError("existingDraft");
                    }}
                  >
                    {t("copyTo", { destination })}
                  </button>
                )
              : <span key={id}>{destination}</span>;
          })}
        </div>
      )}
    </div>
  );
}
