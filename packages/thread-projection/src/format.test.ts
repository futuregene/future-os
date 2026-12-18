import { describe, expect, it } from "vitest";
import { classifyAgentError, isCancelledRunError, matchesSettledRun, previousUserMessageBefore } from "./format";
import type { AgentMessage } from "./model";

function message(role: AgentMessage["role"], id: string): AgentMessage {
  return { authorKey: "author.you", content: "", createdAt: "2026-01-01T00:00:00.000Z", id, role };
}

describe("matchesSettledRun", () => {
  it.each([
    ["completed", true],
    ["failed", true],
    ["cancelled", true],
    ["queued", false],
    ["running", false],
    ["waiting_approval", false],
  ] as const)("%s → %s", (status, expected) => {
    expect(matchesSettledRun(status)).toBe(expected);
  });
});

describe("previousUserMessageBefore", () => {
  const messages = [message("user", "u1"), message("assistant", "a1"), message("user", "u2"), message("assistant", "a2")];

  it("scans backward from the given index", () => {
    expect(previousUserMessageBefore(messages, 1)?.id).toBe("u1");
    expect(previousUserMessageBefore(messages, 2)?.id).toBe("u2");
    expect(previousUserMessageBefore(messages, 3)?.id).toBe("u2");
  });

  it("returns null when no user message precedes the index", () => {
    expect(previousUserMessageBefore([message("assistant", "a1")], 0)).toBeNull();
    expect(previousUserMessageBefore(messages, -1)).toBeNull();
    expect(previousUserMessageBefore([], 0)).toBeNull();
    // An out-of-range index reads past the end, skips the holes and keeps
    // scanning backward to the last real user message.
    expect(previousUserMessageBefore(messages, 99)?.id).toBe("u2");
  });
});

describe("isCancelledRunError", () => {
  it("recognises the Agent's cancellation code and nothing else", () => {
    expect(isCancelledRunError("[RUN_CANCELLED] run was cancelled before it answered")).toBe(true);
    expect(isCancelledRunError("  [run_cancelled] lowercase  ")).toBe(true);
    // A provider that cancelled *generation* is a model failure, not a stop.
    expect(isCancelledRunError("[PROVIDER_CANCELLED] provider cancelled generation")).toBe(false);
    expect(isCancelledRunError("[UPSTREAM_DISCONNECTED] response interrupted")).toBe(false);
    expect(isCancelledRunError("terminated by user")).toBe(false);
    expect(isCancelledRunError("")).toBe(false);
    expect(isCancelledRunError(undefined)).toBe(false);
  });
});

describe("classifyAgentError", () => {
  it.each<[string, string]>([
    ["", "agent:failure.unknown"],
    ["   ", "agent:failure.unknown"],
    ["[AGENT_INTERRUPTED] stream closed", "agent:failure.agentInterrupted"],
    ["Unable to connect to Future Agent", "agent:failure.agentInterrupted"],
    ["Unable to send prompt to Future Agent", "agent:failure.agentInterrupted"],
    ["Future Agent event stream", "agent:failure.agentInterrupted"],
    ["Future Agent response timed out", "agent:failure.agentInterrupted"],
    ["Future Agent run ended unexpectedly", "agent:failure.agentInterrupted"],
    ["Future Agent run no longer active", "agent:failure.agentInterrupted"],
    ["Future Agent rejected the prompt", "agent:failure.agentInterrupted"],
    ["prompt acknowledgement omitted", "agent:failure.agentInterrupted"],
    // The row a restart leaves behind (startup convergence / Agent
    // reconciliation): interrupted, not a model fault, and resumable.
    ["Interrupted by application restart.", "agent:failure.runInterrupted"],
    ["Interrupted because Future Agent restarted.", "agent:failure.runInterrupted"],
    ["[CTX_LIMIT] conversation too long", "agent:failure.contextLimit"],
    ["API request failed (HTTP 402).", "agent:failure.insufficientCredit"],
    ["Insufficient credit for this model", "agent:failure.insufficientCredit"],
    ["balance exhausted", "agent:failure.insufficientCredit"],
    ["insufficient_quota reached", "agent:failure.insufficientCredit"],
    ["API request failed (HTTP 401).", "agent:failure.auth"],
    ["API request failed (HTTP 403).", "agent:failure.auth"],
    ["invalid api key", "agent:failure.auth"],
    ["authentication failed", "agent:failure.auth"],
    ["API request failed (HTTP 429).", "agent:failure.rateLimited"],
    ["rate limit exceeded", "agent:failure.rateLimited"],
    ["too many requests", "agent:failure.rateLimited"],
    ["[RESPONSE_UNCONFIRMED] no terminal event", "agent:failure.responseUnconfirmed"],
    ["[RESPONSE_TIMEOUT] gave up waiting", "agent:failure.responseTimeout"],
    ["[OUTPUT_LIMIT] stop reason length", "agent:failure.outputLimit"],
    ["[MODEL_CONTENT_FILTER] blocked", "agent:failure.contentFilter"],
    ["[MODEL_PAUSED] paused", "agent:failure.modelPaused"],
    ["[PROVIDER_CANCELLED] upstream cancelled", "agent:failure.providerCancelled"],
    ["[SOFTWARE_ERROR] bug", "agent:failure.softwareError"],
    ["session persistence failed", "agent:failure.softwareError"],
    ["failed to persist the turn", "agent:failure.softwareError"],
    ["database is locked", "agent:failure.softwareError"],
    ["database disk image is malformed", "agent:failure.softwareError"],
    ["[UPSTREAM_DISCONNECTED] socket closed", "agent:failure.upstreamDisconnected"],
    ["error decoding response body", "agent:failure.upstreamDisconnected"],
    ["error reading a body", "agent:failure.upstreamDisconnected"],
    ["connection reset by peer", "agent:failure.upstreamDisconnected"],
    ["unexpected eof while reading", "agent:failure.responseUnconfirmed"],
    ["response ended before a clean terminal event", "agent:failure.responseUnconfirmed"],
    ["stream was truncated", "agent:failure.responseUnconfirmed"],
    ["[MODEL_RESPONSE_ERROR] bad json", "agent:failure.modelResponseError"],
    ["invalid provider stream", "agent:failure.modelResponseError"],
    ["invalid provider response", "agent:failure.modelResponseError"],
    ["timed out waiting", "agent:failure.network"],
    ["request timeout", "agent:failure.network"],
    ["ETIMEDOUT", "agent:failure.network"],
    ["ECONNRESET", "agent:failure.network"],
    ["ECONNREFUSED", "agent:failure.network"],
    ["ENOTFOUND", "agent:failure.network"],
    ["network error", "agent:failure.network"],
    ["fetch failed", "agent:failure.network"],
  ])("classifies %j as %s", (raw, key) => {
    expect(classifyAgentError(raw).key).toBe(key);
  });

  it("maps 5xx statuses with the status in the params", () => {
    expect(classifyAgentError("API request failed (HTTP 503).")).toEqual({
      key: "agent:failure.serverError",
      params: { status: "503" },
    });
  });

  it("separates a gateway's unreachable-upstream 5xx from its own failures", () => {
    const raw = "LLM API request failed (HTTP 502): Failed to reach the upstream model provider. Retry may succeed.";
    expect(classifyAgentError(raw)).toEqual({
      key: "agent:failure.upstreamUnavailable",
      params: { status: "502" },
    });
    expect(classifyAgentError('LLM API request failed (HTTP 503): {"error":{"code":"upstream_request_failed","type":"upstream_error"}}')).toEqual({
      key: "agent:failure.upstreamUnavailable",
      params: { status: "503" },
    });
    // A 5xx that does not blame the upstream keeps the generic service copy.
    expect(classifyAgentError("API request failed (HTTP 502). Bad gateway").key).toBe("agent:failure.serverError");
  });

  it("names a content-idle timeout with its deadline in seconds", () => {
    const raw = "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for 300 seconds; kind=content_idle, chunks=295, bytes=81546";
    expect(classifyAgentError(raw)).toEqual({
      key: "agent:failure.upstreamIdleTimeout",
      params: { seconds: "300" },
    });
    // A timeout without the watchdog's wording keeps the generic copy.
    expect(classifyAgentError("[RESPONSE_TIMEOUT] gave up waiting").key).toBe("agent:failure.responseTimeout");
  });

  it("carries the provider's own wording for a rejected (HTTP 400) request", () => {
    // Retrying cannot fix a request the provider refused, so the detail is the
    // only actionable part — it must reach the user, with the diagnostic tail
    // and JSON envelope stripped off around it.
    expect(classifyAgentError(
      'LLM API request failed (HTTP 400): {"error":{"message":"Invalid model: gemini-9-pro"}} Request: 2 messages, 16 KB.',
    )).toEqual({
      key: "agent:failure.badRequest",
      params: { message: "Invalid model: gemini-9-pro" },
    });
  });

  it("keeps a context-limit 400 on the compaction guidance", () => {
    expect(classifyAgentError("[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400)."))
      .toEqual({ key: "agent:failure.contextLimit" });
  });

  it("leaves an unmapped reason code to the generic run failure", () => {
    expect(classifyAgentError("[NOT_A_CODE] something").key).toBe("agent:failure.run");
  });

  it("carries the endpoint and cause of a transport failure", () => {
    // The client's own wording when the endpoint is never reached: no HTTP
    // status exists, so without this the run fell through to the generic
    // failure whose copy hid both the host and the reason.
    expect(classifyAgentError(
      "error sending request for url (https://hpc-api.westlake.edu.cn/v1/chat/completions): client error (Connect): tls handshake eof",
    )).toEqual({
      key: "agent:failure.network",
      params: { message: "hpc-api.westlake.edu.cn: tls handshake eof" },
    });
    // A bare connect failure has no endpoint to name, so its own text is kept.
    expect(classifyAgentError("connection refused")).toEqual({
      key: "agent:failure.network",
      params: { message: "connection refused" },
    });
  });

  it("extracts an embedded provider message and drops the diagnostic tail", () => {
    expect(classifyAgentError('boom. {"error":{"message":"Invalid model id"}} Request: 2 messages, 16 KB.')).toEqual({
      key: "agent:failure.run",
      params: { message: "Invalid model id" },
    });
  });

  it("unescapes the embedded message and falls back when it is not valid JSON", () => {
    expect(classifyAgentError(String.raw`bad {"message":"a\"b"}`).params).toEqual({ message: String.raw`a"b` });
    // `\q` is not a legal JSON escape: the raw capture is kept instead.
    expect(classifyAgentError(String.raw`bad {"message":"a\q"}`).params).toEqual({ message: String.raw`a\q` });
  });

  it("keeps text that follows a diagnostic tail", () => {
    expect(classifyAgentError("first Request: 3 messages, 1.5 MB. second").params).toEqual({
      message: "first Request: 3 messages, 1.5 MB. second",
    });
  });

  it("strips a trailing diagnostic tail from the detail", () => {
    expect(classifyAgentError("oops, the model failed Request: 2 messages, 16 KB.").params).toEqual({
      message: "oops, the model failed",
    });
  });

  it("keeps the tail when it is not trailing whitespace-terminated text", () => {
    expect(classifyAgentError("oops Request: 1 message, 2 KB.x").params).toEqual({
      message: "oops Request: 1 message, 2 KB.x",
    });
  });
  it("truncates a very long detail to 300 characters plus an ellipsis", () => {
    const detail = classifyAgentError("z".repeat(400)).params?.message as string;
    expect(detail).toHaveLength(301);
    expect(detail.endsWith("…")).toBe(true);
    expect(detail.slice(0, 300)).toBe("z".repeat(300));
  });
});
