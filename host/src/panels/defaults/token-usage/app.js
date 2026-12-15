// Token usage: one SQLite read per range (the backend caches for 45 s), then
// paint the KPIs, a stacked daily chart and two leaderboards. No framework.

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
  kpiCredits: $("kpi-credits"),
  kpiCreditsSub: $("kpi-credits-sub"),
  kpiCache: $("kpi-cache"),
  kpiCacheSub: $("kpi-cache-sub"),
  kpiSessions: $("kpi-sessions"),
  kpiSessionsSub: $("kpi-sessions-sub"),
  trendSub: $("trend-sub"),
  creditsSub: $("credits-sub"),
  tokensChart: $("tokens-chart"),
  creditsChart: $("credits-chart"),
  modelsSub: $("models-sub"),
  models: $("models"),
  sessionsSub: $("sessions-sub"),
  sessions: $("sessions"),
};

const RANGE_LABELS = { today: "今天", "7d": "最近 7 天", "30d": "最近 30 天" };
let range = "7d";
let lastLoaded = 0;
let loading = false;

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

function formatTokens(value) {
  const n = Number(value) || 0;
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)} K`;
  return String(Math.round(n));
}

function formatCredits(value) {
  const n = Number(value) || 0;
  return n.toLocaleString("zh-CN", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
}

function formatPercent(ratio) {
  return `${((Number(ratio) || 0) * 100).toFixed(1)}%`;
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

  ui.kpiCredits.textContent = formatCredits(totals.credits);
  ui.kpiCreditsSub.textContent = `credits · 本机记录`;

  ui.kpiCache.textContent = formatPercent(totals.cacheHitRate);
  ui.kpiCacheSub.textContent = `缓存读取 ${formatTokens(totals.cacheRead)} / 新增 ${formatTokens(totals.uncached)}`;

  ui.kpiSessions.textContent = String(totals.sessions);
  ui.kpiSessionsSub.textContent = `${formatTokens(totals.runs)} 次运行 · ${formatTokens(totals.requests)} 次请求`;
}

function buildBars(daily, segments, className) {
  const max = Math.max(1, ...daily.map((day) => segments.reduce((sum, key) => sum + (Number(day[key]) || 0), 0)));
  const wrap = el("div", `bars ${className}`);
  for (const day of daily) {
    const column = el("div", "bar-col");
    const total = segments.reduce((sum, key) => sum + (Number(day[key]) || 0), 0);
    const stack = el("div", "stack");
    for (const key of segments) {
      const value = Number(day[key]) || 0;
      const segment = el("div", `seg seg-${key}`);
      segment.style.height = `${total > 0 ? Math.max(0, (value / max) * 100) : 0}%`;
      stack.appendChild(segment);
    }
    column.appendChild(stack);
    const parts = [`${day.day}`];
    parts.push(`Tokens ${formatTokens(day.tokens)}`);
    parts.push(`缓存读取 ${formatTokens(day.cacheRead)}`);
    parts.push(`新增输入 ${formatTokens(day.prompt - day.cacheRead)}`);
    parts.push(`输出 ${formatTokens(day.completion)}`);
    parts.push(`${formatCredits(day.credits)} credits`);
    parts.push(`${day.requests} 次请求`);
    column.title = parts.join(" · ");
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
  // `uncached` is derived, not a field on the daily rows; attach it first.
  const enriched = daily.map((day) => ({ ...day, uncached: Math.max(0, day.prompt - day.cacheRead) }));
  const stackChart = buildBars(enriched, ["completion", "uncached", "cacheRead"], "bars-tokens");
  ui.tokensChart.replaceChildren(stackChart.wrap, renderAxis(enriched));
  ui.trendSub.textContent = `${RANGE_LABELS[range]} · 峰值 ${formatTokens(stackChart.max)} / 天`;

  const creditMax = Math.max(1, ...enriched.map((day) => day.credits));
  const credits = el("div", "bars bars-credits");
  for (const day of enriched) {
    const column = el("div", "bar-col");
    const stack = el("div", "stack");
    const segment = el("div", "seg seg-credits");
    segment.style.height = `${day.credits > 0 ? Math.max(1, (day.credits / creditMax) * 100) : 0}%`;
    stack.appendChild(segment);
    column.appendChild(stack);
    column.title = `${day.day} · ${formatCredits(day.credits)} credits`;
    credits.appendChild(column);
  }
  ui.creditsChart.replaceChildren(credits, renderAxis(enriched));
  ui.creditsSub.textContent = RANGE_LABELS[range];
}

function renderModels(models, totalTokens) {
  ui.modelsSub.textContent = `${models.length} 个模型`;
  if (!models.length) {
    ui.models.replaceChildren(el("p", "placeholder", "这个时间段里没有记录。"));
    return;
  }
  const max = Math.max(1, ...models.map((model) => model.tokens));
  ui.models.replaceChildren(...models.map((model) => {
    const row = el("div", "row");
    const head = el("div", "row-head");
    head.appendChild(el("span", "row-title mono", model.model));
    head.appendChild(el("span", "mono row-stat", `${formatTokens(model.tokens)} · ${formatCredits(model.credits)}`));
    row.appendChild(head);
    const bar = el("div", "bar bar-thin");
    const fill = el("div", "bar-fill bar-accent");
    fill.style.width = `${Math.max(2, (model.tokens / max) * 100)}%`;
    bar.appendChild(fill);
    row.appendChild(bar);
    const share = totalTokens > 0 ? ((model.tokens / totalTokens) * 100).toFixed(1) : "0";
    const hit = model.prompt > 0 ? formatPercent(model.cacheRead / model.prompt) : "—";
    row.appendChild(el("div", "row-foot", `${share}% 用量 · 命中 ${hit} · ${formatTokens(model.requests)} 次请求`));
    return row;
  }));
}

function renderSessions(sessions) {
  ui.sessionsSub.textContent = `${sessions.length} 个会话`;
  if (!sessions.length) {
    ui.sessions.replaceChildren(el("p", "placeholder", "这个时间段里没有记录。"));
    return;
  }
  ui.sessions.replaceChildren(...sessions.map((session) => {
    const row = el("div", "row");
    const head = el("div", "row-head");
    const title = el("span", "row-title", session.title);
    title.title = session.title;
    head.appendChild(title);
    head.appendChild(el("span", "mono row-stat", `${formatCredits(session.credits)}`));
    row.appendChild(head);
    const foot = `${session.model} · ${formatTokens(session.tokens)} tokens · ${formatTokens(session.requests)} 次请求 · ${shortTime(session.lastAt)}`;
    row.appendChild(el("div", "row-foot", foot));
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
  renderSessions(data.sessions);
}

async function load(refresh = false) {
  if (loading) return;
  loading = true;
  const tz = -new Date().getTimezoneOffset();
  const params = new URLSearchParams({ range, tz: String(tz) });
  try {
    const response = await fetch(
      `./api/overview?${params.toString()}`,
      refresh ? { headers: { "x-panel-refresh": "1" } } : undefined,
    );
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    render(await response.json());
  } catch (error) {
    setStatus("error");
    ui.subtitle.textContent = `读取失败：${error.message}`;
  } finally {
    loading = false;
  }
  if (Date.now() - lastLoaded > POLL_MS * 3 && lastLoaded !== 0) setStatus("stale");
}

ui.ranges.addEventListener("click", (event) => {
  const button = event.target.closest("button[data-range]");
  if (!button) return;
  range = button.dataset.range;
  for (const other of ui.ranges.querySelectorAll("button[data-range]")) {
    other.setAttribute("aria-selected", String(other === button));
  }
  load();
});

ui.refresh.addEventListener("click", () => {
  ui.refresh.disabled = true;
  load(true).finally(() => {
    ui.refresh.disabled = false;
  });
});

load();
setInterval(() => {
  if (document.hidden) return;
  load();
}, POLL_MS);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) load();
});
