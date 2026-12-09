import { createElement, type ComponentProps } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Keyboard, Modal, ScrollView, StyleSheet, Text, View } from "react-native";
import { ModelSelectorSheet } from "../components/ModelSelectorSheet";

jest.mock("lucide-react-native", () => ({ Check: "Check", X: "X" }));
jest.mock("react-native-safe-area-context", () => ({
  useSafeAreaInsets: () => ({ top: 12, bottom: 24, left: 0, right: 0 }),
}));
jest.mock("../../../remote/RemoteContext", () => ({ useRemote: jest.fn() }));

const remote = {
  modelId: "provider/model-a",
  models: [
    { id: "model-a", provider: "provider", label: "A long model name" },
    { id: "model-b", provider: "provider" },
  ],
  thinkingLevel: "high",
  setModel: jest.fn(),
  setThinkingLevel: jest.fn(),
};
const setSelector = jest.fn();
const props = {
  selector: "model", setSelector, remote, t: (key: string) => key,
} as unknown as ComponentProps<typeof ModelSelectorSheet>;
let tree: ReactTestRenderer;
beforeEach(() => {
  jest.clearAllMocks();
  act(() => { tree = create(createElement(ModelSelectorSheet, props)); });
});
afterEach(() => act(() => tree.unmount()));
const options = () => tree.root.findAll(node => node.props.accessibilityRole === "radio" && node.props.onPress);

test("bottom sheet is bounded, scrollable and has an explicit accessible close action", () => {
  expect(tree.root.findByType(Modal).props.animationType).toBe("slide");
  expect(tree.root.findAllByType(ScrollView)).toHaveLength(1);
  const surface = tree.root.findAllByType(View).find(node => node.props.accessibilityViewIsModal)!;
  expect(StyleSheet.flatten(surface.props.style)).toMatchObject({ maxWidth: 560, maxHeight: "85%" });
  const close = tree.root.findAll(node => node.props.accessibilityLabel === "common.close" && node.props.onPress)[0]!;
  act(() => close.props.onPress());
  expect(setSelector).toHaveBeenCalledWith(null);
});

test.each(["model", "thinking"] as const)("system back dismisses only the %s sheet without changing a setting", selector => {
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, selector })));
  act(() => tree.root.findByType(Modal).props.onRequestClose());
  expect(setSelector).toHaveBeenCalledWith(null);
  expect(remote.setModel).not.toHaveBeenCalled();
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
});

test("model selection exposes checked state and preserves the provider-qualified identity", () => {
  expect(options()[0]!.props.accessibilityState.checked).toBe(true);
  expect(options()[1]!.props.accessibilityState.checked).toBe(false);
  act(() => options()[1]!.props.onPress());
  expect(remote.setModel).toHaveBeenCalledWith("provider/model-b");
  expect(setSelector).toHaveBeenCalledWith(null);
});

test("model and thinking sheets only expose their own choices", () => {
  expect(options()).toHaveLength(2);
  act(() => options()[1]!.props.onPress());
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
  remote.setModel.mockClear();
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, selector: "thinking" })));
  expect(options()).toHaveLength(6);
  act(() => options()[5]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("xhigh");
  expect(remote.setModel).not.toHaveBeenCalled();
});

test("an intentionally empty model catalogue removes stale choices and explains the empty sheet", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, remote: { ...props.remote, models: [] } })));
  expect(options()).toHaveLength(0);
  expect(tree.root.findAll(node => node.props.children === "connection.noModels").length).toBeGreaterThan(0);
});

test("a model row carries the catalogue's own reason, in the reader's language", () => {
  // What tells two similar names apart is the platform's one-line blurb, not the
  // provider id both rows share. A model no catalogue describes keeps the
  // provider as its sub-line rather than an empty one.
  const withBlurb = [
    { id: "kimi-k3.1-pro", provider: "future", label: "Kimi", description: "能力最强，价格稍贵", descriptionEn: "The most capable model; costs a bit more" },
    { id: "model-b", provider: "local-vllm" },
  ];
  const render = (language?: string) => act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    remote: { ...props.remote, models: withBlurb },
    language,
  })));
  render("zh");
  expect(tree.root.findAll(node => node.props.children === "能力最强，价格稍贵").length).toBeGreaterThan(0);
  render("en");
  expect(tree.root.findAll(node => node.props.children === "The most capable model; costs a bit more").length).toBeGreaterThan(0);
  // The undescribed model still says where it comes from.
  expect(tree.root.findAll(node => node.props.children === "local-vllm").length).toBeGreaterThan(0);
});

test("the sheet groups the platform's models ahead of the reader's own", () => {
  // The host sends the order; the sheet only labels the two runs. Headings
  // appear because both exist — and only then (see the flat-list cases above).
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    remote: {
      ...props.remote,
      models: [
        { id: "llama", provider: "local-vllm", label: "Llama", description: "Lab-hosted" },
        { id: "kimi-k3.1-pro", provider: "future", label: "Kimi", isDefault: true },
        { id: "deepseek-flash", provider: "future", label: "DeepSeek Flash", recommended: true },
      ],
    },
  })));
  const labels = options().map(node => node.findAllByType(Text)[0]!.props.children);
  expect(labels).toEqual(["Kimi", "DeepSeek Flash", "Llama"]);
  const headings = () => tree.root.findAll(node => node.props.accessibilityRole === "header" && node.props.children !== "chat.model");
  // Deduplicated: the test renderer walks the modal's children twice.
  expect([...new Set(headings().map(node => node.props.children))]).toEqual(["chat.platformModels", "chat.myModels"]);
});

test("a catalogue of platform models alone carries no headings", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    remote: {
      ...props.remote,
      models: [
        { id: "kimi-k3.1-pro", provider: "future", label: "Kimi" },
        { id: "deepseek-flash", provider: "future", label: "DeepSeek Flash" },
      ],
    },
  })));
  expect(options()).toHaveLength(2);
  expect(tree.root.findAll(node => node.props.accessibilityRole === "header" && node.props.children !== "chat.model")).toHaveLength(0);
});

test("thinking choices remain selectable after redesign", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, selector: "thinking" })));
  expect(options()).toHaveLength(6);
  expect(options()[4]!.props.accessibilityState.checked).toBe(true);
  act(() => options()[5]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("xhigh");
});

test("thinking choices are the selected model's own levels", () => {
  // `models.json` can narrow a model's vocabulary; the host's agent clamps
  // anything outside that list, so the sheet must not offer it.
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    selector: "thinking",
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["off", "low", "high"] }],
      thinkingLevel: "low",
    },
  })));
  expect(options()).toHaveLength(3);
  expect(options()[1]!.props.accessibilityState.checked).toBe(true);
  act(() => options()[2]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("high");
});

test("a model with no thinking controls offers off alone", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    selector: "thinking",
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["off"] }],
      thinkingLevel: "off",
    },
  })));
  expect(options()).toHaveLength(1);
  expect(options()[0]!.props.accessibilityState.checked).toBe(true);
});

test("a host that sends no list keeps all six levels", () => {
  // An older desktop (or a model that declares nothing) must not lose levels.
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, selector: "thinking" })));
  expect(options()).toHaveLength(6);
});

test("a current host's declared levels are rendered exactly, in its order", () => {
  // The host already resolved the list — always starting with "default", and
  // possibly carrying values this build has no vocabulary for (`max`).
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    selector: "thinking",
    remote: {
      ...props.remote,
      models: [{
        id: "model-a",
        provider: "provider",
        thinkingLevels: ["default", "off", "low", "high", "max"],
      }],
      thinkingLevel: "default",
    },
  })));
  const label = (index: number) => options()[index]!
    .findAllByType(Text).map(node => node.props.children).join("");
  expect(options().map((_, index) => label(index)))
    .toEqual(["default", "off", "low", "high", "max"]);
  expect(options()[0]!.props.accessibilityState.checked).toBe(true);
  act(() => options()[4]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("max");
});

test("a level with no translation is labelled by its raw wire value", () => {
  const t = (key: string) => (key === "thinking.default" ? "Default" : key);
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    selector: "thinking",
    t: t as unknown as ComponentProps<typeof ModelSelectorSheet>["t"],
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["default", "turbo"] }],
      thinkingLevel: "default",
    },
  })));
  const labels = options().map(option =>
    option.findAllByType(Text).map(node => node.props.children).join(""));
  // A known level is translated; an unknown token is shown verbatim instead of
  // leaking its translation key into the picker.
  expect(labels).toEqual(["Default", "turbo"]);
});

test("tapping the scrim outside the sheet dismisses it without changing a setting", () => {
  const scrim = tree.root.findAll(node =>
    node.props.accessible === false && typeof node.props.onPress === "function")[0]!;
  act(() => scrim.props.onPress());
  expect(setSelector).toHaveBeenCalledWith(null);
  expect(remote.setModel).not.toHaveBeenCalled();
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
});

test("the sheet clears the composing keyboard so the lower model rows are reachable", () => {
  // The picker is opened from the composer toolbar while the IME may still be
  // up. A bottom-anchored Modal is its own window, so a retained keyboard sits
  // on top of the sheet and swallows taps on the rows it covers.
  const dismiss = jest.spyOn(Keyboard, "dismiss").mockImplementation(() => {});
  try {
    dismiss.mockClear();
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, selector: null })); });
    expect(dismiss).not.toHaveBeenCalled();
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, selector: "model" })); });
    expect(dismiss).toHaveBeenCalledTimes(1);
    // Switching between the two pickers is not another open, so it must not
    // dismiss an IME that was already cleared.
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, selector: "thinking" })); });
    expect(dismiss).toHaveBeenCalledTimes(1);
  } finally {
    dismiss.mockRestore();
  }
});

test.each(["model", "thinking"] as const)("the %s sheet is padded clear of the system navigation area", selector => {
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, selector })));
  const overlay = tree.root.findAllByType(View).find(node =>
    StyleSheet.flatten(node.props.style)?.justifyContent === "flex-end")!;
  // bottom inset (24) + the layout gutter (16); the left/right gutter is kept.
  expect(StyleSheet.flatten(overlay.props.style)).toMatchObject({
    paddingBottom: 40,
    paddingLeft: 16,
    paddingRight: 16,
  });
});
