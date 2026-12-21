import type { AppActionSummary } from "./appsClient";
import type { AppWidgetState } from "./useAppWidgets";
import type { WidgetSize } from "./widgetLayout";
import { Maximize2 } from "lucide-react";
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

function sparklinePoints(series: readonly number[]): string {
  if (series.length === 0)
    return "";
  const min = Math.min(...series);
  const max = Math.max(...series);
  const span = max - min || 1;
  if (series.length === 1)
    return "0,12 100,12";
  return series.map((value, index) => {
    const x = (index / (series.length - 1)) * 100;
    const y = 22 - ((value - min) / span) * 20;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  }).join(" ");
}

/**
 * The native summary block on an app card. Rendered from host data only — no
 * iframe, no app session. `undefined` state means the first batch is still in
 * flight; an error without any prior summary falls back to a compact note so
 * the ordinary card stays usable.
 */
export function AppWidgetCard({
  actions = [],
  onResize,
  onRunAction,
  size = "regular",
  state,
}: {
  actions?: AppActionSummary[];
  onResize?: () => void;
  onRunAction?: (actionId: string) => void;
  size?: WidgetSize;
  state?: AppWidgetState;
}) {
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
  const points = sparklinePoints(summary.series ?? []);
  const quickActions = actions.slice(0, 2);
  return (
    <div
      className="mt-1 flex flex-col gap-1.5 border-t border-line-soft pt-2"
      data-size={size}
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
      {points
        ? (
            <svg
              aria-hidden
              className="h-6 w-full overflow-visible text-accent"
              data-testid="app-widget-sparkline"
              preserveAspectRatio="none"
              viewBox="0 0 100 24"
            >
              <polyline
                fill="none"
                points={points}
                stroke="currentColor"
                strokeLinecap="round"
                strokeLinejoin="round"
                strokeWidth="1.6"
                vectorEffect="non-scaling-stroke"
              />
            </svg>
          )
        : null}
      <div className="flex items-center gap-1.5">
        <span className="min-w-0 flex-1 truncate text-[10px] tabular-nums text-ink-muted">
          {t("widget.updated", { time: formatWidgetTime(timestamp, i18n.language) })}
        </span>
        {quickActions.map(action => (
          <button
            className="max-w-28 truncate rounded border border-line-soft px-1.5 py-0.5 text-[10px] text-ink-soft hover:border-accent hover:text-accent"
            data-testid="app-widget-action"
            key={action.id}
            onClick={(event) => {
              event.stopPropagation();
              onRunAction?.(action.id);
            }}
            title={action.description ?? action.title ?? action.id}
            type="button"
          >
            {action.title || action.id}
          </button>
        ))}
        {onResize
          ? (
              <button
                aria-label={t("widget.resize")}
                className="inline-flex size-5 shrink-0 items-center justify-center rounded text-ink-muted hover:bg-surface-subtle hover:text-ink"
                data-testid="app-widget-resize"
                onClick={(event) => {
                  event.stopPropagation();
                  onResize();
                }}
                title={t("widget.resize")}
                type="button"
              >
                <Maximize2 className="size-3" />
              </button>
            )
          : null}
      </div>
      {state.error
        ? <span className="sr-only">{t("widget.unavailable")}</span>
        : null}
    </div>
  );
}
