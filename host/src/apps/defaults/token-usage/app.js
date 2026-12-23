// Token usage: one SQLite read per range (the backend caches for 45 s), then
// paint the KPIs, a stacked daily chart and two leaderboards. No framework.

// Run `bun build.mjs` after edits. Remote pages cannot resolve nested JS imports.
import { createLifecycle, createPoller } from "../shared/app-lifecycle.js";
import { createQuery } from "../shared/app-query.js";

const POLL_MS = 60_000;
const $ = (id) => document.getElementById(id);

const ui = {
  status: $("status"),
  subtitle: $("subtitle"),
  ranges: $("ranges"),
  refresh: $("refresh"),
  empty: $("empty"),
  emptyReason: $("empty-reason"),
  emptyPath: $("empty-path"),
  content: $("content"),
  kpiTokens: $("kpi-tokens"),
  kpiTokensSub: $("kpi-tokens-sub"),
  kpiEstimate: $("kpi-estimate"),
  kpiEstimateSub: $("kpi-estimate-sub"),
  ocCard: $("oc-card"),
  ocAmount: $("kpi-oc"),
  ocSub: $("kpi-oc-sub"),
  kpiCredits: $("kpi-credits"),
  kpiCreditsSub: $("kpi-credits-sub"),
  kpiCache: $("kpi-cache"),
  kpiCacheSub: $("kpi-cache-sub"),
  kpiSessions: $("kpi-sessions"),
  kpiSessionsSub: $("kpi-sessions-sub"),
  trendSub: $("trend-sub"),
  creditsSub: $("credits-sub"),
  tokensChart: $("tokens-chart"),
  dayDetail: $("day-detail"),
  creditsChart: $("credits-chart"),
  modelsSub: $("models-sub"),
  models: $("models"),
  sessionsSub: $("sessions-sub"),
  sessions: $("sessions"),
};

const RANGE_LABELS = { today: "今天", "7d": "最近 7 天", "30d": "最近 30 天" };
let range = "7d";
let selectedDay = null;
let lastDays = [];
let lastLoaded = 0;

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function formatTokens(value) {
  const n = Number(value) || 0;
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}K`;
  return String(Math.round(n));
}

function amount(n, short = false) {
  if (n == null) return "—";
  if (n > 0 && n < 0.00001) return "<0.00001";
  if (short && n >= 1000) return `${(n / 1000).toFixed(1)}K`;
  return n.toLocaleString("zh-CN", { maximumFractionDigits: n < 1 ? 5 : 2 });
}

function price(row, cny) {
  const value = cny ? row.estimatedCostCny : row.credits;
  if (value == null) return "—";
  const partial = cny ? row.missingEstimate : row.missingCredits;
  return `${cny ? "¥" : ""}${amount(value)}${partial ? "（部分）" : ""}`;
}

function openCodeAmount(row) {
  if (row.openCodeCostUsd == null) return "—";
  return `$${amount(row.openCodeCostUsd)}${row.openCodeReports < row.openCodeRequests ? "（部分）" : ""}`;
}

function prices(row) {
  return [row.estimatedCostCny != null && `API 估价 ${price(row, true)}`,
    row.openCodeRequests > 0 && `OpenCode 记录 ${openCodeAmount(row)}`,
    row.credits != null && `积分 ${price(row, false)}`].filter(Boolean).join(" · ");
}

function requests(row) {
  if (row.requestsEstimated && !row.requests) return "请求数未知";
  return `${row.requestsEstimated ? "约 " : ""}${row.requests.toLocaleString("zh-CN")} 次请求`;
}

function formatPercent(ratio) {
  return ratio == null ? "—" : `${(ratio * 100).toFixed(2)}%`;
}

function localDate() {
  return new Date(Date.now() - new Date().getTimezoneOffset() * 60_000).toISOString().slice(0, 10);
}

function shortTime(iso) {
  if (!iso) return "—";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "—";
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function setStatus(state) {
  ui.status.dataset.state = state;
}

function renderKpis(totals) {
  ui.kpiTokens.textContent = formatTokens(totals.tokens);
  ui.kpiTokensSub.textContent = `输入 ${formatTokens(totals.prompt)} · 输出 ${formatTokens(totals.completion)}`;

  ui.kpiEstimate.textContent = amount(totals.estimatedCostCny);
  ui.kpiEstimateSub.textContent = totals.estimatedCostCny == null ? "无估价记录" :
    `${totals.missingEstimate ? "部分请求 · " : ""}非实际扣款`;
  ui.ocCard.hidden = !(totals.openCodeRequests > 0);
  ui.ocAmount.textContent = amount(totals.openCodeCostUsd);
  ui.ocSub.textContent = totals.openCodeCostUsd == null ? "未记录美元金额" :
    `${totals.openCodeReports < totals.openCodeRequests ? "部分请求 · " : ""}可能含估价，非账单`;
  ui.kpiCredits.textContent = amount(totals.credits);
  ui.kpiCreditsSub.textContent = totals.credits == null ? "平台未上报" :
    totals.missingCredits ? "仅含已上报的请求" : "平台实报";

  ui.kpiCache.textContent = formatPercent(totals.cacheHitRate);
  ui.kpiCacheSub.textContent = `读取 ${formatTokens(totals.cacheRead)} · 写入 ${formatTokens(totals.cacheWrite)}`;

  ui.kpiSessions.textContent = String(totals.sessions);
  ui.kpiSessionsSub.textContent = `${formatTokens(totals.runs)} 次运行 · ${requests(totals)}`;
}

function buildBars(daily, segments, className) {
  const max = Math.max(0, ...daily.map((day) => segments.reduce((sum, key) => sum + (Number(day[key]) || 0), 0)));
  const wrap = el("div", `bars ${className}`);
  for (const day of daily) {
    const column = el("div", "bar-col");
    column.dataset.day = day.day;
    column.tabIndex = 0;
    column.setAttribute("role", "button");
    column.setAttribute("aria-pressed", String(day.day === selectedDay));
    if (day.day === selectedDay) column.classList.add("is-selected");
    const total = segments.reduce((sum, key) => sum + (Number(day[key]) || 0), 0);
    const stack = el("div", "bar-stack");
    for (const key of segments) {
      const value = Number(day[key]) || 0;
      const segment = el("div", `seg seg-${key}`);
      const pct = total > 0 ? (value / max) * 100 : 0;
      segment.style.height = value > 0 ? `max(2px, ${pct}%)` : "0";
      stack.appendChild(segment);
    }
    column.appendChild(stack);
    const title = `${day.day} · Tokens ${formatTokens(day.tokens)} · 输出 ${formatTokens(day.completion)} · ${prices(day) || "无金额记录"}`;
    column.title = title;
    column.setAttribute("aria-label", title);
    wrap.appendChild(column);
  }
  return { wrap, max };
}

function renderAxis(daily) {
  const axis = el("div", "axis");
  const count = daily.length;
  const step = count > 10 ? Math.ceil(count / 6) : 1;
  daily.forEach((day, index) => {
    const labelled = index === 0 || index === count - 1 || index % step === 0;
    const label = el("span", labelled ? "axis-label" : "axis-label axis-hidden", day.day.slice(5));
    axis.appendChild(label);
  });
  return axis;
}

function renderCharts(daily) {
  lastDays = daily;
  if (!selectedDay || !daily.some((day) => day.day === selectedDay)) {
    selectedDay = daily.length ? daily[daily.length - 1].day : null;
  }
  const stackChart = buildBars(daily, ["completion", "uncached", "cacheWrite", "cacheRead"], "bars-tokens");
  ui.tokensChart.replaceChildren(stackChart.wrap, renderAxis(daily));
  ui.trendSub.textContent = `${RANGE_LABELS[range]} · 峰值 ${formatTokens(stackChart.max)} / 天`;

  const cny = daily.some(day => day.estimatedCostCny != null);
  const field = cny ? "estimatedCostCny" : "credits";
  const hidden = daily.every(day => day[field] == null);
  $("amount-head").hidden = ui.creditsChart.hidden = hidden;
  $("amount-title").textContent = cny ? "每日 API 估价 · 元" : "每日 Future 积分";
  const creditMax = Math.max(...daily.map(day => day[field] ?? 0));
  const dense = daily.length > 14 || (daily.length > 1 && daily.some(day => amount(day[field], true).length > 6));
  const credits = el("div", `bars bars-credits${dense ? " is-dense" : ""}`);
  for (const day of daily) {
    const column = el("div", "bar-col");
    column.dataset.day = day.day;
    column.tabIndex = 0;
    column.setAttribute("role", "button");
    column.setAttribute("aria-pressed", String(day.day === selectedDay));
    if (day.day === selectedDay) column.classList.add("is-selected");
    const value = day[field];
    if (day.tokens || value != null) {
      const valueLabel = el("span", "bar-value", amount(value, true));
      valueLabel.setAttribute("aria-hidden", "true");
      column.appendChild(valueLabel);
    }
    const stack = el("div", "bar-stack");
    const segment = el("div", "seg seg-credits");
    segment.style.height = `${value > 0 ? Math.max(2, (value / creditMax) * 100) : 0}%`;
    stack.appendChild(segment);
    column.appendChild(stack);
    const title = `${day.day} · ${prices(day) || "无金额记录"}`;
    column.title = title;
    column.setAttribute("aria-label", title);
    credits.appendChild(column);
  }
  ui.creditsChart.replaceChildren(credits, renderAxis(daily));
  ui.creditsSub.textContent = "仅含有记录的请求";
  renderDayDetail(lastDays.find((day) => day.day === selectedDay));
}

function renderDayDetail(day) {
  if (!day) {
    ui.dayDetail.replaceChildren(el("p", "placeholder", "这个时间段里没有记录。"));
    return;
  }
  const hit = day.prompt > 0 ? formatPercent(day.cacheRead / day.prompt) : "—";
  const header = el("div", "day-detail-head");
  header.appendChild(el("span", "day-detail-date", day.day));
  header.appendChild(el("span", "sub", `${day.sessions} 个会话 · ${requests(day)}`));
  const grid = el("div", "day-detail-grid");
  const count = n => n == null ? "—" : n.toLocaleString("zh-CN");
  const items = [
    ["Tokens", count(day.tokens)],
    ["输入", count(day.prompt)],
    ["缓存读取", count(day.cacheRead), "seg-cacheRead"],
    ["缓存写入", count(day.cacheWrite), "seg-cacheWrite"],
    ["普通输入", count(day.uncached), "seg-uncached"],
    ["缓存命中", hit],
    ["输出", count(day.completion), "seg-completion"],
    ["其中推理", count(day.reasoningTokens) + (day.missingReasoning && day.reasoningTokens != null ? "（部分）" : "")],
    ["API 估价", price(day, true)],
    ...(day.openCodeRequests > 0 ? [["OpenCode 记录", openCodeAmount(day)]] : []),
    ["Future 积分", price(day, false)],
  ];
  for (const [label, value, seg] of items) {
    const item = el("div", "day-detail-item");
    const name = el("span", "day-detail-label");
    if (seg) name.appendChild(el("i", seg));
    name.appendChild(document.createTextNode(label));
    item.appendChild(name);
    item.appendChild(el("span", "day-detail-value mono", value));
    grid.appendChild(item);
  }
  ui.dayDetail.replaceChildren(header, grid);
}

function selectDay(day) {
  selectedDay = day;
  for (const column of document.querySelectorAll(".bar-col[data-day]")) {
    const on = column.dataset.day === selectedDay;
    column.classList.toggle("is-selected", on);
    column.setAttribute("aria-pressed", String(on));
  }
  renderDayDetail(lastDays.find((row) => row.day === selectedDay));
}

function renderModels(models, totalTokens) {
  ui.modelsSub.textContent = `${models.length} 组`;
  if (!models.length) {
    ui.models.replaceChildren(el("p", "placeholder", "这个时间段里没有记录。"));
    return;
  }
  const max = Math.max(1, ...models.map((model) => model.tokens));
  ui.models.replaceChildren(...models.map((model) => {
    const row = el("div", "row");
    const head = el("div", "row-head");
    const name = el("span", "row-title mono", model.model.replace(/^opencode-cli\//, ""));
    name.title = model.model;
    head.appendChild(name);
    head.appendChild(el("span", "mono row-stat", `${formatTokens(model.tokens)} Tokens`));
    row.appendChild(head);
    const bar = el("div", "bar bar-thin");
    const fill = el("div", "bar-fill bar-accent");
    fill.style.width = `${Math.max(2, (model.tokens / max) * 100)}%`;
    bar.appendChild(fill);
    row.appendChild(bar);
    if (prices(model)) row.appendChild(el("div", "row-price", prices(model)));
    const share = totalTokens > 0 ? ((model.tokens / totalTokens) * 100).toFixed(1) : "0";
    const hit = model.prompt > 0 ? formatPercent(model.cacheRead / model.prompt) : "—";
    row.appendChild(el("div", "row-foot", `${share}% 用量 · 命中 ${hit} · ${requests(model)}`));
    return row;
  }));
}

function renderSessions(sessions, totalTokens) {
  ui.sessionsSub.textContent = sessions.length ? `前 ${sessions.length} 个` : "无记录";
  if (!sessions.length) {
    ui.sessions.replaceChildren(el("p", "placeholder", "这个时间段里没有记录。"));
    return;
  }
  const max = Math.max(1, ...sessions.map((session) => session.tokens));
  ui.sessions.replaceChildren(...sessions.map((session) => {
    const row = el("div", "row");
    const head = el("div", "row-head");
    head.appendChild(el("span", "row-title", session.title || session.id.slice(0, 8)));
    head.appendChild(el("span", "mono row-stat", `${formatTokens(session.tokens)} Tokens`));
    row.appendChild(head);
    const bar = el("div", "bar bar-thin");
    const fill = el("div", "bar-fill bar-accent");
    fill.style.width = `${Math.max(2, (session.tokens / max) * 100)}%`;
    bar.appendChild(fill);
    row.appendChild(bar);
    if (prices(session)) row.appendChild(el("div", "row-price", prices(session)));
    const share = totalTokens > 0 ? ((session.tokens / totalTokens) * 100).toFixed(1) : "0";
    row.appendChild(el("div", "row-foot", `${share}% 用量 · ${session.model.replaceAll("opencode-cli/", "")} · ${requests(session)}`));
    row.title = `${session.title || session.id} · ${formatTokens(session.runs)} 次运行`;
    return row;
  }));
}

function render(data) {
  lastLoaded = Date.now();
  setStatus("live");
  if (!data.available) {
    ui.empty.hidden = false;
    ui.content.hidden = true;
    ui.emptyReason.textContent = data.reason || "读取失败";
    ui.emptyPath.textContent = data.db?.path ? `查找位置：${data.db.path}` : "";
    ui.subtitle.textContent = "读不到本机的 agent.db";
    return;
  }
  ui.empty.hidden = true;
  ui.content.hidden = false;
  const dbName = String(data.db?.path || "").split(/[\\/]/).pop() || "agent.db";
  ui.subtitle.textContent = `${dbName} · 数据截至 ${shortTime(data.updatedAt)}`;
  renderKpis(data.totals);
  renderCharts(data.daily);
  renderModels(data.models, data.totals.tokens);
  renderSessions(data.sessions || [], data.totals.tokens);
}

let retryTimer = null;
let errorCount = 0;

function stopRetry() {
  clearTimeout(retryTimer);
  retryTimer = null;
  errorCount = 0;
}

function scheduleRetry() {
  if (retryTimer !== null || ++errorCount > 10) return;
  retryTimer = setTimeout(() => {
    retryTimer = null;
    // Don't let a cached result hide a failed refresh or reset the backoff.
    load(true);
  }, Math.min(8000, 1000 * 2 ** (errorCount - 1)));
}

// One cached query per range + timezone: the shared SDK serves fresh results
// from its TTL cache, shows older cached data immediately while one background
// refresh runs, and persists the latest small result under this app's id.
const query = createQuery(async ({ key, force, signal }) => {
  const [rangeKey, tz] = key.split(":");
  const params = new URLSearchParams({ range: rangeKey, tz });
  if (force) params.set("refresh", "1");
  const response = await fetch(`./api/overview?${params.toString()}`, { signal, headers: force ? { "x-app-refresh": "1" } : {} });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return response.json();
}, {
  key: () => `${range}:${-new Date().getTimezoneOffset()}`,
  ttlMs: 30_000,
  staleMs: 24 * 60 * 60 * 1000,
  persist: { key: "ledger-v11", maxBytes: 256 * 1024 },
  onData: (data, meta) => {
    if (meta.key !== query.key) return;
    if (meta.fromCache && data.available && data.daily.at(-1)?.day !== localDate()) {
      void query.force().catch(() => {});
      return;
    }
    if (!meta.fromCache) stopRetry();
    render(data);
  },
  onError: (error, meta) => {
    if (meta.key !== query.key) return;
    setStatus("error");
    ui.subtitle.textContent = `读取失败：${error.message}`;
    scheduleRetry();
  },
});

// The host installs the replacement token before this listener runs.
window.addEventListener("message", ({ source, data }) => {
  if (source !== window.parent || data?.type !== "future-app:token") return;
  if (typeof data.token !== "string" || !data.token.trim()) return;
  stopRetry();
  load(true);
});

async function load(refresh = false) {
  try {
    await query.load(refresh ? { force: true } : undefined);
  } catch {
    // onError already painted the failure; keep load settled for handlers.
  }
  if (Date.now() - lastLoaded > POLL_MS * 3 && lastLoaded !== 0) setStatus("stale");
}

ui.ranges.addEventListener("click", (event) => {
  const button = event.target.closest("button[data-range]");
  if (!button) return;
  stopRetry();
  range = button.dataset.range;
  for (const other of ui.ranges.querySelectorAll("button[data-range]")) {
    other.setAttribute("aria-selected", String(other === button));
  }
  load();
});

ui.refresh.addEventListener("click", () => {
  stopRetry();
  ui.refresh.disabled = true;
  for (const key of Object.keys(RANGE_LABELS)) query.invalidate(`${key}:${-new Date().getTimezoneOffset()}`);
  load(true).finally(() => {
    ui.refresh.disabled = false;
  });
});

for (const container of [ui.tokensChart, ui.creditsChart]) {
  container.addEventListener("click", (event) => {
    const column = event.target.closest(".bar-col[data-day]");
    if (column) selectDay(column.dataset.day);
  });
  container.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const column = event.target.closest(".bar-col[data-day]");
    if (!column) return;
    event.preventDefault();
    selectDay(column.dataset.day);
  });
}

// Remember the selected range/day across hide/reload, scoped to this app id.
createLifecycle({
  storageKey: "view",
  saveState: () => ({ range, selectedDay }),
  restoreState: (state) => {
    if (state && typeof state.range === "string" && RANGE_LABELS[state.range]) {
      range = state.range;
      for (const button of ui.ranges.querySelectorAll("button[data-range]")) {
        button.setAttribute("aria-selected", String(button.dataset.range === range));
      }
    }
    if (state && typeof state.selectedDay === "string") selectedDay = state.selectedDay;
  },
});

// Pause polling while hidden and refresh once on show (shared helper tracks
// both document.hidden and futureApp.active).
const poller = createPoller(() => load(), { intervalMs: POLL_MS });
poller.start();
