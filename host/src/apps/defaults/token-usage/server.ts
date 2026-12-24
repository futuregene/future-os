// Token usage from the local agent store, grouped by the run's start day.
// Prefer request_usage in run_terminal; reconcile older journals with runs.

import { execFile } from "node:child_process";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";

type Request = { headers?: Record<string, string | string[] | undefined>; dataDir: string; query: URLSearchParams; json?: () => unknown };
type Row = Record<string, unknown>;
type Param = number | string;

const DAY_MS = 86_400_000;
const CACHE_MS = 45_000;
const RANGES: Record<string, number> = { today: 1, "7d": 7, "30d": 30 };
const MAX_DAYS = 30;

interface SqliteDb {
  begin?(): void;
  all(sql: string, params?: Param[]): Promise<Row[]>;
  close(): void;
}

// ── Database access ─────────────────────────────────────────────────────────

function sqlitePaths(dataDir: string): string[] {
  const paths: string[] = [];
  if (process.env.FUTURE_AGENT_DB) paths.push(process.env.FUTURE_AGENT_DB);
  const home = process.env.FUTURE_HOME || join(homedir(), ".future");
  paths.push(join(home, "agent", "agent.db"));
  // `<home>/apps/<id>/data` → the home three levels up, whichever home the
  // supervisor picked.
  paths.push(resolve(dataDir, "../../../agent/agent.db"));
  return [...new Set(paths)];
}

async function resolveDbPath(dataDir: string): Promise<string | null> {
  for (const candidate of sqlitePaths(dataDir)) {
    try {
      const info = await stat(candidate);
      if (info.isFile()) return candidate;
    } catch {
      // try the next candidate
    }
  }
  return null;
}

function cliAll(path: string, sql: string, params: Param[]): Promise<Row[]> {
  let index = 0;
  const inlined = sql.replace(/\?/g, () => {
    const value = params[index++] ?? null;
    if (value == null) return "NULL";
    if (typeof value === "number") return String(value);
    return `'${String(value).replace(/'/g, "''")}'`;
  });
  return new Promise((resolvePromise, reject) => {
    execFile(
      "sqlite3",
      ["-readonly", "-json", path, inlined],
      { timeout: 15_000, maxBuffer: 16 * 1024 * 1024, windowsHide: true },
      (error, stdout) => {
        if (error) {
          reject(error);
          return;
        }
        const text = String(stdout).trim();
        if (!text) {
          resolvePromise([]);
          return;
        }
        try {
          resolvePromise(JSON.parse(text) as Row[]);
        } catch (parseError) {
          reject(parseError);
        }
      },
    );
  });
}

async function openDb(path: string): Promise<SqliteDb> {
  try {
    const specifier = "node:sqlite";
    const mod = (await import(specifier)) as {
      DatabaseSync: new (
        path: string,
        options?: { readOnly?: boolean },
      ) => { exec(sql: string): void; prepare(sql: string): { all(...params: unknown[]): unknown[] }; close(): void };
    };
    const db = new mod.DatabaseSync(path, { readOnly: true });
    return {
      begin: () => db.exec("BEGIN"),
      all: async (sql, params = []) => db.prepare(sql).all(...params) as Row[],
      close: () => db.close(),
    };
  } catch {
    // Older Node without node:sqlite, or not Node at all.
  }
  try {
    const specifier = "bun:sqlite";
    const mod = (await import(specifier)) as {
      Database: new (
        path: string,
        options?: { readonly?: boolean },
      ) => { exec(sql: string): void; query(sql: string): { all(...params: unknown[]): unknown[] }; close(): void };
    };
    const db = new mod.Database(path, { readonly: true });
    return {
      begin: () => db.exec("BEGIN"),
      all: async (sql, params = []) => db.query(sql).all(...params) as Row[],
      close: () => db.close(),
    };
  } catch {
    // Not Bun.
  }
  return {
    all: (sql, params = []) => cliAll(path, sql, params),
    close: () => {},
  };
}

// ── Time window ─────────────────────────────────────────────────────────────

/** Minutes east of UTC, as the page reports it (`-getTimezoneOffset()`). */
function timezoneOf(query: URLSearchParams): number {
  const raw = Number(query.get("tz") ?? "0");
  if (!Number.isFinite(raw)) return 0;
  return Math.max(-840, Math.min(840, Math.round(raw)));
}

/** UTC instant of local midnight for the day `ms` falls on. */
function localMidnightUtc(ms: number, tzMinutes: number): number {
  const shifted = new Date(ms + tzMinutes * 60_000);
  const local = Date.UTC(shifted.getUTCFullYear(), shifted.getUTCMonth(), shifted.getUTCDate());
  return local - tzMinutes * 60_000;
}

function localDay(ms: number, tzMinutes: number): string {
  return new Date(ms + tzMinutes * 60_000).toISOString().slice(0, 10);
}

// ── Queries ─────────────────────────────────────────────────────────────────

// A run can have many requests and several models. Use a breakdown only
// when it agrees with the independently stored run counters.
const UNKNOWN_MODEL = "模型未记录";

function numberOrNull(value: unknown): number | null {
  if (typeof value !== "number" && (typeof value !== "string" || !value.trim())) return null;
  const n = Number(value);
  return Number.isFinite(n) && n >= 0 ? n : null;
}

function object(value: unknown): Row {
  try {
    const parsed = typeof value === "string" ? JSON.parse(value) : value;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) return parsed;
  } catch { /* unreadable legacy record */ }
  return {};
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

type Counts = { prompt: number; cacheRead: number; cacheWrite: number; completion: number };
type Charge = Counts & {
  model: string;
  requests: number;
  requestsEstimated: boolean;
  credits: number | null;
  estimatedCostCny: number | null;
  estimatePartial?: boolean;
  openCodeCostUsd: number | null;
  openCodeReports?: number;
  reasoningTokens: number | null;
};

type UsageRow = Charge & { id: string; rid: string; title: string; day: string; lastAt: string; runReasoning?: number };

function charge(item: Row, model = UNKNOWN_MODEL): Charge {
  return {
    model: text(item.model) || model,
    prompt: numberOrNull(item.inputTokens ?? item.prompt_tokens ?? item.input_tokens) ?? 0,
    completion: numberOrNull(item.outputTokens ?? item.completion_tokens ?? item.output_tokens) ?? 0,
    cacheRead: numberOrNull(item.cacheReadTokens ?? item.cache_read_tokens) ?? 0,
    cacheWrite: numberOrNull(item.cacheWriteTokens ?? item.cache_write_tokens) ?? 0,
    reasoningTokens: numberOrNull(item.reasoningTokens ?? item.reasoning_tokens),
    credits: numberOrNull(item.creditCost ?? item.credit_cost),
    estimatePartial: item.estimatePartial === true || item.titleUsageUnknown === true,
    estimatedCostCny: numberOrNull(item.estimatedCostCny ?? item.estimated_cost_cny),
    // OpenCode session.cost is in USD. It may itself be a catalogue estimate,
    // not an invoice. Never add it to the CNY estimate or platform credits.
    openCodeCostUsd: numberOrNull(item.providerCostUsd ?? item.provider_cost_usd),
    requests: 1,
    requestsEstimated: false,
  };
}

function validBreakdown(item: Charge): boolean {
  return [item.prompt, item.completion, item.cacheRead, item.cacheWrite].every(Number.isSafeInteger)
    && item.cacheRead + item.cacheWrite <= item.prompt
    && (item.reasoningTokens == null || (Number.isSafeInteger(item.reasoningTokens) && item.reasoningTokens <= item.completion));
}

function ledger(items: unknown, run: Charge): Charge[] {
  if (!Array.isArray(items)) return [];
  const byRequest = new Map<string, Row>();
  for (const item of items) {
    const id = text(item?.requestId);
    const counts = [item?.inputTokens, item?.outputTokens, item?.cacheReadTokens, item?.cacheWriteTokens];
    if (item?.reasoningTokens != null) counts.push(item.reasoningTokens);
    if (!id || counts.some(value => !Number.isSafeInteger(value) || value < 0)) return [];
    // A replay is harmless, but even a price-only conflict makes the split
    // ambiguous. Compare before normalization and independently of key order.
    if (byRequest.has(id) && !isDeepStrictEqual(byRequest.get(id), item)) return [];
    byRequest.set(id, item);
  }
  const rows = [...byRequest.values()].map(item => charge(item));
  return matches(run, rows) ? rows : [];
}

function totals() {
  return {
    prompt: 0, cacheRead: 0, cacheWrite: 0, uncached: 0, completion: 0, tokens: 0,
    requests: 0, requestsEstimated: false,
    credits: null as number | null, estimatedCostCny: null as number | null, reasoningTokens: null as number | null,
    openCodeCostUsd: null as number | null, openCodeRequests: 0, openCodeReports: 0,
    missingCredits: false, missingEstimate: false, missingReasoning: false,
  };
}

function add(sum: ReturnType<typeof totals>, row: Charge, reasoning = row.reasoningTokens) {
  sum.prompt += row.prompt;
  sum.cacheRead += row.cacheRead;
  sum.cacheWrite += row.cacheWrite;
  sum.uncached += Math.max(0, row.prompt - row.cacheRead - row.cacheWrite);
  sum.completion += row.completion;
  sum.tokens += row.prompt + row.completion;
  sum.requests += row.requests;
  sum.requestsEstimated ||= row.requestsEstimated;
  // Add only known amounts, with explicit coverage. A true zero is a report.
  if (row.model.startsWith("opencode-cli/")) {
    sum.openCodeRequests += row.requests;
    if (row.openCodeCostUsd != null) {
      sum.openCodeReports += row.openCodeReports ?? 1;
      sum.openCodeCostUsd = (sum.openCodeCostUsd ?? 0) + row.openCodeCostUsd;
    }
  }
  if (row.credits == null) sum.missingCredits = true;
  else sum.credits = (sum.credits ?? 0) + row.credits;
  if (row.estimatePartial) sum.missingEstimate = true;
  if (row.estimatedCostCny == null) sum.missingEstimate = true;
  else sum.estimatedCostCny = (sum.estimatedCostCny ?? 0) + row.estimatedCostCny;
  if (reasoning == null) sum.missingReasoning = true;
  else sum.reasoningTokens = (sum.reasoningTokens ?? 0) + reasoning;
}

function matches(run: Charge, items: Charge[]): boolean {
  const sum = totals();
  for (const item of items) {
    if (!validBreakdown(item)) return false;
    add(sum, item);
  }
  return items.length > 0 && sum.prompt === run.prompt && sum.completion === run.completion
    && sum.cacheRead === run.cacheRead && sum.cacheWrite === run.cacheWrite
    && (run.reasoningTokens == null || (sum.missingReasoning
      ? (sum.reasoningTokens ?? 0) <= run.reasoningTokens : sum.reasoningTokens === run.reasoningTokens));
}

// Session cost_split is an API estimate, never credits. Only use the recorded
// amount if this whole session is one run: prorating an average rate across
// requests would invent prices for model switches and long-context tiers.
function legacyEstimate(run: Counts, metadata: unknown): number | null {
  const meta = object(metadata);
  if (meta.cost_split_complete === false || meta.tokens_in !== run.prompt || meta.tokens_out !== run.completion
      || (meta.tokens_cache_r ?? 0) !== run.cacheRead || (meta.tokens_cache_w ?? 0) !== run.cacheWrite) return null;
  const split = object(meta.cost_split);
  const sum = [split.input, split.output, split.cache_read, split.cache_write]
    .reduce<number>((total, value) => total + (numberOrNull(value) ?? 0), 0);
  return sum > 0 ? sum : null; // old builds also wrote an all-zero split for unpriced models
}

function legacyCharges(run: Charge, events: Row[], assistants: number, metadata: unknown): Charge[] {
  let model = run.model;
  const frames = new Map<string | number, { item: Charge; final: boolean; detailed: boolean }>();
  for (const event of events) {
    const envelope = object(event.payload);
    const data = object(envelope.data);
    const kind = event.kind ?? envelope.event_type;
    if (kind === "model_changed") {
      model = text(data.model) || UNKNOWN_MODEL;
      continue;
    }
    const usage = object(data.usage);
    if (kind !== "usage" || !Object.keys(usage).length) continue;
    const id = text(usage.requestId ?? usage.request_id ?? data.requestId ?? data.request_id) || frames.size;
    const previous = frames.get(id);
    const detailed = usage.cache_read_tokens != null || usage.cache_write_tokens != null;
    const item = charge(usage, text(data.model) || model);
    if (previous) {
      if (item.model === UNKNOWN_MODEL) item.model = previous.item.model;
      // Multiple chunks with the same explicit request id: prefer a cache
      // breakdown and preserve a price reported on a different chunk.
      if (previous.detailed && !detailed) {
        previous.item.openCodeCostUsd ??= item.openCodeCostUsd;
        previous.item.credits ??= item.credits;
        previous.item.estimatedCostCny ??= item.estimatedCostCny;
        continue;
      }
      item.openCodeCostUsd ??= previous.item.openCodeCostUsd;
      item.credits ??= previous.item.credits;
      item.estimatedCostCny ??= previous.item.estimatedCostCny;
      item.reasoningTokens ??= previous.item.reasoningTokens;
    }
    frames.set(id, { item, detailed, final: data.stopReason != null });
  }
  // Old journals can contain provisional and final frames without ids. Never
  // infer boundaries from timing: require exact reconciliation with all four
  // durable counters, otherwise retain the unsplit run, not guessed charges.
  const rows = [...frames.values()];
  for (const candidate of [rows, rows.filter(row => row.final), rows.filter(row => row.detailed)]) {
    const items = candidate.map(row => row.item);
    if (!matches(run, items)) continue;
    // A whole-run estimate is still usable for a single model group, but
    // never spread it over requests or over different models.
    const estimate = legacyEstimate(run, metadata);
    if (estimate != null && items.every(item => item.model === items[0].model && item.estimatedCostCny == null)) {
      const sum = totals();
      for (const item of items) add(sum, item);
      if ((!sum.missingCredits || sum.credits == null)
          && (!sum.missingReasoning || sum.reasoningTokens == null || run.reasoningTokens != null)) {
        return [{ ...run, model: items[0].model, requests: items.length, credits: sum.credits,
          openCodeCostUsd: sum.openCodeCostUsd, openCodeReports: sum.openCodeReports,
          reasoningTokens: run.reasoningTokens ?? sum.reasoningTokens, estimatedCostCny: estimate }];
      }
    }
    if (items.length === 1) items[0].reasoningTokens ??= run.reasoningTokens;
    return items;
  }
  // Some old frames contain only a charge, without a token breakdown. A
  // single such frame can be retained at run scope without inventing a split.
  if (rows.length === 1 && validBreakdown(rows[0].item) && !rows[0].item.prompt && !rows[0].item.completion) {
    run.credits = rows[0].item.credits;
    if (rows[0].item.model === run.model) run.openCodeCostUsd = rows[0].item.openCodeCostUsd;
    run.estimatedCostCny = rows[0].item.estimatedCostCny;
  }
  run.requests = assistants;
  run.requestsEstimated = true;
  run.estimatedCostCny ??= legacyEstimate(run, metadata);
  return [run];
}

const runKey = (row: Row) => `${row.id}/${row.rid}`;

async function journals(db: SqliteDb, from: number, tables: Set<string>, needed: Set<string>) {
  const result = new Map<string, Row[]>();
  if (!needed.size) return result;
  // A retired stream can coexist with its copy in run_pricing. Pick a single
  // journal per run, using the same binary-safe key on every side of the join.
  const sources: { sql: string; where?: string; order?: string }[] = [];
  if (tables.has("run_pricing")) sources.push({ sql: "p.sequence AS ord, p.payload FROM run_pricing p" });
  if (tables.has("stream_changes") && tables.has("stream_runs")) sources.push({
    sql: `p.id AS stream, c.first_cursor AS ord, c.metadata_json AS payload, c.event_type AS kind
          FROM stream_runs p JOIN stream_changes c ON c.stream_id = p.id`,
    where: "AND c.event_type IN ('usage','model_changed')",
    order: "stream, ord",
  });
  if (tables.has("run_snapshots")) sources.push({
    sql: `json_extract(j.value, '$.sequence') AS ord, json_extract(j.value, '$.payload') AS payload
          FROM run_snapshots p JOIN json_each(p.pricing_payloads) j`,
  });
  if (tables.has("run_events")) sources.push({
    sql: "p.sequence AS ord, p.payload FROM run_events p",
    where: "AND json_extract(p.payload, '$.event_type') IN ('usage','model_changed')",
  });
  for (const { sql, where = "", order = "ord" } of sources) {
    if (!needed.size) break;
    const rows = await db.all(`SELECT lower(hex(p.session_id)) AS id, lower(hex(p.run_id)) AS rid, ${sql}
      JOIN runs r ON r.session_id=p.session_id AND r.run_id=p.run_id
      WHERE r.started_at_ms >= ? ${where} ORDER BY ${order}`, [from]);
    for (const row of rows) {
      const key = runKey(row);
      if (!needed.has(key)) continue;
      const events = result.get(key) ?? [];
      events.push(row);
      result.set(key, events);
    }
    for (const key of result.keys()) needed.delete(key);
  }
  return result;
}

async function loadUsageRows(db: SqliteDb, tz: number, from: number): Promise<UsageRow[]> {
  const tables = new Set((await db.all("SELECT name FROM sqlite_master WHERE type='table'")).map(row => String(row.name)));
  const columns = async (table: string) => new Set((await db.all(`PRAGMA table_xinfo(${table})`)).map(row => row.name));
  const entry = await columns("entries");
  const run = await columns("runs");
  const session = await columns("sessions");
  const scope = "e.session_id=r.session_id AND e.run_id=r.run_id";
  const terminal = entry.has("content_json") ? `(SELECT e.content_json FROM entries e
    WHERE ${scope} AND e.entry_type='run_terminal' ORDER BY e.${entry.has("position") ? "position" : "timestamp_ms"} DESC LIMIT 1)` : "NULL";
  // Read session snapshots once, not once per run. title is a generated
  // column in agent.db and is only returned by table_xinfo, not table_info.
  const meta = new Map<string, Row>();
  for (const row of await db.all(`SELECT lower(hex(s.id)) AS id,
      ${session.has("title") ? "s.title" : "NULL"} AS title,
      ${session.has("current_metadata_json") ? `CASE WHEN NOT EXISTS (
        SELECT 1 FROM runs prior WHERE prior.session_id=s.id
        AND (prior.input_tokens > 0 OR prior.output_tokens > 0) LIMIT 1 OFFSET 1
      ) THEN s.current_metadata_json END` : "NULL"} AS meta
    FROM sessions s JOIN (SELECT DISTINCT session_id FROM runs WHERE started_at_ms >= ?) r ON r.session_id=s.id`, [from])) {
    meta.set(String(row.id), row);
  }
  const runs = await db.all(`SELECT lower(hex(r.session_id)) AS id, lower(hex(r.run_id)) AS rid,
      r.started_at_ms AS started, r.duration_ms AS duration, r.input_tokens, r.output_tokens, r.cache_read_tokens,
      ${run.has("cache_write_tokens") ? "r.cache_write_tokens" : "NULL"} AS cache_write_tokens,
      ${run.has("reasoning_tokens") ? "r.reasoning_tokens" : "NULL"} AS reasoning_tokens,
      ${terminal} AS terminal,
      ${run.has("request_usage_json") ? "r.request_usage_json" : "NULL"} AS overflow,
      ${entry.size ? `(SELECT COUNT(*) FROM entries e WHERE ${scope} AND e.entry_type='assistant')` : "0"} AS assistants
    FROM runs r WHERE r.started_at_ms >= ?`, [from]);
  const needed = new Set<string>();
  const prepared = runs.map(row => {
    const terminal = object(row.terminal);
    const fallback = charge({
      input_tokens: row.input_tokens ?? terminal.input_tokens,
      output_tokens: row.output_tokens ?? terminal.run_tokens,
      cache_read_tokens: row.cache_read_tokens ?? terminal.cache_read_tokens,
      cache_write_tokens: row.cache_write_tokens ?? terminal.cache_write_tokens,
      model: terminal.model,
    });
    fallback.reasoningTokens = [row.reasoning_tokens, terminal.reasoning_tokens].map(numberOrNull)
      .find(n => n != null && Number.isSafeInteger(n) && n <= fallback.completion) ?? null;
    let items = ledger(terminal.request_usage, fallback);
    if (!items.length && typeof row.overflow === "string") {
      try { items = ledger(JSON.parse(row.overflow), fallback); } catch { /* fall back to journal */ }
    }
    if (!items.length && fallback.prompt + fallback.completion > 0) needed.add(runKey(row));
    return { row, items, fallback };
  });
  const events = await journals(db, from, tables, needed);
  const result: UsageRow[] = [];
  for (const { row, items, fallback } of prepared) {
    if (!items.length && !fallback.prompt && !fallback.completion) continue;
    const session = meta.get(String(row.id));
    const charges = items.length ? items : legacyCharges(fallback, events.get(runKey(row)) ?? [], Number(row.assistants), session?.meta);
    const started = Number(row.started);
    const info = {
      day: localDay(started, tz), id: String(row.id), rid: String(row.rid), title: text(session?.title),
      lastAt: new Date(started + (numberOrNull(row.duration) ?? 0)).toISOString(),
    };
    // Never distribute run-only reasoning across different models. At run
    // scope include it once, even when the request records omit this field.
    const reasoning = fallback.reasoningTokens;
    if (charges.length === 1) charges[0].reasoningTokens ??= reasoning;
    const useRun = reasoning != null && charges.some(item => item.reasoningTokens == null)
      && (charges.every(item => item.reasoningTokens == null)
        || charges.reduce((sum, item) => sum + (item.reasoningTokens ?? 0), 0) < reasoning);
    for (const item of charges) {
      // Discard an impossible cache split only after reconciliation, so the
      // replacement zeros can't legitimize an unrelated journal or price.
      if (item.cacheRead + item.cacheWrite > item.prompt) item.cacheRead = item.cacheWrite = 0;
      result.push({ ...info, ...item, runReasoning: useRun ? (item === charges[0] ? reasoning : 0) : undefined });
    }
  }
  return result;
}

function summarizeRange(rows: UsageRow[], range: string, tz: number, days: number, startToday: number, generatedAt: number) {
  const daily = Array.from({ length: days }, (_, i) => ({
    day: localDay(startToday - (days - 1 - i) * DAY_MS, tz), ...totals(), sessions: new Set<string>(),
  }));
  const byDay = new Map(daily.map(day => [day.day, day]));
  const models = new Map<string, ReturnType<typeof totals>>();
  const sessions = new Map<string, ReturnType<typeof totals> & {
    title: string; models: Set<string>; runs: Set<string>; lastAt: string;
  }>();
  const total = totals();
  let runs = 0;
  let lastAt = "";
  for (const row of rows) {
    const day = byDay.get(row.day);
    if (!day) continue;
    add(total, row, row.runReasoning);
    add(day, row, row.runReasoning);
    day.sessions.add(row.id);
    const model = models.get(row.model) ?? totals();
    add(model, row);
    models.set(row.model, model);
    const session = sessions.get(row.id) ?? {
      ...totals(), title: row.title || row.id.slice(0, 8), models: new Set<string>(), runs: new Set<string>(), lastAt: "",
    };
    add(session, row, row.runReasoning);
    session.models.add(row.model);
    if (!session.runs.has(row.rid)) runs++;
    session.runs.add(row.rid);
    if (row.lastAt > session.lastAt) session.lastAt = row.lastAt;
    sessions.set(row.id, session);
    if (row.lastAt > lastAt) lastAt = row.lastAt;
  }
  return {
    available: true as const, range, tz, generatedAt, updatedAt: lastAt || null,
    totals: { ...total, runs, sessions: sessions.size, cacheHitRate: total.prompt ? total.cacheRead / total.prompt : null },
    daily: daily.map(day => ({ ...day, sessions: day.sessions.size })),
    models: [...models].map(([model, sum]) => ({ model, ...sum })).sort((a, b) => b.tokens - a.tokens),
    sessions: [...sessions].map(([id, { models, runs, ...sum }]) => ({
      id, ...sum, model: [...models].join(" / "), runs: runs.size,
    })).sort((a, b) => b.tokens - a.tokens).slice(0, 8),
  };
}

type Overview = ReturnType<typeof summarizeRange> & { db: { path: string } };

// A change to an old terminal, a journal or a session need not affect any
// run counters. Never append to a runs-only fingerprint. Cache the three
// small projections (not individual request records), and only reuse them
// across reloads when both the database and its WAL are unchanged.
const selfDataDir = join(dirname(fileURLToPath(import.meta.url)), "data");
const cachePath = join(selfDataDir, "usage-bundle-cache.json");
const CACHE_VERSION = 5;
type Bundle = { key: string; at: number; version: number; stamp: string; views: Record<string, Overview> };
let cached: Bundle | undefined;
let generation = 0;
const flights = new Map<string, Promise<Bundle>>();

async function dbStamp(path: string) {
  const stamp = async (file: string) => {
    const info = await stat(file, { bigint: true });
    return `${info.dev}:${info.ino}:${info.size}:${info.mtimeNs}:${info.ctimeNs}`;
  };
  try {
    const wal = await stamp(`${path}-wal`).catch(error => {
      if (error.code !== "ENOENT") throw error;
      return "-";
    });
    return `${await stamp(path)}:${wal}`;
  } catch { return ""; }
}

async function readBundle(path: string, tz: number, start: number, now: number, key: string, refresh: boolean, epoch: number) {
  const stamp = await dbStamp(path);
  if (!refresh && stamp) {
    try {
      const previous: Bundle = cached?.key === key ? cached : JSON.parse(await readFile(cachePath, "utf8"));
      if (previous.version === CACHE_VERSION && previous.key === key && previous.stamp === stamp
          && now - previous.at < 10 * 60_000
          && Object.keys(RANGES).every(range => previous.views[range]?.available)) return previous;
    } catch { /* no valid persistent cache */ }
  }
  const db = await openDb(path);
  let rows: UsageRow[];
  try {
    // A single read snapshot keeps a concurrently retiring stream coherent.
    await db.begin?.();
    rows = await loadUsageRows(db, tz, start - (MAX_DAYS - 1) * DAY_MS);
  } finally {
    db.close();
  }
  const views: Record<string, Overview> = {};
  for (const [range, days] of Object.entries(RANGES)) {
    views[range] = { ...summarizeRange(rows, range, tz, days, start, now), db: { path } };
  }
  const bundle = { key, at: now, version: CACHE_VERSION, stamp, views };
  if (epoch === generation && stamp && stamp === await dbStamp(path)) {
    try {
      await mkdir(selfDataDir, { recursive: true });
      await writeFile(cachePath, JSON.stringify(bundle), "utf8");
    } catch { /* a read-only data directory only loses cross-reload reuse */ }
  }
  return bundle;
}

async function ensureBundle(path: string, tz: number, refresh: boolean) {
  const now = Date.now();
  const start = localMidnightUtc(now, tz);
  const key = `${path}:${tz}:${start}`;
  if (refresh) {
    generation++;
    cached = undefined;
  }
  if (cached?.key === key && now - cached.at < CACHE_MS) return cached;
  const epoch = generation;
  const flightKey = `${key}:${epoch}`;
  const pending = flights.get(flightKey);
  if (pending) return pending;
  const promise = readBundle(path, tz, start, now, key, refresh, epoch).then(bundle => {
    if (epoch === generation) cached = bundle;
    return bundle;
  }).finally(() => flights.delete(flightKey));
  flights.set(flightKey, promise);
  return promise;
}

async function overview(request: Request) {
  const query = request.query;
  const range = Object.hasOwn(RANGES, query.get("range") ?? "") ? String(query.get("range")) : "7d";
  const dbPath = await resolveDbPath(request.dataDir);
  if (!dbPath) return { available: false as const, reason: "没有找到本机的 agent.db", db: { path: sqlitePaths(request.dataDir)[0] } };
  try {
    const refresh = query.get("refresh") === "1" || request.headers?.["x-app-refresh"] === "1";
    return (await ensureBundle(dbPath, timezoneOf(query), refresh)).views[range];
  } catch (error) {
    return { available: false as const, reason: `读取用量库失败：${(error as Error).message}`, db: { path: dbPath } };
  }
}

export const routes = {
  "GET /overview": {
    handler: overview,
    cacheMs: CACHE_MS,
    cacheKey: ({ query }: Request) => `${generation}:${localDay(Date.now(), timezoneOf(query))}:${query}`,
  },
  "GET /summary": async (request: Request) => {
    const tz = -new Date().getTimezoneOffset();
    const [result, week] = await Promise.all(["today", "7d"].map(range =>
      overview({ ...request, query: new URLSearchParams(`range=${range}&tz=${tz}`) })));
    if (!result.available) return result;
    return {
      at: new Date().toISOString(),
      ...result.totals,
      dailyTokens: week.available ? week.daily.map(day => day.tokens) : [],
      dailyCredits: week.available ? week.daily.map(day => day.credits) : [],
    };
  },
  "POST /refresh": async (request: Request) => {
    let range = "today";
    try {
      const body = typeof request.json === "function" ? (request.json() as { range?: unknown } | null) : null;
      if (body && typeof body === "object" && typeof body.range === "string" && Object.hasOwn(RANGES, body.range)) {
        range = body.range;
      }
    } catch {
      // Empty or malformed optional body: refresh the default range.
    }
    const tz = -new Date().getTimezoneOffset();
    const result = await overview({
      ...request,
      query: new URLSearchParams(`range=${range}&refresh=1&tz=${tz}`),
    });
    return { refreshed: true, range, ...(result as object) };
  },
};

export function health() {
  return { ok: true, db: process.env.FUTURE_AGENT_DB || join(process.env.FUTURE_HOME || join(homedir(), ".future"), "agent", "agent.db") };
}

// The runtime imports this module as soon as the app is opened (before the
// page asks for data), so the one large scan starts then and the first
// `/overview` awaits the same promise instead of paying for it on screen. It
// is delayed a little so the HTML and static assets of the open finish writing
// first: the scan is synchronous SQLite work and would otherwise hold the
// event loop long enough to stall the page itself.
setTimeout(() => {
  void (async () => {
    const dbPath = await resolveDbPath(selfDataDir);
    if (!dbPath) return;
    await ensureBundle(dbPath, -new Date().getTimezoneOffset(), false);
  })().catch(() => {});
}, 25);
