import type { CouncilEntry, CouncilPreview, CouncilVersion } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { Ellipsis, Quote, Trash2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { ArtifactReader, VersionBar } from "./ArtifactReview";
import { BriefState } from "./BriefState";
import { delivered, entryTone, sourceWork } from "./navigation";
import { Outcome, WorkEvidence } from "./Preview";
import { canPreview, checkedPreview, currentEntry, PAGES_MIME, previewVersion } from "./proof";
import { Confirm, Fact, RecordDetails, Row, SourceLink } from "./Shared";
import { useCouncilDraft } from "./useCouncil";
import { WorkControl } from "./WorkControl";

export function ResultPage({ desk, entry, options }: { desk: Desk; entry: CouncilEntry; options: boolean }) {
  const { t } = useTranslation("council");
  const [open, setOpen] = useState(options);
  const [confirm, setConfirm] = useState(false);
  const [editSlot, setEditSlot] = useState<HTMLDivElement | null>(null);
  const [tools, setTools] = useState<HTMLDivElement | null>(null);
  const toggleRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open)
      return;
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !panelRef.current?.contains(event.target) && !toggleRef.current?.contains(event.target)) {
        setConfirm(false);
        setOpen(false);
      }
    }
    function escape(event: KeyboardEvent) {
      if (event.key === "Escape" && !event.isComposing && !document.querySelector("[aria-modal=\"true\"]")) {
        event.stopPropagation();
        setConfirm(false);
        setOpen(false);
        toggleRef.current?.focus();
      }
    }
    document.addEventListener("pointerdown", dismiss);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open]);
  const stale = !currentEntry(entry, desk.board.snapshot);
  const removeDisabled = stale || !desk.board.writable || desk.board.busy || ["pending", "unknown"].includes(entry.status);
  return (
    <>
      <div className="cc-row cc-result-title">
        <h1 className="cc-grow" dir="auto">{entry.title}</h1>
        <div className="cc-result-edit" ref={setEditSlot} />
        <button
          ref={toggleRef}
          type="button"
          className="cc-result-toggle"
          aria-label={t("resultOptions", { title: entry.title })}
          aria-expanded={open}
          onClick={() => {
            setConfirm(false);
            setOpen(!open);
          }}
        >
          <Ellipsis size={20} />
        </button>
        <div className="cc-result-options" hidden={!open} ref={panelRef}>
          <div className="cc-stack">
            {desk.quote && !stale && (
              <button className="cc-link" type="button" onClick={() => desk.quote?.({ id: `entry:${entry.id}`, revision: entry.revision })}>
                <Quote size={15} />
                {t("chat.discuss")}
              </button>
            )}
            <div className="cc-stack" ref={setTools} />
            {confirm
              ? (
                  <div className="cc-stack cc-delete-confirm" role="group" aria-label={t("deleteResult")}>
                    <small>{t("deleteResultHint", { host: desk.board.host })}</small>
                    <div className="cc-row">
                      <button
                        className="cc-primary"
                        type="button"
                        disabled={removeDisabled}
                        onClick={async () => {
                          const receipt = await desk.board.mutate({ op: "forgetEntry", id: entry.id, revision: entry.revision, projectId: entry.projectId ?? "" });
                          if (receipt?.status === "saved")
                            desk.back();
                          else
                            setConfirm(false);
                        }}
                      >
                        {t("confirm", { label: t("deleteResult") })}
                      </button>
                      <button type="button" onClick={() => setConfirm(false)}>{t("cancel")}</button>
                    </div>
                  </div>
                )
              : (
                  <button className="cc-delete" type="button" disabled={removeDisabled} onClick={() => setConfirm(true)}>
                    <Trash2 size={15} />
                    {t("deleteResult")}
                  </button>
                )}
          </div>
        </div>
      </div>
      {tools && <EntryDetail desk={desk} entry={entry} tools={tools} editSlot={editSlot ?? undefined} closeTools={() => setOpen(false)} />}
    </>
  );
}

function reportArtifacts(entry: CouncilEntry, stale: boolean, blocked: boolean, result: boolean) {
  if (entry.kind !== "work" || stale || blocked || !["accepted", "delivered", "verified"].includes(entry.status))
    return [];
  const available = (entry.artifacts ?? []).filter(item => canPreview(entry, item));
  if (entry.artifactId !== undefined) {
    const bound = available.find(item => item.id === entry.artifactId);
    return bound ? [bound] : [];
  }
  const pages = available.filter(item => item.mime === "text/html" || item.mime === PAGES_MIME);
  if (result && available.length === 1)
    return available;
  if (pages.length)
    return pages;
  // Hosts that do not publish mime still need the original probing fallback.
  return available.filter(item => item.mime === undefined);
}

export function EntryDetail({ desk, entry, artifactId, projectOutput, tools, editSlot, closeTools }: { desk: Desk; entry: CouncilEntry; artifactId?: string; projectOutput?: boolean; tools?: HTMLElement; editSlot?: HTMLElement; closeTools?: () => void }) {
  const { board } = desk;
  const stale = !currentEntry(entry, board.snapshot);
  const candidates = useMemo(() => {
    if (!artifactId)
      return reportArtifacts(entry, stale, !!board.problem, !!tools);
    if (stale || board.problem)
      return [];
    return entry.artifacts?.filter(item => item.id === artifactId && canPreview(entry, item)) ?? [];
  }, [entry, artifactId, stale, board.problem, tools]);
  const artifact = candidates[0];
  const key = artifact
    ? JSON.stringify([entry.id, entry.revision, candidates.map(item => [item.id, item.title]), entry.artifactId, entry.artifactDigest, board.host, board.peer?.bridgeInstanceId, board.snapshot.scopeId])
    : "";
  const inspectRef = useRef(board.inspect);
  inspectRef.current = board.inspect;
  const [report, setReport] = useState<CouncilPreview | null>(null);
  const [invalid, setInvalid] = useState(false);
  useEffect(() => {
    setReport(null);
    setInvalid(false);
    if (!candidates.length)
      return;
    let live = true;
    void (async () => {
      for (const candidate of candidates) {
        try {
          const proof = await inspectRef.current({ op: "preview", id: entry.id, revision: entry.revision, artifactId: candidate.id }, view => checkedPreview(entry, candidate, view));
          if (!live)
            return;
          if (artifactId || proof.mime === "text/html" || proof.mime === PAGES_MIME || ((projectOutput || tools) && entry.artifactId === candidate.id) || (tools && entry.artifacts?.length === 1)) {
            setReport(proof);
            return;
          }
        }
        catch {
          if (!live)
            return;
        }
      }
      if (live)
        setInvalid(true);
    })();
    return () => {
      live = false;
    };
  }, [key, artifactId, entry, projectOutput, candidates, tools]);
  const { t } = useTranslation("council");
  const series = entry.series;
  const [selected, setSelected] = useState<CouncilVersion>();
  const [historic, setHistoric] = useState<{ entry: CouncilEntry; preview: CouncilPreview }>();
  const [historicBusy, setHistoricBusy] = useState(false);
  const [historicError, setHistoricError] = useState(false);
  const scopeKey = JSON.stringify([entry.id, board.host, board.peer?.bridgeInstanceId, board.snapshot.scopeId]);
  useEffect(() => {
    setSelected(undefined);
    setHistoric(undefined);
    setHistoricBusy(false);
    setHistoricError(false);
  }, [scopeKey]);
  // An explicit link in an older chat turn must open that exact edition.
  const activeVersion = selected ?? series?.versions.find(v => v.workId === entry.id && v.artifactId === report?.id);
  const matchesCurrent = !!activeVersion && !!report && report.id === activeVersion.artifactId
    && report.digest === activeVersion.digest && entry.id === activeVersion.workId
    && entry.revision === activeVersion.revision && entry.runId === activeVersion.runId;
  const versionKey = activeVersion
    ? JSON.stringify([activeVersion.number, activeVersion.workId, activeVersion.revision, activeVersion.runId, activeVersion.artifactId, activeVersion.title, activeVersion.digest])
    : "";
  useEffect(() => {
    if (!activeVersion || !report || matchesCurrent) {
      setHistoric(undefined);
      setHistoricBusy(false);
      setHistoricError(false);
      return;
    }
    let live = true;
    setHistoricBusy(true);
    setHistoricError(false);
    setHistoric(undefined);
    void (async () => {
      try {
        const proof = await previewVersion(inspectRef.current, entry, activeVersion);
        if (live)
          setHistoric(proof);
      }
      catch {
        if (live)
          setHistoricError(true);
      }
      finally {
        if (live)
          setHistoricBusy(false);
      }
    })();
    return () => {
      live = false;
    };
  }, [versionKey, matchesCurrent, entry, report, activeVersion]);
  if (artifactId && (!artifact || invalid))
    return <p role="alert">{t("invalidPreview")}</p>;
  if (artifactId && !report)
    return <p role="status">{t("checking")}</p>;
  if (artifact && report && (report.mime === "text/html" || report.mime === PAGES_MIME)) {
    const latest = !activeVersion || activeVersion.number === series?.latest;
    const shown = activeVersion && !matchesCurrent ? historic : { entry, preview: report };
    const versions = (
      <VersionBar
        entry={entry}
        active={activeVersion}
        busy={historicBusy}
        onSelect={(version) => {
          setSelected(version);
          closeTools?.();
        }}
      />
    );
    const current = latest && (!activeVersion || matchesCurrent);
    const outcome = entry.status === "accepted" && current && <Outcome entry={entry} board={board} previews={[report]} preselect={report.id} />;
    return (
      <>
        {tools
          ? createPortal(
              <>
                {series?.id && series.versions.length > 1 && (
                  <details className="cc-result-versions">
                    <summary>{t("margins.versions")}</summary>
                    {versions}
                  </details>
                )}
                {outcome}
                {current && <EntryDetailBody desk={desk} entry={entry} mode="report" />}
              </>,
              tools,
            )
          : versions}
        {historicBusy
          ? <p role="status">{t("checking")}</p>
          : historicError
            ? <p role="alert">{t("invalidPreview")}</p>
            : shown && <ArtifactReader key={`${shown.preview.id}:${shown.preview.digest}`} desk={desk} entry={shown.entry} preview={shown.preview} canRevise={latest} editSlot={editSlot} closeTools={closeTools} />}
        {!tools && outcome}
      </>
    );
  }
  if (tools) {
    return (
      <>
        {createPortal(<EntryDetailBody desk={desk} entry={entry} mode="actions" />, tools)}
        {stale || board.problem
          ? <p role="alert">{t("conflict")}</p>
          : artifact && !report && !invalid
            ? <p role="status">{t("checking")}</p>
            : report
              ? <ArtifactReader desk={desk} entry={entry} preview={report} />
              : <p dir="auto">{entry.text}</p>}
      </>
    );
  }
  if (projectOutput) {
    if (stale || board.problem)
      return <p role="alert">{t("conflict")}</p>;
    if (report && report.mime !== "text/plain" && report.mime !== "text/html" && report.mime !== PAGES_MIME)
      return <img src={`data:${report.mime};base64,${report.content}`} alt={entry.title} />;
    // Deliveries made before HTML reports still have a readable final summary.
    return (
      <article className="cc-stack">
        <h1>{entry.title}</h1>
        <p style={{ whiteSpace: "pre-wrap" }}>{report?.content ?? entry.text}</p>
      </article>
    );
  }
  return <EntryDetailBody desk={desk} entry={entry} preview={report ?? undefined} />;
}

function EntryDetailBody({ desk, entry, preview, mode = "full" }: { desk: Desk; entry: CouncilEntry; preview?: CouncilPreview; mode?: "full" | "actions" | "report" }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const { id, sessionId, runId, buildId, projectId } = entry;
  const project = board.snapshot.projects.find(item => item.id === projectId);
  const original = sourceWork(entry, board.snapshot.entries);
  const excerpt = entry.kind === "result" && entry.status === "saved";
  const key = JSON.stringify(["feedback", projectId, id, entry.revision, buildId]);
  const [feedback, update] = useCouncilDraft(board, key, "");
  const stale = !currentEntry(entry, board.snapshot);
  const final = delivered(entry);
  const disabled = stale || !board.writable;
  const revision = entry.revision;
  async function sendFeedback(version: string) {
    const receipt = await board.mutate({ op: "feedback", sourceId: id, revision, text: feedback, buildId: version }, key);
    if (receipt?.status === "saved")
      update("");
  }
  const metadata = (
    <div className="cc-row">
      <BriefState tone={entryTone(entry)} />
      <small>{[project?.name ?? projectId, buildId, formatDateTime(new Date(entry.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
    </div>
  );
  const facts = (
    <>
      <Fact label={t("accept")} text={entry.accept} />
      <Fact label={t("evidence")} text={entry.evidence} />
    </>
  );
  const related = board.snapshot.entries.filter(item => item.sourceId === id && item.projectId === projectId && item.sessionId === sessionId && item.runId === runId).map(report => <Row key={report.id} title={report.title} note={report.buildId} onClick={() => desk.go({ kind: "entry", entry: report })} />);
  const control = !final && <WorkControl desk={desk} entry={entry} hideSource={mode !== "full"} />;
  return (
    <>
      {mode === "full" && metadata}
      {mode === "full" && <h1>{entry.title}</h1>}
      {stale && <p role="alert">{t("conflict")}</p>}
      {excerpt && <small>{t("excerpt")}</small>}
      {mode === "full" && <p>{entry.text}</p>}
      {!stale && original && <Row title={original.title} note={t("originalWork")} onClick={() => desk.go({ kind: "entry", entry: original })} />}
      {mode === "full" && facts}
      {mode !== "report" && !stale && !board.problem && entry.kind === "work" && <WorkEvidence key={board.peer?.bridgeInstanceId} preview={preview} entry={entry} desk={desk} compact={mode === "actions"} />}
      {mode === "full" && control}
      {mode === "full" && entry.kind === "result" && !excerpt && <small>{t("noPreview")}</small>}
      {sessionId && (mode !== "full" || !(board.snapshot.workControl && board.snapshot.entries.find(row => row.id === id)?.control && entry.kind === "work" && runId && !stale)) && <SourceLink desk={desk} sessionId={sessionId} disabled={stale} />}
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
      {mode === "full" && related}
      <details className="cc-organize">
        <summary>{t("organizeEntry")}</summary>
        {mode !== "full" && (
          <div className="cc-stack">
            {metadata}
            {facts}
            {control}
            {related}
          </div>
        )}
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
