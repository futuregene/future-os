import { api, flush, messages, mockRemote, more, mount, mutations, press, props, response, screen, setLanguage, settings, tab, tree } from "./harness";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { AppState, Switch } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTourKey } from "@future-os/remote-protocol";
import { CouncilEntryPoint } from "../Gate";
import { CouncilScreen } from "../CouncilScreen";
import { acknowledgeBriefs, hasNewBriefs, readerKey, readStartup, saveStartup } from "../reader";

const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
const foreground = (active: boolean) => Object.defineProperty(AppState, "currentState", { configurable: true, value: active ? "active" : "background" });
beforeEach(() => { foreground(true); });
afterEach(() => { Object.defineProperty(AppState, "currentState", initial); });
const key = readerKey("mac", "pair", "shot");
const entry = (onStartup = jest.fn()) => createElement(CouncilEntryPoint, { desktopId: "mac", onOpen: jest.fn(), onStartup });
const has = (testID: string) => tree.root.findAllByProps({ testID }).length > 0;
const leave = () => act(() => tree.unmount());
const control = (label: string) => tree.root.findAllByType(Switch).find(item => item.props.accessibilityLabel === label);
const startup = () => control("Open Council on startup")!.props;
const organize = () => control("Organize conversations automatically")?.props;
const poll = async () => { await act(async () => { jest.advanceTimersByTime(45_000); }); };

test("only status drives the accessible dot; a covered guide doesn't acknowledge even a different snapshot", async () => {
  response.briefKeys = ["old"];
  const launch = jest.fn();
  await mount(entry(launch));
  expect(has("council-new-briefs")).toBe(true);
  expect(tree.root.findAllByProps({ testID: "open-council" })[0]!.props.accessibilityLabel).toContain("new to-dos");
  expect(launch).toHaveBeenCalledWith("mac", "pair", undefined);
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status"]);
  await saveStartup(key, true);
  await poll(); expect(launch).toHaveBeenCalledTimes(1);
  leave();
  await AsyncStorage.removeItem(councilTourKey);
  api.mockResolvedValueOnce({ ...response, briefKeys: ["status-only"] });
  await mount(screen());
  expect(has("council-tour")).toBe(true);
  expect(await AsyncStorage.getItem(key)).toBeNull();
  await press("Skip");
  expect(await hasNewBriefs(key, ["old"])).toBe(false);
  expect(await hasNewBriefs(key, ["status-only"])).toBe(true);
  await tab(1); response.briefKeys = ["next"];
  await more("refresh");
  expect(await hasNewBriefs(key, ["next"])).toBe(true);
  await tab(0); await press("All to-dos");
  response.briefKeys = ["latest"]; await more("refresh");
  leave(); await mount(entry(launch));
  expect(launch).toHaveBeenLastCalledWith("mac", "pair", "shot");
  expect(has("council-new-briefs")).toBe(false);
  response.briefKeys = ["old", "next"]; await poll();
  expect(has("council-new-briefs")).toBe(false);
  response.scopeId = "other"; await poll();
  expect(has("council-new-briefs")).toBe(true);
  response.briefKeys = undefined; await poll();
  expect(has("council-new-briefs")).toBe(false);
  response.enabled = false; await poll(); expect(has("open-council")).toBe(false);
  expect(mutations()).toEqual([]);
});

test("no acknowledgement from settings, background, or a generating board", async () => {
  response.briefKeys = ["a"];
  delete response.autoOrganize;
  await mount(settings()); await press("Advanced settings"); expect(organize()).toBeUndefined(); leave();
  foreground(false); await mount(screen()); leave();
  foreground(true);
  response.discovery = { state: "new", generation: "", total: 5, processed: 0, messages: 0, failed: 0, partial: 0, excluded: 0, page: 0, pages: 0, count: 0, stale: 0, groups: [] };
  await mount(screen()); expect(has("council-generating")).toBe(true);
  expect(await AsyncStorage.getItem(key)).toBeNull();
});

test("scope, pairing and storage failures never redirect or impersonate another reader", async () => {
  await saveStartup(key, true);
  await acknowledgeBriefs(key, ["item"]); await acknowledgeBriefs(key, ["item"]);
  for (const other of [readerKey("mac", "other", "shot"), readerKey("peer", "pair", "shot"), readerKey("mac", "pair", "different")]) {
    expect(await readStartup(other)).toBe(false);
    expect(await hasNewBriefs(other, ["item"])).toBe(true);
  }
  await mount(createElement(CouncilScreen, { ...props, startup: { pairId: "other", scopeId: "shot" } }));
  expect(api).not.toHaveBeenCalled(); leave();
  await mount(createElement(CouncilScreen, { ...props, startup: { pairId: "pair", scopeId: "other" } }));
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status"]); leave();
  response.briefKeys = ["another"];
  await AsyncStorage.setItem(key, "[4]");
  jest.spyOn(AsyncStorage, "getItem").mockRejectedValueOnce(new Error("disk"));
  const launch = jest.fn(); await mount(entry(launch));
  expect(launch).toHaveBeenCalledWith("mac", "pair", undefined);
  expect(has("council-new-briefs")).toBe(false); leave();
  await mount(screen()); leave();
  api.mockRejectedValueOnce(new Error("offline")); await mount(entry(launch));
  expect(has("open-council")).toBe(false); await poll();
  expect(launch).toHaveBeenCalledTimes(2);
});

test("a delayed startup read cannot navigate after leaving; unreadable local settings do not imply consent", async () => {
  const get = AsyncStorage.getItem.bind(AsyncStorage);
  let resolve!: (result: string) => void;
  jest.spyOn(AsyncStorage, "getItem").mockImplementation(key => key.endsWith(":startup")
    ? new Promise(done => { resolve = done; }) : get(key));
  const launch = jest.fn(); await mount(entry(launch)); leave();
  await act(async () => resolve("1"));
  expect(launch).not.toHaveBeenCalled();
  jest.mocked(AsyncStorage.getItem).mockImplementation(key => key.endsWith(":startup")
    ? Promise.reject(new Error("disk")) : get(key));
  await mount(settings());
  expect(startup().disabled).toBe(true);
  expect(messages()).toContain("Couldn’t access startup");
});

test("startup preference is local and opt-in; automatic grouping uses only the scoped host mutation and locks pending sends", async () => {
  response.autoOrganize = false;
  await mount(settings()); await flush(); await press("Advanced settings");
  expect(startup().value).toBe(false); expect(organize()!.value).toBe(false);
  await act(async () => startup().onValueChange(true));
  expect(startup().value).toBe(true); expect(mutations()).toEqual([]);
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("disk"));
  await act(async () => startup().onValueChange(false));
  expect(messages()).toContain("Couldn’t access startup"); expect(startup().value).toBe(true);
  leave(); await mount(settings()); await press("Advanced settings");
  expect(startup().value).toBe(true);
  await act(async () => startup().onValueChange(false));
  expect(await readStartup(key)).toBe(false);
  api.mockResolvedValueOnce(response);
  await act(async () => organize()!.onValueChange(true));
  expect(mutations()).toEqual([{ op: "setAutoOrganize", scopeId: "shot", enabled: true, requestId: expect.any(String) }]);
  expect(organize()!.disabled).toBe(true);
  leave(); setLanguage("zh"); await mount(settings()); await press("高级设置");
  expect(control("自动整理会话")!.props.disabled).toBe(true);
  expect(control("启动时打开军机处")!.props.value).toBe(false);
  expect(messages()).toContain("15 分钟");
  mockRemote.presence.control = "standby";
  await act(async () => tree.update(settings()));
  expect(control("自动整理会话")).toBeUndefined();
});
