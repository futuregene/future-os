import type { CouncilEntry } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { councilOutcomes } from "@future-os/remote-protocol";
import { ChevronRight, Package } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { VersionBadge } from "./ArtifactReview";
import { BriefState } from "./BriefState";
import { briefEntries } from "./orbitState";

function context(desk: Desk, entry: CouncilEntry) {
  const { projects, sessions } = desk.board.snapshot;
  const project = projects.find(p => p.id === entry.projectId);
  const sources = sessions.filter(s => s.id === entry.sessionId);
  return [project?.name, sources.length === 1 ? sources[0]!.title : undefined];
}

function Deliveries({ desk, entries }: { desk: Desk; entries: CouncilEntry[] }) {
  const { i18n } = useTranslation("council");
  return (
    <div className="cc-panel cc-group cc-results">
      {entries.map(entry => (
        <button className="cc-item cc-output" data-tone={entry.status} type="button" key={entry.id} onClick={() => desk.go({ kind: "entry", entry })}>
          <span className="cc-grow">
            <span className="cc-row">
              <b dir="auto">{entry.title}</b>
              <VersionBadge entry={entry} />
              <BriefState tone={entry.status} />
            </span>
            <span className="cc-excerpt" dir="auto">{entry.evidence}</span>
            <small>{[entry.buildId, ...new Set(context(desk, entry)), formatDateTime(new Date(entry.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
          </span>
          <ChevronRight size={16} />
        </button>
      ))}
    </div>
  );
}

export function Results({ desk, active }: { desk: Desk; active: boolean }) {
  const { t } = useTranslation("council");
  const [query, setQuery] = useState("");
  const { deliveries, excerpts, previews } = councilOutcomes(briefEntries(desk.board));
  const matches = (entry: CouncilEntry) => [entry.title, entry.text, entry.evidence, entry.buildId, ...context(desk, entry)].join(" ").toLowerCase().includes(query.trim().toLowerCase());
  const results = deliveries.filter(matches);
  const replies = excerpts.filter(matches);
  const available = previews.filter(matches);
  const { snapshot, page, setPage, problem, busy, memoryProject } = desk.board;
  const endRef = useRef<HTMLDivElement>(null);
  const pending = (snapshot.historyPage ?? 0) !== page;
  const more = !!snapshot.moreHistory && !!(results.length || available.length || replies.length);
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
          {t("outputCount", { n: results.length })}
        </h2>
        <input aria-label={t("searchResults")} className="cc-grow" type="search" placeholder={t("searchResults")} value={query} onChange={e => setQuery(e.target.value)} />
      </div>
      {results.length ? <Deliveries desk={desk} entries={results} /> : <p>{t(query.trim() ? "empty" : "noOutputs")}</p>}
      {!!available.length && (
        <section className="cc-available">
          <h2 className="cc-heading">{t("readyToView")}</h2>
          <div className="cc-panel cc-group">
            {available.map(entry => (
              <button className="cc-item" type="button" key={entry.id} onClick={() => desk.go({ kind: "entry", entry })}>
                <span className="cc-grow">
                  <span className="cc-row">
                    <b dir="auto">{entry.title}</b>
                    <VersionBadge entry={entry} />
                  </span>
                  <span className="cc-excerpt" dir="auto">{entry.artifacts!.map(item => item.title).join(" · ")}</span>
                  <small>{context(desk, entry).filter(Boolean).join(" · ")}</small>
                </span>
                <ChevronRight size={16} />
              </button>
            ))}
          </div>
        </section>
      )}
      {!!replies.length && (
        <section className="cc-replies">
          <h2 className="cc-heading">{t("excerpts")}</h2>
          <div className="cc-panel cc-group">
            {replies.map(entry => (
              <button className="cc-item" type="button" key={entry.id} onClick={() => desk.go({ kind: "entry", entry })}>
                <span className="cc-grow">
                  <b dir="auto">{entry.title}</b>
                  <span className="cc-excerpt" dir="auto">{entry.text}</span>
                  <small>{context(desk, entry).filter(Boolean).join(" · ")}</small>
                </span>
                <ChevronRight size={16} />
              </button>
            ))}
          </div>
        </section>
      )}
      {more && <div ref={endRef} data-results-end="" role="status">{showChecking && !problem && t("checking")}</div>}
    </section>
  );
}
