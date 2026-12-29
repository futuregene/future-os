import type { CouncilDuty, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { Activity, ShieldCheck } from "lucide-react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { attention, dutyState } from "./navigation";
import { Confirm, Fact, SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

const runCheck = { check: "council:run-health:v1", target: "run-health" };
type DutyDraft = Pick<CouncilDuty, "sourceId" | "title" | "target" | "check" | "freshnessMs" | "expiresAtMs"> & { custom?: Pick<CouncilDuty, "target" | "check"> };
const watchesRuns = (duty: Pick<CouncilDuty, "check" | "target">) => duty.check === runCheck.check && duty.target === runCheck.target;

function boundSource(snapshot: CouncilSnapshot, projectId: string, sourceId: string) {
  const owners = snapshot.projects.filter(p => p.sessionIds.includes(sourceId));
  return owners.length === 1 && owners[0]!.id === projectId && snapshot.sessions.filter(s => s.id === sourceId).length === 1;
}

export function DutyList({ desk, duties }: { desk: Desk; duties: CouncilDuty[] }) {
  const { t } = useTranslation("council");
  return (
    <div className="cc-panel cc-group">
      {duties.map((duty) => {
        const auto = watchesRuns(duty);
        const stale = duty.state === "active" && (desk.board.problem || (auto && desk.board.snapshot.runHealth !== true));
        const status = stale ? "unknown" : dutyState(duty);
        const warn = stale || attention(duty);
        return (
          <button type="button" className="cc-item" key={duty.id} onClick={() => desk.go({ kind: "duty", id: duty.id })}>
            {warn ? <Activity size={17} /> : <ShieldCheck size={17} />}
            <b className="cc-grow">{duty.title}</b>
            <span className={warn ? "cc-warn" : "cc-tone"}>{auto && status === "healthy" ? t("dutyAuto.clear") : t(`state.${status}`)}</span>
          </button>
        );
      })}
      {!duties.length && <p className="cc-pad">{t("noDuties")}</p>}
    </div>
  );
}

export function DutyForm({ desk, projectId, title, duty }: { desk: Desk; projectId: string; title: string; duty?: CouncilDuty }) {
  const { board } = desk;
  const { t } = useTranslation("council");
  const project = board.snapshot.projects.find(p => p.id === projectId);
  const key = JSON.stringify(["duty", projectId, duty?.id, duty?.revision, title]);
  const [draft, update] = useCouncilDraft<DutyDraft>(board, key, {
    sourceId: duty?.sourceId ?? "",
    title,
    check: duty?.check ?? "",
    target: duty?.target ?? "",
    freshnessMs: duty?.freshnessMs ?? 86400000,
    expiresAtMs: duty?.expiresAtMs ?? 0,
  });
  const { sourceId, check, target, freshnessMs, expiresAtMs } = draft;
  const auto = watchesRuns(draft);
  const supported = board.snapshot.runHealth === true;
  const sourceAvailable = boundSource(board.snapshot, projectId, sourceId);
  const valid = project && !project.paused && project.sessionIds.includes(sourceId) && check.trim() && draft.title.trim() && target.trim() && freshnessMs > 0 && expiresAtMs > (board.at ?? 0)
    && (auto ? supported && sourceAvailable : check !== runCheck.check);
  const change = { op: "saveDuty", duty: { title: draft.title, sourceId, check, target, freshnessMs, expiresAtMs, projectId, id: duty?.id, revision: duty?.revision } } as const;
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
      {(supported || auto) && (
        <div role="group" aria-label={t("dutyAuto.mode")} className="cc-row">
          <button
            type="button"
            className="cc-sub"
            aria-pressed={auto}
            disabled={!supported}
            onClick={() => {
              if (!auto) {
                update({
                  ...draft,
                  ...runCheck,
                  custom: { target, check },
                  title: draft.title.trim() ? draft.title : t("dutyAuto.watch"),
                  expiresAtMs: !duty && !expiresAtMs ? Date.now() + 30 * 86400000 : expiresAtMs,
                });
              }
            }}
          >
            <Activity size={16} aria-hidden />
            {t("dutyAuto.watch")}
          </button>
          <button
            type="button"
            className="cc-sub"
            aria-pressed={!auto}
            onClick={() => auto && update({ ...draft, ...(draft.custom ?? { check: "", target: "" }), custom: undefined })}
          >
            {t("dutyAuto.custom")}
          </button>
        </div>
      )}
      {auto
        ? (
            <div className="cc-panel cc-pad">
              <p>{t("dutyAuto.scope")}</p>
              <small className={supported ? undefined : "cc-warn"}>{t(supported ? "dutyAuto.activate" : "dutyAuto.unsupported")}</small>
            </div>
          )
        : <p>{t("dutyHint")}</p>}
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
      {auto && sourceId && !sourceAvailable && <small className="cc-warn">{t("dutyAuto.unavailable")}</small>}
      {!auto && (
        <>
          <label>
            {t("target")}
            <input value={target} onChange={e => update({ ...draft, target: e.target.value })} />
          </label>
          <label>
            {t("check")}
            <textarea value={check} onChange={e => update({ ...draft, check: e.target.value })} />
          </label>
        </>
      )}
      <div className="cc-row">
        <label>
          {t(auto ? "dutyAuto.freshness" : "freshness")}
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
        disabled={!board.writable || !valid || board.locked(change)}
        onClick={async () => {
          const receipt = await board.mutate(change, key);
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
  const sourceAvailable = boundSource(board.snapshot, projectId, sourceId);
  const source = sourceAvailable && sessions.find(session => session.id === sourceId);
  const sourceLabel = source ? source.title : sourceId;
  const auto = watchesRuns(duty);
  const unsupported = auto && board.snapshot.runHealth !== true;
  const history = incidents.filter(item => item.dutyId === id);
  const investigate = history.some(item => item.closedAtMs == null);
  const current = state === "active" && duty.coverage === "fresh" && !board.problem && !unsupported && sourceAvailable;
  const health = current ? duty.health : "unknown";
  const time = (ms: number) => formatDateTime(new Date(ms).toISOString(), i18n.language);
  return (
    <>
      <small>{project?.name ?? projectId}</small>
      <h1>{title}</h1>
      <b>{[t(`state.${state}`), t(`state.${duty.coverage}`), auto && health === "healthy" ? t("dutyAuto.clear") : t(`state.${health}`)].join(" · ")}</b>
      {auto
        ? <Fact label={t("dutyAuto.watch")} text={t("dutyAuto.scope")} />
        : (
            <>
              <Fact label={t("target")} text={target} />
              <p>{duty.check}</p>
            </>
          )}
      {unsupported && <small className="cc-warn">{t("dutyAuto.unsupported")}</small>}
      <small>{t(auto ? "dutyAuto.timeline" : "dutyTimeline", { interval: duty.freshnessMs / 60000, expires: time(duty.expiresAtMs) })}</small>
      <div className="cc-panel cc-pad">
        <h3>{t(auto ? "dutyAuto.report" : "evidence")}</h3>
        {duty.lastCheckMs != null && <small>{time(duty.lastCheckMs)}</small>}
        {duty.evidence && <p>{duty.evidence}</p>}
        {auto && !current ? <small>{t("dutyAuto.missing")}</small> : !duty.evidence && <p>{t("noEvidence")}</p>}
        {investigate && <p className="cc-warn">{t("dutyAuto.followUp")}</p>}
        <SourceLink desk={desk} sessionId={sourceId} disabled={!sourceAvailable} label={`${t(investigate ? "dutyAuto.investigate" : "sourceSession")} · ${sourceLabel}`} />
        {!sourceAvailable && <small>{t("dutyAuto.unavailable")}</small>}
      </div>
      {history.map(item => (
        <div key={item.id} className="cc-divider">
          <b>{t(item.closedAtMs != null ? "closed" : "incident")}</b>
          <small>
            {time(item.openedAtMs)}
            {item.closedAtMs != null && ` – ${time(item.closedAtMs)}`}
          </small>
          <p>{item.evidence}</p>
        </div>
      ))}
      <div className="cc-row">
        {controls[state].map((action) => {
          const change = { op: "controlDuty", id, revision, action } as const;
          return (
            <Confirm
              key={`${revision}:${action}`}
              label={t(`action.${action}`)}
              disabled={!board.writable || board.locked(change) || ((action === "activate" || action === "resume") && (project?.paused || !sourceAvailable || unsupported))}
              detail={`${board.host} · ${title} · ${sourceLabel} · ${auto ? t("dutyAuto.watch") : target} · ${t("controlHint")}`}
              onConfirm={() => void board.mutate(change)}
            />
          );
        })}
      </div>
      {state !== "ended" && (
        <details>
          <summary>{t("edit")}</summary>
          <small>{t("revision", { n: revision })}</small>
          <DutyForm key={revision} desk={desk} duty={duty} projectId={projectId} title={title} />
        </details>
      )}
    </>
  );
}
