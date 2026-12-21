import type { StoredRun, StoredRunEvent } from "../../../desktop/src/integrations/storage/threadStore";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const storage = vi.hoisted(() => ({
  getRun: vi.fn(),
  getSessionEntriesPage: vi.fn(),
  listRuns: vi.fn(),
  listRunEvents: vi.fn(),
  listRunEventsSince: vi.fn(),
  listRunEventsBulk: vi.fn(),
  storedTimeToIso: (value: number) => new Date(value).toISOString(),
}));
vi.mock("../../../desktop/src/integrations/storage/threadStore", () => storage);

import { resetRunProjection } from "../../../desktop/src/features/agent/threadRunProjection";
import { loadThreadHistory } from "../../../desktop/src/features/agent/history/loadThreadHistory";

const THREAD = "T-bench";
const T0 = Date.parse("2026-06-01T00:00:00Z");
const resetIds = ["R-bench-active", "R-bench-terminal", "R-bench-range", "R-bench-late", "R-bench-abort", "R-bench-stale", "R-bench-empty"];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, reject, resolve };
}

function run(id: string, status: StoredRun["status"], patch: Partial<StoredRun> = {}): StoredRun {
  return {
    createdAt: T0,
    id,
    startedAt: T0,
    status,
    threadId: THREAD,
    updatedAt: T0,
    ...patch,
  };
}

function textEvent(runId: string, text: string, sequence = 0): StoredRunEvent {
  return {
    createdAt: T0 + sequence,
    eventType: "text_chunk",
    id: `${runId}_e${sequence}`,
    payload: JSON.stringify({ text }),
    runId,
    sequence,
  };
}

function userPage(text = "question", extra: Record<string, unknown> = {}) {
  return {
    entries: [{
      blocks: [{ kind: "text", text }],
      createdAtMs: T0,
      id: "u1",
      kind: "user",
      role: "user",
      ...extra,
    }],
    hasMore: false,
    nextOffset: 0,
  };
}

function delayed<T>(value: T, delay: number) {
  return () => new Promise<T>(resolve => setTimeout(() => resolve(value), delay));
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D3] ${JSON.stringify(payload)}`);
}

beforeEach(() => {
  vi.clearAllMocks();
  storage.getRun.mockResolvedValue(null);
  storage.getSessionEntriesPage.mockResolvedValue(userPage());
  storage.listRuns.mockResolvedValue([]);
  storage.listRunEvents.mockResolvedValue([]);
  storage.listRunEventsSince.mockResolvedValue([]);
  storage.listRunEventsBulk.mockResolvedValue([]);
});

afterEach(() => {
  vi.useRealTimers();
  for (const id of resetIds)
    resetRunProjection(id);
});

describe("D3 independent verification: overlapped history read and state consistency", () => {
  it("starts the active-run read with the page and shortens the critical path", async () => {
    vi.useFakeTimers();
    const runId = "R-bench-active";
    const active = run(runId, "running");
    const startedAt = Date.now();
    const dispatched: string[] = [];
    let completedAt = -1;

    // Controlled latencies model the serial waits the design measures:
    // page 30ms, range runs 10ms, run row read 20ms, preview 30ms.
    storage.getSessionEntriesPage.mockImplementation(() => {
      dispatched.push(`page@${Date.now() - startedAt}`);
      return new Promise(resolve => setTimeout(() => resolve(userPage()), 30));
    });
    storage.getRun.mockImplementation(() => {
      dispatched.push(`getRun@${Date.now() - startedAt}`);
      return new Promise(resolve => setTimeout(() => resolve(active), 20));
    });
    storage.listRuns.mockImplementation(() => {
      dispatched.push(`listRuns@${Date.now() - startedAt}`);
      return new Promise(resolve => setTimeout(() => resolve([active]), 10));
    });
    storage.listRunEventsSince.mockImplementation(() => {
      dispatched.push(`preview@${Date.now() - startedAt}`);
      return new Promise(resolve => setTimeout(() => resolve([textEvent(runId, "live partial")]), 30));
    });

    const loading = loadThreadHistory(THREAD, runId, T0);
    loading.then(() => {
      completedAt = Date.now() - startedAt;
    });
    // Both reads are in flight before any timer fires.
    expect(storage.getRun).toHaveBeenCalledWith(runId);
    expect(storage.getSessionEntriesPage).toHaveBeenCalledTimes(1);
    await vi.runAllTimersAsync();
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    const assistant = result.messages.find(message => message.role === "assistant");
    expect(assistant).toMatchObject({ content: "live partial", runId, status: "streaming" });
    // Historical serial critical path: page(30) -> range(10) -> run row(20) -> preview(30) = 90ms.
    const serialBaselineMs = 30 + 10 + 20 + 30;
    expect(completedAt).toBeGreaterThan(0);
    expect(completedAt).toBeLessThan(serialBaselineMs);
    expect(dispatched[0]).toMatch(/^(getRun|page)@0$/);
    expect(dispatched.some(entry => entry.startsWith("preview@40"))).toBe(true);
    metric({
      serialBaselineMs,
      observedCriticalPathMs: completedAt,
      latencyReductionPct: Number(((1 - completedAt / serialBaselineMs) * 100).toFixed(2)),
      dispatched,
    });
  });

  it("skips the end recheck and preview when the early read proves a terminal run", async () => {
    const runId = "R-bench-terminal";
    const finished = run(runId, "completed", { endedAt: T0 + 500, updatedAt: T0 + 500 });
    const page = deferred<ReturnType<typeof userPage>>();
    storage.getRun.mockResolvedValueOnce(finished);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    await Promise.resolve();
    await Promise.resolve();
    // The early terminal proof needs no second getRun once the page commits.
    page.resolve(userPage());
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.some(message => message.role === "assistant")).toBe(false);
    expect(storage.getRun).toHaveBeenCalledTimes(1);
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    metric({ terminalEarlyGetRunCalls: storage.getRun.mock.calls.length, previewCalls: 0 });
  });

  it("prefers a newer terminal range record over the early active hint", async () => {
    const runId = "R-bench-range";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const cancelled = run(runId, "cancelled", { endedAt: T0 + 900, updatedAt: T0 + 900 });
    storage.getRun.mockImplementationOnce(() => early.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRuns.mockResolvedValueOnce([cancelled]);

    const loading = loadThreadHistory(THREAD, runId, T0);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.some(message => message.status === "streaming")).toBe(false);
    expect(storage.getRun).toHaveBeenCalledTimes(1);
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    metric({ rangeTerminalGetRunCalls: storage.getRun.mock.calls.length, previewCalls: 0 });
  });

  it("ignores a late early response after a terminal range record committed", async () => {
    const runId = "R-bench-late";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const finished = run(runId, "completed", { endedAt: T0 + 800, updatedAt: T0 + 800 });
    storage.getRun.mockImplementationOnce(() => early.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRuns.mockResolvedValueOnce([finished]);

    const loading = loadThreadHistory(THREAD, runId, T0);
    page.resolve(userPage());
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.map(message => message.role)).toEqual(["user"]);

    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    expect(result.messages.map(message => message.role)).toEqual(["user"]);
  });

  it("does not let a late active hint override an authoritative terminal end check", async () => {
    const runId = "R-bench-terminal-late";
    resetIds.push(runId);
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const tail = deferred<StoredRun | null>();
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    await vi.waitFor(() => expect(storage.getRun).toHaveBeenCalledTimes(2));
    tail.resolve(run(runId, "failed", { endedAt: T0 + 700, errorMessage: "boom", updatedAt: T0 + 700 }));
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.some(message => message.role === "assistant" && message.status === "streaming")).toBe(false);
  });

  it("still recovers an aborted partial reply and fences a switched source", async () => {
    const runId = "R-bench-abort";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const bulk = deferred<Array<[string, StoredRunEvent[]]>>();
    const preview = deferred<StoredRunEvent[]>();
    const tail = deferred<StoredRun | null>();
    const cancelled = run(runId, "cancelled", { endedAt: T0 + 600, updatedAt: T0 + 600 });
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRunEventsBulk.mockReturnValueOnce(bulk.promise);
    storage.listRunEventsSince.mockReturnValueOnce(preview.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    page.resolve({
      ...userPage(),
      entries: [{
        blocks: [{ kind: "text", text: "question" }],
        createdAtMs: T0,
        id: "u1",
        kind: "user",
        role: "user",
        run: { status: "cancelled" },
        runId,
      }],
    });
    await vi.waitFor(() => expect(storage.listRunEventsBulk).toHaveBeenCalledWith([runId]));
    expect(storage.listRunEventsSince).toHaveBeenCalledWith(runId, -1);
    bulk.resolve([[runId, [textEvent(runId, "half answer")]]]);
    tail.resolve(cancelled);
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.find(message => message.role === "assistant")).toMatchObject({
      content: "half answer",
      runId,
      status: "complete",
      stopped: true,
    });
    expect(result.messages.some(message => message.status === "streaming")).toBe(false);

    // A source switched mid-flight rejects the transfer instead of committing.
    const staleId = "R-bench-stale";
    resetIds.push(staleId);
    const getRunCallsBeforeStale = storage.getRun.mock.calls.length;
    const earlyStale = deferred<StoredRun | null>();
    const pageStale = deferred<ReturnType<typeof userPage>>();
    const tailStale = deferred<StoredRun | null>();
    let current = true;
    storage.getRun.mockImplementationOnce(() => earlyStale.promise).mockImplementationOnce(() => tailStale.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(pageStale.promise);
    const staleLoading = loadThreadHistory(THREAD, staleId, T0, null, undefined, () => current);
    earlyStale.resolve(run(staleId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    pageStale.resolve(userPage());
    await vi.waitFor(() => expect(storage.getRun).toHaveBeenCalledTimes(getRunCallsBeforeStale + 2));
    current = false;
    tailStale.resolve(run(staleId, "running"));
    expect(await staleLoading).toEqual({ status: "failed", error: "stale_history_transfer" });
  });

  it("returns an empty page before scheduling range and preview work", async () => {
    const runId = "R-bench-empty";
    storage.getSessionEntriesPage.mockResolvedValueOnce({ entries: [], hasMore: false, nextOffset: 0 });
    storage.getRun.mockResolvedValueOnce(run(runId, "running"));
    const result = await loadThreadHistory(THREAD, runId, T0);
    expect(result).toEqual({
      status: "loaded",
      messages: [],
      hasMore: false,
      nextOffset: 0,
      truncated: false,
    });
    expect(storage.listRuns).not.toHaveBeenCalled();
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
  });
});
