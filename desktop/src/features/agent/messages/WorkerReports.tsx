import type { Report } from "./parseWorkerReports";
import { Bot, Network } from "lucide-react";
import { useTranslation } from "react-i18next";
import { MarkdownContent } from "../../markdown/MarkdownContent";

export function WorkerReports({ reports, content, workspaceId }: {
  reports: Array<Report | string>;
  content: string;
  workspaceId?: string | null;
}) {
  const { t } = useTranslation("agent", { keyPrefix: "thread.workers" });
  return (
    <div className="divide-y divide-line-soft overflow-hidden rounded-xl border border-line-soft wrap-anywhere">
      {reports.map((report, index) => typeof report === "string"
        ? <div className="px-4 py-3" key={`${index}:${report}`}><MarkdownContent content={report} workspaceId={workspaceId} /></div>
        : (
            <section className="px-4 py-3" key={`${index}:${report.todo}`}>
              <div className="mb-2 flex flex-wrap items-center gap-2 text-xs text-ink-muted">
                <Bot aria-hidden="true" className="size-4 text-accent" />
                <span className="font-semibold text-sm text-ink">{report.agent || t("worker")}</span>
                <span>{report.todo}</span>
                {typeof report.checked === "boolean" && (
                  <span className={report.checked ? "text-success" : "text-danger"}>{t(report.checked ? "passed" : "failed")}</span>
                )}
                <span className="ml-auto rounded-full bg-accent-soft px-2 py-0.5 text-accent">{t("review")}</span>
              </div>
              <MarkdownContent content={report.evidence} workspaceId={workspaceId} />
            </section>
          ))}
      <details className="px-4 py-2 text-xs text-ink-muted">
        <summary className="cursor-pointer hover:text-ink">{t("original")}</summary>
        <pre className="mt-2 max-h-64 overflow-auto whitespace-pre-wrap">{content}</pre>
      </details>
    </div>
  );
}

export function WorkerAuthor() {
  const { t } = useTranslation("agent");
  return (
    <span className="flex items-center gap-2">
      <Network aria-hidden="true" className="size-4 text-accent" />
      {t("thread.workers.title")}
    </span>
  );
}
