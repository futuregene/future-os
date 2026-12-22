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
const onOpenChange = jest.fn();
const props = {
  open: true, onOpenChange, remote, t: (key: string) => key,
} as unknown as ComponentProps<typeof ModelSelectorSheet>;
let tree: ReactTestRenderer;
beforeEach(() => {
  jest.clearAllMocks();
  act(() => { tree = create(createElement(ModelSelectorSheet, props)); });
});
afterEach(() => act(() => tree.unmount()));
const options = () => tree.root.findAll(node => node.props.accessibilityRole === "radio" && node.props.onPress);
const optionText = (node: ReturnType<typeof options>[number]) =>
  node.findAllByType(Text).map(text => text.props.children).join("");

test("bottom sheet is bounded, scrollable and has an explicit accessible close action", () => {
  expect(tree.root.findByType(Modal).props.animationType).toBe("slide");
  expect(tree.root.findAllByType(ScrollView)).toHaveLength(1);
  const surface = tree.root.findAllByType(View).find(node => node.props.accessibilityViewIsModal)!;
  expect(StyleSheet.flatten(surface.props.style)).toMatchObject({ maxWidth: 560, maxHeight: "85%" });
  const close = tree.root.findAll(node => node.props.accessibilityLabel === "common.close" && node.props.onPress)[0]!;
  act(() => close.props.onPress());
  expect(onOpenChange).toHaveBeenCalledWith(false);
});

test("system back dismisses the sheet without changing a setting", () => {
  act(() => tree.root.findByType(Modal).props.onRequestClose());
  expect(onOpenChange).toHaveBeenCalledWith(false);
  expect(remote.setModel).not.toHaveBeenCalled();
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
});

test("one sheet carries both lists and checks the current model and level", () => {
  // Two models, then the six legacy levels for this undeclared model.
  expect(options()).toHaveLength(8);
  expect(options()[0]!.props.accessibilityState.checked).toBe(true);
  expect(options()[1]!.props.accessibilityState.checked).toBe(false);
  expect(options()[6]!.props.accessibilityState.checked).toBe(true);
  expect(options()[6]!.props.accessibilityState).toMatchObject({ checked: true, disabled: false });
});

test("picking a model preserves the provider-qualified identity and closes", () => {
  act(() => options()[1]!.props.onPress());
  expect(remote.setModel).toHaveBeenCalledWith("provider/model-b");
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
  expect(onOpenChange).toHaveBeenCalledWith(false);
});

test("picking a thinking level changes only the thinking level", () => {
  act(() => options()[7]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("xhigh");
  expect(remote.setModel).not.toHaveBeenCalled();
  expect(onOpenChange).toHaveBeenCalledWith(false);
});

test("an empty model catalogue keeps thinking usable and explains the missing models", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, { ...props, remote: { ...props.remote, models: [] } })));
  // One non-actionable "no models" row, then the six thinking levels.
  expect(options()).toHaveLength(7);
  expect(optionText(options()[0]!)).toBe("connection.noModels");
  expect(options()[0]!.props.disabled).toBe(true);
  expect(options()[1]!.props.disabled).toBe(false);
});

test("a model row carries the catalogue's own reason, in the reader's language", () => {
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
  expect(tree.root.findAll(node => node.props.children === "local-vllm").length).toBeGreaterThan(0);
});

test("the sheet groups the platform's models ahead of the reader's own, then thinking", () => {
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
  expect(options().slice(0, 3).map(node => node.findAllByType(Text)[0]!.props.children))
    .toEqual(["Kimi", "DeepSeek Flash", "Llama"]);
  const headings = () => tree.root.findAll(node => node.props.accessibilityRole === "header")
    .map(node => node.props.children)
    .filter(child => typeof child === "string" && child !== "chat.model · chat.thinkingLevel");
  expect([...new Set(headings())]).toEqual([
    "chat.model · chat.platformModels",
    "chat.model · chat.myModels",
    "chat.thinkingLevel",
  ]);
});

test("a catalogue of platform models alone still separates the model and thinking sections", () => {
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
  expect(options()).toHaveLength(2 + 6);
  const headings = tree.root.findAll(node => node.props.accessibilityRole === "header")
    .map(node => node.props.children)
    .filter(child => typeof child === "string" && child !== "chat.model · chat.thinkingLevel");
  expect([...new Set(headings)]).toEqual(["chat.model", "chat.thinkingLevel"]);
});

test("thinking choices are the selected model's own levels", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["off", "low", "high"] }],
      thinkingLevel: "low",
    },
  })));
  const thinking = options().slice(1);
  expect(thinking.map(optionText)).toEqual(["off", "low", "high"]);
  expect(thinking[1]!.props.accessibilityState.checked).toBe(true);
  act(() => thinking[2]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("high");
});

test("a model with one thinking level shows it disabled in the combined sheet", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["off"] }],
      thinkingLevel: "off",
    },
  })));
  const thinking = options().slice(1);
  expect(thinking).toHaveLength(1);
  expect(thinking[0]!.props.accessibilityState).toMatchObject({ checked: true, disabled: true });
});

test("a host that sends no list keeps all six legacy levels", () => {
  expect(options().slice(2)).toHaveLength(6);
});

test("a current host's declared levels are rendered exactly, in its order", () => {
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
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
  const thinking = options().slice(1);
  expect(thinking.map(optionText)).toEqual(["default", "off", "low", "high", "max"]);
  expect(thinking[0]!.props.accessibilityState.checked).toBe(true);
  act(() => thinking[4]!.props.onPress());
  expect(remote.setThinkingLevel).toHaveBeenCalledWith("max");
});

test("a level with no translation is labelled by its raw wire value", () => {
  const t = (key: string) => (key === "thinking.default" ? "Default" : key);
  act(() => tree.update(createElement(ModelSelectorSheet, {
    ...props,
    t: t as unknown as ComponentProps<typeof ModelSelectorSheet>["t"],
    remote: {
      ...props.remote,
      models: [{ id: "model-a", provider: "provider", thinkingLevels: ["default", "turbo"] }],
      thinkingLevel: "default",
    },
  })));
  expect(options().slice(1).map(optionText)).toEqual(["Default", "turbo"]);
});

test("tapping the scrim outside the sheet dismisses it without changing a setting", () => {
  const scrim = tree.root.findAll(node =>
    node.props.accessible === false && typeof node.props.onPress === "function")[0]!;
  act(() => scrim.props.onPress());
  expect(onOpenChange).toHaveBeenCalledWith(false);
  expect(remote.setModel).not.toHaveBeenCalled();
  expect(remote.setThinkingLevel).not.toHaveBeenCalled();
});

test("the sheet clears the composing keyboard only when it opens", () => {
  const dismiss = jest.spyOn(Keyboard, "dismiss").mockImplementation(() => {});
  try {
    dismiss.mockClear();
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, open: false })); });
    expect(dismiss).not.toHaveBeenCalled();
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, open: true })); });
    expect(dismiss).toHaveBeenCalledTimes(1);
    act(() => { tree.update(createElement(ModelSelectorSheet, { ...props, open: true })); });
    expect(dismiss).toHaveBeenCalledTimes(1);
  } finally {
    dismiss.mockRestore();
  }
});

test("the sheet is padded clear of the system navigation area", () => {
  const overlay = tree.root.findAllByType(View).find(node =>
    StyleSheet.flatten(node.props.style)?.justifyContent === "flex-end")!;
  expect(StyleSheet.flatten(overlay.props.style)).toMatchObject({
    paddingBottom: 40,
    paddingLeft: 16,
    paddingRight: 16,
  });
});
