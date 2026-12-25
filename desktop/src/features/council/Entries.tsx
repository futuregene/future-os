import type { CouncilEntry, CouncilMutation } from "@future-os/remote-protocol";
import type { StoredArtifact } from "../../integrations/storage/threadStore";
import type { Desk } from "./navigation";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { listArtifacts, listThreads } from "../../integrations/storage/threadStore";
import { formatDateTime } from "../../lib/date";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { FilePreviewOverlay } from "../filepreview/FilePreviewOverlay";
import { previewKindForPath } from "../filepreview/previewKind";
import { Confirm, Row } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

/** Local previews are resolved by the store, never by parsing model-authored paths. */
function RunFiles({ entry }: { entry: CouncilEntry }) {
  const { t } = useTranslation("council");
  const [file, setFile] = useState<StoredArtifact>();
  const kind = file?.path && previewKindForPath(file.path);
  const { data, loading } = useAsyncResource(async () => {
    const thread = (await listThreads()).find(row => row.agentSessionId === entry.sessionId && row.status === "active");
    return thread ? (await listArtifacts(thread.id)).filter(item => item.runId === entry.runId && item.path && !item.deletedAt && previewKindForPath(item.path)) : [];
  }, [entry.runId, entry.sessionId], [] as StoredArtifact[]);
  return (
    <div>
      <h3>{t("files")}</h3>
      <small>{t(loading ? "checking" : data.length ? "fileHint" : "noPreview")}</small>
      {data.map(item => <Row key={item.id} title={item.title} note={item.summary ?? undefined} onClick={() => setFile(item)} />)}
      {kind && file?.path && <FilePreviewOverlay open name={file.title} path={file.path} kind={kind} onClose={() => setFile(undefined)} />}
    </div>
  );
}

function Outcome({ entry, desk }: { entry: CouncilEntry; desk: Desk }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { id, revision } = entry;
  const [outcome, setOutcome] = useState<Extract<CouncilMutation, { op: "resolveWork" }>["outcome"]>("delivered");
  const [buildId, setBuildId] = useState(entry.buildId ?? "");
  const [evidence, setEvidence] = useState("");
  const fixed = outcome === "verified" || (outcome === "rework" && !!entry.buildId);
  const build = fixed ? entry.buildId : buildId.trim();
  return (
    <details>
      <summary>{t("recordOutcome")}</summary>
      <div className="cc-stack">
        <p>{t("outcomeHint")}</p>
        <select aria-label={t("outcome")} value={outcome} onChange={e => setOutcome(e.target.value as typeof outcome)}>
          {["delivered", "verified", "rework", "failed"].map(value => <option key={value} value={value} disabled={value === "verified" && entry.status !== "delivered"}>{t(`state.${value}`)}</option>)}
        </select>
        <input aria-label={t("build")} placeholder={t("build")} disabled={fixed} value={build ?? ""} onChange={e => setBuildId(e.target.value)} />
        <textarea aria-label={t("evidence")} placeholder={t("evidence")} value={evidence} onChange={e => setEvidence(e.target.value)} />
        <Confirm
          key={JSON.stringify([outcome, build, evidence])}
          label={t(`state.${outcome}`)}
          disabled={!board.writable || !build || !evidence.trim()}
          detail={[board.host, entry.title, build].join(" · ")}
          onConfirm={() => build && void board.mutate({ op: "resolveWork", id, revision, buildId: build, evidence, outcome })}
        />
      </div>
    </details>
  );
}

export function EntryDetail({ desk, entry }: { desk: Desk; entry: CouncilEntry }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const { id, sessionId, runId, buildId, projectId } = entry;
  const current = board.snapshot.entries.find(item => item.id === id);
  const project = board.snapshot.projects.find(item => item.id === projectId);
  const original = board.snapshot.entries.find(item => item.id === entry.sourceId && item.projectId === projectId && item.runId === runId);
  const key = JSON.stringify(["feedback", projectId, id, entry.revision, buildId]);
  const [feedback, update] = useCouncilDraft(board, key, "");
  const stale = current?.revision !== entry.revision || current?.buildId !== buildId || current?.projectId !== projectId;
  const disabled = stale || !board.writable;
  const revision = entry.revision;
  async function sendFeedback() {
    if (!buildId)
      return;
    const receipt = await board.mutate({ op: "feedback", sourceId: id, revision, text: feedback, buildId }, key);
    if (receipt?.status === "saved")
      update("");
  }
  return (
    <>
      <div className="cc-row">
        <span className="cc-pill">{t(`state.${entry.status}`)}</span>
        <small>{[project?.name, buildId, formatDateTime(new Date(entry.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
      </div>
      <h1>{entry.title}</h1>
      {stale && <p role="alert">{t("conflict")}</p>}
      {sessionId && <button type="button" className="cc-primary" disabled={!!board.problem} onClick={() => desk.conversation(sessionId)}>{t("conversation")}</button>}
      <p>{entry.text}</p>
      {original && <Row title={original.title} note={t("originalWork")} onClick={() => desk.go({ kind: "entry", entry: original })} />}
      {entry.accept && (
        <div>
          <h3>{t("accept")}</h3>
          <p>{entry.accept}</p>
        </div>
      )}
      {entry.evidence && (
        <div>
          <h3>{t("evidence")}</h3>
          <p>{entry.evidence}</p>
        </div>
      )}
      {runId && <small>{t("run", { id: runId })}</small>}
      {runId && sessionId && !board.peer && !board.problem && <RunFiles entry={entry} />}
      {board.peer && <small>{t("remoteFiles")}</small>}
      {buildId && ["delivered", "verified", "rework"].includes(entry.status) && (
        <div className="cc-stack">
          <h3>{t("feedback")}</h3>
          <small>{t("feedbackHint", { build: buildId })}</small>
          <textarea aria-label={t("feedback")} value={feedback} disabled={board.busy} onChange={e => update(e.target.value)} />
          <button type="button" className="cc-primary" disabled={!feedback.trim() || disabled} onClick={() => void sendFeedback()}>{t("sendFeedback")}</button>
        </div>
      )}
      {!stale && entry.kind === "work" && runId && ["accepted", "delivered", "verified", "rework", "failed"].includes(entry.status) && <Outcome entry={entry} desk={desk} />}
      {board.snapshot.entries.filter(item => item.sourceId === id).map(report => <Row key={report.id} title={report.title} note={report.buildId} onClick={() => desk.go({ kind: "entry", entry: report })} />)}
      <div className="cc-row">
        {(["pinned", "seen", "folded"] as const).map(flag => (
          <button
            className="cc-sub"
            type="button"
            disabled={disabled}
            key={flag}
            onClick={async () => {
              const receipt = await board.mutate({ op: "mark", id, revision, [flag]: !entry[flag] });
              if (receipt?.status === "saved")
                desk.back();
            }}
          >
            {t(`mark.${flag}${entry[flag] ? "Off" : "On"}`)}
          </button>
        ))}
        <Confirm
          disabled={disabled || ["pending", "unknown"].includes(entry.status)}
          label={t("forget")}
          detail={t("forgetHint", { host: board.host })}
          onConfirm={async () => {
            const receipt = await board.mutate({ op: "forgetEntry", id, revision, projectId: projectId ?? "" });
            if (receipt?.status === "saved")
              desk.back();
          }}
        />
      </div>
    </>
  );
}

export function Receipts({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { entries, receipts } = board.snapshot;
  const missing = Array.from(board.book.pending.values(), pending => pending.requestId).filter(id => !receipts.some(item => item.requestId === id));
  return (
    <>
      <h1>{t("receipts")}</h1>
      <small>{t("receiptHint")}</small>
      {missing.map(id => (
        <p key={id}>
          {t("unconfirmed")}
          {" "}
          ·
          {" "}
          {id}
        </p>
      ))}
      {receipts.map((receipt) => {
        const entry = entries.find(item => item.id === receipt.entryId);
        return (
          <div className="cc-stack cc-divider" key={receipt.requestId}>
            <b>{t(`receipt.${receipt.status}`)}</b>
            <small>{[receipt.requestId, receipt.runId, receipt.sessionId].filter(Boolean).join(" · ")}</small>
            {entry && <Row title={entry.title} onClick={() => desk.go({ kind: "entry", entry })} />}
            {receipt.sessionId && <button type="button" disabled={!!board.problem} onClick={() => desk.conversation(receipt.sessionId!)}>{t("conversation")}</button>}
          </div>
        );
      })}
    </>
  );
}
