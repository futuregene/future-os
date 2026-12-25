import type { CouncilEntry } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { sourceWork } from "./navigation";
import { WorkEvidence } from "./Preview";
import { currentEntry } from "./proof";
import { Confirm, Row } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

export function EntryDetail({ desk, entry }: { desk: Desk; entry: CouncilEntry }) {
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
      {excerpt && <small>{t("excerpt")}</small>}
      {sessionId && <button type="button" className="cc-primary" disabled={stale || !!board.problem || !board.snapshot.sessions.some(item => item.id === sessionId)} onClick={() => desk.conversation(sessionId)}>{t("conversation")}</button>}
      <p>{entry.text}</p>
      {!stale && original && <Row title={original.title} note={t("originalWork")} onClick={() => desk.go({ kind: "entry", entry: original })} />}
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
      {!stale && !board.problem && entry.kind === "work" && <WorkEvidence key={board.peer?.bridgeInstanceId} entry={entry} board={board} />}
      {entry.kind === "result" && !excerpt && <small>{t("noPreview")}</small>}
      {buildId && ["delivered", "verified", "rework"].includes(entry.status) && (
        <div className="cc-stack">
          <h3>{t("feedback")}</h3>
          <small>{t("feedbackHint", { build: buildId })}</small>
          <textarea aria-label={t("feedback")} value={feedback} disabled={board.busy} onChange={e => update(e.target.value)} />
          <button type="button" className="cc-primary" disabled={!feedback.trim() || disabled} onClick={() => void sendFeedback()}>{t("sendFeedback")}</button>
        </div>
      )}
      {board.snapshot.entries.filter(item => item.sourceId === id && item.projectId === projectId && item.sessionId === sessionId && item.runId === runId).map(report => <Row key={report.id} title={report.title} note={report.buildId} onClick={() => desk.go({ kind: "entry", entry: report })} />)}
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
        const entry = entries.find(item => item.id === receipt.entryId && (!receipt.sessionId || receipt.sessionId === item.sessionId) && (!receipt.runId || receipt.runId === item.runId));
        return (
          <div className="cc-stack cc-divider" key={receipt.requestId}>
            <b>{t(`receipt.${receipt.status}`)}</b>
            <small>{[receipt.requestId, receipt.runId, receipt.sessionId].filter(Boolean).join(" · ")}</small>
            {entry && <Row title={entry.title} onClick={() => desk.go({ kind: "entry", entry })} />}
            {receipt.sessionId && <button type="button" disabled={!!board.problem || !board.snapshot.sessions.some(s => s.id === receipt.sessionId)} onClick={() => desk.conversation(receipt.sessionId!)}>{t("conversation")}</button>}
          </div>
        );
      })}
    </>
  );
}
