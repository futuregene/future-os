// @vitest-environment jsdom
import type { SessionEntry } from "@future-os/thread-projection";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";

/**
 * The timeline hook's contract is about *when* it reads and what it refuses to
 * mix: history on open, only this session's pushes appended, and a previous
 * session's page never landing under the new session's title. Those are the
 * failures a user experiences as "my history is wrong", so they are what is
 * asserted.
 */

const requestMock = vi.fn();
/**
 * What the host says about the conversation when the hook asks (`get_state`).
 *
 * A separate seam from `requestMock` on purpose: the state read is part of the
 * open* of every conversation while the page reads are what each test is about,
 * and a single mock would have the state reply consume the page a test queued.
 * `{}` — no run in flight, not compacting — is what a quiet conversation answers.
 */
let stateReply: unknown = {};
vi.mock("./remotePeerClient", () => ({
  requestRemotePeer: async (desktopId: string, command: { type?: string }, lane: string) =>
    (command?.type === "get_state" ? stateReply : requestMock(desktopId, command, lane)),
}));

let listeners: Array<(event: { payload: unknown }) => void> = [];
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (_name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.push(handler);
    return () => {
      listeners = listeners.filter(item => item !== handler);
    };
  },
}));

const { forgetRemoteTimeline, precedingUserEntryId, useRemoteTimeline } = await import("./useRemoteTimeline");
const { fetchRemoteToolTarget, forgetRemoteToolTargets } = await import("./remoteToolTarget");

function entry(
  id: string,
  role: "user" | "assistant",
  text: string,
  run?: { runId: string; status: string },
): SessionEntry {
  return {
    id,
    kind: "message",
    role,
    createdAtMs: 1_000,
    blocks: [{ kind: "text", text }],
    ...(run ? { runId: run.runId, run: { status: run.status } } : {}),
  };
}

function page(entries: unknown[], overrides: Record<string, unknown> = {}): unknown {
  return { entries, hasMore: false, nextOffset: 0, ...overrides };
}

function push(payload: Record<string, unknown>): void {
  act(() => {
    listeners.forEach(listener => listener({ payload: { desktopId: "desktop_a", kind: "event", payload } }));
  });
}

/** Wait until the hook has settled, with a bounded number of microtask turns. */
async function settle(): Promise<void> {
  for (let i = 0; i < 8; i += 1) await flushAsync();
}

beforeEach(() => {
  requestMock.mockReset();
  stateReply = {};
  listeners = [];
  // What was read for a conversation is kept for the window, so one test's
  // transcript would otherwise seed the next one's.
  for (const desktop of ["desktop_a", "desktop_b"]) {
    for (const session of ["sess_1", "sess_2", "sess_3"])
      forgetRemoteTimeline(desktop, session);
  }
});

describe("useRemoteTimeline", () => {
  it("reads history on open and exposes what it read", async () => {
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "hello"),
      entry("e2", "assistant", "hi there"),
    ]));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e2"]);
    expect(hook.current.entries[1]!.blocks[0]).toEqual({ kind: "text", text: "hi there" });
    expect(requestMock).toHaveBeenCalledWith(
      "desktop_a",
      expect.objectContaining({ type: "get_session_entries_folded", sessionId: "sess_1" }),
      "sess_1",
    );
    hook.unmount();
  });

  /**
   * The first read asks for the *tail*.
   *
   * A history read is backward: the host serves the exchanges that end at
   * `before`, and only that cursor can name the newest page. Omitting it is the
   * host's *other* read (a forward page from offset 0), so opening a
   * conversation showed its oldest entries — one question and the first frames
   * of its reply — and the page after it repeated those same ordinals, which is
   * the "load earlier" that showed the same question twice.
   */
  it("opens on the newest page, not the oldest", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "newest")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    const [, command] = requestMock.mock.calls[0]!;
    // `Number.MAX_SAFE_INTEGER`, the value the host documents as "the page at
    // the end of the session" (and the phone opens with).
    expect((command as { before?: number }).before).toBe(Number.MAX_SAFE_INTEGER);
    hook.unmount();
  });

  /**
   * An older page that overlaps what is already drawn adds nothing.
   *
   * The cursor is the host's, so an overlap is not supposed to happen — but a
   * host that re-serves a range (a restarted session, a cursor that did not
   * advance) would then draw the same question and reply a second time under
   * the "load earlier" control the reader just used.
   */
  it("does not prepend an older page's entries twice", async () => {
    requestMock
      .mockResolvedValueOnce(page([entry("e2", "user", "newest")], { hasMore: true, nextOffset: 42 }))
      .mockResolvedValueOnce(page([entry("e1", "user", "oldest"), entry("e2", "user", "newest")], { hasMore: false, nextOffset: 0 }));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    await act(async () => {
      await hook.current.loadOlder();
    });

    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e2"]);
    hook.unmount();
  });

  /** Dropping malformed rows must not make a page look empty or throw. */
  it("keeps only renderable entries", async () => {
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "ok"),
      { id: "", role: "user" },
      { role: "user" },
      { id: "e2", role: "nonsense" },
      null,
    ]));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1"]);
    hook.unmount();
  });

  /**
   * Older pages are asked for with the *host's* cursor (`before` = the previous
   * response's `nextOffset`). Anything else — an entry count, an index we
   * invented — silently returns the wrong slice.
   */
  it("pages older with the host's own cursor and appends in front", async () => {
    requestMock
      .mockResolvedValueOnce(page([entry("e3", "user", "newest")], { hasMore: true, nextOffset: 42 }))
      .mockResolvedValueOnce(page([entry("e1", "user", "oldest")], { hasMore: false, nextOffset: 0 }));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.hasMore).toBe(true);

    await act(async () => {
      await hook.current.loadOlder();
    });

    expect(requestMock).toHaveBeenLastCalledWith(
      "desktop_a",
      expect.objectContaining({ before: 42 }),
      "sess_1",
    );
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e3"]);
    expect(hook.current.hasMore).toBe(false);
    hook.unmount();
  });

  it("does not ask for an older page when the host says there is none", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "only")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    await act(async () => {
      await hook.current.loadOlder();
    });
    expect(requestMock).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  /**
   * A page that did not arrive is that *page's* failure, not the conversation's.
   *
   * The window is exactly what it was — nothing was prepended — so the honest
   * surface is the press the reader made, offered again (`olderHistoryFailed`),
   * rather than an error over a transcript that is intact.
   */
  it("reports a failed older page as its own state, and clears it on the next ask", async () => {
    requestMock
      .mockResolvedValueOnce(page([entry("e3", "user", "newest")], { hasMore: true, nextOffset: 42 }))
      .mockRejectedValueOnce(new Error("peer_timeout"));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.olderHistoryFailed).toBe(false);

    await act(async () => {
      await hook.current.loadOlder();
    });

    expect(hook.current.olderHistoryFailed).toBe(true);
    expect(hook.current.error).toBeNull();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e3"]);
    // Still there to ask for: a failed page does not consume the cursor.
    expect(hook.current.hasMore).toBe(true);

    // A retry is a fresh ask: the offer gives way to the page being read again,
    // and then to the page itself.
    let release: (value: unknown) => void = () => {};
    requestMock.mockImplementationOnce(() => new Promise((resolve) => {
      release = resolve;
    }));
    let retry!: Promise<void>;
    await act(async () => {
      retry = hook.current.loadOlder();
      await Promise.resolve();
    });
    expect(hook.current.loadingOlder).toBe(true);
    expect(hook.current.olderHistoryFailed).toBe(false);

    await act(async () => {
      release(page([entry("e1", "user", "oldest")], { hasMore: false, nextOffset: 0 }));
      await retry;
    });
    expect(hook.current.olderHistoryFailed).toBe(false);
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e3"]);
    hook.unmount();
  });

  /** The first read failing is still the transcript's own failure. */
  it("does not report a failed first read as a failed page", async () => {
    requestMock.mockRejectedValue(new Error("peer_not_connected"));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.error).toBe("peer_not_connected");
    expect(hook.current.olderHistoryFailed).toBe(false);
    hook.unmount();
  });

  it("surfaces a read failure without inventing an empty conversation", async () => {
    requestMock.mockRejectedValue(new Error("peer_not_connected"));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.error).toBe("peer_not_connected");
    expect(hook.current.entries).toEqual([]);
    hook.unmount();
  });

  it("appends this session's pushes and ignores every other session's", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "hello")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    // Another host, another session, and a non-event push: none may append.
    act(() => {
      listeners.forEach(listener => listener({
        payload: {
          desktopId: "desktop_b",
          kind: "event",
          payload: { sessionId: "sess_1", type: "agent_text", eventId: "x", timestamp: "2026-01-01T00:00:00Z" },
        },
      }));
      listeners.forEach(listener => listener({
        payload: {
          desktopId: "desktop_a",
          kind: "event",
          payload: { sessionId: "sess_other", type: "agent_text", eventId: "y", timestamp: "2026-01-01T00:00:00Z" },
        },
      }));
      listeners.forEach(listener => listener({
        payload: { desktopId: "desktop_a", kind: "presence", payload: { online: true } },
      }));
    });
    await settle();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1"]);

    push({
      sessionId: "sess_1",
      type: "agent_text",
      eventId: "e2",
      timestamp: "2026-01-01T00:00:05Z",
      data: JSON.stringify({ text: "live line" }),
    });
    await settle();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e2"]);
    expect(hook.current.entries[1]!.blocks[0]).toEqual({ kind: "text", text: "live line" });
    hook.unmount();
  });

  /**
   * A re-delivered event must not duplicate a line: NATS Core is at-most-once,
   * but a reconnect can replay, and a doubled message is immediately visible.
   */
  it("does not duplicate a re-delivered event", async () => {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    const once = {
      sessionId: "sess_1",
      type: "agent_text",
      eventId: "e1",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "once" }),
    };
    push(once);
    await settle();
    push(once);
    await settle();
    expect(hook.current.entries).toHaveLength(1);
    hook.unmount();
  });

  it("reads nothing while disabled", async () => {
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", false));
    await settle();
    expect(requestMock).not.toHaveBeenCalled();
    expect(hook.current.entries).toEqual([]);
    hook.unmount();
  });

  /**
   * After a link drop the host publishes `resumed`.  The timeline should try an
   * incremental replay first; if the host supports it and the replay is valid,
   * only the missed events are fetched.
   */
  it("re-reads the record and the run in flight when a link comes back", async () => {
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    stateReply = { activeRun: { runId: "r1" } };

    // A run whose log this client has never read: the first frame arrives above
    // zero, which is the shape of a run that started before this window did.
    push({
      sessionId: "sess_1",
      type: "text_chunk",
      runId: "r1",
      idx: 7,
      eventId: "r1:7",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "mid-reply" }),
    });
    await settle();
    requestMock.mockClear();

    requestMock.mockResolvedValue(page([entry("e1", "user", "hi")]));
    act(() => {
      listeners.forEach(listener => listener({ payload: { desktopId: "desktop_a", kind: "resumed", payload: {} } }));
    });
    await settle();

    // The record is re-read (a run that started *and* finished while the link was
    // down is only there) …
    expect(requestMock).toHaveBeenCalledWith(
      "desktop_a",
      expect.objectContaining({ type: "get_session_entries_folded" }),
      "sess_1",
    );
    // … and so is the run in flight, from its beginning: its prefix was never
    // proven, so there is nothing to fill in from.
    expect(requestMock).toHaveBeenCalledWith(
      "desktop_a",
      expect.objectContaining({ type: "get_events_since", sinceIdx: -1, limit: 1000 }),
      "sess_1",
    );
    hook.unmount();
  });

  /**
   * An older host refuses the command, and is not asked again.
   *
   * The reply is then drawn the way it was before run logs could be read: the
   * record's beginning plus the pushed tail, folded into one row. Asking on every
   * frame would be a request per delta for an answer that will never come.
   */
  it("stops asking an older host, and keeps reading its record", async () => {
    requestMock.mockResolvedValue(page([]));
    stateReply = { activeRun: { runId: "r1" } };
    requestMock.mockRejectedValue(new Error("Unsupported command: get_events_since"));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.replayUnavailable).toBe(true);

    const attempts = requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since").length;
    expect(attempts).toBe(1);

    // A frame of that run arrives, and the transcript is still re-read on a
    // settle — but the log is not asked for again.
    requestMock.mockResolvedValue(page([entry("e1", "user", "hi")]));
    push({
      sessionId: "sess_1",
      type: "text_chunk",
      runId: "r1",
      idx: 1,
      eventId: "r1:1",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "hi" }),
    });
    push({ sessionId: "sess_1", type: "agent_end", runId: "r1", idx: 2, eventId: "r1:2", timestamp: "2026-01-01T00:00:01Z", data: "{}" });
    await settle();

    expect(requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toHaveLength(1);
    expect(requestMock).toHaveBeenCalledWith(
      "desktop_a",
      expect.objectContaining({ type: "get_session_entries_folded" }),
      "sess_1",
    );
    hook.unmount();
  });
});

/**
 * The lean feed, as the peer actually receives it.
 *
 * A host that was told `lean_events_v1` trims the event envelope to
 * `type`/`data`/`runId`/`idx`, so a live entry has to be built from what is
 * left: the record inside `data` (a `user_message` always carries its entry id
 * and the host's wall clock) and, when even that is absent, the run-scoped
 * frame id and the moment the push arrived. These payloads are the lean shape
 * exactly — `sessionId` is present because the peer restores it from the
 * subject before it reaches this hook.
 */
describe("useRemoteTimeline on a lean feed", () => {
  async function openTimeline() {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  it("builds a live entry from the event's own record", async () => {
    const hook = await openTimeline();

    push({
      sessionId: "sess_1",
      type: "user_message",
      runId: "r_1",
      idx: 3,
      data: JSON.stringify({
        text: "hello",
        entry_id: "entry_1",
        run_id: "r_1",
        created_at_ms: 1_700_000_000_123,
      }),
    });
    await settle();

    expect(hook.current.entries).toHaveLength(1);
    const entry = hook.current.entries[0]!;
    // The host's own entry id, not a wire id: this is what a fork and the
    // history read both address the turn by.
    expect(entry.id).toBe("entry_1");
    expect(entry.createdAtMs).toBe(1_700_000_000_123);
    expect(entry.role).toBe("user");
    expect(entry.blocks).toEqual([{ kind: "text", text: "hello" }]);
    hook.unmount();
  });

  it("falls back to the run-scoped frame id and the arrival time", async () => {
    const hook = await openTimeline();

    const before = Date.now();
    push({
      sessionId: "sess_1",
      type: "user_message",
      runId: "r_2",
      idx: 7,
      data: JSON.stringify({ text: "no record" }),
    });
    await settle();

    expect(hook.current.entries).toHaveLength(1);
    const entry = hook.current.entries[0]!;
    expect(entry.id).toBe("r_2:7");
    // "Now" is the only honest time when the host sent none: arrival order is
    // the order it sent, and a missing timestamp must not drop the line.
    expect(entry.createdAtMs).toBeGreaterThanOrEqual(before);
    expect(entry.createdAtMs).toBeLessThanOrEqual(Date.now());
    hook.unmount();
  });

  /** A frame with neither identity is not something to draw under an invented id. */
  it("drops a frame with no identity at all", async () => {
    const hook = await openTimeline();

    push({ sessionId: "sess_1", type: "user_message", data: JSON.stringify({ text: "nameless" }) });
    await settle();

    expect(hook.current.entries).toEqual([]);
    hook.unmount();
  });

  /** The envelope still wins when a full-feed host sent it. */
  it("prefers the envelope's id and time when they are present", async () => {
    const hook = await openTimeline();

    push({
      sessionId: "sess_1",
      type: "user_message",
      eventId: "wire_1",
      timestamp: "2026-01-01T00:00:00Z",
      runId: "r_3",
      idx: 1,
      data: JSON.stringify({ text: "full feed", entry_id: "entry_3", created_at_ms: 1 }),
    });
    await settle();

    const entry = hook.current.entries[0]!;
    expect(entry.id).toBe("wire_1");
    expect(entry.createdAtMs).toBe(Date.parse("2026-01-01T00:00:00Z"));
    hook.unmount();
  });
});

/**
 * `streaming` drives the composer's Stop-vs-Send, so a wrong value puts a wrong
 * affordance in front of the user: "Stop" that stops nothing, or a Send that the
 * host refuses because it is already answering.
 */
describe("useRemoteTimeline run state", () => {
  // `sessionId` is required: the timeline ignores another session's events, so
  // an event without one would never reach the reducer and these assertions
  // would pass without exercising anything.
  const event = (type: string, data: unknown = {}) => ({
    sessionId: "sess_1",
    eventId: `e_${type}`,
    timestamp: "2026-01-01T00:00:00Z",
    type,
    data: JSON.stringify(data),
  });

  async function openTimeline() {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  it("only reloads history for newly posted clarification questions", async () => {
    const hook = await openTimeline();
    requestMock.mockClear();
    push(event("persistent_changed"));
    expect(requestMock).not.toHaveBeenCalled();
    push(event("persistent_changed", { clarificationEntryId: "q" }));
    await settle();
    expect(requestMock).toHaveBeenCalledTimes(1);
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  it("runs from the first activity frame to the settling one", async () => {
    const hook = await openTimeline();
    expect(hook.current.streaming).toBe(false);

    push(event("agent_start"));
    expect(hook.current.streaming).toBe(true);

    push(event("text_chunk", { text: "hi" }));
    expect(hook.current.streaming).toBe(true);

    push(event("run_finished"));
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  /**
   * The defect this replaced: `!isTerminal(type)` counted *every* unrecognized
   * type as "a run just started", so a compaction left the conversation looking
   * busy and the composer offering Stop for a run that did not exist. A type
   * from another family must leave the run state exactly as it was.
   */
  it("does not mistake another family of event for a running agent", async () => {
    const hook = await openTimeline();

    for (const type of [
      "compaction_started",
      "compaction_committed",
      "compaction_failed",
      "compaction_unchanged",
      "settings_changed",
      "presence",
      "future_event_this_client_has_never_seen",
    ]) {
      push(event(type));
      expect(hook.current.streaming).toBe(false);
    }
    hook.unmount();
  });

  /** The same, in the other direction: a mid-run compaction does not end the run. */
  it("keeps a run running when an unrelated event arrives during it", async () => {
    const hook = await openTimeline();

    push(event("agent_start"));
    push(event("compaction_started"));
    expect(hook.current.streaming).toBe(true);

    push(event("compaction_committed"));
    expect(hook.current.streaming).toBe(true);

    push(event("agent_end"));
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });
});

/**
 * Which run is being written, and when that stops being true.
 *
 * `streaming` says the composer offers Stop; `inFlightRunId` says *which reply row
 * is the one being written*, and the transcript needs it because the host's record
 * cannot say so: a history page projects an exchange into a `complete` reply, and
 * a record of a run that has not finished is indistinguishable from one that has
 * (see `markInFlightReply`).
 *
 * It follows the host, not the pushes alone: the pushes carry the identity while a
 * run is loud, and `get_state` is what knows it while a run is quiet — or when the
 * run's terminal frame was lost, which on an at-most-once link is the only way
 * that ends it.
 */
describe("useRemoteTimeline in-flight run", () => {
  const event = (type: string, runId: string, data: unknown = {}) => ({
    sessionId: "sess_1",
    eventId: `e_${type}_${runId}`,
    timestamp: "2026-01-01T00:00:00Z",
    runId,
    type,
    data: JSON.stringify(data),
  });

  async function openTimeline() {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  it("names the run the host says it is executing", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = await openTimeline();

    expect(hook.current.inFlightRunId).toBe("run_1");
    expect(hook.current.streaming).toBe(true);
    hook.unmount();
  });

  it("names the run a frame came from when the opening read named none", async () => {
    const hook = await openTimeline();
    expect(hook.current.inFlightRunId).toBeNull();

    push(event("agent_start", "run_1"));

    expect(hook.current.inFlightRunId).toBe("run_1");
    hook.unmount();
  });

  it("forgets the run on its own settling frame", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = await openTimeline();
    push(event("text_chunk", "run_1", { text: "half" }));
    expect(hook.current.inFlightRunId).toBe("run_1");

    push(event("agent_end", "run_1"));

    expect(hook.current.inFlightRunId).toBeNull();
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  /**
   * The record is the other proof a run ended, and the stronger one: the host
   * wrote the reply into it, which it does as the run settles.
   */
  it("forgets the run once its record comes back settled", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = await openTimeline();
    push(event("text_chunk", "run_1", { text: "half" }));

    // The host now answers "nothing running", and the page carries the run's
    // settled record — what a re-read after a lost terminal frame looks like.
    stateReply = {};
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "hi", { runId: "run_1", status: "completed" }),
      entry("e2", "assistant", "all of it", { runId: "run_1", status: "completed" }),
    ]));
    await act(async () => {
      await hook.current.refresh();
    });
    await settle();

    expect(hook.current.inFlightRunId).toBeNull();
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  /**
   * A state read answered a moment after a prompt was accepted can still say
   * "nothing running": the run has been accepted and not yet started. Acting on
   * that answer would take the Stop control off the field the user is watching —
   * so a frame this window just saw outranks an answer that contradicts it.
   */
  it("keeps a run that pushed a frame a moment ago when the host already says idle", async () => {
    const hook = await openTimeline();
    push(event("agent_start", "run_1"));

    stateReply = {};
    await act(async () => {
      await hook.current.refresh();
    });
    await settle();

    expect(hook.current.inFlightRunId).toBe("run_1");
    expect(hook.current.streaming).toBe(true);
    hook.unmount();
  });

  /**
   * The terminal frame is what ends a run on the push lane, and NATS Core is
   * at-most-once: a lost one is not re-delivered. Without the state read the
   * composer would offer Stop — and the reply keep reading as unfinished — for a
   * run the host finished minutes ago.
   */
  it("ends a quiet run the host says is no longer executing", async () => {
    const hook = await openTimeline();
    push(event("agent_start", "run_1"));

    // Its last frame is older than the grace window, so an idle answer is
    // evidence of an ending rather than of a read that was early.
    const real = Date.now();
    const spy = vi.spyOn(Date, "now").mockReturnValue(real + 20_000);
    stateReply = {};
    await act(async () => {
      await hook.current.refresh();
    });
    await settle();
    spy.mockRestore();

    expect(hook.current.inFlightRunId).toBeNull();
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  /**
   * The pass that runs on its own, not on a press.
   *
   * A lost terminal frame is not re-delivered, and a reader who leaves the window
   * open on a finished run would otherwise see it answering for ever. So while the
   * conversation streams, the host is asked again — state only, no log.
   */
  it("re-asks the host while a run streams, and ends it when the answer is idle", async () => {
    // Timers are faked from the mount on: the pass this test is about is the one
    // the effect scheduled, and an interval created before the clock was replaced
    // would stay on the real one.
    vi.useFakeTimers();
    try {
      const hook = await openTimeline();
      push(event("agent_start", "run_1"));
      expect(hook.current.streaming).toBe(true);

      // Nothing happened over the host's report: no terminal frame, no activity.
      requestMock.mockResolvedValue(page([]));
      stateReply = {};
      // One recheck interval — which is also longer than the grace window a fresh
      // frame would have bought this run.
      act(() => {
        vi.advanceTimersByTime(30_001);
      });
      await settle();

      expect(hook.current.inFlightRunId).toBeNull();
      expect(hook.current.streaming).toBe(false);
      // The log was not re-transported for a run that is over.
      expect(requestMock.mock.calls.filter(([, command]) =>
        (command as { type?: string }).type === "get_events_since")).toHaveLength(0);
      hook.unmount();
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("forgets the run when another conversation is opened", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    let session = "sess_1";
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    expect(hook.current.inFlightRunId).toBe("run_1");

    session = "sess_2";
    hook.rerender();

    // The row it names does not exist in the page that replaces this one.
    expect(hook.current.inFlightRunId).toBeNull();
    hook.unmount();
  });
});

/**
 * `persistedEntryIds` is what separates an id the host can resolve in its store * from one that only names a frame on the wire — the difference between a fork
 * that branches and one that is refused.
 */
/**
 * The state read the timeline makes, exposed for the conversation's own settings.
 *
 * The timeline has to read `get_state` — it is what tells a client that joined
 * mid-run which log to read — and the conversation's model and thinking level
 * ride the same reply. Exposing it is what keeps the settings picker from asking
 * the host the same question a second time on every open, which is one command
 * more than the phone spends on the same conversation (its `onSessionState`
 * splits exactly these fields out of the reconcile read).
 */
describe("useRemoteTimeline session state", () => {
  it("exposes the reply it read, with the conversation it is about", async () => {
    stateReply = { activeRun: null, model: "openai/gpt-5", thinkingLevel: "high" };
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    expect(hook.current.sessionState).toEqual({
      sessionId: "sess_1",
      state: { activeRun: null, model: "openai/gpt-5", thinkingLevel: "high" },
    });
    hook.unmount();
  });

  /** A host that has not answered yet has said nothing, and nothing is passed on. */
  it("exposes nothing while the read is in flight", async () => {
    let answered: ((value: unknown) => void) | null = null;
    stateReply = new Promise((resolve) => {
      answered = resolve;
    });
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    expect(hook.current.sessionState).toBeNull();
    await act(async () => answered?.({ model: "openai/gpt-5" }));
    await settle();
    expect(hook.current.sessionState?.state).toEqual({ model: "openai/gpt-5" });
    hook.unmount();
  });

  /**
   * Another conversation must not inherit the last one's read.
   *
   * The reply names the conversation it is about, and it is dropped *before* the
   * new one's own read answers: the settings that read feeds would otherwise show
   * the previous conversation's model under the new one's title.
   */
  it("drops it when another conversation is opened", async () => {
    stateReply = { model: "openai/gpt-5", thinkingLevel: "high" };
    let session = "sess_1";
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    expect(hook.current.sessionState?.sessionId).toBe("sess_1");

    session = "sess_2";
    hook.rerender();
    expect(hook.current.sessionState).toBeNull();
    await settle();
    expect(hook.current.sessionState?.sessionId).toBe("sess_2");
    hook.unmount();
  });
});

describe("useRemoteTimeline persisted entry ids", () => {
  it("counts history entries as persisted and a live push as not", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "hi")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect([...hook.current.persistedEntryIds]).toEqual(["e1"]);

    push({
      sessionId: "sess_1",
      type: "agent_text",
      // The shape the host actually publishes: a run-scoped frame id, which
      // names nothing in its store.
      eventId: "s_1:r_1:1:7",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "live" }),
    });
    await settle();

    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "s_1:r_1:1:7"]);
    expect(hook.current.persistedEntryIds.has("e1")).toBe(true);
    expect(hook.current.persistedEntryIds.has("s_1:r_1:1:7")).toBe(false);
    hook.unmount();
  });

  it("keeps an older page's ids as well as the newest page's", async () => {
    requestMock
      .mockResolvedValueOnce(page([entry("e3", "user", "newest")], { hasMore: true, nextOffset: 42 }))
      .mockResolvedValueOnce(page([entry("e1", "user", "oldest")], { hasMore: false, nextOffset: 0 }));

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    await act(async () => {
      await hook.current.loadOlder();
    });

    expect([...hook.current.persistedEntryIds].sort()).toEqual(["e1", "e3"]);
    hook.unmount();
  });

  /**
   * Ids are per conversation. Carrying the previous session's set across would
   * let a fork address an entry the host stores under a different session.
   */
  it("forgets the previous conversation's ids when another is opened", async () => {
    let session = "sess_1";
    requestMock.mockResolvedValue(page([entry("e1", "user", "one")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    expect(hook.current.persistedEntryIds.has("e1")).toBe(true);

    requestMock.mockResolvedValue(page([entry("e2", "user", "two")]));
    session = "sess_2";
    hook.rerender();
    await settle();

    expect(hook.current.persistedEntryIds.has("e1")).toBe(false);
    expect(hook.current.persistedEntryIds.has("e2")).toBe(true);
    hook.unmount();
  });
});

/**
 * The fork point: a reply is not itself a stored turn, so a fork branches at the
 * user* entry that produced it — matching the desktop's own Fork button.
 */
describe("precedingUserEntryId", () => {
  const say = (id: string, role: "assistant" | "user") => entry(id, role, id);

  it("returns the user entry that produced the reply", () => {
    expect(precedingUserEntryId([say("u1", "user"), say("a1", "assistant")], "a1")).toBe("u1");
  });

  it("skips intervening assistant/tool rows to reach the turn's prompt", () => {
    const items = [say("u1", "user"), say("t1", "assistant"), say("a1", "assistant")];
    expect(precedingUserEntryId(items, "a1")).toBe("u1");
  });

  it("returns null when there is no preceding prompt to branch at", () => {
    expect(precedingUserEntryId([say("a1", "assistant")], "a1")).toBeNull();
    expect(precedingUserEntryId([], "a1")).toBeNull();
    expect(precedingUserEntryId([say("u1", "user")], "missing")).toBeNull();
  });
});

/**
 * `compacting` gates the composer, because a host that is compacting refuses a
 * prompt. It is derived from the host's own lifecycle events, not from the fact
 * that we asked — the command only acknowledges the request.
 */
describe("useRemoteTimeline compaction state", () => {
  const event = (type: string) => ({
    sessionId: "sess_1",
    eventId: `e_${type}`,
    timestamp: "2026-01-01T00:00:00Z",
    type,
    data: JSON.stringify({ operationId: "op_1" }),
  });

  async function openTimeline() {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  /**
   * A frame is only this timeline's if it names this conversation.
   *
   * One host pushes every conversation it runs over the same lane, so a
   * settlement for `sess_2` arriving while `sess_1` is open must leave this
   * conversation's streaming state alone — otherwise a run the user is not
   * looking at stops the composer, or starts it.
   */
  it("ignores a frame addressed to another conversation", async () => {
    const hook = await openTimeline();
    push({ ...event("run_started"), sessionId: "sess_2" });
    expect(hook.current.streaming).toBe(false);

    push({ ...event("run_started"), sessionId: "sess_1" });
    expect(hook.current.streaming).toBe(true);

    push({ ...event("run_completed"), sessionId: "sess_2" });
    expect(hook.current.streaming).toBe(true);
    hook.unmount();
  });

  /**
   * A frame with no `type` is not a lifecycle event.
   *
   * The lean host trims envelopes, and a frame that carries only a body would
   * otherwise be read as "an unrecognized family", which is the reading that
   * leaves `streaming` stuck true — so the type is required, not guessed.
   */
  it("ignores a frame that names no event type", async () => {
    const hook = await openTimeline();
    const { type: _dropped, ...untyped } = event("run_started");
    push(untyped);
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  it("tracks a compaction from its start to its commit", async () => {
    const hook = await openTimeline();
    expect(hook.current.compacting).toBe(false);

    push(event("compaction_started"));
    expect(hook.current.compacting).toBe(true);

    push(event("compaction_committed"));
    expect(hook.current.compacting).toBe(false);
    hook.unmount();
  });

  /** "Nothing worth compacting" is still the end of the operation. */
  it("treats every terminal compaction outcome as the end", async () => {
    for (const type of ["compaction_failed", "compaction_unchanged", "compaction_end"]) {
      const hook = await openTimeline();
      push(event("compaction_started"));
      expect(hook.current.compacting).toBe(true);

      push(event(type));
      expect(hook.current.compacting).toBe(false);
      hook.unmount();
    }
  });

  /**
   * A compaction must not leave the composer waiting forever: the terminal frame
   * can be lost over at-most-once NATS, and nothing can still be compacting once
   * a run has settled.
   */
  it("clears a compaction when a run settles", async () => {
    const hook = await openTimeline();
    push(event("compaction_started"));
    expect(hook.current.compacting).toBe(true);

    push(event("run_finished"));
    expect(hook.current.compacting).toBe(false);
    hook.unmount();
  });

  /** A compaction is not a run, so it must not switch the composer to Stop. */
  it("does not make a compaction look like a run", async () => {
    const hook = await openTimeline();
    push(event("compaction_started"));
    expect(hook.current.compacting).toBe(true);
    expect(hook.current.streaming).toBe(false);
    hook.unmount();
  });

  it("forgets a compaction when another conversation is opened", async () => {
    let session = "sess_1";
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    push(event("compaction_started"));
    expect(hook.current.compacting).toBe(true);

    session = "sess_2";
    hook.rerender();
    await settle();
    expect(hook.current.compacting).toBe(false);
    hook.unmount();
  });
});

/**
 * A link that comes back is the one thing the live stream cannot repair on its
 * own: everything the host pushed while it was down is gone (NATS Core is
 * at-most-once), and the transcript already on screen is exactly what is now
 * stale.
 */
describe("useRemoteTimeline resume", () => {
  const KIND_RESUMED = "resumed";

  /** A push of the given kind, from the host the timeline is watching. */
  function pushKind(kind: string, desktopId = "desktop_a"): void {
    act(() => {
      listeners.forEach(listener => listener({ payload: { desktopId, kind, payload: {} } }));
    });
  }

  it("re-reads the transcript when its host's link comes back", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "old line")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(requestMock).toHaveBeenCalledTimes(1);

    // The host answered while the link was down: this is the history the client
    // would otherwise never show.
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "old line"),
      entry("e2", "assistant", "sent while we were away"),
    ]));
    pushKind(KIND_RESUMED);
    await settle();

    expect(requestMock).toHaveBeenCalledTimes(2);
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1", "e2"]);
    hook.unmount();
  });

  it("ignores another host's resume", async () => {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    requestMock.mockClear();

    pushKind(KIND_RESUMED, "desktop_b");
    await settle();

    // Another machine coming back says nothing about this conversation, and
    // re-reading on it would turn N hosts into N request storms.
    expect(requestMock).not.toHaveBeenCalled();
    hook.unmount();
  });

  it("does not ask a host that is not being watched", async () => {
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", false));
    await settle();
    pushKind(KIND_RESUMED);
    await settle();
    expect(requestMock).not.toHaveBeenCalled();
    hook.unmount();
  });
});

/**
 * A remote run's reply, and where the client gets it from.
 *
 * A host publishes its agent's events the moment they happen — the same
 * vocabulary a local run produces — so a prompt sent from this window is followed
 * by the answer as it is written rather than by silence. What the *pushes* cannot
 * carry is everything that happened before this window subscribed: a reply it
 * joined mid-flight. That is what the run's own log is read for, and the two are
 * what these tests separate.
 */
describe("useRemoteTimeline live reply", () => {
  const runId = "run_live";
  /** One pushed event of the run, in the host's own body shape. */
  const event = (type: string, data: unknown, idx: number) => push({
    sessionId: "sess_1",
    runId,
    idx,
    eventId: `sess_1:${runId}:${idx}`,
    timestamp: "2026-01-01T00:00:00Z",
    type,
    data: JSON.stringify(data),
  });
  /** A read of the run's log, as the host answers `get_events_since`. */
  function logResponse(events: Array<{ type: string; data?: unknown; idx: number }>, extra: Record<string, unknown> = {}) {
    return {
      events: events.map(item => ({ ...item, data: JSON.stringify(item.data ?? {}), runId })),
      watermark: events.length > 0 ? events[events.length - 1]!.idx : -1,
      ...extra,
    };
  }

  async function open(text: string) {
    requestMock.mockResolvedValue(page([entry("e1", "user", text)]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  it("draws the reply as its text arrives, and drops its own fragment when the run ends", async () => {
    const hook = await open("hello host");
    expect(hook.current.liveReplies).toEqual([]);

    event("agent_start", {}, 0);
    await settle();
    // Nothing to draw yet: an empty bubble with an author line reads as a broken
    // reply, so the transcript waits for the first word.
    expect(hook.current.liveReplies).toEqual([]);

    event("text_chunk", { text: "Wor" }, 1);
    event("text_chunk", { text: "king" }, 2);
    await settle();
    expect(hook.current.liveReplies[0]!.message.content).toBe("Working");
    expect(hook.current.liveReplies[0]!.message.status).toBe("streaming");
    expect(hook.current.liveReplies[0]!.message.runId).toBe(runId);
    // Nothing was read from the run's log, so this reply is only the pushes: the
    // view folds it into the record's own copy of the turn.
    expect(hook.current.liveReplies[0]!.fromReplay).toBe(false);
    // The settled transcript is still the history it was: the reply is drawn
    // *after* it, not folded into it.
    expect(hook.current.messages.map(message => message.content)).toEqual(["hello host"]);

    // The run ends. This reply was built from pushes alone — its beginning is in
    // the record, not in it — so the fragment is dropped as the record's copy
    // takes over, rather than being drawn beside it.
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "hello host"),
      entry("e2", "assistant", "Working", { runId, status: "completed" }),
    ]));
    event("agent_end", { duration_ms: 1_500 }, 3);
    await settle();
    expect(hook.current.liveReplies).toEqual([]);
    expect(hook.current.messages.map(message => message.content)).toEqual(["hello host", "Working"]);
    hook.unmount();
  });

  /**
   * A reply rebuilt from the run's log survives the run's end.
   *
   * The host's record of a run trails its terminal frame — the agent writes the
   * last model call as the run ends — so a client that dropped its copy the moment
   * the run settled would blink the answer out of the transcript. It is drawn
   * until the record can be read back, and it is a *whole* reply, so drawing it
   * beside that record is not a duplication either.
   */
  it("keeps drawing a rebuilt reply until the host's record can be read", async () => {
    stateReply = { activeRun: { runId } };
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_events_since") {
        return logResponse([
          { type: "agent_start", data: { started_at_ms: 1_700_000_000_000 }, idx: 0 },
          { type: "text_chunk", data: { text: "the answer" }, idx: 1 },
        ]);
      }
      // The record does not carry the run yet: the catch-up read finds the page
      // unchanged.
      return page([entry("e1", "user", "hello host")]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.liveReplies[0]!.fromReplay).toBe(true);

    event("agent_end", { duration_ms: 1_500 }, 2);
    await settle();

    expect(hook.current.liveReplies).toHaveLength(1);
    expect(hook.current.liveReplies[0]!.message.content).toBe("the answer");
    expect(hook.current.liveReplies[0]!.message.status).toBe("complete");
    hook.unmount();
  });

  /**
   * A bounded first paint whose lean window was trimmed away entirely is still
   * a read: its raw count proves coverage to the watermark, so the cursor moves
   * there and the host's trimmed push lane is recognized.
   */
  it("advances past an empty bounded first paint and treats later pushes as trimmed", async () => {
    stateReply = { activeRun: { runId } };
    const reads: Array<Record<string, unknown>> = [];
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string } & Record<string, unknown>) => {
      if (command?.type === "get_events_since") {
        reads.push(command);
        return { events: [], watermark: 100, startIdx: 90, rawEvents: 11 };
      }
      return page([entry("e1", "user", "hello host")]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(reads).toHaveLength(1);

    event("text_chunk", { text: "tail" }, 101);
    await settle();
    event("text_chunk", { text: " more" }, 105);
    await settle();

    expect(hook.current.liveReplies[0]!.message.content).toBe("tail more");
    // The first push asks to rebuild the missing prefix once; the jump from 101
    // to 105 is then the lean lane omitting families, not loss, so there is no
    // gap read from 101.
    expect(reads.map(read => read.sinceIdx)).toEqual([-1, -1]);
    hook.unmount();
  });

  /**
   * A run this window joined in flight is rebuilt from its log.
   *
   * The pushes begin where the subscription did, so the reply's first half — and
   * the run's own start time — exist only in the log. The state read on open is
   * what tells the client there is a run to read before the next frame happens to
   * arrive (a long tool call pushes nothing for minutes).
   */
  it("rebuilds a run already in flight when the conversation is opened", async () => {
    const startedAt = Date.now() - 8 * 60_000;
    stateReply = { activeRun: { runId } };
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_events_since") {
        return logResponse([
          { type: "agent_start", data: { started_at_ms: startedAt }, idx: 0 },
          { type: "text_chunk", data: { text: "half a reply" }, idx: 1 },
        ]);
      }
      return page([
        entry("e1", "user", "keep going"),
        entry("e2", "assistant", "half a reply", { runId, status: "running" }),
      ]);
    });

    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    const [reply] = hook.current.liveReplies;
    expect(reply!.fromReplay).toBe(true);
    expect(reply!.message.content).toBe("half a reply");
    // The run's own clock, not this window's arrival: the elapsed time a reader
    // sees on a reply that was already running.
    expect(reply!.message.runStartedAt).toBe(startedAt);
    // The record's own partial copy of the same run is hidden, so the reply is
    // drawn once rather than beside itself.
    expect(reply!.message.runId).toBe(runId);
    expect(requestMock.mock.calls.some(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toBe(true);
    hook.unmount();
  });

  /**
   * A settled run's reply is only its own words.
   *
   * The projection accumulates deltas, so a run kept across the next one would
   * prefix the finished answer to the new reply.
   */
  it("does not carry one run's text into the next", async () => {
    const hook = await open("first");
    event("text_chunk", { text: "answer one" }, 1);
    await settle();
    expect(hook.current.liveReplies[0]!.message.content).toBe("answer one");

    event("agent_end", {}, 2);
    await settle();
    // Its own fragment is gone — the record holds that reply now.
    expect(hook.current.liveReplies).toEqual([]);

    push({
      sessionId: "sess_1",
      runId: "run_two",
      idx: 0,
      eventId: "sess_1:run_two:0",
      timestamp: "2026-01-01T00:00:10Z",
      type: "text_chunk",
      data: JSON.stringify({ text: "answer two" }),
    });
    await settle();

    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["answer two"]);
    expect(hook.current.liveReplies[0]!.message.id).toBe("stream_run_two");
    hook.unmount();
  });

  /**
   * A link that comes back re-establishes the run from its log.
   *
   * This is the one thing the pushes cannot repair: everything the host sent while
   * the link was down is gone, and the reply on screen is exactly what is now
   * stale. On this client's lane — the trimmed feed, which omits event families by
   * design — "how much of the run do I hold" cannot be answered by counting what
   * arrived, so the run is read from its beginning and the pushed copy is
   * replaced rather than added to.
   */
  it("rebuilds the reply in flight from the run's log after a link comes back", async () => {
    const hook = await open("hello host");
    event("agent_start", {}, 0);
    event("text_chunk", { text: "Wor" }, 1);
    await settle();
    expect(hook.current.liveReplies[0]!.message.content).toBe("Wor");

    stateReply = { activeRun: { runId } };
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_events_since") {
        return logResponse([
          { type: "agent_start", data: { started_at_ms: 1_700_000_000_000 }, idx: 0 },
          { type: "text_chunk", data: { text: "Wor" }, idx: 1 },
          { type: "text_chunk", data: { text: "king" }, idx: 2 },
        ]);
      }
      return page([entry("e1", "user", "hello host")]);
    });
    act(() => {
      listeners.forEach(listener => listener({ payload: { desktopId: "desktop_a", kind: "resumed", payload: {} } }));
    });
    await settle();

    const read = requestMock.mock.calls
      .map(([, command]) => command as { type?: string; sinceIdx?: number })
      .find(command => command.type === "get_events_since");
    expect(read?.sinceIdx).toBe(-1);
    const [reply] = hook.current.liveReplies;
    expect(reply!.fromReplay).toBe(true);
    // The whole reply — the part the pushes built *and* the part they lost — once.
    expect(reply!.message.content).toBe("Working");
    hook.unmount();
  });

  /**
   * A jump in the indices, read two ways.
   *
   * A host that trims its feed omits whole event families, so a jump is expected
   * — and nothing is missing. A host that does not trim sends one event per index,
   * so the same jump is a frame this client never got, and the run's log is where
   * it comes back from.
   */
  it("reads the run's log when the pushes declare a gap, and not when the feed is trimmed", async () => {
    const hook = await open("hello");
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_events_since") {
        // The host states its pre-trim count: its pushes omit indices by design.
        return logResponse([
          { type: "agent_start", data: {}, idx: 0 },
          { type: "text_chunk", data: { text: "one" }, idx: 1 },
          { type: "text_chunk", data: { text: "two" }, idx: 5 },
        ], { rawEvents: 6 });
      }
      return page([entry("e1", "user", "hello")]);
    });

    event("text_chunk", { text: "one" }, 1);
    await settle();
    // The first frame lands above zero of a run this client has no beginning for,
    // so the log is read once for it.
    expect(requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toHaveLength(1);

    // A hole *inside* a run the host has told us it trims is not loss: no second
    // read.
    event("text_chunk", { text: "two" }, 5);
    await settle();
    expect(requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toHaveLength(1);
    expect(hook.current.liveReplies[0]!.message.content).toBe("onetwo");
    hook.unmount();
  });

  /**
   * A gap on a feed that numbers every event is filled from where it stopped.
   *
   * There is nothing to re-establish — the client knows exactly what it is missing
   * — and the read says so by starting at the cursor, so a long run costs one page
   * rather than a whole reply.
   */
  it("fills a declared gap from the cursor instead of re-reading the run", async () => {
    stateReply = { activeRun: { runId } };
    // The run as the host's journal holds it, growing as it runs.
    const log = [
      { type: "agent_start", data: {}, idx: 0 },
      { type: "text_chunk", data: { text: "one" }, idx: 1 },
      { type: "text_chunk", data: { text: "two" }, idx: 2 },
      { type: "text_chunk", data: { text: "three" }, idx: 3 },
    ];
    let written = 2;
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string } & Record<string, unknown>) => {
      if (command?.type === "get_events_since") {
        // A host that trims nothing: one event per index, no pre-trim count.
        const since = Number(command.sinceIdx);
        return logResponse(log.slice(0, written).slice(since + 1));
      }
      return page([entry("e1", "user", "hello")]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.liveReplies[0]!.message.content).toBe("one");

    // A frame arrives two indices ahead of what this client holds: one frame was
    // lost, and the feed numbers every event, so the loss is visible.
    written = 4;
    event("text_chunk", { text: "three" }, 3);
    await settle();

    const reads = requestMock.mock.calls
      .map(([, command]) => command as { type?: string; sinceIdx?: number })
      .filter(command => command.type === "get_events_since");
    expect(reads.map(read => read.sinceIdx)).toEqual([-1, 1]);
    // The lost frame came back from the log, and the rest of the run was not
    // re-read to get it.
    expect(hook.current.liveReplies[0]!.message.content).toBe("onetwothree");
    hook.unmount();
  });

  /** Another conversation's reply is never drawn under this one's title. */
  it("ignores another session's reply", async () => {
    const hook = await open("hello");
    push({
      sessionId: "sess_other",
      runId,
      idx: 0,
      eventId: "x",
      timestamp: "2026-01-01T00:00:00Z",
      type: "text_chunk",
      data: JSON.stringify({ text: "not mine" }),
    });
    await settle();
    expect(hook.current.liveReplies).toEqual([]);
    hook.unmount();
  });

  /** A settings change is not a reply: it must not open an empty bubble. */
  it("does not treat a session-level event as a reply", async () => {
    const hook = await open("hello");
    push({ sessionId: "sess_1", type: "model_changed", data: JSON.stringify({ model: "m" }) });
    push({ sessionId: "sess_1", type: "user_message", eventId: "u", timestamp: "2026-01-01T00:00:00Z", data: JSON.stringify({ text: "hello" }) });
    await settle();
    expect(hook.current.liveReplies).toEqual([]);
    hook.unmount();
  });
});

/**
 * The `live` reply is gone when the conversation changes.
 *
 * The bubble is a projection of *that* run's deltas: drawn under another
 * conversation's title it would be a reply to a question the reader cannot see.
 */
it("drops the conversation's replies when another one is opened", async () => {
  requestMock.mockResolvedValue(page([entry("e1", "user", "first")]));
  let session = "sess_1";
  const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
  await settle();
  push({
    sessionId: "sess_1",
    runId: "run_1",
    idx: 0,
    eventId: "e",
    timestamp: "2026-01-01T00:00:00Z",
    type: "text_chunk",
    data: JSON.stringify({ text: "answering" }),
  });
  await settle();
  expect(hook.current.liveReplies[0]!.message.content).toBe("answering");

  session = "sess_2";
  hook.rerender();
  await settle();
  expect(hook.current.liveReplies).toEqual([]);
  hook.unmount();
});

/**
 * A conversation's fetched tool arguments are dropped when it is left.
 *
 * The cache is keyed by run and call id, which never repeat, so nothing in it
 * would ever be read again — leaving it in place would grow for the life of the
 * window. What makes the dropping correct rather than merely tidy is that the
 * next open re-reads: the assertion is a second request, not a smaller map.
 */
describe("tool-argument cache lifetime", () => {
  it("re-reads a conversation's tool arguments after it was left and reopened", async () => {
    forgetRemoteToolTargets("desktop_a", "sess_1");
    requestMock.mockResolvedValue({ name: "shell", arguments: { command: "pwd" } });
    const call = { desktopId: "desktop_a", runId: "run_1", sessionId: "sess_1", toolCallId: "call_1" };

    await expect(fetchRemoteToolTarget(call)).resolves.toBe("pwd");
    await expect(fetchRemoteToolTarget(call)).resolves.toBe("pwd");
    expect(requestMock).toHaveBeenCalledTimes(1);

    // Opening and leaving the conversation is what drops it.
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    hook.unmount();

    await expect(fetchRemoteToolTarget(call)).resolves.toBe("pwd");
    expect(requestMock).toHaveBeenCalledTimes(3);
  });
});

/**
 * Three user exchanges per page, not a hundred.
 *
 * The client asked the host for a hundred and the host answered with the whole
 * conversation, so every open paid for history nobody had asked to see — the
 * difference between a remote conversation appearing and appearing seconds
 * later. The phone asks for three; this asks for the same, and older pages
 * arrive as the reader scrolls up.
 */
it("asks the host for three exchanges, not the whole conversation", async () => {
  requestMock.mockResolvedValue(page([]));
  const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
  await settle();

  const [, command] = requestMock.mock.calls[0]!;
  expect((command as { limit?: number }).limit).toBe(3);
  hook.unmount();
});

/**
 * The page size and the tail cursor are one contract with the phone's client.
 *
 * `mobile/src/remote/timeline/historyPaging.ts` holds the same two constants and
 * this file's are asserted against the phone's values, because the two clients
 * diverged once (100 exchanges against 3) precisely because neither could see the
 * other's copy.
 */
it("opens with the phone's page size and tail cursor", async () => {
  requestMock.mockResolvedValue(page([]));
  const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
  await settle();

  const [, command] = requestMock.mock.calls[0]!;
  expect((command as { limit?: number }).limit).toBe(3);
  expect((command as { before?: number }).before).toBe(Number.MAX_SAFE_INTEGER);
  hook.unmount();
});

/**
 * Reopening a conversation shows what was read, then catches up.
 *
 * Switching between two conversations is constant, and re-reading from nothing
 * made the second visit cost what the first did: a blank column, then the
 * transcript. The read still happens — a push missed while the window was
 * elsewhere never arrives (NATS Core is at-most-once) — but it no longer decides
 * whether anything is on screen.
 */
it("shows a conversation's last read state on reopen, and re-reads behind it", async () => {
  requestMock.mockResolvedValue(page([entry("e1", "user", "hello")]));
  const first = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
  await settle();
  expect(first.current.entries.map(item => item.id)).toEqual(["e1"]);
  first.unmount();

  // A host that has since moved on.
  requestMock.mockResolvedValue(page([
    entry("e1", "user", "hello"),
    entry("e2", "assistant", "and this is new"),
  ]));
  const second = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));

  // Before the reply lands, the previous read is already on screen.
  expect(second.current.entries.map(item => item.id)).toEqual(["e1"]);
  expect(second.current.loading).toBe(false);

  await settle();
  expect(second.current.entries.map(item => item.id)).toEqual(["e1", "e2"]);
  second.unmount();
});

/** One conversation's read state is not another's. */
it("keeps each conversation's read state to itself", async () => {
  requestMock.mockResolvedValue(page([entry("e1", "user", "first conversation")]));
  const first = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
  await settle();
  first.unmount();

  requestMock.mockResolvedValue(page([entry("e9", "user", "another conversation")]));
  const other = renderHook(() => useRemoteTimeline("desktop_a", "sess_2", true));
  await settle();

  expect(other.current.entries.map(item => item.id)).toEqual(["e9"]);
  other.unmount();
});

/**
 * Guards on the paths that only run when something else went wrong.
 *
 * Each case below is a *state* the hook can be in that no happy-path test
 * reaches: no conversation selected, a host that cannot be asked, a frame whose
 * envelope is incomplete, a component unmounted with a subscription in flight.
 * What they assert is the observable consequence — a request not made, a reply
 * not drawn, a reason not reported — because that is what the guard exists to
 * prevent.
 */
describe("useRemoteTimeline guards", () => {
  /** A promise whose settlement the test chooses, for interleaving two reads. */
  function createDeferred<T>() {
    let resolve!: (value: T) => void;
    let reject!: (reason: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    // A rejection nothing awaits would otherwise be an unhandled rejection until
    // the hook's own catch runs; the hook does catch it, so this is only to keep
    // the runner quiet about the gap in between.
    promise.catch(() => {});
    return { promise, reject, resolve };
  }

  /** One pushed event, in the host's own body shape. */
  function pushEvent(overrides: Record<string, unknown> = {}): void {
    push({
      sessionId: "sess_1",
      runId: "run_1",
      idx: 1,
      eventId: "run_1:1",
      timestamp: "2026-01-01T00:00:00Z",
      type: "text_chunk",
      data: JSON.stringify({ text: "hi" }),
      ...overrides,
    });
  }

  it("asks for nothing when there is no conversation to ask about", async () => {
    // `refresh` is reachable from a surface that outlives the conversation (the
    // transcript's Retry button, a settle handler), so it has to be inert rather
    // than build a request out of `null`.
    const hook = renderHook(() => useRemoteTimeline(null, null, true));
    await settle();

    await act(async () => {
      await hook.current.refresh();
    });

    expect(requestMock).not.toHaveBeenCalled();
    expect(hook.current.entries).toEqual([]);
    hook.unmount();
  });

  it("takes the host's own answer to whether it is compacting", async () => {
    // A window that opens onto a host already compacting has no frame to learn it
    // from — the operation started before this client was listening — so the
    // state read is the only way it is known, and it gates the composer.
    stateReply = { isCompacting: true };
    requestMock.mockResolvedValue(page([]));
    const compacting = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(compacting.current.compacting).toBe(true);
    compacting.unmount();

    stateReply = { isCompacting: false };
    const idle = renderHook(() => useRemoteTimeline("desktop_a", "sess_2", true));
    await settle();
    expect(idle.current.compacting).toBe(false);
    idle.unmount();
  });

  it("ignores a push with no event type", async () => {
    // Every branch below the type read keys off it (a run starting, ending, a
    // compaction), so a frame without one has no meaning to apply — and treating
    // it as "not terminal" would have left the conversation looking busy.
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    pushEvent({ type: undefined });
    await settle();

    expect(hook.current.streaming).toBe(false);
    expect(hook.current.liveReplies).toEqual([]);
    expect(hook.current.entries).toEqual([]);
    hook.unmount();
  });

  it("releases a subscription whose unlisten arrives after the component is gone", async () => {
    // `listen` is asynchronous: the handle comes back a microtask later. Nothing
    // else holds it, so a component that unmounts in that window has to detach
    // itself here or the host's pushes reach a dead hook for the life of the app.
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    hook.unmount();
    await settle();

    expect(listeners).toEqual([]);
  });

  /**
   * A host that refuses the log is still asked about its runs.
   *
   * The state read and the log read are not one capability: `get_state` is a
   * small command every host serves, and it is the *only* thing that can end a
   * run for this window when the run's terminal frame is lost on an at-most-once
   * link — it also names the run whose row has to keep reading as unfinished. So
   * the refusal is remembered against the log, where it saves a request per
   * frame, and not against the state, where it would leave the composer offering
   * Stop for ever.
   */
  it("keeps asking the host about its runs after it refuses the log", async () => {
    // `stateReply` is a proxy so the *read itself* is observable — the state goes
    // through the module mock, not through `requestMock`.
    let stateTouches = 0;
    stateReply = new Proxy({ activeRun: { runId: "run_1" } }, {
      get(target, key) {
        stateTouches += 1;
        return Reflect.get(target, key);
      },
    });
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_events_since")
        throw new Error("Unsupported command: get_events_since");
      return page([]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.replayUnavailable).toBe(true);
    expect(requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toHaveLength(1);

    // A link that comes back re-reads the transcript and asks the host what is in
    // flight — but does not ask for a log it has already been refused.
    const touchedBefore = stateTouches;
    act(() => {
      listeners.forEach(listener => listener({ payload: { desktopId: "desktop_a", kind: "resumed", payload: {} } }));
    });
    await settle();

    expect(stateTouches).toBeGreaterThan(touchedBefore);
    expect(hook.current.replayUnavailable).toBe(true);
    expect(requestMock.mock.calls.filter(([, command]) =>
      (command as { type?: string }).type === "get_events_since")).toHaveLength(1);
    hook.unmount();
  });

  it("refuses a tail that does not reach the watermark it was pinned to", async () => {
    // A tail is applied by moving the cursor to the watermark — "I hold
    // everything through here" — so a short feed applied there is a hole nothing
    // would ever revisit. Refusing costs one more read; accepting invents a
    // transcript.
    stateReply = { activeRun: { runId: "run_1" } };
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string } & Record<string, unknown>) => {
      if (command?.type === "get_events_since") {
        // The whole-run read is honest: the run up to index 1.
        if (Number(command.sinceIdx) === -1) {
          return {
            events: [
              { type: "agent_start", data: JSON.stringify({}), runId: "run_1", idx: 0 },
              { type: "text_chunk", data: JSON.stringify({ text: "one" }), runId: "run_1", idx: 1 },
            ],
            watermark: 1,
          };
        }
        // The gap read is not: one event where the pinned watermark says two.
        return {
          events: [{ type: "text_chunk", data: JSON.stringify({ text: "lost" }), runId: "run_1", idx: 2 }],
          watermark: 9,
        };
      }
      return page([entry("e1", "user", "hello")]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["one"]);

    // A frame two indices ahead: the feed numbers every event, so one was lost.
    pushEvent({ idx: 3, eventId: "run_1:3", data: JSON.stringify({ text: "three" }) });
    await settle();

    const reads = requestMock.mock.calls
      .map(([, command]) => command as { type?: string; sinceIdx?: number })
      .filter(command => command.type === "get_events_since");
    // The gap was read from the cursor, once — and the short answer was refused
    // rather than folded in, so the reply is still only what the log proved.
    expect(reads.map(read => read.sinceIdx)).toEqual([-1, 1]);
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["one"]);
    hook.unmount();
  });

  /**
   * A payload the parser cannot read is dropped, not guessed at.
   *
   * The envelope is hand-parsed field by field, because a lean host trims it and
   * an older one spells some fields differently — so every field has a shape the
   * parser refuses. What matters for each is the same: the frame produces no entry
   * and no reply, and the *next*, well-formed frame still does (a parser that threw
   * would take the push lane down with it).
   */
  it("drops a frame whose payload or fields are the wrong shape", async () => {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    // Not an object at all: nothing to read a session or a type out of.
    push("a bare string, not an envelope" as unknown as Record<string, unknown>);
    // No timestamp and a `data` that decodes to a number: the entry's clock
    // falls back to the payload's own record, which is not an object either.
    pushEvent({ timestamp: undefined, eventId: "e_num", data: JSON.stringify(5) });
    // A timestamp that is present but not a date.
    pushEvent({ timestamp: "the day before yesterday", eventId: "e_bad_time" });
    // A `data` that is not JSON at all.
    pushEvent({ eventId: "e_bad_json", data: "{not json" });
    await settle();

    expect(hook.current.entries).toEqual([]);
    expect(hook.current.liveReplies).toEqual([]);

    // And the lane still works: a readable frame lands (the envelope's own id
    // wins over the record's when both are present).
    pushEvent({
      eventId: "e_ok",
      type: "user_message",
      data: JSON.stringify({ text: "still here", entry_id: "entry_ok", created_at_ms: 1_700_000_000_000 }),
    });
    await settle();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e_ok"]);
    hook.unmount();
  });

  /**
   * A body the host already decoded is re-encoded, and a body that is absent is
   * not a body.
   *
   * The host is supposed to send `data` as the JSON *string* the projector parses,
   * so a value that arrives decoded is a host whose shape changed — re-encoding it
   * is what keeps the reply streaming instead of silently stopping. `null` is the
   * other end: a frame with no body has nothing to fold, and must not become an
   * empty reply.
   */
  it("re-encodes a decoded body and ignores an absent one", async () => {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    // Already-decoded object instead of a JSON string.
    pushEvent({ eventId: "e_decoded", data: { text: "decoded" } });
    await settle();
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["decoded"]);

    // No body at all: the frame carries no text, so there is nothing to draw.
    pushEvent({ eventId: "e_nobody", data: null, idx: 2 });
    pushEvent({ eventId: "e_undefined", data: undefined, idx: 3 });
    await settle();
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["decoded"]);
    hook.unmount();
  });

  /**
   * A reply rebuilt from a run's log steps aside once the record carries that run.
   *
   * The rebuilt copy stands in for the record while the record is being written —
   * the agent writes the last model call as the run ends, so the record trails the
   * terminal frame. The moment the page it re-read after that frame holds the run's
   * own entry (with a settled `run.status`), the projection is a second copy of the
   * same words and has to go; the record is the copy that also carries the run's
   * failure and its fork point.
   */
  it("drops a rebuilt reply once the page carries the run's own record", async () => {
    let settlePage: ((value: unknown) => void) | null = null;
    let reads = 0;
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string } & Record<string, unknown>) => {
      if (command?.type === "get_events_since") {
        return {
          events: [
            { type: "agent_start", data: JSON.stringify({}), runId: "run_1", idx: 0 },
            { type: "text_chunk", data: JSON.stringify({ text: "one" }), runId: "run_1", idx: 1 },
          ],
          watermark: 1,
        };
      }
      reads += 1;
      // The first read (the open) is the transcript as it stands; the re-read
      // after the run ends is held so the bubble can be observed in between.
      if (reads === 1)
        return page([entry("e1", "user", "hello")]);
      return new Promise((resolve) => {
        settlePage = resolve;
      });
    });
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["one"]);

    // The run ends: the rebuilt reply is kept (the record is not readable yet),
    // so the reader does not watch the answer blink out.
    pushEvent({ type: "run_finished", idx: 2, eventId: "run_1:2", data: JSON.stringify({}) });
    await settle();
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["one"]);

    // The record arrives, carrying the run's own entry with its settled status.
    await act(async () => {
      settlePage?.(page([
        entry("e1", "user", "hello"),
        entry("e2", "assistant", "one", { runId: "run_1", status: "completed" }),
      ]));
    });
    await settle();

    expect(hook.current.liveReplies).toEqual([]);
    expect(hook.current.messages.map(message => message.content)).toEqual(["hello", "one"]);
    hook.unmount();
  });

  /**
   * A refusal from a read the page already superseded is not a refusal at all.
   *
   * Every read is stamped with the generation it was issued in, and a read that
   * lands after a newer one has to be dropped silently: an older host's
   * "unsupported" answer arriving late would otherwise mark a capable host as
   * incapable and stop the log lane for the rest of the visit — the exact
   * opposite of what the stale read knew.
   */
  it("drops a stale read's failure instead of marking the host unsupported", async () => {
    const stale = createDeferred<unknown>();
    const fresh = createDeferred<unknown>();
    const reads: Array<{ runId?: string }> = [];
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string; runId?: string }) => {
      if (command?.type === "get_events_since") {
        reads.push(command);
        return reads.length === 1 ? stale.promise : fresh.promise;
      }
      return page([entry("e1", "user", "hello")]);
    });
    // The run in flight when the window opens: its log read is the one that gets
    // superseded.
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    expect(reads.map(read => read.runId)).toEqual(["run_1"]);

    // The host has moved on to another run while the read was in flight, so the
    // transcript's own re-read (its Retry) asks about that one — a *different*
    // run, which is why the first read is still in flight rather than deduped.
    stateReply = { activeRun: { runId: "run_2" } };
    await act(async () => {
      const refreshing = hook.current.refresh();
      await Promise.resolve();
      fresh.resolve({
        events: [
          { type: "agent_start", data: JSON.stringify({}), runId: "run_2", idx: 0 },
          { type: "text_chunk", data: JSON.stringify({ text: "fresh" }), runId: "run_2", idx: 1 },
        ],
        watermark: 1,
      });
      await refreshing;
    });
    await settle();
    expect(reads.map(read => read.runId)).toEqual(["run_1", "run_2"]);
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["fresh"]);

    // The superseded read now fails, with the one error that means "this host
    // cannot serve the command". It belongs to the generation that was replaced.
    stale.reject(new Error("Unsupported command: get_events_since"));
    await settle();

    expect(hook.current.replayUnavailable).toBe(false);
    // The reply the fresh read built stands, unbothered by the late failure.
    expect(hook.current.liveReplies.map(reply => reply.message.content)).toEqual(["fresh"]);
    hook.unmount();
  });
});

/**
 * Two more ways a read can be overtaken: the conversation is left, and the
 * event was never this conversation's. Both are the same question — "is this
 * still the thing I asked about?" — asked at the two places the answer can
 * change, and both used to be answered only by the code that *starting* the
 * work happened to check.
 */
describe("useRemoteTimeline stale answers", () => {
  it("ignores a pushed event that names another conversation", async () => {
    requestMock.mockResolvedValue(page([entry("e1", "user", "hello")]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();

    // A frame for a sibling conversation reaches the same window listener (the
    // bridge is per-desktop, not per-conversation). It must not land in this
    // transcript: the same `type` and a plausible body are what makes this the
    // easy mistake to make.
    push({
      sessionId: "sess_2",
      type: "agent_text",
      eventId: "other-1",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "not mine" }),
    });
    await settle();

    expect(hook.current.entries.map(item => item.id)).toEqual(["e1"]);
    expect(hook.current.messages.map(message => message.content)).toEqual(["hello"]);
    hook.unmount();
  });

  it("drops a state read that answers after another conversation was opened", async () => {
    let answered: ((state: unknown) => void) | null = null;
    stateReply = new Promise((resolve) => {
      answered = resolve;
    });
    requestMock.mockResolvedValue(page([]));
    let session = "sess_1";
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    expect(answered).not.toBeNull();

    // The reader moves on before the host answers. The reply names the
    // conversation it is about, and by now that is the previous one, so its
    // answer is dropped rather than shown under the new title.
    stateReply = { activeRun: null };
    session = "sess_2";
    hook.rerender();
    await settle();
    expect(hook.current.sessionState?.sessionId).toBe("sess_2");

    await act(async () => answered!({ model: "openai/gpt-5", thinkingLevel: "high" }));
    await settle();

    // Still the new conversation's own answer, untouched by the late one.
    expect(hook.current.sessionState).toEqual({ sessionId: "sess_2", state: { activeRun: null } });
    hook.unmount();
  });

  it("drops a run log that arrives after the conversation was left", async () => {
    let answer: ((page: unknown) => void) | null = null;
    const reads: string[] = [];
    stateReply = { activeRun: { runId: "run_1" } };
    requestMock.mockImplementation(async (_desktop: string, command: { runId?: string; type?: string }) => {
      if (command?.type === "get_events_since") {
        reads.push(command.runId ?? "");
        return new Promise((resolve) => {
          answer = resolve;
        });
      }
      return page([]);
    });
    let session = "sess_1";
    const hook = renderHook(() => useRemoteTimeline("desktop_a", session, true));
    await settle();
    expect(reads).toEqual(["run_1"]);

    session = "sess_2";
    stateReply = {};
    hook.rerender();
    await settle();

    // The log lands for a conversation that is no longer on screen. Applying it
    // would rebuild a reply under the new title — the exact failure the session
    // check exists for — so the answer is dropped and nothing is drawn.
    await act(async () => answer!({
      events: [
        { type: "agent_start", data: JSON.stringify({ started_at_ms: 1_700_000_000_000 }), runId: "run_1", idx: 0 },
        { type: "text_chunk", data: JSON.stringify({ text: "the old answer" }), runId: "run_1", idx: 1 },
      ],
      watermark: 1,
    }));
    await settle();

    expect(hook.current.liveReplies).toEqual([]);
    hook.unmount();
  });

  /**
   * A body that cannot be fetched sends the client back to the record.
   *
   * The pushed frame is a *reference*, not the text (a lean host trims it), so
   * the lane has to load it before the projector may fold the event — otherwise
   * a reply is drawn with a hole where its first paragraph was. When the load
   * fails the event is not delivered at all: the record is re-read instead, and
   * the run's live copy is restarted so nothing half-built stays on screen.
   */
  it("re-reads the record when a referenced body cannot be fetched", async () => {
    const reference = {
      cursor: 1,
      databaseId: "db",
      epoch: 1,
      field: "/data/text",
      restoreGeneration: "generation",
    };
    const historyReads: number[] = [];
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => {
      if (command?.type === "get_event_content_range")
        throw new Error("content_read_failed");
      if (command?.type === "get_session_entries" || command?.type === "get_session_entries_folded") {
        historyReads.push(1);
        return page([entry("e1", "user", "hello")]);
      }
      return page([entry("e1", "user", "hello")]);
    });
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    const before = historyReads.length;

    push({
      sessionId: "sess_1",
      type: "user_message",
      eventId: "evt_ref",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ content_refs: { text: reference }, text: "" }),
    });
    await settle();

    // The frame produced no entry of its own...
    expect(hook.current.entries.map(item => item.id)).toEqual(["e1"]);
    // ...and the host's record was read again, which is where the whole message
    // lives once the pushed copy cannot be completed.
    expect(historyReads.length).toBeGreaterThan(before);
    hook.unmount();
  });
});

/**
 * What the lane admits about a run it stopped drawing.
 *
 * Every path below used to be silent, and each produces the *same* report from
 * the reader — "my answer stops halfway" or "this conversation looks finished and
 * it isn't" — so the line is what tells the four apart. None of them is a UI
 * decision: the reader is not asked to diagnose their own transcript
 * (`remoteLaneWarnings`).
 */
describe("useRemoteTimeline lane warnings", () => {
  let warn: ReturnType<typeof vi.spyOn>;

  async function openTimeline() {
    requestMock.mockResolvedValue(page([]));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  /**
   * Open a conversation whose host answers each command as the test needs it.
   *
   * Not `openTimeline`: that one installs a page-reply implementation, and these
   * tests are about what happens when a read *fails* instead.
   */
  async function openWith(answer: (command: { type?: string }) => unknown) {
    requestMock.mockImplementation(async (_desktop: string, command: { type?: string }) => answer(command));
    const hook = renderHook(() => useRemoteTimeline("desktop_a", "sess_1", true));
    await settle();
    return hook;
  }

  function said(fragment: string): string[] {
    return warn.mock.calls
      .map((call: unknown[]) => String(call[0]))
      .filter((line: string) => line.startsWith("[remote]") && line.includes(fragment));
  }

  beforeEach(() => {
    warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  });

  afterEach(() => {
    warn.mockRestore();
  });

  /**
   * A read that fails for any reason other than "this host has no such command".
   *
   * The reply keeps whatever the page and the pushes gave it, which is a short
   * answer with nothing on screen explaining it — the case this line exists for.
   */
  it("says when a run's log could not be read, naming the run", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = await openWith((command) => {
      if (command?.type === "get_events_since")
        throw new Error("content_page_changed");
      return page([]);
    });

    const lines = said("could not be read");
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain("run_1");
    expect(lines[0]).toContain("content_page_changed");
    hook.unmount();
  });

  /**
   * A host that refuses the command outright: permanent for this connection, and
   * the reason no reply joined mid-flight will ever be rebuilt from its log.
   */
  it("says when the host serves no run logs at all, once", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const answer = (command: { type?: string }) => {
      if (command?.type === "get_events_since")
        throw new Error("Unsupported command: get_events_since");
      return page([]);
    };
    const hook = await openWith(answer);

    expect(said("serves no run logs")).toHaveLength(1);

    // Reopening the same conversation is the same fact, not a new one — and it
    // is why the line is said once per conversation rather than once per read.
    hook.unmount();
    const again = await openWith(answer);
    expect(said("serves no run logs")).toHaveLength(1);
    again.unmount();
  });

  /**
   * The content lane dropping its queue takes every frame in it — including a
   * run's terminal frame, which is what leaves a conversation looking busy for
   * ever with the composer still offering Stop.
   */
  it("says when the event lane was reset, with the error that ended it", async () => {
    const reference = {
      cursor: 1,
      databaseId: "db",
      epoch: 1,
      field: "/data/text",
      restoreGeneration: "generation",
    };
    const hook = await openWith((command) => {
      if (command?.type === "get_event_content_range")
        throw new Error("content_read_failed");
      return page([]);
    });

    push({
      sessionId: "sess_1",
      type: "user_message",
      eventId: "evt_ref",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ content_refs: { text: reference }, text: "" }),
    });
    await settle();

    const lines = said("event lane was reset");
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain("content_read_failed");
    hook.unmount();
  });

  /**
   * The one that answers the *other* half of the report: the record has the run
   * written down as finished while the host last said it was executing it, so the
   * client draws the record's copy — a half-written answer presented as the
   * answer. (The reply is still marked as in flight, so it no longer *looks*
   * finished; this line is what says the two lanes disagreed.)
   */
  it("says when the record settles a run the host reports as in flight", async () => {
    stateReply = { activeRun: { runId: "run_1" } };
    const hook = await openTimeline();
    expect(hook.current.inFlightRunId).toBe("run_1");

    // The host's own answer now says nothing is running, and the page carries
    // that run's reply as a settled turn.
    stateReply = {};
    requestMock.mockResolvedValue(page([
      entry("e1", "user", "hi", { runId: "run_1", status: "completed" }),
      entry("e2", "assistant", "half of it", { runId: "run_1", status: "completed" }),
    ]));
    await act(async () => {
      await hook.current.refresh();
    });
    await settle();

    const lines = said("record settles a run");
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain("run_1");
    hook.unmount();
  });

  /**
   * A body that already arrived decoded is re-encoded, not dropped.
   *
   * The wire spells an event's body as a JSON *string* — that is what the
   * projector parses — but a host is free to push the decoded value instead.
   * The lane re-encodes it (`readRaw`) so a shape change does not silently stop
   * the live reply, and this is the read that proves the whole path: an object
   * body lands as a message with its own text.
   */
  it("reads a body that arrived decoded rather than as a string", async () => {
    const hook = await openTimeline();

    push({
      sessionId: "sess_1",
      type: "agent_text",
      eventId: "e_decoded",
      data: { entry_id: "e_decoded", text: "already an object" },
    });
    await settle();

    expect(hook.current.entries.map(item => item.id)).toEqual(["e_decoded"]);
    expect(hook.current.entries[0]!.blocks[0]).toEqual({ kind: "text", text: "already an object" });
    hook.unmount();
  });

  /**
   * A body the client cannot re-encode is one frame, not a dead listener.
   *
   * `JSON.stringify` refuses a body holding a value it has no spelling for (a
   * cycle, a BigInt). That refusal happens inside the listener that feeds every
   * later frame, so it has to be answered here: the frame carries no body, and
   * the conversation keeps reading.
   */
  it("drops a body it cannot re-encode instead of throwing in the listener", async () => {
    const hook = await openTimeline();

    push({
      sessionId: "sess_1",
      type: "agent_text",
      eventId: "e_unserialisable",
      data: { text: BigInt(10) },
    });
    await settle();

    expect(hook.current.entries).toEqual([]);
    // The listener is still installed and still reading: a frame that *can* be
    // read after the refused one is read.
    push({ sessionId: "sess_1", type: "user_message", eventId: "e_after", data: JSON.stringify({ text: "still here" }) });
    await settle();
    expect(hook.current.entries.map(item => item.id)).toEqual(["e_after"]);
    hook.unmount();
  });

  it("says when a push-only reply is dropped at its terminal frame", async () => {
    const hook = await openTimeline();

    // A fragment: this window joined the run mid-way, and its log was refused.
    push({
      sessionId: "sess_1",
      type: "text_chunk",
      runId: "run_1",
      idx: 3,
      eventId: "run_1:3",
      timestamp: "2026-01-01T00:00:00Z",
      data: JSON.stringify({ text: "the tail of it" }),
    });
    push({ sessionId: "sess_1", type: "agent_end", runId: "run_1", idx: 4, eventId: "run_1:4", timestamp: "2026-01-01T00:00:01Z", data: "{}" });
    await settle();

    const lines = said("dropped at its terminal frame");
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain("run_1");
    hook.unmount();
  });
});
