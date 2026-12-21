/**
 * Apps, for the screenshot harness.
 *
 * The three entries mirror the apps installed under `~/.future/apps/`, and
 * `apps_open` returns a URL on a real app service — start it first with
 *
 *   node host/src/apps/runtime/main.ts --port 4321 --home "$HOME/.future/apps" \
 *     --token hosttok --dev-token dev
 *
 * so the iframes in the captures are the real pages rather than a mock of them.
 * `?apps=1` turns the entry on; without it the list is empty and the rail has
 * no apps button, which is the state every other scenario expects.
 */
const params = () => new URLSearchParams(window.location.search);

export const appsEnabled = () => params().has("apps");

/** `?appDraft=1` marks one app as still being built, for the draft capture. */
const appDraft = () => params().has("appDraft");

const APP_BASE = () => params().get("appBase") ?? "http://127.0.0.1:4321";
const APP_TOKEN = () => params().get("appToken") ?? "dev";

interface MockApp {
  id: string;
  title: string;
  description: string;
  icon: string;
  hasBackend: boolean;
  pinned: boolean;
  status: "ok" | "invalid" | "backendError";
  error: string | null;
  lastOpened: number;
}

const APPS: MockApp[] = [
  {
    id: "system-monitor",
    title: "系统资源",
    description: "CPU、GPU、内存、硬盘与网络的实时占用",
    icon: "gauge",
    hasBackend: true,
    pinned: true,
    status: "ok",
    error: null,
    lastOpened: Date.now() - 1000 * 60 * 5,
  },
  {
    id: "token-usage",
    title: "Token 消耗",
    description: "本机会话的输入、输出、缓存命中与花费统计",
    icon: "coins",
    hasBackend: true,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: Date.now() - 1000 * 60 * 2,
  },
  {
    id: "trade-os",
    title: "Trade OS 市场",
    description: "涨跌分布、领涨领跌与宏观行情，数据来自本机 trade_os 库",
    icon: "candles",
    hasBackend: true,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: Date.now() - 1000 * 60 * 20,
  },
  {
    id: "nebula",
    title: "星云",
    description: "一个可以吹散粒子的流场",
    icon: "sparkles",
    hasBackend: false,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: Date.now() - 1000 * 60 * 90,
  },
];

export function appsSnapshot() {
  return {
    apps: appsEnabled()
      ? APPS.map(app => ({ ...app, draft: appDraft() && app.id === "trade-os" }))
      : [],
    serverRunning: appsEnabled(),
    runtime: appsEnabled() ? { kind: "node", program: "/opt/homebrew/bin/node", version: "v26.3.0" } : null,
    error: null,
  };
}

/** The settings switch's server side, as `?apps=1` has it. */
export function appsSetupStatus(enabled: boolean) {
  const runtime = enabled ? { kind: "node", program: "/opt/homebrew/bin/node", version: "v26.3.0" } : null;
  return {
    enabled,
    runtime,
    runtimeError: null,
    skillInstalled: enabled,
    apps: enabled ? APPS.length : 0,
    defaultsInstalled: enabled ? ["system-monitor", "token-usage"] : [],
  };
}

/**
 * Live diagnostics for the screenshot harness: mirrors `future app status`
 * with fixture numbers so the panel can be captured without a running host.
 */
export function appsStatus(args: { ids?: string[] | null } | null | undefined) {
  const apps = appsSnapshot().apps;
  const requested = Array.isArray(args?.ids) && args!.ids!.length > 0 ? args!.ids! : null;
  const selected = requested ? apps.filter(app => requested.includes(app.id)) : apps;
  const loaded = selected.filter(app => app.status === "ok").map(app => app.id);
  const running = appsEnabled();
  return {
    server: {
      running,
      pid: running ? 24680 : null,
      port: running ? 4321 : null,
      startedAt: running ? Date.now() - 1000 * 60 * 42 : null,
    },
    caches: {
      route: {
        entries: 12,
        bytes: 184320,
        budgetEntries: 256,
        budgetAppBytes: 4 * 1024 * 1024,
        budgetTotalBytes: 32 * 1024 * 1024,
      },
      html: { entries: 6, bytes: 65536, budgetEntries: 64, budgetBytes: 16 * 1024 * 1024 },
      remoteResource: { entries: 3, bytes: 40960, budgetEntries: 32, budgetBytes: 8 * 1024 * 1024 },
    },
    idle: { thresholdMs: 300000, unloaded: 5, dbsClosed: 3, loadedApps: loaded },
    isolation: {
      enabled: true,
      idleMs: 60000,
      workers: loaded.slice(0, 1),
      spawns: 4,
      requests: 27,
      crashes: 0,
      idleExits: 2,
      fallbacks: 0,
    },
    apps: selected.map((app, index) => ({
      id: app.id,
      title: app.title,
      status: app.status,
      draft: app.draft === true,
      hasBackend: app.hasBackend,
      ok: app.status === "ok",
      error: app.error,
      isolated: index === 0,
      loaded: loaded.includes(app.id),
      workerRunning: index === 0 && loaded.includes(app.id),
      data: {
        path: `~/.future/apps/${app.id}/data`,
        bytes: 1024 * (index + 1) * 3,
        files: index + 2,
      },
    })),
  };
}

export function appsOpenUrl(args: { id?: string; theme?: string } | null | undefined): string {
  const id = String(args?.id ?? "");
  const theme = args?.theme === "light" ? "light" : "dark";
  return `${APP_BASE()}/a/${id}/#__token=${APP_TOKEN()}&__theme=${theme}`;
}
