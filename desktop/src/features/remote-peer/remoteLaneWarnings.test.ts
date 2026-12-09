import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { forgetRemoteLaneWarnings, warnRemoteLane } from "./remoteLaneWarnings";

/**
 * What the lane says about a run it stopped drawing.
 *
 * These lines are the only record of *why* a remote reply stopped growing, so
 * what matters is that each reason is said once, names the conversation it is
 * about, and carries the error rather than swallowing it.
 */

let warn: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  // Every conversation these tests warn about, because the memory is per
  // conversation and a test that inherited one would be asserting the previous
  // test's deduplication.
  for (const [desktop, session] of [
    ["desktop_a", "sess_1"],
    ["desktop_a", "sess_2"],
    ["desktop_b", "sess_1"],
    ["desktop_b", "sess_2"],
  ] as const) {
    forgetRemoteLaneWarnings(desktop, session);
  }
});

afterEach(() => {
  warn.mockRestore();
});

function lines(): string[] {
  return warn.mock.calls.map((call: unknown[]) => String(call[0]));
}

describe("warnRemoteLane", () => {
  it("names the conversation, the run and the reason", () => {
    warnRemoteLane("desktop_a", "sess_1", "the run's log could not be read", { runId: "run_7" });

    expect(lines()).toEqual([
      "[remote] the run's log could not be read for run run_7 — sess_1@desktop_a",
    ]);
  });

  it("passes the error through so its stack survives", () => {
    const failure = new Error("content_page_changed");
    warnRemoteLane("desktop_a", "sess_1", "the run's log could not be read", { runId: "run_7", error: failure });

    expect(lines()[0]).toContain("(content_page_changed)");
    expect(warn.mock.calls[0]![1]).toBe(failure);
  });

  /** A lane-wide event has no run, and the line says so by leaving it out. */
  it("leaves the run out of a lane-wide warning", () => {
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset");

    expect(lines()).toEqual(["[remote] the event lane was reset — sess_1@desktop_a"]);
  });

  /**
   * A link that reconnects a few times must not print a line per attempt: each
   * of these reasons is answered by the same fix, so the second one is noise.
   */
  it("says each thing once per run", () => {
    warnRemoteLane("desktop_a", "sess_1", "a gap in the run's feed could not be filled", { runId: "run_7" });
    warnRemoteLane("desktop_a", "sess_1", "a gap in the run's feed could not be filled", { runId: "run_7" });
    warnRemoteLane("desktop_a", "sess_1", "a gap in the run's feed could not be filled", { runId: "run_8" });

    expect(lines()).toHaveLength(2);
  });

  it("keeps one conversation's warnings out of another's", () => {
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset");
    warnRemoteLane("desktop_a", "sess_2", "the event lane was reset");
    warnRemoteLane("desktop_b", "sess_1", "the event lane was reset");

    expect(lines()).toHaveLength(3);
  });

  /** A conversation that is dropped takes its own warnings with it, and no other. */
  it("forgets one conversation's warnings when it is dropped", () => {
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset");
    warnRemoteLane("desktop_a", "sess_2", "the event lane was reset");

    forgetRemoteLaneWarnings("desktop_a", "sess_1");
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset");
    warnRemoteLane("desktop_a", "sess_2", "the event lane was reset");

    expect(lines()).toHaveLength(3);
  });
});

/**
 * What a non-Error failure looks like in the line.
 *
 * The lane reports what it was handed, and what it is handed is whatever the
 * transport threw: an `Error` (covered above), a plain string, a serialisable
 * value, or something that cannot be serialised at all. Each must still produce a
 * readable detail rather than "undefined" or a second throw inside the reporter.
 */
describe("describing a value that is not an Error", () => {
  it("prints a string as it is", () => {
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset", { error: "socket closed" });
    expect(lines()[0]).toContain("(socket closed)");
    expect(lines()[0]).not.toContain("[object");
  });

  it("serialises a structured value", () => {
    warnRemoteLane("desktop_a", "sess_1", "the event lane was reset", { error: { code: 4401 } });
    expect(lines()[0]).toContain("({\"code\":4401})");
  });

  /**
   * A value `JSON.stringify` refuses (a cycle, a BigInt) is the one case the
   * reporter cannot format — and the case where throwing would replace the
   * warning the reader needs with a stack trace from the reporter itself.
   */
  it("falls back to String() for a value that cannot be serialised", () => {
    const cyclic: Record<string, unknown> = {};
    cyclic.self = cyclic;

    expect(() => warnRemoteLane("desktop_a", "sess_1", "the event lane was reset", { error: cyclic })).not.toThrow();
    expect(lines()).toHaveLength(1);
    expect(lines()[0]).toContain("([object Object])");
    expect(lines()[0]).toContain("the event lane was reset");

    warnRemoteLane("desktop_a", "sess_1", "another reason", { error: 10n });
    expect(lines()[1]).toContain("(10)");
  });
});

/**
 * The memory of what was already said is bounded.
 *
 * A session that leaves hundreds of conversations' runs failing would otherwise
 * hold one key per run for the life of the window. Reaching the cap forgets
 * everything, which costs at most one repeated line per reason still in play — and
 * the alternative (never forgetting) is why this is asserted: the clearing is the
 * only reason the map cannot grow without bound.
 */
it("forgets what was said rather than grow past its limit", () => {
  for (let index = 0; index < 512; index++)
    warnRemoteLane("desktop_a", "sess_1", `reason ${index}`);

  expect(lines()).toHaveLength(512);

  // The line that crosses the limit clears the map first, so it is said — and
  // because the map is now empty, a reason said at the start is said again.
  warnRemoteLane("desktop_a", "sess_1", "one more reason");
  expect(lines()).toHaveLength(513);
  warnRemoteLane("desktop_a", "sess_1", "reason 0");
  expect(lines()).toHaveLength(514);
  expect(lines()[513]).toContain("reason 0");
});
