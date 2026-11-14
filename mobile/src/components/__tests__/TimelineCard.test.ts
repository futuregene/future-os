import { createElement } from "react";
import { applyStreamEvent, emptyTimeline } from "@future-os/remote-client/timeline";
import { AppState, StyleSheet, View, type AppStateStatus } from "react-native";
import { lightColors, layout } from "../../theme/tokens";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";
import { TimelineCard } from "../TimelineCard";
import type { TimelineCardProps } from "../TimelineCard";
import type { TimelineItem, TimelineSegment, TimelineToolRow } from "../../remote/types";

jest.mock("../MarkdownText", () => ({ MarkdownText: "MarkdownText" }));
jest.mock("lucide-react-native", () => Object.fromEntries([
  "AlertTriangle", "Brain", "Check", "ChevronDown", "ChevronUp", "CircleAlert", "Copy", "FileText", "GitBranch", "ListTree", "Paperclip", "Pencil", "TerminalSquare", "TriangleAlert", "Wrench", "X",
].map(name => [name, name])));
// The mock mirrors the real templates for the keys the folded summary uses, and
// returns every other key bare — so the summary's rendered shape is assertable
// (a glyph and "×N") without tying the whole suite to the copy deck.
jest.mock("react-i18next", () => {
  const templates: Record<string, string> = {
    "chat.stepCount": "×{{count}}",
    "chat.stepSummary": "{{action}} {{count}}×",
    "chat.stepTool": "Tool calls",
    "chat.stepThink": "Thought",
    "chat.stepsFailed": "{{count}} failed",
    "chat.stepsInterrupted": "{{count}} interrupted",
    // The compaction divider's copy, so the rendered label is assertable instead
    // of being the bare i18n key.
    "chat.compacted": "Context compacted",
    "chat.compactedTokens": "Context compacted · {{formattedCount}} tokens",
    "chat.compactedTokensDelta": "Context compacted · {{before}} → {{after}} tokens (estimated)",
    "chat.manuallyCompactedTokensDelta": "Manually compacted · {{before}} → {{after}} tokens (estimated)",
    "chat.compactionInterrupted": "Context compaction did not finish",
  };
  return {
    useTranslation: () => ({
      t: (key: string, options?: Record<string, unknown>) => {
        const template = templates[key];
        if (!template) return key;
        return template.replace(/\{\{(\w+)\}\}/g, (_match, name: string) => String(options?.[name] ?? ""));
      },
      i18n: { language: "en" },
    }),
  };
});

let tree: ReactTestRenderer;
beforeEach(() => {
  (AppState.addEventListener as jest.Mock).mockReturnValue({ remove: jest.fn() });
});
afterEach(() => { if (tree) act(() => tree.unmount()); });
const reply = (fields: Partial<Extract<TimelineItem, { kind: "message" }>>): TimelineItem => ({
  kind: "message", role: "assistant", id: "a", text: "reply", ...fields,
});
function render(item: TimelineItem, props: Partial<TimelineCardProps> = {}) {
  act(() => { tree = create(createElement(TimelineCard, { item, ...props })); });
}
function hasText(text: string) {
  return tree.root.findAll(node => node.props.children === text).length > 0;
}
/** The live clock's dot — the one glyph only a streaming reply paints. */
function dots() {
  return tree.root.findAll(node =>
    typeof node.type === "string"
    && StyleSheet.flatten(node.props.style)?.backgroundColor === lightColors.generating).length;
}
// One rendered row carries each label, but a React Native <Text> contributes a
// composite and a host instance — count host nodes so a row counts once.
function countText(text: string) {
  return tree.root.findAll(node => typeof node.type === "string" && node.props.children === text).length;
}
/** The tappable row whose own label is exactly `text` (never a reworded parent). */

/** Settled replies ship folded onto their answer; expand that outer fold so a
 * case about the reply's own block layout can inspect its rows. */
function showProcess() {
  const button = tree.root.findAll(node =>
    typeof node.props.onPress === "function"
    && typeof node.props.accessibilityLabel === "string"
    && node.props.accessibilityLabel.startsWith("chat.processShow"))[0];
  if (button) act(() => button.props.onPress());
}

function rowButton(text: string) {
  return tree.root.findAll(node =>
    typeof node.props.onPress === "function"
    && node.findAll(inner => inner.props.children === text).length > 0)[0]!;
}
/** Every tappable row carrying `text` — a burst's children share one label. */
function rowButtons(text: string) {
  return tree.root.findAll(node =>
    typeof node.props.onPress === "function"
    && node.findAll(inner => inner.props.children === text).length > 0);
}
const prose = (id: string, text = "answer"): TimelineSegment => ({ id, kind: "text", text });
const thinking = (id: string, text = id): TimelineSegment => ({ id, kind: "thinking", text });
const tool = (id: string, fields: Partial<TimelineToolRow> = {}): TimelineSegment => ({
  id,
  kind: "tool",
  tool: { name: "shell", complete: true, status: "completed", detail: `cmd ${id}`, ...fields },
});

/**
 * The folded summary row, found by the label a screen reader reads — the counts
 * are the row's whole semantics, and the label spells out what the glyphs mean.
 * Tool calls come first, then reasoning (the fixed order), zeros dropped.
 */
function summaryRow(counts: { tools?: number; thinking?: number; failed?: number; interrupted?: number }) {
  const label = [
    counts.tools ? `Tool calls ${counts.tools}×` : null,
    counts.thinking ? `Thought ${counts.thinking}×` : null,
    counts.failed ? `${counts.failed} failed` : null,
    counts.interrupted ? `${counts.interrupted} interrupted` : null,
  ].filter(Boolean).join(" · ");
  return tree.root.findAll(node =>
    typeof node.props.onPress === "function" && node.props.accessibilityLabel === label)[0]!;
}

/** Every string the given row actually paints (its glyphs carry no text). */
function paintedStrings(host: ReactTestInstance) {
  return host.findAll(node => typeof node.type === "string" && typeof node.props.children === "string")
    .map(node => node.props.children as string);
}
/** How many 14px glyphs a row renders: its own icon plus any chevron/disclosure. */
function countIconsIn(host: ReactTestInstance) {
  return host.findAll(node => node.props.size === 14 && typeof node.props.color === "string").length;
}
/** Count a specific glyph in a row (the lucide mock renders each name verbatim). */
function countIconsNamed(host: ReactTestInstance, name: string) {
  return host.findAll(node => node.type === name).length;
}

/**
 * The rail a row sits on: walk up from its label to the nearest container that
 * declares an `alignSelf` other than `stretch` — the default every layer inherits,
 * which says nothing about which side the row is on. The first real value is the
 * row's own block, and asserting on it does not depend on how many composite
 * layers the row happens to render through.
 */
function blockOf(host: ReactTestInstance): ReactTestInstance | undefined {
  for (let node: ReactTestInstance | null = host; node; node = node.parent) {
    const alignSelf = (StyleSheet.flatten(node.props.style) as { alignSelf?: string } | undefined)?.alignSelf;
    if (alignSelf && alignSelf !== "stretch") return node;
  }
  return undefined;
}
function railOf(host: ReactTestInstance): unknown {
  const block = blockOf(host);
  return block ? (StyleSheet.flatten(block.props.style) as { alignSelf?: string }).alignSelf : undefined;
}

const THINK_RUN = { tools: 1, thinking: 1 };

// Consecutive thinking/tool rows are one line on a phone (the desktop transcript
// spends a full line per activity); the individual rows stay one tap away, and
// each of those still opens its own detail.
test("a run of thinking and tool rows folds into one icon-count summary line", () => {
  render(reply({
    segments: [
      prose("p1"),
      thinking("k1"), tool("c1"), thinking("k2"), tool("c2"),
      prose("p2"),
      thinking("k3"), tool("c3"),
    ],
  }));
  showProcess();
  // Prose splits the reply into one folded run per stretch of activity.
  expect(summaryRow(THINK_RUN)).toBeTruthy();
  expect(summaryRow({ tools: 2, thinking: 2 })).toBeTruthy();
  // The wording is gone from the line — it paints a count and nothing else.
  expect(paintedStrings(summaryRow(THINK_RUN))).toEqual(["×1", "·", "×1"]);
  expect(hasText("chat.thoughtCompleted")).toBe(false);
  expect(hasText("chat.runCompleted")).toBe(false);
});

// Nothing is lost to a screen reader: the row still says what the glyphs mean,
// including the count of anything that failed.
test("the icon summary keeps a spoken form", () => {
  render(reply({ segments: [thinking("k1"), tool("c1"), tool("c2", { status: "failed" })] }));
  const row = summaryRow({ tools: 2, thinking: 1, failed: 1 });
  expect(row.props.accessibilityLabel).toBe("Tool calls 2× · Thought 1× · 1 failed");
});

// A tool result that never arrived leaves its call `interrupted` with work on
// both sides of it. It used to keep its own row, so the same reply arrived as
// two summaries with a lone 已中断 line between them — one lost result cut a long
// answer in half. It is one line now, and the label says what happened to it.
test("a call that never reported back does not split the run in two", () => {
  render(reply({
    segments: [
      thinking("k1"), tool("c1"),
      tool("c2", { status: "interrupted" }),
      tool("c3"), thinking("k2"),
    ],
  }));
  const row = summaryRow({ tools: 3, thinking: 2, interrupted: 1 });
  expect(row).toBeTruthy();
  expect(row.props.accessibilityLabel).toBe("Tool calls 3× · Thought 2× · 1 interrupted");
  expect(countText("chat.toolInterrupted")).toBe(0);
  act(() => row.props.onPress());
  // Opened, it is still its own row with its own label.
  expect(countText("chat.toolInterrupted")).toBe(1);
});

test("the folded run opens into its rows, each still opening its own detail", () => {
  render(reply({
    segments: [thinking("k1", "why it broke"), tool("c1", { detail: "ls -la" }), thinking("k2"), tool("c2")],
  }));
  act(() => summaryRow({ tools: 2, thinking: 2 }).props.onPress());
  // Expanded rows keep the words (unlike the folded line) and a glyph each.
  expect(countText("chat.thoughtCompleted")).toBe(2);
  expect(countText("chat.runCompleted")).toBe(2);
  expect(countIconsIn(rowButton("chat.thoughtCompleted"))).toBe(2);
  expect(countIconsIn(rowButton("chat.runCompleted"))).toBe(2);
  // Open children: still just labels — the detail waits for its own tap.
  expect(hasText("why it broke")).toBe(false);
  expect(hasText("ls -la")).toBe(false);
  act(() => rowButton("chat.thoughtCompleted").props.onPress());
  expect(hasText("why it broke")).toBe(true);
  act(() => rowButton("chat.runCompleted").props.onPress());
  expect(hasText("ls -la")).toBe(true);
});

// A row with no body and no way to fetch one is a status label, not a
// disclosure: rendering the chevron anyway opened an empty box on a real device
// (tapping 已思考 expanded to nothing), which promises content that never arrives.
// The fetchable case below is the contrast — the same missing body, with a body
// it can actually get.
test("a thinking row with no body and no fetch is a label, not a disclosure", () => {
  render(reply({ segments: [thinking("k1", "")] }));
  expect(countText("chat.thoughtCompleted")).toBe(1);
  expect(countIconsNamed(tree.root, "ChevronDown")).toBe(0);
  expect(countIconsNamed(tree.root, "ChevronUp")).toBe(0);
  expect(rowButton("chat.thoughtCompleted")).toBeUndefined();
});

// A bodyless reasoning row on a lean lane is still a disclosure: the body is
// fetched the first time the row is opened, and only then. These cases pin both
// halves — the fetch happens once, and a failed or empty answer leaves the row
// honest instead of blank.
test("a reasoning row without a body fetches it when it is opened", async () => {
  const load = jest.fn().mockResolvedValue("because the test said so");
  render(reply({ segments: [thinking("k1", "")], runId: "run-1" }), {
    onResolveReasoning: load,
  });
  // Nothing is fetched for simply drawing the reply: the whole point of the
  // trim is that an unopened row costs nothing.
  expect(load).toHaveBeenCalledTimes(0);
  expect(countIconsNamed(tree.root, "ChevronDown")).toBe(1);
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(load).toHaveBeenCalledWith("run-1", 0, true);
  expect(hasText("because the test said so")).toBe(true);
  // Closing and reopening does not ask again: the row already holds the text.
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(hasText("because the test said so")).toBe(false);
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(load).toHaveBeenCalledTimes(1);
  expect(hasText("because the test said so")).toBe(true);
});

// The index a row asks for is its own position among the reply's reasoning
// blocks — the identity the host resolves the body by.
test("a reasoning row asks for its own block in the run", async () => {
  const load = jest.fn().mockResolvedValue("second thought");
  render(reply({
    runId: "run-9",
    segments: [thinking("k0", "first thought"), tool("c1"), thinking("k1", "")],
  }), { onResolveReasoning: load });
  // The three step rows fold into one summary; the rows below it each open their
  // own detail, and this reply's second reasoning row is the second one.
  act(() => summaryRow({ tools: 1, thinking: 2 }).props.onPress());
  await act(async () => rowButtons("chat.thoughtCompleted")[1]!.props.onPress());
  expect(load).toHaveBeenLastCalledWith("run-9", 1, true);
  expect(hasText("second thought")).toBe(true);
});

// A row the host cannot answer for (a block still being written, an older
// desktop) says so instead of expanding to nothing.
test("a reasoning row whose body cannot be read says so", async () => {
  const load = jest.fn().mockRejectedValue(new Error("not found"));
  render(reply({ segments: [thinking("k1", "")], runId: "run-1" }), {
    onResolveReasoning: load,
  });
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(hasText("chat.thoughtUnavailable")).toBe(true);
  const empty = jest.fn().mockResolvedValue(null);
  act(() => tree.unmount());
  render(reply({ segments: [thinking("k1", "")], runId: "run-1" }), {
    onResolveReasoning: empty,
  });
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(hasText("chat.thoughtUnavailable")).toBe(true);
});

// A streaming reply's block is still growing, so it is read fresh each time it
// is opened rather than remembered.
test("a streaming reply's reasoning is not cached by the row", async () => {
  const load = jest.fn().mockResolvedValue("half a thought");
  render(reply({ segments: [thinking("k1", "")], runId: "run-1", streaming: true }), {
    onResolveReasoning: load,
  });
  await act(async () => rowButton("chat.thinking").props.onPress());
  expect(load).toHaveBeenLastCalledWith("run-1", 0, false);
  await act(async () => rowButton("chat.thinking").props.onPress());
  expect(hasText("half a thought")).toBe(false);
});

// A block read while it was still being written came back as a prefix, so once
// the reply settles the row reads it again rather than presenting that prefix as
// the whole thought.
test("a row read mid-stream reads again once the reply settles", async () => {
  const load = jest.fn()
    .mockResolvedValueOnce("a thought so far")
    .mockResolvedValueOnce("a thought, complete");
  const message = { segments: [thinking("k1", "")], runId: "run-1", streaming: true };
  render(reply(message), { onResolveReasoning: load });
  await act(async () => rowButton("chat.thinking").props.onPress());
  expect(load).toHaveBeenLastCalledWith("run-1", 0, false);
  expect(hasText("a thought so far")).toBe(true);

  // The reply settles under the still-open row: its body stays as it was read.
  act(() => {
    tree.update(createElement(TimelineCard, {
      item: reply({ ...message, streaming: false }),
      onResolveReasoning: load,
    }));
  });
  expect(hasText("a thought so far")).toBe(true);

  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  await act(async () => rowButton("chat.thoughtCompleted").props.onPress());
  expect(load).toHaveBeenLastCalledWith("run-1", 0, true);
  expect(hasText("a thought, complete")).toBe(true);
});

// The contrast: a body is what earns the chevron.
test("a thinking row with a body still opens it", () => {
  render(reply({ segments: [thinking("k1", "why it broke")] }));
  expect(countIconsNamed(tree.root, "ChevronDown")).toBe(1);
  expect(hasText("why it broke")).toBe(false);
  act(() => rowButton("chat.thoughtCompleted").props.onPress());
  expect(hasText("why it broke")).toBe(true);
});

// The tool count is a wrench, not the terminal it started as: the count covers
// every tool kind (run/read/write/edit), and a shell prompt claimed they were all
// commands.
test("the tool-call count carries a generic tool glyph", () => {
  render(reply({ segments: [tool("c1", { name: "read" }), tool("c2", { name: "edit" })] }));
  expect(summaryRow({ tools: 2 })).toBeTruthy();
  expect(countIconsNamed(summaryRow({ tools: 2 }), "Wrench")).toBe(1);
  expect(countIconsNamed(summaryRow({ tools: 2 }), "TerminalSquare")).toBe(0);
});

// Every tool kind is one "tool call" in the summary: shell/read/write/edit split
// into four counts read as a list of numbers nobody parses (the feedback that
// prompted this: "已运行5次已思考三次，已写入一次，这种文案太啰嗦，合并一下").
test("every tool kind merges into a single tool-call count", () => {
  render(reply({
    segments: [
      thinking("k1"), tool("c1"), tool("c2", { name: "read" }),
      tool("c3", { name: "write" }), tool("c4", { name: "edit" }),
    ],
  }));
  expect(summaryRow({ tools: 4, thinking: 1 })).toBeTruthy();
});

// A burst row is a fold of its own, and the run around it must count the calls
// that burst collapsed — not the single row it draws. Counting rows made the
// summary disagree with the rows right underneath it: a run holding "运行 2 次"
// plus two single calls read ×3 over an expanded list that adds up to 4 (the
// reported bug, from a real reply: 2 runs, 1 thought, 1 write, 1 run, 1 thought).
test("a folded run counts the calls inside a burst row, not the row itself", () => {
  const burst = tool("c1", {
    count: 2,
    children: [
      { name: "shell", complete: true, status: "completed", detail: "cmd one" },
      { name: "shell", complete: true, status: "completed", detail: "cmd two" },
    ],
  });
  render(reply({
    segments: [burst, thinking("k1"), tool("c2", { name: "write" }), tool("c3"), thinking("k2")],
  }));
  const row = summaryRow({ tools: 4, thinking: 2 });
  expect(row).toBeTruthy();
  expect(paintedStrings(row)).toEqual(["×4", "·", "×2"]);
  // Inside the run the burst keeps its own count, so the rows add up to the
  // summary the user just tapped: 2 + 1 + 1 tool calls.
  act(() => row.props.onPress());
  expect(hasText("chat.stepRun 2×")).toBe(true);
  expect(countText("chat.writeCompleted")).toBe(1);
  expect(countText("chat.runCompleted")).toBe(1);
});

test("a run of tool calls alone omits the zero thinking count", () => {
  render(reply({ segments: [tool("c1"), tool("c2")] }));
  expect(summaryRow({ tools: 2 })).toBeTruthy();
  expect(paintedStrings(summaryRow({ tools: 2 }))).toEqual(["×2"]);
});

test("a run of reasoning alone omits the zero tool count", () => {
  render(reply({ segments: [thinking("k1"), thinking("k2")] }));
  expect(summaryRow({ thinking: 2 })).toBeTruthy();
  expect(paintedStrings(summaryRow({ thinking: 2 }))).toEqual(["×2"]);
});

// The glyph sits flush against its own count (no gap), while the kinds stay
// spaced apart by the row's own gap — tight enough that the `·` is a separator
// rather than a hole in the line.
test("each glyph sits tight against its count", () => {
  render(reply({ segments: [thinking("k1"), tool("c1")] }));
  const row = summaryRow(THINK_RUN);
  expect(StyleSheet.flatten(row.props.style).gap).toBe(4);
  const groups = row.findAll(node =>
    typeof node.type !== "string" && StyleSheet.flatten(node.props.style)?.gap === 0);
  // One per kind (the tool group and the reasoning group).
  expect(groups).toHaveLength(2);
});

// Failure context stays accessible while only counts and the chevron are drawn.
test("a failed call folds without an alert icon and keeps its expanded failure details", () => {
  render(reply({
    segments: [thinking("k1"), tool("c1", { status: "failed" }), tool("c2"), tool("c3")],
  }));
  // Three tool calls ran, one of them badly: folded into one line, counted 3.
  expect(summaryRow({ tools: 3, thinking: 1, failed: 1 })).toBeTruthy();
  expect(hasText("chat.runFailed")).toBe(false);
  const summary = summaryRow({ tools: 3, thinking: 1, failed: 1 });
  expect(countIconsIn(summary)).toBe(3);
  expect(countIconsNamed(summary, "TriangleAlert")).toBe(0);
  // The failed row keeps its own label once the run is open.
  act(() => summaryRow({ tools: 3, thinking: 1, failed: 1 }).props.onPress());
  expect(hasText("chat.runFailed")).toBe(true);
  expect(countIconsNamed(rowButton("chat.runFailed"), "TriangleAlert")).toBe(1);
});

// A failed run keeps the summary's muted counts.
test("a failed run is not tinted", () => {
  render(reply({ segments: [thinking("k1"), tool("c1", { status: "failed" }), tool("c2")] }));
  const counts = tree.root.findAll(node => node.props.children === "×2" || node.props.children === "×1");
  expect(counts).not.toHaveLength(0);
  for (const text of counts)
    expect(StyleSheet.flatten(text.props.style).color).toBe(lightColors.inkMuted);
});

// The summary shares the reply's leading edge while remaining a compact row.
test("the folded summary aligns with the reply's left edge", () => {
  render(reply({ segments: [thinking("k1"), tool("c1")] }));
  const row = summaryRow(THINK_RUN);
  const style = StyleSheet.flatten(row.props.style);
  expect(style.alignSelf).toBe("flex-start");
  expect(style.justifyContent).toBe("flex-start");
});

// Lone and live rows use the same alignment as folded activity.
test("an unfolded step row aligns with the folded summary on the left", () => {
  // One lone tool call before the prose, one lone reasoning slice after it:
  // neither reaches the two-slice minimum for folding.
  render(reply({
    segments: [tool("c1", { detail: "ls -la" }), prose("p1"), thinking("k1", "why")],
  }));
  showProcess();
  for (const label of ["chat.runCompleted", "chat.thoughtCompleted"])
    expect(railOf(rowButton(label))).toBe("flex-start");
  // A collapsed reasoning row reads exactly like the tool row beside it — glyph,
  // words, disclosure — and carries no rule hung off its label.
  const collapsed = StyleSheet.flatten(
    blockOf(rowButton("chat.thoughtCompleted"))!.props.style,
  ) as { borderRightWidth?: number; paddingRight?: number };
  expect(collapsed.borderRightWidth).toBeUndefined();
  expect(collapsed.paddingRight).toBeUndefined();
});

// A step row is the only way into the call behind it, so it carries a real touch
// target even though it draws as a single 20px line: the slop a side is what the
// 44px floor leaves over.
test("every step row extends its touch area beyond its drawn line", () => {
  render(reply({ segments: [tool("c1"), tool("c2"), prose("p1"), thinking("k1", "why")] }));
  showProcess();
  const slop = { top: (layout.touchTarget - 20) / 2, bottom: (layout.touchTarget - 20) / 2 };
  expect(summaryRow({ tools: 2 }).props.hitSlop).toEqual(slop);
  // Expanded rows and the lone reasoning slice carry it too.
  act(() => summaryRow({ tools: 2 }).props.onPress());
  expect(rowButton("chat.runCompleted").props.hitSlop).toEqual(slop);
  expect(rowButton("chat.thoughtCompleted").props.hitSlop).toEqual(slop);
});

// Timing metadata follows the reply's leading edge while the run is live.
test("the live run indicator sits on the left", () => {
  render(reply({ streaming: true, startedAt: Date.now() - 1000 }));
  const indicator = tree.root.findAll(node => node.props.children === "1s"
    || node.props.children === "chat.generating")[0]!;
  const style = StyleSheet.flatten(indicator.parent!.props.style);
  expect(style.alignSelf).toBe("flex-start");
});

// Settled stats and actions are visible without any disclosure gesture.
test("the settled footer keeps stats and actions visible on the left", () => {
  render(reply({ durationMs: 5100, outputTokens: 1234 }), { onFork: jest.fn() });
  const footer = tree.root.findAll(node => node.props.children === "5s · chat.tokens")[0]!;
  const style = StyleSheet.flatten(footer.parent!.props.style);
  expect(style.alignSelf).toBe("flex-start");
  expect(style.justifyContent).toBe("flex-start");
  const copy = tree.root.findAll(node => node.props.accessibilityLabel === "chat.copyResponse")[0]!;
  const fork = tree.root.findAll(node => node.props.accessibilityLabel === "chat.fork")[0]!;
  expect(copy).toBeDefined();
  expect(fork).toBeDefined();
});

// Opening a run keeps its summary anchored and its revealed content unchanged.
test("opening a run keeps the summary on the left and preserves its revealed content", () => {
  render(reply({
    segments: [thinking("k1", "why it broke"), tool("c1", { detail: "ls -la" })],
  }));
  expect(StyleSheet.flatten(summaryRow(THINK_RUN).props.style).alignSelf).toBe("flex-start");
  act(() => summaryRow(THINK_RUN).props.onPress());
  // The line the user just tapped is still where it was.
  expect(StyleSheet.flatten(summaryRow(THINK_RUN).props.style).alignSelf).toBe("flex-start");

  // ...and everything it opened is reading content on the left.
  expect(railOf(rowButton("chat.thoughtCompleted"))).toBeUndefined();
  act(() => rowButton("chat.thoughtCompleted").props.onPress());
  const reasoning = tree.root.findAll(host => host.props.children === "why it broke")[0]!;
  expect(railOf(reasoning)).toBeUndefined();
  // The tool row's own expanded command is left-aligned too.
  act(() => rowButton("chat.runCompleted").props.onPress());
  const command = tree.root.findAll(host => host.props.children === "ls -la")[0]!;
  expect(railOf(command)).toBeUndefined();
  // Neither revealed body draws a rule, and the reasoning indents exactly like a
  // tool row's revealed target: the two kinds of work read the same way.
  const reasoningStyle = StyleSheet.flatten(reasoning.props.style) as { borderLeftWidth?: number; paddingLeft?: number };
  const commandStyle = StyleSheet.flatten(command.props.style) as { borderLeftWidth?: number; paddingLeft?: number };
  expect(reasoningStyle.borderLeftWidth).toBeUndefined();
  expect(commandStyle.borderLeftWidth).toBeUndefined();
  expect(reasoningStyle.paddingLeft).toBe(commandStyle.paddingLeft);
});

// A file tool only becomes useful when its target is visible. The target takes
// its own line below the header: inline it claimed the row's leftover width with
// `flex: 1`, which resolves to zero inside the shrink-wrapped rail badge and hid
// the file name entirely.
test.each(["read", "write", "edit"])("opening a %s tool reveals its file name", kind => {
  render(reply({
    segments: [tool("c1", {
      name: kind,
      detail: "/w/agent/src/compaction/issue-audit-2026-09-16-with-a-long-filename.md",
      complete: true,
      status: "completed",
    })],
  }));
  expect(railOf(rowButton(`chat.${kind}Completed`))).toBe("flex-start");
  expect(hasText("issue-audit-2026-09-16-with-a-long-filename.md")).toBe(false);
  act(() => rowButton(`chat.${kind}Completed`).props.onPress());
  const name = "issue-audit-2026-09-16-with-a-long-filename.md";
  expect(hasText(name)).toBe(true);
  // Revealed content is reading content, so the row left the rail to make room.
  expect(railOf(rowButton(`chat.${kind}Completed`))).toBeUndefined();
  const target = tree.root.findAll(host => host.props.children === name)[0]!;
  // The name wraps: nothing clips it to one line of a rail badge.
  expect(target.props.numberOfLines).toBeUndefined();
  expect(StyleSheet.flatten(target.props.style).maxHeight).toBeUndefined();
  expect(StyleSheet.flatten(target.props.style).overflow).not.toBe("hidden");
  // …and it is a line of its own, not a cell squeezed in beside the label: the
  // header the user taps holds the glyph, the words and the chevron, nothing else.
  expect(rowButton(`chat.${kind}Completed`).findAll(inner => inner.props.children === name)).toHaveLength(0);
  expect(StyleSheet.flatten(target.props.style).flex).toBeUndefined();
});

// A burst of one file kind is the same story for every child it lists.
test("view_image is shown as a read row with its file name", () => {
  render(reply({
    segments: [tool("c1", {
      name: "view_image",
      detail: "/w/docs/chart.png",
      complete: true,
      status: "completed",
    })],
  }));
  expect(rowButton("chat.readCompleted")).toBeTruthy();
  act(() => rowButton("chat.readCompleted").props.onPress());
  expect(hasText("chart.png")).toBe(true);
});

// A burst of one file kind is the same story for every child it lists.
test("opening a file burst lists every child file name", () => {
  render(reply({
    segments: [tool("c1", {
      name: "edit",
      complete: true,
      status: "completed",
      count: 2,
      children: [
        { name: "edit", complete: true, status: "completed", detail: "/w/one.rs" },
        { name: "edit", complete: true, status: "completed", detail: "/w/issue-audit-2026-09-16-with-a-long-filename.md" },
      ],
    })],
  }));
  // The burst row reads "Edited 2×" (short verb + count), not the bare label.
  act(() => rowButton("chat.stepEdit 2×").props.onPress());
  expect(hasText("one.rs")).toBe(true);
  const name = "issue-audit-2026-09-16-with-a-long-filename.md";
  expect(hasText(name)).toBe(true);
  const target = tree.root.findAll(host => host.props.children === name)[0]!;
  expect(target.props.numberOfLines).toBeUndefined();
  expect(target.props.selectable).toBe(true);
});

test("a run with no failure carries no alert", () => {
  render(reply({ segments: [thinking("k1"), tool("c1")] }));
  // Two count glyphs and one chevron — no alert glyph riding along.
  expect(countIconsIn(summaryRow(THINK_RUN))).toBe(3);
});

// The tail of an in-flight reply is the slice being written right now: folding it
// would hide live progress behind the summary.
test("only the live tail subscribes to streaming Markdown presentation", () => {
  render(reply({ streaming: true, segments: [prose("first"), thinking("thought"), prose("tail")] }));
  const markdown = tree.root.findAll(node => (node.type as unknown) === "MarkdownText");
  expect(markdown.map(node => node.props.streaming)).toEqual([false, true]);
});

test("the elapsed-time label ticks once per second and sleeps in background", () => {
  jest.useFakeTimers();
  const originalActivity = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  let change!: (state: AppStateStatus) => void;
  const remove = jest.fn();
  const listener = jest.spyOn(AppState, "addEventListener").mockImplementation((_type, callback) => {
    change = callback as typeof change;
    return { remove };
  });
  const interval = jest.spyOn(global, "setInterval");
  try {
    render(reply({ streaming: true, startedAt: Date.now() - 1000 }));
    expect(interval).toHaveBeenLastCalledWith(expect.any(Function), 1000);
    act(() => { jest.advanceTimersByTime(0); change("background"); });
    expect(jest.getTimerCount()).toBe(0);
    act(() => change("active"));
    expect(interval).toHaveBeenCalledTimes(2);
    act(() => tree.unmount());
    expect(remove).toHaveBeenCalledTimes(1);
    act(() => jest.advanceTimersByTime(0));
    expect(jest.getTimerCount()).toBe(0);
  } finally {
    listener.mockRestore(); interval.mockRestore();
    Object.defineProperty(AppState, "currentState", originalActivity);
    jest.useRealTimers();
  }
});

test("the slice a streaming reply is still on stays visible", () => {
  render(reply({ streaming: true, segments: [thinking("k1"), tool("c1"), thinking("k2")] }));
  expect(summaryRow(THINK_RUN)).toBeTruthy();
  expect(hasText("chat.thinking")).toBe(true);
  expect(hasText("chat.thoughtCompleted")).toBe(false);
});

// A call whose result never arrives keeps `status: "running"` in the projection
// — no event will ever say otherwise. What settles it is the reply: once the
// reply has stopped, nothing is running any more, and a row that still claimed
// it was would read as live work in a reply the reader just watched end.
test("a settled reply's unfinished call reads as interrupted, not running", () => {
  render(reply({ segments: [tool("c1", { complete: false, status: "running" })] }));
  expect(hasText("chat.toolInterrupted")).toBe(true);
  expect(hasText("chat.runningCommand")).toBe(false);
});

test("a call the projection reports as interrupted reads as interrupted while the reply still streams", () => {
  // The projection knows this one stopped without reporting (a later call
  // reported, or the run ended), so the row must not wait for the whole reply to
  // settle before it says so.
  render(reply({ segments: [tool("c1", { complete: true, status: "interrupted" })] }));
  expect(hasText("chat.toolInterrupted")).toBe(true);
  expect(hasText("chat.runCompleted")).toBe(false);
});

test("a streaming reply's unfinished call is the one that is running", () => {
  render(reply({ streaming: true, segments: [tool("c1", { complete: false, status: "running" })] }));
  expect(hasText("chat.runningCommand")).toBe(true);
  expect(hasText("chat.toolInterrupted")).toBe(false);
});

test("a mid-run history preview has a generating footer even before the start timestamp arrives", () => {
  render(reply({ streaming: true }));
  expect(hasText("chat.generating")).toBe(true);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "chat.copyResponse")).toHaveLength(0);
});

test("terminal update replaces the timer with copy and authoritative duration", () => {
  render(reply({ streaming: true, startedAt: Date.now() - 1000 }));
  act(() => tree.update(createElement(TimelineCard, { item: reply({ streaming: false, durationMs: 5100 }) })));
  expect(hasText("5s")).toBe(true);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "chat.copyResponse").length).toBeGreaterThan(0);
});

test("legacy history without timing metadata shows completed instead of a blank footer", () => {
  render(reply({}));
  expect(hasText("chat.responseCompleted")).toBe(true);
});

test("a reply with nothing to draw draws no card at all, not a lone footer", () => {
  // The live lane materializes an accumulator for every run an envelope names,
  // so a run that never wrote a word still becomes an item — and once it
  // settles with no prose, no slices, no clock, no token count and no verdict,
  // the only thing left to render is the footer's fallback label. Measured on a
  // phone (2026-11-15): a bare "completed" card sat under a finished reply,
  // below a compaction divider that had itself been drawn in the wrong place.
  // Durable history never draws such a row (`messageToItems` drops it), so the
  // renderer must not invent one either.
  render(reply({ id: "ghost", text: "" }));
  expect(tree.toJSON()).toBeNull();
  // The same holds when the only slice it carries is blank prose: whitespace
  // paints nothing, so the card would still be the footer alone.
  act(() => {
    tree.update(createElement(TimelineCard, {
      item: reply({ text: "   ", segments: [{ id: "s1", kind: "text", text: "   " }] }),
      onFork: () => { },
    }));
  });
  expect(tree.toJSON()).toBeNull();
});

test("an empty reply keeps its card while it is live or once it has a verdict", () => {
  // Emptiness while the run is in flight is the generating indicator, not a defect.
  render(reply({ text: "", streaming: true }));
  expect(hasText("chat.generating")).toBe(true);
  // A verdict is content even without words.
  act(() => {
    tree.update(createElement(TimelineCard, { item: reply({ text: "", failed: true, error: "boom" }), onFork: () => { } }));
  });
  expect(tree.toJSON()).not.toBeNull();
});

// The whole report, end to end: a run whose terminal never arrived, then the
// next prompt's run on the same session. The phone used to draw two generating
// dots here — one of them still counting hours after the run that owned it had
// been replaced. At most one reply can be streaming, and the projection (not
// this row) is what knows it.
test("two runs in one session leave one live indicator, not two", () => {
  type Event = Parameters<typeof applyStreamEvent>[1];
  const stream = (state: ReturnType<typeof emptyTimeline>, event: Event) =>
    applyStreamEvent(state, event);
  let timeline = stream(emptyTimeline(), {
    type: "agent_start", data: "{}", runId: "run-old", idx: 0,
  });
  timeline = stream(timeline, {
    type: "text_chunk", data: JSON.stringify({ text: "older reply" }), runId: "run-old", idx: 1,
  });
  timeline = stream(timeline, {
    type: "tool_start", data: JSON.stringify({ tool_id: "c1", tool_name: "shell" }), runId: "run-old", idx: 2,
  });
  // `agent_end` for run-old never arrives; the next prompt starts a new run.
  timeline = stream(timeline, {
    type: "agent_start", data: "{}", runId: "run-new", idx: 0,
  });
  timeline = stream(timeline, {
    type: "text_chunk", data: JSON.stringify({ text: "newer reply" }), runId: "run-new", idx: 1,
  });

  const replies = timeline.items.filter(item => item.kind === "message" && item.role === "assistant");
  expect(replies).toHaveLength(2);
  act(() => {
    tree = create(createElement(View, null,
      replies.map(item => createElement(TimelineCard, { item, key: item.id }))));
  });
  // One live clock, and no claim that the abandoned call is still running.
  expect(dots()).toBe(1);
  expect(countText("chat.toolInterrupted")).toBe(1);
  expect(countText("chat.runningCommand")).toBe(0);
  expect(countText("chat.runCompleted")).toBe(0);
});

const compaction = (fields: Partial<Extract<TimelineSegment, { kind: "compaction" }>> = {}): TimelineSegment => ({
  id: "cp",
  kind: "compaction",
  status: "completed",
  ...fields,
});

test("a committed compaction divider reports both token counts", () => {
  render(reply({
    segments: [compaction({ tokensBefore: 190_000, tokensAfter: 20_000 })],
  }));
  expect(hasText("Context compacted · 190,000 → 20,000 tokens (estimated)")).toBe(true);
});

test("a compaction divider with no post-compaction estimate keeps the count it has", () => {
  // A released run journal's `compaction_end` carries only `tokens_before`.
  render(reply({ segments: [compaction({ tokensBefore: 190_000 })] }));
  expect(hasText("Context compacted · 190,000 tokens")).toBe(true);
});

test("a second copy tap restarts the feedback instead of clearing it early", async () => {
  jest.useFakeTimers();
  try {
    render(reply({ id: "a1", text: "answer", streaming: false }));
    const copy = () => tree.root.findAll(node =>
      node.props.accessibilityLabel === "chat.copyResponse" && typeof node.props.onPress === "function")[0]!;
    await act(async () => { copy().props.onPress(); });
    // Half-way through the flash the user copies again.
    await act(async () => { jest.advanceTimersByTime(700); });
    await act(async () => { copy().props.onPress(); });
    await act(async () => { jest.advanceTimersByTime(700); });
    const confirmed = () => countIconsNamed(tree.root, "Check") > 0;
    // The first flash's deadline has passed, but the confirmation must still be
    // showing: the copy the user just made has not been acknowledged for its own
    // full beat. Without cancelling the first timer the check would already have
    // flipped back, i.e. tapping copy would look like it did nothing.
    expect(confirmed()).toBe(true);
    await act(async () => { jest.advanceTimersByTime(700); });
    expect(confirmed()).toBe(false);
  } finally { jest.useRealTimers(); }
});

test("a manual compaction divider reports both counts too", () => {
  render(reply({
    segments: [compaction({ tokensBefore: 33_064, tokensAfter: 9_250, trigger: "manual" })],
  }));
  expect(hasText("Manually compacted · 33,064 → 9,250 tokens (estimated)")).toBe(true);
});

test("a stranded manual compaction says it did not finish, not that it is running", () => {
  // The client never saw this compaction's terminal frame (the agent restarted
  // mid-summary) and settled it from the session state. The divider must not
  // keep reading "compacting" under a finished reply.
  render(reply({ segments: [compaction({ trigger: "manual", status: "interrupted" })] }));
  expect(hasText("Context compaction did not finish")).toBe(true);
  expect(countText("chat.manuallyCompacting")).toBe(0);
});

/**
 * A lean history page omits a shell call's arguments, so the row arrives with
 * no target. Tapping it must fetch the command by the call's identity and show
 * it; a fetch that fails (offline, or a desktop without the command) must
 * leave the row exactly as it was — never block the list, never reject.
 */
describe("a tool row whose target the lean page omitted", () => {
  const trimmedShell = (fields: Partial<TimelineToolRow> = {}): TimelineSegment =>
    tool("c1", {
      detail: undefined,
      toolCallId: "call_1",
      runId: "run_1",
      ...fields,
    });

  test("fetches the command when opened, shows it, and never asks twice", async () => {
    const resolveToolTarget = jest.fn(async () => "ls -la /tmp");
    render(reply({ segments: [trimmedShell()] }), { onResolveToolTarget: resolveToolTarget });
    // Nothing is shown up front: the command is not in the page.
    expect(hasText("ls -la /tmp")).toBe(false);
    const row = rowButton("chat.runCompleted");
    expect(row.props.disabled).toBe(false);
    await act(async () => { row.props.onPress(); });
    expect(resolveToolTarget).toHaveBeenCalledWith("call_1", "run_1");
    expect(hasText("ls -la /tmp")).toBe(true);
    // Collapse and re-open: the row already holds the command, so the resolver
    // is not asked again.
    act(() => rowButton("chat.runCompleted").props.onPress());
    act(() => rowButton("chat.runCompleted").props.onPress());
    expect(resolveToolTarget).toHaveBeenCalledTimes(1);
    expect(hasText("ls -la /tmp")).toBe(true);
  });

  test("a failed fetch leaves the row untouched and never blocks the reply", async () => {
    const resolveToolTarget = jest.fn(async () => {
      throw new Error("Unsupported command: get_tool_call_args");
    });
    // One step row beside prose (a second step row would fold into a run
    // summary, which is not what this test is about).
    render(reply({ segments: [trimmedShell(), prose("t1", "answer")] }), {
      onResolveToolTarget: resolveToolTarget,
    });
    showProcess();
    await act(async () => { rowButton("chat.runCompleted").props.onPress(); });
    expect(resolveToolTarget).toHaveBeenCalledTimes(1);
    // The row is still the collapsed badge it was, with no invented target, and
    // the rest of the reply rendered regardless.
    const row = rowButton("chat.runCompleted");
    expect(railOf(row)).toBe("flex-start");
    // The prose beside it still rendered (MarkdownText is a host stub here).
    expect(
      tree.root
        .findAll(node => (node.type as unknown) === "MarkdownText")
        .some(node => node.props.text === "answer"),
    ).toBe(true);
    expect(hasText("Unsupported command: get_tool_call_args")).toBe(false);
    // It stays tappable: a later attempt (reconnected, newer desktop) may work.
    expect(row.props.disabled).toBe(false);
  });

  test("a row with no call identity is not tappable and never resolves", () => {
    const resolveToolTarget = jest.fn(async () => "should not be asked for");
    render(reply({ segments: [tool("c1", { detail: undefined })] }), {
      onResolveToolTarget: resolveToolTarget,
    });
    const row = rowButton("chat.runCompleted");
    expect(row.props.disabled).toBe(true);
    expect(resolveToolTarget).not.toHaveBeenCalled();
  });

  // A burst folds several shell calls into "运行 2 次". On a lean page none of
  // them carries its command, and the group row has no call identity of its
  // own — so without a per-child affordance the whole burst read "已运行" twice
  // with no way to find out what ran.
  const shellBurst = (children: TimelineToolRow[]): TimelineSegment =>
    tool("c1", { count: children.length, children });
  const child = (fields: Partial<TimelineToolRow>): TimelineToolRow => ({
    name: "shell", complete: true, status: "completed", ...fields,
  });

  test("a burst child whose command the page dropped fetches its own", async () => {
    const resolveToolTarget = jest.fn(async (id: string) => `cmd from ${id}`);
    render(
      reply({ segments: [shellBurst([
        child({ toolCallId: "call_a", runId: "run_1" }),
        child({ toolCallId: "call_b", runId: "run_1" }),
      ])] }),
      { onResolveToolTarget: resolveToolTarget },
    );
    act(() => rowButton("chat.stepRun 2×").props.onPress());
    // Both children are labels: the page carried no command, and nothing is
    // asked for until the reader opens one.
    expect(rowButtons("chat.runCompleted")).toHaveLength(2);
    expect(resolveToolTarget).not.toHaveBeenCalled();

    const rows = rowButtons("chat.runCompleted");
    await act(async () => { rows[0]!.props.onPress(); });
    expect(resolveToolTarget).toHaveBeenCalledWith("call_a", "run_1");
    expect(hasText("cmd from call_a")).toBe(true);
    // The sibling is untouched — each child pays for its own command.
    expect(resolveToolTarget).toHaveBeenCalledTimes(1);
    expect(hasText("cmd from call_b")).toBe(false);

    // The fetched child now shows its command, so the remaining label is the
    // sibling's.
    const remaining = rowButtons("chat.runCompleted");
    expect(remaining).toHaveLength(1);
    await act(async () => { remaining[0]!.props.onPress(); });
    expect(resolveToolTarget).toHaveBeenLastCalledWith("call_b", "run_1");
    expect(hasText("cmd from call_b")).toBe(true);
    expect(rowButtons("chat.runCompleted")).toHaveLength(0);
  });

  test("a burst child whose own command cannot be fetched stays the label it was", async () => {
    const resolveToolTarget = jest.fn(async () => {
      throw new Error("Unsupported command: get_tool_call_args");
    });
    render(
      reply({ segments: [shellBurst([
        child({ toolCallId: "call_a", runId: "run_1" }),
        child({ toolCallId: "call_b", runId: "run_1" }),
      ])] }),
      { onResolveToolTarget: resolveToolTarget },
    );
    act(() => rowButton("chat.stepRun 2×").props.onPress());
    const rows = rowButtons("chat.runCompleted");
    expect(rows).toHaveLength(2);
    await act(async () => { rows[0]!.props.onPress(); });
    // The command is a convenience, so a failed fetch leaves the affordance
    // exactly as it was — and never surfaces an unhandled rejection for a tap
    // the user cannot do anything about.
    expect(resolveToolTarget).toHaveBeenCalledWith("call_a", "run_1");
    expect(rowButtons("chat.runCompleted")).toHaveLength(2);
    expect(hasText("cmd from call_a")).toBe(false);
  });

  test("a burst child that already carries its command is a plain line", () => {
    const resolveToolTarget = jest.fn(async () => "never");
    render(
      reply({ segments: [shellBurst([
        child({ detail: "cmd one", toolCallId: "call_a", runId: "run_1" }),
        child({ detail: "cmd two", toolCallId: "call_b", runId: "run_1" }),
      ])] }),
      { onResolveToolTarget: resolveToolTarget },
    );
    act(() => rowButton("chat.stepRun 2×").props.onPress());
    expect(hasText("cmd one")).toBe(true);
    expect(hasText("cmd two")).toBe(true);
    expect(rowButtons("chat.runCompleted")).toHaveLength(0);
    expect(resolveToolTarget).not.toHaveBeenCalled();
  });

  test("a burst child with no call identity stays a label", () => {
    render(
      reply({ segments: [shellBurst([
        child({ toolCallId: "call_a", runId: "run_1" }),
        child({}),
      ])] }),
      { onResolveToolTarget: jest.fn(async () => "never") },
    );
    act(() => rowButton("chat.stepRun 2×").props.onPress());
    expect(countText("chat.runCompleted")).toBe(2);
    // Only the child that carries an identity can ask for anything.
    expect(rowButtons("chat.runCompleted")).toHaveLength(1);
  });
});
