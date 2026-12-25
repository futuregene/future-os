import type { CouncilPhase, CouncilReference, CouncilSuggestion } from "@future-os/remote-protocol";
import type { Reference } from "./navigation";
import type { Board } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { councilError, councilRequest } from "./client";
import { reference } from "./navigation";

export function Routing({ board, projectId, text, phase, intent, refs, onChange, crossProject, onShare, onChoose }: {
  board: Board;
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
  const { projects, sessions, entries } = board.snapshot;
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ suggestion: CouncilSuggestion; query: string }>();
  const references: CouncilReference[] = refs.map(({ id, title }) => ({ id, title }));
  const query = JSON.stringify([projectId, text, phase, intent, refs]);
  const suggestion = result?.query === query ? result.suggestion : undefined;
  const candidates = suggestion?.projectId ? [suggestion.projectId] : suggestion?.alternatives ?? [];
  const crosses = refs.some(item => !projectId || item.projectId !== projectId);
  async function suggest() {
    setBusy(true);
    setError("");
    try {
      const response = await councilRequest(board.target, board.peer, { op: "suggest", scopeId: board.snapshot.scopeId, projectId, text, phase, intent, references });
      if (response.suggestion)
        setResult({ suggestion: response.suggestion, query });
      else setError("loadError");
    }
    catch (error) {
      setError(councilError(error));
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
        <button type="button" className="cc-sub" disabled={busy || !board.writable || !text.trim()} onClick={() => void suggest()}>{t(busy ? "checking" : "suggest")}</button>
      </div>
      {!!refs.length && (
        <div className="cc-row">
          {refs.map(item => <button type="button" className="cc-sub" key={item.id} onClick={() => onChange(refs.filter(ref => ref.id !== item.id))}>{t("removeRef", { title: item.title })}</button>)}
          {crosses && projectId && (
            <label>
              <input type="checkbox" checked={crossProject} onChange={e => onShare(e.target.checked)} />
              {t("cross", { project: projects.find(p => p.id === projectId)?.name })}
            </label>
          )}
          <small>{t(crosses && !projectId ? "chooseProject" : "refHint")}</small>
        </div>
      )}
      {error && <small role="alert">{t(error)}</small>}
      {suggestion && (
        <div className="cc-row">
          <small>{[t(`suggestion.${suggestion.reason}`), suggestion.model].filter(Boolean).join(" · ")}</small>
          {candidates.map((id) => {
            const project = projects.find(p => p.id === id);
            const session = sessions.find(item => item.id === suggestion.sessionId && project?.sessionIds.includes(item.id));
            if (!project)
              return null;
            const destination = [project.name, session?.title].filter(Boolean).join(" · ");
            return onChoose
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
