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
import { join, resolve } from "node:path";

type Request = { dataDir: string; query: URLSearchParams };
type Row = Record<string, unknown>;
type Param = number | string;

const DAY_MS = 86_400_000;
const RANGES: Record<string, number> = { today: 1, "7d": 7, "30d": 30 };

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

interface DayBucket {
  prompt: number;
  cacheRead: number;
  completion: number;
  credits: number;
  requests: number;
  sessions: Set<string>;
}

interface ModelBucket {
  prompt: number;
  cacheRead: number;
  completion: number;
  credits: number;
  requests: number;
}

interface SessionBucket {
  title: string;
  model: string;
  prompt: number;
  cacheRead: number;
  completion: number;
  credits: number;
  requests: number;
  runs: Set<string>;
  lastAt: string;
}

// One scan of the usage records, grouped by (day, session, run), then folded in
// JS. Four separate SQL aggregates used to walk the same two tables four times
// (about 0.9 s on a large log); the single walk is the cold-start cost a panel
// open actually pays, and the response cache in the panel host covers repeats.
const AGGREGATE = `${USAGE}
  SELECT strftime('%Y-%m-%d', u.ts, ?) AS day,
         CASE typeof(u.sid) WHEN 'blob' THEN hex(u.sid) ELSE u.sid END AS sid,
         u.rid AS rid,
         COALESCE(s.title, '') AS title,
         COALESCE(NULLIF(s.model, ''), '未知') AS model,
         COUNT(*) AS requests,
         SUM(u.prompt) AS prompt,
         SUM(u.cache_read) AS cache_read,
         SUM(u.completion) AS completion,
         SUM(u.credits) AS credits,
         MAX(u.ts) AS last_at
  FROM u LEFT JOIN sessions s ON s.id = u.sid
  GROUP BY 1, u.sid, u.rid`;

async function buildOverview(db: SqliteDb, range: string, tz: number): Promise<Overview> {
  const days = RANGES[range] ?? 7;
  const now = Date.now();
  const startToday = localMidnightUtc(now, tz);
  const start = startToday - (days - 1) * DAY_MS;
  const from = isoUtc(start);
  const modifier = `${tz >= 0 ? "+" : ""}${tz} minutes`;

  const rows = await db.all(AGGREGATE, [from, from, modifier]);

  const byDay = new Map<string, DayBucket>();
  const byModel = new Map<string, ModelBucket>();
  const bySession = new Map<string, SessionBucket>();
  const allSessions = new Set<string>();
  const allRuns = new Set<string>();
  let prompt = 0;
  let cacheRead = 0;
  let completion = 0;
  let credits = 0;
  let requests = 0;
  let lastAt: string | null = null;

  for (const row of rows) {
    const sid = String(row.sid ?? "");
    const rid = String(row.rid ?? "");
    const day = String(row.day ?? "");
    const model = String(row.model ?? "未知");
    const title = String(row.title ?? "");
    const rowPrompt = num(row.prompt);
    const rowCacheRead = num(row.cache_read);
    const rowCompletion = num(row.completion);
    const rowCredits = num(row.credits);
    const rowRequests = num(row.requests);
    const rowLastAt = String(row.last_at ?? "");

    prompt += rowPrompt;
    cacheRead += rowCacheRead;
    completion += rowCompletion;
    credits += rowCredits;
    requests += rowRequests;
    if (rowLastAt && (!lastAt || rowLastAt > lastAt)) lastAt = rowLastAt;
    allSessions.add(sid);
    allRuns.add(`${sid}/${rid}`);

    const dayBucket = byDay.get(day) ?? { prompt: 0, cacheRead: 0, completion: 0, credits: 0, requests: 0, sessions: new Set<string>() };
    dayBucket.prompt += rowPrompt;
    dayBucket.cacheRead += rowCacheRead;
    dayBucket.completion += rowCompletion;
    dayBucket.credits += rowCredits;
    dayBucket.requests += rowRequests;
    dayBucket.sessions.add(sid);
    byDay.set(day, dayBucket);

    const modelBucket = byModel.get(model) ?? { prompt: 0, cacheRead: 0, completion: 0, credits: 0, requests: 0 };
    modelBucket.prompt += rowPrompt;
    modelBucket.cacheRead += rowCacheRead;
    modelBucket.completion += rowCompletion;
    modelBucket.credits += rowCredits;
    modelBucket.requests += rowRequests;
    byModel.set(model, modelBucket);

    const sessionBucket = bySession.get(sid) ?? {
      title: "",
      model,
      prompt: 0,
      cacheRead: 0,
      completion: 0,
      credits: 0,
      requests: 0,
      runs: new Set<string>(),
      lastAt: "",
    };
    if (!sessionBucket.title && title) sessionBucket.title = title;
    sessionBucket.prompt += rowPrompt;
    sessionBucket.cacheRead += rowCacheRead;
    sessionBucket.completion += rowCompletion;
    sessionBucket.credits += rowCredits;
    sessionBucket.requests += rowRequests;
    sessionBucket.runs.add(rid);
    if (rowLastAt > sessionBucket.lastAt) sessionBucket.lastAt = rowLastAt;
    bySession.set(sid, sessionBucket);
  }

  const daily: DailyRow[] = [];
  for (let offset = 0; offset < days; offset += 1) {
    const day = localDay(start + offset * DAY_MS, tz);
    const bucket = byDay.get(day);
    const dayPrompt = bucket?.prompt ?? 0;
    const dayCompletion = bucket?.completion ?? 0;
    daily.push({
      day,
      prompt: dayPrompt,
      cacheRead: bucket?.cacheRead ?? 0,
      completion: dayCompletion,
      tokens: dayPrompt + dayCompletion,
      credits: bucket?.credits ?? 0,
      requests: bucket?.requests ?? 0,
      sessions: bucket?.sessions.size ?? 0,
    });
  }

  const models: ModelRow[] = [...byModel.entries()]
    .map(([model, bucket]) => ({
      model,
      prompt: bucket.prompt,
      cacheRead: bucket.cacheRead,
      completion: bucket.completion,
      tokens: bucket.prompt + bucket.completion,
      credits: bucket.credits,
      requests: bucket.requests,
    }))
    .sort((a, b) => b.prompt - a.prompt)
    .slice(0, 8);

  const sessions: SessionRow[] = [...bySession.entries()]
    .map(([id, bucket]) => ({
      id,
      title: bucket.title || id.slice(0, 8),
      model: bucket.model,
      prompt: bucket.prompt,
      cacheRead: bucket.cacheRead,
      completion: bucket.completion,
      tokens: bucket.prompt + bucket.completion,
      credits: bucket.credits,
      requests: bucket.requests,
      runs: bucket.runs.size,
      lastAt: bucket.lastAt,
    }))
    .sort((a, b) => b.credits - a.credits || b.prompt - a.prompt)
    .slice(0, 8);

  return {
    available: true,
    range,
    tz,
    generatedAt: now,
    updatedAt: lastAt,
    totals: {
      prompt,
      cacheRead,
      uncached: Math.max(0, prompt - cacheRead),
      completion,
      tokens: prompt + completion,
      credits,
      requests,
      sessions: allSessions.size,
      runs: allRuns.size,
      cacheHitRate: prompt > 0 ? cacheRead / prompt : 0,
    },
    daily,
    models,
    sessions,
  };
}

function rangeOf(query: URLSearchParams): string {
  const raw = query.get("range") ?? "";
  return Object.hasOwn(RANGES, raw) ? raw : "7d";
}

async function loadOverview(request: Request, range: string): Promise<Overview | { available: false; reason: string; db: { path: string } }> {
  const tz = timezoneOf(request.query);
  const dbPath = await resolveDbPath(request.dataDir);
  if (!dbPath) {
    return {
      available: false,
      reason: "没有找到本机的 agent.db",
      db: { path: sqlitePaths(request.dataDir)[0] },
    };
  }

  let db: SqliteDb | null = null;
  try {
    db = await openDb(dbPath);
    return await buildOverview(db, range, tz);
  } catch (error) {
    return {
      available: false,
      reason: `读取用量库失败：${(error as Error).message}`,
      db: { path: dbPath },
    };
  } finally {
    try {
      db?.close();
    } catch {
      // already closed
    }
  }
}

async function overview(request: Request): Promise<unknown> {
  return loadOverview(request, rangeOf(request.query));
}

async function summary(request: Request): Promise<unknown> {
  const result = await loadOverview(request, "today");
  if (!result.available) return result;
  return { at: new Date().toISOString(), ...result.totals };
}

// Caching is declared here and handled by the panel host: 45 s fresh, then
// stale-while-revalidate for two minutes. A manual refresh asks for a fresh
// read with the `x-panel-refresh: 1` header and still updates the same entry.
export const routes = {
  "GET /overview": {
    handler: overview,
    cacheMs: 45_000,
    staleMs: 120_000,
  },
  "GET /summary": {
    handler: summary,
    cacheMs: 30_000,
    staleMs: 120_000,
  },
};

export function health() {
  return { ok: true, db: process.env.FUTURE_AGENT_DB || join(process.env.FUTURE_HOME || join(homedir(), ".future"), "agent", "agent.db") };
}
