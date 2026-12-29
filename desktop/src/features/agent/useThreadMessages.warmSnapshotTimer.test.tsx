// @vitest-environment jsdom
/**
 * The loading-timer callback's warm-snapshot guard —
 * `useThreadMessages.ts:375`, `if (hasWarmSnapshotRef.current) return;` (tag
 * `D54`, falsified by the independent review in
 * `docs/testing/review-desktop.md` §19.1/§27, covered here).
 *
 * The waived reason claimed an *absolute*: "the commit that warms the ref always
 * flips `loadingThread` to false, the indicator effect re-runs (`deps =
 * [loadingThread]`) and *clears this timer* before it can fire". The claim is
 * about a **commit**, but `reloadThreadHistory` writes the ref synchronously
 * inside the load's own continuation (line 252) and merely *queues* the two
 * state updates that make `loadingThread` false (line 256); the cleanup that
 * would clear the timer lives in the **passive phase** of that later commit (the
 * effect keyed on `loadingThread`, line 401). So between the two the timer is
 * still installed *and* the ref is already warm, and a timer firing there takes
 * the return at 375.
 *
 * **Why the timer fires inside the same `act()` as the load.** `act()` flushes
 * the passive cleanup of the queued commit before it returns. Fire the timer
 * before leaving that scope, then assert the committed result after it returns.
 * Counting real event-loop turns instead can observe a preempted React render.
 *
 * **What the assertion is.** `setLoadingIndicator(true)` has exactly **one**
 * call site — inside this timer, past the guard — so the observable difference
 * the guard makes is that the indicator must NOT come on for a snapshot that is
 * already warm when the timer fires. Without the return at 375 the timer reaches
 * `setLoadingIndicator(true)`, and the effect's `indicatorShownAtRef` bookkeeping
 * then holds the indicator on for its 200 ms minimum. That is why the assertion
 * below is on the indicator (and on the committed state still reporting
 * "loading"), not merely on a line having been executed: a `DA:1` read alone
 * would not distinguish "returned early" from "the timer never fired".
 */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { loadThreadHistory } from "./history/loadThreadHistory";
import { clearThreadMessageSnapshots } from "./threadMessageCache";
import { useThreadMessages } from "./useThreadMessages";

const { page, latest, runs, failed } = vi.hoisted(() => ({
  page: vi.fn(),
  latest: vi.fn(),
  runs: vi.fn(),
  failed: vi.fn((messages: unknown) => messages),
}));

vi.mock("../../integrations/storage/threadStore", () => ({
  getSessionEntriesPage: page,
  getLatestRun: latest,
  listRuns: runs,
  getRun: vi.fn(),
}));

// `recoverFailedRuns` is **synchronous** in the real module
// (`history/runHistoryProjection`) and must stay synchronous here: mocked
// `async`, `loadThreadHistory` returns a Promise where it needs an array,
// `finalMessages.map` is not a function, and the read lands in its own `catch`
// as `{ status: "failed" }` — the hook then never reaches line 252 and a `DA:0`
// read would say nothing about the guard. The direct-call test below is the
// three-line diagnostic that catches exactly that.
vi.mock("./threadRunProjection", () => ({
  applyJournalRunOutcomes: (messages: unknown) => messages,
  applyRunMetadata: (messages: unknown) => messages,
  recoverAbortedTurns: async (messages: unknown) => messages,
  recoverFailedRuns: failed,
  buildStreamingPreview: vi.fn(),
  mergeStreamingPreview: (messages: unknown) => messages,
}));

const DELAY_MS = 200;

function history(ids: string[], nextOffset: number, hasMore = false) {
  return {
    entries: ids.map(id => ({
      id,
      kind: "user",
      role: "user",
      createdAtMs: Date.parse("2026-01-01T00:00:00Z"),
      blocks: [{ kind: "text", text: id }],
    })),
    nextOffset,
    hasMore,
  };
}

let current: ReturnType<typeof useThreadMessages>;

function Harness() {
  current = useThreadMessages({ threadId: "synthetic", agentSessionId: "synthetic-session" });
  return null;
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date", "performance"] });
  clearThreadMessageSnapshots();
  latest.mockResolvedValue(null);
  runs.mockResolvedValue([]);
});

afterEach(() => {
  vi.useRealTimers();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

/**
 * Mount with a cold load in flight, so the indicator effect arms its showTimer:
 * `initialSnapshot === null` → `blockingLoad === true` → `loadingThread === true`
 * with `hasWarmSnapshotRef` still false.
 */
async function mountWithPendingLoad() {
  let resolvePage: ((value: unknown) => void) | undefined;
  page.mockImplementation(() => new Promise((resolve) => {
    resolvePage = resolve;
  }));
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(Harness));
  });
  expect(page).toHaveBeenCalledTimes(1);
  expect(current.loadingThread).toBe(true);
  expect(current.loadingIndicator).toBe(false);
  return {
    resolve: () => resolvePage?.(history(["u1"], 0, false)),
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

it("diagnostic: this harness's read path reaches `loaded`, not loadThreadHistory's `catch`", async () => {
  // Three lines that make the coverage read below meaningful: if the mocked
  // `recoverFailedRuns` (or any other projection the load awaits) is ever made
  // asynchronous, the read silently becomes `{ status: "failed" }` and the hook
  // never reaches line 252 at all.
  page.mockResolvedValueOnce(history(["u1"], 0, false));
  const result = await loadThreadHistory("synthetic");
  expect(result.status).toBe("loaded");
  expect(result.status === "loaded" ? result.messages.map(m => m.content) : []).toEqual(["u1"]);
});

it("control: with the snapshot still cold, the timer's own branch shows the indicator", async () => {
  const mounted = await mountWithPendingLoad();

  act(() => {
    vi.advanceTimersByTime(DELAY_MS - 1);
  });
  expect(current.loadingIndicator).toBe(false);

  act(() => {
    vi.advanceTimersByTime(1);
  });
  // The contrast the next test needs: the same timer, the same delay, and the
  // indicator comes on — because `hasWarmSnapshotRef.current` was false.
  expect(current.loadingIndicator).toBe(true);

  mounted.unmount();
});

it("covers line 375: the timer fires inside the load's own window, with the ref already warm", async () => {
  const mounted = await mountWithPendingLoad();

  act(() => {
    vi.advanceTimersByTime(DELAY_MS - 1);
  });
  expect(current.loadingIndicator).toBe(false);

  await act(async () => {
    mounted.resolve();
    // Drain the load's promise chain, but keep React's queued commit inside
    // this scope so the passive cleanup cannot disarm the show timer yet.
    await new Promise<void>(resolve => setImmediate(resolve));
    expect(failed).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(1);
    vi.advanceTimersByTime(1);
    expect(vi.getTimerCount()).toBe(0);
    expect(current.loadingThread).toBe(true);
    expect(current.loadingIndicator).toBe(false);
  });

  // Without the guard the committed indicator would stay on for its minimum.
  expect(current.loadingThread).toBe(false);
  expect(current.loadingIndicator).toBe(false);
  expect(current.messages.map(message => message.content)).toEqual(["u1"]);

  mounted.unmount();
});
