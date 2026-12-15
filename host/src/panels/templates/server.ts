// A panel backend. `future panel check <id>` imports this file and calls
// `GET /a/<id>/api/__health`, so a broken module fails before the user sees it.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Request = {
  panelId: string;
  dataDir: string;
  json: () => unknown;
};

function stateFile(dataDir: string): string {
  return join(dataDir, "state.json");
}

function readCount(dataDir: string): number {
  try {
    const value = JSON.parse(readFileSync(stateFile(dataDir), "utf8")) as { count?: number };
    return Number(value.count) || 0;
  } catch {
    return 0;
  }
}

export const routes = {
  "GET /state": (req: Request) => ({ count: readCount(req.dataDir) }),
  "POST /increment": (req: Request) => {
    const count = readCount(req.dataDir) + 1;
    writeFileSync(stateFile(req.dataDir), JSON.stringify({ count }));
    return { count };
  },
};

export function health() {
  return { ok: true };
}
