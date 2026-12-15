// Token usage as a panel backend: how many tokens this machine's agent sessions
// have spent, read straight from the agent's own SQLite store.
//
// Two tables hold usage records, and a session's history can sit in either:
// `stream_changes` event_kind 16 (`usage`) for the current canonical format, and
// `run_pricing` for runs written before the compressed event store. Unioning
// them per event (a run is in one or the other, never both) is what makes the
// numbers whole; the legacy table alone stops at the migration date.
//
// Nothing here is a dependency: `node:sqlite` (Node >= 22.5, stable in 24),
// `bun:sqlite`, or the `sqlite3` CLI as a last resort.

import { execFile } from "node:child_process";
import { stat } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

type Request = { dataDir: string; query: URLSearchParams };
type Row = Record<string, unknown>;
type Param = number | string;

const DAY_MS = 86_400_000;
const CACHE_MS = 45_000;
const RANGES: Record<string, number> = { today: 1, "7d": 7, "30d": 30 };
const MAX_DAYS = 30;

interface SqliteDb {
  all(sql: string, params?: Param[]): Promise<Row[]>;
  close(): void;
}

// ── Database access ─────────────────────────────────────────────────────────

function sqlitePaths(dataDir: string): string[] {
  const paths: string[] = [];
  if (process.env.FUTURE_AGENT_DB) paths.push(process.env.FUTURE_AGENT_DB);
  const home = process.env.FUTURE_HOME || join(homedir(), ".future");
  paths.push(join(home, "agent", "agent.db"));
  // `<home>/panels/<id>/data` → the home three levels up, whichever home the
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
      ) => { prepare(sql: string): { all(...params: unknown[]): unknown[] }; close(): void };
    };
    const db = new mod.DatabaseSync(path, { readOnly: true });
    return {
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
      ) => { query(sql: string): { all(...params: unknown[]): unknown[] }; close(): void };
    };
    const db = new mod.Database(path, { readonly: true });
    return {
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

function isoUtc(ms: number): string {
  return new Date(ms).toISOString().slice(0, 19);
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

const USAGE = `WITH u AS (
  SELECT r.session_id AS sid, r.run_id AS rid,
         json_extract(c.metadata_json, '$.timestamp') AS ts,
         CAST(json_extract(c.metadata_json, '$.data.usage.prompt_tokens') AS INTEGER) AS prompt,
         CAST(json_extract(c.metadata_json, '$.data.usage.cache_read_tokens') AS INTEGER) AS cache_read,
         CAST(json_extract(c.metadata_json, '$.data.usage.completion_tokens') AS INTEGER) AS completion,
         CAST(json_extract(c.metadata_json, '$.data.usage.credit_cost') AS REAL) AS credits
  FROM stream_changes c JOIN stream_runs r ON r.id = c.stream_id
  WHERE c.event_type IN ('usage', 'model_changed') AND c.event_type = 'usage'
    AND substr(json_extract(c.metadata_json, '$.timestamp'), 1, 19) >= ?
  UNION ALL
  SELECT p.session_id, p.run_id,
         json_extract(p.payload, '$.timestamp'),
         CAST(json_extract(json_extract(p.payload, '$.data'), '$.usage.prompt_tokens') AS INTEGER),
         CAST(json_extract(json_extract(p.payload, '$.data'), '$.usage.cache_read_tokens') AS INTEGER),
         CAST(json_extract(json_extract(p.payload, '$.data'), '$.usage.completion_tokens') AS INTEGER),
         CAST(json_extract(json_extract(p.payload, '$.data'), '$.usage.credit_cost') AS REAL)
  FROM run_pricing p
  WHERE json_extract(p.payload, '$.event_type') = 'usage'
    AND substr(json_extract(p.payload, '$.timestamp'), 1, 19) >= ?
)`;

function num(value: unknown): number {
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

interface DailyRow {
  day: string;
  prompt: number;
  cacheRead: number;
  completion: number;
  tokens: number;
  credits: number;
  requests: number;
  sessions: number;
}

interface ModelRow {
  model: string;
  prompt: number;
  cacheRead: number;
  completion: number;
  tokens: number;
  credits: number;
  requests: number;
}

interface SessionRow {
  id: string;
  title: string;
  model: string;
  prompt: number;
  cacheRead: number;
  completion: number;
  tokens: number;
  credits: number;
  requests: number;
  runs: number;
  lastAt: string;
}

interface Overview {
  available: true;
  range: string;
  tz: number;
  generatedAt: number;
  updatedAt: string | null;
  totals: {
    prompt: number;
    cacheRead: number;
    uncached: number;
    completion: number;
    tokens: number;
    credits: number;
    requests: number;
    sessions: number;
    runs: number;
    cacheHitRate: number;
  };
  daily: DailyRow[];
  models: ModelRow[];
  sessions: SessionRow[];
}

interface UsageRow {
  day: string;
  id: string;
  rid: string;
  model: string;
  title: string;
  requests: number;
  prompt: number;
  cacheRead: number;
  completion: number;
  credits: number;
  lastAt: string;
}

interface UsageBundle {
  at: number;
  dbPath: string;
  /** The UTC start of the 30-day window the rows were filtered to. */
  from: string;
  /** SQLite `PRAGMA data_version` of the connection that scanned, plus its identity. */
  dataVersion: number;
  dbGeneration: number;
  rows: UsageRow[];
}
const overviewCache = new Map<string, { at: number; value: Overview }>();
const bundleCache = new Map<string, UsageBundle>();
let bundleFlight: { key: string; promise: Promise<UsageBundle> } | null = null;
// `import.meta.url` is the panel's server.ts, so the warm-up below can find the
// database before the first request hands over `req.dataDir`.
const selfDataDir = join(dirname(fileURLToPath(import.meta.url)), "data");

/**
 * The 30-day bundle for one (database, timezone), single-flight: the warm-up
 * started at import and the first `/overview` request share one scan instead
 * of racing two.
 */
async function ensureBundle(
  dbPath: string,
  tz: number,
  from: string,
  now: number,
  refresh: boolean,
): Promise<UsageBundle> {
  const key = `${dbPath}:${tz}`;
  const cached = bundleCache.get(key);
  if (!refresh && cached && cached.from === from && now - cached.at < CACHE_MS) return cached;
  if (!refresh && bundleFlight && bundleFlight.key === key) return bundleFlight.promise;
  const promise = (async () => {
    const db = await getDb(dbPath);
    const dataVersion = await readDataVersion(db);
    // The bundle is a pure function of the database content, the window start
    // and the timezone. If no other connection has committed to agent.db since
    // the last scan, the old rows are still exact — skip the 30-day scan when
    // the 45 s response TTL expires instead of blocking the event loop again.
    const reusable = !refresh && cached
      && cached.dbPath === dbPath
      && cached.from === from
      && cached.dbGeneration === dbGeneration
      && dataVersion >= 0
      && cached.dataVersion === dataVersion;
    if (reusable) {
      const next: UsageBundle = { ...cached, at: now };
      bundleCache.set(key, next);
      return next;
    }
    const rows = await loadUsageRows(db, tz, from);
    const next: UsageBundle = { at: now, dbPath, from, dataVersion, dbGeneration, rows };
    bundleCache.set(key, next);
    return next;
  })().finally(() => {
    if (bundleFlight?.key === key) bundleFlight = null;
  });
  bundleFlight = { key, promise };
  return promise;
}

let dbHandle: SqliteDb | null = null;
let dbHandlePath: string | null = null;
/** Incremented whenever the cached read-only connection is replaced. */
let dbGeneration = 0;

async function readDataVersion(db: SqliteDb): Promise<number> {
  try {
    const rows = await db.all("PRAGMA data_version");
    const version = num(rows[0]?.data_version);
    return Number.isFinite(version) ? version : -1;
  } catch {
    return -1;
  }
}

async function getDb(path: string): Promise<SqliteDb> {
  if (dbHandle && dbHandlePath === path) return dbHandle;
  try {
    dbHandle?.close();
  } catch {
    // already closed
  }
  dbHandle = await openDb(path);
  dbHandlePath = path;
  dbGeneration += 1;
  return dbHandle;
}

/**
 * One grouped read of the last 30 days, whatever range was asked for. One
 * range can then be derived in memory, so switching 今天 / 7 天 / 30 天 costs no
 * further database pass.
 */
async function loadUsageRows(db: SqliteDb, tz: number, from: string): Promise<UsageRow[]> {
  const modifier = `${tz >= 0 ? "+" : ""}${tz} minutes`;
  // Group the usage rows alone (no sessions join inside the aggregate; the
  // join was the costliest part of the scan), then attach each session's model
  // and title from one cheap read. `date(ts, modifier)` is also measurably
  // faster than `strftime('%Y-%m-%d', ts, modifier)` on the same rows.
  const rows = await db.all(
    `${USAGE}
     SELECT date(u.ts, ?) AS day,
            CASE typeof(u.sid) WHEN 'blob' THEN hex(u.sid) ELSE u.sid END AS id,
            u.rid AS rid,
            COUNT(*) AS requests,
            SUM(u.prompt) AS prompt, SUM(u.cache_read) AS cache_read,
            SUM(u.completion) AS completion, SUM(u.credits) AS credits,
            MAX(u.ts) AS last_at
     FROM u
     GROUP BY u.sid, u.rid, day`,
    [from, from, modifier],
  );
  const meta = new Map<string, { model: string; title: string }>();
  for (const session of await db.all(
    `SELECT CASE typeof(id) WHEN 'blob' THEN hex(id) ELSE id END AS id,
            COALESCE(NULLIF(model, ''), '未知') AS model,
            COALESCE(title, '') AS title
     FROM sessions`,
  )) {
    meta.set(String(session.id ?? ""), {
      model: String(session.model ?? "未知"),
      title: String(session.title ?? ""),
    });
  }
  return rows.map((row) => {
    const id = String(row.id ?? "");
    const session = meta.get(id);
    return {
      day: String(row.day ?? ""),
      id,
      rid: String(row.rid ?? ""),
      model: session?.model ?? "未知",
      title: session?.title ?? "",
      requests: num(row.requests),
      prompt: num(row.prompt),
      cacheRead: num(row.cache_read),
      completion: num(row.completion),
      credits: num(row.credits),
      lastAt: String(row.last_at ?? ""),
    };
  });
}

function summarizeRange(
  rows: UsageRow[],
  range: string,
  tz: number,
  days: number,
  startToday: number,
  generatedAt: number,
): Overview {
  const startDay = localDay(startToday - (days - 1) * DAY_MS, tz);
  const scoped = rows.filter((row) => row.day >= startDay);

  const dayTotals = new Map<string, { prompt: number; cacheRead: number; completion: number; credits: number; requests: number; sessions: Set<string> }>();
  const modelTotals = new Map<string, { requests: number; prompt: number; cacheRead: number; completion: number; credits: number }>();
  const sessionTotals = new Map<string, { title: string; model: string; requests: number; runs: Set<string>; prompt: number; cacheRead: number; completion: number; credits: number; lastAt: string }>();
  const sessions = new Set<string>();
  const runs = new Set<string>();
  let prompt = 0;
  let cacheRead = 0;
  let completion = 0;
  let credits = 0;
  let requests = 0;
  let lastAt = "";

  for (const row of scoped) {
    prompt += row.prompt;
    cacheRead += row.cacheRead;
    completion += row.completion;
    credits += row.credits;
    requests += row.requests;
    sessions.add(row.id);
    runs.add(`${row.id}/${row.rid}`);
    if (row.lastAt > lastAt) lastAt = row.lastAt;

    let daily = dayTotals.get(row.day);
    if (!daily) {
      daily = { prompt: 0, cacheRead: 0, completion: 0, credits: 0, requests: 0, sessions: new Set() };
      dayTotals.set(row.day, daily);
    }
    daily.prompt += row.prompt;
    daily.cacheRead += row.cacheRead;
    daily.completion += row.completion;
    daily.credits += row.credits;
    daily.requests += row.requests;
    daily.sessions.add(row.id);

    let model = modelTotals.get(row.model);
    if (!model) {
      model = { requests: 0, prompt: 0, cacheRead: 0, completion: 0, credits: 0 };
      modelTotals.set(row.model, model);
    }
    model.requests += row.requests;
    model.prompt += row.prompt;
    model.cacheRead += row.cacheRead;
    model.completion += row.completion;
    model.credits += row.credits;

    let session = sessionTotals.get(row.id);
    if (!session) {
      session = { title: row.title, model: row.model, requests: 0, runs: new Set(), prompt: 0, cacheRead: 0, completion: 0, credits: 0, lastAt: "" };
      sessionTotals.set(row.id, session);
    }
    session.requests += row.requests;
    session.runs.add(row.rid);
    session.prompt += row.prompt;
    session.cacheRead += row.cacheRead;
    session.completion += row.completion;
    session.credits += row.credits;
    if (row.lastAt > session.lastAt) session.lastAt = row.lastAt;
  }

  const daily: DailyRow[] = [];
  for (let offset = 0; offset < days; offset += 1) {
    const day = localDay(startToday - (days - 1 - offset) * DAY_MS, tz);
    const row = dayTotals.get(day);
    const dayPrompt = row?.prompt ?? 0;
    const dayCompletion = row?.completion ?? 0;
    daily.push({
      day,
      prompt: dayPrompt,
      cacheRead: row?.cacheRead ?? 0,
      completion: dayCompletion,
      tokens: dayPrompt + dayCompletion,
      credits: row?.credits ?? 0,
      requests: row?.requests ?? 0,
      sessions: row?.sessions.size ?? 0,
    });
  }

  const models: ModelRow[] = [...modelTotals.entries()]
    .map(([model, totals]) => ({
      model,
      prompt: totals.prompt,
      cacheRead: totals.cacheRead,
      completion: totals.completion,
      tokens: totals.prompt + totals.completion,
      credits: totals.credits,
      requests: totals.requests,
    }))
    .sort((a, b) => b.prompt - a.prompt)
    .slice(0, 8);

  const sessionRows: SessionRow[] = [...sessionTotals.entries()]
    .map(([id, totals]) => ({
      id,
      title: totals.title || id.slice(0, 8),
      model: totals.model,
      prompt: totals.prompt,
      cacheRead: totals.cacheRead,
      completion: totals.completion,
      tokens: totals.prompt + totals.completion,
      credits: totals.credits,
      requests: totals.requests,
      runs: totals.runs.size,
      lastAt: totals.lastAt,
    }))
    .sort((a, b) => b.credits - a.credits || b.prompt - a.prompt)
    .slice(0, 8);

  return {
    available: true,
    range,
    tz,
    generatedAt,
    updatedAt: lastAt || null,
    totals: {
      prompt,
      cacheRead,
      uncached: Math.max(0, prompt - cacheRead),
      completion,
      tokens: prompt + completion,
      credits,
      requests,
      sessions: sessions.size,
      runs: runs.size,
      cacheHitRate: prompt > 0 ? cacheRead / prompt : 0,
    },
    daily,
    models,
    sessions: sessionRows,
  };
}

async function overview(request: Request): Promise<unknown> {
  const query = request.query;
  const range = Object.hasOwn(RANGES, query.get("range") ?? "") ? String(query.get("range")) : "7d";
  const days = RANGES[range] ?? 7;
  const tz = timezoneOf(query);
  const refresh = query.get("refresh") === "1";
  const key = `${range}:${tz}`;
  if (!refresh) {
    const hit = overviewCache.get(key);
    if (hit && Date.now() - hit.at < CACHE_MS) return hit.value;
  }

  const dbPath = await resolveDbPath(request.dataDir);
  if (!dbPath) {
    return {
      available: false,
      reason: "没有找到本机的 agent.db",
      db: { path: sqlitePaths(request.dataDir)[0] },
    };
  }

  try {
    const now = Date.now();
    const startToday = localMidnightUtc(now, tz);
    const from = isoUtc(startToday - (MAX_DAYS - 1) * DAY_MS);
    const bundle = await ensureBundle(dbPath, tz, from, now, refresh);
    const value = summarizeRange(bundle.rows, range, tz, days, startToday, now);
    overviewCache.set(key, { at: now, value });
    return value;
  } catch (error) {
    return {
      available: false,
      reason: `读取用量库失败：${(error as Error).message}`,
      db: { path: dbPath },
    };
  }
}

export const routes = {
  "GET /overview": {
    handler: (request: Request) => overview(request),
    cacheMs: 45_000,
    staleMs: 600_000,
  },
  "GET /summary": async (request: Request) => {
    const result = (await overview({ ...request, query: new URLSearchParams("range=today") })) as
      | Overview
      | { available: false };
    if (!result.available) return result;
    return { at: new Date().toISOString(), ...result.totals };
  },
};

export function health() {
  return { ok: true, db: process.env.FUTURE_AGENT_DB || join(process.env.FUTURE_HOME || join(homedir(), ".future"), "agent", "agent.db") };
}

// The runtime imports this module as soon as the panel is opened (before the
// page asks for data), so the one large scan starts then and the first
// `/overview` awaits the same promise instead of paying for it on screen. It
// is delayed a little so the HTML and static assets of the open finish writing
// first: the scan is synchronous SQLite work and would otherwise hold the
// event loop long enough to stall the page itself.
setTimeout(() => {
  void (async () => {
    const dbPath = await resolveDbPath(selfDataDir);
    if (!dbPath) return;
    const now = Date.now();
    const tz = -new Date().getTimezoneOffset();
    const startToday = localMidnightUtc(now, tz);
    const from = isoUtc(startToday - (MAX_DAYS - 1) * DAY_MS);
    await ensureBundle(dbPath, tz, from, now, false);
  })().catch(() => {});
}, 25);
