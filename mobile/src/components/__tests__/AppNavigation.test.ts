import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { AppState, BackHandler, Linking } from "react-native";
import App from "../../../App";
import * as Notifications from "expo-notifications";
import { SessionsScreen } from "../../screens/SessionsScreen";
import { AppsScreen } from "../../screens/AppsScreen";
import { ChatScreen } from "../../features/chat/ChatScreen";
import { SettingsScreen } from "../../features/settings/SettingsScreen";
import { CouncilScreen } from "../../features/council/CouncilScreen";
import { DesktopsScreen } from "../../screens/DesktopsScreen";
import { PairingScreen } from "../../screens/PairingScreen";
import { markShareLanded } from "../../share/shareInbox";

// Navigation tests exercise Council launches as if the visibility flag were on.
jest.mock("../../features/council/availability", () => {
  const actual = jest.requireActual("../../features/council/availability");
  return {
    ...actual,
    COUNCIL_HIDDEN: false,
    COUNCIL_VISIBLE: true,
    councilSupported: (capabilities?: { has(feature: string): boolean } | null) => actual.councilCapable(capabilities),
  };
});

const mockRemote: {
  phase: string;
  credentials: { pairId: string; expectedDesktopId?: string } | null;
  desktopReadable: boolean;
  capabilities: Set<string>;
  activeDesktopId: string | null;
  desktops: { desktopId: string; pairId: string }[];
  connectionPresentation: { level: string };
  selectedSessionId: string;
  draft: boolean;
  openSessionOnDesktop: jest.Mock;
} = {
  openSessionOnDesktop: jest.fn(),
  phase: "ready",
  desktopReadable: true,
  capabilities: new Set(["council_v1"]),
  credentials: { pairId: "pair" },
  activeDesktopId: "desktop",
  desktops: [{ desktopId: "desktop", pairId: "pair" }],
  connectionPresentation: { level: "connected" },
  selectedSessionId: "",
  draft: false,
};
jest.mock("../../remote/RemoteContext", () => ({ DesktopScope: ({ children }: { children: unknown }) => children, RemoteProvider: ({ children }: { children: unknown }) => children, useRemoteControls: () => mockRemote }));
jest.mock("expo-status-bar", () => ({ StatusBar: () => null }));
// SDK 58 registers a foreground handler during import. Supply the native
// notification boundary so replacing that handler has a removable subscription.
jest.mock("expo-notifications", () => ({
  setNotificationHandler: jest.fn(),
  addNotificationResponseReceivedListener: jest.fn(() => ({ remove: jest.fn() })),
  getLastNotificationResponse: jest.fn(() => null),
  clearLastNotificationResponse: jest.fn(),
}));
jest.mock("react-native-safe-area-context", () => ({ SafeAreaProvider: ({ children }: { children: unknown }) => children }));
let mockOpenApps: (() => void) | null = null;
jest.mock("../../screens/SessionsScreen", () => ({
  SessionsScreen: (props: { onOpenApps?(): void }) => {
    mockOpenApps = props.onOpenApps ?? null;
    return null;
  },
}));
jest.mock("../../screens/AppsScreen", () => ({ AppsScreen: () => null }));
jest.mock("../../features/settings/SettingsScreen", () => ({ SettingsScreen: () => null }));
jest.mock("../../features/council/CouncilScreen", () => ({ CouncilScreen: () => null }));
jest.mock("../../features/chat/ChatScreen", () => ({ ChatScreen: () => null }));
jest.mock("../../screens/DesktopsScreen", () => ({ DesktopsScreen: () => null }));
jest.mock("../../screens/PairingScreen", () => ({ PairingScreen: () => null }));
jest.mock("../../share/ShareIntakeMenu", () => ({ ShareIntakeMenu: () => null }));
jest.mock("../../update/useUpdateReminder", () => ({ useUpdateReminder: () => {} }));
let mockLanguageReady = true;
jest.mock("../../i18n/useSystemLanguage", () => ({ useSystemLanguage: () => mockLanguageReady }));
// The appearance read is the other half of the launch gate. It is a real async
// read of storage, so this file drives it with a flag — like the language above
// — and `ThemeContext.test.ts` covers the read itself.
let mockAppearanceReady = true;
jest.mock("../../theme/ThemeContext", () => ({
  ...jest.requireActual<typeof import("../../theme/ThemeContext")>("../../theme/ThemeContext"),
  useAppearanceReady: () => mockAppearanceReady,
}));

test("waits for the saved appearance before mounting app screens", () => {
  mockAppearanceReady = false;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
  mockAppearanceReady = true;
  act(() => tree.update(createElement(App)));
  expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
  act(() => tree.unmount());
});

test("waits for the saved language before mounting app screens", () => {
  mockLanguageReady = false;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
  mockLanguageReady = true;
  act(() => tree.update(createElement(App)));
  expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
  act(() => tree.unmount());
});

test("a pairing the desktop ended keeps the app on its list, not the scan screen", () => {
  // The reported defect: after the desktop deleted this pairing, the phone threw
  // its own pages away and landed on the QR screen — whose back arrow is gone,
  // because a cold start has nothing behind it. The pairing is over (the list
  // draws 配对已失效 and offers to remove it); the app is not.
  mockRemote.connectionPresentation = { level: "disconnected", customerState: "pairingExpired" } as never;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(PairingScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(DesktopsScreen)).toHaveLength(0);
  } finally {
    act(() => tree.unmount());
    mockRemote.connectionPresentation = { level: "connected" };
  }
});

// The machine is still selected and registered, but this phone holds no usable
// credential for it (the pairing ended, the credential was wiped, the first read
// failed). That used to render the startup chooser — a page whose rows are a
// choice rather than a way back, with no back arrow — so the reader could not
// get back into the app at all. The app's own pages are where that belongs: the
// list says what happened and offers the way out.
test("a selected machine without a credential stays inside the app", () => {
  mockRemote.credentials = null;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(DesktopsScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(PairingScreen)).toHaveLength(0);
  } finally {
    act(() => tree.unmount());
    mockRemote.credentials = { pairId: "pair" };
  }
});

test("opens the desktop picker only when no machine is selected", () => {
  mockRemote.activeDesktopId = null;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    expect(tree.root.findAllByType(DesktopsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(PairingScreen)).toHaveLength(0);
    expect(tree.root.findByType(DesktopsScreen).props.onBack).toBeUndefined();
  } finally {
    act(() => tree.unmount());
    mockRemote.activeDesktopId = "desktop";
  }
});

test("opens pairing only when there are no saved desktops", () => {
  const desktops = mockRemote.desktops;
  const active = mockRemote.activeDesktopId;
  mockRemote.credentials = null;
  mockRemote.activeDesktopId = null;
  mockRemote.desktops = [];
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  expect(tree.root.findAllByType(PairingScreen)).toHaveLength(1);
  expect(tree.root.findAllByType(DesktopsScreen)).toHaveLength(0);
  act(() => tree.unmount());
  mockRemote.credentials = { pairId: "pair" };
  mockRemote.activeDesktopId = active;
  mockRemote.desktops = desktops;
});

test("the list's Apps destination opens the Apps screen and returns to the list", () => {
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    expect(mockOpenApps).not.toBeNull();
    act(() => mockOpenApps!());
    expect(tree.root.findAllByType(AppsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
    act(() => tree.root.findByType(AppsScreen).props.onBack());
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(AppsScreen)).toHaveLength(0);
  } finally { act(() => tree.unmount()); }
});

test("Council keeps the selected host until an explicit switch and returns to the list", () => {
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    act(() => tree.root.findByType(SessionsScreen).props.onOpenCouncil("peer-one"));
    expect(tree.root.findByType(CouncilScreen).props.desktopId).toBe("peer-one");
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
    act(() => tree.root.findByType(CouncilScreen).props.onSwitch("peer-two"));
    expect(tree.root.findByType(CouncilScreen).props.desktopId).toBe("peer-two");
    mockRemote.desktops.push({ desktopId: "peer-two", pairId: "pair-two" });
    try {
      act(() => tree.root.findByType(CouncilScreen).props.onSettings());
      expect(tree.root.findByType(SettingsScreen).props).toMatchObject({ deviceId: "peer-two", initialPage: "council" });
      expect(tree.root.findAllByType(CouncilScreen)).toHaveLength(0);
      act(() => tree.root.findByType(SettingsScreen).props.onClose());
      expect(tree.root.findByType(CouncilScreen).props.desktopId).toBe("peer-two");
    } finally { mockRemote.desktops.pop(); }
    act(() => tree.root.findByType(CouncilScreen).props.onBack());
    expect(tree.root.findAllByType(CouncilScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
  } finally {
    act(() => tree.unmount());
  }
});

test("hardware back returns from device settings and a missing pairing never falls back to another computer", () => {
  const back = jest.spyOn(BackHandler, "addEventListener");
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    act(() => tree.root.findByType(SessionsScreen).props.onOpenCouncil("desktop"));
    act(() => tree.root.findByType(CouncilScreen).props.onSettings());
    act(() => { back.mock.calls.at(-1)![1]({ type: "hardwareBackPress", timeStamp: 10 }); });
    expect(tree.root.findByType(CouncilScreen).props.desktopId).toBe("desktop");
    act(() => tree.root.findByType(CouncilScreen).props.onSwitch("missing"));
    act(() => tree.root.findByType(CouncilScreen).props.onSettings());
    expect(tree.root.findAllByType(SettingsScreen)).toHaveLength(0);
    expect(tree.root.findByType(CouncilScreen).props.desktopId).toBe("missing");
  } finally {
    act(() => tree.unmount());
    back.mockRestore();
  }
});

test("opening a Council source keeps the workspace alive and gives chat a return control", async () => {
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    act(() => tree.root.findByType(SessionsScreen).props.onOpenCouncil("a-specific-host"));
    const screen = tree.root.findByType(CouncilScreen);
    await act(async () => screen.props.onOpenSession("cover"));
    expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledWith("a-specific-host", "cover");
    expect(tree.root.findByType(CouncilScreen)).toBe(screen);
    const link = createElement("View", { testID: "return-to-brief" });
    expect(screen.props.renderChat(link)).toMatchObject({ type: ChatScreen, props: { returnAction: link } });
    act(() => markShareLanded());
    expect(tree.root.findAllByType(CouncilScreen)).toHaveLength(0);
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
  } finally { act(() => tree.unmount()); }
});

test.each(["normal", "all", "peer", "different pairing", "tap", "session", "draft", "reconnect", "share", "notification", "link", "apps", "no preference"])("cold launch respects the active pairing and prior intent: %s", async kind => {
  const initial = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  const initialURL = Linking.getInitialURL;
  Linking.getInitialURL = async () => kind === "link" ? "future://open/conversation" : null;
  mockRemote.credentials = { expectedDesktopId: "desktop", pairId: "pair" };
  mockRemote.phase = "connecting";
  mockRemote.desktops.push({ desktopId: "peer", pairId: "another" });
  let tree!: ReactTestRenderer;
  try {
    await act(async () => { tree = create(createElement(App)); });
    const render = () => act(() => tree.update(createElement(App)));
    const list = () => tree.root.findByType(SessionsScreen).props;
    mockRemote.phase = "booting"; render();
    mockRemote.phase = "connecting"; render();
    mockRemote.phase = "ready"; render();
    if (kind === "tap") act(() => list().onInteract());
    if (kind === "share") act(() => markShareLanded());
    if (kind === "notification") {
      mockRemote.openSessionOnDesktop.mockResolvedValueOnce(undefined);
      const tap = jest.mocked(Notifications.addNotificationResponseReceivedListener).mock.calls[0]![0];
      const content: Notifications.NotificationContent = {
        title: "Task", subtitle: null, body: null, sound: null, categoryIdentifier: null,
        launchImageName: null, threadIdentifier: null, badge: null, attachments: [],
        data: { desktopId: "peer", sessionId: "explicit" },
      };
      act(() => tap({ actionIdentifier: "default", notification: { date: 1, request: { identifier: "task", trigger: null, content } } }));
      expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledWith("peer", "explicit");
    }
    if (kind === "apps") {
      act(() => list().onOpenApps());
      act(() => tree.root.findByType(AppsScreen).props.onBack());
    }
    if (kind === "session") { mockRemote.selectedSessionId = "s"; render(); mockRemote.selectedSessionId = ""; render(); }
    if (kind === "draft") { mockRemote.draft = true; render(); mockRemote.draft = false; render(); }
    if (kind === "reconnect") { mockRemote.phase = "reconnecting"; render(); mockRemote.phase = "ready"; render(); }
    if (kind === "link") expect(list().onCouncilStartup).toBeUndefined();
    else act(() => list().onCouncilStartup(kind === "peer" ? "peer" : "desktop", kind === "different pairing" ? "another" : "pair", kind === "no preference" ? undefined : "account", kind === "all"));
    if (kind === "normal" || kind === "all") {
      expect(tree.root.findByType(CouncilScreen).props.all).toBe(kind === "all");
      const council = tree.root.findByType(CouncilScreen);
      expect(council.props).toMatchObject({ desktopId: "desktop", startup: { pairId: "pair", scopeId: "account" } });
      act(() => council.props.onBack());
    }
    expect(tree.root.findAllByType(CouncilScreen)).toHaveLength(0);
    act(() => list().onCouncilStartup?.("desktop", "pair", "account"));
    expect(tree.root.findAllByType(CouncilScreen)).toHaveLength(0);
  } finally {
    act(() => tree.unmount()); Linking.getInitialURL = initialURL; Object.defineProperty(AppState, "currentState", initial);
    mockRemote.phase = "ready"; mockRemote.desktops.pop(); mockRemote.credentials = { pairId: "pair" };
  }
});

test("pairing returns to device management before the conversation list", () => {
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    act(() => tree.root.findByType(SessionsScreen).props.onManageDesktops());
    act(() => tree.root.findByType(DesktopsScreen).props.onAdd());
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
    act(() => tree.root.findByType(PairingScreen).props.onBack());
    expect(tree.root.findAllByType(DesktopsScreen)).toHaveLength(1);
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(0);
    act(() => tree.root.findByType(DesktopsScreen).props.onBack());
    expect(tree.root.findAllByType(SessionsScreen)).toHaveLength(1);
  } finally { act(() => tree.unmount()); }
});

test.each(["", "existing-session"])("a share remounts the composer even when destination %s is already open", sessionId => {
  mockRemote.selectedSessionId = sessionId;
  mockRemote.draft = !sessionId;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    const composer = tree.root.findByType(ChatScreen);
    act(() => markShareLanded());
    expect(tree.root.findByType(ChatScreen)).not.toBe(composer);
    expect(mockRemote.selectedSessionId).toBe(sessionId);
  } finally {
    act(() => tree.unmount());
    mockRemote.selectedSessionId = "";
    mockRemote.draft = false;
  }
});

test("opening and closing a chat retains the list instance and disables its background handlers", () => {
  jest.useFakeTimers();
  let tree: ReactTestRenderer;
  act(() => { tree = create(createElement(App)); });
  try {
    const list = tree!.root.findByType(SessionsScreen);
    for (let round = 0; round < 5; round++) {
      mockRemote.selectedSessionId = "session";
      act(() => tree!.update(createElement(App)));
      expect(tree!.root.findByType(SessionsScreen)).toBe(list);
      expect(list.props.active).toBe(false);
      expect(tree!.root.findAllByType(ChatScreen)).toHaveLength(1);
      mockRemote.selectedSessionId = "";
      act(() => tree!.update(createElement(App)));
      expect(tree!.root.findByType(SessionsScreen)).toBe(list);
      expect(list.props.active).toBe(true);
      expect(tree!.root.findAllByType(ChatScreen)).toHaveLength(0);
    }
  } finally {
    act(() => tree!.unmount());
    jest.useRealTimers();
    mockRemote.selectedSessionId = "";
  }
});


test("all-computer entry targets the selected source for chat and one settings surface only", async () => {
  mockRemote.desktops.push({ desktopId: "peer", pairId: "other" });
  let tree!: ReactTestRenderer;
  await act(async () => { tree = create(createElement(App)); });
  try {
    act(() => tree.root.findByType(SessionsScreen).props.onOpenCouncil("desktop", true));
    const page = tree.root.findByType(CouncilScreen).props;
    expect(page.all).toBe(true);
    const current = () => true;
    await page.onOpenSession("same", { desktopId: "peer", pairId: "other" }, current);
    expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledWith("peer", "same", { pairId: "other", current });
    await expect(page.onOpenSession("same", { desktopId: "peer", pairId: "old" }, current)).rejects.toThrow("stale_desktop");
    const calls = mockRemote.openSessionOnDesktop.mock.calls.length;
    await expect(page.onOpenSession("same")).rejects.toThrow("stale_desktop");
    await expect(page.onOpenSession("same", { desktopId: "peer", pairId: "other" })).rejects.toThrow("stale_desktop");
    expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledTimes(calls);
    act(() => page.onSettings());
    expect(tree.root.findAllByType(SettingsScreen)).toHaveLength(0);
    act(() => page.onSettings("peer", "old"));
    expect(tree.root.findAllByType(SettingsScreen)).toHaveLength(0);
    act(() => page.onSettings("peer", "other"));
    expect(tree.root.findByType(SettingsScreen).props.deviceId).toBe("peer");
    act(() => tree.root.findByType(SettingsScreen).props.onClose());
    expect(tree.root.findByType(CouncilScreen).props.all).toBe(true);
  } finally { act(() => tree.unmount()); mockRemote.desktops.pop(); }
});
