import { createElement, type ComponentProps } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Modal, StyleSheet, View } from "react-native";
import { SessionUsageSheet } from "../components/SessionUsageSheet";
import { layout } from "../../../theme/tokens";

jest.mock("lucide-react-native", () => ({ X: "X" }));
jest.mock("react-native-safe-area-context", () => ({
  useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 20, right: 10 }),
}));

const usage = {
  inputTokens: 1_000_000,
  outputTokens: 100_000,
  cacheReadTokens: 200_000,
  cacheWriteTokens: 50_000,
  costCny: 98.76,
  providerCredits: 12.3456,
  estimatedCostCny: 1.2345,
  costInputCny: 0.75,
  costOutputCny: 0.4,
  costCacheReadCny: 0.08,
  costCacheWriteCny: 0.0045,
};
const props = {
  title: "Priced conversation",
  usage,
  visible: true,
  onClose: jest.fn(),
  t: ((key: string) => key) as unknown as ComponentProps<typeof SessionUsageSheet>["t"],
};
let tree: ReactTestRenderer;
beforeEach(() => {
  jest.clearAllMocks();
  act(() => { tree = create(createElement(SessionUsageSheet, props)); });
});
afterEach(() => act(() => tree.unmount()));
const press = (label: string) =>
  tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0]!;
/** Every string rendered by the sheet, in tree order. */
const texts = () => tree.root.findAll(node => typeof node.children[0] === "string").map(node => node.children[0] as string);
// The sheet formats token counts in the runtime's default locale, so assert
// against the same formatter rather than hard-coding a grouping separator.
const count = (value: number) => new Intl.NumberFormat(undefined).format(value);

test("splits the tokens by category and names the conversation it accounts for", () => {
  const rendered = texts();
  // The non-cached input remainder is what the input row bills.
  expect(rendered).toContain(count(750_000));
  expect(rendered).toContain("¥0.75");
  expect(rendered).toContain(count(100_000));
  expect(rendered).toContain("¥0.4");
  expect(rendered).toContain("¥0.08");
  expect(rendered).toContain("¥0.0045");
  expect(rendered).toContain("¥1.2345");
  expect(rendered).toContain("chat.usageHint");
  expect(rendered).toContain("Priced conversation");

  // Only the two accounting actions: closing the sheet, and nothing that
  // edits the conversation (renaming stays in the top bar).
  const actions = tree.root.findAll(node => typeof node.props.onPress === "function" && node.props.accessibilityRole === "button");
  expect(actions.map(node => node.props.accessibilityLabel)).toEqual(["common.close"]);
  act(() => press("common.close").props.onPress());
  expect(props.onClose).toHaveBeenCalledTimes(1);
});

function updateUsage(next: ComponentProps<typeof SessionUsageSheet>["usage"]) {
  act(() => { tree.update(createElement(SessionUsageSheet, { ...props, usage: next })); });
}

const totals = () => {
  const rendered = texts();
  return rendered.slice(rendered.indexOf("chat.usageApiEstimate"), rendered.indexOf("chat.usageHint"));
};

test("separates Future credits from the CNY estimate without using the legacy mixed total", () => {
  expect(texts()).toContain("chat.usageCostEstimate");
  expect(totals()).toEqual(["chat.usageApiEstimate", "¥1.2345", "chat.usageCredits", "12.3456"]);
  expect(texts().join(" ")).not.toContain("98.76");
});

test("keeps both estimates, the OpenCode record and credits separate, including zero and unknown", () => {
  updateUsage({ ...usage, estimatedCostUsd: 1.2345 / 7, openCodeCostUsd: 0.00732 });
  expect(totals()).toEqual(["chat.usageApiEstimate", "¥1.2345", "/ ", "$0.176357", "chat.usageOpenCode", "$0.00732", "chat.usageCredits", "12.3456"]);
  updateUsage({ ...usage, providerCredits: undefined, openCodeCostUsd: 0, openCodePartial: true, estimatedCostUsd: 0.00000002 });
  expect(totals()).toContain("$<0.000001");
  expect(totals().slice(-3)).toEqual(["chat.usageOpenCode", "chat.usagePartial", "$0"]);
  expect(texts()).not.toContain("chat.usageCredits");
  updateUsage({ ...usage, providerCredits: undefined, openCodePartial: true });
  expect(totals().slice(-2)).toEqual(["chat.usageOpenCode", "chat.usageUnknown"]);
});

test("marks an agy-only estimate in both currencies when the host excludes title calls", () => {
  const estimate = { ...usage, providerCredits: undefined, estimatedCostUsd: 1.2345 / 7 };
  updateUsage({ ...estimate, estimatePartial: true });
  expect(totals()).toEqual(["chat.usageApiEstimate", "chat.usagePartial", "¥1.2345", "/ ", "$0.176357"]);
  updateUsage({ ...estimate, estimatePartial: false });
  expect(totals()).toEqual(["chat.usageApiEstimate", "¥1.2345", "/ ", "$0.176357"]);
});

test("marks only the partial figure, including reported zero", () => {
  updateUsage({ ...usage, providerCredits: 0, creditsPartial: true });
  expect(totals()).toEqual(["chat.usageApiEstimate", "¥1.2345", "chat.usageCredits", "chat.usagePartial", "0"]);
  updateUsage({
    ...usage, providerCredits: undefined, estimatedCostCny: 0, estimatePartial: true,
    costInputCny: 0, costOutputCny: 0, costCacheReadCny: 0, costCacheWriteCny: 0,
  });
  expect(totals()).toEqual(["chat.usageApiEstimate", "chat.usagePartial", "¥0"]);
  expect(texts().filter(value => value === "¥0")).toHaveLength(5);
});

test("does not invent either total for legacy state", () => {
  updateUsage({ ...usage, providerCredits: undefined, estimatedCostCny: undefined });
  expect(totals()).toEqual(["chat.usageApiEstimate", "chat.usageUnknown"]);
  expect(texts().join(" ")).not.toContain("98.76");
  expect(texts()).toContain("¥0.75");
  expect(texts()).toContain(count(750_000));
});

test("the sheet pads its bottom edge by the inset the provider reports", () => {
  // A Modal is its own native window, so a `SafeAreaView` inside it resolves no
  // insets (see `components/previewInsets.ts`); the total row would otherwise
  // end up in the gesture strip.
  const overlay = tree.root.findAll(node =>
    StyleSheet.flatten(node.props.style)?.justifyContent === "flex-end",
  )[0]!;
  expect(StyleSheet.flatten(overlay.props.style)).toMatchObject({
    paddingTop: 24 + layout.gutter,
    paddingBottom: 34 + layout.gutter,
    paddingLeft: 20 + layout.gutter,
    paddingRight: 10 + layout.gutter,
  });
});

test("reports credits without inventing CNY amounts when the API estimate is unknown", () => {
  updateUsage({
    ...usage, estimatedCostCny: undefined,
    costInputCny: 0, costOutputCny: 0, costCacheReadCny: 0, costCacheWriteCny: 0,
  });
  expect(texts().filter(value => value === "—")).toHaveLength(4);
  expect(texts().join(" ")).not.toContain("¥");
  expect(totals()).toEqual(["chat.usageApiEstimate", "chat.usageUnknown", "chat.usageCredits", "12.3456"]);
});

test("reports missing usage instead of an empty table", () => {
  updateUsage(null);
  const rendered = texts();
  expect(rendered).toContain("chat.usageUnavailable");
  expect(rendered).not.toContain("chat.usageCredits");
  expect(rendered).not.toContain("chat.usageCostEstimate");
});

test("stays a bounded, dismissible modal sheet", () => {
  expect(tree.root.findByType(Modal).props.animationType).toBe("slide");
  const surface = tree.root.findAllByType(View).find(node => node.props.accessibilityViewIsModal)!;
  expect(StyleSheet.flatten(surface.props.style)).toMatchObject({ maxWidth: 560, maxHeight: "85%" });
  act(() => tree.root.findByType(Modal).props.onRequestClose());
  expect(props.onClose).toHaveBeenCalledTimes(1);
});
