import type { CouncilDuty } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { Activity, ShieldCheck } from "lucide-react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { attention, dutyState } from "./navigation";
import { Confirm } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

export function DutyList({ desk, duties }: { desk: Desk; duties: CouncilDuty[] }) {
  const { t } = useTranslation("council");
  return (
    <div className="cc-panel cc-group">
      {duties.map(duty => (
        <button type="button" className="cc-item" key={duty.id} onClick={() => desk.go({ kind: "duty", id: duty.id })}>
          {attention(duty) ? <Activity size={17} /> : <ShieldCheck size={17} />}
          <b className="cc-grow">{duty.title}</b>
          <span className={attention(duty) || desk.board.problem ? "cc-warn" : "cc-tone"}>{t(`state.${desk.board.problem && duty.state === "active" ? "unknown" : dutyState(duty)}`)}</span>
        </button>
      ))}
      {!duties.length && <p className="cc-pad">{t("noDuties")}</p>}
    </div>
  );
}

export function DutyForm({ desk, projectId, title, duty }: { desk: Desk; projectId: string; title: string; duty?: CouncilDuty }) {
  const { board } = desk;
  const { t } = useTranslation("council");
  const project = board.snapshot.projects.find(p => p.id === projectId);
  const key = JSON.stringify(["duty", projectId, duty?.id, duty?.revision, title]);
  const [draft, update] = useCouncilDraft(board, key, {
    sourceId: duty?.sourceId ?? "",
    title,
    check: duty?.check ?? "",
    target: duty?.target ?? "",
    freshnessMs: duty?.freshnessMs ?? 86400000,
    expiresAtMs: duty?.expiresAtMs ?? 0,
  });
  const { sourceId, check, target, freshnessMs, expiresAtMs } = draft;
  const valid = project && !project.paused && project.sessionIds.includes(sourceId) && check.trim() && draft.title.trim() && target.trim() && freshnessMs > 0 && expiresAtMs > (board.at ?? 0);
  const date = new Date(expiresAtMs);
  const local = new Date(expiresAtMs - date.getTimezoneOffset() * 60000);
  return (
    <div className="cc-stack">
      <h2>{t("intent.duty")}</h2>
      <small>
        {board.host}
        {" "}
        ·
        {" "}
        {project?.name}
      </small>
      <p>{t("dutyHint")}</p>
      <label>
        {t("title")}
        <input value={draft.title} onChange={e => update({ ...draft, title: e.target.value })} />
      </label>
      <label>
        {t("sourceSession")}
        <select value={sourceId} onChange={e => update({ ...draft, sourceId: e.target.value })}>
          <option value="">{t("chooseSession")}</option>
          {project?.sessionIds.map(id => <option key={id} value={id}>{board.snapshot.sessions.find(item => item.id === id)?.title ?? id}</option>)}
        </select>
      </label>
      {!project?.sessionIds.length && <small>{t("assignFirst")}</small>}
      <label>
        {t("target")}
        <input value={target} onChange={e => update({ ...draft, target: e.target.value })} />
      </label>
      <label>
        {t("check")}
        <textarea value={check} onChange={e => update({ ...draft, check: e.target.value })} />
      </label>
      <div className="cc-row">
        <label>
          {t("freshness")}
          <input type="number" min={1} value={freshnessMs / 60000 || ""} onChange={e => update({ ...draft, freshnessMs: Math.round(Number(e.target.value) * 60000) })} />
        </label>
        <label>
          {t("expiry")}
          <input type="datetime-local" value={expiresAtMs && Number.isFinite(local.getTime()) ? local.toISOString().slice(0, 16) : ""} onChange={e => update({ ...draft, expiresAtMs: Date.parse(e.target.value) || 0 })} />
        </label>
      </div>
      {duty && <p>{t("editDutyHint")}</p>}
      <button
        type="button"
        className="cc-primary"
        disabled={!board.writable || !valid}
        onClick={async () => {
          const receipt = await board.mutate({ op: "saveDuty", duty: { ...draft, projectId, id: duty?.id, revision: duty?.revision } });
          if (receipt?.status === "saved") {
            board.book.drafts.delete(key);
            if (!duty)
              desk.back();
          }
        }}
      >
        {t("saveDraft")}
      </button>
    </div>
  );
}

const controls = { draft: ["activate", "end"], active: ["pause", "end"], paused: ["resume", "end"], expired: ["end"], ended: [] } as const;

export function DutyDetail({ desk, duty }: { desk: Desk; duty: CouncilDuty }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const { id, revision, projectId, title, sourceId, target, state } = duty;
  const { incidents, projects, sessions } = board.snapshot;
  const project = projects.find(item => item.id === projectId);
  const source = sessions.find(session => session.id === sourceId);
  const time = (ms: number) => formatDateTime(new Date(ms).toISOString(), i18n.language);
  return (
    <>
      <small>{[board.host, project?.name, t("revision", { n: revision })].join(" · ")}</small>
      <h1>{title}</h1>
      <b>{[state, duty.coverage, duty.health].map(s => t(`state.${s}`)).join(" · ")}</b>
      <p>
        {t("target")}
        {" "}
        ·
        {" "}
        {target}
      </p>
      <p>{duty.check}</p>
      <small>{t("dutyTimeline", { interval: duty.freshnessMs / 60000, expires: time(duty.expiresAtMs) })}</small>
      <button type="button" disabled={!!board.problem} onClick={() => desk.conversation(sourceId)}>
        {t("sourceSession")}
        {" "}
        ·
        {" "}
        {source?.title ?? sourceId}
      </button>
      <h3>{t("evidence")}</h3>
      {duty.lastCheckMs && <small>{time(duty.lastCheckMs)}</small>}
      <p>{duty.evidence || t("noEvidence")}</p>
      {incidents.filter(item => item.dutyId === id).map(item => (
        <div key={item.id} className="cc-divider">
          <b>{t(item.closedAtMs ? "closed" : "incident")}</b>
          <small>
            {time(item.openedAtMs)}
            {item.closedAtMs && ` – ${time(item.closedAtMs)}`}
          </small>
          <p>{item.evidence}</p>
        </div>
      ))}
      <div className="cc-row">
        {controls[state].map(action => (
          <Confirm
            key={`${revision}:${action}`}
            label={t(`action.${action}`)}
            disabled={!board.writable || ((action === "activate" || action === "resume") && project?.paused)}
            detail={`${board.host} · ${title} · ${target} · ${t("controlHint")}`}
            onConfirm={() => void board.mutate({ op: "controlDuty", id, revision, action })}
          />
        ))}
      </div>
      {state !== "ended" && (
        <details>
          <summary>{t("edit")}</summary>
          <DutyForm key={revision} desk={desk} duty={duty} projectId={projectId} title={title} />
        </details>
      )}
    </>
  );
}
