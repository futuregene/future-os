import type { CouncilAnchor, CouncilDocument, CouncilEntry, CouncilMutation, CouncilNote, CouncilPreview, CouncilVersion } from "@future-os/remote-protocol";
import type { KeyboardEvent, PointerEvent, ReactNode } from "react";
import type { Desk } from "./navigation";
import { councilAnchor, councilDocument, councilReviewHtml, councilReviewText } from "@future-os/remote-protocol";
import { ChevronLeft, ChevronRight, LoaderCircle, MessageCircle, PenLine, Plus, Send, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { PAGES_MIME } from "./proof";
import { useCouncilDraft } from "./useCouncil";
import "./artifact-review.css";

export interface ReviewDraft {
  mode: "ask" | "revise";
  notes: CouncilNote[];
}

const emptyDraft: ReviewDraft = { mode: "ask", notes: [] };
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
    const points = JSON.parse(pins) as [number, number, number][];
    const anchors: CouncilAnchor[] = points.map(([page, x, y]) => ({ page, x, y, width: 0, height: 0, quote: "" }));
    return councilReviewHtml(html, anchors);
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

function PagedArtifact({ doc, pageIndex, onPage, annotating, notes, onPick }: {
  doc: CouncilDocument;
  pageIndex: number;
  onPage: (index: number) => void;
  annotating: boolean;
  notes: CouncilNote[];
  onPick: (anchor: CouncilAnchor) => void;
}) {
  const { t } = useTranslation("council");
  const [drag, setDrag] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const page = doc.pages[pageIndex]!;
  const marks = notes.map((note, index) => ({ note, index })).filter(({ note }) => note.page === pageIndex + 1);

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
          <button type="button" aria-label={t("margins.prevPage")} title={t("margins.prevPage")} disabled={pageIndex <= 0} onClick={() => onPage(pageIndex - 1)}>
            <ChevronLeft size={16} />
          </button>
          <span className="cc-doc-count" aria-live="polite">{t("margins.pageOf", { n: pageIndex + 1, total: doc.pages.length })}</span>
          <button type="button" aria-label={t("margins.nextPage")} title={t("margins.nextPage")} disabled={pageIndex >= doc.pages.length - 1} onClick={() => onPage(pageIndex + 1)}>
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
}

export function ArtifactReader({ desk, entry, preview, canRevise = true, compact }: ReaderProps) {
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
  const [focusNote, setFocusNote] = useState<number>();
  const noteInputsRef = useRef<Array<HTMLTextAreaElement | null>>([]);

  useEffect(() => {
    setAnnotating(false);
    setPageIndex(0);
    setSending(false);
    setError("");
    setFocusNote(undefined);
  }, [draftKey]);

  useEffect(() => {
    if (doc && pageIndex >= doc.pages.length)
      setPageIndex(0);
  }, [doc, pageIndex]);

  useEffect(() => {
    if (focusNote !== undefined) {
      noteInputsRef.current[focusNote]?.focus();
      setFocusNote(undefined);
    }
  }, [focusNote, notes.length]);

  const pinKey = JSON.stringify(notes.map(note => [note.page, note.x, note.y]));

  function addNote(anchor: CouncilAnchor) {
    if (notes.length >= MAX_NOTES)
      return;
    const note: CouncilNote = {
      page: anchor.page,
      x: clamp01(anchor.x),
      y: clamp01(anchor.y),
      width: clamp01(anchor.width),
      height: clamp01(anchor.height),
      quote: [...anchor.quote].slice(0, 300).join(""),
      ...(anchor.selector !== undefined && { selector: anchor.selector }),
      comment: "",
    };
    update({ ...draft, notes: [...notes, note] });
    setFocusNote(notes.length);
  }

  function editNote(index: number, comment: string) {
    update({ ...draft, notes: notes.map((note, i) => i === index ? { ...note, comment: comment.slice(0, 600) } : note) });
  }

  function removeNote(index: number) {
    update({ ...draft, notes: notes.filter((_, i) => i !== index) });
  }

  function jumpNote(index: number) {
    const note = notes[index];
    if (!note)
      return;
    if (pages && doc)
      setPageIndex(Math.min(doc.pages.length - 1, Math.max(0, note.page - 1)));
    setFocusNote(index);
  }

  function addGeneral() {
    addNote({ page: pages ? Math.min(pageIndex, (doc?.pages.length ?? 1) - 1) + 1 : 1, x: 0.5, y: 0.5, width: 0, height: 0, quote: "" });
  }

  const trimmed = notes.map(note => ({ ...note, comment: note.comment.trim() }));
  const complete = trimmed.length > 0 && trimmed.every(note => note.comment.length > 0 && chars(note.comment) <= 600);
  const zh = i18n.language.toLowerCase().startsWith("zh");
  const text = complete ? councilReviewText(trimmed, mode, zh) : "";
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
          notes: trimmed,
        },
      }
    : undefined;
  const locked = !!change && board.locked(change);
  const canSend = !!change && complete && !sending && !board.busy && board.writable && board.canSend && !board.problem && !!entry.runId && !locked;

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

  const safePage = doc ? Math.min(pageIndex, doc.pages.length - 1) : 0;

  const bar = supported
    ? (
        <div className="cc-arev-bar">
          <button
            type="button"
            className="cc-sub cc-arev-toggle"
            aria-pressed={annotating}
            disabled={sending}
            onClick={() => {
              setError("");
              setAnnotating(value => !value);
            }}
          >
            <PenLine size={15} />
            {annotating ? t("margins.done") : t("margins.annotate")}
          </button>
          {!!notes.length && <small className="cc-arev-count">{t("margins.noteCount", { n: notes.length, max: MAX_NOTES })}</small>}
          {!canRevise && <small className="cc-arev-version">{t("margins.oldOnly")}</small>}
        </div>
      )
    : null;

  const panel = annotating && supported && (
    <aside className="cc-arev-panel" aria-label={t("margins.panel")}>
      <div className="cc-arev-panel-head">
        <strong>{t("margins.drafts")}</strong>
        <small aria-live="polite">
          {notes.length}
          /
          {MAX_NOTES}
        </small>
      </div>
      <fieldset className="cc-arev-modes">
        <legend>{t("margins.purpose")}</legend>
        <label>
          <input type="radio" name={`cc-review-mode:${draftKey}`} checked={mode === "ask"} disabled={sending} onChange={() => update({ ...draft, mode: "ask" })} />
          <span>
            <b>{t("margins.ask")}</b>
            <small>{t("margins.askHint")}</small>
          </span>
        </label>
        <label>
          <input type="radio" name={`cc-review-mode:${draftKey}`} checked={mode === "revise"} disabled={!canRevise || sending} onChange={() => update({ ...draft, mode: "revise" })} />
          <span>
            <b>{t("margins.revise")}</b>
            <small>{t(!canRevise ? "margins.reviseOld" : "margins.reviseHint")}</small>
          </span>
        </label>
      </fieldset>
      {!notes.length && <p className="cc-arev-hint">{t(pages ? "margins.pickPage" : "margins.pickHtml")}</p>}
      {!!notes.length && (
        <ol className="cc-arev-notes">
          {notes.map((note, index) => (
            <li key={JSON.stringify([note.page, note.x, note.y, note.selector, notes.slice(0, index).filter(n => n.page === note.page && n.x === note.x && n.y === note.y && n.selector === note.selector).length])} className="cc-arev-note">
              <div className="cc-arev-note-head">
                <span className="cc-arev-num">{index + 1}</span>
                <button
                  type="button"
                  className="cc-arev-loc"
                  title={t("margins.jump")}
                  disabled={sending}
                  onClick={() => jumpNote(index)}
                >
                  {pages ? t("margins.pageLoc", { page: note.page }) : t("margins.htmlLoc")}
                  {" · "}
                  {`${Math.round(note.x * 100)}%, ${Math.round(note.y * 100)}%`}
                </button>
                <button
                  type="button"
                  className="cc-arev-remove"
                  aria-label={t("margins.remove", { n: index + 1 })}
                  title={t("margins.remove", { n: index + 1 })}
                  disabled={sending}
                  onClick={() => removeNote(index)}
                >
                  <X size={14} />
                </button>
              </div>
              {!!note.quote && (
                <small className="cc-arev-quote" title={note.quote}>
                  “
                  {note.quote}
                  ”
                </small>
              )}
              <textarea
                ref={(node) => {
                  noteInputsRef.current[index] = node;
                }}
                aria-label={t("margins.comment", { n: index + 1 })}
                placeholder={t("margins.commentHint")}
                rows={2}
                maxLength={600}
                value={note.comment}
                disabled={sending}
                onChange={event => editNote(index, event.target.value)}
              />
            </li>
          ))}
        </ol>
      )}
      {notes.length >= MAX_NOTES && <small className="cc-arev-limit" role="status">{t("margins.limit")}</small>}
      <div className="cc-arev-add-row">
        <button type="button" className="cc-link cc-arev-add" disabled={notes.length >= MAX_NOTES || sending} onClick={addGeneral}>
          <Plus size={14} />
          {t("margins.addNote")}
        </button>
      </div>
      {!!notes.length && !complete && <small className="cc-arev-hint">{t("margins.fill")}</small>}
      {!!error && <small role="alert" className="cc-warn cc-arev-error">{error}</small>}
      <div className="cc-arev-send-row">
        <button type="button" className="cc-primary cc-arev-send" disabled={!canSend} onClick={() => void send()}>
          {sending ? <LoaderCircle size={15} className="animate-spin" aria-hidden="true" /> : mode === "revise" ? <PenLine size={15} /> : <Send size={15} />}
          {sending ? t("margins.sending") : mode === "revise" ? t("margins.sendRevise", { n: notes.length }) : t("margins.sendAsk", { n: notes.length })}
        </button>
        {desk.chat && (
          <button type="button" className="cc-sub cc-arev-chat" disabled={sending} onClick={() => desk.chat?.()}>
            <MessageCircle size={15} />
            {t("margins.backToChat")}
          </button>
        )}
      </div>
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
      {bar}
      <div className="cc-arev-body">
        <div className="cc-arev-main">{content}</div>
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
