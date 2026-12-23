import type { AppSummary } from "./appsClient";
import type { LiteSourceResults, LiteSourceState } from "./liteData";
import { openRemoteApp, renewRemoteAppToken, requestRemoteAppHttp } from "../remote-peer/remotePeerClient";
import { liteResponseState, liteSources } from "./liteData";

/**
 * Reading a remote lite app's `source` routes through the paired host's app
 * lane.
 *
 * The app runtime lives on the host's loopback port, so the desktop cannot
 * fetch it directly. It mints the same per-app session token the host's HTML
 * bundle uses (`renew_app_token`, falling back to `open_app` on hosts without
 * token renewal) and proxied each GET through `app_http`. Static lite apps
 * have no routes, so no session is minted and the host runtime stays idle.
 */

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Decode the host's URL-safe unpadded base64 response body as UTF-8. */
function decodeRemoteBody(body: string): string | null {
  try {
    let standard = body.trim().replace(/-/g, "+").replace(/_/g, "/");
    while (standard.length % 4 !== 0)
      standard += "=";
    const binary = atob(standard);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1)
      bytes[index] = binary.charCodeAt(index);
    return new TextDecoder().decode(bytes);
  }
  catch {
    return null;
  }
}

async function mintRemoteSessionToken(
  desktopId: string,
  appId: string,
  theme: "dark" | "light",
): Promise<string> {
  try {
    const token = await renewRemoteAppToken(desktopId, appId);
    if (typeof token === "string" && token)
      return token;
  }
  catch {
    // Older hosts do not know `renew_app_token`; fall back to the bundle.
  }
  const bundle = await openRemoteApp(desktopId, appId, theme);
  if (!bundle.token)
    throw new Error("remote app session had no token");
  return bundle.token;
}

async function fetchOneRemoteSource(
  desktopId: string,
  appId: string,
  token: string,
  api: string,
): Promise<LiteSourceState> {
  try {
    const response = await requestRemoteAppHttp(desktopId, appId, token, {
      method: "GET",
      path: api,
    });
    const text = decodeRemoteBody(response.body);
    if (text === null)
      return { status: "error", error: "Remote app response was not valid base64" };
    const ok = response.status >= 200 && response.status < 300;
    return liteResponseState(ok, response.status, text);
  }
  catch (caught) {
    return { status: "error", error: errorMessage(caught) };
  }
}

/**
 * Fetch every route a remote lite app's components need. A session failure
 * marks all sources failed; one failed route leaves the others usable, just
 * like the local loader.
 */
export async function fetchRemoteLiteSources(
  desktopId: string,
  app: AppSummary,
  theme: "dark" | "light",
): Promise<LiteSourceResults> {
  const apis = liteSources(app.lite);
  if (apis.length === 0)
    return {};
  let token: string;
  try {
    token = await mintRemoteSessionToken(desktopId, app.id, theme);
  }
  catch (caught) {
    const message = errorMessage(caught);
    return Object.fromEntries(apis.map(api => [api, { status: "error", error: message }]));
  }
  const entries = await Promise.all(
    apis.map(async (api): Promise<[string, LiteSourceState]> => [
      api,
      await fetchOneRemoteSource(desktopId, app.id, token, api),
    ]),
  );
  return Object.fromEntries(entries);
}
