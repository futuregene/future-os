import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Alert, BackHandler, Modal, StyleSheet, Text } from "react-native";
import { Button } from "../../components/Button";
import { peerIconId, PEER_ICONS } from "../../remote/peerIcons";
import { connectionPresentation } from "../../remote/connectionPresentation";
import type { MachineSummary } from "../../remote/desktopStatus";
import type { PairedDesktop } from "../../remote/types";
import { lightColors } from "../../theme/tokens";
import { DesktopsScreen } from "../DesktopsScreen";

const mockRemote: {
  credentials: { pairId: string; expectedDesktopId?: string } | null;
  /** The machine the app has open, which outlives a runtime that has not
   * reported its credentials yet. */
  activeDesktopId: string | null;
  desktops: PairedDesktop[];
  switchDesktop: jest.Mock;
  removeDesktop: jest.Mock;
  presence: { control?: "active" | "standby"; holder?: { name?: string } | null } | null;
  connectionPresentation: ReturnType<typeof connectionPresentation>;
  catalogs: { machines: MachineSummary[] };
} = {
  credentials: { pairId: "pair-1", expectedDesktopId: "desktop-1" },
  activeDesktopId: "desktop-1",
  desktops: [
    { desktopId: "desktop-1", pairId: "pair-1" },
    { desktopId: "desktop-2", pairId: "pair-2" },
  ],
  switchDesktop: jest.fn(),
  removeDesktop: jest.fn(),
  // The open machine answers and is this phone's to drive; the other one's
  // runtime has nothing to say about it (see the tests that give it a state).
  presence: { control: "active" },
  connectionPresentation: connectionPresentation({ phase: "ready", desktopOnline: true }),
  catalogs: { machines: [] },
};
/** The machine each device page was scoped to, in render order. */
const mockScopes: string[] = [];
jest.mock("../../remote/RemoteContext", () => ({
  useRemoteControls: () => mockRemote,
  // A device page reads the machine it names; the scope itself is the
  // provider's, with its own tests. Here it only has to be reachable, for the
  // right machine, and render what it wraps.
  DesktopScope: ({ desktopId, children }: { desktopId: string; children: unknown }) => {
    mockScopes.push(desktopId);
    return children;
  },
}));
// The device page is a stack of its own with its own tests; here it only has to
// be reachable, for the right machine, and closable.
jest.mock("../../features/settings/SettingsScreen", () => ({ SettingsScreen: "SettingsScreen" }));
// The name/icon editor is its own surface with its own tests; here it only has
// to be opened, for the right machine, and closable.
jest.mock("../DesktopLabelDialog", () => ({ DesktopLabelDialog: "DesktopLabelDialog" }));
jest.mock("lucide-react-native", () => ({
  ArrowLeft: "ArrowLeft",
  Pencil: "Pencil",
  Plus: "Plus",
  Check: "Check",
  Settings2: "Settings2",
  Trash2: "Trash2",
}));
// The machine mark is drawn from the shared peer-icon set; these tests are
// about which id each row gets, so the glyph itself is one named stub.
jest.mock("../../remote/PeerIconGlyph", () => ({ PeerIconGlyph: "PeerIconGlyph" }));
jest.mock("react-native-safe-area-context", () => ({
  SafeAreaView: "SafeAreaView",
  useSafeAreaInsets: () => ({ top: 24, bottom: 34, left: 0, right: 0 }),
}));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { name?: string }) => options?.name ? `${key}: ${options.name}` : key,
  }),
}));

let tree: ReactTestRenderer;
const onBack = jest.fn();
const onAdd = jest.fn();
const onOpenConversation = jest.fn();

/** The device page, as the session list opens it. */
async function render(): Promise<void> {
  await act(async () => {
    tree = create(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation }));
  });
}

/** The startup picker: the same list with no back action and nothing behind it. */
async function renderPicker(): Promise<void> {
  await act(async () => {
    tree = create(createElement(DesktopsScreen, { onAdd }));
  });
}

function pressables(accessibilityLabel: string) {
  return tree.root.findAll((node) =>
    typeof node.props.onPress === "function" && node.props.accessibilityLabel === accessibilityLabel,
  );
}

/** A machine's row, by the name drawn on it. A plain `View` draws its props
 * through to a host view, so a row can match twice — the outer match, first in
 * the tree, is the one carrying the state. */
const row = (name: string) =>
  tree.root.findAll((node) => node.props.accessibilityLabel === name)[0]!;

/** The rows that are a control: the startup picker's, and only those. */
const rowControls = (name: string) =>
  tree.root.findAll((node) =>
    typeof node.props.onPress === "function" && node.props.accessibilityLabel === name,
  );

const button = (label: string) =>
  tree.root.findAllByType(Button).find((node) => node.props.label === label)!;

const texts = () => tree.root.findAllByType(Text).map((node) => node.props.children).flat().filter(
  (child): child is string => typeof child === "string",
);

/**
 * The machine mark each card draws, in row order.
 *
 * Resolved through `peerIconId`, because that is what the glyph draws: a card
 * with no icon of its own is handed `undefined` and the default is what appears.
 */
const glyphIds = () => tree.root.findAll(node => String(node.type) === "PeerIconGlyph").map(node => peerIconId(node.props.id));

/** The device page the list opened, if any. */
const devicePage = () => tree.root.findAllByType("SettingsScreen" as never)[0];
/** The name/icon editor the list opened, if any. */
const labelDialog = () => tree.root.findAllByType("DesktopLabelDialog" as never)[0];

beforeEach(async () => {
  jest.clearAllMocks();
  mockScopes.length = 0;
  mockRemote.credentials = { pairId: "pair-1", expectedDesktopId: "desktop-1" };
  mockRemote.activeDesktopId = "desktop-1";
  mockRemote.desktops = [
    { desktopId: "desktop-1", pairId: "pair-1" },
    { desktopId: "desktop-2", pairId: "pair-2" },
  ];
  mockRemote.presence = { control: "active" };
  mockRemote.connectionPresentation = connectionPresentation({ phase: "ready", desktopOnline: true });
  mockRemote.catalogs = { machines: [] };
  mockRemote.switchDesktop.mockResolvedValue(undefined);
  mockRemote.removeDesktop.mockResolvedValue(undefined);
  jest.spyOn(Alert, "alert").mockImplementation(() => {});
  await render();
});
afterEach(() => act(() => tree.unmount()));

/**
 * Which machine the phone is reading is not drawn on this list. The mark read
 * as a third control on a row whose two controls are the actions beside it, and
 * the list is a description of the machines (see the screen's own note). Which
 * machine a new conversation belongs to is asked for where one is created, and
 * assistive tech still gets the machine in use here.
 */
test("draws the machine in use plainly, saying which it is only to assistive tech", () => {
  expect(row("desktop-1").props.accessibilityState.selected).toBe(true);
  expect(row("desktop-2").props.accessibilityState.selected).toBe(false);
  expect(tree.root.findAllByType("Check" as never)).toHaveLength(0);
  // The highlight is gone with the mark: no row is painted as the current one.
  expect(tree.root.findAll(
    (node) => StyleSheet.flatten(node.props.style)?.backgroundColor === lightColors.accentSoft,
  )).toHaveLength(0);
});

/**
 * A machine that is open but whose runtime has not reported yet is still the
 * machine in use: the pairing names it, and a picker that read as "nothing
 * selected" for the seconds its connection takes to come up would make the
 * reader choose a machine the app already chose.
 */
test("a machine still starting is the one in use from the pairing, not from its credentials", async () => {
  // The runtime is still booting, so no credentials have arrived from it…
  mockRemote.credentials = null;
  // …and the app's own record of the open machine is what names it.
  mockRemote.activeDesktopId = "desktop-2";
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });

  expect({
    desktop1: row("desktop-1").props.accessibilityState.selected,
    desktop2: row("desktop-2").props.accessibilityState.selected,
  }).toEqual({ desktop1: false, desktop2: true });
});

/**
 * The page is about the machines, not a way to switch between them. A tap on a
 * row used to switch the active desktop and leave for the session list: a move
 * nobody asked for on a page opened to look at the machines, and one that threw
 * the page away with it. Switching is the session list's device picker.
 */
test("a machine's row is not a control on the device page", () => {
  expect(rowControls("desktop-1")).toHaveLength(0);
  expect(rowControls("desktop-2")).toHaveLength(0);
  expect(row("desktop-2").props.onPress).toBeUndefined();
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
  expect(onBack).not.toHaveBeenCalled();
});

/**
 * The list has one action per machine that opens everything the machine itself
 * answers — its automation, models, providers, skills and tasks. It is the only
 * way in: the phone's own settings screen has no device rows at all, and the
 * name and icon are edited on the row itself.
 */
test("the configure action opens that desktop's own page, and only when asked", async () => {
  expect(devicePage()).toBeUndefined();
  // Nothing on this list reads a machine's settings, and no page exists to read
  // them for.
  expect(mockScopes).toHaveLength(0);
  act(() => pressables("desktops.settings")[1]!.props.onPress());
  const page = devicePage()!;
  expect(page.props.deviceId).toBe("desktop-2");
  expect(page.props.onOpenConversation).toBe(onOpenConversation);
  // The page reads the machine it was opened for — not the one in use.
  expect(mockScopes).toContain("desktop-2");
  expect(mockScopes).not.toContain("desktop-1");
  // Nothing was written just by opening it: the name and icon live in the page.
  act(() => page.props.onClose());
  expect(devicePage()).toBeUndefined();
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
});

/**
 * A machine that cannot answer has nothing behind its gear: the page it opens
 * reads and writes that machine for every row, so it would open only to say "not
 * connected". The row says the state instead, in place of the id, because a
 * greyed control with no explanation reads as a broken app.
 */
test("a machine that is not answering does not offer its settings, and says why", async () => {
  mockRemote.connectionPresentation = connectionPresentation({ phase: "stopped", desktopOnline: false });
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });

  const gear = pressables("desktops.settings")[0]!;
  expect(gear.props.disabled).toBe(true);
  expect(gear.props.accessibilityState.disabled).toBe(true);
  // The reason is on the row, where the greyed control is.
  expect(texts()).toContain("connection.machine.offline");
  expect(devicePage()).toBeUndefined();
});

/**
 * Nominal but not answering yet: a machine mid-handshake or with its agent
 * restarting answers nothing, so its page would be the same dead end. It is one
 * of the machine's own states, not a fault, so the words come from the status.
 */
test("a machine still connecting offers no settings either", async () => {
  mockRemote.connectionPresentation = connectionPresentation({ phase: "ready", desktopOnline: false });
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });
  expect(pressables("desktops.settings")[0]!.props.disabled).toBe(true);
  expect(texts().some(text => text.startsWith("connection.machine."))).toBe(true);
});

/**
 * A machine another device drives answers every heartbeat and refuses every
 * read and write — so the page would draw one banner and no rows. The row names
 * the holder instead, which is the fact the reader needs; taking the machine
 * back is offered where the machine is picked and on the connection sheet.
 */
test("a machine in somebody else's hands does not offer its settings", async () => {
  mockRemote.presence = { control: "standby", holder: { name: "Studio laptop" } };
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });

  expect(pressables("desktops.settings")[0]!.props.disabled).toBe(true);
  expect(texts()).toContain("desktops.heldBy: Studio laptop");
  // Naming it is this phone's own record and keeps working while it is held; so
  // does unpairing, which is the way out of a pairing nobody can use.
  expect(pressables("desktops.editLabel")[0]!.props.disabled).toBe(false);
  expect(pressables("sessions.unpair")[0]!.props.disabled).toBe(false);
});

/** A holder that never declared a name still gets a sentence, not a blank. */
test("a held machine with no holder name still says it is taken over", async () => {
  mockRemote.presence = { control: "standby", holder: null };
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });
  expect(texts()).toContain("connection.machineStandbyHint");
});

/**
 * The other machines keep their own runtimes, so their state comes from those
 * rather than from the open connection: one row's gear answers for one machine.
 */
test("each row answers for its own machine, not for the one in use", async () => {
  mockRemote.catalogs = {
    machines: [
      { desktopId: "desktop-2", label: "desktop-2", active: false, status: "offline" },
    ],
  };
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });

  // The open machine is fine; the other one is not there.
  expect(pressables("desktops.settings")[0]!.props.disabled).toBe(false);
  expect(pressables("desktops.settings")[1]!.props.disabled).toBe(true);
  expect(pressables("desktops.editLabel")[1]!.props.disabled).toBe(false);
});

/** A machine nothing has reported on yet is not treated as a fault. */
test("a machine with no reported state keeps its settings action", async () => {
  mockRemote.catalogs = { machines: [] };
  await act(async () => { tree.update(createElement(DesktopsScreen, { onBack, onAdd, onOpenConversation })); });
  expect(pressables("desktops.settings")[1]!.props.disabled).toBe(false);
});

/**
 * Answering and this phone's to drive: the row is the plain description it was,
 * with the id where the state would go — no state label is drawn on a machine
 * that has nothing to report.
 */
test("an answering machine draws no state line", async () => {
  expect(pressables("desktops.settings")[0]!.props.disabled).toBe(false);
  expect(texts()).toContain("desktop-1");
  expect(texts().some(text => text.startsWith("connection.machine."))).toBe(false);
  expect(texts()).not.toContain("connection.machineStandbyHint");
});

test("each row's name carries the editor for that machine", async () => {
  expect(labelDialog()).toBeUndefined();  // One per row, and none of them is the row itself: the label is the phone's,
  // so it is edited where it is drawn.
  expect(pressables("desktops.editLabel")).toHaveLength(2);
  act(() => pressables("desktops.editLabel")[1]!.props.onPress());
  expect(labelDialog()!.props.desktop).toEqual(mockRemote.desktops[1]);
  // Editing a label is not configuring the machine: no settings page opens, and
  // nothing about which machine the phone reads changes.
  expect(devicePage()).toBeUndefined();
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
  act(() => labelDialog()!.props.onClose());
  expect(labelDialog()).toBeUndefined();
});

test("the startup picker's rows carry no inner control", async () => {
  act(() => tree.unmount());
  await renderPicker();
  // There the whole row is the choice: a pressing target inside a pressing
  // target would take the tap that picks the machine.
  expect(pressables("desktops.editLabel")).toHaveLength(0);
});

test("the configure action is the row's action, and it stays reachable", async () => {
  // The gear and the label editor share the row; both have to still be findable,
  // and neither may shadow the other.
  expect(pressables("desktops.settings")).toHaveLength(2);
  act(() => pressables("desktops.settings")[0]!.props.onPress());
  expect(devicePage()!.props.deviceId).toBe("desktop-1");
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
});

test("system back returns from device management", async () => {
  act(() => tree.unmount());
  const subscribe = jest.spyOn(BackHandler, "addEventListener").mockReturnValue({ remove: jest.fn() });
  try {
    await render();
    const handler = subscribe.mock.calls.at(-1)![1];
    act(() => { expect(handler({ type: "hardwareBackPress", timeStamp: 1 })).toBe(true); });
    expect(onBack).toHaveBeenCalledTimes(1);
  } finally { subscribe.mockRestore(); }
});

/**
 * The startup picker is the same list with nothing behind it, and there the row
 * *is* the choice: with no session list to go back to, a device page that only
 * described the machines would leave the phone with no way to pick one.
 */
test("a startup picker still lets the row choose the machine", async () => {
  act(() => tree.unmount());
  await renderPicker();
  expect(pressables("common.back")).toHaveLength(0);
  await act(async () => rowControls("desktop-2")[0]!.props.onPress());
  expect(mockRemote.switchDesktop).toHaveBeenCalledWith("desktop-2");
  expect(onBack).not.toHaveBeenCalled();
});

test("keeps the list in a centered column with side padding", () => {
  const column = tree.root.findAll(
    (node) => node.props.style?.alignSelf === "center" && node.props.style?.maxWidth > 0,
  )[0]!;
  expect(column.props.style.alignSelf).toBe("center");
  expect(column.props.style.paddingHorizontal).toBeGreaterThan(0);
});

test("opens the add-by-QR flow", () => {
  act(() => button("desktops.add").props.onPress());
  expect(onAdd).toHaveBeenCalled();
});

test("keeps the startup picker open and displays a failed switch", async () => {
  act(() => tree.unmount());
  await renderPicker();
  mockRemote.switchDesktop.mockRejectedValueOnce(new Error("storage unavailable"));
  await act(async () => rowControls("desktop-2")[0]!.props.onPress());
  expect(onBack).not.toHaveBeenCalled();
  expect(tree.root.findAll((node) => node.props.accessibilityRole === "alert").length).toBeGreaterThan(0);
});

test("falls back to the desktop id until the user names it", async () => {
  expect(texts()).toEqual(expect.arrayContaining(["desktop-1", "desktop-2"]));
});

/**
 * The icon is picked in this screen's editor and drawn on the row, and those are
 * two different files: storing an id that nothing reads back looks exactly like
 * a picker that works. Every card used to draw the same fixed monitor glyph, so
 * this screen was the one place the choice had no visible effect.
 */
test("draws each desktop with the icon the user gave it, and the default without one", async () => {
  act(() => tree.unmount());
  mockRemote.desktops = [
    { desktopId: "desktop-1", pairId: "pair-1", icon: "rocket" },
    { desktopId: "desktop-2", pairId: "pair-2" },
  ];
  await render();
  // The mark is drawn, not typed: the ids say which picture each card got.
  expect(glyphIds()).toEqual(["rocket", PEER_ICONS[0]!.id]);
});

test("shows the chosen name above the id", async () => {
  mockRemote.desktops = [
    { desktopId: "desktop-1", pairId: "pair-1", name: "Studio Mac" },
    { desktopId: "desktop-2", pairId: "pair-2" },
  ];
  await render();
  expect(texts()).toEqual(expect.arrayContaining(["Studio Mac", "desktop-1", "desktop-2"]));
});

test("a startup picker lets the system own the back gesture", async () => {
  act(() => tree.unmount());
  const subscribe = jest.spyOn(BackHandler, "addEventListener").mockReturnValue({ remove: jest.fn() });
  try {
    await renderPicker();
    const handler = subscribe.mock.calls.at(-1)![1];
    // Nothing to go back to: reporting "handled" would swallow the OS back
    // gesture and leave the user stuck on the picker.
    expect(handler({ type: "hardwareBackPress", timeStamp: 1 })).toBe(false);
    expect(onBack).not.toHaveBeenCalled();
  } finally { subscribe.mockRestore(); }
});

test("confirms removal of only the chosen desktop", async () => {
  act(() => pressables("sessions.unpair")[1]!.props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  act(() => modal.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress());
  expect(mockRemote.removeDesktop).not.toHaveBeenCalled();
  await act(async () => { modal.props.onDismiss(); });
  expect(mockRemote.removeDesktop).toHaveBeenCalledWith("desktop-2");
});

test("a refused removal is reported instead of silently leaving the desktop paired", async () => {
  mockRemote.removeDesktop.mockRejectedValueOnce(new Error("bridge unreachable"));
  act(() => pressables("sessions.unpair")[1]!.props.onPress());
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  act(() => modal.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress());
  await act(async () => { modal.props.onDismiss(); });
  expect(mockRemote.removeDesktop).toHaveBeenCalledWith("desktop-2");
  expect(tree.root.findAll(node => node.props.accessibilityRole === "alert").length).toBeGreaterThan(0);
  expect(texts()).toContain("desktops.actionFailed");
});

/**
 * The device page is a full-screen surface, so the system's own two ways out of
 * it are the dismissal and a back request. Both have to be routed: a page left
 * mounted behind a list that thinks it is closed keeps writing to the machine.
 */
test("the device page closes on a dismissal, and back leaves it to the page", async () => {
  const surface = () =>
    tree.root.findAllByType(Modal).find(node => node.props.presentationStyle === "fullScreen")!;
  expect(surface().props.visible).toBe(false);

  act(() => pressables("desktops.settings")[1]!.props.onPress());
  expect(surface().props.visible).toBe(true);
  expect(devicePage()).toBeDefined();

  // A back request is the page's own stack to answer — it has levels of its own,
  // and only the surface closes when it runs out of them.
  act(() => surface().props.onRequestClose());

  act(() => surface().props.onDismiss());
  expect(surface().props.visible).toBe(false);
  expect(devicePage()).toBeUndefined();
});
