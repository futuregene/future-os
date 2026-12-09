import type { FusionStep } from "@future-os/thread-projection";
import { describe, expect, it, vi } from "vitest";
import { readFusion, readFusionStep } from "./queries";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("../tauri/invoke", () => ({ invokeCommand: mocks.invoke }));

function page(over: Partial<FusionStep> = {}): FusionStep {
  return {
    id: "s1",
    phase: "analyzing",
    model: "future/deepseek-flash",
    participant: "P1",
    attempt: 0,
    input: "",
    status: "completed",
    output: "",
    session_id: "",
    agent_run_id: "",
    started_at: 0,
    usage: null,
    transcript: "",
    next_offset: 0,
    total_bytes: 0,
    ...over,
  };
}

describe("readFusion", () => {
  it("decodes a JSON body a remote host returned", async () => {
    const resolver = vi.fn(async () => JSON.stringify({ steps: [{ id: "s1" }] }));
    await expect(readFusion<{ steps: { id: string }[] }>({ runId: "r1", toolCallId: "t1" }, resolver)).resolves.toEqual({ steps: [{ id: "s1" }] });
    expect(resolver).toHaveBeenCalledWith({ runId: "r1", toolCallId: "t1", fusion: true });
  });

  it("asks this host through the IPC command when no resolver is given", async () => {
    mocks.invoke.mockResolvedValue({ run: { id: "fus_1" } });
    await expect(readFusion({ runId: "r1", toolCallId: "t1" })).resolves.toEqual({ run: { id: "fus_1" } });
    expect(mocks.invoke).toHaveBeenCalledWith("get_fusion", { runId: "r1", toolCallId: "t1" });
  });

  it("reports an unresolvable remote read instead of returning the string \"null\"", async () => {
    const resolver = vi.fn(async () => null);
    await expect(readFusion({ runId: "r1", toolCallId: "t1" }, resolver)).rejects.toThrow("Fusion read unavailable");
  });
});

describe("readFusionStep", () => {
  const input = { runId: "r1", toolCallId: "t1", stepId: "s1" };

  it("reassembles a page sequence split by byte offsets", async () => {
    const resolver = vi.fn(async (request: { offset?: number }) => JSON.stringify(page({
      transcript: request.offset === 0 ? "abc" : "def",
      next_offset: request.offset === 0 ? 3 : 6,
      total_bytes: 6,
    })));
    await expect(readFusionStep(input, resolver)).resolves.toMatchObject({ transcript: "abcdef" });
    expect(resolver).toHaveBeenCalledTimes(2);
  });

  it("does not read a page once the caller aborted", async () => {
    const resolver = vi.fn(async () => JSON.stringify(page({ transcript: "abc", next_offset: 3, total_bytes: 3 })));
    const controller = new AbortController();
    controller.abort();
    await expect(readFusionStep(input, resolver, controller.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(resolver, "an aborted read asks the host for nothing").not.toHaveBeenCalled();
  });

  it("drops a page that arrived after the caller aborted", async () => {
    const controller = new AbortController();
    const resolver = vi.fn(async () => {
      controller.abort();
      return JSON.stringify(page({ transcript: "abc", next_offset: 3, total_bytes: 6 }));
    });
    await expect(readFusionStep(input, resolver, controller.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(resolver).toHaveBeenCalledTimes(1);
  });

  it("refuses a cursor that is not a byte offset within the report", async () => {
    for (const next of [-1, Number.MAX_SAFE_INTEGER + 2, 7]) {
      const resolver = vi.fn(async () => JSON.stringify(page({ transcript: "abc", next_offset: next, total_bytes: 6 })));
      await expect(readFusionStep(input, resolver), `next_offset ${next}`).rejects.toThrow("Invalid discussion report cursor");
    }
  });

  it("refuses a page that did not advance, so the loop cannot spin", async () => {
    const resolver = vi.fn(async () => JSON.stringify(page({ transcript: "abc", next_offset: 0, total_bytes: 6 })));
    await expect(readFusionStep(input, resolver)).rejects.toThrow("Discussion report cursor did not advance");
    expect(resolver).toHaveBeenCalledTimes(1);
  });
});
