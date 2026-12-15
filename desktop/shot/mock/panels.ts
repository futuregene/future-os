/**
 * Panels, for the screenshot harness.
 *
 * The three entries mirror the panels installed under `~/.future/panels/`, and
 * `panels_open` returns a URL on a real panel service — start it first with
 *
 *   node host/src/panels/runtime/main.ts --port 4321 --home "$HOME/.future/panels" \
 *     --token hosttok --dev-token dev
 *
 * so the iframes in the captures are the real pages rather than a mock of them.
 * `?panels=1` turns the entry on; without it the list is empty and the rail has
 * no panels button, which is the state every other scenario expects.
 */
const params = () => new URLSearchParams(window.location.search);

export const panelsEnabled = () => params().has("panels");

/** `?panelDraft=1` marks one panel as still being built, for the draft capture. */
const panelDraft = () => params().has("panelDraft");

const PANEL_BASE = () => params().get("panelBase") ?? "http://127.0.0.1:4321";
const PANEL_TOKEN = () => params().get("panelToken") ?? "dev";

interface MockPanel {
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

const PANELS: MockPanel[] = [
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

export function panelsSnapshot() {
  return {
    panels: panelsEnabled()
      ? PANELS.map(panel => ({ ...panel, draft: panelDraft() && panel.id === "trade-os" }))
      : [],
    serverRunning: panelsEnabled(),
    runtime: panelsEnabled() ? { kind: "node", program: "/opt/homebrew/bin/node", version: "v26.3.0" } : null,
    error: null,
  };
}

/** The settings switch's server side, as `?panels=1` has it. */
export function panelsSetupStatus(enabled: boolean) {
  const runtime = enabled ? { kind: "node", program: "/opt/homebrew/bin/node", version: "v26.3.0" } : null;
  return {
    enabled,
    runtime,
    runtimeError: null,
    skillInstalled: enabled,
    panels: enabled ? PANELS.length : 0,
    defaultsInstalled: enabled ? ["system-monitor", "token-usage"] : [],
  };
}

export function panelsOpenUrl(args: { id?: string; theme?: string } | null | undefined): string {
  const id = String(args?.id ?? "");
  const theme = args?.theme === "light" ? "light" : "dark";
  return `${PANEL_BASE()}/p/${id}/#__token=${PANEL_TOKEN()}&__theme=${theme}`;
}
