import type { ReactNode } from "react";
import type { AppRuntimeStatus, AppsRuntimeStatus } from "./appsClient";
import { Activity, Loader2, RefreshCw, TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { cn } from "../../lib/cn";
import { formatBytes, formatNumber } from "../../lib/format";
import { appStatus, releaseLoadedApps } from "./appsClient";

/**
 * Where the diagnostics come from. Local apps use the host's `apps_status`
 * command; the seam keeps the dialog testable without a Tauri bridge.
 */
export interface AppDiagnosticsAdapter {
  load: (ids?: string[]) => Promise<AppsRuntimeStatus>;
  /** Drop loaded backends now; returns the ids that were released. */
  release?: () => Promise<string[]>;
}

const LOCAL_APP_DIAGNOSTICS_ADAPTER: AppDiagnosticsAdapter = {
  load: ids => appStatus(ids),
  release: releaseLoadedApps,
};

interface AppDiagnosticsDialogProps {
  open: boolean;
  onClose: () => void;
  /** Restrict the report to these app ids; omitted reports every app. */
  ids?: string[];
  /**
   * Whether this desktop has an app runtime installed. `false` renders a clear
   * "no backend" empty state without calling the host; `undefined` skips that
   * check when the caller cannot report it.
   */
  runtimeAvailable?: boolean;
  /** Stable adapter; defaults to this computer's app service. */
  adapter?: AppDiagnosticsAdapter;
}

/** The host's no-service error, shared with `host/src/apps/status.rs`. */
function isServiceNotRunningError(message: string): boolean {
  return /app service is not running/i.test(message);
}

function errorText(caught: unknown): string {
  return caught instanceof Error ? caught.message : String(caught);
}

function formatStartedAt(ms: number | null | undefined, language: string): string {
  if (ms == null || ms <= 0)
    return "—";
  const date = new Date(ms);
  if (Number.isNaN(date.getTime()))
    return "—";
  try {
    return new Intl.DateTimeFormat(language.startsWith("zh") ? "zh-CN" : "en-US", {
      dateStyle: "medium",
      timeStyle: "medium",
    }).format(date);
  }
  catch {
    return date.toLocaleString();
  }
}

function Stat({ label, testId, value }: { label: string; testId?: string; value: ReactNode }) {
  return (
    <div className="min-w-0" data-testid={testId}>
      <dt className="truncate text-[10px] uppercase tracking-wide text-ink-muted">{label}</dt>
      <dd className="wrap-break-word text-xs leading-5 text-ink">{value}</dd>
    </div>
  );
}

function stateBadgeClass(status: AppRuntimeStatus["status"]): string {
  switch (status) {
    case "ok":
      return "bg-accent/10 text-accent";
    case "invalid":
    case "backendError":
      return "bg-danger/10 text-danger";
    default:
      return "bg-surface text-ink-muted";
  }
}

/**
 * Read-only diagnostics for the local app service and every app it hosts.
 *
 * Shows what `future app status` reports: service pid/port/start time, cache
 * usage against budgets, idle unloading, worker isolation counters, and per
 * app health, worker/loaded/isolated flags, error and `data/` size. Opening
 * the panel never starts the service; when it is not running (or the desktop
 * has no app runtime) the dialog says so clearly instead of failing silently.
 */
export function AppDiagnosticsDialog({
  open,
  onClose,
  ids,
  runtimeAvailable,
  adapter = LOCAL_APP_DIAGNOSTICS_ADAPTER,
}: AppDiagnosticsDialogProps) {
  const { t, i18n } = useTranslation("apps");
  const [status, setStatus] = useState<AppsRuntimeStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [releasing, setReleasing] = useState(false);

  useEffect(() => {
    if (!open)
      return;
    if (runtimeAvailable === false) {
      setStatus(null);
      setError(null);
      setLoading(false);
      return;
    }
    let alive = true;
    setLoading(true);
    setError(null);
    adapter.load(ids)
      .then((next) => {
        if (!alive)
          return;
        setStatus(next ?? null);
      })
      .catch((caught) => {
        if (!alive)
          return;
        setStatus(null);
        setError(errorText(caught));
      })
      .finally(() => {
        if (alive)
          setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [adapter, ids, open, reloadNonce, runtimeAvailable]);

  function refresh() {
    setReloadNonce(value => value + 1);
  }

  function release() {
    if (!adapter.release || releasing)
      return;
    setReleasing(true);
    adapter.release()
      .then(() => refresh())
      .catch(caught => setError(errorText(caught)))
      .finally(() => setReleasing(false));
  }

  const locale = i18n.language;
  const number = (value: number) => formatNumber(value, locale);
  const yesNo = (value: boolean) => (value ? t("diagnostics.isolation.yes") : t("diagnostics.isolation.no"));
  const listOrNone = (items: string[]) => (items.length > 0 ? items.join(", ") : t("diagnostics.none"));
  const serviceDown = error !== null && isServiceNotRunningError(error);

  const retryButton = (
    <Button
      data-testid="app-diagnostics-retry"
      disabled={loading}
      leftIcon={<Loader2 className={cn("size-3.5", loading && "animate-spin")} />}
      size="xs"
      variant="secondary"
      onClick={refresh}
    >
      {t("diagnostics.retry")}
    </Button>
  );

  return (
    <Dialog
      className="max-w-2xl"
      description={t("diagnostics.description")}
      footer={(
        <>
          <Button
            data-testid="app-diagnostics-refresh"
            disabled={loading}
            leftIcon={<RefreshCw className={cn("size-3.5", loading && "animate-spin")} />}
            size="sm"
            variant="secondary"
            onClick={refresh}
          >
            {t("diagnostics.refresh")}
          </Button>
          {adapter.release
            ? (
                <Button
                  data-testid="app-diagnostics-release"
                  disabled={loading || releasing}
                  size="sm"
                  variant="secondary"
                  onClick={release}
                >
                  {t(releasing ? "diagnostics.releasing" : "diagnostics.release")}
                </Button>
              )
            : null}
          <Button
            data-testid="app-diagnostics-close"
            size="sm"
            variant="secondary"
            onClick={onClose}
          >
            {t("diagnostics.close")}
          </Button>
        </>
      )}
      onClose={onClose}
      open={open}
      title={t("diagnostics.title")}
    >
      <div className="max-h-[65vh] space-y-4 overflow-y-auto pr-1">
        {runtimeAvailable === false
          ? (
              <div className="py-8 text-center" data-testid="app-diagnostics-no-runtime">
                <Activity className="mx-auto mb-2 size-5 text-ink-muted" />
                <p className="text-sm font-medium text-ink">{t("diagnostics.noRuntime.title")}</p>
                <p className="mx-auto mt-1 max-w-sm text-xs leading-5 text-ink-muted">
                  {t("diagnostics.noRuntime.body")}
                </p>
              </div>
            )
          : null}

        {runtimeAvailable !== false && loading && !status
          ? (
              <p
                className="flex items-center gap-2 py-8 text-xs text-ink-muted"
                data-testid="app-diagnostics-loading"
              >
                <Loader2 className="size-3.5 animate-spin" />
                {t("diagnostics.loading")}
              </p>
            )
          : null}

        {runtimeAvailable !== false && !loading && error
          ? (
              serviceDown
                ? (
                    <div className="space-y-3 py-6 text-center" data-testid="app-diagnostics-service-down" role="status">
                      <p className="text-sm font-medium text-ink">{t("diagnostics.serviceNotRunning.title")}</p>
                      <p className="mx-auto max-w-md text-xs leading-5 text-ink-muted">
                        {t("diagnostics.serviceNotRunning.body")}
                      </p>
                      {retryButton}
                    </div>
                  )
                : (
                    <div className="space-y-3 py-4" data-testid="app-diagnostics-error" role="alert">
                      <p className="flex items-start gap-1.5 text-xs text-danger">
                        <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                        <span>{t("diagnostics.loadFailed", { error })}</span>
                      </p>
                      {retryButton}
                    </div>
                  )
            )
          : null}

        {runtimeAvailable !== false && !loading && !error && status
          ? (
              status.apps.length === 0
                ? (
                    <div className="py-8 text-center" data-testid="app-diagnostics-empty">
                      <p className="text-sm font-medium text-ink">{t("diagnostics.empty.title")}</p>
                      <p className="mx-auto mt-1 max-w-sm text-xs leading-5 text-ink-muted">
                        {t("diagnostics.empty.body")}
                      </p>
                    </div>
                  )
                : (
                    <div className="space-y-4" data-testid="app-diagnostics-content">
                      <section
                        className="rounded-md border border-line-soft bg-surface-subtle px-3 py-2"
                        data-testid="app-diagnostics-service"
                      >
                        <h3 className="text-xs font-medium text-ink">{t("diagnostics.service.title")}</h3>
                        <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-4">
                          <Stat
                            label={t("diagnostics.service.state")}
                            value={status.server.running
                              ? t("diagnostics.service.running")
                              : t("diagnostics.service.stopped")}
                          />
                          <Stat label={t("diagnostics.service.pid")} value={status.server.pid != null ? number(status.server.pid) : "—"} />
                          <Stat label={t("diagnostics.service.port")} value={status.server.port != null ? number(status.server.port) : "—"} />
                          <Stat
                            label={t("diagnostics.service.startedAt")}
                            value={formatStartedAt(status.server.startedAt, i18n.language)}
                          />
                          <Stat
                            label={t("diagnostics.service.memory")}
                            testId="app-diagnostics-service-memory"
                            value={status.memory
                              ? t("diagnostics.service.memoryUsage", {
                                  rss: formatBytes(status.memory.rssBytes),
                                  heap: formatBytes(status.memory.heapUsedBytes),
                                })
                              : "—"}
                          />
                        </dl>
                      </section>

                      <section
                        className="rounded-md border border-line-soft px-3 py-2"
                        data-testid="app-diagnostics-caches"
                      >
                        <h3 className="text-xs font-medium text-ink">{t("diagnostics.caches.title")}</h3>
                        <dl className="mt-2 space-y-2 text-xs">
                          <div data-testid="app-diagnostics-cache-route">
                            <dt className="text-ink-muted">{t("diagnostics.caches.route")}</dt>
                            <dd className="text-ink">
                              {t("diagnostics.caches.usage", {
                                entries: number(status.caches.route.entries),
                                entryBudget: number(status.caches.route.budgetEntries),
                                bytes: formatBytes(status.caches.route.bytes),
                                byteBudget: formatBytes(status.caches.route.budgetTotalBytes),
                              })}
                              {" · "}
                              {t("diagnostics.caches.appBudget", {
                                budget: formatBytes(status.caches.route.budgetAppBytes),
                              })}
                            </dd>
                          </div>
                          <div data-testid="app-diagnostics-cache-html">
                            <dt className="text-ink-muted">{t("diagnostics.caches.html")}</dt>
                            <dd className="text-ink">
                              {t("diagnostics.caches.usage", {
                                entries: number(status.caches.html.entries),
                                entryBudget: number(status.caches.html.budgetEntries),
                                bytes: formatBytes(status.caches.html.bytes),
                                byteBudget: formatBytes(status.caches.html.budgetBytes),
                              })}
                            </dd>
                          </div>
                          <div data-testid="app-diagnostics-cache-remoteResource">
                            <dt className="text-ink-muted">{t("diagnostics.caches.remoteResource")}</dt>
                            <dd className="text-ink">
                              {t("diagnostics.caches.usage", {
                                entries: number(status.caches.remoteResource.entries),
                                entryBudget: number(status.caches.remoteResource.budgetEntries),
                                bytes: formatBytes(status.caches.remoteResource.bytes),
                                byteBudget: formatBytes(status.caches.remoteResource.budgetBytes),
                              })}
                            </dd>
                          </div>
                        </dl>
                      </section>

                      <div className="grid gap-4 sm:grid-cols-2">
                        <section
                          className="rounded-md border border-line-soft px-3 py-2"
                          data-testid="app-diagnostics-idle"
                        >
                          <h3 className="text-xs font-medium text-ink">{t("diagnostics.idle.title")}</h3>
                          <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-2">
                            <Stat
                              label={t("diagnostics.idle.threshold")}
                              value={`${number(status.idle.thresholdMs)} ms`}
                            />
                            <Stat label={t("diagnostics.idle.unloaded")} value={number(status.idle.unloaded)} />
                            <Stat label={t("diagnostics.idle.dbsClosed")} value={number(status.idle.dbsClosed)} />
                            <Stat
                              label={t("diagnostics.idle.loadedApps")}
                              testId="app-diagnostics-idle-loaded"
                              value={listOrNone(status.idle.loadedApps)}
                            />
                          </dl>
                        </section>

                        <section
                          className="rounded-md border border-line-soft px-3 py-2"
                          data-testid="app-diagnostics-isolation"
                        >
                          <h3 className="text-xs font-medium text-ink">{t("diagnostics.isolation.title")}</h3>
                          <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-2">
                            <Stat label={t("diagnostics.isolation.enabled")} value={yesNo(status.isolation.enabled)} />
                            <Stat
                              label={t("diagnostics.isolation.idle")}
                              value={`${number(status.isolation.idleMs)} ms`}
                            />
                            <Stat
                              label={t("diagnostics.isolation.workers")}
                              testId="app-diagnostics-isolation-workers"
                              value={listOrNone(status.isolation.workers)}
                            />
                            <Stat label={t("diagnostics.isolation.spawns")} value={number(status.isolation.spawns)} />
                            <Stat
                              label={t("diagnostics.isolation.maxWorkers")}
                              value={status.isolation.maxWorkers != null ? number(status.isolation.maxWorkers) : "—"}
                            />
                            <Stat
                              label={t("diagnostics.isolation.capacityEvictions")}
                              value={number(status.isolation.capacityEvictions ?? 0)}
                            />
                            <Stat label={t("diagnostics.isolation.requests")} value={number(status.isolation.requests)} />
                            <Stat label={t("diagnostics.isolation.crashes")} value={number(status.isolation.crashes)} />
                            <Stat
                              label={t("diagnostics.isolation.idleExits")}
                              value={number(status.isolation.idleExits)}
                            />
                            <Stat label={t("diagnostics.isolation.fallbacks")} value={number(status.isolation.fallbacks)} />
                          </dl>
                        </section>
                      </div>

                      <section className="space-y-2" data-testid="app-diagnostics-apps">
                        <h3 className="text-xs font-medium text-ink">{t("diagnostics.apps.title")}</h3>
                        {status.apps.map((app) => {
                          const stateLabel = app.status === "ok"
                            ? t("state.ok")
                            : app.status === "invalid"
                              ? t("state.invalid")
                              : t("state.backendError");
                          return (
                            <article
                              className="rounded-md border border-line-soft px-3 py-2"
                              data-app-id={app.id}
                              data-status={app.status}
                              data-testid="app-diagnostics-app"
                              key={app.id}
                            >
                              <header className="flex flex-wrap items-center gap-2">
                                <span className="text-xs font-medium text-ink">{app.title}</span>
                                <span className="font-mono text-[10px] text-ink-muted">{app.id}</span>
                                <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${stateBadgeClass(app.status)}`}>
                                  {stateLabel}
                                </span>
                                {app.draft
                                  ? (
                                      <span className="rounded bg-surface px-1.5 py-0.5 text-[10px] font-medium text-ink-muted">
                                        {t("diagnostics.apps.draft")}
                                      </span>
                                    )
                                  : null}
                              </header>
                              <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-4">
                                <Stat
                                  label={t("diagnostics.apps.health")}
                                  testId="app-diagnostics-app-health"
                                  value={app.ok ? t("diagnostics.apps.healthy") : t("diagnostics.apps.unhealthy")}
                                />
                                <Stat label={t("diagnostics.apps.backend")} value={yesNo(app.hasBackend)} />
                                <Stat label={t("diagnostics.apps.isolated")} value={yesNo(app.isolated)} />
                                <Stat label={t("diagnostics.apps.loaded")} value={yesNo(app.loaded)} />
                                <Stat
                                  label={t("diagnostics.apps.worker")}
                                  testId="app-diagnostics-app-worker"
                                  value={app.workerRunning
                                    ? t("diagnostics.apps.running")
                                    : t("diagnostics.apps.stopped")}
                                />
                                <Stat
                                  label={t("diagnostics.apps.data")}
                                  testId="app-diagnostics-app-data"
                                  value={t("diagnostics.apps.dataSummary", {
                                    bytes: formatBytes(app.data.bytes),
                                    files: number(app.data.files),
                                  })}
                                />
                                <div className="col-span-2 min-w-0">
                                  <dt className="truncate text-[10px] uppercase tracking-wide text-ink-muted">
                                    {t("diagnostics.apps.path")}
                                  </dt>
                                  <dd className="wrap-break-all font-mono text-[11px] leading-5 text-ink-soft">
                                    {app.data.path}
                                  </dd>
                                </div>
                                <Stat
                                  label={t("diagnostics.apps.error")}
                                  testId="app-diagnostics-app-error"
                                  value={app.error || t("diagnostics.none")}
                                />
                              </dl>
                            </article>
                          );
                        })}
                      </section>
                    </div>
                  )
            )
          : null}
      </div>
    </Dialog>
  );
}
