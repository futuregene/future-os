import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Text } from "react-native";
import { AppWidgetCard } from "../AppWidgetCard";

jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { time?: string }) =>
      options?.time ? `${key}: ${options.time}` : key,
    i18n: { language: "en" },
  }),
}));

let tree: ReactTestRenderer | undefined;

function render(state: Parameters<typeof AppWidgetCard>[0]["state"]) {
  act(() => {
    tree = create(createElement(AppWidgetCard, { state }));
  });
}

function paintedTexts(): string[] {
  return tree!.root.findAllByType(Text).map(node => Array.isArray(node.props.children)
    ? node.props.children.filter((part: unknown) => typeof part === "string").join("")
    : String(node.props.children ?? ""));
}

afterEach(() => {
  act(() => { tree?.unmount(); });
  tree = undefined;
});

test("renders metrics, text and the update time without a WebView", () => {
  const updatedAt = new Date(2026, 11, 21, 9, 30).getTime();
  render({
    loading: false,
    error: null,
    summary: {
      appId: "system-monitor",
      metrics: [
        { label: "CPU", value: "12%" },
        { label: "内存", value: "48%" },
      ],
      text: "All systems nominal",
      updatedAt,
      fetchedAt: 1,
    },
  });
  const texts = paintedTexts();
  expect(texts).toEqual(expect.arrayContaining(["CPU", "12%", "内存", "48%", "All systems nominal"]));
  const updated = texts.find(text => text.startsWith("apps.widget.updated: "));
  expect(updated).toBeDefined();
  expect(updated).toMatch(/\d{1,2}:\d{2}/);
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget")).toHaveLength(1);
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-stale")).toHaveLength(0);
});

test("shows a loading state before the first summary arrives", () => {
  render(undefined);
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-loading")).toHaveLength(1);
  expect(paintedTexts()).toContain("apps.widget.loading");

  act(() => { tree?.unmount(); });
  render({ loading: true });
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-loading")).toHaveLength(1);
});

test("falls back to a compact unavailable note after a failed first read", () => {
  render({ loading: false, error: "host down" });
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-error")).toHaveLength(1);
  expect(paintedTexts()).toContain("apps.widget.unavailable");
});

test("keeps a stale summary visible and marks it unavailable when refresh fails", () => {
  render({
    loading: false,
    error: "host down",
    summary: {
      appId: "a",
      metrics: [{ label: "CPU", value: "3%" }],
      updatedAt: null,
      fetchedAt: new Date(2026, 11, 21, 9, 30).getTime(),
    },
  });
  expect(paintedTexts()).toEqual(expect.arrayContaining(["CPU", "3%", "apps.widget.unavailable"]));
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-stale")).toHaveLength(1);
});

test("shows an explicit empty state for a summary with no fields", () => {
  render({
    loading: false,
    error: null,
    summary: {
      appId: "a",
      metrics: [],
      text: null,
      updatedAt: null,
      fetchedAt: new Date(2026, 11, 21, 9, 30).getTime(),
    },
  });
  expect(tree!.root.findAll(node => typeof node.type === "string" && node.props.testID === "apps-widget-empty")).toHaveLength(1);
  expect(paintedTexts()).toContain("apps.widget.empty");
});
