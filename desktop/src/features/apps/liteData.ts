import type { AppSummary, LiteApp, LiteComponent, LiteSource } from "./appsClient";
import { openApp } from "./appsClient";

/**
 * Reading the data a lite app declares.
 *
 * A lite component is either fully inline or names one read-only app backend
 * route (`source.api`, optional dotted `source.path`). For sourced components
 * the desktop mints a normal per-app session through `apps_open` (so the app
 * backend, auth boundary and path scope are unchanged) and fetches that GET
 * route directly from the loopback host; the runtime's API CORS headers make
 * the native frame's fetch legal. No HTML or app script is involved.
 */

export type LiteSourceState
  = | { status: "ok"; data: unknown }
    | { status: "error"; error: string };

export type LiteSourceResults = Record<string, LiteSourceState>;

/** Every distinct `source.api` a lite app reads, in declaration order. */
export function liteSources(lite: LiteApp | null | undefined): string[] {
  if (!lite)
    return [];
  const sources: string[] = [];
  for (const component of lite.components) {
    const api = component.source?.api;
    if (api && !sources.includes(api))
      sources.push(api);
  }
  return sources;
}

/** `source.api` when the component is backed by an app route, else null. */
export function componentSource(component: LiteComponent): LiteSource | null {
  return component.source ?? null;
}

/** The session token and loopback origin carried by an `apps_open` URL. */
export function parseLiteSession(url: string): { origin: string; token: string } {
  const parsed = new URL(url);
  const token = new URLSearchParams(parsed.hash.replace(/^#/, "")).get("__token") ?? "";
  if (!token)
    throw new Error("App session URL had no token");
  return { origin: parsed.origin, token };
}

/**
 * Select a dotted path inside a JSON value (`summary.today.tokens`, `rows.0`).
 * Dots are the only separator and numeric segments index arrays, so an API
 * response cannot be addressed with arbitrary expressions.
 */
export function resolveLitePath(data: unknown, path?: string | null): unknown {
  if (!path)
    return data;
  let current: unknown = data;
  for (const segment of path.split(".")) {
    if (current === null || current === undefined)
      return undefined;
    if (Array.isArray(current)) {
      if (!/^\d+$/.test(segment))
        return undefined;
      const index = Number(segment);
      if (index < 0 || index >= current.length)
        return undefined;
      current = current[index];
    }
    else if (typeof current === "object") {
      if (!Object.getOwnPropertyDescriptor(current, segment))
        return undefined;
      current = (current as Record<string, unknown>)[segment];
    }
    else {
      return undefined;
    }
  }
  return current;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Turn one read-only app route's reply into a source state. Shared by the
 * local loopback fetch and the remote `app_http` proxy so both report the same
 * errors (HTTP status detail, non-JSON body) to the native components.
 */
export function liteResponseState(ok: boolean, status: number, text: string): LiteSourceState {
  let payload: unknown;
  try {
    payload = text ? JSON.parse(text) : null;
  }
  catch {
    if (!ok)
      return { status: "error", error: text.trim() || `HTTP ${status}` };
    return { status: "error", error: "Response was not JSON" };
  }
  if (!ok) {
    const detail = payload && typeof payload === "object"
      ? (payload as { error?: unknown }).error
      : null;
    return {
      status: "error",
      error: typeof detail === "string" && detail ? detail : `HTTP ${status}`,
    };
  }
  return { status: "ok", data: payload };
}

async function fetchOneSource(
  origin: string,
  appId: string,
  token: string,
  api: string,
  fetchImpl: typeof fetch,
): Promise<LiteSourceState> {
  try {
    const response = await fetchImpl(`${origin}/a/${encodeURIComponent(appId)}${api}`, {
      cache: "no-store",
      headers: { Authorization: `Bearer ${token}` },
      method: "GET",
    });
    const text = await response.text();
    return liteResponseState(response.ok, response.status, text);
  }
  catch (caught) {
    return { status: "error", error: errorMessage(caught) };
  }
}

/**
 * Fetch every route a lite app's components need. A session failure marks all
 * sources failed; one failed route leaves the others usable so the rest of the
 * page still renders.
 */
export async function fetchLiteSources(
  app: AppSummary,
  theme: "dark" | "light",
  fetchImpl: typeof fetch = fetch,
): Promise<LiteSourceResults> {
  const apis = liteSources(app.lite);
  if (apis.length === 0)
    return {};
  let session: { origin: string; token: string };
  try {
    session = parseLiteSession(await openApp(app.id, theme));
  }
  catch (caught) {
    const message = errorMessage(caught);
    return Object.fromEntries(apis.map(api => [api, { status: "error", error: message }]));
  }
  const entries = await Promise.all(
    apis.map(async (api): Promise<[string, LiteSourceState]> => [
      api,
      await fetchOneSource(session.origin, app.id, session.token, api, fetchImpl),
    ]),
  );
  return Object.fromEntries(entries);
}
