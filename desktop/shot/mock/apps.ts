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

interface MockLiteComponent {
  type: string;
  [key: string]: unknown;
}

interface MockLite {
  title?: string;
  components: MockLiteComponent[];
}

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
  /** Mirrors `app.json`'s `lite` declaration: the desktop paints it without an iframe. */
  lite?: MockLite | null;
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
  {
    id: "quick-reference",
    title: "快捷参考",
    description: "Lite 示例：由 FutureOS 原生渲染，不加载 iframe，也不运行前端脚本",
    icon: "book",
    hasBackend: false,
    pinned: false,
    status: "ok",
    error: null,
    lastOpened: Date.now() - 1000 * 60 * 45,
    lite: {
      title: "FutureOS 应用速查",
      components: [
        {
          type: "text",
          text: "这个应用没有 index.html、app.js 或 server.ts：它的全部界面由 app.json 里的 lite 声明描述，桌面用原生组件按浅色/深色主题直接渲染，打开时不会占用 iframe 槽位。",
        },
        { type: "metric", label: "渲染方式", value: "原生组件" },
        { type: "metric", label: "前端脚本", value: 0 },
        { type: "metric", label: "默认应用", value: 5 },
        {
          type: "list",
          title: "常用操作",
          items: [
            "点开应用卡片进入应用，左上角关闭按钮返回列表",
            "列表顶部可以搜索、置顶、拖动排序和改名",
            "更多数据可通过 app.json 的 lite.source 读取应用后端只读路由",
            "每次修改后运行 future app check <id> 校验声明",
          ],
        },
        {
          type: "table",
          title: "默认应用一览",
          columns: ["应用", "用途"],
          rows: [
            ["系统资源", "CPU、GPU、内存与磁盘占用"],
            ["Token 消耗", "本机会话的用量与花费统计"],
            ["扫雷", "带本地最高分记录的小游戏"],
            ["常用小工具", "计算器、笔记与番茄钟"],
            ["快捷参考", "原生渲染的 Lite 应用示例"],
          ],
        },
        {
          type: "bar",
          title: "打开方式示意（毫秒）",
          items: [
            { label: "原生 Lite", value: 20 },
            { label: "iframe 页面", value: 200 },
          ],
        },
        {
          type: "line",
          title: "一周使用趋势（示例）",
          points: [3, 5, 4, 7, 6, 9, 8],
        },
      ],
    },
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

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/**
 * The self-contained page a paired host returns for `open_app`. The real host
 * inlines the app's own files and its runtime; a static fixture is enough to
 * capture the remote app frame's toolbar and modify composer.
 */
export function remoteAppBundle(args: { appId?: unknown; appTheme?: unknown } | null | undefined) {
  const id = String(args?.appId ?? "");
  const app = APPS.find(item => item.id === id);
  const title = escapeHtml(app?.title ?? id);
  const description = escapeHtml(app?.description ?? "");
  const theme = args?.appTheme === "light" ? "light" : "dark";
  const html = `<!doctype html><html lang="zh" data-theme="${theme}"><head><meta charset="utf-8">
<style>
:root{color-scheme:${theme};--bg:#0e1116;--panel:#161a21;--line:#272d38;--ink:#e7ebf1;--muted:#98a2b3;--accent:#5b8def}
[data-theme=light]{--bg:#f5f6f8;--panel:#fff;--line:#e2e6ed;--ink:#1b2230;--muted:#657084;--accent:#2f6fde}
*{box-sizing:border-box}body{margin:0;font:14px/1.55 -apple-system,BlinkMacSystemFont,'PingFang SC','Microsoft YaHei',sans-serif;background:var(--bg);color:var(--ink)}
header{display:flex;align-items:center;padding:18px 24px;border-bottom:1px solid var(--line);background:var(--panel)}h1{margin:0;font-size:16px}.desc{margin:4px 0 0;color:var(--muted);font-size:12px}
main{display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:14px;padding:24px}
.card{border:1px solid var(--line);border-radius:12px;background:var(--panel);padding:16px}.label{font-size:11px;color:var(--muted)}.value{margin-top:8px;font-size:22px;font-weight:600}.up{color:#3fb950}.accent{color:var(--accent)}
</style></head><body><header><div><h1>${title}</h1><p class="desc">${description}</p></div></header>
<main><div class="card"><div class="label">今日涨跌分布</div><div class="value up">+1.84%</div></div>
<div class="card"><div class="label">领涨行业</div><div class="value">半导体</div></div>
<div class="card"><div class="label">宏观情绪</div><div class="value accent">偏积极</div></div>
<div class="card"><div class="label">数据来源</div><div class="value">trade_os</div></div></main></body></html>`;
  return {
    appId: id,
    title: app?.title ?? id,
    token: "shot-remote-app-token",
    html,
  };
}

/** The app workspace and reusable conversation a host reports for `prepare_app_modify`. */
export function remoteAppModifyTarget(appId: string) {
  const app = appsSnapshot().apps.find(item => item.id === appId);
  if (!app)
    return null;
  return {
    workspace: { id: "ws_remote_apps", name: "应用", path: "/Users/studio/.future/apps", description: null },
    sessionId: "rs_forest",
    threadId: "th_forest",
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
