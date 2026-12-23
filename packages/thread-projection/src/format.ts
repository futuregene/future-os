import type { AgentMessage } from "./model";

export type RunStatus = "queued" | "running" | "waiting_approval" | "completed" | "failed" | "cancelled";

export function matchesSettledRun(status: RunStatus) {
  return status === "completed" || status === "failed" || status === "cancelled";
}

/**
 * Nearest user message at or before `atOrBeforeIndex`, scanning backward. Used to
 * find the exchange that produced a given assistant reply (retry/continue recovery).
 */
export function previousUserMessageBefore(messages: AgentMessage[], atOrBeforeIndex: number): AgentMessage | null {
  for (let index = atOrBeforeIndex; index >= 0; index -= 1) {
    const message = messages[index];
    if (message?.role === "user" && !message.persistentAutoRound)
      return message;
  }
  return null;
}

export interface FriendlyAgentError {
  key: string;
  params?: Record<string, unknown>;
}

/**
 * Whether a raw run error says the run was *cancelled* rather than broken.
 *
 * The Agent labels a run somebody stopped with this code. A client that owned
 * the prompt but not the stop once settled such a run as `failed` (a phone's
 * stop button left the desktop reporting "模型服务异常 / 请稍后重试"), and those
 * rows are still in the databases — so a reader that meets one must still draw
 * the stopped reply, not a model failure. Rows written since record
 * `cancelled` directly and never reach here.
 */
export function isCancelledRunError(raw?: string | null): boolean {
  return /^\[RUN_CANCELLED\]/i.test(raw?.trim() ?? "");
}

/**
 * Pull a human-readable detail out of a raw agent/API error blob: prefer the
 * provider's own `message` field when the error embeds a JSON body, and drop
 * the diagnostic tail ("Request: N messages, N KB.") which is noise for users.
 */
function agentErrorDetail(raw: string): string {
  const embedded = /"message"\s*:\s*"((?:[^"\\]|\\.)*)"/.exec(raw);
  let detail = raw;
  if (embedded) {
    try {
      detail = JSON.parse(`"${embedded[1]}"`) as string;
    }
    catch {
      detail = embedded[1]!;
    }
  }
  // Strip the diagnostic tail ("Request: 2 messages, 16 KB."). The regex avoids
  // `\s*…$`-style backtracking (CodeQL flags it as a potential ReDoS on long
  // input) — match the fixed prefix, then require only trailing whitespace
  // after it before trimming.
  const tail = /Request:\s*\d+\s+messages?,\s*[\d.]+\s*[KM]B\.?/i.exec(detail);
  if (tail) {
    const afterTail = detail.slice((tail.index ?? 0) + tail[0].length);
    if (!/\S/.test(afterTail)) detail = detail.slice(0, tail.index).trimEnd();
  }
  return capDetail(detail);
}

function capDetail(detail: string): string {
  const MAX_DETAIL = 300;
  const trimmed = detail.trim();
  return trimmed.length > MAX_DETAIL ? `${trimmed.slice(0, MAX_DETAIL)}…` : trimmed;
}

/**
 * Reduce a transport failure to "host: cause". The HTTP client wraps its own
 * chain around the part that matters — `error sending request for url
 * (https://host/v1/chat/completions): client error (Connect): tls handshake
 * eof` — and neither the path nor the layer names help somebody deciding
 * whether their endpoint or their network is at fault.
 */
function connectionErrorDetail(raw: string): string {
  const endpoint = /for url \(([^)\s]+)\)/.exec(raw)?.[1];
  const cause = /client error \([^)]*\):\s*(.+)$/i.exec(raw)?.[1];
  if (!endpoint || !cause)
    return agentErrorDetail(raw);
  const host = /^[a-z]+:\/\/([^/?#]+)/i.exec(endpoint)?.[1] ?? endpoint;
  return capDetail(`${host}: ${cause}`);
}

/**
 * Classify a raw agent/run error into a user-facing i18n key. Pure (no i18n
 * dependency) so it stays unit-testable; callers translate the returned key.
 * Raw provider errors are developer-oriented dumps ("API request failed (HTTP
 * 402). {\"error\":{…}} Request: 2 messages, 16 KB.") — map the known cases to
 * actionable guidance and clean up the rest.
 */
export function classifyAgentError(raw: string): FriendlyAgentError {
  const message = raw.trim();
  if (!message)
    return { key: "agent:failure.unknown" };
  // Only a genuine gRPC connection failure (prefixed by the Tauri bridge)
  // warrants the "check the agent is running" guidance. Other errors — e.g. the
  // model API rejecting the request (quota / tenant permission) — are run
  // failures, not connectivity problems, and mislabeling them as "connection failure" sends
  // users to debug the wrong thing.
  if (/\[AGENT_INTERRUPTED\]|Unable to (?:connect to|send prompt to) Future Agent|Future Agent (?:event stream|response timed out|run ended|run no longer active|rejected the prompt)|prompt acknowledgement omitted/i.test(message))
    return { key: "agent:failure.agentInterrupted" };
  // A restart is not a model failure. Startup convergence settles the run the
  // app was in the middle of as `cancelled`/`interrupted` with exactly this
  // sentence, and the reply can be picked up with Continue — so it must not be
  // titled "the model service failed" (that sends the user to retry the model
  // or the network when neither was at fault).
  if (/interrupted by application restart|interrupted because future agent restarted/i.test(message))
    return { key: "agent:failure.runInterrupted" };
  if (message.includes("[CTX_LIMIT]"))
    return { key: "agent:failure.contextLimit" };

  const lower = message.toLowerCase();
  const status = /\(HTTP (\d{3})\)/.exec(message)?.[1];
  if (status === "402"
    || lower.includes("insufficient credit")
    || lower.includes("balance exhausted")
    || lower.includes("insufficient_quota")) {
    return { key: "agent:failure.insufficientCredit" };
  }
  if (status === "401"
    || status === "403"
    || lower.includes("invalid api key")
    || lower.includes("authentication failed")) {
    return { key: "agent:failure.auth" };
  }
  if (status === "429" || lower.includes("rate limit") || lower.includes("too many requests"))
    return { key: "agent:failure.rateLimited" };
  if (status?.startsWith("5")) {
    // A gateway that answers 5xx while naming an unreachable upstream is
    // reporting that *its* link to the model provider failed — not this
    // device's network or the request — so it gets its own wording instead of
    // the generic "temporarily unavailable" copy that sends users to check
    // their own connection.
    if (/upstream_request_failed|upstream_error|failed to reach the upstream model provider|upstream (?:model )?provider (?:is )?(?:unreachable|unavailable)/i.test(message))
      return { key: "agent:failure.upstreamUnavailable", params: { status } };
    return { key: "agent:failure.serverError", params: { status } };
  }
  // A 400 means the provider refused *this request* — an unknown model id, an
  // unsupported parameter, a rejected tool schema. Only the provider's own
  // message says what to change, and "try again later" is actively misleading
  // (resending the same request cannot succeed), so it reaches the user as-is.
  // Context-limit 400s are the agent's own `[CTX_LIMIT]` case and are handled
  // above with compaction guidance instead.
  if (status === "400")
    return { key: "agent:failure.badRequest", params: { message: agentErrorDetail(message) } };
  // The content-idle watchdog fires when a stream delivered no reasoning or
  // text for its whole deadline — an upstream stall, or a connection that
  // died while the machine slept — not a local setting. Carry the seconds so
  // the copy can say what actually happened.
  const idleSeconds = /^\[RESPONSE_TIMEOUT\] idle_timeout\b.*?no reasoning or text for (\d+) seconds/i.exec(message)?.[1];
  if (idleSeconds)
    return { key: "agent:failure.upstreamIdleTimeout", params: { seconds: idleSeconds } };
  const reasonKeys: Record<string, string> = {
    RESPONSE_UNCONFIRMED: "responseUnconfirmed",
    RESPONSE_TIMEOUT: "responseTimeout",
    OUTPUT_LIMIT: "outputLimit",
    MODEL_CONTENT_FILTER: "contentFilter",
    MODEL_PAUSED: "modelPaused",
    PROVIDER_CANCELLED: "providerCancelled",
    SOFTWARE_ERROR: "softwareError",
  };
  const reasonCode = /^\[([A-Z_]+)\]/.exec(message)?.[1];
  if (reasonCode && reasonKeys[reasonCode])
    return { key: `agent:failure.${reasonKeys[reasonCode]}` };
  if (/session persistence failed|failed to persist|database is locked|database disk image is malformed/i.test(message))
    return { key: "agent:failure.softwareError" };
  if (/\[UPSTREAM_DISCONNECTED\]|error decoding response body|error reading a body|connection reset by peer/i.test(message))
    return { key: "agent:failure.upstreamDisconnected" };
  if (/unexpected eof|response ended before a clean terminal|stream was truncated/i.test(message))
    return { key: "agent:failure.responseUnconfirmed" };
  if (/\[MODEL_RESPONSE_ERROR\]|invalid provider stream|invalid provider response|response ended before a clean terminal|stream was truncated/i.test(message))
    return { key: "agent:failure.modelResponseError" };
  if (/timed out|timeout|etimedout|econnreset|econnrefused|enotfound|network error|fetch failed/i.test(message))
    return { key: "agent:failure.network", params: { message: connectionErrorDetail(message) } };
  // The client's own transport wording: the endpoint was never reached, so no
  // status and no provider message exist. Recognised separately from the short
  // codes above because it already names the endpoint and the failure inside it
  // ("error sending request for url (https://host/…): client error (Connect):
  // tls handshake eof"), which is the whole diagnosis the user is missing.
  if (/error sending request|client error \(connect|certificate|dns error|failed to lookup address|connection refused|tls handshake/i.test(message))
    return { key: "agent:failure.network", params: { message: connectionErrorDetail(message) } };
  return { key: "agent:failure.run", params: { message: agentErrorDetail(message) } };
}
