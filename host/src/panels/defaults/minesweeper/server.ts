// Minesweeper best times. Tiny JSON store in the panel's own data/ directory.
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Request = {
  panelId: string;
  dataDir: string;
  json: () => unknown;
};

type Scores = Record<string, number>;
const LEVELS = ["beginner", "intermediate", "expert"] as const;

function scoresFile(dataDir: string): string {
  return join(dataDir, "scores.json");
}

function readScores(dataDir: string): Scores {
  try {
    const raw = JSON.parse(readFileSync(scoresFile(dataDir), "utf8")) as Record<string, unknown>;
    const out: Scores = {};
    for (const level of LEVELS) {
      const v = raw[level];
      if (typeof v === "number" && Number.isFinite(v) && v > 0 && v < 100000) {
        out[level] = Math.round(v);
      }
    }
    return out;
  } catch {
    return {};
  }
}

function writeScores(dataDir: string, scores: Scores): void {
  mkdirSync(dataDir, { recursive: true });
  const file = scoresFile(dataDir);
  const tmp = `${file}.${process.pid}.${Date.now()}.tmp`;
  writeFileSync(tmp, JSON.stringify(scores), "utf8");
  renameSync(tmp, file);
}

export const routes = {
  "GET /scores": (req: Request) => ({ scores: readScores(req.dataDir) }),
  "POST /scores": (req: Request) => {
    const body = req.json() as { level?: unknown; time?: unknown };
    const level = typeof body?.level === "string" ? body.level : "";
    const time = typeof body?.time === "number" ? Math.round(body.time) : NaN;
    if (!(LEVELS as readonly string[]).includes(level) || !Number.isFinite(time) || time < 1 || time > 99999) {
      throw new Error("invalid score");
    }
    const scores = readScores(req.dataDir);
    const previous = scores[level];
    const improved = previous === undefined || time < previous;
    if (improved) {
      scores[level] = time;
      writeScores(req.dataDir, scores);
    }
    return { scores, improved };
  },
};

export function health() {
  return { ok: true };
}
