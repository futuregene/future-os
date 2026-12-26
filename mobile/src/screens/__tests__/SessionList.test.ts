import { createElement } from "react";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";
import {
  Animated,
  BackHandler,
  Dimensions,
  FlatList,
  Modal,
  PanResponder,
  StyleSheet,
  Text,
  TextInput,
  type GestureResponderEvent,
  type PanResponderGestureState,
} from "react-native";
import { Button } from "../../components/Button";
import { DialogSurface } from "../../components/DialogSurface";
import { RenameModal } from "../../features/chat/components/RenameModal";
import { PeerIconGlyph } from "../../remote/PeerIconGlyph";
import type { RemoteSession, RemoteWorkspace } from "../../remote/types";
import { SessionList, type SessionListHandle } from "../SessionList";
import { RECENT_PAGE_SIZE } from "../recentRows";
import { layout } from "../../theme/tokens";
import { currentAppAlert, finishAppAlert } from "../../components/appAlerts";
import { ActionMenu } from "../../components/ActionMenu";
import type { DesktopCommands } from "../../remote/desktopCommands";
jest.mock("react-native-safe-area-context", () => ({ SafeAreaView: "SafeAreaView", useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }) }));

/** The catalogue every test starts from: tests repoint it freely, so the
 *  `beforeEach` below has to put it back. */
function defaultSessions(): RemoteSession[] {
  return [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
    { sessionId: "child", threadId: "tc", title: "Child", parentSessionId: "s1", streaming: false },
  ];
}

const mockRemote: {
  sessions: RemoteSession[];
  workspaces: RemoteWorkspace[];
  unreadSessions: Set<string>;
  desktopOnline: boolean;
  hasMoreSessions: boolean;
  remainingSessionRoots: number;
  loadingMoreSessions: boolean;
  loadMoreSessions: jest.Mock;
  capabilities: Set<string>;
  desktops: { desktopId: string; pairId: string; name?: string }[];
  deleteSession: jest.Mock;
  deleteWorkspace: jest.Mock;
  setWorkspacePinned: jest.Mock;
  renameWorkspace: jest.Mock;
  selectSession: jest.Mock;
  switchDesktop: jest.Mock;
  refreshWorkspaces: jest.Mock;
  refreshModels: jest.Mock;
  openSessionOnDesktop: jest.Mock;
  newConversation: jest.Mock;
  newConversationOn: jest.Mock;
} = {
  sessions: defaultSessions(),
  workspaces: [],
  unreadSessions: new Set<string>(),
  desktopOnline: true,
  hasMoreSessions: false,
  remainingSessionRoots: 0,
  loadingMoreSessions: false,
  loadMoreSessions: jest.fn(),
  capabilities: new Set(["workspace_pinning_v1"]),
  desktops: [{ desktopId: "desk-a", pairId: "p1", name: "Studio" }],
  deleteSession: jest.fn(),
  deleteWorkspace: jest.fn(),
  setWorkspacePinned: jest.fn(),
  renameWorkspace: jest.fn(),
  selectSession: jest.fn(),
  switchDesktop: jest.fn(),
  refreshWorkspaces: jest.fn(),
  refreshModels: jest.fn(),
  openSessionOnDesktop: jest.fn(),
  newConversation: jest.fn(),
  newConversationOn: jest.fn(),
};
const mockStorage = new Map<string, string>();
jest.mock("@react-native-async-storage/async-storage", () => ({
  __esModule: true,
  default: {
    getItem: jest.fn(async (key: string) => mockStorage.get(key) ?? null),
    setItem: jest.fn(async (key: string, value: string) => {
      mockStorage.set(key, value);
    }),
    removeItem: jest.fn(async (key: string) => {
      mockStorage.delete(key);
    }),
  },
}));
jest.mock("lucide-react-native", () =>
  Object.fromEntries(
    [
      "Archive",
      "ArchiveRestore",
      "ArrowLeft",
      "Check",
      "CheckCheck",
      "ChevronDown",
      "ChevronRight",
      "CircleAlert",
      "Folder",
      "ListChecks",
      "Minus",
      "MoreHorizontal",
      "Pencil",
      "Pin",
      "Plus",
      "Search",
      "Trash2",
      "X",
    ].map(name => [name, name]),
  ),
);
jest.mock("../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote }));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    // The options a string is given are part of what it says, and the machine a
    // sheet names is one of them: a sheet that names the wrong machine must be
    // a failing expectation, not an invisible one.
    t: (key: string, options?: { title?: string; count?: number; name?: string }) =>
      options?.title
        ? `${key}:${options.title}${options.count !== undefined ? `:${options.count}` : ""}`
        : options?.count !== undefined
          ? `${key}:${options.count}`
          : options?.name
            ? `${key}:${options.name}`
            : key,
    // The recency page prints ages, which are worded per language.
    i18n: { language: "en" },
  }),
}));

let tree: ReactTestRenderer;
const onMenu = jest.fn();
const onTabChange = jest.fn();
/**
 * Leaving the archived shelf, as the header's own way out of it.
 *
 * A prop of its own rather than a tab change: the shelf is not a page of the
 * list, and the shelf's back control is what this stands in for.
 */
const onExitArchived = jest.fn();

/**
 * The list's handle, as the header above it reaches the same two modes.
 *
 * Search and batch selection moved out of the row under the header — a third
 * page there would have shrunk every tab — so what the tests drive is the way
 * in the header uses: the handle, not a button in the list. A test for the
 * button itself lives with the header, in `SessionsScreen.test.ts`.
 */
const listRef: { current: SessionListHandle | null } = { current: null };
const enterSearch = () => act(() => listRef.current!.startSearch());
const enterSelection = () => act(() => listRef.current!.startSelecting());

/**
 * What each machine answers, as the list sees it.
 *
 * Every action a row offers is a command to the machine that owns it, so the
 * list is handed one object per machine rather than reaching into the remote
 * context: the active one (the rows that carry no source, or `desk-a` in the
 * merged tests) and `desk-b`, the machine a merged test's rows come from.
 */
function machineCommands(capabilities: string[] = []) {
  return {
    capabilities: new Set(capabilities),
    renameSession: jest.fn(async (_sessionId: string, _name: string) => {}),
    generateTitle: jest.fn(async (_sessionId: string, _language: string) => "Generated"),
    setSessionPinned: jest.fn(async (_sessionId: string, _threadId: string, _pinned: boolean) => {}),
    deleteSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    archiveSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    restoreSession: jest.fn(async (_sessionId: string, _threadId: string) => {}),
    abortSession: jest.fn(async (_sessionId: string) => {}),
    renameWorkspace: jest.fn(async (_workspaceId: string, _name: string) => {}),
    setWorkspacePinned: jest.fn(async (_workspaceId: string, _pinned: boolean) => {}),
    archiveWorkspace: jest.fn(async (_workspaceId: string) => {}),
    restoreWorkspace: jest.fn(async (_workspaceId: string) => {}),
    deleteWorkspace: jest.fn(async (_workspaceId: string) => {}),
  } satisfies DesktopCommands;
}
let activeCommands: ReturnType<typeof machineCommands>;
let peerCommands: ReturnType<typeof machineCommands>;
/** Machines that answer at all; empty means the phone reached none of them. */
let machinesAnswer = true;
/**
 * Whether the machines in this test answered `archive_v1`.
 *
 * The shelf's restore control and the row menu's shelf item are withheld on a
 * host that predates the commands, so a test that wants them has to say the
 * machine serves them — the same gate the real capability set is read through.
 */
let shelvingMachines = false;
/** Machines specifically withheld — a peer this phone cannot reach. */
const unreachableMachines = new Set<string>();
const testCommandsFor = (desktopId: string | null): DesktopCommands | null => {
  const commands = !machinesAnswer || (desktopId !== null && unreachableMachines.has(desktopId))
    ? null
    : desktopId && desktopId !== "desk-a"
      ? peerCommands
      : activeCommands;
  if (!commands || !shelvingMachines) return commands;
  return { ...commands, capabilities: new Set([...commands.capabilities, "archive_v1"]) };
};
// Slide-out/settle animations resolve immediately here; the tab actually
// changing is what these tests are about.
const finishedAnimation = {
  start: (callback?: (result: { finished: boolean }) => void) => callback?.({ finished: true }),
  stop: () => {},
  reset: () => {},
} as Animated.CompositeAnimation;

/**
 * Render one page of the list and drive its swipe the way its controller
 * receives it. The view's responder props hide the gesture state (PanResponder
 * derives it from touch history), so the pan config is captured from
 * PanResponder.create — exactly how the zoom controller's test drives its pinch.
 */
function swipeHarness(tab: "workspace" | "chat" | "recent") {
  const pan = jest.spyOn(PanResponder, "create");
  jest.spyOn(Animated, "timing").mockImplementation(() => finishedAnimation);
  const tabChange = jest.fn();
  // Its own handle: this harness mounts a second list beside the one the test
  // already drew, and a shared ref would be cleared when this one unmounts.
  const handle: { current: SessionListHandle | null } = { current: null };
  let rendered!: ReactTestRenderer;
  act(() => {
    rendered = create(
      createElement(SessionList, {
        tab,
        empty: null,
        onMenu,
        onTabChange: tabChange,
        onExitArchived,
        commandsFor: testCommandsFor,
        ref: handle,
      }),
    );
  });
  const handlers = pan.mock.calls.at(-1)![0];
  rendered.root
    .findAll(node => node.props.testID === "session-list-page")[0]!
    .props.onLayout({ nativeEvent: { layout: { width: 320, height: 600, x: 0, y: 0 } } });
  const gesture = (dx: number, dy: number) => ({ dx, dy, vx: 0, vy: 0 }) as PanResponderGestureState;
  return {
    rendered,
    tabChange,
    search: () => act(() => handle.current!.startSearch()),
    select: () => act(() => handle.current!.startSelecting()),
    press: (label: string) => {
      act(() =>
        rendered.root
          .findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0]!
          .props.onPress(),
      );
    },
    /** Returns whether the page claimed the drag, as the list would. */
    drag: (dx: number, dy = 0) => {
      const event = {} as GestureResponderEvent;
      const state = gesture(dx, dy);
      let claimed = false;
      act(() => {
        claimed = handlers.onMoveShouldSetPanResponder!(event, state);
        if (!claimed) return;
        handlers.onPanResponderGrant!(event, state);
        handlers.onPanResponderMove!(event, state);
        handlers.onPanResponderRelease!(event, state);
      });
      return claimed;
    },
  };
}
/** The page bar's tabs, which exist exactly when neither batch nor search is up. */
const pageTabs = () => tree.root.findAll(
  node => node.props.accessibilityRole === "tab" && typeof node.props.onPress === "function",
);
const button = (label: string) =>
  tree.root.findAll(
    node => node.props.accessibilityLabel === label && typeof node.props.onPress === "function",
  )[0]!;
const sessionBody = (title: string) => tree.root.findAll(node =>
  node.props.accessibilityRole === "button" && typeof node.props.onLongPress === "function",
).find(node => node.findAllByType(Text).some(text => text.props.children === title))!;

// Mirrors of SessionList's column geometry (see PRODUCT.md §5.2): a row is
// [toggle 16][gap 4][title]; hitSlop pads the toggle back to 44x44 without
// reaching the title column.
const ROW_INSET = 8;
const TOGGLE_WIDTH = 16;
const TOGGLE_GAP = 4;
const TOGGLE_SLOP_LEFT = 44 - TOGGLE_WIDTH - TOGGLE_GAP;
const TOGGLE_SLOP_RIGHT = TOGGLE_GAP;
const rowInset = (title: string) =>
  StyleSheet.flatten(sessionBody(title).parent!.props.style).paddingLeft;
// The setup is a render plus one flushed microtask; it asserts nothing about
// speed. Jest's 5 s default still measured the machine: `jest --runInBand`
// runs 145 suites in one worker, and one CI run (39742523871) spent more than
// 5 s inside this hook and reported `Exceeded timeout of 5000 ms for a hook`
// for a test that never ran. The budget below only keeps a real hang from
// wedging the suite.
const FIXTURE_TIMEOUT_MS = 30_000;
beforeEach(async () => {
  jest.clearAllMocks();
  // The catalogue is a mutable fixture, and most tests repoint or re-pin it:
  // put the starting rows back so each test reads the list it declares.
  mockRemote.sessions = defaultSessions();
  mockRemote.workspaces = [];
  mockRemote.unreadSessions = new Set<string>();
  mockRemote.desktopOnline = true;
  mockRemote.hasMoreSessions = false;
  mockRemote.remainingSessionRoots = 0;
  mockRemote.loadingMoreSessions = false;
  mockRemote.capabilities = new Set(["workspace_pinning_v1"]);
  mockRemote.desktops = [{ desktopId: "desk-a", pairId: "p1", name: "Studio" }];
  machinesAnswer = true;
  shelvingMachines = false;
  unreachableMachines.clear();
  // Clearing call history leaves a previous machine's refusals in place.
  activeCommands = machineCommands(["workspace_pinning_v1"]);
  peerCommands = machineCommands(["workspace_pinning_v1"]);
  mockRemote.newConversation.mockResolvedValue(undefined);
  mockRemote.newConversationOn.mockResolvedValue(undefined);
  mockRemote.switchDesktop.mockResolvedValue(undefined);
  mockRemote.refreshWorkspaces.mockResolvedValue(undefined);
  mockRemote.refreshModels.mockResolvedValue(undefined);
  mockRemote.openSessionOnDesktop.mockResolvedValue(undefined);
  await act(async () => {
    tree = create(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    }));
    // Let the persisted-folds read land inside act() so it cannot update the
    // tree after the test body has finished.
    await Promise.resolve();
  });
}, FIXTURE_TIMEOUT_MS);
afterEach(() => {
  act(() => tree.unmount());
  jest.restoreAllMocks();
});

test("session titles use a compact single line without reducing touch targets", () => {
  const title = tree.root.findAllByType(Text).find(node => node.props.children === "First")!;
  expect(title.props.numberOfLines).toBe(1);
  expect(title.props.ellipsizeMode).toBe("tail");
  const body = sessionBody("First");
  expect(StyleSheet.flatten(body.props.style)).toMatchObject({ minHeight: 44, paddingVertical: 8 });
});

test("the list holds the reader's row in place when the rows above it change", () => {
  // The page re-ranks itself while the reader is on it and while a conversation
  // covers it: a message appended anywhere moves that row to the top, a run
  // that ends leaves "Active", a peer machine's list is re-read after an action
  // on it. Keeping the pixel offset over changed rows is what the reader
  // reports as "it was not where I left it", and the native anchor is the
  // remedy — a FlatList rendered without it silently loses their place.
  expect(tree.root.findByType(FlatList).props.maintainVisibleContentPosition).toEqual({
    minIndexForVisible: 0,
    autoscrollToTopThreshold: 0,
  });
});

/**
 * How many rows a page mounts before its first frame, and where it is placed.
 *
 * The screen keys the list by tab, so switching pages is a fresh mount, and the
 * saved offset has to be reachable from that mount's first layout — otherwise
 * the page can only be scrolled to the reader's place, one measured batch at a
 * time, which is the reported "it scrolls itself back to the end".
 */
test("a page the reader comes back to is placed in their spot, not scrolled there", async () => {
  // Deep enough that the offset below is past a single batch of rows, and that
  // the page holds more rows than the batch needs, so the count is the batch's
  // own answer rather than the page's length.
  mockRemote.sessions = Array.from({ length: 80 }, (_, index) => ({
    sessionId: `s${index}`,
    threadId: `t${index}`,
    title: `Chat ${index}`,
    streaming: false,
  }));
  const mountPage = async () => {
    await act(async () => {
      tree = create(createElement(SessionList, {
        tab: "chat",
        empty: null,
        onMenu,
        onTabChange,
        onExitArchived: onExitArchived,
        commandsFor: testCommandsFor,
        ref: listRef,
      }));
      // The persisted-folds read lands inside act(), as in the setup above.
      await Promise.resolve();
    });
  };
  const scrollPageTo = (y: number) => act(() => {
    const list = tree.root.findByType(FlatList);
    list.props.onScrollBeginDrag();
    list.props.onScroll({ nativeEvent: { contentOffset: { y } } });
  });
  await mountPage();
  scrollPageTo(900);
  // Leaving the page unmounts the list; coming back has to put the place back.
  await act(async () => { tree.unmount(); });
  await mountPage();
  const page = tree.root.findByType(FlatList).props;
  expect(page.contentOffset).toEqual({ x: 0, y: 900 });
  // Rows are at least a touch target tall, so a batch that reaches the offset
  // plus a screen holds the reader's place on the list's very first layout —
  // the difference between being placed and being scrolled there.
  expect(page.initialNumToRender * layout.touchTarget)
    .toBeGreaterThanOrEqual(900 + Dimensions.get("window").height);
  // Leave the page where the rest of this file expects a fresh list to start.
  scrollPageTo(0);
});

test("explicit row action opens rename/pin/delete menu; offline management is disabled", () => {
  act(() => button("sessions.actions:First").props.onPress());
  expect(onMenu).toHaveBeenCalledWith(mockRemote.sessions[0], null);
  machinesAnswer = false;
  act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  expect(button("sessions.actions:First").props.disabled).toBe(true);
  // The batch entry is the header's now, and its availability is the header's
  // question too — it reads the same catalogue helpers this list selects by.
  // `SessionsScreen.test.ts` covers the item being unavailable.
});

/**
 * Entering a batch answers for the list, not for the page.
 *
 * A folded group's conversations leave the page and stay in the list. Read off
 * the drawn rows, a page holding nothing but a folded group switched the control
 * off — drawn at 40% opacity, which reads as gone, not as unavailable — on a
 * list whose conversations were all still there, one fold away. The desktop
 * rail's own "select conversations" is offered throughout; this is the same
 * answer, and the one the list gave before the control learned to disable itself.
 * The header asks `selectableTargets` the same question of the same catalogue.
 */
test("a batch opens while a folded group holds the only conversations", () => {
  mockRemote.workspaces = [
    { id: "w-select-fold", name: "Folded project", path: "/tmp/folded" },
    { id: "w-select-pinned", name: "Pinned project", path: "/tmp/pinned" },
  ];
  mockRemote.sessions = [
    {
      sessionId: "f1",
      threadId: "tf1",
      title: "Folded plan",
      mode: "workspace",
      workspaceId: "w-select-fold",
      streaming: false,
    },
    {
      sessionId: "p1",
      threadId: "tp1",
      title: "Pinned plan",
      mode: "workspace",
      workspaceId: "w-select-pinned",
      pinned: true,
      streaming: false,
    },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "workspace",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));

  // Fold the only group that holds an ordinary conversation: what is left on the
  // page is the pinned shortcut drawn above the groups.
  act(() => button("Folded project").props.onPress());
  expect(mergedTitles()).toEqual(["Pinned plan"]);

  // Entering a batch reads the catalogue, not the page: the folded conversation
  // is still one fold away, so the entry opens even though the drawn rows hold
  // exactly one conversation — and that one is a pinned shortcut, which a batch
  // holds like any other row.
  enterSelection();
  expect(button("sessions.selectVisible")).toBeDefined();
  act(() => button("sessions.selectVisible").props.onPress());
  expect(
    tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length,
  ).toBeGreaterThan(0);
  // And the folded conversation is still reachable: unfolding puts its
  // checkbox, and "select visible", back.
  act(() => button("Folded project").props.onPress());
  act(() => button("sessions.selectVisible").props.onPress());
  expect(
    tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length,
  ).toBeGreaterThan(0);

  // This test replaced the catalogue every other test in this file starts from,
  // so put it back rather than leave the next one to inherit this fixture.
  renderChatTab();
});

test("a batch cannot be entered when no machine can take the command", () => {
  // Every row belongs to a machine that cannot answer a delete, so no row could
  // carry a checkbox: a batch would promise a removal that machine would
  // refuse. The header's item is disabled in this state, and the handle refuses
  // the same way — one judgement, made where the rows are.
  machinesAnswer = false;
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  enterSelection();
  expect(button("sessions.selectVisible")).toBeUndefined();
  expect(pageTabs()).toHaveLength(3);

  // This test replaced the catalogue every other test in this file starts from.
  renderChatTab();
});

/**
 * The recency page: one list of every conversation, split by whether its run is
 * still in flight.
 *
 * Read off the drawn rows rather than off the screen text, so the assertions say
 * where a row is *in the page*, not merely that it is somewhere on it.
 */
const recentPage = () => {
  const data = tree.root.findByType(FlatList).props.data as {
    kind: "section" | "workspace" | "session";
    key: string;
    titleKey?: string;
    count?: number;
  }[];
  return data.map(item => (item.kind === "section" ? `#${item.titleKey}` : item.key));
};
test("the recency page puts a run in flight above the rest, newest first", () => {
  const now = Date.now();
  const minute = 60_000;
  // Ages sit half a minute off the whole minute they read as: the list stamps
  // its clock when it mounts, a moment before this test does, and a boundary
  // value would make the expectation depend on that gap.
  const aged = (minutes: number) => now - minutes * minute - 30_000;
  mockRemote.sessions = [
    { sessionId: "idle-new", threadId: "t1", title: "Idle new", streaming: false, lastMessageAt: aged(5) },
    // Waiting on the reader: not streaming, and still the first thing they
    // should see — this is why "active" is not just `streaming`.
    {
      sessionId: "waiting",
      threadId: "t2",
      title: "Waiting",
      streaming: false,
      status: "waiting_approval",
      lastMessageAt: aged(12),
    },
    { sessionId: "busy", threadId: "t3", title: "Busy", streaming: true, lastMessageAt: aged(2) },
    { sessionId: "idle-old", threadId: "t4", title: "Idle old", streaming: false, lastMessageAt: aged(90) },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "recent",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  expect(recentPage()).toEqual([
    "#sessions.activeSection",
    "busy",
    "waiting",
    "#sessions.earlierSection",
    "idle-new",
    "idle-old",
  ]);
  // Each caption counts what is under it, and the ages are the rows' own.
  // Host nodes only: a composite and the view it draws both carry the role.
  const sections = tree.root.findAll(
    node => node.props.accessibilityRole === "header" && typeof node.type === "string",
  );
  expect(sections.map(node => node.findAllByType(Text).map(text => text.props.children)))
    .toEqual([
      ["sessions.activeSection", 2],
      ["sessions.earlierSection", 2],
    ]);
  /** Every string the row drew, so a test can say what its second line carries. */
  const textsOf = (title: string) => sessionBody(title)
    .findAllByType(Text)
    .map(node => node.props.children);
  // The ages are the rows' own stamps, worded by `relativeTime` (whose wording
  // is tested on its own): two and a half minutes old reads as "2 min ago".
  expect(textsOf("Busy")).toContain("sessions.relativeMinutes:2");
  // An older row carries an age from the same vocabulary — which one depends on
  // the hour this test happens to run at, and that is `relativeTime`'s business.
  expect(textsOf("Idle old").some(
    value => typeof value === "string" && value.startsWith("sessions.relative"),
  )).toBe(true);
  // The recency row also says where the conversation lives.
  expect(textsOf("Busy")).toContain("sessions.chatLabel");

  // Back to the fixture every other test starts from.
  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
    { sessionId: "child", threadId: "tc", title: "Child", parentSessionId: "s1", streaming: false },
  ];
  renderChatTab();
});

test("the recency page windows the finished rows and opens the window on request", () => {
  const now = Date.now();
  const minute = 60_000;
  // Forty finished conversations, plus one in flight.
  mockRemote.sessions = [
    { sessionId: "busy", threadId: "tb", title: "Busy", streaming: true, lastMessageAt: now - 20_000 },
    ...Array.from({ length: 40 }, (_, index) => ({
      sessionId: `idle-${index}`,
      threadId: `t${index}`,
      title: `Idle ${index}`,
      streaming: false,
      lastMessageAt: now - (index + 1) * minute - 30_000,
    })),
  ];
  const mount = () => act(() => tree.update(createElement(SessionList, {
    tab: "recent",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  mount();
  const drawn = () => recentPage().filter(key => !key.startsWith("#"));
  // One window of finished rows, and a footer that says how many are held back.
  expect(drawn()).toHaveLength(RECENT_PAGE_SIZE + 1);
  expect(drawn()[0]).toBe("busy");
  expect(button("sessions.showMore")).toBeDefined();
  expect(tree.root.findAll(node => node.props.children === "sessions.showMoreCount:20").length)
    .toBeGreaterThan(0);

  act(() => button("sessions.showMore").props.onPress());
  expect(drawn()).toHaveLength(40 + 1);
  // Nothing left to offer, so the footer goes with it.
  expect(button("sessions.showMore")).toBeUndefined();

  // Back to the fixture every other test starts from.
  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
    { sessionId: "child", threadId: "tc", title: "Child", parentSessionId: "s1", streaming: false },
  ];
  renderChatTab();
});

test("an empty list draws the empty state without a paging footer", () => {
  // The phone shows another machine that is still connecting: no rows belong
  // to the scope, while the active machine's catalogue still has older pages.
  // The footer used to stand under the empty state's reconnect button as
  // "show 1 more".
  mockRemote.sessions = [];
  mockRemote.hasMoreSessions = true;
  mockRemote.remainingSessionRoots = 3;
  act(() => tree.update(createElement(SessionList, {
    tab: "recent",
    empty: createElement(Text, { testID: "connecting-empty" }, "Connecting"),
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  expect(tree.root.findAll(node => node.props.testID === "connecting-empty").length).toBeGreaterThan(0);
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "sessions.showMore")).toHaveLength(0);
});

test("a pinned conversation carries a checkbox on every page", () => {
  // Pinning ranks a row above the groups and out of its workspace's contents;
  // it does not take the row out of the list the batch is ticking through, so
  // the tree pages put a checkbox on it exactly as the recency page does
  // (reported 2026-12-09: “置顶对话在多选时无法选中”).
  mockRemote.sessions = [
    { sessionId: "pinned", threadId: "tp", title: "Pinned plan", pinned: true, streaming: false },
    { sessionId: "plain", threadId: "tq", title: "Plain plan", streaming: false },
  ];
  const mount = (tab: "chat" | "recent") => act(() => tree.update(createElement(SessionList, {
    tab,
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  mount("chat");
  enterSelection();
  // On the chat page the pin is a shortcut drawn first — and still a row that
  // answers the batch's one question.
  expect(button("Pinned plan")).toBeDefined();
  expect(button("Plain plan")).toBeDefined();
  act(() => button("Pinned plan").props.onPress());
  expect(button("Pinned plan").props.accessibilityState.checked).toBe(true);
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length)
    .toBeGreaterThan(0);

  // The recency page draws one flat list with no shortcut section, and the same
  // pin is the same member of the batch.
  mount("recent");
  expect(button("Pinned plan").props.accessibilityState.checked).toBe(true);
  act(() => button("sessions.selectVisible").props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length)
    .toBeGreaterThan(0);

  // Back to the fixture every other test starts from.
  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
    { sessionId: "child", threadId: "tc", title: "Child", parentSessionId: "s1", streaming: false },
  ];
  renderChatTab();
});

test("search finds a collapsed child without changing folds", () => {
  expect(button("sessions.actions:Child")).toBeUndefined();
  enterSearch();
  act(() => tree.root.findByType(TextInput).props.onChangeText("Child"));
  expect(button("sessions.actions:Child")).toBeDefined();
  act(() => button("sessions.clearSearch").props.onPress());
  expect(button("sessions.actions:Child")).toBeUndefined();
});

test("the tab row is the list's whole width, with the page tools in the header", () => {
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  const toolbar = tree.root.findByProps({ testID: "session-toolbar" });
  const tabs = toolbar.findAll(node => node.props.accessibilityRole === "tab" && node.props.onPress);
  expect(tabs).toHaveLength(3);
  for (const tab of tabs) {
    expect(StyleSheet.flatten(tab.props.style)).toMatchObject({ flex: 1, minHeight: 44, minWidth: 0 });
    const label = tab.findByType(Text);
    expect(label.props.numberOfLines).toBe(1);
    expect(label.props.adjustsFontSizeToFit).toBe(true);
  }
  // Recency leads the row: it is the page the app opens on, and a list that
  // opened in the middle of its own row read as if the row started there.
  expect(tabs.map(tab => tab.props.accessibilityLabel)).toEqual([
    "sessions.recent",
    "sessions.workspace",
    "sessions.conversations",
  ]);
  // The page bar takes every point the row has: a third page has to fit beside
  // the other two without the labels shrinking, so nothing else shares the row.
  const tabBar = tabs[0]!.parent!;
  expect(StyleSheet.flatten(tabBar.props.style)).toMatchObject({ flex: 1, minWidth: 0 });
  // And the two page tools are not here at all — they moved to the header, which
  // is what freed the width (`SessionListActions`).
  expect(toolbar.findAll(node => node.props.accessibilityLabel === "sessions.search")).toHaveLength(0);
  expect(toolbar.findAll(node => node.props.accessibilityLabel === "sessions.select")).toHaveLength(0);
  act(() => tabs[0]!.props.onPress());
  expect(onTabChange).toHaveBeenCalledWith("recent");
});

test("a horizontal swipe pages the list, and the row closes into a loop", () => {
  const fromRecent = swipeHarness("recent");
  // Recency is the leftmost page: dragging left opens the workspaces page ...
  expect(fromRecent.drag(-120, 4)).toBe(true);
  expect(fromRecent.tabChange).toHaveBeenCalledWith("workspace");
  fromRecent.tabChange.mockClear();
  // ... and dragging right off the end of the row lands on the conversations
  // page: the row closes into a loop, and the drag had nothing behind it before.
  expect(fromRecent.drag(120, 4)).toBe(true);
  expect(fromRecent.tabChange).toHaveBeenCalledWith("chat");
  act(() => fromRecent.rendered.unmount());

  const fromWorkspaces = swipeHarness("workspace");
  // The middle page: one drag left reaches conversations ...
  expect(fromWorkspaces.drag(-120, 4)).toBe(true);
  expect(fromWorkspaces.tabChange).toHaveBeenCalledWith("chat");
  fromWorkspaces.tabChange.mockClear();
  // ... and one drag right reaches the recency page.
  expect(fromWorkspaces.drag(120, 4)).toBe(true);
  expect(fromWorkspaces.tabChange).toHaveBeenCalledWith("recent");
  act(() => fromWorkspaces.rendered.unmount());

  const fromConversations = swipeHarness("chat");
  // The rightmost page: dragging right leaves it for the workspaces page ...
  expect(fromConversations.drag(120, 4)).toBe(true);
  expect(fromConversations.tabChange).toHaveBeenCalledWith("workspace");
  fromConversations.tabChange.mockClear();
  // ... and dragging left wraps to the recency page at the other end.
  expect(fromConversations.drag(-120, 4)).toBe(true);
  expect(fromConversations.tabChange).toHaveBeenCalledWith("recent");
  act(() => fromConversations.rendered.unmount());
});

test("a vertical drag stays with the list, and search/selection keep the tabs put", () => {
  const harness = swipeHarness("workspace");
  expect(harness.drag(-120, 60)).toBe(false);
  // The tab bar is hidden while searching or selecting, so a swipe there would
  // change mode unseen rather than move between two visible pages.
  harness.search();
  expect(harness.drag(-120, 4)).toBe(false);
  harness.press("chat.cancel");
  harness.select();
  expect(harness.drag(-120, 4)).toBe(false);
  expect(harness.tabChange).not.toHaveBeenCalled();
  act(() => harness.rendered.unmount());
});

test("search replaces tabs in place and cancel clears the filter", () => {
  enterSearch();
  expect(tree.root.findAll(node => node.props.accessibilityRole === "tab")).toHaveLength(0);
  expect(button("sessions.select")).toBeUndefined();
  expect(tree.root.findByType(TextInput).props.autoFocus).toBe(true);
  act(() => tree.root.findByType(TextInput).props.onChangeText("absent"));
  expect(tree.root.findByType(FlatList).props.data).toHaveLength(0);
  act(() => button("chat.cancel").props.onPress());
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  expect(button("sessions.conversations").props.accessibilityState.selected).toBe(true);
  expect(tree.root.findByType(FlatList).props.data).not.toHaveLength(0);
  enterSearch();
  expect(tree.root.findByType(TextInput).props.value).toBe("");
});

test("selection replaces the toolbar and can be cancelled even after going offline", () => {
  enterSelection();
  expect(button("sessions.search")).toBeUndefined();
  expect(button("sessions.conversations")).toBeUndefined();
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  act(() => button("First").props.onPress());
  machinesAnswer = false;
  act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  expect(button("chat.cancel").props.disabled).toBe(false);
  expect(button("sessions.deleteSelected").props.disabled).toBe(true);
  act(() => button("chat.cancel").props.onPress());
  expect(button("sessions.conversations")).toBeDefined();
});

test("Android back closes search without leaving a hidden filter", () => {
  const subscribe = jest.spyOn(BackHandler, "addEventListener");
  enterSearch();
  act(() => tree.root.findByType(TextInput).props.onChangeText("absent"));
  const back = subscribe.mock.calls.at(-1)![1];
  act(() => { expect(back({} as never)).toBe(true); });
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  expect(tree.root.findByType(FlatList).props.data).not.toHaveLength(0);
});

test("cancelling deletion does not send any requests", () => {
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  act(() => button("sessions.deleteSelected").props.onPress());
  const modal = activeDialog();
  act(() => modal.findAllByType(Button).find(node => node.props.variant === "secondary")!.props.onPress());
  act(() => modal.props.onDismiss());
  expect(activeCommands.deleteSession).not.toHaveBeenCalled();
});

test("a successful batch exits selection and duplicate confirmation cannot delete twice", async () => {
  enterSelection();
  act(() => button("First").props.onPress());
  act(() => button("sessions.deleteSelected").props.onPress());
  const modal = activeDialog();
  const confirm = modal.findAllByType(Button).find(node => node.props.variant === "danger")!;
  act(() => { confirm.props.onPress(); confirm.props.onPress(); });
  expect(activeCommands.deleteSession).not.toHaveBeenCalled();
  await act(async () => { modal.props.onDismiss(); modal.props.onDismiss(); });
  expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
  expect(pageTabs()).toHaveLength(3);
});

test("batch deletion confirms exact visible selection, preserves hidden children, and retains failures for retry", async () => {
  activeCommands.deleteSession.mockImplementation(async (id: string, _threadId: string) => {
    if (id === "s2") throw new Error("offline");
  });
  enterSelection();
  // A collapsed child must never be implicitly selected by Select visible.
  act(() => button("sessions.selectVisible").props.onPress());
  act(() => button("sessions.deleteSelected").props.onPress());
  expect(activeCommands.deleteSession).not.toHaveBeenCalled();
  expect(dialogText()).toEqual(expect.arrayContaining(["sessions.deleteSelected", "sessions.deleteSelectedConfirm:2"]));
  await act(async () => { confirmAlert(); });
  expect(activeCommands.deleteSession.mock.calls).toEqual([
    ["s1", "t1"],
    ["s2", "t2"],
  ]);
  expect(button("First").props.accessibilityState.checked).toBe(false);
  expect(button("Second").props.accessibilityState.checked).toBe(true);
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.deletePartialFailure:1"]));
});

test("select visible includes a pinned chat, which carries a checkbox like any row", () => {
  mockRemote.sessions = mockRemote.sessions.map(session => ({ ...session, pinned: session.sessionId === "s2" }));
  act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  // Both visible chats joined the batch — the pinned shortcut drawn above the
  // other one included.
  expect(button("First").props.accessibilityState.checked).toBe(true);
  expect(button("Second").props.accessibilityState.checked).toBe(true);
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length).toBeGreaterThan(0);
  // And its row answers the batch's one question: a tap takes it back out.
  act(() => sessionBody("Second").props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
  expect(button("Second").props.accessibilityState.checked).toBe(false);
});

// ── workspace rows ──────────────────────────────────────────────────────────

/** Re-render the list on the workspace tab with two workspace sessions and one
 * plain chat, one of the workspace sessions nested under the other. */
function renderWorkspaceTab(): void {
  mockRemote.workspaces = [{ id: "w1", name: "Project", path: "/tmp/project" }];
  mockRemote.sessions = [
    { sessionId: "w1a", threadId: "tw1", title: "Plan", mode: "workspace", workspaceId: "w1", streaming: false },
    {
      sessionId: "w1b",
      threadId: "tw2",
      title: "Follow-up",
      mode: "workspace",
      workspaceId: "w1",
      parentSessionId: "w1a",
      streaming: false,
    },
    { sessionId: "c1", threadId: "tc1", title: "Chat", streaming: false },
  ];
  act(() => {
    tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    }));
  });
}

/** Re-render the list on the chat tab with the original three sessions.
 * `renderWorkspaceTab` replaces `mockRemote.sessions`, and the workspace section
 * does not restore it, so a test appended after it must reset the catalogue it
 * expects rather than inherit one. */
function renderChatTab(): void {
  mockRemote.sessions = [
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
    { sessionId: "child", threadId: "tc", title: "Child", parentSessionId: "s1", streaming: false },
  ];
  mockRemote.workspaces = [];
  act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
}

/** Open a workspace heading's sheet and take one of its actions. */
function pressWorkspaceAction(heading: string, action: string): void {
  act(() => button(`sessions.workspaceActions:${heading}`).props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  expect(menu.props.actions.map((item: { label: string }) => item.label)).toContain(action);
  act(() => button(action).props.onPress());
  act(() => menu.findByType(Modal).props.onDismiss());
}

/** Select a real app sheet row and finish its iOS dismissal before navigation. */
function pressWorkspaceMenu(action: string): void {
  pressWorkspaceAction("Project", action);
}

function activeDialog() {
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  expect(modal.findAllByType(DialogSurface)).toHaveLength(1);
  return modal;
}
function dialogText() {
  return activeDialog().findAllByType(Text).map(node => node.props.children);
}
/** How many *app dialogs* are on screen right now. Unlike `activeDialog` this
 * tolerates zero, which is what a guard that must not re-open a confirmation has
 * to be asserted against; the workspace sheet's own Modal carries no
 * `DialogSurface`, so it can never be counted here. */
function visibleDialogs(): number {
  return tree.root
    .findAllByType(Modal)
    .filter(node => node.props.visible && node.findAllByType(DialogSurface).length > 0).length;
}
function confirmAlert(): void {
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible);
  if (!modal) return;
  act(() => modal.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress());
  act(() => modal.props.onDismiss());
}

test("the recency page keeps a child session inside its conversation", () => {
  // The page's own reason for existing is "what did I last touch", and a
  // `/future-goal` worker is not one of those: it is the work of a conversation
  // that is. So it is not a row of either stretch — it is inside its parent's
  // fold, which is the same `+`/`−` the other two pages draw.
  const render = () => act(() => tree.update(createElement(SessionList, {
    tab: "recent",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
  expect(mockRemote.sessions.map(session => session.sessionId)).toEqual(expect.arrayContaining(["s1", "child"]));
  render();
  // `s1` has a child in the fixture. The child is a session like any other to a
  // page that ranks every one of them; here it is inside its conversation, which
  // is why it is drawn only once that row is opened.
  expect(recentPage()).toEqual(["#sessions.earlierSection", "s1", "s2"]);
  expect(sessionBody("Child")).toBeUndefined();

  act(() => button("sessions.expandChildren").props.onPress());
  // Under its conversation, one level in, still inside the same stretch.
  expect(recentPage()).toEqual(["#sessions.earlierSection", "s1", "child", "s2"]);
  expect(rowInset("Child")).toBeGreaterThan(rowInset("First"));
  // The caption counts conversations, not the session it just revealed.
  const caption = tree.root.findAll(
    node => node.props.accessibilityRole === "header" && typeof node.type === "string",
  ).map(node => node.findAllByType(Text).map(text => text.props.children));
  expect(caption).toEqual([["sessions.earlierSection", 2]]);

  act(() => button("sessions.collapseChildren").props.onPress());
  expect(sessionBody("Child")).toBeUndefined();
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
});

test.each(["workspace", "chat"] as const)("%s parents fold with +/−, not the workspace header chevron", (tab) => {
  // A 44px touch target keeps the row toggle and the workspace header's fold
  // control in the same column, so the glyph is the only thing separating them.
  const originalSessions = mockRemote.sessions;
  const originalWorkspaces = mockRemote.workspaces;
  const iconsIn = (node: ReactTestRenderer["root"], name: string) =>
    node.findAll(candidate => candidate.type === name);
  try {
    mockRemote.workspaces = [{ id: "glyph-workspace", name: "Glyph project", path: "/tmp/glyph" }];
    const common = { mode: tab, workspaceId: "glyph-workspace", streaming: false };
    mockRemote.sessions = [
      { ...common, sessionId: "glyph-parent", threadId: "glyph-thread", title: "Glyph parent" },
      { ...common, sessionId: "glyph-child", threadId: "glyph-thread-child", title: "Glyph child", parentSessionId: "glyph-parent" },
    ];
    act(() => tree.update(createElement(SessionList, {
      tab,
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));

    const parentRow = sessionBody("Glyph parent").parent!;
    expect(iconsIn(parentRow, "Plus")).toHaveLength(1);
    expect(iconsIn(parentRow, "ChevronRight")).toHaveLength(0);
    // The workspace header keeps its chevron; only rows fold with +/−.
    const headerChevrons = iconsIn(tree.root, "ChevronDown")
      .filter(node => !iconsIn(parentRow, "ChevronDown").includes(node));
    if (tab === "workspace") expect(headerChevrons).toHaveLength(1);

    act(() => button("sessions.expandChildren").props.onPress());
    expect(iconsIn(parentRow, "Minus")).toHaveLength(1);
    expect(iconsIn(parentRow, "ChevronDown")).toHaveLength(0);
    act(() => button("sessions.collapseChildren").props.onPress());
  }
  finally {
    mockRemote.sessions = originalSessions;
    mockRemote.workspaces = originalWorkspaces;
    act(() => tree.update(createElement(SessionList, {
      tab,
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  }
});

test("a child in one workspace does not enlarge other workspace session gutters", () => {
  renderWorkspaceTab();
  mockRemote.workspaces = [...mockRemote.workspaces, { id: "w2", name: "Other", path: "/tmp/other" }];
  mockRemote.sessions = [...mockRemote.sessions, { sessionId: "w2a", threadId: "t2a", title: "Independent", mode: "workspace", workspaceId: "w2", streaming: false }];
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  expect(rowInset("Independent")).toBe(ROW_INSET);
  act(() => button("sessions.expandChildren").props.onPress());
  expect(rowInset("Independent")).toBe(ROW_INSET);
  act(() => button("sessions.collapseChildren").props.onPress());
});

test.each(["workspace", "chat"] as const)("a parent's title column is its rows' start for children (%s tab)", tab => {
  // The desktop rule, mirrored: a row is [toggle 16][gap 4][title], so a child
  // row starts exactly on its parent's title column and the two titles line up.
  const originalSessions = mockRemote.sessions;
  const originalWorkspaces = mockRemote.workspaces;
  try {
    mockRemote.workspaces = [{ id: "align-workspace", name: "Align project", path: "/tmp/align" }];
    const common = { mode: tab, workspaceId: "align-workspace", streaming: false };
    mockRemote.sessions = [
      { ...common, sessionId: "align-parent", threadId: "align-thread", title: "Align parent" },
      { ...common, sessionId: "align-child", threadId: "align-thread-child", title: "Align child", parentSessionId: "align-parent" },
    ];
    act(() => tree.update(createElement(SessionList, {
      tab,
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
    act(() => button("sessions.expandChildren").props.onPress());

    const parentInset = rowInset("Align parent");
    const childInset = rowInset("Align child");
    expect(parentInset).toBe(ROW_INSET);
    expect(childInset - parentInset).toBe(TOGGLE_WIDTH + TOGGLE_GAP);
    // Leaf rows carry no toggle column of their own.
    expect(StyleSheet.flatten(sessionBody("Align parent").parent!.props.style).paddingLeft).toBe(parentInset);

    // The toggle stays 16px wide for layout, and hitSlop restores 44x44 without
    // reaching into the title column.
    const toggle = button("sessions.collapseChildren");
    expect(StyleSheet.flatten(toggle.props.style)).toMatchObject({ width: TOGGLE_WIDTH, marginRight: TOGGLE_GAP });
    expect(toggle.props.hitSlop).toEqual({ left: TOGGLE_SLOP_LEFT, right: TOGGLE_SLOP_RIGHT });
    expect(TOGGLE_WIDTH + TOGGLE_SLOP_LEFT + TOGGLE_SLOP_RIGHT).toBe(44);
    expect(TOGGLE_WIDTH + TOGGLE_GAP + TOGGLE_SLOP_RIGHT).toBe(TOGGLE_WIDTH + TOGGLE_GAP + 4);
    act(() => button("sessions.collapseChildren").props.onPress());
  }
  finally {
    mockRemote.sessions = originalSessions;
    mockRemote.workspaces = originalWorkspaces;
    act(() => tree.update(createElement(SessionList, {
      tab,
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  }
});

test("the workspace header's name sits on its rows' title column", () => {
  renderWorkspaceTab();
  const headerBody = tree.root.findAllByType(Text)
    .find(node => node.props.children === "Project")!
    .parent!;
  // 16px folder icon + 4px gap, matching the row toggle column.
  expect(StyleSheet.flatten(headerBody.props.style)).toMatchObject({ gap: TOGGLE_GAP });
});

test.each(["workspace", "chat"] as const)("independent %s sessions keep their gutter when a neighboring tree changes", tab => {
  const originalSessions = mockRemote.sessions;
  const originalWorkspaces = mockRemote.workspaces;
  const update = () => act(() => tree.update(createElement(SessionList, {
      tab,
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  try {
    mockRemote.workspaces = [{ id: "gutter-workspace", name: "Gutter project", path: "/tmp/gutter" }];
    const common = { mode: tab, workspaceId: "gutter-workspace", streaming: false };
    const roots = [
      { ...common, sessionId: "gutter-independent", threadId: "gutter-thread-independent", title: "Independent root" },
      { ...common, sessionId: "gutter-parent", threadId: "gutter-thread-parent", title: "Neighboring parent" },
    ];
    mockRemote.sessions = roots;
    update();
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    expect(rowInset("Neighboring parent")).toBe(ROW_INSET);

    mockRemote.sessions = [...roots, {
      ...common, sessionId: "gutter-child", threadId: "gutter-thread-child", title: "Nested child", parentSessionId: "gutter-parent",
    }];
    update();
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    expect(StyleSheet.flatten(button("sessions.expandChildren").props.style)).toMatchObject({ width: TOGGLE_WIDTH, marginRight: TOGGLE_GAP });

    act(() => button("sessions.expandChildren").props.onPress());
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    expect(rowInset("Nested child")).toBe(ROW_INSET + TOGGLE_WIDTH + TOGGLE_GAP);
    act(() => button("sessions.collapseChildren").props.onPress());
    expect(rowInset("Independent root")).toBe(ROW_INSET);

    enterSearch();
    act(() => tree.root.findByType(TextInput).props.onChangeText("Independent"));
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    act(() => button("chat.cancel").props.onPress());
    expect(rowInset("Independent root")).toBe(ROW_INSET);

    // Selection mode prepends the 44px checkbox and shifts every row by it —
    // the toggle keeps its own width, so parent/child stay in step.
    enterSelection();
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    act(() => button("sessions.expandChildren").props.onPress());
    expect(rowInset("Independent root")).toBe(ROW_INSET);
    expect(rowInset("Nested child")).toBe(ROW_INSET + TOGGLE_WIDTH + TOGGLE_GAP);
    act(() => button("sessions.collapseChildren").props.onPress());
    act(() => button("chat.cancel").props.onPress());
    expect(rowInset("Independent root")).toBe(ROW_INSET);
  } finally {
    mockRemote.sessions = originalSessions;
    mockRemote.workspaces = originalWorkspaces;
  }
});

test("workspace menu offers the workspace actions and disables them offline", () => {
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  expect(tree.root.findByType(ActionMenu).props.actions.map((action: { label: string }) => action.label)).toEqual([
    "sessions.new",
    "sessions.pin",
    "sessions.renameWorkspace",
    "sessions.selectWorkspaceSessions",
    "sessions.deleteWorkspace",
  ]);
  act(() => button("chat.cancel").props.onPress());
  machinesAnswer = false;
  renderWorkspaceTab();
  expect(button("sessions.workspaceActions:Project").props.disabled).toBe(true);
});

test("the workspace menu renames the group through a filled dialog and reports a refusal", async () => {
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const sheet = tree.root.findByType(ActionMenu).findByType(Modal);
  act(() => button("sessions.renameWorkspace").props.onPress());
  act(() => sheet.props.onDismiss());
  const dialog = tree.root.findByType(RenameModal);
  // Named after what it renames, and prefilled with the name in force.
  expect(dialog.props.titleKey).toBe("sessions.renameWorkspace");
  expect(dialog.props.renameOpen).toBe(true);
  expect(dialog.props.renameValue).toBe("Project");

  act(() => dialog.props.setRenameValue("Renamed"));
  // The box closes, then submits on dismissal — the same hedge the session
  // rename uses, so UIKit is never presenting two surfaces at once.
  act(() => button("chat.save").props.onPress());
  expect(activeCommands.renameWorkspace).not.toHaveBeenCalled();
  await act(async () => {
    tree.root.findByType(RenameModal).findByType(Modal).props.onDismiss();
    await Promise.resolve();
  });
  expect(activeCommands.renameWorkspace).toHaveBeenCalledWith("w1", "Renamed");
  expect(tree.root.findByType(RenameModal).props.renameOpen).toBe(false);

  // A refused rename says so, instead of leaving the draft looking saved.
  activeCommands.renameWorkspace.mockRejectedValueOnce(new Error("offline"));
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const reopened = tree.root.findByType(ActionMenu).findByType(Modal);
  act(() => button("sessions.renameWorkspace").props.onPress());
  act(() => reopened.props.onDismiss());
  await act(async () => { await tree.root.findByType(RenameModal).props.submitRename(); });
  expect(dialogText()).toEqual(
    expect.arrayContaining(["common.error", "sessions.renameWorkspaceFailed"]),
  );
});

test("old desktops do not offer unsupported workspace pin commands", () => {
  activeCommands.capabilities.clear();
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const actions = tree.root.findByType(ActionMenu).props.actions.map((action: { label: string }) => action.label);
  expect(actions).not.toContain("sessions.pin");
  expect(actions).not.toContain("sessions.unpin");
  // Renaming is not behind a feature flag: the host routes `rename_workspace`
  // unconditionally, so every desktop that answers this list supports it.
  expect(actions).toContain("sessions.renameWorkspace");
  expect(actions).toContain("sessions.new");
  expect(activeCommands.setWorkspacePinned).not.toHaveBeenCalled();
});

test("the workspace menu pins a group and offers unpin once it is pinned", async () => {
  renderWorkspaceTab();
  pressWorkspaceMenu("sessions.pin");
  expect(activeCommands.setWorkspacePinned).toHaveBeenCalledWith("w1", true);

  mockRemote.workspaces = [{ ...mockRemote.workspaces[0]!, pinned: true }];
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  pressWorkspaceMenu("sessions.unpin");
  expect(activeCommands.setWorkspacePinned).toHaveBeenLastCalledWith("w1", false);

  // A refused pin reports the failure instead of leaving the row moved.
  activeCommands.setWorkspacePinned.mockRejectedValueOnce(new Error("offline"));
  pressWorkspaceMenu("sessions.unpin");
  await act(async () => {});
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error"]));
});

test("new conversation uses the selected workspace and waits for sheet dismissal", async () => {
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const modal = tree.root.findByType(ActionMenu).findByType(Modal);
  act(() => button("sessions.new").props.onPress());
  expect(mockRemote.newConversation).not.toHaveBeenCalled();
  await act(async () => { modal.props.onDismiss(); });
  expect(mockRemote.newConversation).toHaveBeenCalledWith("workspace", "w1");
  // This machine's own group names no machine: its own verb is the open
  // machine's, and there is nothing to move.
  expect(mockRemote.newConversationOn).not.toHaveBeenCalled();
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
  expect(mockRemote.refreshModels).not.toHaveBeenCalled();
  act(() => modal.props.onDismiss());
  expect(mockRemote.newConversation).toHaveBeenCalledTimes(1);
});

test("select all in a workspace selects nested sessions but not other chats", () => {
  renderWorkspaceTab();
  pressWorkspaceMenu("sessions.selectWorkspaceSessions");
  // Only the workspace's two sessions, nested one included — the count text
  // proves nothing else (e.g. the plain chat) was pulled in.
  expect(
    tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length,
  ).toBeGreaterThan(0);
  expect(button("Plan").props.accessibilityState.checked).toBe(true);
  // The nested follow-up is folded away yet still selected: a workspace-wide
  // select must not be limited to what happens to be expanded.
  expect(button("Follow-up")).toBeUndefined();
  expect(button("sessions.deleteSelected").props.disabled).toBe(false);
});

/**
 * A workspace heading that says it holds a conversation must confirm with that
 * number, on the connected machine's own list.
 *
 * Every drawn row carries the active desktop's id (`withMachine`), while a
 * conversation read from the single-machine catalogue carries no machine at all.
 * Comparing those two spellings directly matched nothing, so the confirmation read
 * "0 conversations will be deleted" under a heading whose badge said 1 (reported
 * 2026-11-09).
 */
test("a workspace's delete confirmation counts what its heading counted", () => {
  mockRemote.workspaces = [{ id: "w1", name: "Project", path: "/tmp/project" }];
  mockRemote.sessions = [
    { sessionId: "w1a", threadId: "tw1", title: "Plan", mode: "workspace", workspaceId: "w1", streaming: false },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "workspace",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    // The app's own state: one paired desktop, so the list is not merged, and the
    // connected machine is still named — which is what the two spellings needed.
    activeDesktopId: "desk-a",
  })));
  pressWorkspaceMenu("sessions.deleteWorkspace");
  expect(dialogText()).toEqual(
    expect.arrayContaining(["sessions.deleteWorkspaceConfirm:Project:1"]),
  );
});

test("deleting a workspace confirms with its session count and calls the desktop once", async () => {
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    activeCommands.deleteWorkspace.mockResolvedValue(undefined);
    // A batch assembled over the workspace before it was removed: the host takes
    // its conversations with it, so those ticks must go too — a selection that
    // survives would offer to delete conversations the host no longer has.
    enterSelection();
    act(() => button("sessions.selectVisible").props.onPress());
    expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
    pressWorkspaceMenu("sessions.deleteWorkspace");
    expect(dialogText()).toEqual(expect.arrayContaining(["sessions.deleteWorkspace", "sessions.deleteWorkspaceConfirm:Project:2"]));
    await act(async () => {
      confirmAlert();
      confirmAlert(); // A second tap while the request is in flight must not re-fire.
    });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledWith("w1", "active");
    // Everything the workspace held — the folded child included — left the batch
    // with it.
    expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:0").length).toBeGreaterThan(0);
  } finally {
    jest.useRealTimers();
  }
});

test("a pinned workspace conversation stays above its group and still joins the group's select all", () => {
  renderWorkspaceTab();
  mockRemote.sessions = mockRemote.sessions.map(session => ({ ...session, pinned: session.sessionId === "w1b" }));
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  const rows = tree.root.findByType(FlatList).props.data;
  expect(rows.map((row: { key: string }) => row.key)).toEqual(["w1b", "workspace:w1", "w1a"]);
  expect(rows[1].count).toBe(2);
  act(() => button("Project").props.onPress());
  expect(tree.root.findByType(FlatList).props.data.map((row: { key: string }) => row.key)).toEqual(["w1b", "workspace:w1"]);
  // A promoted pin is still one of its workspace's conversations, so it still
  // opens like one when the reader is not selecting.
  act(() => sessionBody("Follow-up").props.onPress());
  expect(mockRemote.selectSession).toHaveBeenCalledWith("w1b");
  pressWorkspaceMenu("sessions.selectWorkspaceSessions");
  // Both conversations of the workspace join the batch — the shortcut drawn
  // above the group included, which the heading's own count already counted.
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length).toBeGreaterThan(0);
  expect(button("Follow-up").props.accessibilityState.checked).toBe(true);
  act(() => button("Project").props.onPress());
  expect(button("Plan").props.accessibilityState.checked).toBe(true);
});

test("a failed workspace delete surfaces the workspace error instead of the generic one", async () => {
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    activeCommands.deleteWorkspace.mockRejectedValue(new Error("offline"));
    pressWorkspaceMenu("sessions.deleteWorkspace");
    await act(async () => {
      confirmAlert();
    });
    expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.deleteWorkspaceFailed"]));
  } finally {
    jest.useRealTimers();
  }
});

test("a workspace menu cannot outlive the screen that opened it", () => {
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  expect(tree.root.findByType(ActionMenu).props.visible).toBe(true);
  // Leaving the list (entering a chat, or a pairing change) unmounts the page
  // but the menu it opened lives in a native Modal: it has to be torn down with
  // the screen rather than left floating over whatever comes next.
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
      active: false,
    })));
  expect(tree.root.findByType(ActionMenu).props.visible).toBe(false);
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
      active: true,
    })));
  expect(tree.root.findByType(ActionMenu).props.visible).toBe(false);
});

test("system back leaves batch selection before it leaves the list", () => {
  renderChatTab();
  // The listener is registered when selection opens, so the spy has to exist
  // first or there is nothing to capture.
  const subscribe = jest.spyOn(BackHandler, "addEventListener");
  enterSelection();
  act(() => button("First").props.onPress());
  expect(button("First").props.accessibilityState.checked).toBe(true);
  const back = subscribe.mock.calls.at(-1)![1];
  act(() => { expect(back({} as never)).toBe(true); });
  // The pages are back and the batch is empty, so a stray back cannot delete.
  expect(pageTabs()).toHaveLength(3);
  expect(button("First")).toBeUndefined();
});

test("tapping a selected row removes it from the batch", () => {
  renderChatTab();
  enterSelection();
  act(() => button("First").props.onPress());
  expect(button("First").props.accessibilityState.checked).toBe(true);
  expect(button("sessions.deleteSelected").props.disabled).toBe(false);
  // A second tap on the same row is how a user takes one back out: leaving it
  // checked would delete a conversation the user just unticked.
  act(() => button("First").props.onPress());
  expect(button("First").props.accessibilityState.checked).toBe(false);
  expect(button("sessions.deleteSelected").props.disabled).toBe(true);
});

test("deselect visible empties the batch that select visible made", () => {
  renderChatTab();
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length).toBeGreaterThan(0);
  act(() => button("sessions.deselectVisible").props.onPress());
  expect(button("sessions.deleteSelected").props.disabled).toBe(true);
  expect(button("sessions.selectVisible")).toBeDefined();
});

test("a batch tap with nothing selected, or while offline, sends nothing", () => {
  renderChatTab();
  const visibleDialog = () => tree.root.findAllByType(Modal).some(node => node.props.visible);
  enterSelection();
  // The button is disabled in both states; a tap that began before the disable
  // still reaches the handler, which is what the guard is for. Asserting only
  // that no request was sent would miss a confirmation that should never have
  // been offered — the mutant that drops this guard survives that assertion.
  act(() => button("sessions.deleteSelected").props.onPress());
  expect(activeCommands.deleteSession).not.toHaveBeenCalled();
  expect(visibleDialog()).toBe(false);
  act(() => button("First").props.onPress());
  machinesAnswer = false;
  act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  act(() => button("sessions.deleteSelected").props.onPress());
  expect(activeCommands.deleteSession).not.toHaveBeenCalled();
  expect(visibleDialog()).toBe(false);
  machinesAnswer = true;
});

test("selecting a row inside a workspace group works the same as in a chat list", () => {
  renderWorkspaceTab();
  enterSelection();
  act(() => sessionBody("Plan").props.onPress());
  // Row taps route to the same toggle as the checkbox while selecting.
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
  expect(button("Plan").props.accessibilityState.checked).toBe(true);
});

test("a workspace select-all with nothing to select is inert", () => {
  renderWorkspaceTab();
  // The group's conversations are gone from the catalogue (moved out of this
  // list), so "select all" has nothing to put in a batch.
  mockRemote.sessions = [
    { sessionId: "c1", threadId: "tc1", title: "Chat", streaming: false },
  ];
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  pressWorkspaceMenu("sessions.selectWorkspaceSessions");
  // The shortcut must not open an empty batch: the toolbar would then offer a
  // delete with nothing selected.
  expect(button("sessions.deleteSelected")).toBeUndefined();
  expect(pageTabs()).toHaveLength(3);
});

test("a workspace menu does not open while the desktop is unreachable", () => {
  renderWorkspaceTab();
  machinesAnswer = false;
  act(() => tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    })));
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  // Pin/rename/delete are all desktop writes; opening the sheet on a dead link
  // would offer actions that cannot run.
  expect(tree.root.findByType(ActionMenu).props.visible).toBe(false);
  machinesAnswer = true;
});

test("a workspace cannot be deleted twice while the first request is in flight", async () => {
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    const pending = (() => {
      let resolve!: () => void;
      return { promise: new Promise<void>(done => { resolve = done; }), resolve: () => resolve() };
    })();
    activeCommands.deleteWorkspace.mockReturnValue(pending.promise);
    pressWorkspaceMenu("sessions.deleteWorkspace");
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    // A tap on the workspace menu that began before the delete disabled it must
    // not queue a second destructive request.
    act(() => button("sessions.workspaceActions:Project").props.onPress());
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    await act(async () => { pending.resolve(); });
  } finally {
    jest.useRealTimers();
    activeCommands.deleteWorkspace.mockResolvedValue(undefined);
  }
});

test("a double tap on the delete confirmation cannot queue the batch twice", async () => {
  renderChatTab();
  // The desktop is slow to answer, so the first delete is still unresolved when
  // the second confirmation is confirmed.
  let resolveFirst!: () => void;
  activeCommands.deleteSession.mockReturnValueOnce(
    new Promise<void>(done => { resolveFirst = () => done(); }),
  );
  enterSelection();
  act(() => button("First").props.onPress());
  // Two confirmations are queued: the toolbar button stays enabled until the
  // delete actually starts, so a second tap re-arms it.
  act(() => {
    button("sessions.deleteSelected").props.onPress();
    button("sessions.deleteSelected").props.onPress();
  });
  await act(async () => { confirmAlert(); });
  expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
  // The second confirmation is still on screen; confirming it must not delete
  // the same conversations again — a thread the desktop already removed would
  // answer with an error the user would see for an action that had succeeded.
  await act(async () => { confirmAlert(); });
  expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
  await act(async () => { resolveFirst(); await Promise.resolve(); });
  expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
  activeCommands.deleteSession.mockResolvedValue(undefined);
});

test("a double tap on the workspace confirmation deletes it once", async () => {
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    let resolveDelete!: () => void;
    activeCommands.deleteWorkspace.mockReturnValueOnce(
      new Promise<void>(done => { resolveDelete = () => done(); }),
    );
    // Two confirmations are queued for the same workspace: the menu can be
    // reopened while the first confirmation is still on screen (the delete has
    // not started), so both requests reach the user.
    pressWorkspaceMenu("sessions.deleteWorkspace");
    pressWorkspaceMenu("sessions.deleteWorkspace");
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    // The first request is still in flight and the second confirmation is on
    // screen; confirming it must not queue the same destructive request again.
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    await act(async () => { resolveDelete(); await Promise.resolve(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
  } finally {
    jest.useRealTimers();
    activeCommands.deleteWorkspace.mockResolvedValue(undefined);
  }
});

test("a stale workspace delete item cannot queue a second confirmation while the first is in flight", async () => {
  // The workspace sheet (ActionMenu) does not run an item when it is pressed: it
  // *queues* it and runs it from the Modal's `onDismiss`, and that flush clears
  // its own latch. So a press+dismiss pair captured while the sheet was usable
  // can be driven a second time after the sheet has closed, and the second round
  // lands on `confirmDeleteWorkspace` with `deletingRef.current` still true.
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    let resolveDelete!: () => void;
    activeCommands.deleteWorkspace.mockReturnValueOnce(
      new Promise<void>(done => { resolveDelete = () => done(); }),
    );

    act(() => button("sessions.workspaceActions:Project").props.onPress());
    const sheet = tree.root.findByType(ActionMenu).findByType(Modal);
    const press = button("sessions.deleteWorkspace").props.onPress as () => void;
    const flush = sheet.props.onDismiss as () => void;

    act(() => { press(); flush(); });
    expect(visibleDialogs()).toBe(1);
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledWith("w1", "active");
    // The request really is in flight, so the guard's read at round 2 is a live
    // `true`; a delete that had already settled would make round 2 vacuous.
    expect(button("sessions.workspaceActions:Project").props.disabled).toBe(true);

    act(() => { press(); flush(); });
    // Nothing was re-queued. This count — not the request count, which would
    // only move if the stale confirmation were then tapped — is what fails when
    // the guard is dropped: round 2 would put a second confirmation on screen.
    expect(visibleDialogs()).toBe(0);
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);

    // Control, with the same captured pair: settle the delete, so the ref reads
    // false again, and drive it a third time. A confirmation *is* queued now —
    // which is what makes round 2's zero a statement about the guard rather than
    // about a closure that went dead when the sheet closed.
    await act(async () => { resolveDelete(); await Promise.resolve(); });
    expect(button("sessions.workspaceActions:Project").props.disabled).toBe(false);
    act(() => { press(); flush(); });
    expect(visibleDialogs()).toBe(1);
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
  } finally {
    jest.useRealTimers();
    activeCommands.deleteWorkspace.mockResolvedValue(undefined);
  }
});

test("a workspace cannot be deleted twice while the first request is in flight", async () => {
  jest.useFakeTimers();
  try {
    renderWorkspaceTab();
    const pending = (() => {
      let resolve!: () => void;
      return { promise: new Promise<void>(done => { resolve = done; }), resolve: () => resolve() };
    })();
    activeCommands.deleteWorkspace.mockReturnValue(pending.promise);
    // Two requests reach the queue (the menu is re-openable, and a slow desktop
    // leaves the first one pending), so a second confirmation is on screen while
    // the first delete is still in flight.
    pressWorkspaceMenu("sessions.deleteWorkspace");
    pressWorkspaceMenu("sessions.deleteWorkspace");
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    await act(async () => { confirmAlert(); });
    // The second confirmation must not queue another destructive request.
    expect(activeCommands.deleteWorkspace).toHaveBeenCalledTimes(1);
    await act(async () => { pending.resolve(); });
  } finally {
    jest.useRealTimers();
    activeCommands.deleteWorkspace.mockResolvedValue(undefined);
  }
});

test("a queued second batch confirmation cannot delete while the first is in flight", async () => {
  jest.useFakeTimers();
  try {
    renderChatTab();
    const pending = (() => {
      let resolve!: () => void;
      return { promise: new Promise<void>(done => { resolve = done; }), resolve: () => resolve() };
    })();
    activeCommands.deleteSession.mockReturnValue(pending.promise);
    enterSelection();
    act(() => button("First").props.onPress());
    act(() => button("sessions.deleteSelected").props.onPress());
    act(() => button("sessions.deleteSelected").props.onPress());
    await act(async () => { confirmAlert(); });
    expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
    await act(async () => { confirmAlert(); });
    // A batch delete is a sequence of desktop writes; a second confirmation
    // while the first runs would interleave them and delete twice.
    expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
    await act(async () => { pending.resolve(); });
  } finally {
    jest.useRealTimers();
    activeCommands.deleteSession.mockResolvedValue(undefined);
  }
});

test("a second tap on the same batch-delete confirm cannot start a second round", async () => {
  // The neighbouring test re-finds the dialog for its second tap, so it would
  // pass even if the guard were missing — after the first flush the dialog is
  // invisible and the second lookup finds nothing. This one captures the
  // dismiss/flush pair once and drives it twice: `useAppDialog` queues the
  // action on press and runs it on `onDismiss`, and `flush` resets its own
  // latch, so both rounds reach the guarded closure. The first sets the flag
  // synchronously; the second must see it and not start a second round.
  jest.useFakeTimers();
  try {
    renderChatTab();
    const pending = (() => {
      let resolve!: () => void;
      return { promise: new Promise<void>(done => { resolve = done; }), resolve: () => resolve() };
    })();
    activeCommands.deleteSession.mockReturnValue(pending.promise);
    enterSelection();
    act(() => button("First").props.onPress());
    act(() => button("sessions.deleteSelected").props.onPress());
    const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
    const press = modal.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress;
    const flush = modal.props.onDismiss;
    act(() => { press(); flush(); });
    expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
    // Same captured closures, second round: the request is still in flight.
    await act(async () => { press(); flush(); });
    expect(activeCommands.deleteSession).toHaveBeenCalledTimes(1);
    await act(async () => { pending.resolve(); });
  } finally {
    jest.useRealTimers();
    activeCommands.deleteSession.mockResolvedValue(undefined);
  }
});

test("a refused workspace conversation reports the failure instead of a stale screen", async () => {
  renderWorkspaceTab();
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const modal = tree.root.findByType(ActionMenu).findByType(Modal);
  mockRemote.newConversation.mockRejectedValueOnce(new Error("offline"));
  act(() => button("sessions.new").props.onPress());
  await act(async () => { modal.props.onDismiss(); });
  expect(mockRemote.newConversation).toHaveBeenCalledWith("workspace", "w1");
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error"]));
});

test("a long press on a row opens the menu only outside selection mode", () => {
  renderChatTab();
  act(() => sessionBody("First").props.onLongPress());
  expect(onMenu).toHaveBeenCalledWith(mockRemote.sessions[0], null);
  onMenu.mockClear();
  enterSelection();
  // Inside the batch a long press is a no-op: the row already has a checkbox.
  act(() => sessionBody("First").props.onLongPress());
  expect(onMenu).not.toHaveBeenCalled();
  expect(button("First").props.accessibilityState.checked).toBe(false);
});

test("pressing and releasing a row leaves no stuck pressed state", () => {
  renderChatTab();
  const rowStyle = () => StyleSheet.flatten(sessionBody("First").parent!.props.style);
  expect(rowStyle().backgroundColor).toBeUndefined();
  act(() => sessionBody("First").props.onPressIn());
  expect(rowStyle().backgroundColor).toBeDefined();
  // A finger lifting off another row must not clear the one still pressed.
  act(() => sessionBody("Second").props.onPressOut());
  expect(rowStyle().backgroundColor).toBeDefined();
  act(() => sessionBody("First").props.onPressOut());
  expect(rowStyle().backgroundColor).toBeUndefined();
});

/**
 * A merged row's tap is routed to the machine that owns it.
 *
 * The phone holds one active connection, so selecting another desktop's row
 * through it names a conversation that desktop has never heard of — and the
 * host used to answer that by *creating* a conversation of its own, which is
 * how a follow-up written inside one conversation appeared under a brand new
 * chat. The active desktop's own row stays the plain selection it always was.
 */
test("a merged row from another desktop is opened on that desktop", () => {
  const merged = [
    {
      key: "desk-a::s1",
      desktopId: "desk-a",
      lastMessageAt: 2,
      session: mockRemote.sessions[0]!,
    },
    {
      key: "desk-b::s9",
      desktopId: "desk-b",
      lastMessageAt: 1,
      session: { sessionId: "s9", threadId: "t9", title: "Elsewhere", streaming: false },
    },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    merged,
    activeDesktopId: "desk-a",
    icons: new Map([["desk-a", "🖥️"], ["desk-b", "💻"]]),
  })));

  act(() => sessionBody("Elsewhere").props.onPress());
  expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledWith("desk-b", "s9");
  expect(mockRemote.selectSession).not.toHaveBeenCalled();

  // The active desktop's own row is the plain selection it always was.
  act(() => sessionBody("First").props.onPress());
  expect(mockRemote.selectSession).toHaveBeenCalledWith("s1");
  expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledTimes(1);
});

/**
 * A machine that cannot be opened onto says so.
 *
 * The tap names a machine the phone is not talking to, so the failure is that
 * machine's to report — swallowed, the row would look like a tap that did
 * nothing, which is exactly the report that makes the user try it again.
 */
test("a row whose machine refuses to open reports the refusal by name", async () => {
  try {
    const merged = [
      {
        key: "desk-b::s9",
        desktopId: "desk-b",
        lastMessageAt: 1,
        session: { sessionId: "s9", threadId: "t9", title: "Elsewhere", streaming: false },
      },
    ];
    mockRemote.openSessionOnDesktop.mockRejectedValueOnce(new Error("desktop_unavailable"));
    act(() => tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
      merged,
      activeDesktopId: "desk-a",
      icons: new Map([["desk-b", "💻"]]),
    })));

    await act(async () => { sessionBody("Elsewhere").props.onPress(); await Promise.resolve(); });
    expect(mockRemote.openSessionOnDesktop).toHaveBeenCalledWith("desk-b", "s9");

    // The machine is named in the report, so the reader knows which one did not
    // answer rather than only that something did.
    const report = currentAppAlert()!;
    expect(report.title).toBe("sessions.openOnDesktopFailed:desk-b");
    // …and the report is dismissed rather than left sitting over the list.
    finishAppAlert(report);
    expect(currentAppAlert()).toBeNull();
  } finally {
    while (currentAppAlert()) finishAppAlert(currentAppAlert()!);
  }
});

/**
 * The merged list keeps the hierarchy the single-machine list has.
 *
 * A workspace group is keyed by `(machine, workspace id)`: a workspace called
 * "Project" can exist on two machines at once, and one heading for both would
 * file one machine's conversations under the other's. Every group fact rides on
 * its rows, which is how a heading knows a peer's workspace name at all.
 */
function renderMerged(
  merged: {
    key: string;
    desktopId: string;
    lastMessageAt: number;
    session: RemoteSession;
  }[],
  activeDesktopId = "desk-a",
  tab: "workspace" | "chat" | "recent" = "workspace",
  icons: Map<string, string | undefined> = new Map([["desk-a", "🖥️"], ["desk-b", "💻"]]),
): void {
  act(() => tree.update(createElement(SessionList, {
    tab,
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    merged,
    activeDesktopId,
    icons,
  })));
}

const mergedRow = (
  desktopId: string,
  sessionId: string,
  title: string,
  extra: Partial<RemoteSession> = {},
  lastMessageAt = 1,
) => ({
  key: `${desktopId}::${sessionId}`,
  desktopId,
  lastMessageAt,
  session: {
    sessionId,
    threadId: `t-${sessionId}`,
    title,
    streaming: false,
    mode: "workspace" as const,
    workspaceId: "w1",
    workspaceName: "Project",
    ...extra,
  } as RemoteSession,
});

const mergedTitles = (): string[] =>
  tree.root.findByType(FlatList).props.data
    .filter((row: { kind: string }) => row.kind === "session")
    .map((row: { session: RemoteSession }) => row.session.title);

const headingNames = (): string[] =>
  tree.root.findByType(FlatList).props.data
    .filter((row: { kind: string }) => row.kind === "workspace")
    .map((row: { workspace: RemoteWorkspace }) => row.workspace.name);

/**
 * How many times a machine's glyph is drawn inside one rendered node.
 *
 * A source icon is the one text whose accessibility label is a machine id, and
 * the heading's and the row's are the same element — which is exactly what
 * makes "named once" countable.
 */
const glyphsIn = (node: ReactTestInstance, desktopId: string): number =>
  // The mark is a drawn glyph in its own slot rather than a character inside a
  // Text, so the slot is what carries the machine id for this lookup. Host nodes
  // only: a composite and its host both carry the slot's props.
  node.findAll(child => typeof child.type === "string"
    && child.props.accessibilityLabel === desktopId).length;
/** The glyphs drawn for a machine anywhere on the page. */
const sourceGlyphs = (desktopId: string): number => glyphsIn(tree.root, desktopId);
/** The glyphs drawn on a row, found by its conversation's title. */
const rowGlyphs = (title: string, desktopId: string): number =>
  glyphsIn(sessionBody(title), desktopId);
/** The glyphs drawn on a workspace heading, found by its name. */
const headingGlyphs = (name: string, desktopId: string): number =>
  glyphsIn(button(name), desktopId);
/** The pin markers drawn on a workspace heading, found by its name. */
const headingPins = (name: string): number =>
  // The icon module is mocked to its own name, so `Pin` is a host element here
  // — the same lookup the other tests use for a mocked component.
  button(name).findAllByType("Pin" as never).length;

test("the merged list files each machine's conversations under their workspace headings", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  expect(headingNames()).toEqual(["Project", "Review"]);
  expect(mergedTitles()).toEqual(["Local plan", "Remote review"]);
});

/**
 * A machine is named on the heading that owns the group, and on every row of it.
 *
 * The row is what the reader points at — searched for, scrolled to, or half of a
 * folded group — so a row without the mark belonged to no machine in particular
 * unless the heading happened to be in view. The rule is the desktop rail's,
 * which draws the row's mark the same way.
 */
test("a workspace heading names its machine, and so does every row under it", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote plan", { workspaceId: "w9", workspaceName: "Review" }),
    mergedRow("desk-b", "b2", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  expect(headingGlyphs("Project", "desk-a")).toBe(1);
  expect(headingGlyphs("Review", "desk-b")).toBe(1);
  expect(rowGlyphs("Remote plan", "desk-b")).toBe(1);
  expect(rowGlyphs("Remote review", "desk-b")).toBe(1);
  expect(rowGlyphs("Local plan", "desk-a")).toBe(1);
  // Three places on that machine's group: its heading and both of its rows.
  expect(sourceGlyphs("desk-b")).toBe(3);
});

/**
 * A conversation nothing above it names still carries its own machine's glyph.
 *
 * Two places have no heading over them: the conversations page, which is flat,
 * and a pinned conversation, which is a shortcut promoted above the groups.
 * Losing the glyph there would leave a merged row indistinguishable from one of
 * the active machine's.
 */
test("a conversation with no heading above it keeps its machine's glyph", () => {
  renderMerged(
    [
      mergedRow("desk-a", "c1", "Local chat", { mode: "chat", workspaceId: undefined, workspaceName: undefined }),
      mergedRow("desk-b", "c2", "Remote chat", { mode: "chat", workspaceId: undefined, workspaceName: undefined }),
    ],
    "desk-a",
    "chat",
  );
  expect(rowGlyphs("Remote chat", "desk-b")).toBe(1);

  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote plan", { workspaceId: "w9", workspaceName: "Review" }),
    mergedRow("desk-b", "b2", "Pinned elsewhere", {
      workspaceId: "w9",
      workspaceName: "Review",
      pinned: true,
    }),
  ]);
  // Above the groups: no heading carries it, so the row does.
  expect(rowGlyphs("Pinned elsewhere", "desk-b")).toBe(1);
  // Under the heading: the row carries it too.
  expect(rowGlyphs("Remote plan", "desk-b")).toBe(1);
});

/**
 * The ordinary single-machine list marks its rows too.
 *
 * It is built from the connected desktop's own catalogue, where a source looked
 * like the same fact repeated on every line — so its rows carried none, and they
 * were the only rows on the phone that came from nowhere. The machine is named
 * on every row and every heading whether the picker above the list happens to be
 * the only place the name appears; on a phone every conversation is on a remote
 * desktop, and which one is the reader's question about the line, not the list.
 */
test("a single-machine list marks every row and heading with the machine", () => {
  mockRemote.workspaces = [{ id: "w1", name: "Project", path: "/tmp/project" }];
  mockRemote.sessions = [
    { sessionId: "w1a", threadId: "tw1", title: "Plan", mode: "workspace", workspaceId: "w1", streaming: false },
    { sessionId: "c1", threadId: "tc1", title: "Chat", streaming: false },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "workspace",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    activeDesktopId: "desk-a",
    icons: new Map([["desk-a", "laptop"]]),
  })));

  expect(headingGlyphs("Project", "desk-a")).toBe(1);
  expect(rowGlyphs("Plan", "desk-a")).toBe(1);
});

/**
 * The recency row's under-line opens with the machine.
 *
 * "Where it lives" is the quieter fact on that page, so it reads as one line
 * under the title — and the machine comes first on that line, at the row's own
 * left edge, so the glyph starts in the column the title above it starts in
 * instead of trailing whatever the workspace happens to be called. The margin
 * the glyph carried as a follower would read as an indent there; it sits on the
 * far side instead, keeping the pair's spacing.
 */
test("the recency row puts the machine before the workspace name", () => {
  renderMerged(
    [mergedRow("desk-a", "a1", "Local plan"), mergedRow("desk-b", "b1", "Remote plan")],
    "desk-a",
    "recent",
  );

  const glyph = sessionBody("Remote plan").findAll(
    child => typeof child.type === "string" && child.props.accessibilityLabel === "desk-b",
  )[0];
  expect(glyph).toBeTruthy();

  // One line, in that order: the glyph's slot (which draws the mark, so it holds
  // no text of its own), then the name it belongs to.
  expect(glyph!.findAllByType(PeerIconGlyph)).toHaveLength(1);
  const order = sessionBody("Remote plan").findAll(node => typeof node.type === "string").flatMap((node) => {
    if (node.props.accessibilityLabel === "desk-b")
      return ["#machine"];
    return [node.props.children].flat().filter((child): child is string => typeof child === "string");
  });
  expect(order.indexOf("#machine")).toBeGreaterThanOrEqual(0);
  expect(order.indexOf("#machine")).toBeLessThan(order.indexOf("Project"));

  // Flush with the row's left edge (no indent against the title's column), with
  // the spacing it needs on the far side of the glyph.
  expect(StyleSheet.flatten(glyph!.props.style)).toMatchObject({ marginLeft: 0 });
  expect(StyleSheet.flatten(glyph!.props.style).marginRight).toBeGreaterThan(0);
});

/**
 * A page holds its own kind of conversation, exactly as the single-machine list
 * does: the workspaces page the ones that live in a workspace, the conversations
 * page the ones that live in none. Filing both on both pages put a machine's
 * chats under the workspace groups — where the list has no such section — and
 * made the two pages the same list.
 */
test("each page of the merged list holds its own kind of conversation", () => {
  const rows = [
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-a", "c1", "Local chat", { mode: "chat", workspaceId: undefined, workspaceName: undefined }),
    // A host older than the field: no `mode` at all, which is a chat.
    mergedRow("desk-b", "b2", "Remote chat", { mode: undefined, workspaceId: undefined, workspaceName: undefined }),
  ];
  renderMerged(rows, "desk-a", "workspace");
  expect(headingNames()).toEqual(["Project"]);
  expect(mergedTitles()).toEqual(["Local plan"]);

  renderMerged(rows, "desk-a", "chat");
  expect(headingNames()).toEqual([]);
  expect(mergedTitles()).toEqual(["Local chat", "Remote chat"]);
});

/**
 * An empty merged list is still a merged list.
 *
 * The screen names a machine with the picker, and a machine that is not
 * answering has no rows of its own. Falling back to the active machine's tree
 * there would draw one machine's conversations under another machine's name —
 * which is what made choosing an offline desktop look like nothing had happened
 * — so an empty merged list shows the caller's own empty state and no rows of
 * ours.
 */
test("an empty merged list draws none of the active machine's rows", () => {
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    empty: createElement(Text, null, "nothing here"),
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    merged: [],
    activeDesktopId: "desk-a",
  })));
  // The ordinary list's three sessions are not what an empty machine's list is.
  expect(mergedTitles()).toEqual([]);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "nothing here")).toBe(true);
});

/**
 * A heading on another machine offers that machine's actions, and they land
 * there.
 *
 * Rename, pin and delete are commands to the machine that owns the workspace —
 * the one this phone holds a connection to for that machine's rows — so the
 * sheet is willing to offer them, and says which machine they address before its
 * first destructive item. Starting a conversation is that machine's too: the
 * queue is the active connection's, so the sheet switches the phone to the
 * machine that will run it instead of leaving the item out.
 */
test("a heading on another machine offers that machine's actions", async () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  // The sheet is the same sheet wherever the group's workspace lives: one item
  // set, not the active machine's with "new conversation" in it and a peer's
  // without. Everything else about that action is below; the pin is here to
  // prove the other items still address the peer's own connection.
  act(() => button("sessions.workspaceActions:Review").props.onPress());
  expect(tree.root.findByType(ActionMenu).props.actions.map((a: { label: string }) => a.label))
    .toEqual([
      // A machine the reader has not renamed is named by its id: the sheet says
      // which machine these commands address, and an unnamed one is called what
      // the picker calls it.
      "sessions.actionsOnDesktop:desk-b",
      "sessions.new",
      "sessions.pin",
      "sessions.renameWorkspace",
      "sessions.selectWorkspaceSessions",
      "sessions.deleteWorkspace",
    ]);
  await act(async () => {
    button("sessions.pin").props.onPress();
    await tree.root.findByType(ActionMenu).findByType(Modal).props.onDismiss();
  });
  expect(peerCommands.setWorkspacePinned).toHaveBeenCalledWith("w9", true);
  expect(activeCommands.setWorkspacePinned).not.toHaveBeenCalled();

  // Starting one there names that machine: the draft is built on it (the provider
  // reads that machine's runtime out of its registry), so nothing here moves the
  // phone first and hopes the follow-up call lands on the machine it moved to.
  act(() => button("sessions.workspaceActions:Review").props.onPress());
  await act(async () => {
    button("sessions.new").props.onPress();
    await tree.root.findByType(ActionMenu).findByType(Modal).props.onDismiss();
  });
  expect(mockRemote.newConversationOn).toHaveBeenCalledWith("desk-b", "workspace", "w9");
  expect(mockRemote.newConversation).not.toHaveBeenCalled();
  expect(mockRemote.switchDesktop).not.toHaveBeenCalled();
  expect(mockRemote.refreshModels).not.toHaveBeenCalled();

  // A machine the phone cannot reach offers nothing: the heading's ⋯ is shown
  // unavailable, as the active machine's is when its connection is down.
  unreachableMachines.add("desk-b");
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  expect(button("sessions.workspaceActions:Review").props.disabled).toBe(true);
  expect(button("sessions.workspaceActions:Project").props.disabled).toBe(false);
  unreachableMachines.clear();
});

/**
 * The item list a group's sheet holds, by its heading's name.
 *
 * Read as one string per item so a difference between two groups' sheets is
 * visible as the two lists side by side.
 */
const sheetItems = (heading: string): string[] => {
  act(() => button(`sessions.workspaceActions:${heading}`).props.onPress());
  const items = tree.root
    .findByType(ActionMenu)
    .props.actions.map((action: { label: string }) => action.label);
  act(() => tree.root.findByType(ActionMenu).findByType(Modal).props.onDismiss());
  return items;
};

/**
 * Every group offers "new conversation", whichever machine the phone is on.
 *
 * The sheet used to hold it only for the machine the connection was on, so the
 * same list gave two answers: the group the reader had just come back from had
 * the item, every other group did not — and opening a conversation on the other
 * machine moved it across, because that is what switches the connection.
 */
test("both machines' groups offer a new conversation, whichever one is connected", () => {
  const rows = [
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ];
  const expectBoth = () => {
    expect(sheetItems("Project")).toContain("sessions.new");
    expect(sheetItems("Review")).toContain("sessions.new");
  };

  renderMerged(rows, "desk-a");
  expectBoth();
  // The same two groups after the reader opened one of the other machine's
  // conversations, which is what moves the connection.
  renderMerged(rows, "desk-b");
  expectBoth();
});

/**
 * Every group's sheet names the machine that owns it, the phone's own included.
 *
 * A group's commands are the machine that owns the workspace — rename, pin and
 * delete, and the conversation a new one starts there — so the sheet says which
 * machine they address on its first line. Naming only a peer's group left the
 * *shape* of a sheet depending on which machine the phone happened to be
 * reading: the same group gained and lost the line as the reader moved between
 * machines, and the reader's own group then read as a different kind of sheet
 * from its neighbour's.
 */
test("every group's sheet names its machine, the reader's own included", () => {
  const rows = [
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ];
  const expectBothNames = () => {
    // This machine's as the reader named it, the peer's by its id — which is
    // what the picker above the list calls it too.
    expect(sheetItems("Project")[0]).toBe("sessions.actionsOnDesktop:Studio");
    expect(sheetItems("Review")[0]).toBe("sessions.actionsOnDesktop:desk-b");
  };

  renderMerged(rows, "desk-a");
  expectBothNames();
  // And the same two sheets after the reader opened one of the other machine's
  // conversations, which is what moves the connection: a sheet does not change
  // shape because the phone moved.
  renderMerged(rows, "desk-b");
  expectBothNames();
});

/**
 * A merged heading is drawn with the pin its rows report — the marker, and the
 * item that can undo it.
 *
 * A group is *filed* by the pin its rows carry (`groupMergedRows`), and the
 * heading is where the same fact is *shown*: the marker, and the "pin"/"unpin"
 * item, are both chosen from `workspace.pinned`. A heading built without it read
 * as an unpinned group in the one place the reader looks — no marker, and a menu
 * that pinned an already-pinned workspace again, so a pin made in the
 * single-machine list could not be undone in the merged one — while the group
 * was still placed as pinned.
 */
test("a merged heading carries the pin its rows report, and offers to undo it", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Pinned plan", { workspacePinned: true }),
    mergedRow("desk-b", "b1", "Remote plan", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  expect(headingPins("Project")).toBe(1);
  expect(headingPins("Review")).toBe(0);
  expect(sheetItems("Project")).toContain("sessions.unpin");
  expect(sheetItems("Review")).toContain("sessions.pin");

  // Undoing it from here addresses the machine that owns the workspace — this
  // one's own connection for this machine's group.
  pressWorkspaceAction("Project", "sessions.unpin");
  expect(activeCommands.setWorkspacePinned).toHaveBeenCalledWith("w1", false);
  expect(peerCommands.setWorkspacePinned).not.toHaveBeenCalled();
});

test("renaming and deleting a peer workspace name it on its own machine", async () => {
  renderMerged([
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  pressWorkspaceAction("Review", "sessions.renameWorkspace");
  const dialog = tree.root.findByType(RenameModal);
  // Prefilled with the name in force, then named on the machine that owns it —
  // by the workspace's own id, not the list's machine-qualified fold key.
  expect(dialog.props.renameValue).toBe("Review");
  act(() => dialog.props.setRenameValue("Reviewed"));
  await act(async () => {
    await tree.root.findByType(RenameModal).props.submitRename();
  });
  expect(peerCommands.renameWorkspace).toHaveBeenCalledWith("w9", "Reviewed");
  expect(activeCommands.renameWorkspace).not.toHaveBeenCalled();

  pressWorkspaceAction("Review", "sessions.deleteWorkspace");
  await act(async () => { confirmAlert(); });
  expect(peerCommands.deleteWorkspace).toHaveBeenCalledWith("w9", "active");
  expect(activeCommands.deleteWorkspace).not.toHaveBeenCalled();
});

test("every conversation row offers its own machine's actions", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  // The row says which machine its actions address: the phone runs one
  // connection, so a rename here is a command to the desktop that owns the
  // conversation, and it is offered whenever that machine can take one.
  act(() => button("sessions.actions:Remote review").props.onPress());
  expect(onMenu).toHaveBeenCalledWith(
    expect.objectContaining({ sessionId: "b1" }),
    "desk-b",
  );
  expect(button("sessions.actions:Remote review").props.disabled).toBe(false);

  // A machine the phone has not reached cannot answer: the row shows the action
  // as unavailable rather than sending a command that would fail.
  unreachableMachines.add("desk-b");
  renderMerged([mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" })]);
  expect(button("sessions.actions:Remote review").props.disabled).toBe(true);
  unreachableMachines.clear();
});

/**
 * One batch can hold several machines' conversations, and each delete goes to
 * the machine that owns its row.
 *
 * A selection is keyed by row, not by session id: the same session id exists on
 * two machines, and a batch keyed by id would tick one machine's row when the
 * user ticked the other's.
 */
test("a batch deletes each machine's conversations through its own connection", async () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length).toBeGreaterThan(0);
  expect(button("Remote review").props.accessibilityRole).toBe("checkbox");

  act(() => button("sessions.deleteSelected").props.onPress());
  const sheet = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  act(() => sheet.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress());
  await act(async () => { sheet.props.onDismiss(); });

  expect(activeCommands.deleteSession).toHaveBeenCalledWith("a1", "t-a1");
  expect(peerCommands.deleteSession).toHaveBeenCalledWith("b1", "t-b1");
  expect(peerCommands.deleteSession).toHaveBeenCalledTimes(1);
});

test("a machine that cannot answer keeps its rows selected for retry", async () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:2").length).toBeGreaterThan(0);

  // The other machine drops after the batch was assembled. The reachable one's
  // rows are still deleted — the batch is offered while one of its machines
  // answers — and the unreachable one's keep their ticks, so the retry is one
  // tap rather than a re-selection.
  unreachableMachines.add("desk-b");
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  act(() => button("sessions.deleteSelected").props.onPress());
  const sheet = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  act(() => sheet.findAllByType(Button).find(node => node.props.variant === "danger")!.props.onPress());
  await act(async () => { sheet.props.onDismiss(); });

  expect(activeCommands.deleteSession).toHaveBeenCalledWith("a1", "t-a1");
  expect(peerCommands.deleteSession).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
  expect(dialogText()).toEqual(
    expect.arrayContaining(["common.error", "sessions.deletePartialFailure:1"]),
  );
  unreachableMachines.clear();
});

test("selecting a heading's conversations takes only that machine's", async () => {
  // Two machines call the workspace the same thing, and both have a "w9": the
  // group's own machine is what decides which rows a "select all" takes, so one
  // heading cannot pull in the other machine's conversations.
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan", { workspaceId: "w9", workspaceName: "Review" }),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  expect(headingNames()).toEqual(["Review", "Review"]);

  // The heading's own ⋯: both machines call the workspace "Review", so the
  // peer's is the second one on screen (the active machine's leads).
  const headingMenus = tree.root.findAll(node =>
    node.props.accessibilityLabel === "sessions.workspaceActions:Review"
    && typeof node.props.onPress === "function");
  expect(headingMenus).toHaveLength(2);
  act(() => headingMenus[1]!.props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  const selectAll = menu.props.actions.find(
    (action: { label: string }) => action.label === "sessions.selectWorkspaceSessions",
  );
  expect(selectAll.disabled).toBe(false);
  act(() => button("sessions.selectWorkspaceSessions").props.onPress());
  await act(async () => { menu.findByType(Modal).props.onDismiss(); });

  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
  expect(button("Remote review").props.accessibilityState.checked).toBe(true);
  act(() => button("chat.cancel").props.onPress());
});

test("a batch with no machine left to answer offers no confirmation", () => {  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  machinesAnswer = false;
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  // The button is disabled, and a tap that began before the disable still
  // reaches the handler — which must not put a confirmation on screen for a
  // delete no machine could carry out.
  expect(button("sessions.deleteSelected").props.disabled).toBe(true);
  act(() => button("sessions.deleteSelected").props.onPress());
  expect(tree.root.findAllByType(Modal).some(node => node.props.visible)).toBe(false);
  machinesAnswer = true;
});

test("two machines' same-named workspace folds one at a time", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote plan"),
  ]);
  // Both machines call the workspace "Project": one heading each, and the peer's
  // key carries its machine so folding it leaves the local one open.
  expect(headingNames()).toEqual(["Project", "Project"]);
  const headings = tree.root.findAll(node =>
    node.props.accessibilityRole === "button"
    && typeof node.props.onPress === "function"
    && node.findAllByType(Text).some(text => text.props.children === "Project"));
  act(() => headings[headings.length - 1]!.props.onPress());

  expect(mergedTitles()).toEqual(["Local plan"]);
});

test("a row names its machine whether the list holds one machine or several", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  // The mark is drawn from the shared set (the icon module is stubbed to its own
  // name in these tests), so the slot carries the machine id and the glyph
  // inside it is a host element, not a character.
  const glyphs = () => tree.root.findAll(
    node => typeof node.type === "string"
      && typeof node.props.accessibilityLabel === "string"
      && node.props.accessibilityLabel.startsWith("desk-"),
  ).map(node => [node.props.accessibilityLabel, node.findAllByType(PeerIconGlyph).length]);
  // Multiple machines: the mark says which one this row is on.
  expect(glyphs()).toContainEqual(["desk-b", 1]);

  // One machine: the selector above the list names it for the list, and the row
  // and heading name it for the line. Gating the glyph on "more than one machine"
  // left these rows indistinguishable from rows of the phone's own machine.
  renderMerged(
    [mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" })],
    "desk-b",
  );
  const single = glyphs();
  expect(single).toContainEqual(["desk-b", 1]);
  // The heading and the row under it each name the machine.
  expect(single).toHaveLength(2);
});

/**
 * A machine nobody gave an icon still draws one.
 *
 * The mark is optional and this phone's own record of the machine: only one the
 * user re-marked has an icon stored, and storing the default is a no-op (the
 * editor saves nothing when the mark it shows is the one it opened on), so a
 * machine that was never re-marked has none at all. Gating the glyph on that
 * stored value left a list of several machines where only the re-marked one
 * carried a mark — rows arriving from nowhere, in the list whose whole job is
 * saying which machine a conversation came from. The paired-desktops page and
 * the desktop app both draw the set's default instead.
 */
test("a machine with no icon of its own draws the default mark", () => {
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan", { mode: "chat" }),
    mergedRow("desk-b", "b1", "Remote review", { mode: "chat" }),
  ], "desk-a", "chat", new Map());
  const slots = () => tree.root.findAll(
    node => typeof node.type === "string"
      && typeof node.props.accessibilityLabel === "string"
      && node.props.accessibilityLabel.startsWith("desk-"),
  );
  // Both rows name their machine, and both are handed no id — which is what
  // makes the glyph draw the default rather than nothing.
  expect(slots().map(slot => slot.props.accessibilityLabel)).toEqual(["desk-a", "desk-b"]);
  expect(slots().map(slot => slot.findAllByType(PeerIconGlyph)[0]!.props.id))
    .toEqual([undefined, undefined]);
});

/**
 * A folded group is still part of the list, and so is the machine it belongs to.
 *
 * The machine set is read off the *list*, and a group's conversations leave the
 * page when the group is folded — they were the only rows that would have named
 * that machine. Read off the drawn conversations alone, folding a group took the
 * glyphs off the whole list: two machines' workspaces of the same name then sat
 * side by side saying nothing about which was whose, and unfolding one of them
 * brought every glyph back at once.
 */
test("a folded group still names the machine that owns it", () => {
  // A workspace of this test's own: folds are persisted (in storage and in a
  // module-level cache), so folding one another test uses would hide its rows.
  const own = { workspaceId: "w-fold-glyph", workspaceName: "Fold glyph" };
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan", own),
    mergedRow("desk-b", "b1", "Remote plan", own),
  ]);
  // Both machines call the workspace "Fold glyph": one heading each, and each
  // names its own machine rather than the other's.
  const headings = () => tree.root.findAll(node =>
    typeof node.props.onPress === "function" && node.props.accessibilityLabel === "Fold glyph");
  expect(headings()).toHaveLength(2);
  expect(glyphsIn(headings()[0]!, "desk-a")).toBe(1);
  expect(glyphsIn(headings()[0]!, "desk-b")).toBe(0);
  expect(glyphsIn(headings()[1]!, "desk-b")).toBe(1);

  // Fold the peer's group away. Its conversations leave the page; the heading
  // that names its machine does not, and the local group keeps naming its own.
  act(() => headings()[1]!.props.onPress());
  expect(mergedTitles()).toEqual(["Local plan"]);
  expect(glyphsIn(headings()[0]!, "desk-a")).toBe(1);
  expect(glyphsIn(headings()[1]!, "desk-b")).toBe(1);
});

/** The `+`/`−` in front of a conversation, in list order. */
const foldToggles = () =>
  tree.root.findAll(node =>
    typeof node.props.onPress === "function"
    && (node.props.accessibilityLabel === "sessions.expandChildren"
      || node.props.accessibilityLabel === "sessions.collapseChildren"),
  );

/**
 * A row in these tests' own workspace.
 *
 * Workspace folds are persisted (in storage and in a module-level cache), so a
 * fold another test performed would hide this test's rows; a workspace of its
 * own is what keeps a tree assertion about order and indent independent of
 * which tests ran before it. `lastMessageAt` is explicit because a fork is
 * *newer* than the conversation it came from by construction — the fixture that
 * hid the desktop's version of this bug had it older.
 */
const forkRow = (
  desktopId: string,
  sessionId: string,
  title: string,
  extra: Partial<RemoteSession> = {},
  lastMessageAt = 1,
) => mergedRow(
  desktopId,
  sessionId,
  title,
  { workspaceId: "w-forks", workspaceName: "Forks", ...extra },
  lastMessageAt,
);

/**
 * The merged list draws a conversation's forks under it — on either machine.
 *
 * A merged list is not a list of roots: these rows carry the same parent here
 * as they do in the single-machine list, and drawing them flat lost the tree —
 * a fork could not be told from a conversation of its own, and a conversation
 * with thirty forks could not be folded away. Asserted by order and indent
 * rather than by "the row is somewhere on screen": a fork's own last message is
 * newer than its conversation's, so a list that ranked rows by time put the
 * fork above the row it came from, and pressing `+` looked like it did nothing
 * because the row had been on screen all along.
 */
test("the merged list draws each machine's forks under the conversation they came from", () => {
  renderMerged([
    forkRow("desk-a", "a1", "Local parent", {}, 5),
    forkRow("desk-b", "b1", "Remote parent", {}, 4),
    forkRow("desk-a", "a2", "Local fork", { parentSessionId: "a1" }, 9),
    forkRow("desk-b", "b2", "Remote fork", { parentSessionId: "b1" }, 8),
  ]);

  // Folded by default, exactly as in the single-machine list: the two
  // conversations, each with the `+` that unfolds its own forks.
  expect(mergedTitles()).toEqual(["Local parent", "Remote parent"]);
  expect(rowInset("Local parent")).toBe(ROW_INSET);
  expect(foldToggles()).toHaveLength(2);

  act(() => foldToggles()[0]!.props.onPress());
  expect(mergedTitles()).toEqual(["Local parent", "Local fork", "Remote parent"]);

  act(() => foldToggles()[1]!.props.onPress());
  expect(mergedTitles()).toEqual(["Local parent", "Local fork", "Remote parent", "Remote fork"]);
  // One level in, so a fork's title starts on the column the conversation's
  // title does — the geometry both lists and the desktop app use.
  expect(rowInset("Local fork")).toBe(ROW_INSET + TOGGLE_WIDTH + TOGGLE_GAP);
  expect(rowInset("Remote fork")).toBe(ROW_INSET + TOGGLE_WIDTH + TOGGLE_GAP);
});

/**
 * A fork belongs to the machine that issued its conversation's id.
 *
 * A session id is unique per machine, not globally: two machines can each hold
 * a conversation called `m1`, and both can have a fork of it. The tree is built
 * one machine at a time for the same reason a row is addressed by
 * `(machine, id)` — building it over the merged rows as one list handed one
 * machine's fork to the other's conversation, and the fold follows: unfolding
 * the peer's conversation leaves this machine's shut, exactly as the merged
 * list's workspace headings keep one machine's fold off another's.
 */
test("a fork is not adopted by another machine's conversation with the same id", () => {
  renderMerged([
    forkRow("desk-a", "m1", "Local one", {}, 5),
    forkRow("desk-b", "m1", "Remote one", {}, 4),
    forkRow("desk-a", "m2", "Local fork", { parentSessionId: "m1" }, 3),
    forkRow("desk-b", "m2", "Remote fork", { parentSessionId: "m1" }, 2),
  ]);

  // Each machine's `m1` carries exactly its own fork.
  const rowFolds = (title: string) =>
    ["Plus", "Minus"].flatMap(name =>
      sessionBody(title).parent!.findAll(node => node.type === name));
  expect(rowFolds("Local one")).toHaveLength(1);
  expect(rowFolds("Remote one")).toHaveLength(1);
  expect(mergedTitles()).toEqual(["Local one", "Remote one"]);

  act(() => foldToggles()[1]!.props.onPress());
  expect(mergedTitles()).toEqual(["Local one", "Remote one", "Remote fork"]);
  act(() => foldToggles()[0]!.props.onPress());
  expect(mergedTitles()).toEqual(["Local one", "Local fork", "Remote one", "Remote fork"]);
});

/**
 * A fork follows its conversation into the section it was filed in.
 *
 * A pinned conversation is a shortcut promoted above the groups, and its forks
 * are part of it: filed by the fork's own fields they would sit under the
 * workspace heading, away from the `+` the reader just pressed, while the same
 * list on one machine shows them directly underneath. A fork is a
 * conversation's, so it takes that conversation's section — here and on the
 * desktop app alike.
 */
test("a fork stays beside a pinned conversation in the shortcut section", () => {
  renderMerged([
    forkRow("desk-a", "p1", "Pinned parent", { pinned: true }, 5),
    forkRow("desk-a", "p2", "Fork of pinned", { parentSessionId: "p1" }, 9),
    forkRow("desk-b", "q1", "Remote parent", {}, 4),
  ]);

  expect(mergedTitles()).toEqual(["Pinned parent", "Remote parent"]);
  act(() => button("sessions.expandChildren").props.onPress());
  expect(mergedTitles()).toEqual(["Pinned parent", "Fork of pinned", "Remote parent"]);
  expect(rowInset("Fork of pinned")).toBe(ROW_INSET + TOGGLE_WIDTH + TOGGLE_GAP);
});

/**
 * The archived shelf, drawn in place of the pages.
 *
 * The phone draws the shelf, opens a conversation from it, and offers the same
 * shelf item the desktop does — restore — plus the row's other commands. These
 * tests are about what follows from that: the shelf draws the other half of the
 * catalogue, grouped the same way the active pages group theirs, every row names
 * the machine that owns it, and a batch still has nothing to hold here.
 */
function renderArchived(sessions: RemoteSession[], workspaces: RemoteWorkspace[]): void {
  mockRemote.sessions = sessions;
  mockRemote.workspaces = workspaces;
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    archived: true,
    // The shelf's empty state is the *screen's*, because it is the screen that
    // knows which machines are answering and which ones' shelves cannot be read.
    // This stands in for that node.
    empty: createElement(Text, { testID: "shelf-empty" }, "shelf-empty"),
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));
}
const archivedHeadingNames = (): string[] =>
  tree.root.findByType(FlatList).props.data
    .filter((row: { kind: string }) => row.kind === "workspace")
    .map((row: { workspace: RemoteWorkspace }) => row.workspace.name);

/**
 * A folder the reader is looking at *on the shelf* offers restore, whether or
 * not the folder itself is the thing that was shelved.
 *
 * Shelving one conversation leaves its workspace in use (`archived: false`) and
 * yet draws that workspace as a heading here, because the conversation under it
 * is shelved. A menu built from the folder's own flag offered "archive" on a
 * row the reader could already see was on the shelf — an action that would have
 * shelved conversations already shelved. The desktop's shelf menu offers restore
 * for every folder entry for the same reason.
 */
test("a folder on the shelf offers restore even when only its conversation was shelved", () => {
  shelvingMachines = true;
  renderArchived(
    [{
      sessionId: "a1",
      threadId: "ta1",
      title: "Shelved",
      mode: "workspace",
      workspaceId: "w-live",
      workspaceName: "Live project",
      streaming: false,
      archived: true,
    }],
    // The folder itself was never shelved: only the conversation inside it was.
    [{ id: "w-live", name: "Live project", path: "/tmp/live", archived: false }],
  );

  act(() => button("sessions.workspaceActions:Live project").props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  const labels = menu.props.actions
    .map((item: { label: string }) => item.label);
  expect(labels).toContain("sessions.restore");
  expect(labels).not.toContain("sessions.archive");

  // And it acts: restoring the folder brings back everything the reader saw
  // under it, which is what the host's `restore_workspace` does.
  act(() => button("sessions.restore").props.onPress());
  act(() => menu.findByType(Modal).props.onDismiss());
  expect(activeCommands.restoreWorkspace).toHaveBeenCalledWith("w-live");
  shelvingMachines = false;
});

test("the shelf draws a shelved workspace with its conversations, then the loose ones", () => {
  renderArchived(
    [
      {
        sessionId: "in-shelf",
        threadId: "t1",
        title: "Inside the shelf",
        mode: "workspace",
        workspaceId: "w-shut",
        streaming: false,
        archived: true,
      },
      { sessionId: "loose", threadId: "t2", title: "On its own", streaming: false, archived: true },
      { sessionId: "active", threadId: "t3", title: "Still going", streaming: false },
    ],
    [{ id: "w-shut", name: "Shut project", path: "/tmp/shut", archived: true }],
  );
  expect(archivedHeadingNames()).toEqual(["Shut project"]);
  // The active conversation is the pages' — nothing on this shelf shows it.
  expect(mergedTitles()).toEqual(["Inside the shelf", "On its own"]);
});

/**
 * Deleting a shelved folder asks a different question than deleting an active
 * one, and says so.
 *
 * From a shelved folder the delete takes what the folder was hiding and keeps
 * only the conversations the reader never shelved — so the words may not call
 * them "archived", which is what the 115 build said about conversations nobody
 * had archived.
 */
test("a shelved workspace's delete confirmation is not the active one's", () => {
  renderArchived(
    [{
      sessionId: "in-shelf",
      threadId: "t1",
      title: "Inside the shelf",
      mode: "workspace",
      workspaceId: "w-shut",
      streaming: false,
      archived: true,
    }],
    [{ id: "w-shut", name: "Shut project", path: "/tmp/shut", archived: true }],
  );
  pressWorkspaceAction("Shut project", "sessions.deleteWorkspace");
  expect(dialogText()).toEqual(
    expect.arrayContaining(["sessions.deleteWorkspaceConfirmArchived:Shut project:1"]),
  );
  expect(dialogText()).not.toEqual(
    expect.arrayContaining(["sessions.deleteWorkspaceConfirm:Shut project"]),
  );
});

/**
 * A workspace that is in use but also on the shelf asks the shelf's question
 * when it is deleted from the shelf.
 *
 * This is the case the folder's own `archived` marker cannot answer: this
 * workspace is *not* archived (it is in use), it merely holds a conversation the
 * reader shelved — so reading `workspace.archived` picked the active list's
 * sentence and scope, and the shelf's delete took the conversations the
 * workspace list was still showing.
 */
test("a workspace in both lists deletes from the shelf when the shelf is showing", async () => {
  renderArchived(
    [{
      sessionId: "in-shelf",
      threadId: "t1",
      title: "Shelved one",
      mode: "workspace",
      workspaceId: "w-both",
      streaming: false,
      archived: true,
    }],
    // In use: no `archived` marker on the folder itself.
    [{ id: "w-both", name: "Both lists", path: "/tmp/both", archived: false }],
  );
  pressWorkspaceAction("Both lists", "sessions.deleteWorkspace");
  // The sentence is the shelf's, not the workspace list's.
  expect(dialogText()).toEqual(
    expect.arrayContaining(["sessions.deleteWorkspaceConfirmArchived:Both lists:1"]),
  );
  expect(dialogText()).not.toEqual(
    expect.arrayContaining(["sessions.deleteWorkspaceConfirm:Both lists"]),
  );
  const shelves = testCommandsFor(null);
  await act(async () => {
    confirmAlert();
  });
  // And the command names the shelf, so the host leaves the live half alone.
  expect(shelves!.deleteWorkspace).toHaveBeenCalledWith("w-both", "archived");
});

/**
 * The shelf's delete names the shelf, so it can only take what the shelf drew.
 *
 * The host applies the scope: a workspace in both lists loses one half or the
 * other depending on which click sent the command, and sending "active" from the
 * shelf deleted the conversations the workspace list was still showing.
 */
test("deleting from the shelf asks the desktop for the shelf's half", async () => {
  renderArchived(
    [{
      sessionId: "in-shelf",
      threadId: "t1",
      title: "Inside the shelf",
      mode: "workspace",
      workspaceId: "w-shut",
      streaming: false,
      archived: true,
    }],
    [{ id: "w-shut", name: "Shut project", path: "/tmp/shut", archived: true }],
  );
  pressWorkspaceAction("Shut project", "sessions.deleteWorkspace");
  // The shelf's own commands are reached through the screen's provider; the
  // delete has to name the shelf, or the host takes the conversations the
  // workspace list is still showing.
  const shelves = testCommandsFor(null);
  await act(async () => {
    confirmAlert();
  });
  expect(shelves!.deleteWorkspace).toHaveBeenCalledWith("w-shut", "archived");
});

test("the shelf's row opens on tap and offers its own actions menu", () => {  onMenu.mockClear();
  mockRemote.selectSession.mockClear();
  renderArchived(
    [{ sessionId: "a1", threadId: "ta1", title: "Shelved", streaming: false, archived: true }],
    [],
  );
  // A shelved conversation is still a conversation: its menu is the way to the
  // restore the desktop now answers, and the sheet itself decides which items
  // the owning machine can take.
  const actions = tree.root.findAll(node =>
    node.props.accessibilityLabel === "sessions.actions:Shelved");
  expect(actions.length).toBeGreaterThan(0);
  act(() => actions[0]!.props.onPress());
  expect(onMenu).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "a1" }), null);
  act(() => sessionBody("Shelved").props.onPress());
  expect(mockRemote.selectSession).toHaveBeenCalledWith("a1");
});

test("the shelf draws every shown machine's archived rows, each with its machine", () => {
  mockRemote.sessions = [];
  mockRemote.workspaces = [];
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    archived: true,
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    archivedCatalogs: [
      {
        desktopId: "desk-a",
        sessions: [{ sessionId: "a1", threadId: "ta1", title: "A shelved", streaming: false, archived: true }],
        workspaces: [],
      },
      {
        desktopId: "desk-b",
        sessions: [{
          sessionId: "b1",
          threadId: "tb1",
          title: "B shelved",
          mode: "workspace",
          workspaceId: "w-b",
          workspaceName: "B project",
          streaming: false,
          archived: true,
        }],
        // This machine's workspace list has not been read; the heading is
        // derived from the conversation that names it.
        workspaces: [],
      },
    ],
  })));
  const rows = tree.root.findByType(FlatList).props.data;
  // The open connection's catalogue is empty, so anything drawn here came from
  // another machine — which is what the shelf used to omit.
  expect(rows.filter((row: { kind: string }) => row.kind === "session")
    .map((row: { session: { title: string } }) => row.session.title))
    .toEqual(["A shelved", "B shelved"]);
  const heading = rows.find((row: { kind: string }) => row.kind === "workspace");
  expect(heading.workspace.name).toBe("B project");
  // Every row names its machine: the glyph and the restore both read it.
  expect(heading.desktopId).toBe("desk-b");
  expect(rows.find((row: { session?: { title: string } }) => row.session?.title === "B shelved").desktopId)
    .toBe("desk-b");
});

test("a batch cannot be entered from the shelf, and its tabs are replaced by a caption", () => {
  renderArchived(
    [{ sessionId: "a1", threadId: "ta1", title: "Shelved", streaming: false, archived: true }],
    [],
  );
  // No batch entry at all: every row here would be refused by it.
  expect(tree.root.findAll(node =>
    node.props.accessibilityLabel === "sessions.selectVisible")).toHaveLength(0);
  // The tab row would invite a swipe between a shelf and the pages it replaced.
  expect(pageTabs()).toHaveLength(0);
  expect(tree.root.findAll(node =>
    typeof node.props.children === "string" && node.props.children === "sessions.archived")
    .length).toBeGreaterThan(0);
});

test("the shelf's search keeps matching conversations and drops empty shelves", () => {
  renderArchived(
    [
      {
        sessionId: "keep",
        threadId: "t1",
        title: "Quarterly plan",
        mode: "workspace",
        workspaceId: "w-1",
        streaming: false,
        archived: true,
      },
      {
        sessionId: "drop",
        threadId: "t2",
        title: "Something else",
        mode: "workspace",
        workspaceId: "w-1",
        streaming: false,
        archived: true,
      },
    ],
    [{ id: "w-1", name: "Project", path: "/tmp/p", archived: true }],
  );
  enterSearch();
  act(() => tree.root.findByType(TextInput).props.onChangeText("quarterly"));
  expect(mergedTitles()).toEqual(["Quarterly plan"]);
  expect(archivedHeadingNames()).toEqual(["Project"]);
  act(() => tree.root.findByType(TextInput).props.onChangeText("nothing matches this"));
  expect(mergedTitles()).toEqual([]);
  expect(archivedHeadingNames()).toEqual([]);
});

test("an empty shelf draws the screen's own empty state, not a caption of its own", () => {
  renderArchived([], []);
  // The screen is the half that knows why the shelf is empty — nothing archived
  // on the machines that answered, or a machine whose shelf cannot be read — so
  // the list passes its node through instead of wording the state itself.
  // `findAll` sees the element and the host it renders as, so the count is not
  // the point — that the screen's node is the one on the shelf is.
  expect(tree.root.findAll(node => node.props.testID === "shelf-empty")).not.toHaveLength(0);
  // And nothing else is offered under it: the recency page's window used to
  // reach this footer, drawing "show N more" under a shelf with no rows.
  expect(tree.root.findAll(node => node.props.accessibilityLabel === "sessions.showMore"))
    .toHaveLength(0);
});

test("the shelf's way back is a control of its own", () => {
  renderArchived([], []);
  onExitArchived.mockClear();
  act(() => button("sessions.archivedBack").props.onPress());
  expect(onExitArchived).toHaveBeenCalledTimes(1);
  // Leaving the shelf is not a page change: the tabs it replaced are back
  // afterwards, and this control never stands in for them.
  expect(onTabChange).not.toHaveBeenCalled();
});

/**
 * The shelf's restore is a control on the row, not a hidden menu item.
 *
 * Restoring is what the page is for, so a reader looking at a shelved
 * conversation should not have to discover that its way back lives behind the
 * ⋯ beside it. Both kinds of shelved row carry it — a conversation and a
 * workspace — and each is addressed to the machine that owns the row.
 */
test("the shelf restores a shelved conversation and workspace from its own rows", async () => {
  shelvingMachines = true;
  renderArchived(
    [
      {
        sessionId: "in-shelf",
        threadId: "t1",
        title: "Inside the shelf",
        mode: "workspace",
        workspaceId: "w-shut",
        streaming: false,
        archived: true,
      },
    ],
    [{ id: "w-shut", name: "Shut project", path: "/tmp/p", archived: true }],
  );

  // The heading first, then its conversation: two rows, one control each.
  const restores = tree.root.findAll(
    node => node.props.accessibilityLabel === "sessions.restore" && node.props.onPress,
  );
  expect(restores).toHaveLength(2);

  await act(async () => restores[0]!.props.onPress());
  expect(activeCommands.restoreWorkspace).toHaveBeenCalledWith("w-shut");

  await act(async () => restores[1]!.props.onPress());
  expect(activeCommands.restoreSession).toHaveBeenCalledWith("in-shelf", "t1");
});

/** A host that predates the commands gets no control it would refuse. */
test("the shelf offers no restore where the machine never declared it", () => {
  renderArchived(
    [{ sessionId: "in-shelf", threadId: "t1", title: "Shelved", streaming: false, archived: true }],
    [],
  );
  expect(tree.root.findAll(
    node => node.props.accessibilityLabel === "sessions.restore" && node.props.onPress,
  )).toHaveLength(0);
});

test("the shelf holds ten conversations until the footer is asked for more", () => {
  renderArchived(
    Array.from({ length: 12 }, (_, index) => ({
      sessionId: `s${index}`,
      threadId: `t${index}`,
      title: `Shelved ${index}`,
      streaming: false,
      archived: true,
    })),
    [],
  );
  expect(mergedTitles()).toHaveLength(10);
  act(() => button("sessions.showMore").props.onPress());
  expect(mergedTitles()).toHaveLength(12);
});

/**
 * A shelved fork opens under the conversation it came from.
 *
 * Reported from the phone (2026-11-19): fork a conversation, archive the parent,
 * follow the archive entry, tap the parent — the `+`/`−` flipped and the fork
 * never appeared. The screen draws the shelf from `archivedCatalogs` (one
 * catalogue per answering machine), so every row carries a machine-stamped key
 * and its `foldId` is that key; the tree looked the fold up by the bare session
 * id instead, so the toggle and the shelf never agreed on what "open" meant.
 * `renderArchived` alone cannot catch this — it draws the single-machine
 * fallback, whose keys have no machine in them.
 */
test("a shelved fork opens under its parent on the shelf the screen draws", () => {
  act(() => tree.update(createElement(SessionList, {
    tab: "chat",
    archived: true,
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
    activeDesktopId: "desk-a",
    archivedCatalogs: [{
      desktopId: "desk-a",
      sessions: [
        {
          sessionId: "shelf-parent",
          threadId: "tp",
          title: "Shelved parent",
          streaming: false,
          archived: true,
        },
        {
          sessionId: "shelf-fork",
          threadId: "tf",
          title: "Shelved fork",
          streaming: false,
          archived: true,
          parentSessionId: "shelf-parent",
        },
      ],
      workspaces: [],
    }],
  })));

  // The fold starts closed: the parent is drawn, its fork is not.
  expect(mergedTitles()).toEqual(["Shelved parent"]);
  act(() => button("sessions.expandChildren").props.onPress());
  expect(mergedTitles()).toEqual(["Shelved parent", "Shelved fork"]);
});

/**
 * "This one is waiting on your answer."
 *
 * A finished reply that closed with a `futureos-choice` card leaves the
 * conversation at rest with a question in it, which the row marks with the card
 * glyph. It takes the indicator's slot from the unread dot: both say "this
 * finished while you were away", and only the card says something is owed. The
 * mark reads the run's own field (`offersChoice`), so it is absent the moment a
 * follow-up turn replaces that run.
 */
test("a finished reply that offered a choice marks its row", () => {
  mockRemote.sessions = [
    {
      sessionId: "asks",
      threadId: "t1",
      title: "Asks",
      streaming: false,
      status: "completed",
      offersChoice: true,
    },
    { sessionId: "prose", threadId: "t2", title: "Prose", streaming: false, status: "completed" },
  ];
  act(() => tree.update(createElement(SessionList, {
    tab: "recent",
    empty: null,
    onMenu,
    onTabChange,
    onExitArchived: onExitArchived,
    commandsFor: testCommandsFor,
    ref: listRef,
  })));

  // Host nodes only: the mocked `View` and the host view it draws both carry
  // the prop (the same trap the section captions' assertion documents).
  const choiceMarks = (title: string) => sessionBody(title).findAll(
    node => typeof node.type === "string"
      && node.props.accessibilityLabel === "sessions.pendingChoice",
  );
  const mark = choiceMarks("Asks");
  expect(mark).toHaveLength(1);
  // The glyph itself, so the assertion is about the card's own icon rather than
  // any named view. Matched by the mock's type name (`String(...)`, because a
  // mocked component's type is a string while a real one's is a component).
  expect(mark[0]!.findAll(node => String(node.type) === "ListChecks")).toHaveLength(1);
  // Nothing was offered, so the row carries no such mark.
  expect(choiceMarks("Prose")).toHaveLength(0);
});

// ── batch archiving and restore refusals ────────────────────────────────────
async function renderChat(sessions: RemoteSession[], workspaces: RemoteWorkspace[] = []): Promise<void> {
  mockRemote.sessions = sessions;
  mockRemote.workspaces = workspaces;
  act(() => {
    tree.update(createElement(SessionList, {
      tab: "chat",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    }));
  });
  await act(async () => { await Promise.resolve(); });
}
/** The workspace menu's archive entry, on the machine that answered it. */
function renderWorkspace(sessions: RemoteSession[]): void {
  mockRemote.workspaces = [{ id: "w1", name: "Project", path: "/tmp/project" }];
  mockRemote.sessions = sessions;
  act(() => {
    tree.update(createElement(SessionList, {
      tab: "workspace",
      empty: null,
      onMenu,
      onTabChange,
      onExitArchived: onExitArchived,
      commandsFor: testCommandsFor,
      ref: listRef,
    }));
  });
}
/** The app dialog's affirmative button, whatever its variant. */
function confirmLastAlertButton(): void {
  const modal = tree.root.findAllByType(Modal).find(node => node.props.visible)!;
  act(() => modal.findAllByType(Button).at(-1)!.props.onPress());
  act(() => modal.props.onDismiss());
}

test("a batch archive sends one archive per conversation and exits selection", async () => {
  shelvingMachines = true;
  await renderChat([
    { sessionId: "s1", threadId: "t1", title: "First", streaming: false },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
  ]);
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  expect(button("sessions.archiveSelected").props.disabled).toBe(false);

  await act(async () => {
    button("sessions.archiveSelected").props.onPress();
    await Promise.resolve();
    await Promise.resolve();
  });

  expect(activeCommands.archiveSession.mock.calls).toEqual([["s1", "t1"], ["s2", "t2"]]);
  expect(activeCommands.abortSession).not.toHaveBeenCalled();
  expect(pageTabs()).toHaveLength(3);
});

test("a batch archive asks once about running conversations and keeps failures selected", async () => {
  shelvingMachines = true;
  await renderChat([
    { sessionId: "s1", threadId: "t1", title: "First", streaming: true },
    { sessionId: "s2", threadId: "t2", title: "Second", streaming: false },
  ]);
  activeCommands.archiveSession.mockImplementation(async (id: string) => {
    if (id === "s2") throw new Error("still_running");
  });
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());

  act(() => button("sessions.archiveSelected").props.onPress());
  // Nothing is stopped before the reader answers, and the prompt counts only
  // the conversations that actually run.
  expect(activeCommands.abortSession).not.toHaveBeenCalled();
  expect(dialogText()).toEqual(expect.arrayContaining([
    "sessions.archiveSelectedRunningTitle",
    "sessions.archiveSelectedRunningConfirm:1",
  ]));

  jest.useFakeTimers();
  try {
    await act(async () => {
      confirmLastAlertButton();
      // Advance through the retry window, including each rejection's continuation.
      await jest.advanceTimersByTimeAsync(3_000);
    });
  } finally {
    jest.useRealTimers();
  }

  expect(activeCommands.abortSession).toHaveBeenCalledWith("s1");
  expect(activeCommands.archiveSession).toHaveBeenCalledWith("s1", "t1");
  // The refused conversation stays ticked for a retry; the archived one leaves.
  expect(button("First").props.accessibilityState.checked).toBe(false);
  expect(button("Second").props.accessibilityState.checked).toBe(true);
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archivePartialFailure:1"]));
  expect(pageTabs()).toHaveLength(0);
});

test("a machine that cannot archive keeps its rows selected for retry", async () => {
  shelvingMachines = true;
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);
  enterSelection();
  act(() => button("sessions.selectVisible").props.onPress());
  unreachableMachines.add("desk-b");
  renderMerged([
    mergedRow("desk-a", "a1", "Local plan"),
    mergedRow("desk-b", "b1", "Remote review", { workspaceId: "w9", workspaceName: "Review" }),
  ]);

  await act(async () => {
    button("sessions.archiveSelected").props.onPress();
    await Promise.resolve();
    await Promise.resolve();
  });

  expect(activeCommands.archiveSession).toHaveBeenCalledWith("a1", "t-a1");
  expect(peerCommands.archiveSession).not.toHaveBeenCalled();
  expect(tree.root.findAll(node => node.props.children === "sessions.selectedCount:1").length).toBeGreaterThan(0);
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archivePartialFailure:1"]));
  unreachableMachines.clear();
});

test("a refused restore of a shelved conversation says it is still on the shelf", async () => {
  shelvingMachines = true;
  activeCommands.restoreSession.mockRejectedValueOnce(new Error("tree_running"));
  renderArchived([{
    sessionId: "a1",
    threadId: "ta1",
    title: "Shelved",
    streaming: false,
    archived: true,
  }], []);

  act(() => button("sessions.restore").props.onPress());
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  expect(activeCommands.restoreSession).toHaveBeenCalledWith("a1", "ta1");
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archiveFailed"]));
});

test("a refused restore of a shelved folder reports the same failure", async () => {
  shelvingMachines = true;
  activeCommands.restoreWorkspace.mockRejectedValueOnce(new Error("tree_running"));
  // The folder itself was shelved, so its own restore control is the one on the
  // heading (the sheet's restore is for a folder whose conversation was shelved).
  renderArchived(
    [{
      sessionId: "a1",
      threadId: "ta1",
      title: "Inside",
      mode: "workspace",
      workspaceId: "w-fold",
      workspaceName: "Shelved project",
      streaming: false,
      archived: true,
    }],
    [{ id: "w-fold", name: "Shelved project", path: "/tmp/fold", archived: true }],
  );

  act(() => button("sessions.restore").props.onPress());
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  expect(activeCommands.restoreWorkspace).toHaveBeenCalledWith("w-fold");
  expect(activeCommands.restoreSession).not.toHaveBeenCalled();
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archiveFailed"]));
});

test("a shelved conversation's folder reports a refused menu restore", async () => {
  shelvingMachines = true;
  activeCommands.restoreWorkspace.mockRejectedValueOnce(new Error("tree_running"));
  // Only the conversation was shelved; the folder is still in use, so its
  // restore lives in the heading's sheet.
  renderArchived(
    [{
      sessionId: "a1",
      threadId: "ta1",
      title: "Shelved",
      mode: "workspace",
      workspaceId: "w-live",
      workspaceName: "Live project",
      streaming: false,
      archived: true,
    }],
    [{ id: "w-live", name: "Live project", path: "/tmp/live", archived: false }],
  );

  act(() => button("sessions.workspaceActions:Live project").props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  act(() => button("sessions.restore").props.onPress());
  act(() => menu.findByType(Modal).props.onDismiss());
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  expect(activeCommands.restoreWorkspace).toHaveBeenCalledWith("w-live");
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archiveFailed"]));
});

test("the workspace menu archives a quiet folder without a prompt", async () => {
  shelvingMachines = true;
  activeCommands.archiveWorkspace.mockRejectedValueOnce(new Error("offline"));
  renderWorkspace([{ sessionId: "w1a", threadId: "tw1", title: "Plan", mode: "workspace", workspaceId: "w1", streaming: false }]);
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  expect(menu.props.actions.map((action: { label: string }) => action.label)).toContain("sessions.archive");
  act(() => button("sessions.archive").props.onPress());
  act(() => menu.findByType(Modal).props.onDismiss());
  await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  expect(activeCommands.archiveWorkspace).toHaveBeenCalledWith("w1");
  // A refusal is reported: a quiet folder's archive runs without a prompt, so
  // the dialog is the only thing that could say it did not happen.
  expect(dialogText()).toEqual(expect.arrayContaining(["common.error", "sessions.archiveFailed"]));
});

test("the workspace menu counts the conversations an archive would stop", async () => {
  shelvingMachines = true;
  renderWorkspace([
    { sessionId: "w1a", threadId: "tw1", title: "Plan", mode: "workspace", workspaceId: "w1", streaming: true },
    { sessionId: "w1b", threadId: "tw2", title: "Follow-up", mode: "workspace", workspaceId: "w1", streaming: false },
  ]);
  act(() => button("sessions.workspaceActions:Project").props.onPress());
  const menu = tree.root.findByType(ActionMenu);
  act(() => button("sessions.archive").props.onPress());
  act(() => menu.findByType(Modal).props.onDismiss());
  expect(activeCommands.archiveWorkspace).not.toHaveBeenCalled();
  expect(dialogText()).toEqual(expect.arrayContaining([
    "sessions.archiveWorkspaceRunningTitle",
    "sessions.archiveWorkspaceRunningConfirm:1",
  ]));

  await act(async () => {
    confirmLastAlertButton();
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(activeCommands.abortSession).toHaveBeenCalledWith("w1a");
  expect(activeCommands.archiveWorkspace).toHaveBeenCalledWith("w1");
});
