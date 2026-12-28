import type { CouncilEntry, CouncilPreview } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { BriefState } from "./BriefState";
import { entryTone, sourceWork } from "./navigation";
import { Outcome, ReportFrame, WorkEvidence } from "./Preview";
import { canPreview, checkedPreview, currentEntry } from "./proof";
import { Confirm, Fact, RecordDetails, Row, SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";
import { WorkControl } from "./WorkControl";

// A delivered result is one page, not a dossier. The report page replaces all
// bookkeeping once a version is recorded; before that the record control sits
// collapsed under the same page so the result can still be accepted.
function reportArtifact(entry: CouncilEntry, stale: boolean, blocked: boolean) {
  if (entry.kind !== "work" || stale || blocked || !["accepted", "delivered", "verified"].includes(entry.status))
    return undefined;
  const available = (entry.artifacts ?? []).filter(item => canPreview(entry, item));
  if (entry.artifactId !== undefined)
    return available.find(item => item.id === entry.artifactId);
  return available.length === 1 ? available[0] : undefined;
}

export function EntryDetail({ desk, entry, artifactId }: { desk: Desk; entry: CouncilEntry; artifactId?: string }) {
  const { board } = desk;
  const stale = !currentEntry(entry, board.snapshot);
  const artifact = artifactId && !stale && !board.problem
    ? entry.artifacts?.find(item => item.id === artifactId && canPreview(entry, item))
    : reportArtifact(entry, stale, !!board.problem);
  const key = artifact
    ? JSON.stringify([entry.id, entry.revision, artifact.id, artifact.title, entry.artifactId, entry.artifactDigest, board.host, board.peer?.bridgeInstanceId, board.snapshot.scopeId])
    : "";
  const inspectRef = useRef(board.inspect);
  inspectRef.current = board.inspect;
  const [report, setReport] = useState<CouncilPreview | null>(null);
  const [invalid, setInvalid] = useState(false);
  useEffect(() => {
    setReport(null);
    setInvalid(false);
    if (!artifact)
      return;
    let live = true;
    inspectRef.current({ op: "preview", id: entry.id, revision: entry.revision, artifactId: artifact.id }, view => checkedPreview(entry, artifact, view))
      .then((proof) => {
        if (live && (artifactId || proof.mime === "text/html"))
          setReport(proof);
      })
      .catch(() => {
        if (live && artifactId)
          setInvalid(true);
      });
    return () => {
      live = false;
    };
  }, [key, artifactId, artifact, entry]);
  const { t } = useTranslation("council");
  if (artifactId && (!artifact || invalid))
    return <p role="alert">{t("invalidPreview")}</p>;
  if (artifactId && !report)
    return <p role="status">{t("checking")}</p>;
  if (artifact && report?.mime === "text/html") {
    return (
      <>
        <ReportFrame title={entry.title} html={report.content} />
        {entry.status === "accepted" && (
          <section className="cc-stack">
            <Outcome entry={entry} board={board} previews={[report]} preselect={report.id} />
          </section>
        )}
      </>
    );
  }
  return <EntryDetailBody desk={desk} entry={entry} preview={report ?? undefined} />;
}

function EntryDetailBody({ desk, entry, preview }: { desk: Desk; entry: CouncilEntry; preview?: CouncilPreview }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const { id, sessionId, runId, buildId, projectId } = entry;
  const project = board.snapshot.projects.find(item => item.id === projectId);
  const original = sourceWork(entry, board.snapshot.entries);
  const excerpt = entry.kind === "result" && entry.status === "saved";
  const key = JSON.stringify(["feedback", projectId, id, entry.revision, buildId]);
  const [feedback, update] = useCouncilDraft(board, key, "");
  const stale = !currentEntry(entry, board.snapshot);
  const disabled = stale || !board.writable;
  const revision = entry.revision;
  async function sendFeedback(version: string) {
    const receipt = await board.mutate({ op: "feedback", sourceId: id, revision, text: feedback, buildId: version }, key);
    if (receipt?.status === "saved")
      update("");
  }
  return (
    <>
      <div className="cc-row">
        <BriefState tone={entryTone(entry)} />
        <small>{[project?.name ?? projectId, buildId, formatDateTime(new Date(entry.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
      </div>
      <h1>{entry.title}</h1>
      {stale && <p role="alert">{t("conflict")}</p>}
      {excerpt && <small>{t("excerpt")}</small>}
      <p>{entry.text}</p>
      {!stale && original && <Row title={original.title} note={t("originalWork")} onClick={() => desk.go({ kind: "entry", entry: original })} />}
      <Fact label={t("accept")} text={entry.accept} />
      <Fact label={t("evidence")} text={entry.evidence} />
      {!stale && !board.problem && entry.kind === "work" && <WorkEvidence key={board.peer?.bridgeInstanceId} preview={preview} entry={entry} desk={desk} />}
      <WorkControl desk={desk} entry={entry} />
      {entry.kind === "result" && !excerpt && <small>{t("noPreview")}</small>}
      {sessionId && !(board.snapshot.workControl && board.snapshot.entries.find(row => row.id === id)?.control && entry.kind === "work" && runId && !stale) && <SourceLink desk={desk} sessionId={sessionId} disabled={stale} />}
      {buildId?.trim() && ["delivered", "verified", "rework"].includes(entry.status) && (
        <details className="cc-feedback">
          <summary>
            {t("feedback")}
            {feedback.trim() && ` · ${t("settingsUnsaved")}`}
          </summary>
          <div className="cc-stack">
            <small>{t("feedbackHint", { build: buildId })}</small>
            <textarea aria-label={t("feedback")} value={feedback} disabled={board.busy} onChange={e => update(e.target.value)} />
            <button type="button" className="cc-primary" disabled={!feedback.trim() || disabled} onClick={() => void sendFeedback(buildId)}>{t("sendFeedback")}</button>
          </div>
        </details>
      )}
      {board.snapshot.entries.filter(item => item.sourceId === id && item.projectId === projectId && item.sessionId === sessionId && item.runId === runId).map(report => <Row key={report.id} title={report.title} note={report.buildId} onClick={() => desk.go({ kind: "entry", entry: report })} />)}
      <details className="cc-organize">
        <summary>{t("organizeEntry")}</summary>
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
        {runId && <small className="cc-digest">{t("run", { id: runId })}</small>}
      </details>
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
        <div key={id} className="cc-row">
          <strong className="cc-warn">{t("unconfirmed")}</strong>
          <RecordDetails text={id} />
        </div>
      ))}
      {receipts.map((receipt) => {
        const entry = entries.find(item => item.id === receipt.entryId && (!receipt.sessionId || receipt.sessionId === item.sessionId) && (!receipt.runId || receipt.runId === item.runId));
        return (
          <div className="cc-stack cc-divider" key={receipt.requestId}>
            <div className="cc-row">
              <b className="cc-grow">{t(`receipt.${receipt.status}`)}</b>
              <RecordDetails text={[receipt.requestId, receipt.runId, receipt.sessionId].filter(Boolean).join(" · ")} />
            </div>
            {receipt.status === "rejected" && receipt.detail === "COUNCIL_EXPIRED" && <small>{t("expiredRequest")}</small>}
            {entry && <Row title={entry.title} note={board.snapshot.projects.find(p => p.id === entry.projectId)?.name} onClick={() => desk.go({ kind: "entry", entry })} />}
            {receipt.sessionId && <SourceLink desk={desk} sessionId={receipt.sessionId} />}
          </div>
        );
      })}
    </>
  );
}
