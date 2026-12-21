import type {
  LiteApp,
  LiteBarItem,
  LiteComponent,
  LiteSource,
  RemoteAppHttpRequest,
  RemoteAppHttpResponse,
  RemoteAppSummary,
} from "./appTypes";
import { decodeBase64Url } from "./codec";

/**
 * Reading and fetching the data a declarative lite app declares.
 *
 * A lite component is either fully inline or names one read-only app backend
 * route (`source.api`, optional dotted `source.path`). Sourced components on a
 * paired desktop mint a per-app session through the existing remote command
 * lane (`renew_app_token`) and proxy each GET through `app_http`; no HTML
 * bundle, manifest download or WebView is involved.
 */

export type LiteSourceState
  = | { status: "ok"; data: unknown }
    | { status: "error"; error: string };

export type LiteSourceResults = Record<string, LiteSourceState>;

export type LiteComponentInput
  = | { status: "pending" }
    | { status: "empty" }
    | { status: "error"; error: string }
    | { status: "ok"; value: unknown };

/** The two remote app commands sourced lite components need. */
export interface LiteLoader {
  renewToken(appId: string): Promise<string>;
  requestHttp(
    appId: string,
    token: string,
    request: RemoteAppHttpRequest,
  ): Promise<RemoteAppHttpResponse>;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function optionalString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function parseSource(value: unknown): LiteSource | null {
  if (!isRecord(value) || typeof value.api !== "string" || !value.api) return null;
  return {
    api: value.api,
    path: typeof value.path === "string" && value.path ? value.path : null,
  };
}

function parseComponent(raw: unknown): LiteComponent | null {
  if (!isRecord(raw) || typeof raw.type !== "string") return null;
  const source = parseSource(raw.source);
  switch (raw.type) {
    case "metric": {
      if (typeof raw.label !== "string") return null;
      const value = raw.value;
      const scalar = typeof value === "string" || typeof value === "boolean"
        || (typeof value === "number" && Number.isFinite(value));
      return {
        type: "metric",
        label: raw.label,
        unit: optionalString(raw.unit),
        hint: optionalString(raw.hint),
        ...(scalar ? { value } : {}),
        ...(source ? { source } : {}),
      };
    }
    case "text": {
      const text = optionalString(raw.text);
      return {
        type: "text",
        title: optionalString(raw.title),
        ...(text !== null ? { text } : {}),
        ...(source ? { source } : {}),
      };
    }
    case "list": {
      const items = Array.isArray(raw.items)
        ? raw.items.filter((item): item is string => typeof item === "string")
        : undefined;
      return {
        type: "list",
        title: optionalString(raw.title),
        ...(items ? { items } : {}),
        ...(source ? { source } : {}),
      };
    }
    case "table": {
      if (!Array.isArray(raw.columns)) return null;
      const columns = raw.columns.filter((column): column is string => typeof column === "string");
      const rows = Array.isArray(raw.rows)
        ? raw.rows.flatMap((row): (string | number | boolean | null)[][] => {
            if (!Array.isArray(row)) return [];
            const cells = row.flatMap((cell): (string | number | boolean | null)[] => {
              if (typeof cell === "string" || typeof cell === "boolean") return [cell];
              if (typeof cell === "number" && Number.isFinite(cell)) return [cell];
              if (cell === null) return [null];
              return [];
            });
            return [cells];
          })
        : undefined;
      return {
        type: "table",
        title: optionalString(raw.title),
        columns,
        ...(rows ? { rows } : {}),
        ...(source ? { source } : {}),
      };
    }
    case "bar": {
      const items = Array.isArray(raw.items)
        ? raw.items.flatMap((item): LiteBarItem[] => {
            if (!isRecord(item)) return [];
            if (typeof item.label !== "string") return [];
            if (typeof item.value !== "number" || !Number.isFinite(item.value)) return [];
            return [{ label: item.label, value: item.value }];
          })
        : undefined;
      return {
        type: "bar",
        title: optionalString(raw.title),
        ...(items ? { items } : {}),
        ...(source ? { source } : {}),
      };
    }
    case "line": {
      const points = Array.isArray(raw.points)
        ? raw.points.filter((point): point is number =>
            typeof point === "number" && Number.isFinite(point))
        : undefined;
      return {
        type: "line",
        title: optionalString(raw.title),
        ...(points ? { points } : {}),
        ...(source ? { source } : {}),
      };
    }
    default:
      return null;
  }
}

/**
 * Parse the `lite` block of a remote app summary. Malformed declarations are
 * rejected as a whole so the caller falls back to the ordinary HTML app path
 * instead of painting a half-parsed native view.
 */
export function parseRemoteLiteApp(raw: unknown): LiteApp | null {
  if (!isRecord(raw) || !Array.isArray(raw.components)) return null;
  const components: LiteComponent[] = [];
  for (const item of raw.components) {
    const component = parseComponent(item);
    if (!component) return null;
    components.push(component);
  }
  if (components.length === 0) return null;
  const refreshSeconds = typeof raw.refreshSeconds === "number"
    && Number.isFinite(raw.refreshSeconds)
    && raw.refreshSeconds >= 5
    && raw.refreshSeconds <= 3600
    ? raw.refreshSeconds
    : null;
  return {
    title: optionalString(raw.title),
    refreshSeconds,
    components,
  };
}

/** Every distinct `source.api` a lite app reads, in declaration order. */
export function liteSources(lite: LiteApp | null | undefined): string[] {
  if (!lite) return [];
  const sources: string[] = [];
  for (const component of lite.components) {
    const api = component.source?.api;
    if (api && !sources.includes(api)) sources.push(api);
  }
  return sources;
}

/** `source.api` when the component is backed by an app route, else null. */
export function componentSource(component: LiteComponent): LiteSource | null {
  return component.source ?? null;
}

/**
 * Select a dotted path inside a JSON value (`summary.today.tokens`, `rows.0`).
 * Dots are the only separator and numeric segments index arrays, so an API
 * response cannot be addressed with arbitrary expressions. Looks up own
 * properties only, matching the desktop renderer.
 */
export function resolveLitePath(data: unknown, path?: string | null): unknown {
  if (!path) return data;
  let current: unknown = data;
  for (const segment of path.split(".")) {
    if (current === null || current === undefined) return undefined;
    if (Array.isArray(current)) {
      if (!/^\d+$/.test(segment)) return undefined;
      const index = Number(segment);
      if (index < 0 || index >= current.length) return undefined;
      current = current[index];
    } else if (typeof current === "object") {
      if (!Object.getOwnPropertyDescriptor(current, segment)) return undefined;
      current = (current as Record<string, unknown>)[segment];
    } else {
      return undefined;
    }
  }
  return current;
}

/** Resolve which value (or state) a lite component paints from fetched results. */
export function resolveLiteInput(
  component: LiteComponent,
  results: LiteSourceResults,
): LiteComponentInput {
  const source = componentSource(component);
  if (source) {
    const state: LiteSourceState | undefined = results[source.api];
    if (!state) return { status: "pending" };
    if (state.status === "error") return { status: "error", error: state.error };
    const value = resolveLitePath(state.data, source.path);
    if (value === undefined || value === null) return { status: "empty" };
    return { status: "ok", value };
  }
  let inline: unknown;
  switch (component.type) {
    case "metric":
      inline = component.value;
      break;
    case "text":
      inline = component.text;
      break;
    case "list":
      inline = component.items;
      break;
    case "table":
      inline = component.rows;
      break;
    case "bar":
      inline = component.items;
      break;
    case "line":
      inline = component.points;
      break;
  }
  if (inline === undefined || inline === null) return { status: "empty" };
  return { status: "ok", value: inline };
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function fetchOneSource(
  appId: string,
  token: string,
  api: string,
  loader: LiteLoader,
): Promise<LiteSourceState> {
  try {
    const response = await loader.requestHttp(appId, token, {
      method: "GET",
      path: api,
      headers: {},
    });
    const bytes = typeof response.body === "string" ? decodeBase64Url(response.body) : null;
    if (!bytes) throw new Error("Response was not base64url");
    const text = new TextDecoder().decode(bytes);
    let payload: unknown;
    try {
      payload = text ? JSON.parse(text) : null;
    } catch {
      if (response.status < 200 || response.status >= 300) {
        throw new Error(text.trim() || `HTTP ${response.status}`);
      }
      throw new Error("Response was not JSON");
    }
    if (response.status < 200 || response.status >= 300) {
      const detail = isRecord(payload) && typeof payload.error === "string" ? payload.error : "";
      throw new Error(detail || `HTTP ${response.status}`);
    }
    return { status: "ok", data: payload };
  } catch (caught) {
    return { status: "error", error: errorMessage(caught) };
  }
}

/**
 * Fetch every route a lite app's components need through the remote app lane.
 * A session failure marks all sources failed; one failed route leaves the
 * others usable so the rest of the view still renders.
 */
export async function fetchLiteSources(
  app: Pick<RemoteAppSummary, "id" | "lite">,
  loader: LiteLoader,
): Promise<LiteSourceResults> {
  const apis = liteSources(app.lite);
  if (apis.length === 0) return {};
  let token: string;
  try {
    token = await loader.renewToken(app.id);
    if (!token) throw new Error("App session token was empty");
  } catch (caught) {
    const message = errorMessage(caught);
    return Object.fromEntries(apis.map(api => [api, { status: "error", error: message }]));
  }
  const entries = await Promise.all(
    apis.map(async (api): Promise<[string, LiteSourceState]> => [
      api,
      await fetchOneSource(app.id, token, api, loader),
    ]),
  );
  return Object.fromEntries(entries);
}
