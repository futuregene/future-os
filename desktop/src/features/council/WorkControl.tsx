import type { CouncilEntry, CouncilInvolvement, CouncilMutation, CouncilWorkControl } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { ChevronRight, History, Pause, Play, Square } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { currentEntry } from "./proof";
import { SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

type Control = Extract<CouncilMutation, { op: "controlWork" }>;
type Action = Control["action"];
const modes: CouncilInvolvement[] = ["delegate", "decisions", "lead"];

export function Agreement({ mode, change, phase, accept, readOnly }: { mode: CouncilInvolvement; change: (mode: CouncilInvolvement) => void; phase: string; accept: string; readOnly: boolean }) {
  const { t } = useTranslation("council");
  return (
    <div className="cc-agreement cc-row">
      <label>
        {t("steer.agreement")}
        <select value={mode} onChange={e => change(e.target.value as CouncilInvolvement)}>
          {modes.map(value => <option key={value} value={value}>{t(`steer.mode.${value}`)}</option>)}
        </select>
      </label>
      <small className="cc-grow">{[t(phase), t(`steer.summary.${mode}`), t(readOnly ? "steer.noTools" : "steer.limits"), accept.trim() && t("steer.goal", { accept })].filter(Boolean).join(" · ")}</small>
    </div>
  );
}

function Timeline({ control }: { control: CouncilWorkControl }) {
  const { t, i18n } = useTranslation("council");
  return (
    <section className="cc-timeline">
      <ol>
        {control.events.map(({ kind, atMs, text }, index) => (
          <li key={JSON.stringify([atMs, kind, index])}>
            <small>{formatDateTime(new Date(atMs).toISOString(), i18n.language)}</small>
            <div>
              <b>{t([`steer.event.${kind}`, "steer.event.unknown"])}</b>
              {text && <p dir="auto">{text}</p>}
            </div>
          </li>
        ))}
      </ol>
    </section>
  );
}

function Actions({ desk, entry, control }: { desk: Desk; entry: CouncilEntry; control: CouncilWorkControl }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const { version, mode, paused, active, pending, stop } = control;
  const { id, revision, sessionId, runId, projectId } = entry;
  // Keep an open confirmation pinned even if polling returns a newer version.
  const [selection, setSelection] = useState<{ action: Action; version: number }>();
  const action = selection?.action;
  const editing = action === "supplement" || action === "redirect";
  const key = JSON.stringify(["control", id, revision, sessionId, runId, projectId, selection?.version, action]);
  const [text, update] = useCouncilDraft(board, key, "");
  const change: Control = { op: "controlWork", id, revision, sessionId: sessionId!, runId: runId!, projectId, version, action: action ?? "pause", ...(editing && { text }) };
  const locked = board.locked(change);
  const canStop = active && !stop && board.canSend;
  const canEdit = canStop && !paused && !pending;
  const disabled = !board.writable || locked || pending?.state === "unknown" || pending?.state === "sending";
  const waiting = board.snapshot.sessions.some(s => s.id === sessionId && s.runId === runId && s.status === "waiting");
  const pause = paused ? "resume" : "pause";
  function button(value: Action, blocked = false) {
    return (
      <button key={value} data-action={value} type="button" className="cc-sub" disabled={disabled || blocked} aria-pressed={action === value} onClick={() => setSelection({ action: value, version })}>
        {value === "pause" && <Pause size={14} />}
        {value === "resume" && <Play size={14} />}
        {value === "stop" && <Square size={14} />}
        {t(`steer.action.${value}`)}
      </button>
    );
  }
  async function submit() {
    const receipt = await board.mutate(change, editing ? key : undefined);
    if (receipt?.status === "saved")
      setSelection(undefined);
  }
  const stale = selection && (selection.version !== version || (!active && !waiting && !paused && action !== "cancelPending") || (editing && !canEdit) || (action === "stop" && !canStop));
  return (
    <div className="cc-work-actions">
      <div className="cc-row">
        <strong>{[t(`steer.mode.${mode}`), paused && t("steer.paused"), stop && t(`steer.stop.${stop}`)].filter(Boolean).join(" · ")}</strong>
        <small>{[t(control.phase), t(control.readOnly ? "steer.noTools" : "steer.limits")].join(" · ")}</small>
      </div>
      {pending && (
        <div className="cc-context">
          <small>{[t(`steer.action.${pending.kind}`), formatDateTime(new Date(pending.atMs).toISOString(), i18n.language)].join(" · ")}</small>
          <p dir="auto">{pending.text}</p>
          <strong>{t(`steer.pending.${pending.state}`)}</strong>
        </div>
      )}
      <div className="cc-row">
        {active && !pending && !stop && button("supplement", !canEdit)}
        {active && !pending && !stop && button("redirect", !canEdit)}
        {pending && ["waiting", "blocked"].includes(pending.state) && button("cancelPending")}
        {active && !stop && button("stop", !canStop)}
        {(active || waiting || paused) && (
          <details className="cc-management">
            <summary>{t("steer.manage")}</summary>
            <div className="cc-row">
              {button(pause)}
              {(active || waiting) && modes.filter(value => value !== mode).map(value => button(value))}
            </div>
          </details>
        )}
      </div>
      {locked && <small role="status">{t("unconfirmed")}</small>}
      {action && (
        <div className="cc-work-confirm">
          <b>{[board.host, entry.title, t(`steer.action.${action}`)].join(" · ")}</b>
          <p>{t(`steer.hint.${action}`)}</p>
          {editing && <textarea rows={3} aria-label={t(`steer.action.${action}`)} placeholder={t("steer.placeholder")} value={text} disabled={board.busy || stale} onChange={e => update(e.target.value)} />}
          <div className="cc-row">
            {stale && <small role="alert">{t("conflict")}</small>}
            <button type="button" className="cc-primary" disabled={disabled || stale || (editing && !text.trim())} onClick={() => void submit()}>{t("confirm", { label: t(`steer.action.${action}`) })}</button>
            <button type="button" onClick={() => setSelection(undefined)}>{t("cancel")}</button>
          </div>
        </div>
      )}
    </div>
  );
}

export function WorkControl({ desk, entry, card }: { desk: Desk; entry: CouncilEntry; card?: boolean }) {
  const { t } = useTranslation("council");
  const view = desk.board.snapshot;
  const control = view.entries.find(row => row.id === entry.id)?.control;
  if (!view.workControl || !control || entry.kind !== "work" || !entry.runId || !entry.sessionId || !currentEntry(entry, view))
    return null;
  const project = view.projects.find(p => p.id === entry.projectId);
  return (
    <section className={card ? "cc-panel cc-active-work" : "cc-work-detail"}>
      <div className="cc-row">
        {card && (
          <button type="button" className="cc-grow cc-work-title" onClick={() => desk.go({ kind: "entry", entry })}>
            <span>
              <small>{[project?.name, t(`state.${control.active ? "running" : entry.status}`)].filter(Boolean).join(" · ")}</small>
              <b dir="auto">{entry.title}</b>
            </span>
            <ChevronRight size={16} />
          </button>
        )}
        {card && (
          <button className="cc-link cc-process" type="button" onClick={() => desk.go({ kind: "entry", entry })}>
            <History size={16} />
            {t("steer.timeline")}
          </button>
        )}
        <SourceLink desk={desk} sessionId={entry.sessionId} />
      </div>
      <Actions key={JSON.stringify([entry.id, entry.revision, entry.projectId, entry.sessionId, entry.runId])} desk={desk} entry={entry} control={control} />
      {!card && (
        <details open={control.active}>
          <summary>{t("steer.timeline")}</summary>
          <Timeline control={control} />
        </details>
      )}
    </section>
  );
}
