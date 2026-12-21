import type { AppWidgetState } from "./useAppWidgets";
import { useTranslation } from "react-i18next";

/** Compact local time for a widget's timestamp (falls back to a locale string). */
function formatWidgetTime(ms: number, locale?: string): string {
  try {
    return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(new Date(ms));
  }
  catch {
    return new Date(ms).toLocaleTimeString();
  }
}

/**
 * The native summary block on an app card. Rendered from host data only — no
 * iframe, no app session. `undefined` state means the first batch is still in
 * flight; an error without any prior summary falls back to a compact note so
 * the ordinary card stays usable.
 */
export function AppWidgetCard({ state }: { state?: AppWidgetState }) {
  const { t, i18n } = useTranslation("apps");
  const loading = (
    <div aria-busy className="mt-1 space-y-1.5" data-testid="app-widget-loading">
      <span className="block h-3 w-2/3 animate-pulse rounded bg-surface-subtle" />
      <span className="block h-3 w-1/2 animate-pulse rounded bg-surface-subtle" />
      <span className="sr-only">{t("widget.loading")}</span>
    </div>
  );
  if (!state)
    return loading;
  const summary = state.summary;
  if (!summary) {
    if (state.loading)
      return loading;
    return (
      <p
        className="mt-1 truncate border-t border-line-soft pt-2 text-[11px] text-ink-muted"
        data-testid="app-widget-error"
        title={state.error ?? undefined}
      >
        {t("widget.unavailable")}
      </p>
    );
  }
  const timestamp = summary.updatedAt ?? summary.fetchedAt;
  return (
    <div
      className="mt-1 flex flex-col gap-1.5 border-t border-line-soft pt-2"
      data-stale={state.error ? "true" : undefined}
      data-testid="app-widget"
    >
      {summary.text
        ? <p className="line-clamp-2 text-xs leading-5 text-ink-soft">{summary.text}</p>
        : null}
      {summary.metrics.length > 0
        ? (
            <dl className="grid grid-cols-2 gap-x-2 gap-y-1">
              {summary.metrics.map(metric => (
                <div className="min-w-0" key={metric.label}>
                  <dt className="truncate text-[10px] leading-4 text-ink-muted">{metric.label}</dt>
                  <dd className="truncate text-xs font-medium leading-5 text-ink">{metric.value}</dd>
                </div>
              ))}
            </dl>
          )
        : null}
      <span className="text-[10px] tabular-nums text-ink-muted">
        {t("widget.updated", { time: formatWidgetTime(timestamp, i18n.language) })}
      </span>
      {state.error
        ? <span className="sr-only">{t("widget.unavailable")}</span>
        : null}
    </div>
  );
}
