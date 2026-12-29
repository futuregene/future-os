import type { CouncilArtifact, CouncilEntry, CouncilMutation, CouncilPreview } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import type { Board } from "./useCouncil";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { workQuestion } from "./navigation";
import { canPreview, checkedPreview } from "./proof";
import { Confirm, RecordDetails } from "./Shared";

type Resolution = Extract<CouncilMutation, { op: "resolveWork" }>;

// The page reports its own height so the reader scrolls one column, not two.
// It runs in an opaque origin: it can post a number to this window and nothing else.
const fit = `<script>(()=>{const send=()=>{try{parent.postMessage({type:"futureos-report-height",height:Math.max(document.documentElement.scrollHeight,document.body?document.body.scrollHeight:0)},"*")}catch(e){}};addEventListener("load",send);addEventListener("resize",send);try{new ResizeObserver(send).observe(document.documentElement)}catch(e){}setTimeout(send,60);setTimeout(send,500)})()</script>`;

function framed(html: string) {
  const at = html.toLowerCase().lastIndexOf("</body>");
  return at < 0 ? html + fit : `${html.slice(0, at)}${fit}${html.slice(at)}`;
}

export function ReportFrame({ title, html }: { title: string; html: string }) {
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

export function Outcome({ entry, board, previews, preselect }: { entry: CouncilEntry; board: Board; previews: CouncilPreview[]; preselect?: string }) {
  const { t } = useTranslation("council");
  const { id, revision } = entry;
  const [outcome, setOutcome] = useState<Resolution["outcome"]>(entry.status === "delivered" ? "verified" : "delivered");
  const [buildId, setBuildId] = useState(entry.buildId ?? "");
  const [evidence, setEvidence] = useState("");
  const [selected, setSelected] = useState(preselect ?? "");
  const fixed = outcome === "verified" || (outcome === "rework" && !!entry.buildId);
  const build = fixed ? entry.buildId ?? "" : buildId.trim();
  const existing = build === entry.buildId && (entry.artifactId !== undefined || entry.artifactDigest !== undefined);
  const required = existing && (outcome === "verified" || outcome === "delivered");
  const choose = outcome === "delivered" && !required;
  const proof = required
    ? previews.find(item => item.id === entry.artifactId && item.digest === entry.artifactDigest)
    : choose && selected ? previews.find(item => item.id === selected) : undefined;
  const missing = !proof && (required || (choose && !!selected));
  const change: Resolution = {
    op: "resolveWork",
    id,
    revision,
    buildId: build,
    evidence,
    outcome,
    ...(proof && { artifactId: proof.id, artifactDigest: proof.digest }),
  };
  return (
    <details>
      <summary>{t("recordOutcome")}</summary>
      <div className="cc-stack">
        <p>{t("outcomeHint")}</p>
        <select aria-label={t("outcome")} value={outcome} onChange={e => setOutcome(e.target.value as typeof outcome)}>
          {["delivered", "verified", "rework", "failed"].map(value => <option key={value} value={value} disabled={value === "verified" && entry.status !== "delivered"}>{t(`state.${value}`)}</option>)}
        </select>
        <input aria-label={t("build")} placeholder={t("build")} disabled={fixed} value={fixed ? build : buildId} onChange={e => setBuildId(e.target.value)} />
        {choose && (!!previews.length || selected) && (
          <label>
            {t("bindPreview")}
            <select value={selected} onChange={e => setSelected(e.target.value)}>
              <option value="">{t("manualEvidence")}</option>
              {selected && !proof && <option value={selected} disabled>{t("missingProof")}</option>}
              {previews.map(item => <option key={item.id} value={item.id}>{`${item.title} · ${item.digest.slice(0, 12)}`}</option>)}
            </select>
          </label>
        )}
        {missing && <small className="cc-warn">{t("missingProof")}</small>}
        <textarea aria-label={t("evidence")} placeholder={t("evidence")} value={evidence} onChange={e => setEvidence(e.target.value)} />
        <Confirm
          key={JSON.stringify(change)}
          label={t(`state.${outcome}`)}
          disabled={missing || !board.writable || !build.trim() || !evidence.trim() || board.locked(change)}
          detail={[board.host, entry.title, build, proof?.title, proof?.digest].filter(Boolean).join(" · ")}
          onConfirm={() => void board.mutate(change)}
        />
      </div>
    </details>
  );
}

/** At most two run-bound previews are held, only for this detail and connection. */
export function WorkEvidence({ desk, entry, preview }: { desk: Desk; entry: CouncilEntry; preview?: CouncilPreview }) {
  const { board } = desk;
  const question = workQuestion(board, entry);
  const { t } = useTranslation("council");
  const [previews, setPreviews] = useState<CouncilPreview[]>(preview ? [preview] : []);
  const [loaded, setLoaded] = useState<string[]>([]);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState(false);
  const { artifacts = [], id, revision, artifactId, artifactDigest } = entry;
  const available = artifacts.filter(item => canPreview(entry, item));
  const bound = available.find(item => item.id === artifactId);
  function close(key: string) {
    setError(false);
    setPreviews(items => items.filter(item => item.id !== key));
    setLoaded(ids => ids.filter(value => value !== key));
  }
  async function open(artifact: CouncilArtifact) {
    setError(false);
    setBusy(artifact.id);
    try {
      const proof = await board.inspect({ op: "preview", id, revision, artifactId: artifact.id }, view => checkedPreview(entry, artifact, view));
      setPreviews(items => [...items, proof]);
    }
    catch {
      setError(true);
    }
    finally {
      setBusy("");
    }
  }
  return (
    <>
      <section className="cc-stack cc-divider">
        <h3>{t("files")}</h3>
        {!entry.buildId?.trim() && <small>{t("noBuild")}</small>}
        {artifactDigest && <RecordDetails text={t("boundDigest", { digest: artifactDigest })} />}
        {(!available.length || (artifactId && !bound)) && <small>{t("noPreview")}</small>}
        {!!available.length && (
          <>
            <div className="cc-row">
              {available.map((item) => {
                const opened = previews.some(p => p.id === item.id);
                // A third preview must not replace a version the reader is comparing.
                const action = !board.writable || busy || (!opened && previews.length >= 2)
                  ? undefined
                  : () => opened ? close(item.id) : void open(item);
                return (
                  <button type="button" key={item.id} className="cc-sub" aria-pressed={opened} disabled={!action} onClick={action}>
                    {busy === item.id ? t("checking") : t(bound === item ? "openBound" : "openPreview", { title: item.title })}
                  </button>
                );
              })}
            </div>
            <small>{t(available.length > 1 ? "compareHint" : "fileHint")}</small>
          </>
        )}
        {error && <small role="alert" className="cc-warn">{t("invalidPreview")}</small>}
        {!!previews.length && (
          <div className="cc-previews">
            {previews.map(item => (
              <figure key={item.id} className="cc-stack">
                <figcaption><b>{item.title}</b></figcaption>
                {item.mime === "text/plain"
                  ? <pre dir="auto">{item.content}</pre>
                  : item.mime === "text/html"
                    ? <ReportFrame title={item.title} html={item.content} />
                    : (
                        <img
                          src={`data:${item.mime};base64,${item.content}`}
                          alt={item.title}
                          onLoad={() => setLoaded(ids => [...ids, item.id])}
                          onError={() => {
                            close(item.id);
                            setError(true);
                          }}
                        />
                      )}
                <RecordDetails text={t("digest", { digest: item.digest })} />
              </figure>
            ))}
          </div>
        )}
      </section>
      {question
        ? (
            <div className="cc-stack">
              <p>{t("answerBeforeReview")}</p>
              <button type="button" className="cc-primary" onClick={() => desk.go({ kind: "review", questions: [question] })}>{t("openQuestion")}</button>
            </div>
          )
        : entry.runId && entry.sessionId && ["accepted", "delivered", "verified", "rework", "failed"].includes(entry.status) && (
          <Outcome entry={entry} board={board} previews={previews.filter(p => p.mime === "text/plain" || p.mime === "text/html" || loaded.includes(p.id))} />
        )}
    </>
  );
}
