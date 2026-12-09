import type { TimelineItem } from "../../../remote/types";
import { newestReplyId } from "../newestReply";

/**
 * Which row owns "the thread's newest reply".
 *
 * The choice card asks this (`ChatScreen` → `TimelineCard`): the newest reply's
 * closing card is the only one that can be picked, so a row that is not a reply
 * must never win the title — measured on a phone as a settled reply whose card
 * read "早先的提问，这张卡不能再选" with nothing drawn below it.
 */
const reply = (fields: Partial<Extract<TimelineItem, { kind: "message" }>> = {}): TimelineItem => ({
  id: "reply",
  kind: "message",
  role: "assistant",
  text: "答完了。",
  durationMs: 111_000,
  outputTokens: 3_050,
  ...fields,
});

const prompt: TimelineItem = { id: "prompt", kind: "message", role: "user", text: "再看一下注册" };

describe("the thread's newest reply", () => {
  test("a settled reply is the reply", () => {
    expect(newestReplyId([prompt, reply()])).toBe("reply");
  });

  test("a compaction divider under the reply does not take the title", () => {
    // A standalone compaction is drawn as a divider-only row and is an
    // assistant-role message, but it answered nothing — the card above it is
    // still the newest question.
    const divider: TimelineItem = {
      id: "compaction:op_1",
      kind: "message",
      role: "assistant",
      text: "",
      segments: [{ id: "seg_1", kind: "compaction", status: "completed", checkpointId: "ck_1" }],
    };
    expect(newestReplyId([prompt, reply(), divider])).toBe("reply");
  });

  test("an empty shell the renderer hides does not take the title", () => {
    // The live lane materializes a row for any run a frame names; one that
    // never wrote draws nothing at all (`TimelineCard`'s `drawsNothing`).
    const shell: TimelineItem = { id: "assistant:run_2", kind: "message", role: "assistant", text: "  " };
    expect(newestReplyId([prompt, reply(), shell])).toBe("reply");
  });

  test("a reply that only started still takes the title", () => {
    // A blank row that is still streaming draws the generating indicator, and
    // its closing question can still arrive: the reply above it must stay shut.
    const justStarted: TimelineItem = {
      id: "assistant:run_3",
      kind: "message",
      role: "assistant",
      text: "",
      streaming: true,
    };
    expect(newestReplyId([prompt, reply(), justStarted])).toBe("assistant:run_3");
  });

  test("a prompt at the tail leaves no reply to answer", () => {
    expect(newestReplyId([reply(), prompt])).toBeNull();
  });

  test("a notice or an approval card above the reply is not a turn", () => {
    const notice: TimelineItem = { id: "n1", kind: "notice", tone: "warning", text: "truncated" };
    const approval: TimelineItem = {
      id: "ap1",
      kind: "approval",
      payload: { id: "req_1", tool: "shell", reason: "run a command" } as never,
    };
    expect(newestReplyId([prompt, reply(), notice])).toBe("reply");
    expect(newestReplyId([prompt, reply(), approval, notice])).toBe("reply");
  });

  test("a thread with no reply at all has none", () => {
    expect(newestReplyId([])).toBeNull();
    expect(newestReplyId([prompt])).toBeNull();
  });

  test("a failed run is a reply: it draws its own verdict", () => {
    expect(newestReplyId([prompt, reply({ failed: true, text: "", durationMs: undefined, outputTokens: 0 })]))
      .toBe("reply");
  });
});
