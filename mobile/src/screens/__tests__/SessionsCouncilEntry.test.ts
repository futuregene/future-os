import {
  api, flush, messages, mockDimensions, mockRemote, mount, press, response, setLanguage, tree,
} from "../../features/council/__tests__/harness";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { Modal, StyleSheet, Switch } from "react-native";
import { ChevronRight } from "lucide-react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { CouncilHomeEntry } from "../../features/council/HomeEntry";
import { CouncilIcon } from "../../features/council/CouncilIcon";
import { acknowledgeBriefs, readerKey, readStartup, readStartupMode, saveStartup } from "../../features/council/reader";

// These tests cover the Council row as if the visibility flag were on.
jest.mock("../../features/council/availability", () => {
  const actual = jest.requireActual("../../features/council/availability");
  return {
    ...actual,
    COUNCIL_HIDDEN: false,
    COUNCIL_VISIBLE: true,
    councilSupported: (capabilities?: { has(feature: string): boolean } | null) => actual.councilCapable(capabilities),
  };
});

const reader = readerKey("mac", "pair", "shot");
const entry = (onOpen = jest.fn(), onInteract = jest.fn(), onStartup?: jest.Mock) =>
  createElement(CouncilHomeEntry, { desktopId: "mac", onOpen, onInteract, onStartup });
const get = (testID: string) => tree.root.findAllByProps({ testID })[0];
const shortcut = () => get("council-startup-shortcut")!.props;
const openSettings = () => press(shortcut().accessibilityLabel);
const toggle = () => tree.root.findByType(Switch).props;
const change = async (value: boolean) => { await act(async () => toggle().onValueChange(value)); };

test("320pt home row names the host, distinguishes new from waiting and never reads brief content", async () => {
  mockDimensions.width = 320;
  setLanguage("zh");
  response.briefKeys = ["shown", "new", "new", ""];
  await acknowledgeBriefs(reader, ["shown"]);
  const open = jest.fn(); const interact = jest.fn(); const launch = jest.fn();
  await mount(entry(open, interact, launch));
  const row = get("open-council")!;
  expect(row.findAllByType(CouncilIcon)).toHaveLength(1);
  expect(messages()).toContain("军机处");
  expect(get("council-waiting")!.props.children).toBe("2 待答");
  expect(get("council-new-briefs")).toBeDefined();
  expect(row.props.accessibilityLabel).toBe("军机处，有新待办 · 2 待答 · Studio");
  expect(get("council-home-host")!.props).toMatchObject({ numberOfLines: 1, children: "Studio" });
  expect(StyleSheet.flatten(get("council-home-host")!.props.style)).toMatchObject({ minWidth: 0, flex: 1 });
  expect(row.findAllByType(ChevronRight)).toHaveLength(0);
  expect(shortcut().accessibilityLabel).toBe("军机处启动页设置 · Studio");
  for (const control of [row.props, shortcut()]) {
    expect(control.accessibilityRole).toBe("button");
    expect(StyleSheet.flatten(control.style({ pressed: true }))).toMatchObject({ minHeight: 48, opacity: expect.any(Number) });
    expect(StyleSheet.flatten(control.style({ pressed: false })).opacity).toBeUndefined();
  }
  expect(launch).toHaveBeenCalledWith("mac", "pair", undefined);
  expect(interact).not.toHaveBeenCalled();
  await press(row.props.accessibilityLabel);
  expect(interact).toHaveBeenCalledTimes(1);
  expect(open).toHaveBeenCalledWith("mac");
  expect(api.mock.calls).toEqual([["mac", { op: "status" }]]);
  expect(await AsyncStorage.getItem(reader)).toBe('["shown"]');
});

test.each([{ keys: undefined }, { keys: [] }, { keys: ["known"] }])("no false empty or new signal for missing, empty or seen keys: %j", async ({ keys }) => {
  response.briefKeys = keys;
  await acknowledgeBriefs(reader, ["known"]);
  await mount(entry());
  const row = get("open-council")!;
  expect(row.props.accessibilityLabel).toBe(keys?.length ? "Council · 1 waiting · Studio" : "Council · Studio");
  expect(row.findAllByType(ChevronRight)).toHaveLength(1);
  expect(get("council-new-briefs")).toBeUndefined();
  expect(get("council-waiting")?.props.children).toBe(keys?.length ? "1 waiting" : undefined);
});

test("an invalid optional badge on a compatible host cannot create a count, open a brief or block navigation", async () => {
  Object.assign(response, { briefKeys: "not-a-list" });
  const open = jest.fn();
  await mount(entry(open));
  expect(get("council-new-briefs")).toBeUndefined();
  expect(get("council-waiting")).toBeUndefined();
  await press("Council · Studio");
  expect(open).toHaveBeenCalledWith("mac");
  expect(api.mock.calls).toEqual([["mac", { op: "status" }]]);
});

test("startup shortcut is opt-in, reversible, isolated to the verified reader and does not launch or mark read", async () => {
  const open = jest.fn(); const interact = jest.fn(); const launch = jest.fn();
  response.briefKeys = ["waiting"];
  await mount(entry(open, interact, launch));
  await openSettings();
  expect(interact).toHaveBeenCalledTimes(1);
  expect(messages()).toContain("Only on this phone");
  expect(messages()).toContain("Studio");
  expect(toggle()).toMatchObject({ accessibilityLabel: "Open Council on startup", disabled: false, value: false });
  await change(false);
  expect(await AsyncStorage.getItem(`${reader}:startup`)).toBeNull();
  await change(true);
  expect(toggle().value).toBe(true);
  await press("Close");
  expect(get("council-startup-dialog")).toBeUndefined();
  expect(await readStartup(reader)).toBe(true);
  for (const other of [readerKey("mac", "pair", "other"), readerKey("mac", "second", "shot"), readerKey("peer", "pair", "shot")]) {
    expect(await readStartup(other)).toBe(false);
  }
  await openSettings();
  expect(toggle().value).toBe(true);
  await change(false);
  act(() => tree.root.findByType(Modal).props.onRequestClose());
  expect(get("council-startup-dialog")).toBeUndefined();
  expect(await readStartup(reader)).toBe(false);
  expect(await AsyncStorage.getItem(reader)).toBeNull();
  expect(open).not.toHaveBeenCalled();
  expect(launch.mock.calls).toEqual([["mac", "pair", undefined]]);
  expect(api.mock.calls).toEqual([["mac", { op: "status" }]]);
});

test("a single desktop still opens only that host after a unified opt-in; re-enabling here saves single", async () => {
  await saveStartup(reader, true, true);
  const launch = jest.fn(); const open = jest.fn();
  await mount(entry(open, jest.fn(), launch));
  expect(launch.mock.calls).toEqual([["mac", "pair", "shot"]]);
  await openSettings();
  expect(toggle()).toMatchObject({ value: true, accessibilityLabel: "Open Council on startup" });
  await change(false); await change(true);
  expect(await readStartupMode(reader)).toBe("single");
  expect(await AsyncStorage.getItem(`${reader}:startup`)).toBe("1");
  await press("Close");
  await press(get("open-council")!.props.accessibilityLabel);
  expect(open.mock.calls).toEqual([["mac"]]);
});

test("lost verification dismisses the startup dialog; a new scope needs its own explicit tap", async () => {
  const screen = entry();
  await mount(screen);
  await openSettings();
  response.scopeId = "different";
  mockRemote.desktopSettingsRevision++;
  const render = async () => { await act(async () => tree.update(entry())); };
  await render();
  expect(get("council-home-entry")).toBeUndefined();
  await flush();
  expect(get("council-home-entry")).toBeDefined();
  expect(get("council-startup-dialog")).toBeUndefined();
  await openSettings(); await change(true);
  expect(await readStartup(readerKey("mac", "pair", "different"))).toBe(true);
  expect(await readStartup(reader)).toBe(false);
  mockRemote.presence.control = "standby";
  await render();
  expect(get("council-startup-shortcut")).toBeUndefined();
  expect(get("council-startup-dialog")).toBeUndefined();
});

test("an unreadable preference cannot be changed and a failed save never shows success", async () => {
  setLanguage("zh");
  await mount(entry());
  jest.spyOn(AsyncStorage, "getItem").mockRejectedValueOnce(new Error("disk"));
  await openSettings();
  expect(toggle()).toMatchObject({ accessibilityLabel: "启动时打开军机处", disabled: true });
  expect(messages()).toContain("无法读写启动设置");
  await change(true);
  await press("关闭"); await openSettings();
  expect(toggle()).toMatchObject({ value: false, disabled: false });
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("disk"));
  await change(true);
  expect(messages()).toContain("无法读写启动设置");
  expect(toggle().value).toBe(false);
  await change(true);
  expect(messages()).not.toContain("无法读写启动设置");
  expect(await readStartup(reader)).toBe(true);
});

test("a pending local write locks repeated toggles and hardware dismiss", async () => {
  await mount(entry()); await openSettings();
  let finish!: () => void;
  const write = jest.spyOn(AsyncStorage, "setItem").mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
  const start = toggle().onValueChange;
  await act(async () => { void start(true); void start(true); });
  expect(toggle().disabled).toBe(true);
  act(() => tree.root.findByType(Modal).props.onRequestClose());
  expect(get("council-startup-dialog")).toBeDefined();
  expect(write).toHaveBeenCalledTimes(1);
  await act(async () => finish());
  expect(toggle()).toMatchObject({ value: true, disabled: false });
});
