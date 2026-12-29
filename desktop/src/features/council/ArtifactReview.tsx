import type { CouncilAnchor, CouncilDocument, CouncilEntry, CouncilMutation, CouncilNote, CouncilPreview, CouncilVersion } from "@future-os/remote-protocol";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import type { Desk } from "./navigation";
import type { Pick } from "./ReviewPopover";
import { councilAnchor, councilDocument, councilEntirePage, councilGeneralNote, councilReviewBatch, councilReviewHtml } from "@future-os/remote-protocol";
import { ChevronLeft, ChevronRight, LoaderCircle, MessageCircle, PenLine, Plus, Send, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { PAGES_MIME } from "./proof";
import { ReviewPopover } from "./ReviewPopover";
import { useCouncilDraft } from "./useCouncil";
import "./artifact-review.css";

export interface ReviewDraft {
  mode: "ask" | "revise";
  notes: CouncilNote[];
  general?: string;
}

const emptyDraft: ReviewDraft = { mode: "revise", notes: [] };
const MAX_NOTES = 12;

function clamp01(value: number) {
  return Math.max(0, Math.min(1, value));
}

function chars(value: string) {
  return [...value].length;
}

// Older hosts keep the exact plain report frame they had before annotations.
const fit = `<script>(()=>{const send=()=>{try{parent.postMessage({type:"futureos-report-height",height:Math.max(document.documentElement.scrollHeight,document.body?document.body.scrollHeight:0)},"*")}catch(e){}};addEventListener("load",send);addEventListener("resize",send);try{new ResizeObserver(send).observe(document.documentElement)}catch(e){}setTimeout(send,60);setTimeout(send,500)})()</script>`;

function framed(html: string) {
  const at = html.toLowerCase().lastIndexOf("</body>");
  return at < 0 ? html + fit : `${html.slice(0, at)}${fit}${html.slice(at)}`;
}

function PlainReportFrame({ title, html }: { title: string; html: string }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState(0);
  useEffect(() => {
    function resize(event: MessageEvent) {
      if (event.source !== ref.current?.contentWindow || event.data?.type !== "futureos-report-height")
        return;
      const value = Number(event.data.height);
      if (Number.isFinite(value) && value > 0)
        setHeight(Math.min(60000, Math.max(320, Math.ceil(value))));
    }
    window.addEventListener("message", resize);
    return () => window.removeEventListener("message", resize);
  }, []);
  return (
    <iframe
      ref={ref}
      className="cc-report"
      title={title}
      sandbox="allow-scripts"
      srcDoc={framed(html)}
      style={height ? { height: `${height}px` } : undefined}
    />
  );
}

function AnnotateFrame({ title, html, pins, onPick }: {
  title: string;
  html: string;
  pins: string;
  onPick: (anchor: CouncilAnchor) => void;
}) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState(0);
  const pickRef = useRef(onPick);
  pickRef.current = onPick;
  const src = useMemo(() => {
    return councilReviewHtml(html, JSON.parse(pins) as CouncilAnchor[]);
  }, [html, pins]);
  useEffect(() => {
    function message(event: MessageEvent) {
      if (event.source !== ref.current?.contentWindow)
        return;
      const data = event.data as { type?: string; height?: number } | null;
      if (data?.type === "futureos-report-height") {
        const value = Number(data.height);
        if (Number.isFinite(value) && value > 0)
          setHeight(Math.min(60000, Math.max(320, Math.ceil(value))));
        return;
      }
      const anchor = councilAnchor(event.data);
      if (anchor)
        pickRef.current(anchor);
    }
    window.addEventListener("message", message);
    return () => window.removeEventListener("message", message);
  }, []);
  return (
    <iframe
      ref={ref}
      className="cc-report cc-report-annotate"
      title={title}
      sandbox="allow-scripts"
      srcDoc={src}
      style={height ? { height: `${height}px` } : undefined}
    />
  );
}

function PagedArtifact({ doc, pageIndex, onPage, annotating, notes, onPick, picking }: {
  doc: CouncilDocument;
  pageIndex: number;
  onPage: (index: number) => void;
  annotating: boolean;
  picking: boolean;
  notes: CouncilNote[];
  onPick: (anchor: CouncilAnchor) => void;
}) {
  const { t } = useTranslation("council");
  const [drag, setDrag] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const page = doc.pages[pageIndex]!;
  const marks = notes.map((note, index) => ({ note, index })).filter(({ note }) => note.page === pageIndex + 1 && !councilEntirePage(note));

  function pointerAt(event: PointerEvent<HTMLDivElement>) {
    const rect = event.currentTarget.getBoundingClientRect();
    if (!rect.width || !rect.height)
      return;
    return { x: clamp01((event.clientX - rect.left) / rect.width), y: clamp01((event.clientY - rect.top) / rect.height) };
  }

  function down(event: PointerEvent<HTMLDivElement>) {
    if (!annotating || (event.pointerType === "mouse" && event.button !== 0))
      return;
    const point = pointerAt(event);
    if (!point)
      return;
    try {
      event.currentTarget.setPointerCapture(event.pointerId);
    }
    catch {
      // Pointer capture is a convenience, not a requirement for marking.
    }
    setDrag({ x0: point.x, y0: point.y, x1: point.x, y1: point.y });
  }

  function move(event: PointerEvent<HTMLDivElement>) {
    if (!drag || !annotating)
      return;
    const point = pointerAt(event);
    if (point)
      setDrag(current => current && { ...current, x1: point.x, y1: point.y });
  }

  function up(event: PointerEvent<HTMLDivElement>) {
    if (!drag || !annotating)
      return;
    const point = pointerAt(event) ?? { x: drag.x1, y: drag.y1 };
    const x = Math.min(drag.x0, point.x);
    const y = Math.min(drag.y0, point.y);
    const width = Math.abs(point.x - drag.x0);
    const height = Math.abs(point.y - drag.y0);
    const tiny = width < 0.015 && height < 0.015;
    setDrag(null);
    onPick({
      page: pageIndex + 1,
      x: tiny ? drag.x0 : x,
      y: tiny ? drag.y0 : y,
      width: tiny ? 0 : width,
      height: tiny ? 0 : height,
      quote: "",
    });
  }

  function key(event: KeyboardEvent<HTMLDivElement>) {
    if (!annotating || (event.key !== "Enter" && event.key !== " "))
      return;
    event.preventDefault();
    onPick({ page: pageIndex + 1, x: 0.5, y: 0.5, width: 0, height: 0, quote: "" });
  }

  const draftRect = drag
    ? (() => {
        const x = Math.min(drag.x0, drag.x1);
        const y = Math.min(drag.y0, drag.y1);
        const width = Math.abs(drag.x1 - drag.x0);
        const height = Math.abs(drag.y1 - drag.y0);
        return { x, y, width, height, tiny: width < 0.015 && height < 0.015 };
      })()
    : undefined;

  return (
    <div className="cc-doc" data-format={doc.format}>
      <div className="cc-doc-bar">
        <span className="cc-doc-format">{doc.format.toUpperCase()}</span>
        <span className="cc-doc-name" title={doc.name}>{doc.name}</span>
        <div className="cc-doc-nav">
          <button type="button" aria-label={t("margins.prevPage")} title={t("margins.prevPage")} disabled={picking || pageIndex <= 0} onClick={() => onPage(pageIndex - 1)}>
            <ChevronLeft size={16} />
          </button>
          <span className="cc-doc-count" aria-live="polite">{t("margins.pageOf", { n: pageIndex + 1, total: doc.pages.length })}</span>
          <button type="button" aria-label={t("margins.nextPage")} title={t("margins.nextPage")} disabled={picking || pageIndex >= doc.pages.length - 1} onClick={() => onPage(pageIndex + 1)}>
            <ChevronRight size={16} />
          </button>
        </div>
      </div>
      <div
        className="cc-page-stage"
        data-annotating={annotating || undefined}
        role="group"
        aria-label={t("margins.pageSurface", { n: pageIndex + 1 })}
        tabIndex={annotating ? 0 : undefined}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={() => setDrag(null)}
        onKeyDown={key}
      >
        <img
          src={`data:image/jpeg;base64,${page.image}`}
          alt={t("margins.pageAlt", { name: doc.name, n: pageIndex + 1 })}
          draggable={false}
        />
        <div className="cc-page-marks">
          {marks.map(({ note, index }) => (note.width > 0 || note.height > 0
            ? (
                <span key={index} className="cc-mark cc-mark-area" style={{ left: `${note.x * 100}%`, top: `${note.y * 100}%`, width: `${note.width * 100}%`, height: `${note.height * 100}%` }}>
                  <b>{index + 1}</b>
                </span>
              )
            : (
                <span key={index} className="cc-mark cc-mark-point" style={{ left: `${note.x * 100}%`, top: `${note.y * 100}%` }}>
                  <b>{index + 1}</b>
                </span>
              )))}
          {draftRect && (draftRect.tiny
            ? <span className="cc-mark cc-mark-point cc-mark-draft" style={{ left: `${draftRect.x * 100}%`, top: `${draftRect.y * 100}%` }} />
            : <span className="cc-mark cc-mark-area cc-mark-draft" style={{ left: `${draftRect.x * 100}%`, top: `${draftRect.y * 100}%`, width: `${draftRect.width * 100}%`, height: `${draftRect.height * 100}%` }} />)}
        </div>
      </div>
      {!!page.text.trim() && (
        <details className="cc-doc-text">
          <summary>{t("margins.pageText")}</summary>
          <p dir="auto">{page.text}</p>
        </details>
      )}
    </div>
  );
}

interface ReaderProps {
  desk: Desk;
  entry: CouncilEntry;
  preview: CouncilPreview;
  canRevise?: boolean;
  compact?: boolean;
  tools?: HTMLElement;
  closeTools?: () => void;
}

export function ArtifactReader({ desk, entry, preview, canRevise = true, compact, tools, closeTools }: ReaderProps) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const chat = board.snapshot.chat;
  const pages = preview.mime === PAGES_MIME;
  const reviewable = preview.mime === "text/html" || pages;
  const supported = chat?.annotations === true && chat.routing === true && chat.automatic === true && reviewable;
  const doc = useMemo(() => pages ? councilDocument(preview.content) : undefined, [pages, preview.content]);
  const draftKey = useMemo(() => JSON.stringify(["review", entry.id, entry.revision, entry.runId ?? "", entry.sessionId ?? "", preview.id, preview.digest]), [entry.id, entry.revision, entry.runId, entry.sessionId, preview.id, preview.digest]);
  const [draft, update] = useCouncilDraft<ReviewDraft>(board, draftKey, emptyDraft);
  const notes = Array.isArray(draft.notes) ? draft.notes.slice(0, MAX_NOTES) : [];
  const mode: "ask" | "revise" = draft.mode === "revise" && canRevise ? "revise" : "ask";
  const [annotating, setAnnotating] = useState(false);
  const [pageIndex, setPageIndex] = useState(0);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState("");
  const [pick, setPick] = useState<Pick>();
  const listRef = useRef<HTMLOListElement>(null);
  const generalRef = useRef<HTMLTextAreaElement>(null);
  const safePage = doc ? Math.min(pageIndex, doc.pages.length - 1) : 0;
  const general = draft.general ?? "";
  const limit = notes.length >= MAX_NOTES;
  const busy = sending || !!pick;

  useEffect(() => {
    setAnnotating(false);
    setPageIndex(0);
    setSending(false);
    setError("");
    setPick(undefined);
  }, [draftKey]);

  useEffect(() => {
    const list = listRef.current;
    if (list)
      list.scrollTop = list.scrollHeight;
  }, [notes.length]);

  // Only coordinates go into the untrusted report frame, never comments.
  const pinKey = JSON.stringify(notes.map(n => councilEntirePage(n) ? councilGeneralNote(n.page, "") : { page: n.page, x: n.x, y: n.y }));

  function addNote(anchor: CouncilAnchor) {
    if (!busy && !limit)
      setPick({ anchor, comment: "" });
  }

  function saveNote(comment: string) {
    if (!pick || sending)
      return;
    const note = { ...pick.anchor, comment };
    update({ ...draft, notes: pick.index === undefined ? [...notes, note] : notes.map((n, i) => i === pick.index ? note : n) });
    setPick(undefined);
  }

  function editNote(note: CouncilNote, index: number) {
    if (busy)
      return;
    setPageIndex(note.page - 1);
    setPick({ index, anchor: note, comment: note.comment });
  }

  // Match Apps: an unsaved overall comment also goes with the batch. Never
  // include an open element editor until the user explicitly adds it.
  const zh = i18n.language.toLowerCase().startsWith("zh");
  const trimmed = notes.map(note => ({ ...note, comment: note.comment.trim() }));
  const { notes: batch, text } = councilReviewBatch(trimmed, general, safePage + 1, mode, zh, preview.title, entry.series?.number ?? 1);
  const complete = batch.length > 0 && batch.length <= MAX_NOTES && batch.every(note => note.comment.length > 0 && chars(note.comment) <= 600);
  const change: CouncilMutation | undefined = supported && chat && complete && entry.runId
    ? {
        op: "chat",
        revision: chat.revision,
        automatic: true,
        routing: true,
        projectId: entry.projectId,
        text,
        review: {
          mode,
          workId: entry.id,
          revision: entry.revision,
          runId: entry.runId,
          artifactId: preview.id,
          digest: preview.digest,
          notes: batch,
        },
      }
    : undefined;
  const locked = !!change && board.locked(change);
  const canSend = !!change && complete && !busy && !board.busy && board.writable && board.canSend && !board.problem && !!entry.runId && !locked;

  async function send() {
    if (!change || !canSend)
      return;
    setSending(true);
    setError("");
    try {
      const receipt = await board.mutate(change, draftKey);
      if (receipt?.status === "saved") {
        setSending(false);
        if (desk.chat)
          desk.chat();
        else
          setAnnotating(false);
        return;
      }
      setError(t(receipt?.status === "rejected" ? "margins.rejected" : receipt?.status === "pending" || receipt?.status === "unknown" ? "margins.unconfirmed" : "margins.failed"));
    }
    catch {
      setError(t("margins.failed"));
    }
    finally {
      setSending(false);
    }
  }

  if (pages && !doc)
    return <p role="alert">{t("invalidPreview")}</p>;

  const bar = supported
    ? (
        <div className="cc-arev-bar">
          <button
            type="button"
            className="cc-sub cc-arev-toggle"
            aria-pressed={annotating}
            disabled={busy}
            onClick={() => {
              setError("");
              setAnnotating(value => !value);
              closeTools?.();
            }}
          >
            <PenLine size={15} />
            {annotating ? t("margins.done") : t("margins.annotate")}
          </button>
          {!!notes.length && <small className="cc-arev-count">{t("margins.noteCount", { n: notes.length, max: MAX_NOTES })}</small>}
          {annotating && <small className="cc-arev-hint">{t(pages ? "margins.pickPage" : "margins.pickHtml")}</small>}
          {!canRevise && <small className="cc-arev-version">{t("margins.oldOnly")}</small>}
        </div>
      )
    : null;

  const panel = annotating && supported && (
    <aside className="cc-arev-panel" aria-label={t("margins.panel")}>
      {!!notes.length && (
        <ol className="cc-arev-notes" ref={listRef} aria-label={t("margins.drafts")}>
          {notes.map((note, index) => (
            <li key={JSON.stringify([note.page, note.x, note.y, note.selector, notes.slice(0, index).filter(n => n.page === note.page && n.x === note.x && n.y === note.y && n.selector === note.selector).length])} className="cc-arev-note">
              <button
                type="button"
                className="cc-review-edit"
                aria-label={t("margins.edit", { n: index + 1 })}
                title={note.comment}
                disabled={busy}
                onClick={() => editNote(note, index)}
              >
                <span className="cc-arev-num">{index + 1}</span>
                <span className="cc-review-label" dir="auto">{pages ? t("margins.pageLoc", { page: note.page }) : note.quote || t(councilEntirePage(note) ? "margins.general" : "margins.htmlLoc")}</span>
                <span className="cc-review-text" dir="auto">{note.comment || t("margins.fill")}</span>
              </button>
              <button type="button" disabled={busy} aria-label={t("margins.remove", { n: index + 1 })} className="cc-arev-remove" onClick={() => update({ ...draft, notes: notes.filter((_, i) => i !== index) })}>
                <X size={14} />
              </button>
            </li>
          ))}
        </ol>
      )}
      <div className="cc-review-input">
        <textarea
          className="cc-review-general"
          ref={generalRef}
          aria-label={t("margins.general")}
          rows={2}
          maxLength={600}
          placeholder={t("margins.generalHint")}
          value={general}
          disabled={busy}
          onChange={e => update({ ...draft, general: e.target.value })}
        />
        <button
          type="button"
          className="cc-sub cc-arev-add"
          title={t("margins.addNote")}
          aria-label={t("margins.addNote")}
          disabled={busy || limit || !general.trim()}
          onClick={() => {
            update({ ...draft, notes: [...notes, councilGeneralNote(safePage + 1, general)], general: "" });
            generalRef.current?.focus();
          }}
        >
          <Plus size={15} />
          {t("margins.add")}
        </button>
      </div>
      <div className="cc-arev-send-row">
        <fieldset className="cc-arev-modes" aria-label={t("margins.purpose")}>
          <label title={t("margins.askHint")}>
            <input type="radio" name={`cc-review-mode:${draftKey}`} checked={mode === "ask"} disabled={busy} onChange={() => update({ ...draft, mode: "ask" })} />
            {t("margins.ask")}
          </label>
          <label title={t(!canRevise ? "margins.reviseOld" : "margins.reviseHint")}>
            <input type="radio" name={`cc-review-mode:${draftKey}`} checked={mode === "revise"} disabled={!canRevise || busy} onChange={() => update({ ...draft, mode: "revise" })} />
            {t("margins.revise")}
          </label>
        </fieldset>
        {desk.chat && (
          <button type="button" className="cc-sub cc-arev-chat" title={t("margins.backToChat")} aria-label={t("margins.backToChat")} disabled={busy} onClick={() => desk.chat?.()}>
            <MessageCircle size={16} />
          </button>
        )}
        <button type="button" className="cc-primary cc-arev-send" disabled={!canSend} onClick={() => void send()}>
          {sending ? <LoaderCircle size={15} className="animate-spin" /> : <Send size={15} />}
          {sending ? t("margins.sending") : mode === "revise" ? t("margins.sendRevise", { n: batch.length }) : t("margins.sendAsk", { n: batch.length })}
        </button>
      </div>
      {!canRevise && <small>{t("margins.reviseOld")}</small>}
      {limit && <small role="status">{t("margins.limit")}</small>}
      {error && <small role="alert" className="cc-arev-error cc-warn">{error}</small>}
      {!board.canSend && <small className="cc-arev-hint">{t("margins.offline")}</small>}
    </aside>
  );

  let content: ReactNode;
  if (preview.mime === "text/html") {
    content = supported && annotating
      ? <AnnotateFrame title={entry.title} html={preview.content} pins={pinKey} onPick={addNote} />
      : <PlainReportFrame title={entry.title} html={preview.content} />;
  }
  else if (pages) {
    content = (
      <PagedArtifact
        doc={doc!}
        pageIndex={safePage}
        onPage={setPageIndex}
        annotating={supported && annotating}
        notes={notes}
        onPick={addNote}
        picking={busy}
      />
    );
  }
  else if (preview.mime === "text/plain") {
    content = <pre dir="auto">{preview.content}</pre>;
  }
  else {
    content = <img src={`data:${preview.mime};base64,${preview.content}`} alt={entry.title} />;
  }

  return (
    <div className={`cc-arev${annotating ? " is-annotating" : ""}${compact ? " cc-arev-compact" : ""}`}>
      {tools && !annotating ? createPortal(bar, tools) : bar}
      <div className="cc-arev-body">
        <div className="cc-arev-main">
          {content}
          {pick && annotating && supported && <ReviewPopover pick={pick} number={(pick.index ?? notes.length) + 1} onSave={saveNote} onCancel={() => setPick(undefined)} />}
        </div>
        {panel}
      </div>
    </div>
  );
}

export function VersionBadge({ entry }: { entry: CouncilEntry }) {
  const { t } = useTranslation("council");
  const series = entry.series;
  if (!series || !series.id)
    return null;
  return (
    <span className="cc-version-badge" title={t("margins.versionTitle", { n: series.number, latest: series.latest })}>
      {t("margins.versionShort", { n: series.number })}
    </span>
  );
}

export function VersionBar({ entry, active, busy, onSelect }: {
  entry: CouncilEntry;
  active?: CouncilVersion;
  busy?: boolean;
  onSelect: (version: CouncilVersion) => void;
}) {
  const { t, i18n } = useTranslation("council");
  const series = entry.series;
  if (!series || !series.id || series.versions.length < 2)
    return null;
  const selected = active ?? series.versions[0]!;
  const format = new Intl.DateTimeFormat(i18n.language, { month: "short", day: "numeric" });
  const latest = selected.number === series.latest;
  return (
    <div className="cc-versions" role="group" aria-label={t("margins.versions")}>
      <div className="cc-versions-head">
        <strong>{t("margins.versions")}</strong>
        <small className="cc-version-meta">
          {t(latest ? "margins.latestVersion" : "margins.historicalVersion", { n: selected.number })}
        </small>
      </div>
      <div className="cc-versions-list">
        {series.versions.map((version) => {
          const date = format.format(new Date(version.atMs));
          const picked = version.number === selected.number && version.artifactId === selected.artifactId;
          return (
            <button
              key={`${version.number}:${version.artifactId}`}
              type="button"
              className="cc-version-chip"
              aria-pressed={picked}
              aria-label={t(version.number === series.latest ? "margins.versionLabelLatest" : "margins.versionLabel", { n: version.number, date })}
              title={t(version.number === series.latest ? "margins.versionLabelLatest" : "margins.versionLabel", { n: version.number, date })}
              disabled={busy}
              onClick={() => onSelect(version)}
            >
              {t("margins.versionShort", { n: version.number })}
              <small>{date}</small>
            </button>
          );
        })}
      </div>
      <small className="cc-version-meta" title={selected.digest}>
        {selected.title}
        {" · "}
        {format.format(new Date(selected.atMs))}
        {" · "}
        <span dir="ltr">{selected.digest.slice(0, 12)}</span>
      </small>
    </div>
  );
}
