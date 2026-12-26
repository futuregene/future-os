import type { Discovery } from "./useDiscovery";
import { ArrowLeft, ArrowRight, FolderPlus, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Landscape } from "./Landscape";
import "./discovery.css";

function Counts({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { total, processed, messages, excluded, partial, failed } = discovery.data;
  return (
    <div className="cc-counts">
      <div className="cc-row">
        <strong>{t("scan.sessions", { total, processed })}</strong>
        <span className="cc-end">{t("scan.messages", { n: messages })}</span>
      </div>
      {discovery.generating && <progress max={total || 1} value={total ? processed : undefined} aria-label={t("scan.title")} />}
      <small>{t("scan.details", { excluded, partial, failed })}</small>
    </div>
  );
}

function Retry({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { data, run, disabled } = discovery;
  return (
    <button type="button" className="cc-primary" disabled={disabled} onClick={() => run(data.state === "error" ? { action: "restart" } : data.state === "new" ? { action: "start" } : { action: "poll", page: data.page })}>
      {t("scan.retry")}
    </button>
  );
}

export function Generating({ discovery, host }: { discovery: Discovery; host: string }) {
  const { t } = useTranslation("council");
  const { data, disabled, run, dismiss, failed } = discovery;
  const error = failed || data.state === "error";
  return (
    <div className="cc-scroll cc-generating">
      <section className="cc-wrap cc-stack">
        <Landscape />
        <small>{host}</small>
        <h1 aria-live="polite">{t(error ? "scan.error" : "scan.title")}</h1>
        <p>{t("scan.hint")}</p>
        <Counts discovery={discovery} />
        <div className="cc-row">
          {error && <Retry discovery={discovery} />}
          <button type="button" className="cc-sub" disabled={disabled} onClick={() => run({ action: "skip" })}>{t("tour.skip")}</button>
          {(error || disabled) && <button type="button" onClick={dismiss}>{t("scan.continue")}</button>}
        </div>
      </section>
    </div>
  );
}

export function DiscoverySummary({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { data, run, disabled, failed, loading } = discovery;
  const { state, count, page, pages, stale } = data;
  return (
    <div className="cc-discovery cc-stack">
      <div className="cc-row">
        <h2>
          <FolderPlus size={18} />
          {t("scan.suggestions", { n: count })}
        </h2>
        <button type="button" className="cc-link cc-end" disabled={disabled} onClick={() => run({ action: "restart" })}>
          <RefreshCw size={15} />
          {t("scan.restart")}
        </button>
      </div>
      {failed || state === "error"
        ? (
            <div className="cc-row">
              <p role="alert">{t("scan.error")}</p>
              <Retry discovery={discovery} />
            </div>
          )
        : state !== "ready"
          ? <p>{t("scan.hint")}</p>
          : loading
            ? <p role="status">{t("checking")}</p>
            : (
                <>
                  <Counts discovery={discovery} />
                  <p>{t(count ? "scan.explain" : "scan.empty")}</p>
                  {!!stale && <p className="cc-warn" role="status">{t("scan.stale", { n: stale })}</p>}
                  {pages > 1 && (
                    <div className="cc-row cc-pagination">
                      <button type="button" disabled={disabled || page === 0} onClick={() => run({ action: "poll", page: page - 1 })}>
                        <ArrowLeft size={15} />
                        {t("scan.previous")}
                      </button>
                      <small>{t("scan.page", { page: page + 1, pages })}</small>
                      <button type="button" disabled={disabled || page + 1 >= pages} onClick={() => run({ action: "poll", page: page + 1 })}>
                        {t("scan.next")}
                        <ArrowRight size={15} />
                      </button>
                    </div>
                  )}
                </>
              )}
    </div>
  );
}
