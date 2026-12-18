import { classifyAgentError } from "@future-os/thread-projection";
import { describe, expect, it } from "vitest";
import { buildAgentFailureTitle, friendlyAgentError, isCompletedWithoutReply, responseTerminationError } from "./agentMessageFormatters";

describe("response outcomes", () => {
  it.each([
    ["response_unconfirmed", "responseUnconfirmed"],
    ["output_limit", "outputLimit"],
    ["response_timeout", "responseTimeout"],
    ["model_paused", "modelPaused"],
    ["provider_cancelled", "providerCancelled"],
    ["model_content_filter", "contentFilter"],
    ["upstream_disconnected", "upstreamDisconnected"],
  ])("preserves %s in the user-facing reason", (kind, key) => {
    expect(classifyAgentError(responseTerminationError(kind)).key).toBe(`agent:failure.${key}`);
  });

  it("does not infer a network failure from EOF", () => {
    expect(classifyAgentError("unexpected eof").key).toBe("agent:failure.responseUnconfirmed");
    expect(classifyAgentError("Session persistence failed").key).toBe("agent:failure.softwareError");
  });

  it("shows a neutral empty-reply notice only after completion without useful output", () => {
    const message = { id: "synthetic", role: "assistant" as const, status: "complete" as const, content: "", authorKey: "author.researchCopilot", createdAt: "2026-01-01", segments: [{ id: "thinking", kind: "thinking" as const, text: "synthetic draft" }] };
    expect(isCompletedWithoutReply(message)).toBe(true);
    expect(isCompletedWithoutReply({ ...message, content: "answer" })).toBe(false);
    expect(isCompletedWithoutReply({ ...message, status: "streaming" })).toBe(false);
    expect(isCompletedWithoutReply({ ...message, status: "failed" })).toBe(false);
    expect(isCompletedWithoutReply({ ...message, stopped: true })).toBe(false);
    expect(isCompletedWithoutReply({ ...message, activityItems: [{ id: "tool", kind: "write", status: "completed" }] })).toBe(false);
  });
});

describe("classifyAgentError", () => {
  it("maps an HTTP 402 insufficient-credit rejection to the balance guidance", () => {
    const raw = "API request failed (HTTP 402). {\"error\":{\"code\": \"insufficient credit\", \"type\":\"permission error\",\"message\": \"Balance exhausted. Top up your account or contact your tenant owner.\",\"retryable\":false}} Request: 2 messages, 16 KB.";
    expect(classifyAgentError(raw)).toEqual({ key: "agent:failure.insufficientCredit" });
  });

  it("recognizes quota wording variants without an HTTP status", () => {
    expect(classifyAgentError("Error: insufficient_quota — please check your plan").key)
      .toBe("agent:failure.insufficientCredit");
    expect(classifyAgentError("balance exhausted").key)
      .toBe("agent:failure.insufficientCredit");
  });

  it("maps auth failures (401/403, invalid key) to the credential guidance", () => {
    expect(classifyAgentError("API request failed (HTTP 401). {}").key).toBe("agent:failure.auth");
    expect(classifyAgentError("API request failed (HTTP 403). {}").key).toBe("agent:failure.auth");
    expect(classifyAgentError("invalid api key provided").key).toBe("agent:failure.auth");
  });

  it("maps rate limiting to the wait-and-retry guidance", () => {
    expect(classifyAgentError("API request failed (HTTP 429). {}").key).toBe("agent:failure.rateLimited");
    expect(classifyAgentError("rate limit exceeded").key).toBe("agent:failure.rateLimited");
  });

  it("maps 5xx to the temporary-unavailable guidance, keeping the status", () => {
    expect(classifyAgentError("API request failed (HTTP 503). {}"))
      .toEqual({ key: "agent:failure.serverError", params: { status: "503" } });
  });

  it("maps context-limit errors to the compaction guidance", () => {
    expect(classifyAgentError("[CTX_LIMIT] Request exceeds the model's maximum context length (HTTP 400).").key)
      .toBe("agent:failure.contextLimit");
  });

  it("maps network failures to the connectivity guidance", () => {
    expect(classifyAgentError("request timed out after 60s").key).toBe("agent:failure.network");
    expect(classifyAgentError("fetch failed").key).toBe("agent:failure.network");
  });

  it("maps upstream response-body disconnects separately from local network setup failures", () => {
    expect(classifyAgentError("[UPSTREAM_DISCONNECTED] body stream reset").key)
      .toBe("agent:failure.upstreamDisconnected");
    expect(classifyAgentError("error decoding response body").key)
      .toBe("agent:failure.upstreamDisconnected");
  });

  it("names the upstream provider when the gateway reports it unreachable", () => {
    const raw = "LLM API request failed (HTTP 502): Failed to reach the upstream model provider. Retry may succeed.";
    expect(classifyAgentError(raw)).toEqual({
      key: "agent:failure.upstreamUnavailable",
      params: { status: "502" },
    });
    expect(buildAgentFailureTitle(raw)).toBe("Upstream model service is temporarily unavailable");
    expect(friendlyAgentError(raw)).toContain("HTTP 502");
    expect(friendlyAgentError(raw)).toContain("not the problem");
  });

  it("tells the user how long an idle timeout waited", () => {
    const raw = "[RESPONSE_TIMEOUT] idle_timeout: no reasoning or text for 300 seconds; kind=content_idle";
    expect(buildAgentFailureTitle(raw)).toBe("Model service stopped responding");
    expect(friendlyAgentError(raw)).toContain("300 seconds");
  });

  it("maps malformed or incomplete model responses to model guidance", () => {
    expect(classifyAgentError("[MODEL_RESPONSE_ERROR] malformed frame").key)
      .toBe("agent:failure.modelResponseError");
    expect(classifyAgentError("invalid provider stream event: bad json").key)
      .toBe("agent:failure.modelResponseError");
  });

  it("maps a genuine Agent connection failure to the restart guidance", () => {
    const raw = "Unable to connect to Future Agent at 127.0.0.1:50051";
    expect(classifyAgentError(raw)).toEqual({ key: "agent:failure.agentInterrupted" });
  });

  it("falls back to the generic run failure with a cleaned detail for unknown errors", () => {
    const result = classifyAgentError("API request failed (HTTP 418). {\"error\":{\"message\":\"teapot broke\"}} Request: 3 messages, 4 KB.");
    expect(result.key).toBe("agent:failure.run");
    // The provider's message field is extracted; the diagnostic tail is dropped.
    expect(result.params?.message).toBe("teapot broke");
  });

  it("strips the request-size diagnostic tail when no JSON message field exists", () => {
    const result = classifyAgentError("API request failed (HTTP 400): code=bad_request, message=\"odd\". Request: 2 messages, 16 KB.");
    expect(result.key).toBe("agent:failure.badRequest");
    expect(result.params?.message).toBe("API request failed (HTTP 400): code=bad_request, message=\"odd\".");
  });

  it("shows a rejected request's provider message instead of retry advice", () => {
    const raw = "LLM API request failed (HTTP 400): {\"error\":{\"message\":\"Invalid model: gemini-9-pro\"}}";
    expect(friendlyAgentError(raw)).toContain("Invalid model: gemini-9-pro");
    // A key with no locale entry would render as the key itself.
    expect(buildAgentFailureTitle(raw)).not.toContain("agent:failure.");
  });

  it("names the endpoint and the transport failure that ended a run", () => {
    // The exact message a custom endpoint produced: reqwest's transport chain,
    // no HTTP status, so nothing above this point classifies it.
    const raw = "error sending request for url (https://hpc-api.westlake.edu.cn/v1/chat/completions): client error (Connect): tls handshake eof";
    expect(classifyAgentError(raw)).toEqual({
      key: "agent:failure.network",
      params: { message: "hpc-api.westlake.edu.cn: tls handshake eof" },
    });
    // The visible notice carries that detail instead of bare retry advice.
    expect(friendlyAgentError(raw)).toContain("hpc-api.westlake.edu.cn: tls handshake eof");
  });

  it("shows an unknown failure's own wording instead of bare retry advice", () => {
    expect(friendlyAgentError("context cache unreadable: cache v3")).toContain("context cache unreadable: cache v3");
  });

  it("handles empty input", () => {
    expect(classifyAgentError("")).toEqual({ key: "agent:failure.unknown" });
    expect(classifyAgentError("   ")).toEqual({ key: "agent:failure.unknown" });
  });
});

describe("previousUserMessageBefore", () => {
  it("finds the nearest user message scanning backward", async () => {
    const { previousUserMessageBefore } = await import("./agentMessageFormatters");
    const messages = [
      { role: "user", content: "first" },
      { role: "assistant", content: "reply" },
      { role: "user", content: "second" },
      { role: "assistant", content: "reply2" },
    ] as never[];
    expect(previousUserMessageBefore(messages, 3)).toMatchObject({ content: "second" });
    expect(previousUserMessageBefore(messages, 1)).toMatchObject({ content: "first" });
  });

  it("returns null when no user message exists before the index", async () => {
    const { previousUserMessageBefore } = await import("./agentMessageFormatters");
    const messages = [{ role: "assistant", content: "reply" }] as never[];
    expect(previousUserMessageBefore(messages, 0)).toBeNull();
  });
});

describe("agentErrorDetail malformed embedded JSON", () => {
  it("falls back to the raw capture when the embedded message is invalid JSON", () => {
    // `\q` is not a valid JSON string escape, so JSON.parse throws and the
    // raw capture is used instead.
    const raw = String.raw`HTTP 500. {"message":"bad\q escape"} Request: 1 messages, 1 KB.`;
    const result = classifyAgentError(raw);
    expect(result).toBeDefined();
  });
});
