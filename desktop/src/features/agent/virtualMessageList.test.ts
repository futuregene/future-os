import type { AgentMessage } from "@future-os/thread-projection";
import { describe, expect, it } from "vitest";
import {
  buildMessageExchanges,
  computeExchangeLayout,
  computeMountedRange,
  estimateMessageHeight,
  fontScaleFor,
  groupIndexOfMessage,
  measureLayoutContext,
  messageContentVersion,
  messageHeightCacheKey,
  positionOfMessage,
  virtualBufferPx,
  widthTierFor,
} from "./virtualMessageList";

function user(id: string, content = id): AgentMessage {
  return { id, role: "user", content, status: "complete", createdAt: "2026-01-01T00:00:00Z", authorKey: "author.you" };
}

function assistant(id: string, content = id): AgentMessage {
  return { id, role: "assistant", content, status: "complete", createdAt: "2026-01-01T00:00:00Z", authorKey: "author.researchCopilot" };
}

const CONTEXT = measureLayoutContext(null, "default", 720);

describe("buildMessageExchanges", () => {
  it("groups a question with its complete answer and never splits a reply", () => {
    const messages = [
      user("u1"),
      assistant("a1"),
      assistant("a1-tool"),
      user("u2"),
      assistant("a2"),
    ];
    const groups = buildMessageExchanges(messages);
    expect(groups.map(group => group.messageIds)).toEqual([
      ["u1", "a1", "a1-tool"],
      ["u2", "a2"],
    ]);
    expect(groups.map(group => [group.start, group.end])).toEqual([[0, 3], [3, 5]]);
  });

  it("keeps leading replies without a prompt as their own exchange", () => {
    const groups = buildMessageExchanges([assistant("a0"), user("u1"), assistant("a1")]);
    expect(groups.map(group => group.messageIds)).toEqual([["a0"], ["u1", "a1"]]);
  });

  it("treats consecutive prompts as separate exchanges", () => {
    const groups = buildMessageExchanges([user("u1"), user("u2"), assistant("a2")]);
    expect(groups.map(group => group.messageIds)).toEqual([["u1"], ["u2", "a2"]]);
  });

  it("returns one exchange for an assistant-only or empty transcript", () => {
    expect(buildMessageExchanges([])).toEqual([]);
    expect(buildMessageExchanges([assistant("a1"), assistant("a2")]).map(group => group.messageIds))
      .toEqual([["a1", "a2"]]);
  });
});

describe("height cache key and content version", () => {
  it("changes the version when content, status, segments or attachments change", () => {
    const base = user("u1", "hello");
    const version = messageContentVersion(base);
    expect(messageContentVersion(user("u1", "hello"))).toBe(version);
    expect(messageContentVersion(user("u1", "hello!"))).not.toBe(version);
    expect(messageContentVersion({ ...base, status: "streaming" })).not.toBe(version);
    expect(messageContentVersion({
      ...base,
      segments: [{ id: "s1", kind: "text", text: "hello" }] as AgentMessage["segments"],
    })).not.toBe(version);
    expect(messageContentVersion({
      ...base,
      attachments: [{ name: "a.png", path: "/tmp/a.png", kind: "image" }],
    })).not.toBe(version);
  });

  it("keys measured heights by message id, content version, width tier and font scale", () => {
    const message = assistant("a1", "some answer");
    const key = messageHeightCacheKey(message, CONTEXT);
    expect(key).toContain("a1");
    expect(messageHeightCacheKey(assistant("a2", "some answer"), CONTEXT)).not.toBe(key);
    expect(messageHeightCacheKey(assistant("a1", "rewritten"), CONTEXT)).not.toBe(key);
    expect(messageHeightCacheKey(message, { ...CONTEXT, widthTier: CONTEXT.widthTier + 1 })).not.toBe(key);
    expect(messageHeightCacheKey(message, { ...CONTEXT, fontScale: CONTEXT.fontScale + 0.25 })).not.toBe(key);
    expect(messageHeightCacheKey(message, { ...CONTEXT, spacing: "roomy" })).not.toBe(key);
    expect(fontScaleFor(0)).toBe(1);
    expect(widthTierFor(-4)).toBe(1);
  });
});

describe("estimateMessageHeight", () => {
  it("initialises a taller estimate for long replies and attachments than for short prompts", () => {
    const shortUser = estimateMessageHeight(user("u1", "hi"), CONTEXT);
    const longAssistant = estimateMessageHeight(assistant("a1", "long answer ".repeat(200)), CONTEXT);
    const withAttachment = estimateMessageHeight({
      ...user("u2", "see file"),
      attachments: [{ name: "a.png", path: "/tmp/a.png", kind: "image" }],
    }, CONTEXT);
    expect(longAssistant).toBeGreaterThan(shortUser);
    expect(withAttachment).toBeGreaterThan(shortUser);
    const divider = estimateMessageHeight({
      ...assistant("d1", ""),
      segments: [{ id: "s1", kind: "compaction", status: "completed" }] as AgentMessage["segments"],
    }, CONTEXT);
    expect(divider).toBeLessThan(shortUser + 20);
  });
});

describe("computeExchangeLayout", () => {
  it("places exchanges with row gaps and uses measured heights over estimates", () => {
    const messages = [user("u1"), assistant("a1"), user("u2"), assistant("a2")];
    const groups = buildMessageExchanges(messages);
    const estimate = () => 100;
    const layout = computeExchangeLayout(groups, messages, new Map(), CONTEXT, estimate);
    // exchange = 100 + gap 20 + 100 = 220; two exchanges plus gap 20 = 460
    expect(layout.groupHeights).toEqual([220, 220]);
    expect(layout.groupTops).toEqual([0, 240, 460]);
    expect(layout.total).toBe(460);

    const cache = new Map([[messageHeightCacheKey(messages[1]!, CONTEXT), 160]]);
    const measured = computeExchangeLayout(groups, messages, cache, CONTEXT, estimate);
    expect(measured.groupHeights).toEqual([280, 220]);
    expect(measured.total).toBe(520);
    expect(positionOfMessage(measured, groups, "a1")).toEqual({
      groupIndex: 0,
      messageOffset: 120,
      top: 120,
    });
    expect(positionOfMessage(measured, groups, "u2")).toEqual({
      groupIndex: 1,
      messageOffset: 0,
      top: 300,
    });
    expect(positionOfMessage(measured, groups, "missing")).toBeNull();
    expect(groupIndexOfMessage(groups, "a2")).toBe(1);
    expect(groupIndexOfMessage(groups, "missing")).toBe(-1);
  });
});

describe("computeMountedRange", () => {
  const messages = Array.from({ length: 20 }, (_, index) => [
    user(`u${index}`),
    assistant(`a${index}`),
  ]).flat();
  const groups = buildMessageExchanges(messages);
  // Each exchange is 100 + 20 + 100 = 220; 20 exchanges + 19 gaps = 4780.
  const layout = computeExchangeLayout(groups, messages, new Map(), CONTEXT, () => 100);

  it("mounts only exchanges intersecting viewport + configurable buffer and keeps total height", () => {
    const range = computeMountedRange(layout, 2000, 600, 900);
    expect(range.start).toBeGreaterThan(0);
    expect(range.end).toBeLessThan(groups.length);
    const mountedHeight = layout.groupTops[range.end]! - layout.groupTops[range.start]! - layout.rowGap;
    expect(range.topHeight + layout.rowGap + mountedHeight + layout.rowGap + range.bottomHeight).toBe(layout.total);
    expect(range.topHeight).toBe(layout.groupTops[range.start]! - layout.rowGap);
    expect(range.trailingDistance).toBe(layout.total - (layout.groupTops[range.end - 1]! + layout.groupHeights[range.end - 1]!));
  });

  it("honours an explicit buffer and keeps the range bounded on a long session", () => {
    const small = computeMountedRange(layout, 1000, 600, 0);
    const large = computeMountedRange(layout, 1000, 600, 1800);
    expect(large.end - large.start).toBeGreaterThan(small.end - small.start);
    expect(small.end - small.start).toBeLessThanOrEqual(6);
    expect(large.end - large.start).toBeLessThan(groups.length);
    expect(virtualBufferPx(500, undefined)).toBe(750);
    expect(virtualBufferPx(500, { bufferScreens: 1 })).toBe(500);
    expect(virtualBufferPx(500, { bufferScreens: 3, bufferPx: 120 })).toBe(120);
  });

  it("keeps pinned exchanges mounted even when they are far from the viewport", () => {
    const range = computeMountedRange(layout, 4000, 600, 100, [0, 2, 1]);
    expect(range.start).toBe(0);
    expect(range.end).toBeLessThanOrEqual(groups.length);
    const bottom = computeMountedRange(layout, 0, 600, 0, [19]);
    expect(bottom.end).toBe(groups.length);
  });

  it("handles empty, top and bottom edge positions", () => {
    const empty = computeExchangeLayout([], [], new Map(), CONTEXT, () => 100);
    expect(computeMountedRange(empty, 0, 600, 100)).toEqual({
      start: 0,
      end: 0,
      topHeight: 0,
      bottomHeight: 0,
      trailingDistance: 0,
    });
    const top = computeMountedRange(layout, 0, 600, 0);
    expect(top.start).toBe(0);
    expect(top.topHeight).toBe(0);
    expect(top.trailingDistance).toBeGreaterThan(0);
    const bottom = computeMountedRange(layout, layout.total, 600, 0);
    expect(bottom.end).toBe(groups.length);
    expect(bottom.bottomHeight).toBe(0);
    expect(bottom.trailingDistance).toBe(0);
  });
});
