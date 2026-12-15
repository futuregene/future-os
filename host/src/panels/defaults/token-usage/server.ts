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
const CACHE_MS = 45_000;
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

const cache = new Map<string, { at: number; value: Overview }>();

async function buildOverview(db: SqliteDb, range: string, tz: number): Promise<Overview> {
  const days = RANGES[range] ?? 7;
  const now = Date.now();
  const startToday = localMidnightUtc(now, tz);
  const start = startToday - (days - 1) * DAY_MS;
  const from = isoUtc(start);
  const modifier = `${tz >= 0 ? "+" : ""}${tz} minutes`;

  const dailyRows = await db.all(
    `${USAGE}
     SELECT strftime('%Y-%m-%d', ts, ?) AS day,
            COUNT(*) AS requests,
            COUNT(DISTINCT sid) AS sessions,
            SUM(prompt) AS prompt, SUM(cache_read) AS cache_read,
            SUM(completion) AS completion, SUM(credits) AS credits
     FROM u GROUP BY day ORDER BY day`,
    [from, from, modifier],
  );
  const byDay = new Map<string, Row>();
  for (const row of dailyRows) byDay.set(String(row.day ?? ""), row);

  const daily: DailyRow[] = [];
  for (let offset = 0; offset < days; offset += 1) {
    const day = localDay(start + offset * DAY_MS, tz);
    const row = byDay.get(day);
    const prompt = num(row?.prompt);
    const cacheRead = num(row?.cache_read);
    const completion = num(row?.completion);
    daily.push({
      day,
      prompt,
      cacheRead,
      completion,
      tokens: prompt + completion,
      credits: num(row?.credits),
      requests: num(row?.requests),
      sessions: num(row?.sessions),
    });
  }

  const totalsRow = (
    await db.all(
      `${USAGE}
       SELECT COUNT(*) AS requests, COUNT(DISTINCT sid) AS sessions,
              COUNT(DISTINCT sid || '/' || rid) AS runs,
              SUM(prompt) AS prompt, SUM(cache_read) AS cache_read,
              SUM(completion) AS completion, SUM(credits) AS credits,
              MAX(ts) AS last_at
       FROM u`,
      [from, from],
    )
  )[0] ?? {};
  const prompt = num(totalsRow.prompt);
  const cacheRead = num(totalsRow.cache_read);
  const completion = num(totalsRow.completion);

  const modelRows = await db.all(
    `${USAGE}
     SELECT COALESCE(NULLIF(s.model, ''), '未知') AS model,
            COUNT(*) AS requests,
            SUM(u.prompt) AS prompt, SUM(u.cache_read) AS cache_read,
            SUM(u.completion) AS completion, SUM(u.credits) AS credits
     FROM u LEFT JOIN sessions s ON s.id = u.sid
     GROUP BY 1 ORDER BY prompt DESC LIMIT 8`,
    [from, from],
  );
  const models: ModelRow[] = modelRows.map((row) => {
    const modelPrompt = num(row.prompt);
    const modelCompletion = num(row.completion);
    return {
      model: String(row.model ?? "未知"),
      prompt: modelPrompt,
      cacheRead: num(row.cache_read),
      completion: modelCompletion,
      tokens: modelPrompt + modelCompletion,
      credits: num(row.credits),
      requests: num(row.requests),
    };
  });

  const sessionRows = await db.all(
    `${USAGE}
     SELECT CASE typeof(u.sid) WHEN 'blob' THEN hex(u.sid) ELSE u.sid END AS id,
            COALESCE(s.title, '') AS title,
            COALESCE(NULLIF(s.model, ''), '未知') AS model,
            COUNT(*) AS requests, COUNT(DISTINCT u.rid) AS runs,
            SUM(u.prompt) AS prompt, SUM(u.cache_read) AS cache_read,
            SUM(u.completion) AS completion, SUM(u.credits) AS credits,
            MAX(u.ts) AS last_at
     FROM u LEFT JOIN sessions s ON s.id = u.sid
     GROUP BY u.sid ORDER BY credits DESC, prompt DESC LIMIT 8`,
    [from, from],
  );
  const sessions: SessionRow[] = sessionRows.map((row) => {
    const id = String(row.id ?? "");
    const sessionPrompt = num(row.prompt);
    const sessionCompletion = num(row.completion);
    return {
      id,
      title: String(row.title ?? "") || id.slice(0, 8),
      model: String(row.model ?? "未知"),
      prompt: sessionPrompt,
      cacheRead: num(row.cache_read),
      completion: sessionCompletion,
      tokens: sessionPrompt + sessionCompletion,
      credits: num(row.credits),
      requests: num(row.requests),
      runs: num(row.runs),
      lastAt: String(row.last_at ?? ""),
    };
  });

  return {
    available: true,
    range,
    tz,
    generatedAt: now,
    updatedAt: typeof totalsRow.last_at === "string" ? totalsRow.last_at : null,
    totals: {
      prompt,
      cacheRead,
      uncached: Math.max(0, prompt - cacheRead),
      completion,
      tokens: prompt + completion,
      credits: num(totalsRow.credits),
      requests: num(totalsRow.requests),
      sessions: num(totalsRow.sessions),
      runs: num(totalsRow.runs),
      cacheHitRate: prompt > 0 ? cacheRead / prompt : 0,
    },
    daily,
    models,
    sessions,
  };
}

async function overview(request: Request): Promise<unknown> {
  const query = request.query;
  const range = Object.hasOwn(RANGES, query.get("range") ?? "") ? String(query.get("range")) : "7d";
  const tz = timezoneOf(query);
  const refresh = query.get("refresh") === "1";
  const key = `${range}:${tz}`;
  if (!refresh) {
    const hit = cache.get(key);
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

  let db: SqliteDb | null = null;
  try {
    db = await openDb(dbPath);
    const value = await buildOverview(db, range, tz);
    cache.set(key, { at: Date.now(), value });
    return value;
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

export const routes = {
  "GET /overview": (request: Request) => overview(request),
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
