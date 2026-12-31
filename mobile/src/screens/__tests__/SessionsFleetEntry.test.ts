import {
  api, flush, messages, mockDimensions, mockRemote, mount, press, response, setLanguage, tree,
} from "../../features/council/__tests__/harness";
import { createContext, createElement, Fragment, useContext } from "react";
import { act } from "react-test-renderer";
import { StyleSheet, Switch } from "react-native";
import { ChevronRight } from "lucide-react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { CouncilHomeEntry } from "../../features/council/HomeEntry";
import { acknowledgeBriefs, readStartup, readStartupMode, readerKey, saveStartup } from "../../features/council/reader";

const remote = jest.requireMock<typeof import("../../remote/RemoteContext")>("../../remote/RemoteContext");
const scope = createContext("mac");
const selectedKey = readerKey("mac", "pair", "shot");
const peerKey = readerKey("peer", "pair2", "shot");
const props = { desktopId: "mac", all: true, onOpen: jest.fn(), onInteract: jest.fn(), onStartup: jest.fn() };
const entry = () => createElement(CouncilHomeEntry, props);
const get = (testID: string) => tree.root.findAllByProps({ testID })[0];
const row = () => get("open-council")!;
const label = () => row().props.accessibilityLabel;
const rerender = async () => { await act(async () => tree.update(entry())); };
const host = () => ({ ...mockRemote, presence: { control: "active" }, capabilities: new Set(["council_v1"]) });
let selected: ReturnType<typeof host>;
let peer: ReturnType<typeof host>;

beforeEach(() => {
  jest.clearAllMocks();
  selected = host(); peer = host();
  selected.desktops = peer.desktops = [
    { desktopId: "peer", pairId: "pair2", name: "Laptop" },
    { desktopId: "mac", pairId: "pair", name: "Studio" },
  ];
  jest.spyOn(remote, "DesktopScope").mockImplementation(({ desktopId, children }) =>
    createElement(scope.Provider, { value: desktopId }, children));
  jest.spyOn(remote, "useRemoteControls").mockImplementation(function useScopedRemote() {
    return (useContext(scope) === "peer" ? peer : selected) as unknown as ReturnType<typeof remote.useRemoteControls>;
  });
});

test("the More row stays a single regular-weight label with one of five computers available", async () => {
  setLanguage("zh");
  selected.desktopOnline = selected.desktopReadable = false;
  selected.desktops.push(...[1, 2, 3].map(i => ({ desktopId: `off${i}`, pairId: `pair-off${i}`, name: `Offline ${i}` })));
  response.briefKeys = undefined;
  await mount(entry());
  expect(messages()).toBe("军机处");
  expect(label()).toBe("军机处");
  const title = get("council-menu-label")!.props;
  expect(title.numberOfLines).toBe(1);
  expect(StyleSheet.flatten(title.style).fontWeight).toBe("400");
  await press(label());
  expect(props.onOpen).toHaveBeenCalledWith("peer", true);
});

test("one row groups unread hints per reader, including equal names and equal keys, and only uses status", async () => {
  selected.desktops[0]!.name = "Studio";
  response.briefKeys = ["shared", "shared", ""];
  await acknowledgeBriefs(selectedKey, ["shared"]);
  await saveStartup(selectedKey, true);
  await mount(entry());
  expect(api.mock.calls).toEqual([["peer", { op: "status" }], ["mac", { op: "status" }]]);
  expect(tree.root.findAll(node => node.props.testID === "open-council" && typeof node.props.onPress === "function")).toHaveLength(1);
  expect(label()).toBe("Council, new to-dos");
  expect(get("council-new-briefs")).toBeDefined();
  expect(messages()).toBe("Council Startup");
  expect(row().findAllByType(ChevronRight)).toHaveLength(0);
  expect(StyleSheet.flatten(row().props.style({ pressed: true }))).toMatchObject({ minHeight: 48, opacity: expect.any(Number) });
  expect(StyleSheet.flatten(row().props.style({ pressed: false })).opacity).toBeUndefined();
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", "shot"]]);
  expect(await AsyncStorage.getItem(peerKey)).toBeNull();
  await press(label());
  expect(props.onOpen.mock.calls).toEqual([["mac", true]]);
  expect(props.onInteract).toHaveBeenCalledTimes(1);
  await acknowledgeBriefs(peerKey, ["shared"]);
  peer.desktopSettingsRevision++;
  await rerender();
  expect(label()).toBe("Council");
  await flush();
  expect(label()).toBe("Council");
  expect(get("council-new-briefs")).toBeUndefined();
  expect(props.onStartup).toHaveBeenCalledTimes(1);
  expect(api).toHaveBeenCalledTimes(3);
});

test.each(["offline", "standby", "revoked", "unsupported", "failed", "disabled", "signed out"])(
  "%s primary cannot contribute a name, startup or count; the peer remains reachable", async state => {
    if (state === "offline") selected.desktopReadable = selected.desktopOnline = false;
    if (state === "standby") selected.presence.control = "standby";
    if (state === "revoked") selected.phase = "revoked";
    if (state === "unsupported") selected.capabilities.clear();
    api.mockImplementation(async id => {
      if (id === "peer") return { ...response, briefKeys: ["unread"] };
      if (state === "failed") throw new Error("access lost");
      return { ...response, enabled: state !== "disabled", signedIn: state !== "signed out", briefKeys: ["secret"] };
    });
    await saveStartup(peerKey, true);
    await saveStartup(selectedKey, true);
    await mount(entry());
    expect(label()).toBe("Council, new to-dos");
    expect(get("council-startup-shortcut")).toBeUndefined();
    expect(get("council-new-briefs")).toBeDefined();
    expect(props.onStartup.mock.calls).toEqual(["failed", "disabled", "signed out"].includes(state) ? [["mac", "pair", undefined]] : []);
    expect(api.mock.calls.map(([id]) => id)).toEqual(["failed", "disabled", "signed out"].includes(state) ? ["peer", "mac"] : ["peer"]);
    await press(label());
    expect(props.onOpen.mock.calls).toEqual([["peer", true]]);
    peer.presence.control = "standby";
    await rerender();
    expect(get("council-home-entry")).toBeUndefined();
  },
);

test("missing hints add no status text; a verified legacy host still opens", async () => {
  mockDimensions.width = 320; setLanguage("zh");
  api.mockImplementation(async id => ({ ...response, briefKeys: id === "peer" ? undefined : [] }));
  await mount(entry());
  expect(label()).toBe("军机处");
  expect(row().findAllByType(ChevronRight)).toHaveLength(0);
  expect(get("council-new-briefs")).toBeUndefined();
  await press(label());
  expect(props.onOpen).toHaveBeenCalledWith("mac", true);
  api.mockImplementation(async id => ({ ...response, briefKeys: id === "peer" ? [] : ["a"] }));
  peer.desktopSettingsRevision++; selected.desktopSettingsRevision++;
  await rerender(); await flush();
  expect(label()).toBe("军机处，有新待办");
  api.mockImplementation(async () => ({ ...response, briefKeys: [] }));
  selected.desktopSettingsRevision++;
  await rerender(); await flush();
  expect(label()).toBe("军机处");
  expect(get("council-waiting")).toBeUndefined();
});

test("a legacy startup is single until the selected reader explicitly opts into all desktops", async () => {
  await AsyncStorage.setItem(`${selectedKey}:startup`, "1");
  await saveStartup(peerKey, true, true);
  await mount(entry());
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", "shot"]]);
  expect(await readStartupMode(selectedKey)).toBe("single");
  await press("Council startup settings · Studio");
  const toggle = () => tree.root.findByType(Switch).props;
  expect(toggle()).toMatchObject({ value: false, accessibilityLabel: "Open Council for all desktops on startup" });
  expect(messages()).toContain("all available paired desktops");
  expect(messages()).toContain("Startup currently opens only this computer’s Council");
  await act(async () => toggle().onValueChange(true));
  expect(await AsyncStorage.getItem(`${selectedKey}:startup`)).toBe("all");
  expect(await readStartupMode(selectedKey)).toBe("all");
  expect(await readStartup(selectedKey)).toBe(true);
  expect(messages()).not.toContain("currently opens only");
  expect(props.onStartup).toHaveBeenCalledTimes(1);
  expect(props.onOpen).not.toHaveBeenCalled();
  await press("Close");
  await act(async () => tree.update(createElement(Fragment)));
  setLanguage("zh");
  await rerender(); await flush();
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", "shot"], ["mac", "pair", "shot", true]]);
  await press("军机处启动页设置 · Studio");
  expect(toggle()).toMatchObject({ value: true, accessibilityLabel: "启动时打开所有电脑的军机处" });
  expect(messages()).toContain("所有可用配对电脑");
  await act(async () => toggle().onValueChange(false));
  expect(await readStartupMode(selectedKey)).toBe("off");
  expect(await readStartup(selectedKey)).toBe(false);
  expect(await readStartupMode(peerKey)).toBe("all");
  expect(api.mock.calls.map(([, request]) => request.op)).toEqual(["status", "status", "status", "status"]);
});

test("unknown startup values and another scope’s unified choice grant no launch", async () => {
  await AsyncStorage.setItem(`${selectedKey}:startup`, "true");
  await saveStartup(readerKey("mac", "pair", "other"), true, true);
  await mount(entry());
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", undefined]]);
  expect(await readStartup(selectedKey)).toBe(false);
});

test("only the selected reader owns the shortcut; changing the pairing or scope dismisses it", async () => {
  await saveStartup(peerKey, true);
  await mount(entry());
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", undefined]]);
  await press("Council startup settings · Studio");
  expect(tree.root.findByType(Switch).props.value).toBe(false);
  await act(async () => tree.root.findByType(Switch).props.onValueChange(true));
  expect(await readStartupMode(selectedKey)).toBe("all");
  expect(await readStartupMode(peerKey)).toBe("single");
  expect(props.onOpen).not.toHaveBeenCalled();
  selected.desktops[1]!.pairId = "new";
  await rerender();
  expect(get("council-startup-dialog")).toBeUndefined();
  expect(label()).not.toContain("Studio");
  await flush();
  await press("Council startup settings · Studio");
  expect(tree.root.findByType(Switch).props.value).toBe(false);
  selected.desktopSettingsRevision++; response.scopeId = "other";
  await rerender(); await flush();
  expect(get("council-startup-dialog")).toBeUndefined();
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", undefined]]);
});

test("a slow selected desktop never delays a peer or publishes after re-pairing", async () => {
  let finish!: (value: typeof response) => void;
  api.mockImplementation(id => id === "peer" ? Promise.resolve({ ...response, briefKeys: [] }) : new Promise(done => { finish = done; }));
  await saveStartup(selectedKey, true);
  await mount(entry());
  expect(label()).toBe("Council");
  expect(get("council-startup-shortcut")).toBeUndefined();
  expect(props.onStartup).not.toHaveBeenCalled();
  selected.desktops[1]!.pairId = "replacement";
  await rerender();
  await act(async () => finish({ ...response, briefKeys: ["stale"] }));
  expect(label()).toBe("Council");
  expect(get("council-startup-shortcut")).toBeUndefined();
  expect(props.onStartup).not.toHaveBeenCalled();
  api.mockResolvedValue({ ...response, briefKeys: [] });
  await flush();
  expect(label()).toBe("Council");
  expect(get("council-startup-shortcut")).toBeDefined();
  expect(props.onStartup.mock.calls).toEqual([["mac", "replacement", undefined]]);
});

test("startup only reads the selected reader after normal launch is confirmed", async () => {
  response.briefKeys = [];
  await saveStartup(selectedKey, true);
  const read = jest.spyOn(AsyncStorage, "getItem");
  await mount(createElement(CouncilHomeEntry, { ...props, onStartup: undefined }));
  expect(get("council-startup-shortcut")).toBeDefined();
  expect(read).not.toHaveBeenCalled();
  await rerender();
  expect(read.mock.calls).toEqual([[`${selectedKey}:startup`]]);
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", "shot"]]);
  expect(api).toHaveBeenCalledTimes(2);
});

test("a disk failure cannot opt in or suppress the other reader's dot", async () => {
  response.briefKeys = ["a"];
  const read = AsyncStorage.getItem.bind(AsyncStorage);
  jest.spyOn(AsyncStorage, "getItem").mockImplementation(key => key.startsWith(selectedKey) ? Promise.reject(new Error("disk")) : read(key));
  await mount(entry());
  expect(label()).toBe("Council, new to-dos");
  expect(props.onStartup.mock.calls).toEqual([["mac", "pair", undefined]]);
});

test("delayed preference and unread reads cannot outlive verification", async () => {
  response.briefKeys = ["a"];
  peer.desktopReadable = peer.desktopOnline = false;
  let finish!: (value: string) => void;
  jest.spyOn(AsyncStorage, "getItem").mockImplementationOnce(() => new Promise(done => { finish = done; }));
  await saveStartup(selectedKey, true);
  await mount(entry());
  selected.presence.control = "standby";
  await rerender();
  await act(async () => finish("[]"));
  expect(props.onStartup).not.toHaveBeenCalled();
  expect(get("council-home-entry")).toBeUndefined();
});
