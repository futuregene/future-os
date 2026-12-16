// 常用小工具 backend: notes and focus-session stats in the panel's own SQLite database.
type Request = {
  panelId: string;
  dataDir: string;
  query: URLSearchParams;
  json: () => unknown;
  openDb: (name?: string) => Promise<PanelDatabase>;
};

type PanelDatabase = {
  all: (sql: string, ...params: unknown[]) => unknown[];
  get: (sql: string, ...params: unknown[]) => unknown;
  run: (sql: string, ...params: unknown[]) => unknown;
};

const MAX_NOTE = 500;
const MAX_MINUTES = 180;

type NoteRow = {
  id: number;
  text: string;
  created_at: string;
  updated_at: string;
};

type Note = {
  id: number;
  text: string;
  createdAt: string;
  updatedAt: string;
};

type Stats = {
  day: string;
  todayCount: number;
  todayMinutes: number;
  totalCount: number;
  totalMinutes: number;
};

const schemaReady = new WeakSet<object>();

async function getDb(req: Request): Promise<PanelDatabase> {
  const db = await req.openDb("toolkit");
  if (!schemaReady.has(db as object)) {
    db.run(
      `CREATE TABLE IF NOT EXISTS notes (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        text TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
      )`
    );
    db.run(
      `CREATE TABLE IF NOT EXISTS focus_sessions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        minutes INTEGER NOT NULL,
        day TEXT NOT NULL,
        created_at TEXT NOT NULL
      )`
    );
    db.run("CREATE INDEX IF NOT EXISTS idx_focus_sessions_day ON focus_sessions(day)");
    schemaReady.add(db as object);
  }
  return db;
}

function bad(message: string, status = 400): never {
  throw Object.assign(new Error(message), { status });
}

function bodyObject(req: Request): Record<string, unknown> {
  const parsed = req.json();
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) bad("请求内容格式无效");
  return parsed as Record<string, unknown>;
}

function toNote(row: unknown): Note {
  const r = row as NoteRow;
  return {
    id: Number(r.id),
    text: String(r.text),
    createdAt: String(r.created_at),
    updatedAt: String(r.updated_at),
  };
}

function cleanText(raw: unknown): string {
  if (typeof raw !== "string") bad("便签内容不能为空");
  const text = raw.replace(/\r\n?/g, "\n").trim();
  if (!text) bad("便签内容不能为空");
  if (text.length > MAX_NOTE) bad(`便签内容不能超过 ${MAX_NOTE} 个字`);
  return text;
}

function cleanId(raw: unknown): number {
  const id = typeof raw === "number" ? raw : Number(raw);
  if (!Number.isInteger(id) || id <= 0) bad("无效的便签编号");
  return id;
}

function localDay(d = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function readStats(db: PanelDatabase): Stats {
  const day = localDay();
  const today = db.get(
    "SELECT COUNT(*) AS n, COALESCE(SUM(minutes), 0) AS m FROM focus_sessions WHERE day = ?",
    day
  ) as { n: number; m: number } | undefined;
  const total = db.get(
    "SELECT COUNT(*) AS n, COALESCE(SUM(minutes), 0) AS m FROM focus_sessions"
  ) as { n: number; m: number } | undefined;
  return {
    day,
    todayCount: Number(today?.n ?? 0),
    todayMinutes: Number(today?.m ?? 0),
    totalCount: Number(total?.n ?? 0),
    totalMinutes: Number(total?.m ?? 0),
  };
}

export const routes = {
  "GET /notes": async (req: Request) => {
    const db = await getDb(req);
    const rows = db.all("SELECT * FROM notes ORDER BY updated_at DESC, id DESC");
    return { notes: rows.map(toNote), stats: readStats(db) };
  },

  "POST /notes": async (req: Request) => {
    const body = bodyObject(req);
    const text = cleanText(body.text);
    const now = new Date().toISOString();
    const db = await getDb(req);
    db.run("INSERT INTO notes (text, created_at, updated_at) VALUES (?, ?, ?)", text, now, now);
    const idRow = db.get("SELECT last_insert_rowid() AS id") as { id: number } | undefined;
    if (!idRow) throw new Error("保存便签失败");
    const row = db.get("SELECT * FROM notes WHERE id = ?", Number(idRow.id));
    if (!row) throw new Error("保存便签失败");
    return { note: toNote(row), notes: db.all("SELECT * FROM notes ORDER BY updated_at DESC, id DESC").map(toNote) };
  },

  "PATCH /notes": async (req: Request) => {
    const body = bodyObject(req);
    const id = cleanId(body.id);
    const text = cleanText(body.text);
    const db = await getDb(req);
    const existing = db.get("SELECT id FROM notes WHERE id = ?", id);
    if (!existing) bad("便签不存在或已被删除", 404);
    const now = new Date().toISOString();
    db.run("UPDATE notes SET text = ?, updated_at = ? WHERE id = ?", text, now, id);
    const row = db.get("SELECT * FROM notes WHERE id = ?", id);
    if (!row) throw new Error("更新便签失败");
    return { note: toNote(row) };
  },

  "DELETE /notes": async (req: Request) => {
    const id = cleanId(req.query.get("id"));
    const db = await getDb(req);
    const existing = db.get("SELECT id FROM notes WHERE id = ?", id);
    if (!existing) bad("便签不存在或已被删除", 404);
    db.run("DELETE FROM notes WHERE id = ?", id);
    return { ok: true, deleted: id };
  },

  "GET /stats": async (req: Request) => {
    const db = await getDb(req);
    return { stats: readStats(db) };
  },

  "POST /sessions": async (req: Request) => {
    const body = bodyObject(req);
    const minutes = typeof body.minutes === "number" ? body.minutes : Number(body.minutes);
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > MAX_MINUTES) {
      bad(`专注时长应为 1–${MAX_MINUTES} 分钟的整数`);
    }
    const db = await getDb(req);
    db.run(
      "INSERT INTO focus_sessions (minutes, day, created_at) VALUES (?, ?, ?)",
      minutes,
      localDay(),
      new Date().toISOString()
    );
    return { ok: true, stats: readStats(db) };
  },
};

export function health() {
  return { ok: true };
}
