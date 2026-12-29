import { describe, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import { councilError, councilRequest } from "./client";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: invoke }));

describe("council transport", () => {
  it("never substitutes the local device for an unknown pairing", async () => {
    await expect(councilRequest("remote", undefined, { op: "status" })).rejects.toThrow("COUNCIL_FORBIDDEN");
    expect(invoke).not.toHaveBeenCalled();
  });

  it("requires a real scope and complete component collections, not just an enabled flag", async () => {
    const host = exampleCouncil("local", true);
    for (const result of [null, {}, { ...host, scopeId: null }, { ...host, policy: null }, { ...host, models: null }]) {
      invoke.mockResolvedValueOnce(result);
      await expect(councilRequest("", undefined, { op: "snapshot", scopeId: host.scopeId })).rejects.toThrow(/COUNCIL_(?:SCOPE|UNAVAILABLE)/);
    }
  });

  it("treats malformed or oversized optional brief keys as unknown", async () => {
    const host = exampleCouncil("local", true);
    for (const briefKeys of [null, {}, ["ok", 1], [""], Array.from({ length: 161 }).fill("key")]) {
      invoke.mockResolvedValueOnce({ ...host, briefKeys });
      const result = await councilRequest("", undefined, { op: "status" });
      expect(result.briefKeys).toBeUndefined();
      expect(result.enabled).toBe(true);
    }
  });

  it("maps known refusal codes to localized recovery guidance and never prints arbitrary server details", () => {
    for (const [code, message] of Object.entries({ AGENT_UNAVAILABLE: "agentOffline", MODEL_UNAVAILABLE: "modelError", BAD_REQUEST: "invalid", TRIAL_BLOCKED: "blocked", AUTH_REQUIRED: "access", CONFLICT: "conflict", OTHER: "unconfirmed" }))
      expect(councilError(new Error(`COUNCIL_${code} (private)`))).toBe(message);
  });
});
