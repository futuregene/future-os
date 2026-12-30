import type { CouncilEntry } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { councilOutcomes } from "@future-os/remote-protocol";
import { Ellipsis, Package } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { VersionBadge } from "./ArtifactReview";
import { BriefState } from "./BriefState";
import { delivered, sourceWork } from "./navigation";
import { briefEntries } from "./orbitState";
import { canPreview } from "./proof";

function context(desk: Desk, entry: CouncilEntry) {
  const { projects, sessions } = desk.board.snapshot;
  const project = projects.find(p => p.id === entry.projectId);
  const sources = sessions.filter(s => s.id === entry.sessionId);
  return [project?.name, sources.length === 1 ? sources[0]!.title : undefined];
}

function ResultCard({ desk, entry }: { desk: Desk; entry: CouncilEntry }) {
  const { t, i18n } = useTranslation("council");
  const reply = entry.kind === "result" && entry.status === "saved";
  const final = delivered(entry);
  const source = reply && sourceWork(entry, desk.board.snapshot.entries);
  const target = source && source.artifacts?.some(item => canPreview(source, item)) ? source : entry;
  const open = (result: "read" | "options") => desk.go({ kind: "entry", entry: target, result });
  const note = reply ? entry.text : final ? entry.evidence : entry.artifacts?.map(item => item.title).join(" · ");
  return (
    <div className={`cc-panel cc-result-card${final ? "" : reply ? " cc-replies" : " cc-available"}`}>
      <button className={`cc-item${final ? " cc-output" : ""}`} data-tone={entry.status} type="button" onClick={() => open("read")}>
        <span className="cc-grow">
          <span className="cc-row">
            <b dir="auto">{entry.title}</b>
            <VersionBadge entry={target} />
            {final ? <BriefState tone={entry.status} /> : <small>{t(reply ? "resultReply" : "resultPreview")}</small>}
          </span>
          {note && <span className="cc-excerpt" dir="auto">{note}</span>}
          <small>{[entry.buildId, ...new Set(context(desk, entry)), formatDateTime(new Date(entry.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
        </span>
      </button>
      <button className="cc-result-more" type="button" aria-label={t("resultOptions", { title: entry.title })} onClick={() => open("options")}><Ellipsis size={19} /></button>
    </div>
  );
}

export function Results({ desk, active }: { desk: Desk; active: boolean }) {
  const { t } = useTranslation("council");
  const [query, setQuery] = useState("");
  const { deliveries, excerpts, previews } = councilOutcomes(briefEntries(desk.board));
  const matches = (entry: CouncilEntry) => [entry.title, entry.text, entry.evidence, entry.buildId, ...context(desk, entry)].join(" ").toLowerCase().includes(query.trim().toLowerCase());
  const results = [...deliveries, ...previews, ...excerpts].filter(matches).sort((a, b) => b.updatedAtMs - a.updatedAtMs);
  const { snapshot, page, setPage, problem, busy, memoryProject } = desk.board;
  const endRef = useRef<HTMLDivElement>(null);
  const pending = (snapshot.historyPage ?? 0) !== page;
  const more = !!snapshot.moreHistory && !!results.length;
  const [showChecking, setShowChecking] = useState(false);
  const loading = active && more && pending && !problem;
  useEffect(() => {
    if (loading === showChecking)
      return;
    // Stay quiet for fast reads and bridge the observer gap between consecutive pages.
    const timer = window.setTimeout(setShowChecking, loading ? 400 : 150, loading);
    return () => window.clearTimeout(timer);
  }, [loading, showChecking]);
  useEffect(() => {
    const marker = endRef.current;
    if (!marker || !active || !more || pending || busy || problem || memoryProject || typeof IntersectionObserver === "undefined")
      return;
    let observing = true;
    const observer = new IntersectionObserver((entries) => {
      if (observing && entries.some(item => item.isIntersecting)) {
        observing = false;
        setPage(page + 1, true);
      }
    }, { root: marker.closest(".cc-scroll"), rootMargin: "0px 0px 240px" });
    observer.observe(marker);
    return () => {
      observing = false;
      observer.disconnect();
    };
  }, [active, more, pending, busy, problem, memoryProject, page, setPage]);
  return (
    <section className="cc-outcomes">
      <div className="cc-row cc-filters">
        <h2>
          <Package size={18} />
          {previews.length || excerpts.length ? t("results") : t("outputCount", { n: results.length })}
        </h2>
        <input aria-label={t("searchResults")} className="cc-grow" type="search" placeholder={t("searchResults")} value={query} onChange={e => setQuery(e.target.value)} />
      </div>
      {results.length
        ? <div className="cc-results cc-stack">{results.map(entry => <ResultCard key={entry.id} desk={desk} entry={entry} />)}</div>
        : <p>{t(query.trim() ? "empty" : "noOutputs")}</p>}
      {more && <div ref={endRef} data-results-end="" role="status">{showChecking && !problem && t("checking")}</div>}
    </section>
  );
}
