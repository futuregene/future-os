import { action, api, input, messages, more, mount, mutations, press, response, screen, tab, tree } from "./harness";
import { act } from "react-test-renderer";
import { AppState, ScrollView, View } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTourKey } from "@future-os/remote-protocol";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { hasNewBriefs, readerKey } from "../reader";

const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const foreground = (active: boolean) => Object.defineProperty(AppState, "currentState", { configurable: true, value: active ? "active" : "background" });
const reader = readerKey("mac", "pair", "shot");
const mark = "Mark all briefs seen";
const frame = async () => { await act(async () => { jest.advanceTimersByTime(32); }); };
const seen = async () => JSON.parse(await AsyncStorage.getItem(reader) ?? "[]") as string[];
beforeEach(() => {
  foreground(true);
  const first = response.sessions[0]!;
  response.sessions = [0, 1, 2, 3].map(i => ({ ...first, id: `s${i}`, briefKey: `key${i}`,
    question: { ...first.question!, id: `q${i}`, title: `Choice ${i}` } }));
  response.briefKeys = ["key3", "key2", "key1", "key0"];
});
afterEach(() => Object.defineProperty(AppState, "currentState", initial));

const inbox = () => tree.root.findAllByType(ScrollView).find(row => row.props.testID === "council-inbox")!;
const cards = () => tree.root.findAllByType(View).filter(row => row.props.testID === "council-brief-card");
function measure(height = 300, origin = 180, cardHeight = 100) {
  const event = (y: number, height: number) => ({ nativeEvent: { layout: { y, height, x: 0, width: 345 } } });
  act(() => {
    inbox().props.onLayout(event(32, height));
    tree.root.findAllByType(View).find(row => row.props.testID === "council-brief-list")!.props.onLayout(event(origin, 500));
    cards().forEach((row, i) => row.props.onLayout?.(event(i * 130, cardHeight)));
  });
}
function scroll(y: number, height = 300) {
  act(() => inbox().props.onScroll({ nativeEvent: { contentOffset: { y }, layoutMeasurement: { height } } }));
}

test("only measured visible cards count; scroll, clipping, snapshot order and the Today cap do not clear other keys", async () => {
  api.mockResolvedValueOnce({ ...response, briefKeys: ["status-only"] });
  await mount(screen()); await frame(); expect(await seen()).toEqual([]);
  expect(cards()).toHaveLength(3);
  measure(); await frame(); expect(await seen()).toEqual(["key0"]);
  scroll(149); await frame(); expect(await seen()).toEqual(["key1", "key0"]);
  scroll(240); await frame(); expect(await seen()).toEqual(["key2", "key1", "key0"]);
  scroll(500); await frame(); expect(await hasNewBriefs(reader, ["key3"])).toBe(true);
  await press(mark); expect(await hasNewBriefs(reader, response.briefKeys!)).toBe(false);
  expect(await hasNewBriefs(reader, ["status-only"])).toBe(true);
  expect(action("All briefs marked seen").props.disabled).toBe(true);
  expect(mutations()).toEqual([]);
});

test("replacing the filter drops pending coordinates; a partially mapped board never falls back to batch acknowledgement", async () => {
  delete response.sessions[1]!.briefKey;
  response.sessions[2]!.briefKey = "not-in-snapshot";
  await mount(screen()); measure();
  const displaced = cards()[0]!.props.onLayout;
  const oldGroup = tree.root.findAllByType(View).find(row => row.props.testID === "council-brief-list")!.props.onLayout;
  await press("All items"); await input("Search goals, decisions, results or projects", "Choice 3");
  act(() => {
    const late = { nativeEvent: { layout: { y: 0, height: 100 } } };
    oldGroup(late); displaced(late);
  });
  await frame(); expect(await seen()).toEqual([]);
  measure(); await frame(); expect(await seen()).toEqual(["key3"]);
  await input("Search goals, decisions, results or projects", ""); await press("Grid");
  measure(240, 0); scroll(130, 240); await frame();
  expect(await seen()).toEqual(["key3"]);
  scroll(0); await frame(); expect(await seen()).toEqual(["key0", "key3"]);
});

test("no automatic or manual acknowledgement while a guide, menu, detail, background or another tab covers the board", async () => {
  await AsyncStorage.removeItem(councilTourKey); await mount(screen());
  measure(); await frame(); await press(mark); expect(await seen()).toEqual([]);
  await press("Skip"); await press("More"); await frame(); expect(await seen()).toEqual([]);
  act(() => tree.root.findByType(SelectionSheet).props.onClose());
  await press("Review →"); await frame(); expect(await seen()).toEqual([]);
  await press("Back"); foreground(false); await frame(); await press(mark); expect(await seen()).toEqual([]);
  foreground(true); scroll(0); await frame(); expect(await seen()).toEqual(["key0"]);
  scroll(150); await tab(1); await frame(); expect(await seen()).toEqual(["key0"]);
  expect(mutations()).toEqual([]);
});

test("picker and folded tray block reads; oversized cards can be seen in a short viewport", async () => {
  await mount(screen()); await press("All items"); await press("Project · All projects");
  measure(80, 0, 400); await frame(); expect(await seen()).toEqual([]);
  act(() => tree.root.findByType(SelectionSheet).props.onClose());
  await press("Folded 0"); await frame(); expect(await seen()).toEqual([]);
  act(() => tree.root.findByType(SelectionSheet).props.onClose());
  await frame(); expect(await seen()).toEqual(["key0"]);
});

test("visible snoozed cards and malformed hints are never acknowledged automatically", async () => {
  response.attention = [{ sessionId: "s0", questionId: "q0", untilMs: Date.now() + 3600000 }];
  await mount(screen()); await press("Snoozed 1 ›"); measure(); await frame(); expect(await seen()).toEqual([]);
  response.briefKeys = ["", "key1"]; await more("refresh"); await press("All"); measure(900); await frame();
  expect(await seen()).toEqual([]); expect(action(mark)).toBeUndefined();
});

test("mark all is tied to the displayed batch, local-only and retryable after a storage failure", async () => {
  await mount(screen()); const old = action(mark).props.onPress;
  response.briefKeys = ["key1"]; await more("refresh");
  await act(async () => old()); expect(await seen()).toEqual([]);
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("disk"));
  await press(mark); expect(messages()).toContain("Could not save reading status"); expect(await seen()).toEqual([]);
  await press(mark); expect(await seen()).toEqual(["key1"]); expect(mutations()).toEqual([]);
});
