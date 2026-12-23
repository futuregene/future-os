// Token usage as a app backend: how many tokens this machine's agent sessions
// have spent, read straight from the agent's own SQLite store.
//
// The durable record is `runs`: one row per settled run with its input, cached
// read and output token totals and its start time — that is what remains after
// an older stream gets compacted. Per-request `usage` events in `stream_changes`
// only survive for the live stream window, so they are used for per-request
// credit pricing when still present, not as the source of the history.
//
// Nothing here is a dependency: `node:sqlite` (Node >= 22.5, stable in 24),
// `bun:sqlite`, or the `sqlite3` CLI as a last resort.

import { execFile } from "node:child_process";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

type Request = { dataDir: string; query: URLSearchParams; json?: () => unknown };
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

// Token totals live in `runs` (one row per run, written when the run settles).
// `stream_changes` / `run_pricing` only retain per-request events for the live
// stream window, so older history is compacted away; the runs row is what
// stays. Requests come from the assistant entries recorded for each run, and
// credits are the billed cost: per-request events when still present, else the
// session's own cost_split unit rates applied to the run's token mix.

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
  db?: { path: string };
}

interface UsageRow {
  /** UTC epoch ms of the run start; used to keep incremental scans ordered. */
  started: number;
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

interface RunFingerprint {
  count: number;
  maxStarted: number;
  startedMod: number;
  prompt: number;
  cacheRead: number;
  completion: number;
  cacheWrite: number;
}

interface UsageBundle {
  at: number;
  dbPath: string;
  tz: number;
  /** The UTC start of the 30-day window the rows were filtered to (epoch ms). */
  from: number;
  /** SQLite `PRAGMA data_version` of the connection that scanned, plus its identity. */
  dataVersion: number;
  dbGeneration: number;
  /** Incremental-scan watermark: newest run start covered by `rows`. */
  cursor: number;
  /** Number of qualifying runs at the cursor, used to detect deletions. */
  runCount: number;
  /** Content summary of every qualifying run at the cursor. */
  anchor: RunFingerprint;
  /** When the bundle was last persisted, so an old cache gets a full refresh. */
  savedAt: number;
  rows: UsageRow[];
}

interface PersistedUsageBundle {
  version: 2;
  key: string;
  dbPath: string;
  tz: number;
  from: number;
  cursor: number;
  runCount: number;
  anchor: RunFingerprint;
  savedAt: number;
  rows: UsageRow[];
}

const USAGE_CACHE_FILE = "usage-bundle-cache.json";
const USAGE_CACHE_VERSION = 2;
/** A persisted cache older than this is rebuilt, catching edits to old rows. */
const PERSISTED_MAX_AGE_MS = 10 * 60_000;
let persistedBundle: PersistedUsageBundle | null | undefined;

function isRunFingerprint(value: unknown): value is RunFingerprint {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Record<string, unknown>;
  return ["count", "maxStarted", "startedMod", "prompt", "cacheRead", "completion", "cacheWrite"]
    .every(key => typeof candidate[key] === "number" && Number.isFinite(candidate[key]));
}

function sameFingerprint(left: RunFingerprint, right: RunFingerprint): boolean {
  return left.count === right.count
    && left.maxStarted === right.maxStarted
    && left.startedMod === right.startedMod
    && left.prompt === right.prompt
    && left.cacheRead === right.cacheRead
    && left.completion === right.completion
    && left.cacheWrite === right.cacheWrite;
}

async function readPersistedBundle(): Promise<PersistedUsageBundle | null> {
  if (persistedBundle !== undefined) return persistedBundle;
  try {
    const raw = JSON.parse(await readFile(join(selfDataDir, USAGE_CACHE_FILE), "utf8")) as Partial<PersistedUsageBundle>;
    if (
      raw.version === USAGE_CACHE_VERSION
      && typeof raw.key === "string"
      && typeof raw.dbPath === "string"
      && typeof raw.tz === "number"
      && typeof raw.from === "number"
      && typeof raw.cursor === "number"
      && typeof raw.runCount === "number"
      && isRunFingerprint(raw.anchor)
      && typeof raw.savedAt === "number"
      && Array.isArray(raw.rows)
    ) {
      persistedBundle = raw as PersistedUsageBundle;
    } else {
      persistedBundle = null;
    }
  } catch {
    persistedBundle = null;
  }
  return persistedBundle;
}

async function persistBundle(key: string, bundle: UsageBundle): Promise<void> {
  const persisted: PersistedUsageBundle = {
    version: USAGE_CACHE_VERSION,
    key,
    dbPath: bundle.dbPath,
    tz: bundle.tz,
    from: bundle.from,
    cursor: bundle.cursor,
    runCount: bundle.runCount,
    anchor: bundle.anchor,
    savedAt: bundle.savedAt,
    rows: bundle.rows,
  };
  persistedBundle = persisted;
  try {
    await mkdir(selfDataDir, { recursive: true });
    await writeFile(join(selfDataDir, USAGE_CACHE_FILE), JSON.stringify(persisted), "utf8");
  } catch {
    // A read-only data directory only loses cross-reload reuse.
  }
}

async function runFingerprint(
  db: SqliteDb,
  from: number,
  through?: number,
): Promise<RunFingerprint> {
  // Count + max alone miss a long run that finishes after the cursor moved
  // past its start, an edited old run, or a deletion paired with a new row.
  // Summarising the metrics (and a bounded start-time checksum) makes any
  // change to the already-covered history force a full rebuild. The SQL
  // aggregate still avoids loading those rows or their entries into JS.
  const rows = await db.all(
    `SELECT COUNT(*) AS n,
            COALESCE(MAX(r.started_at_ms), 0) AS max_started,
            COALESCE(SUM(r.started_at_ms % 1000003), 0) AS started_mod,
            COALESCE(SUM(CAST(r.input_tokens AS INTEGER)), 0) AS prompt,
            COALESCE(SUM(COALESCE(CAST(r.cache_read_tokens AS INTEGER), 0)), 0) AS cache_read,
            COALESCE(SUM(COALESCE(CAST(r.output_tokens AS INTEGER), 0)), 0) AS completion,
            COALESCE(SUM(COALESCE(CAST(r.cache_write_tokens AS INTEGER), 0)), 0) AS cache_write
     FROM runs r
     WHERE r.input_tokens IS NOT NULL
       AND r.started_at_ms >= ?
       AND (COALESCE(r.input_tokens, 0) + COALESCE(r.output_tokens, 0)) > 0
       ${through === undefined ? "" : "AND r.started_at_ms <= ?"}`,
    through === undefined ? [from] : [from, through],
  );
  return {
    count: num(rows[0]?.n),
    maxStarted: num(rows[0]?.max_started),
    startedMod: num(rows[0]?.started_mod),
    prompt: num(rows[0]?.prompt),
    cacheRead: num(rows[0]?.cache_read),
    completion: num(rows[0]?.completion),
    cacheWrite: num(rows[0]?.cache_write),
  };
}

const overviewCache = new Map<string, { at: number; value: Overview }>();
const bundleCache = new Map<string, UsageBundle>();
let bundleFlight: { key: string; promise: Promise<UsageBundle> } | null = null;
// `import.meta.url` is the app's server.ts, so the warm-up below can find the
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
  from: number,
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
    // A forced refresh skips the early TTL return but may still append to the
    // previous bundle; it must not turn every refresh into a 30-day rebuild.
    const persisted = await readPersistedBundle();
    const previous = (cached && cached.dbPath === dbPath && cached.from === from && cached.tz === tz ? cached : null)
      ?? (persisted && persisted.key === key && persisted.dbPath === dbPath
        && persisted.from === from && persisted.tz === tz
        && now - persisted.savedAt < PERSISTED_MAX_AGE_MS
        ? { ...persisted, at: persisted.savedAt, dataVersion, dbGeneration }
        : null);
    const fingerprint = await runFingerprint(db, from);
    // Increment only when the already-covered history is byte-for-byte the
    // same and new rows strictly extend it. A late-settling run with an old
    // start, edits/deletions, a moved window or an old cache fall back to one
    // full 30-day pass.
    const covered = previous && previous.cursor > 0
      ? await runFingerprint(db, from, previous.cursor)
      : null;
    const appendedOnly = previous && covered
      && sameFingerprint(previous.anchor, covered)
      && fingerprint.count > previous.runCount
      && fingerprint.maxStarted > previous.cursor;
    if (appendedOnly && previous) {
      const fresh = await loadUsageRows(db, tz, previous.cursor);
      const merged = new Map<string, UsageRow>();
      for (const row of previous.rows) {
        if (row.started >= from && typeof row.started === "number") merged.set(`${row.id}/${row.rid}`, row);
      }
      for (const row of fresh) {
        if (row.started >= from) merged.set(`${row.id}/${row.rid}`, row);
      }
      const rows = [...merged.values()].sort((left, right) => left.started - right.started);
      const cursor = rows.reduce((max, row) => Math.max(max, row.started), fingerprint.maxStarted);
      const next: UsageBundle = {
        at: now,
        dbPath,
        tz,
        from,
        dataVersion,
        dbGeneration,
        cursor,
        runCount: fingerprint.count,
        anchor: fingerprint,
        savedAt: now,
        rows,
      };
      bundleCache.set(key, next);
      void persistBundle(key, next);
      return next;
    }
    const rows = await loadUsageRows(db, tz, from);
    const cursor = rows.reduce((max, row) => Math.max(max, row.started), fingerprint.maxStarted);
    const next: UsageBundle = {
      at: now,
      dbPath,
      tz,
      from,
      dataVersion,
      dbGeneration,
      cursor,
      runCount: fingerprint.count,
      anchor: fingerprint,
      savedAt: now,
      rows,
    };
    bundleCache.set(key, next);
    void persistBundle(key, next);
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

interface SessionMeta {
  model: string;
  title: string;
  rates: { input: number; output: number; cacheRead: number; cacheWrite: number } | null;
}

/** Unit prices derived from a session's own cost_split (cost per token). */
function costRates(metaJson: unknown): SessionMeta["rates"] {
  if (typeof metaJson !== "string" || !metaJson) return null;
  let meta: Record<string, unknown>;
  try {
    meta = JSON.parse(metaJson) as Record<string, unknown>;
  } catch {
    return null;
  }
  const split = meta.cost_split as Record<string, unknown> | undefined;
  if (!split) return null;
  const tokensIn = num(meta.tokens_in);
  const tokensOut = num(meta.tokens_out);
  const cacheRead = num(meta.tokens_cache_r);
  const cacheWrite = num(meta.tokens_cache_w);
  const uncached = Math.max(0, tokensIn - cacheRead);
  const rates = {
    input: uncached > 0 ? num(split.input) / uncached : 0,
    output: tokensOut > 0 ? num(split.output) / tokensOut : 0,
    cacheRead: cacheRead > 0 ? num(split.cache_read) / cacheRead : 0,
    cacheWrite: cacheWrite > 0 ? num(split.cache_write) / cacheWrite : 0,
  };
  if (!rates.input && !rates.output && !rates.cacheRead && !rates.cacheWrite) return null;
  return rates;
}

/**
 * One read of the last 30 days, whatever range was asked for. One range can
 * then be derived in memory, so switching 今天 / 7 天 / 30 天 costs no further
 * database pass.
 */
async function loadUsageRows(db: SqliteDb, tz: number, fromMs: number): Promise<UsageRow[]> {
  const fromIso = isoUtc(fromMs);
  // One row per settled run: the durable token totals the event store drops
  // once its stream window compacts.
  const runs = await db.all(
    `SELECT lower(hex(r.session_id)) AS id,
            lower(hex(r.run_id)) AS rid,
            r.started_at_ms AS started,
            r.duration_ms AS duration,
            CAST(r.input_tokens AS INTEGER) AS prompt,
            CAST(r.cache_read_tokens AS INTEGER) AS cache_read,
            CAST(r.output_tokens AS INTEGER) AS completion,
            CAST(r.cache_write_tokens AS INTEGER) AS cache_write
     FROM runs r
     WHERE r.input_tokens IS NOT NULL
       AND r.started_at_ms >= ?
       AND (COALESCE(r.input_tokens, 0) + COALESCE(r.output_tokens, 0)) > 0`,
    [fromMs],
  );
  const meta = new Map<string, SessionMeta>();
  for (const session of await db.all(
    `SELECT lower(hex(id)) AS id,
            COALESCE(NULLIF(model, ''), '未知') AS model,
            COALESCE(title, '') AS title,
            current_metadata_json AS meta
     FROM sessions`,
  )) {
    meta.set(String(session.id ?? ""), {
      model: String(session.model ?? "未知"),
      title: String(session.title ?? ""),
      rates: costRates(session.meta),
    });
  }
  // One assistant entry is written per model request, so counting them gives
  // request counts for every run, including compacted history.
  const requests = new Map<string, number>();
  for (const entry of await db.all(
    `SELECT lower(hex(session_id)) AS id, lower(hex(run_id)) AS rid, COUNT(*) AS n
     FROM entries
     WHERE entry_type = 'assistant' AND timestamp_ms >= ?
     GROUP BY hex(session_id), hex(run_id)`,
    [fromMs],
  )) {
    requests.set(`${String(entry.id ?? "")}/${String(entry.rid ?? "")}`, num(entry.n));
  }
  // Per-request credit_cost survives only while the stream events are live;
  // use it when present and fall back to the session's unit rates otherwise.
  // One model call arrives as a pair of usage events milliseconds apart (the
  // provisional one, then the final one with cache accounting), so collapse
  // consecutive events within one run and 1 s into one call and keep only the
  // last event. Summing the pair would double the credits.
  const priced = new Map<string, number>();
  for (const row of await db.all(
    `WITH raw AS (
       SELECT sr.session_id AS sid, sr.run_id AS rid, c.stream_id AS stream_key,
              c.first_cursor AS ord,
              json_extract(c.metadata_json, '$.timestamp') AS ts,
              CAST(json_extract(c.metadata_json, '$.data.usage.credit_cost') AS REAL) AS credits
       FROM stream_changes c JOIN stream_runs sr ON sr.id = c.stream_id
       WHERE c.event_type = 'usage'
         AND substr(json_extract(c.metadata_json, '$.timestamp'), 1, 19) >= ?
     ),
     ordered AS (
       SELECT raw.*,
              LAG(ts) OVER (PARTITION BY sid, rid, stream_key ORDER BY ord) AS prev_ts
       FROM raw
     ),
     marked AS (
       SELECT ordered.*,
              CASE WHEN prev_ts IS NULL OR ts IS NULL OR
                        (julianday(ts) - julianday(prev_ts)) * 86400 >= 1
                   THEN 1 ELSE 0 END AS starts_call
       FROM ordered
     ),
     clustered AS (
       SELECT marked.*,
              SUM(starts_call) OVER (
                PARTITION BY sid, rid, stream_key ORDER BY ord
                ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
              ) AS call_idx
       FROM marked
     ),
     ranked AS (
       SELECT clustered.*,
              ROW_NUMBER() OVER (
                PARTITION BY sid, rid, stream_key, call_idx ORDER BY ord DESC
              ) AS rn
       FROM clustered
     )
     SELECT lower(hex(sid)) AS id, rid,
            SUM(COALESCE(credits, 0)) AS credits
     FROM ranked WHERE rn = 1
     GROUP BY sid, rid`,
    [fromIso],
  )) {
    priced.set(`${String(row.id ?? "")}/${String(row.rid ?? "")}`, num(row.credits));
  }
  return runs.map((row) => {
    const id = String(row.id ?? "");
    const rid = String(row.rid ?? "");
    const key = `${id}/${rid}`;
    const session = meta.get(id);
    const prompt = num(row.prompt);
    const cacheRead = num(row.cache_read);
    const completion = num(row.completion);
    const cacheWrite = num(row.cache_write);
    const started = num(row.started);
    let credits = priced.get(key);
    if (credits == null && session?.rates) {
      const rates = session.rates;
      credits = Math.max(0, prompt - cacheRead) * rates.input
        + completion * rates.output
        + cacheRead * rates.cacheRead
        + cacheWrite * rates.cacheWrite;
    }
    return {
      started,
      day: localDay(started, tz),
      id,
      rid,
      model: session?.model ?? "未知",
      title: session?.title ?? "",
      requests: requests.get(key) ?? 0,
      prompt,
      cacheRead,
      completion,
      credits: credits ?? 0,
      lastAt: new Date(started + Math.max(0, num(row.duration))).toISOString(),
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
    const from = startToday - (MAX_DAYS - 1) * DAY_MS;
    const bundle = await ensureBundle(dbPath, tz, from, now, refresh);
    const value: Overview = {
      ...summarizeRange(bundle.rows, range, tz, days, startToday, now),
      db: { path: dbPath },
    };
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
    const [result, week] = await Promise.all([
      overview({ ...request, query: new URLSearchParams("range=today") }),
      overview({ ...request, query: new URLSearchParams("range=7d") }),
    ]) as [Overview | { available: false }, Overview | { available: false }];
    if (!result.available) return result;
    return {
      at: new Date().toISOString(),
      ...result.totals,
      dailyCredits: week.available ? week.daily.slice(-7).map(day => day.credits) : [],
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
    const now = Date.now();
    const tz = -new Date().getTimezoneOffset();
    const startToday = localMidnightUtc(now, tz);
    const from = startToday - (MAX_DAYS - 1) * DAY_MS;
    await ensureBundle(dbPath, tz, from, now, false);
  })().catch(() => {});
}, 25);
