import type { TFunction } from "i18next";
import type { ReactNode } from "react";
import type { AppSummary, LiteComponent } from "./appsClient";
import type { LiteSourceResults, LiteSourceState } from "./liteData";
import { Loader2, Maximize2, RefreshCw, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { cn } from "../../lib/cn";
import { useResolvedTheme } from "../../lib/theme";
import { useCommand } from "../keyboard/commands";
import { componentSource, fetchLiteSources, liteSources, resolveLitePath } from "./liteData";

/**
 * One lite app, rendered with FutureOS's own components.
 *
 * Unlike `AppFrame` there is no iframe, page document or kept-alive slot: the
 * manifest's `lite.components` are painted with the app's semantic theme
 * tokens and mobile-first Tailwind grid, so light/dark palettes and narrow
 * panes work without any app CSS or JavaScript. Components with a `source`
 * read the app's own read-only backend route through `fetchLiteSources` (a
 * normal per-app session); inline components paint immediately.
 */

interface LiteAppFrameProps {
  app: AppSummary;
  /** Whether this frame is the one on screen. */
  active: boolean;
  fullscreen: boolean;
  onFullscreenChange: (fullscreen: boolean) => void;
  onBack: () => void;
  /**
   * How to read a component's `source` route. Defaults to the local loopback
   * session; a remote frame supplies the paired host's token/http lane.
   */
  fetchSources?: (app: AppSummary, theme: "dark" | "light") => Promise<LiteSourceResults>;
}

type ComponentInput
  = | { status: "pending" }
    | { status: "empty" }
    | { status: "error"; error: string }
    | { status: "ok"; value: unknown };

function componentInput(component: LiteComponent, results: LiteSourceResults): ComponentInput {
  const source = componentSource(component);
  if (source) {
    const state: LiteSourceState | undefined = results[source.api];
    if (!state)
      return { status: "pending" };
    if (state.status === "error")
      return { status: "error", error: state.error };
    const value = resolveLitePath(state.data, source.path);
    if (value === undefined || value === null)
      return { status: "empty" };
    return { status: "ok", value };
  }
  let inline: unknown;
  switch (component.type) {
    case "metric":
      inline = component.value;
      break;
    case "text":
      inline = component.text;
      break;
    case "list":
      inline = component.items;
      break;
    case "table":
      inline = component.rows;
      break;
    case "bar":
      inline = component.items;
      break;
    case "line":
      inline = component.points;
      break;
  }
  if (inline === undefined || inline === null)
    return { status: "empty" };
  return { status: "ok", value: inline };
}

function formatNumber(value: number): string {
  if (!Number.isFinite(value))
    return "—";
  if (Number.isInteger(value))
    return String(value);
  return String(Math.round(value * 100) / 100);
}

function scalarText(value: unknown): string | null {
  if (value === null || value === undefined)
    return "—";
  if (typeof value === "string")
    return value;
  if (typeof value === "number")
    return formatNumber(value);
  if (typeof value === "boolean")
    return value ? "true" : "false";
  return null;
}

function InvalidData({ t }: { t: TFunction<"apps"> }) {
  return <p className="text-xs text-danger" role="alert">{t("lite.invalidData")}</p>;
}

function EmptyData({ t }: { t: TFunction<"apps"> }) {
  return <p className="text-xs text-ink-muted">{t("lite.empty")}</p>;
}

function renderMetric(component: Extract<LiteComponent, { type: "metric" }>, input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  const value = input.value;
  if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean")
    return <InvalidData t={t} />;
  const text = typeof value === "number"
    ? formatNumber(value)
    : typeof value === "boolean"
      ? (value ? "true" : "false")
      : value.trim();
  if (!text)
    return <EmptyData t={t} />;
  return (
    <>
      <p className="min-w-0 wrap-break-word text-2xl font-semibold tabular-nums tracking-tight text-ink">
        {text}
        {component.unit
          ? <span className="ml-1 align-baseline text-sm font-normal text-ink-muted">{component.unit}</span>
          : null}
      </p>
      {component.hint
        ? <p className="mt-1 text-[11px] leading-4 text-ink-muted">{component.hint}</p>
        : null}
    </>
  );
}

function renderText(input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  const value = input.value;
  if (typeof value !== "string" && typeof value !== "number")
    return <InvalidData t={t} />;
  const text = typeof value === "number" ? formatNumber(value) : value;
  if (!text.trim())
    return <EmptyData t={t} />;
  return <p className="whitespace-pre-wrap wrap-break-word text-sm leading-6 text-ink-soft">{text}</p>;
}

function renderList(input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  if (!Array.isArray(input.value))
    return <InvalidData t={t} />;
  const items: string[] = [];
  for (const item of input.value) {
    const text = scalarText(item);
    if (text === null)
      return <InvalidData t={t} />;
    items.push(text);
  }
  if (items.length === 0)
    return <EmptyData t={t} />;
  return (
    <ul className="list-disc space-y-1.5 pl-4 text-sm leading-5 text-ink-soft" data-testid="lite-list">
      {items.map((item, index) => <li className="wrap-break-word" key={index}>{item}</li>)}
    </ul>
  );
}

function renderTable(component: Extract<LiteComponent, { type: "table" }>, input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  if (!Array.isArray(input.value))
    return <InvalidData t={t} />;
  const rows: string[][] = [];
  for (const row of input.value) {
    if (!Array.isArray(row))
      return <InvalidData t={t} />;
    const cells: string[] = [];
    for (let index = 0; index < component.columns.length; index += 1) {
      const cell = scalarText(index < row.length ? row[index] : null);
      if (cell === null)
        return <InvalidData t={t} />;
      cells.push(cell);
    }
    rows.push(cells);
  }
  if (rows.length === 0)
    return <EmptyData t={t} />;
  return (
    <div className="-mx-1 overflow-x-auto">
      <table className="w-full min-w-max border-collapse text-left text-xs" data-testid="lite-table">
        <thead>
          <tr className="border-b border-line-soft">
            {component.columns.map((column, index) => (
              <th className="px-1.5 py-1.5 font-medium text-ink-muted" key={index} scope="col">{column}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, rowIndex) => (
            <tr className="border-b border-line-soft last:border-0" key={rowIndex}>
              {row.map((cell, cellIndex) => (
                <td className="max-w-64 wrap-break-word px-1.5 py-1.5 text-ink-soft" key={cellIndex}>{cell}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function renderBar(input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  if (!Array.isArray(input.value))
    return <InvalidData t={t} />;
  const items: Array<{ label: string; value: number }> = [];
  for (const item of input.value) {
    if (!item || typeof item !== "object")
      return <InvalidData t={t} />;
    const entry = item as { label?: unknown; value?: unknown };
    if (typeof entry.label !== "string" || typeof entry.value !== "number" || !Number.isFinite(entry.value))
      return <InvalidData t={t} />;
    items.push({ label: entry.label, value: entry.value });
  }
  if (items.length === 0)
    return <EmptyData t={t} />;
  const max = Math.max(0, ...items.map(item => Math.abs(item.value)));
  return (
    <ul className="space-y-2.5" data-testid="lite-bar">
      {items.map((item, index) => {
        const percent = max > 0 ? Math.min(100, (Math.abs(item.value) / max) * 100) : 0;
        return (
          <li className="space-y-1" key={index}>
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="truncate text-ink-soft">{item.label}</span>
              <span className="shrink-0 tabular-nums text-ink-muted">{formatNumber(item.value)}</span>
            </div>
            <div className="h-2 overflow-hidden rounded-full bg-surface" aria-hidden>
              <div className="h-full rounded-full bg-accent-fill" style={{ width: `${percent}%` }} />
            </div>
          </li>
        );
      })}
    </ul>
  );
}

function renderLine(component: Extract<LiteComponent, { type: "line" }>, input: ComponentInput, t: TFunction<"apps">) {
  if (input.status === "pending")
    return <p className="text-xs text-ink-muted">{t("lite.loadingShort")}</p>;
  if (input.status === "empty")
    return <EmptyData t={t} />;
  if (input.status === "error")
    return <p className="text-xs text-danger" role="alert">{t("lite.sourceError", { error: input.error })}</p>;
  if (!Array.isArray(input.value))
    return <InvalidData t={t} />;
  const points: number[] = [];
  for (const point of input.value) {
    if (typeof point !== "number" || !Number.isFinite(point))
      return <InvalidData t={t} />;
    points.push(point);
  }
  if (points.length === 0)
    return <EmptyData t={t} />;
  const width = 100;
  const height = 36;
  const min = Math.min(...points);
  const max = Math.max(...points);
  const range = max - min;
  const coords = points.map((point, index) => {
    const x = points.length === 1 ? width / 2 : (index / (points.length - 1)) * width;
    const y = range === 0 ? height / 2 : height - ((point - min) / range) * height;
    return [x, y] as const;
  });
  const polyline = coords.map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`).join(" ");
  const label = component.title || t("lite.lineLabel");
  return (
    <div className="text-accent" data-testid="lite-line">
      <svg
        aria-label={label}
        className="h-28 w-full overflow-visible"
        preserveAspectRatio="none"
        role="img"
        viewBox={`0 0 ${width} ${height}`}
      >
        <line className="text-line-soft" stroke="currentColor" strokeWidth="0.5" x1="0" x2={width} y1={height} y2={height} vectorEffect="non-scaling-stroke" />
        {coords.length === 1
          ? (
              <circle cx={coords[0]?.[0] ?? width / 2} cy={coords[0]?.[1] ?? height / 2} fill="currentColor" r="1.2" />
            )
          : (
              <polyline
                fill="none"
                points={polyline}
                stroke="currentColor"
                strokeLinecap="round"
                strokeLinejoin="round"
                strokeWidth="1.5"
                vectorEffect="non-scaling-stroke"
              />
            )}
      </svg>
      <div className="mt-1 flex justify-between text-[11px] tabular-nums text-ink-muted">
        <span>{formatNumber(min)}</span>
        <span>{formatNumber(max)}</span>
      </div>
    </div>
  );
}

function cardClass(type: LiteComponent["type"]): string {
  const spans: Record<LiteComponent["type"], string> = {
    metric: "",
    text: "sm:col-span-2 lg:col-span-3",
    list: "",
    table: "sm:col-span-2 lg:col-span-3",
    bar: "sm:col-span-2 lg:col-span-2",
    line: "sm:col-span-2 lg:col-span-2",
  };
  return cn(
    "min-w-0 rounded-lg border border-line-soft bg-surface-subtle/40 p-3",
    spans[type],
  );
}

function LiteComponentCard({ component, input }: { component: LiteComponent; input: ComponentInput }) {
  const { t } = useTranslation("apps");
  const title = component.type === "metric" ? component.label : component.title;
  let body: ReactNode;
  switch (component.type) {
    case "metric":
      body = renderMetric(component, input, t);
      break;
    case "text":
      body = renderText(input, t);
      break;
    case "list":
      body = renderList(input, t);
      break;
    case "table":
      body = renderTable(component, input, t);
      break;
    case "bar":
      body = renderBar(input, t);
      break;
    case "line":
      body = renderLine(component, input, t);
      break;
  }
  return (
    <section
      aria-label={title || undefined}
      className={cardClass(component.type)}
      data-testid={`lite-component-${component.type}`}
    >
      {title
        ? (
            <h3 className={cn(
              "truncate text-xs text-ink-muted",
              component.type === "metric" ? "font-medium" : "mb-2 font-medium",
            )}
            >
              {title}
            </h3>
          )
        : component.type !== "metric" ? <div className="mb-2" /> : null}
      {body}
    </section>
  );
}

export function LiteAppFrame({ app, active, fullscreen, onFullscreenChange, onBack, fetchSources }: LiteAppFrameProps) {
  const { t } = useTranslation("apps");
  const theme = useResolvedTheme();
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const appRef = useRef(app);
  appRef.current = app;
  const fetchSourcesRef = useRef(fetchSources ?? fetchLiteSources);
  fetchSourcesRef.current = fetchSources ?? fetchLiteSources;
  const lite = app.lite;
  const liteKey = useMemo(() => (lite ? JSON.stringify(lite) : ""), [lite]);
  const components = lite?.components ?? [];
  const sources = useMemo(() => liteSources(lite), [lite]);
  const hasSources = sources.length > 0;
  const building = app.draft === true;
  const [results, setResults] = useState<LiteSourceResults>({});
  const [loading, setLoading] = useState(hasSources && !building);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const refreshSeconds = typeof lite?.refreshSeconds === "number" && lite.refreshSeconds >= 5
    ? lite.refreshSeconds
    : null;

  useEffect(() => {
    let alive = true;
    if (building || !hasSources) {
      setResults({});
      setError(null);
      setLoading(false);
      return () => {
        alive = false;
      };
    }
    setLoading(true);
    setError(null);
    fetchSourcesRef.current(appRef.current, themeRef.current)
      .then((next) => {
        if (!alive)
          return;
        setResults(next);
        setLoading(false);
      })
      .catch((caught) => {
        if (!alive)
          return;
        setError(caught instanceof Error ? caught.message : String(caught));
        setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [app.id, liteKey, building, hasSources, nonce]);

  useEffect(() => {
    if (!active || building || !refreshSeconds)
      return;
    const timer = window.setInterval(() => setNonce(value => value + 1), refreshSeconds * 1000);
    return () => window.clearInterval(timer);
  }, [active, building, refreshSeconds]);

  const leaveFullscreen = () => onFullscreenChange(false);
  const toggleFullscreen = () => onFullscreenChange(!fullscreen);
  useCommand("apps.fullscreen", toggleFullscreen, active);
  useCommand("apps.back", () => {
    if (fullscreen) {
      leaveFullscreen();
      return;
    }
    onBack();
  }, active);

  const back = () => {
    leaveFullscreen();
    onBack();
  };

  const initialLoading = loading && hasSources && Object.keys(results).length === 0;

  return (
    <section
      aria-label={app.title}
      className={cn(
        "flex flex-col bg-surface text-ink",
        fullscreen ? "fixed inset-0 z-50" : "h-full min-h-0",
      )}
      data-fullscreen={fullscreen ? "true" : undefined}
      data-testid="lite-app-frame"
    >
      {fullscreen
        ? null
        : (
            <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line-soft px-3">
              <Button aria-label={t("back")} size="xs" variant="ghost" onClick={back}>
                <X className="size-4" />
              </Button>
              <div className="min-w-0 flex-1">
                <h1 className="truncate text-sm font-semibold text-ink">{app.title}</h1>
                {app.description
                  ? <p className="truncate text-xs text-ink-muted">{app.description}</p>
                  : null}
              </div>
              {building
                ? null
                : (
                    <>
                      <Button
                        aria-label={t("reload")}
                        data-testid="lite-refresh"
                        disabled={loading}
                        size="xs"
                        title={t("reload")}
                        variant="ghost"
                        onClick={() => setNonce(value => value + 1)}
                      >
                        <RefreshCw className={cn("size-3.5", loading && "animate-spin")} />
                      </Button>
                      <Button
                        aria-label={t("fullscreen")}
                        size="xs"
                        title={t("fullscreen")}
                        variant="ghost"
                        onClick={toggleFullscreen}
                      >
                        <Maximize2 className="size-3.5" />
                      </Button>
                    </>
                  )}
            </header>
          )}
      <div className="relative min-h-0 flex-1 overflow-y-auto" data-testid="lite-app-body">
        {building
          ? (
              <div
                className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center"
                data-testid="lite-building"
              >
                <span className="inline-flex size-12 items-center justify-center rounded-full border border-line-soft bg-surface-subtle text-accent">
                  <Loader2 className="size-5 animate-spin" />
                </span>
                <p className="text-sm font-medium text-ink">{t("building.title")}</p>
                <p className="max-w-sm text-xs leading-5 text-ink-muted">{t("building.body")}</p>
              </div>
            )
          : null}
        {!building && error
          ? (
              <div className="flex h-full items-center justify-center p-8" data-testid="lite-error">
                <div className="max-w-md space-y-2 text-center">
                  <p className="text-sm font-medium text-ink">{t("frameError")}</p>
                  <p className="text-xs text-ink-muted">{error}</p>
                  <Button size="sm" variant="secondary" onClick={() => setNonce(value => value + 1)}>
                    {t("retry")}
                  </Button>
                </div>
              </div>
            )
          : null}
        {!building && !error && initialLoading
          ? (
              <div className="absolute inset-0 flex items-center justify-center" data-testid="lite-loading">
                <div className="flex items-center gap-2 text-xs text-ink-muted">
                  <Loader2 className="size-4 animate-spin" />
                  <span>{t("lite.loading")}</span>
                </div>
              </div>
            )
          : null}
        {!building && !error && !initialLoading
          ? (
              <div className="px-4 py-4 sm:px-6 sm:py-5">
                {lite?.title
                  ? <h2 className="mb-4 text-base font-semibold text-ink">{lite.title}</h2>
                  : null}
                {components.length === 0
                  ? <EmptyData t={t} />
                  : (
                      <div
                        className="grid grid-cols-1 items-start gap-3 sm:grid-cols-2 lg:grid-cols-3"
                        data-testid="lite-grid"
                      >
                        {components.map((component, index) => (
                          <LiteComponentCard
                            component={component}
                            input={componentInput(component, results)}
                            key={index}
                          />
                        ))}
                      </div>
                    )}
              </div>
            )
          : null}
      </div>
    </section>
  );
}
