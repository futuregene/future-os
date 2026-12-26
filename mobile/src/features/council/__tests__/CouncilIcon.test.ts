import { createElement } from "react";
import { AccessibilityInfo, Animated } from "react-native";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Path } from "react-native-svg";
import { CouncilHeadingMark, CouncilIcon } from "../CouncilIcon";

let tree: ReactTestRenderer;
const header = () => createElement(CouncilHeadingMark, { ink: "black", accent: "teal", unfold: true });
beforeEach(() => {
  jest.useFakeTimers();
  jest.spyOn(Animated, "timing");
});
afterEach(() => {
  act(() => tree.unmount());
  jest.restoreAllMocks();
  jest.useRealTimers();
});

test("entries stay monochrome; the cutout cover unfolds once in the theme accent only on entry", async () => {
  act(() => { tree = create(createElement(CouncilIcon, { size: 16, color: "navy" })); });
  const [pages, cover] = tree.root.findAllByType(Path);
  expect(pages!.props.stroke).toBe("navy");
  expect(cover!.props).toMatchObject({ fill: "navy", fillRule: "evenodd" });
  expect(Animated.timing).not.toHaveBeenCalled();
  await act(async () => tree.update(header()));
  expect(tree.root.findAllByType(Path)[1]!.props.fill).toBe("teal");
  await act(async () => tree.update(header()));
  expect(Animated.timing).toHaveBeenCalledTimes(1);
  expect(Animated.timing).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ toValue: 1, isInteraction: false, useNativeDriver: true }));
});

test.each([true, false])("keeps the full mark still when reduced motion is on or the preference is unavailable (%s)", async reduced => {
  const setting = jest.spyOn(AccessibilityInfo, "isReduceMotionEnabled");
  if (reduced) setting.mockResolvedValueOnce(true);
  else setting.mockRejectedValueOnce(new Error("unavailable"));
  await act(async () => { tree = create(header()); });
  expect(tree.root.findAllByType(Path)).toHaveLength(2);
  expect(Animated.timing).not.toHaveBeenCalled();
});

test("late motion preferences cannot animate a header that has gone away", async () => {
  let resolve!: (reduced: boolean) => void;
  jest.spyOn(AccessibilityInfo, "isReduceMotionEnabled").mockReturnValueOnce(new Promise<boolean>(done => { resolve = done; }));
  act(() => { tree = create(header()); });
  act(() => tree.update(createElement(CouncilIcon, { size: 18, color: "navy" })));
  await act(async () => resolve(false));
  expect(Animated.timing).not.toHaveBeenCalled();
});
