import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { prepareTaskNotifications } from "../../notifications/taskNotifications";
import { DesktopScope, RemoteProvider, useRemote, useRemoteControls, type RemoteControls } from "../RemoteContext";
import { claimPairingCode, serverRevoke } from "../pairing";
import { mergeSessions } from "../mergeSessions";
import { clearCredentials, loadCredentials, loadPairedDesktops, labelDesktop, savePendingRevoke, setActiveDesktop } from "../storage";
import { currentAppAlert, finishAppAlert } from "../../components/appAlerts";
import type { DownloadInfo, HistoryAttachment, Presence, RemoteCredentials, RemoteSession } from "../types";

/**
 * The app's remote surface over several paired desktops.
 *
 * These are the tests that hold the point of the design: every paired desktop
 * keeps its own runtime — its own connection, catalogue and open conversation —
 * so moving between machines is a change of what the screens read rather than a
 * reconnection. The sub-hooks are real here; only the transport and the
 * credential store are stand-ins, because what is being asserted is what the
 * app does with several machines at once, not what any one hook does alone.
 */

jest.mock("../storage", () => ({
  __esModule: true,
  clearCredentials: jest.fn(async () => {}),
  clearPendingRevoke: jest.fn(async () => {}),
  labelDesktop: jest.fn(async () => {}),
  loadActiveDesktopId: jest.fn(async () => "desktop_1"),
  loadCredentials: jest.fn(async () => null),
  loadDeviceId: jest.fn(async () => "device"),
  loadLastModel: jest.fn(async () => null),
  loadLastThinking: jest.fn(async () => null),
  loadPairedDesktops: jest.fn(async () => []),
  loadPendingRevoke: jest.fn(async () => null),
  renameDesktop: jest.fn(async () => {}),
  saveCredentials: jest.fn(async () => {}),
  saveDeviceId: jest.fn(async () => {}),
  saveLastModel: jest.fn(async () => {}),
  saveLastThinking: jest.fn(async () => {}),
  savePendingRevoke: jest.fn(async () => {}),
  setActiveDesktop: jest.fn(async () => {}),
}));

jest.mock("../pairing", () => ({
  __esModule: true,
  attemptPendingRevoke: jest.fn(async () => {}),
  claimPairingCode: jest.fn(async () => null),
  ensureFreshCredentials: jest.fn(async (credentials: unknown) => credentials),
  refreshCredentials: jest.fn(async (credentials: unknown) => credentials),
  serverRevoke: jest.fn(async () => {}),
}));

jest.mock("../pendingPromptStorage", () => ({
  __esModule: true,
  clearPendingPrompt: jest.fn(async () => {}),
  discardPendingPrompt: jest.fn(async () => {}),
  loadPendingPrompt: jest.fn(async () => null),
  savePendingPrompt: jest.fn(async () => {}),
}));

jest.mock("../pendingContinuationStorage", () => ({
  __esModule: true,
  clearPendingContinuation: jest.fn(async () => {}),
  discardPendingContinuation: jest.fn(async () => {}),
  loadPendingContinuation: jest.fn(async () => null),
  savePendingContinuation: jest.fn(async () => {}),
}));

jest.mock("../../notifications/taskNotifications", () => ({
  __esModule: true,
  notifyTaskFinished: jest.fn(),
  prepareTaskNotifications: jest.fn(async () => {}),
}));

// File transfer pulls in the native image/crypto chain, which has nothing to do
// with what this suite is about: what the app does with several machines at once.
jest.mock("../files", () => ({
  __esModule: true,
  cachedPreviewForAttachment: jest.fn(() => null),
  downloadPrepared: jest.fn(),
  prepareDownload: jest.fn(),
  rememberPreparedPreview: jest.fn(),
  uploadAttachments: jest.fn(async () => []),
  TransferCancelledError: class TransferCancelledError extends Error {},
}));

jest.mock("expo-network", () => ({
  __esModule: true,
  NetworkStateType: { NONE: "NONE", UNKNOWN: "UNKNOWN", WIFI: "WIFI", CELLULAR: "CELLULAR", OTHER: "OTHER" },
  getNetworkStateAsync: jest.fn(async () => ({
    type: "WIFI", isConnected: true, isInternetReachable: true,
  })),
  addNetworkStateListener: jest.fn(() => ({ remove: jest.fn() })),
}));

// SDK 58 localization initializes Expo's native runtime. This provider suite
// supplies the device locale alongside its network and React Native stand-ins.
jest.mock("expo-localization", () => ({ getLocales: () => [{ languageCode: "en" }] }));

jest.mock("react-native", () => ({
  __esModule: true,
  AppState: {
    currentState: "active",
    addEventListener: jest.fn(() => ({ remove: jest.fn() })),
  },
  Platform: {
    OS: "ios",
    select: (specifics: Record<string, unknown>) =>
      specifics?.ios ?? specifics?.native ?? specifics?.default,
  },
  TurboModuleRegistry: {
    get: () => null,
    getEnforcing: () => {
      throw new Error("native module not found");
    },
  },
  NativeEventEmitter: class {},
}));

interface RequestRecord {
  command: { type: string; sessionId?: string };
  sessionId?: string;
  constructor: string;
}

interface MockClient {
  credentials: RemoteCredentials;
  callbacks: Record<string, (...args: never[]) => unknown>;
  requests: RequestRecord[];
  open: jest.Mock;
  close: jest.Mock;
  shutdown: jest.Mock;
  waitTasks: jest.Mock;
  setAppActive: jest.Mock;
  setVisibleSession: jest.Mock;
  recoverNow: jest.Mock;
  request: jest.Mock;
  requestRetry: jest.Mock;
}

const mockClients: MockClient[] = [];

/**
 * Desktops whose socket is opened but never reaches `ready`.
 *
 * The launch case of an ended pairing: the stored credential is already dead,
 * so the very first handshake is refused and the machine never answers in this
 * app run at all (see the pairing-ended tests).
 */
const mockNeverReady = new Set<string>();

/** What a desktop answers with; the catalogue the merged list renders. */
const mockCatalogsByDesktop: Record<string, RemoteSession[]> = {
  desktop_1: [{ sessionId: "a-1", threadId: "t-a-1", title: "A one", streaming: false }],
  desktop_2: [{ sessionId: "b-1", threadId: "t-b-1", title: "B one", streaming: false }],
};

function mockReplyFor(desktopId: string, command: { type: string }): Record<string, unknown> {
  switch (command.type) {
    case "list_sessions":
      return { sessions: mockCatalogsByDesktop[desktopId] ?? [] };
    case "list_models":
      return { models: [] };
    case "list_workspaces":
      return { workspaces: [] };
    case "get_state":
      return {};
    case "takeover":
      // The machine moves control synchronously and says so in the answer; its
      // next heartbeat is what repeats the fact later (presence tick).
      return { control: "active", changed: true };
    default:
      return {};
  }
}

jest.mock("../client", () => {
  class MockRemoteClient {
    credentials: RemoteCredentials;
    callbacks: Record<string, (...args: never[]) => unknown>;
    requests: RequestRecord[] = [];
    open = jest.fn(async () => {
      // The host pushes a catalogue snapshot as part of the handshake, which is
      // what the phone renders before any explicit read.
      if (mockNeverReady.has(this.credentials.expectedDesktopId)) return;
      this.callbacks.onSessions?.(
        (mockCatalogsByDesktop[this.credentials.expectedDesktopId] ?? []) as never,
      );
      this.callbacks.onConnectionState?.("ready" as never);
      // …and a successful connect is also what has the client read the rest of
      // its own catalogue (see `RemoteClient.connectSocket`), so a machine
      // nobody is reading has its workspaces, models and settings in hand too.
      this.callbacks.onReconnected?.();
    });
    close = jest.fn(async (_reason?: string) => {});
    shutdown = jest.fn(async (_budget: number, reason?: string) => {
      await this.close(reason);
      return { complete: true, pendingTasks: [] };
    });
    waitTasks = jest.fn(async () => ({ complete: true, pendingTasks: [] }));
    setAppActive = jest.fn();
    setVisibleSession = jest.fn();
    recoverNow = jest.fn(async () => {});
    request = jest.fn(async (command: { type: string }, sessionId?: string) => {
      const desktopId = this.credentials.expectedDesktopId;
      this.requests.push({ command, sessionId, constructor: desktopId });
      return { success: true, data: mockReplyFor(desktopId, command) };
    });
    requestRetry = jest.fn(async (command: { type: string }, sessionId?: string) => {
      const desktopId = this.credentials.expectedDesktopId;
      this.requests.push({ command, sessionId, constructor: desktopId });
      return { success: true, data: mockReplyFor(desktopId, command) };
    });
    get accessIdentity(): string {
      return `identity:${this.credentials.expectedDesktopId}`;
    }
    constructor(credentials: RemoteCredentials, callbacks: Record<string, (...args: never[]) => unknown>) {
      this.credentials = credentials;
      this.callbacks = callbacks;
      mockClients.push(this as unknown as MockClient);
    }
  }
  return { RemoteClient: MockRemoteClient };
});

type Consumer = ReturnType<typeof useRemote> & { streaming: boolean };

function credentialsFor(desktopId: string): RemoteCredentials {
  return {
    pairId: `pair-${desktopId}`,
    deviceId: "device",
    seed: "",
    userJwt: "",
    refreshToken: "",
    natsWsUrl: "wss://nats.test",
    tokenUrl: "https://example.test/auth/token",
    expectedDesktopId: desktopId,
    expectedDesktopPublicKey: "",
  } as RemoteCredentials;
}

function onlinePresence(desktopId: string): Presence {
  return {
    online: true,
    agentAvailable: true,
    pairId: `pair-${desktopId}`,
    bridgeInstanceId: "bridge",
    lastHeartbeatTs: Date.now() / 1000,
  } as Presence;
}

describe("RemoteProvider over several desktops", () => {
  let renderer: ReactTestRenderer | null;
  let remote: Consumer;

  function Consumer(): null {
    remote = useRemote() as unknown as Consumer;
    return null;
  }

  async function mount(): Promise<void> {
    await act(async () => {
      renderer = create(createElement(RemoteProvider, null, createElement(Consumer)));
    });
  }

  async function settle(): Promise<void> {
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
  }

  function clientFor(desktopId: string): MockClient {
    const client = [...mockClients].reverse().find(
      (candidate) => candidate.credentials.expectedDesktopId === desktopId);
    if (!client) throw new Error(`no client for ${desktopId}`);
    return client;
  }

  function clientsFor(desktopId: string): MockClient[] {
    return mockClients.filter((candidate) => candidate.credentials.expectedDesktopId === desktopId);
  }

  /** The commands one machine's client was asked to run. */
  function commandsFor(desktopId: string): string[] {
    return clientFor(desktopId).requests.map((record) => record.command.type);
  }

  beforeEach(() => {
    jest.clearAllMocks();
    mockClients.length = 0;
    jest.mocked(loadPairedDesktops).mockResolvedValue([
      { desktopId: "desktop_1", pairId: "pair-desktop_1", name: "Studio" },
      { desktopId: "desktop_2", pairId: "pair-desktop_2", name: "Office" },
    ]);
    jest.mocked(loadCredentials).mockImplementation(async (desktopId?: string) =>
      desktopId ? credentialsFor(desktopId) : credentialsFor("desktop_1"));
    remote = undefined as unknown as Consumer;
    renderer = null;
  });

  afterEach(async () => {
    if (renderer) {
      await act(async () => { renderer!.unmount(); });
      renderer = null;
    }
  });

  test("every paired desktop holds its own live runtime, the open one included", async () => {
    await mount();
    await settle();
    // Two desktops, two connections. The open machine is not a special case
    // any more: it is the one whose runtime the screens read, not the only one
    // that exists.
    expect(clientsFor("desktop_1")).toHaveLength(1);
    expect(clientsFor("desktop_2")).toHaveLength(1);
    expect(clientFor("desktop_1").open).toHaveBeenCalled();
    expect(clientFor("desktop_2").open).toHaveBeenCalled();
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
    expect(remote.phase).toBe("ready");
  });

  test("the Apps entry follows either desktop's capabilities without fetching its catalogue", async () => {
    await mount();
    await settle();
    expect(remote.catalogs.appsAvailable).toBe(false);
    for (const id of ["desktop_2", "desktop_1"]) {
      const client = clientFor(id);
      act(() => { client.callbacks.onFeatures!(["apps_v1"] as never); });
      expect(remote.catalogs.appsAvailable).toBe(true);
      act(() => { client.callbacks.onFeatures!([] as never); });
      expect(remote.catalogs.appsAvailable).toBe(false);
      expect(commandsFor(id)).not.toContain("list_apps");
    }
  });

  test("selecting another desktop reconnects nothing", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");

    await act(async () => { await remote.switchDesktop("desktop_2"); });
    await settle();

    // The whole point: no socket is rebuilt, so the conversation the user asked
    // for appears as fast as one on the machine already being read.
    expect(studio.close).not.toHaveBeenCalled();
    expect(office.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_1")).toHaveLength(1);
    expect(clientsFor("desktop_2")).toHaveLength(1);
    expect(office.open).toHaveBeenCalledTimes(1);
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_2");
    expect(remote.phase).toBe("ready");

    // And back again, with the same two sockets.
    await act(async () => { await remote.switchDesktop("desktop_1"); });
    await settle();
    expect(studio.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_1")).toHaveLength(1);
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
  });

  test("a conversation on another desktop is read from that desktop", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    studio.requests.length = 0;
    office.requests.length = 0;

    await act(async () => { await remote.openSessionOnDesktop("desktop_2", "b-1"); });
    await settle();

    expect(remote.credentials?.expectedDesktopId).toBe("desktop_2");
    expect(remote.selectedSessionId).toBe("b-1");
    // The conversation is read down its own machine's connection; the machine
    // that was open a moment ago is not addressed with an id it never had.
    expect(office.requests.some((record) => record.command.sessionId === "b-1")).toBe(true);
    expect(studio.requests.some((record) => record.command.sessionId === "b-1")).toBe(false);
    expect(studio.close).not.toHaveBeenCalled();
  });

  describe("guarded Council conversations", () => {
    const guard = { pairId: "pair-desktop_2", current: () => true };
    const open = () => remote.openSessionOnDesktop("desktop_2", "b-1", guard);
    beforeEach(async () => {
      await mount();
      act(() => { clientFor("desktop_2").callbacks.onPresence!(onlinePresence("desktop_2") as never); });
    });

    test("an old host without an explicit control field can open the owned session", async () => {
      await act(open);
      expect(remote.activeDesktopId).toBe("desktop_2");
      expect(remote.selectedSessionId).toBe("b-1");
    });

    test("an expired visit, stale pairing or missing owner never starts a switch", async () => {
      for (const [id, check] of [
        ["desktop_2", { ...guard, current: () => false }],
        ["desktop_2", { ...guard, pairId: "expired" }],
        ["", { ...guard, pairId: "pair-desktop_1" }],
      ] as const) {
        await expect(remote.openSessionOnDesktop(id, "b-1", check)).rejects.toThrow("desktop_unavailable");
      }
      expect(setActiveDesktop).not.toHaveBeenCalled();
      expect(remote.selectedSessionId).toBe("");
    });

    test("a stale pairing cannot supersede a valid visit", async () => {
      await act(async () => {
        const pending = open();
        await expect(remote.openSessionOnDesktop("desktop_2", "stale", { ...guard, pairId: "replaced" }))
          .rejects.toThrow("desktop_unavailable");
        await pending;
      });
      expect(remote.activeDesktopId).toBe("desktop_2");
      expect(remote.selectedSessionId).toBe("b-1");
    });

    test("cancellation at the runtime await prevents even the desktop switch", async () => {
      let current = true;
      const pending = remote.openSessionOnDesktop("desktop_2", "b-1", { ...guard, current: () => current });
      current = false;
      await expect(pending).rejects.toThrow("desktop_unavailable");
      expect(setActiveDesktop).not.toHaveBeenCalled();
    });

    test.each([false, true])("cancellation during history closes only the owned selection (reopened: %s)", async reopened => {
      await act(() => remote.switchDesktop("desktop_2"));
      let release!: () => void;
      clientFor("desktop_2").requestRetry.mockImplementationOnce(() => new Promise(done => {
        release = () => done({ success: true, data: {} });
      }));
      let current = true;
      const pending = remote.openSessionOnDesktop("desktop_2", "b-1", { ...guard, current: () => current });
      await settle();
      expect(remote.selectedSessionId).toBe("b-1");
      current = false;
      if (reopened) await act(() => remote.openSessionOnDesktop("desktop_2", "b-1"));
      await act(async () => {
        release();
        await expect(pending).rejects.toThrow("desktop_unavailable");
      });
      expect(remote.selectedSessionId).toBe(reopened ? "b-1" : "");
    });

    test.each(["cancel", "standby", "replace", "notification", "same desktop", "reconnect"])(
      "%s during storage cannot select the old source or displace a newer conversation", async reason => {
        const office = clientFor("desktop_2");
        let release!: () => void;
        jest.mocked(setActiveDesktop).mockImplementationOnce(() => new Promise<void>(done => { release = done; }));
        let current = true;
        const pending = remote.openSessionOnDesktop("desktop_2", "b-1", { ...guard, current: () => current });
        await settle();
        expect(setActiveDesktop).toHaveBeenCalledWith("desktop_2");
        if (reason === "cancel") current = false;
        if (reason === "standby") act(() => { office.callbacks.onControl!("standby" as never); });
        if (reason === "replace") {
          jest.mocked(loadPairedDesktops).mockResolvedValue([
            { desktopId: "desktop_1", pairId: "pair-desktop_1", name: "Studio" },
            { desktopId: "desktop_2", pairId: "new-pair", name: "Office" },
          ]);
          await act(() => remote.renameDesktop("desktop_2", "Office"));
        }
        if (reason === "notification") await act(() => remote.openSessionOnDesktop("desktop_1", "a-1"));
        if (reason === "same desktop") await act(() => remote.openSessionOnDesktop("desktop_2", "newer"));
        if (reason === "reconnect") {
          act(() => { office.callbacks.onPresence!({ ...onlinePresence("desktop_2"), disconnected: true } as never); });
          await act(() => remote.reconnect("desktop_2"));
          expect(clientFor("desktop_2")).not.toBe(office);
          act(() => { clientFor("desktop_2").callbacks.onPresence!(onlinePresence("desktop_2") as never); });
        }
        await act(async () => {
          release();
          await expect(pending).rejects.toThrow("desktop_unavailable");
        });
        expect(remote.activeDesktopId).toBe(reason === "same desktop" ? "desktop_2" : "desktop_1");
        expect(remote.selectedSessionId).toBe(reason === "notification" ? "a-1" : reason === "same desktop" ? "newer" : "");
        for (const client of mockClients) expect(client.setVisibleSession).not.toHaveBeenCalledWith("b-1");
      },
    );
  });

  /**
   * A conversation asked for by name can name a machine that cannot answer.
   *
   * The tap on a task-completion reminder is what asks: the reminder names the
   * machine the run finished on, and by the time it is tapped that machine may
   * be gone (unpaired) or asleep. Both have to fail — and neither may move the
   * screens, which would leave the user reading a machine with nothing on it.
   */
  test("a conversation on a machine that is no longer paired fails instead of waiting for it", async () => {
    jest.mocked(loadPairedDesktops).mockResolvedValue([
      { desktopId: "desktop_1", pairId: "pair-desktop_1", name: "Studio" },
    ]);
    jest.useFakeTimers();
    try {
      await mount();
      await settle();

      await expect(remote.openSessionOnDesktop("desktop_2", "b-1")).rejects
        .toThrow("desktop_unavailable");
      // No runtime is coming, so nothing was waited for and nothing moved.
      expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
    } finally {
      jest.useRealTimers();
    }
  });

  test("a conversation on a machine that never answers leaves the phone where it was", async () => {
    // Paired, but with no credentials on this device: its runtime never gets a
    // client. The wait for one is bounded, so the ask fails.
    jest.mocked(loadCredentials).mockImplementation(async (desktopId?: string) =>
      desktopId === "desktop_2" ? null : credentialsFor(desktopId ?? "desktop_1"));
    jest.useFakeTimers();
    try {
      await mount();
      await settle();
      const pending = remote.openSessionOnDesktop("desktop_2", "b-1");
      const refusal = expect(pending).rejects.toThrow("desktop_unavailable");
      for (let elapsed = 0; elapsed < 20_000; elapsed += 250)
        await act(async () => { jest.advanceTimersByTime(250); });
      await refusal;

      // The machine that never answered did not become the machine being read:
      // a failed tap leaves the user on their own machine, not on an empty one.
      expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
      expect(remote.selectedSessionId).toBe("");
    } finally {
      jest.useRealTimers();
    }
  });

  test("the open conversation survives going to another desktop and coming back", async () => {
    await mount();
    await settle();
    await act(async () => { await remote.openSessionOnDesktop("desktop_1", "a-1"); });
    await settle();
    const studio = clientFor("desktop_1");
    studio.requests.length = 0;

    await act(async () => { await remote.switchDesktop("desktop_2"); });
    await settle();
    expect(remote.selectedSessionId).toBe("");

    await act(async () => { await remote.switchDesktop("desktop_1"); });
    await settle();
    // Each runtime keeps its own conversation, so returning to a machine lands
    // on the conversation that was open there rather than on an empty screen.
    expect(remote.selectedSessionId).toBe("a-1");
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
  });

  /**
   * A conversation asked for *by name* is created on the machine that was named.
   *
   * The screens hold the value they were rendered with, so the open machine's own
   * verb acts on the machine the phone was on when that screen drew itself — the
   * test below measures that. A name is what survives a move, which is exactly
   * what a group on another machine, and the creation dialog, are doing.
   */
  test("a new conversation asked for by name is created on that machine", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    const readsBefore = office.requests.filter((record) =>
      record.command.type === "list_models" || record.command.type === "list_workspaces").length;

    const stale = remote;
    await act(async () => { await stale.newConversationOn("desktop_2", "workspace", "w9"); });
    await settle();

    // Built on the named machine, and the phone is on it: the screens read the
    // draft that was just created, in the workspace that was asked for.
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_2");
    expect(remote.draft).toBe(true);
    expect(remote.draftMode).toBe("workspace");
    expect(remote.draftWorkspaceId).toBe("w9");
    // The draft's model comes from the machine that will run it, and every paired
    // machine reads its own catalogue — models included — as it connects, so
    // choosing one reads nothing on its behalf.
    expect(office.requests.filter((record) =>
      record.command.type === "list_models" || record.command.type === "list_workspaces").length)
      .toBe(readsBefore);
    expect(readsBefore).toBeGreaterThanOrEqual(2);
  });

  /**
   * The open machine's verb follows the screen that drew it, not the phone.
   *
   * Not a contract worth keeping — it is the measured reason the named verb
   * exists. A screen that moved the phone and then asked the open machine's verb
   * for a conversation built the draft on the machine the phone had just left;
   * this is where that was found (the activity rail's workspace sheet, and the
   * creation dialog's "which machine" step).
   */
  test("the open machine's verb follows the screen, not where the phone moved", async () => {
    await mount();
    await settle();
    const stale = remote;

    await act(async () => { await stale.switchDesktop("desktop_2"); });
    await settle();
    await act(async () => { await stale.newConversation("workspace", "w1"); });
    await settle();
    // The phone is on the machine it moved to, and there is no draft on it…
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_2");
    expect(remote.draft).toBe(false);

    await act(async () => { await stale.switchDesktop("desktop_1"); });
    await settle();
    // …because it was built on the machine the value was drawn with.
    expect(remote.draft).toBe(true);
    expect(remote.draftWorkspaceId).toBe("w1");
  });

  test("a machine that cannot take a conversation refuses it by name", async () => {
    // Paired, but with no credentials on this device: its runtime never gets a
    // client. The wait for one is bounded, so the tap fails instead of hanging.
    jest.mocked(loadCredentials).mockImplementation(async (desktopId?: string) =>
      desktopId === "desktop_2" ? null : credentialsFor(desktopId ?? "desktop_1"));
    jest.useFakeTimers();
    try {
      await mount();
      await settle();
      const pending = remote.newConversationOn("desktop_2", "chat", "");
      const refusal = expect(pending).rejects.toThrow("desktop_unavailable");
      for (let elapsed = 0; elapsed < 20_000; elapsed += 250)
        await act(async () => { jest.advanceTimersByTime(250); });
      await refusal;

      // A machine that is not paired at all has no runtime to wait for.
      await expect(remote.newConversationOn("desktop_9", "chat", "")).rejects
        .toThrow("desktop_unavailable");
      // Nothing moved and nothing was created anywhere.
      expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
    } finally {
      jest.useRealTimers();
    }
  });

  /**
   * A device page reads the machine it names.
   *
   * Every paired machine keeps its own runtime, so a page opened for a machine
   * the phone is not reading reads *that* machine — its catalogue, its settings —
   * with no connection step and without the phone being pointed at it. This is
   * the half a screen-level test cannot see: mocking the context makes a page
   * that quietly read the open machine pass just the same, and that is how a
   * settings write lands on a machine the user was not looking at.
   */
  test("a device page reads its own machine, and never the one the phone is on", async () => {
    await mount();
    await settle();
    let page: RemoteControls | null = null;
    function DevicePage(): null {
      page = useRemoteControls();
      return null;
    }
    await act(async () => {
      renderer!.update(createElement(RemoteProvider, null,
        createElement(Consumer),
        createElement(DesktopScope, { desktopId: "desktop_2" }, createElement(DevicePage))));
    });
    act(() => {
      clientFor("desktop_1").callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      clientFor("desktop_2").callbacks.onPresence?.(onlinePresence("desktop_2") as never);
    });
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    studio.requests.length = 0;
    office.requests.length = 0;

    // The page's own state is the machine it names — including the catalogue it
    // would render — and not the open machine's.
    expect(page!.sessions.map((session) => session.sessionId)).toEqual(["b-1"]);
    expect(remote.sessions.map((session) => session.sessionId)).toEqual(["a-1"]);
    expect(page!.desktopOnline).toBe(true);

    await act(async () => { await page!.getDesktopSettings(); });
    await act(async () => { await remote.getDesktopSettings(); });

    // Each surface addresses its own machine's connection: the named one for the
    // page, the open one for the screens around it.
    expect(commandsFor("desktop_2")).toContain("get_desktop_settings");
    expect(commandsFor("desktop_1")).toContain("get_desktop_settings");
    expect(office.requests.filter((record) => record.command.type === "get_desktop_settings")).toHaveLength(1);
    expect(studio.requests.filter((record) => record.command.type === "get_desktop_settings")).toHaveLength(1);
    // Nothing moved the phone: reading a machine is not choosing it.
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_1");
  });

  test("the merged list holds every machine's conversations, with each one's status", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    act(() => {
      studio.callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      office.callbacks.onPresence?.(onlinePresence("desktop_2") as never);
    });
    await settle();

    const ids = remote.catalogs.catalogs.map((entry) => entry.desktopId).sort();
    expect(ids).toEqual(["desktop_1", "desktop_2"]);
    // The open machine contributes its catalogue, and the other its own.
    const byDesktop = new Map(remote.catalogs.catalogs.map((entry) => [entry.desktopId, entry]));
    expect(byDesktop.get("desktop_1")!.sessions.map((s) => s.sessionId)).toEqual(["a-1"]);
    expect(byDesktop.get("desktop_2")!.sessions.map((s) => s.sessionId)).toEqual(["b-1"]);
    // Only machines *other* than the open one are peer rows: the open one is
    // already the machine the screens are rendering.
    expect(remote.catalogs.machines.map((machine) => machine.desktopId)).toEqual(["desktop_2"]);
    expect(remote.catalogs.machines[0]!.status).toBe("connected");
    expect(remote.catalogs.machines[0]!.label).toBe("Office");
  });

  test("a machine the phone cannot read keeps its catalogue but contributes no rows", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    act(() => { office.callbacks.onPresence?.(onlinePresence("desktop_2") as never); });
    await settle();

    const statusOf = (desktopId: string) =>
      remote.catalogs.catalogs.find((entry) => entry.desktopId === desktopId)?.status;
    const listed = () =>
      mergeSessions(remote.catalogs.catalogs, { kind: "all" }).map((row) => row.desktopId);

    expect(statusOf("desktop_2")).toBe("connected");
    expect(listed()).toContain("desktop_2");
    // The open machine's socket is up but no heartbeat has been heard from it,
    // so it is not a machine the list may draw: its catalogue stays here for the
    // moment it answers again.
    expect(statusOf("desktop_1")).toBe("offline");
    expect(listed()).not.toContain("desktop_1");

    // A handshake in flight is the same statement — the rows come with the
    // connection, not before it.
    act(() => { office.callbacks.onConnectionState?.("reconnecting" as never); });
    await settle();
    expect(statusOf("desktop_2")).toBe("connecting");
    expect(listed()).toEqual([]);
  });

  test("a machine another device takes over drops out of the merged list at once", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    act(() => {
      clientFor("desktop_1").callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      office.callbacks.onPresence?.(onlinePresence("desktop_2") as never);
    });
    await settle();
    expect(remote.catalogs.catalogs.map((entry) => entry.desktopId)).toContain("desktop_2");

    act(() => {
      office.callbacks.onPresence?.({
        ...onlinePresence("desktop_2"),
        control: "standby",
        holder: { pairId: "pair-other", name: "Lab iPad" },
      } as never);
    });
    await settle();

    // The host refuses a standby device every read and sends it no snapshot, so
    // the conversations it mirrored are the list of a machine somebody else is
    // using. They are not rows this phone may draw.
    const rowsOf = (desktopId: string) =>
      remote.catalogs.catalogs.find((entry) => entry.desktopId === desktopId)?.sessions ?? [];
    expect(rowsOf("desktop_2")).toEqual([]);
    // The machine itself still stands: the picker and the badge have to show it.
    expect(remote.catalogs.machines.map((machine) => machine.desktopId)).toEqual(["desktop_2"]);
    expect(remote.catalogs.machines[0]!.control).toBe("standby");
    expect(remote.catalogs.machines[0]!.holder).toEqual({
      pairId: "pair-other",
      name: "Lab iPad",
    });

    // Taking it back reads the catalogue again rather than leaving an empty
    // machine: what was dropped cannot come back by itself.
    await act(async () => { await remote.catalogs.takeControlFor("desktop_2"); });
    await settle();
    expect(remote.catalogs.machines[0]!.control).toBe("active");
    expect(rowsOf("desktop_2").map((session) => session.sessionId)).toEqual(["b-1"]);
  });

  test("a control packet empties the machine's rows without waiting for a heartbeat", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    act(() => { office.callbacks.onPresence?.(onlinePresence("desktop_2") as never); });
    await settle();
    expect(remote.catalogs.catalogs.map((entry) => entry.desktopId)).toContain("desktop_2");

    // `state.control` is the host saying it as it happens; the heartbeat repeats
    // it three seconds later. The list must not wait for the repeat.
    act(() => { office.callbacks.onControl?.("standby" as never); });
    await settle();
    expect(
      remote.catalogs.catalogs.find((entry) => entry.desktopId === "desktop_2")?.sessions ?? [],
    ).toEqual([]);
    expect(remote.catalogs.machines[0]!.control).toBe("standby");
  });

  test("a takeover answer moves the row out of standby without waiting for a heartbeat", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    act(() => {
      clientFor("desktop_1").callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      office.callbacks.onPresence?.({
        ...onlinePresence("desktop_2"),
        control: "standby",
        holder: { pairId: "pair-other", name: "Lab iPad" },
      } as never);
    });
    await settle();
    expect(remote.catalogs.machines[0]!.control).toBe("standby");
    office.requests.length = 0;

    await act(async () => {
      await remote.catalogs.takeControlFor("desktop_2");
    });

    // The answer is the handover. Reading control back from presence alone
    // leaves the row in standby until the next tick, which puts the button the
    // user just pressed back on screen (the reported flicker).
    expect(remote.catalogs.machines[0]!.control).toBe("active");
    expect(office.requests.filter((record) => record.command.type === "takeover")).toHaveLength(1);
  });

  test("taking over the open machine updates its own presence immediately", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    act(() => {
      studio.callbacks.onPresence?.({
        ...onlinePresence("desktop_1"),
        control: "standby",
        holder: { pairId: "pair-other", name: "Lab iPad" },
      } as never);
    });
    await settle();
    expect(remote.presence?.control).toBe("standby");

    await act(async () => { await remote.takeControl(); });

    expect(remote.presence?.control).toBe("active");
    expect(remote.presence?.holder).toBeNull();
  });

  /**
   * Renaming a machine is a label, not a connection event.
   *
   * Reported from the phone's "已配对的桌面端" page: rename one desktop and every
   * row under it starts reading "已被其他设备接管" — the standby line — all at
   * once. The name is the phone's own record and never goes over the wire, so
   * the only way it can reach a runtime is through state a runtime is keyed by,
   * and a reconnect is what does this: a client that comes up again has no
   * heartbeat yet, and a machine with no word on control is not this phone's to
   * drive.
   *
   * The chain is `forgetUnpaired` (the provider's unpaired callback) closing over
   * `pairing.desktops`. Renaming replaces that array with a new one, so the
   * callback is a new function, so each host's `onUnpaired` is new, so
   * `connect` is new, so the bootstrap effect that opens the connection re-runs
   * — tearing down and rebuilding *every* machine's socket for a renamed label.
   */
  test("renaming a desktop rebuilds no machine's connection", async () => {
    // The real store hands back a freshly parsed registry on every read, which
    // is what makes a rename a *new* pairing list. A single shared array here
    // would hide exactly the identity change this test is about.
    let stored = [
      { desktopId: "desktop_1", pairId: "pair-desktop_1", name: "Studio" },
      { desktopId: "desktop_2", pairId: "pair-desktop_2", name: "Office" },
    ];
    jest.mocked(loadPairedDesktops).mockImplementation(async () => stored.map(desktop => ({ ...desktop })));
    jest.mocked(labelDesktop).mockImplementation(async (desktopId: string, patch: { name?: string }) => {
      stored = stored.map(desktop =>
        desktop.desktopId === desktopId && patch.name !== undefined
          ? { ...desktop, name: patch.name }
          : desktop);
    });

    await mount();
    await settle();
    act(() => {
      clientFor("desktop_1").callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      clientFor("desktop_2").callbacks.onPresence?.(onlinePresence("desktop_2") as never);
    });
    await settle();

    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    expect(clientsFor("desktop_1")).toHaveLength(1);
    expect(clientsFor("desktop_2")).toHaveLength(1);
    // Nothing has been torn down by getting this far.
    expect(studio.close).not.toHaveBeenCalled();
    expect(office.close).not.toHaveBeenCalled();

    // The label dialog's own write: local, then the provider re-reads its list.
    await act(async () => { await remote.labelDesktop("desktop_2", { name: "cs2 renamed" }); });
    await settle();

    // The same two sockets, still open, still holding their heartbeats. A rebuilt
    // one would start from no presence — which the rows read as standby.
    expect(studio.close).not.toHaveBeenCalled();
    expect(office.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_1")).toHaveLength(1);
    expect(clientsFor("desktop_2")).toHaveLength(1);
    // And the renamed machine is still the one this phone drives: a rebuilt
    // client would have no heartbeat yet, and a machine with no word on control
    // is the standby line the report shows.
    expect(remote.catalogs.machines[0]!.control).toBeUndefined();
    expect(remote.catalogs.machines[0]!.status).toBe("connected");
  });

  test("a machine whose heartbeat stops reads offline while the other stays connected", async () => {
    await mount();
    await settle();
    act(() => {
      clientFor("desktop_1").callbacks.onPresence?.(onlinePresence("desktop_1") as never);
      clientFor("desktop_2").callbacks.onPresence?.({
        ...onlinePresence("desktop_2"),
        online: false,
        lastHeartbeatTs: 0,
      } as never);
    });
    await settle();
    expect(remote.catalogs.machines[0]!.status).toBe("offline");
    expect(remote.desktopOnline).toBe(true);
  });

  test("another machine's conversation is commanded through its own connection", async () => {
    await mount();
    await settle();
    act(() => { clientFor("desktop_2").callbacks.onPresence?.(onlinePresence("desktop_2") as never); });
    await settle();
    const office = clientFor("desktop_2");
    const studio = clientFor("desktop_1");
    office.requests.length = 0;
    studio.requests.length = 0;

    const commands = remote.catalogs.commandsFor("desktop_2");
    expect(commands).not.toBeNull();
    await act(async () => {
      await commands!.renameSession("b-1", "Renamed");
    });
    expect(commandsFor("desktop_2")).toContain("set_session_name");
    expect(commandsFor("desktop_1")).not.toContain("set_session_name");
    // The host pushes the change too, but that push can be lost, so the phone
    // re-reads the machine's own catalogue after an acknowledged command.
    expect(commandsFor("desktop_2")).toContain("list_sessions");
    expect(studio.requests).toHaveLength(0);
  });

  test("a machine that is not ready hands out no commands", async () => {
    await mount();
    await settle();
    act(() => { clientFor("desktop_2").callbacks.onConnectionState?.("reconnecting" as never); });
    await settle();
    expect(remote.catalogs.commandsFor("desktop_2")).toBeNull();
  });

  test("another machine's workspaces are read from that machine", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    const studio = clientFor("desktop_1");
    // Both machines have read their own catalogue by now (connecting is what
    // does it), so the read below is the one this test is about.
    office.requests.length = 0;
    studio.requests.length = 0;
    await act(async () => {
      await remote.catalogs.readWorkspaces("desktop_2");
    });
    expect(commandsFor("desktop_2")).toContain("list_workspaces");
    expect(commandsFor("desktop_1")).not.toContain("list_workspaces");
  });

  test("removing another machine takes its runtime and its rows away", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    jest.mocked(loadCredentials).mockImplementation(async (desktopId?: string) =>
      desktopId === "desktop_2" ? credentialsFor("desktop_2") : null);
    jest.mocked(loadPairedDesktops).mockResolvedValue([
      { desktopId: "desktop_1", pairId: "pair-desktop_1", name: "Studio" },
    ]);

    await act(async () => { await remote.removeDesktop("desktop_2"); });
    await settle();

    expect(office.close).toHaveBeenCalled();
    expect(remote.desktops.map((desktop) => desktop.desktopId)).toEqual(["desktop_1"]);
    expect(remote.catalogs.catalogs.map((entry) => entry.desktopId)).toEqual(["desktop_1"]);
    expect(remote.catalogs.machines).toEqual([]);
  });

  // The desktop's own "解除配对" ends the pairing on its side. The phone keeps
  // the machine — dropping its registration took the app's own pages with it,
  // leaving a user who was reading a conversation on the QR screen with no way
  // back — and says the pairing is over instead, with 解除配对 as its way out.
  test("a desktop that unpaired this phone keeps its row and reads as over", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");

    act(() => { office.callbacks.onPresence?.({ ...onlinePresence("desktop_2"), unpaired: true } as never); });
    await settle();

    // Its socket and its mirrored rows go …
    expect(office.close).toHaveBeenCalled();
    // … the registration stays, so the app still knows which machine it is …
    expect(remote.desktops.map((desktop) => desktop.desktopId)).toEqual(["desktop_1", "desktop_2"]);
    expect(clearCredentials).not.toHaveBeenCalled();
    // … and the machine reads as an *ended pairing* rather than as one that is
    // merely away: no retry against it can succeed, and the page says so.
    expect(remote.catalogs.machines.find((machine) => machine.desktopId === "desktop_2")?.status)
      .toBe("revoked");
    // Nothing is asked of the platform: the desktop revoked this device itself.
    expect(serverRevoke).not.toHaveBeenCalled();
    expect(savePendingRevoke).not.toHaveBeenCalled();
    // And the user is told, rather than watching a machine change state silently.
    const notice = currentAppAlert();
    expect(notice).not.toBeNull();
    expect(notice!.message).toContain("Office");
  });

  // A pairing that was already ended when the app opened is not news: the page
  // says it, and a dialog on every launch would be one the user cannot dismiss
  // for good.
  test("a pairing that was already over when the app opened says nothing", async () => {
    // The queue is process-wide: drain whatever an earlier test left in it, so
    // this asserts about the dialog *this* transition would raise.
    while (currentAppAlert()) finishAppAlert(currentAppAlert()!);
    mockNeverReady.add("desktop_2");
    try {
      await mount();
      await settle();
      act(() => { clientFor("desktop_2").callbacks.onConnectionState?.("revoked" as never); });
      await settle();
      expect(currentAppAlert()).toBeNull();
      // Kept all the same: the pairing is over, not the machine.
      expect(remote.desktops.map((desktop) => desktop.desktopId)).toEqual(["desktop_1", "desktop_2"]);
      expect(remote.catalogs.machines.find((machine) => machine.desktopId === "desktop_2")?.status)
        .toBe("revoked");
    } finally {
      mockNeverReady.delete("desktop_2");
    }
  });

  test("rebuilding one machine's runtime leaves the other machine's alone", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    act(() => { clientFor("desktop_2").callbacks.onConnectionState?.("failed" as never); });
    await settle();
    await act(async () => { await remote.switchDesktop("desktop_2"); });
    await settle();

    await act(async () => { await remote.reconnect(); });
    await settle();

    // The failed machine is rebuilt from scratch…
    expect(office.close).toHaveBeenCalled();
    expect(clientsFor("desktop_2")).toHaveLength(2);
    expect(clientFor("desktop_2").open).toHaveBeenCalled();
    // …while a healthy machine keeps the connection it has: recovering one
    // machine must not cost the others their sockets.
    expect(studio.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_1")).toHaveLength(1);
  });

  test("a healthy open machine is probed rather than rebuilt", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    await act(async () => { await remote.reconnect(); });
    await settle();
    expect(studio.recoverNow).toHaveBeenCalledWith("request-failure");
    expect(studio.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_1")).toHaveLength(1);
  });

  test("the notification channel is prepared once the open machine is ready and paired", async () => {
    await mount();
    await settle();
    expect(prepareTaskNotifications).toHaveBeenCalledTimes(1);
  });

  test("a freshly paired desktop is readable before its runtime finishes booting", async () => {
    // Nothing paired yet, and the new desktop's runtime never finishes reading
    // its credentials: the app must still know which desktop it is on.
    jest.mocked(loadPairedDesktops).mockResolvedValue([]);
    await mount();
    await settle();
    expect(remote.credentials).toBeNull();

    jest.mocked(claimPairingCode).mockResolvedValue(credentialsFor("desktop_9"));
    jest.mocked(loadCredentials).mockReturnValue(new Promise(() => {}));
    jest.mocked(loadPairedDesktops).mockResolvedValue([
      { desktopId: "desktop_9", pairId: "pair-desktop_9" },
    ]);
    await act(async () => { await remote.pair("code"); });
    await settle();

    // The claim is what the screens read until the runtime reports its own:
    // without it the app would show the picker for a machine it has just been
    // told it is connected to.
    expect(remote.credentials?.expectedDesktopId).toBe("desktop_9");
    expect(remote.phase).not.toBe("unpaired");
  });

  test("a machine nobody is reading is reached again after its connection gave up", async () => {
    jest.useFakeTimers();
    try {
      await mount();
      await settle();
      const office = clientFor("desktop_2");
      act(() => { clientFor("desktop_2").callbacks.onConnectionState?.("failed" as never); });
      await settle();

      // Nothing on screen offers a way back for a machine the user is not
      // reading, so the phone keeps trying: a desktop that was asleep when the
      // app started must not read offline until the app restarts.
      await act(async () => { jest.advanceTimersByTime(60_000); });
      await settle();
      expect(office.close).toHaveBeenCalled();
      expect(clientsFor("desktop_2")).toHaveLength(2);
      // The machine being read is the user's to retry, and is left alone.
      expect(clientsFor("desktop_1")).toHaveLength(1);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a machine that is merely connecting is left to its own recovery", async () => {
    jest.useFakeTimers();
    try {
      await mount();
      await settle();
      act(() => { clientFor("desktop_2").callbacks.onConnectionState?.("reconnecting" as never); });
      await settle();
      await act(async () => { jest.advanceTimersByTime(180_000); });
      await settle();
      // Rebuilding a machine that is already recovering would throw away a
      // handshake in flight.
      expect(clientsFor("desktop_2")).toHaveLength(1);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a desktop dropped from storage keeps the app on the picker rather than a phantom", async () => {
    jest.mocked(loadPairedDesktops).mockResolvedValue([]);
    await mount();
    await settle();
    expect(remote.phase).toBe("unpaired");
    expect(remote.credentials).toBeNull();
    expect(remote.catalogs.machines).toEqual([]);
    expect(mockClients).toHaveLength(0);
  });

  test("the controls and the transcript see the open machine's states separately", async () => {
    let controls: RemoteControls | undefined;
    function Controls(): null {
      controls = useRemoteControls();
      return null;
    }
    await act(async () => {
      renderer = create(
        createElement(RemoteProvider, null, createElement(Controls)),
      );
    });
    await settle();
    expect(controls!.selectedSessionId).toBe("");
    expect(controls!.phase).toBe("ready");
    // `timeline` is deliberately absent from the controls: a streamed delta must
    // not re-render every control on the screen.
    expect((controls as unknown as { timeline?: unknown }).timeline).toBeUndefined();
  });

  /**
   * A phone with nothing paired still answers every verb.
   *
   * This surface is what a device page for a machine whose runtime has not
   * reported yet reads, and what the app reads before storage has been read —
   * so each verb has to answer its own empty value, and each write has to
   * refuse, rather than reaching the machine the phone happens to be on.
   */
  test("a machine with no runtime answers every verb itself", async () => {
    jest.mocked(loadPairedDesktops).mockResolvedValue([]);
    await mount();
    await settle();
    expect(remote.phase).toBe("unpaired");

    // A capture with no conversation to own can never be valid: the predicate
    // it hands back says so rather than letting a caller assume ownership.
    const capture = remote.captureConversationOperation();
    expect(capture()).toBe(false);

    await expect(remote.selectSession("a-1")).resolves.toBeUndefined();
    expect(remote.reloadTimeline()).toBeUndefined();
    expect(remote.closeConversation()).toBeUndefined();
    await expect(remote.loadOlderTimeline()).resolves.toBe(false);
    await expect(remote.awaitCompactionOutcome("a-1", "op")).resolves.toEqual({ status: "timeout" });
    await expect(remote.listSkills()).resolves.toEqual([]);
    // Files added to a waiting message: with no machine to take the bytes there
    // is nothing uploaded, so the answer is an empty list and not a rejection —
    // the caller keeps its own copy as the only record of what it picked.
    await expect(remote.uploadPromptAttachments([])).resolves.toEqual([]);
    await expect(remote.resolveToolCallTarget("call", "run")).resolves.toBeNull();
    expect(remote.cachedAttachment({} as HistoryAttachment)).toBeNull();

    // The writes refuse instead of pretending: a caller that reported success
    // here would tell the user the conversation was compacted when nothing ran.
    await expect(remote.compactContext()).rejects.toThrow("not_connected");
    await expect(remote.listSessionFiles()).rejects.toThrow("not_connected");
    await expect(remote.prepareAttachment({} as HistoryAttachment)).rejects.toThrow("not_connected");
    await expect(remote.downloadAttachment({} as DownloadInfo)).rejects.toThrow("not_connected");
    await expect(remote.generateTitle("a-1", "en")).rejects.toThrow("not_connected");
    await expect(remote.createWorkspace("/tmp/w", "w")).rejects.toThrow("not_connected");
    // The send queue has nothing to read without a desktop, and every verb on it
    // refuses rather than pretending a run was cancelled or released.
    await expect(remote.getQueue("s1")).resolves.toEqual({ acks: [], rows: [] });
    await expect(remote.cancelQueuedRun("s1", "q1")).rejects.toThrow("not_connected");
    await expect(remote.releaseQueuedRun("s1", "q1")).rejects.toThrow("not_connected");
    await expect(remote.editQueuedRun("s1", "q1", "text")).rejects.toThrow("not_connected");
    // The commit sheet's reads and the fusion/reasoning fetches are the same:
    // a screen that showed an empty history here would read as "no commits".
    await expect(remote.listGitCommits()).rejects.toThrow("not_connected");
    await expect(remote.getGitCommit("4c1a7e2")).rejects.toThrow("not_connected");
    await expect(remote.resolveReasoning("run", 0)).resolves.toBeNull();
    await expect(remote.abortSession("b-1")).rejects.toThrow("not_connected");
  });

  test("unpairing tells the open machine and drops the pairing", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    studio.requests.length = 0;
    // The stored pairing is what unpair removes; the mock stands in for the
    // store, so it has to stop answering with the desktops that were dropped.
    jest.mocked(loadPairedDesktops).mockResolvedValue([]);

    await act(async () => { await remote.unpair(); });
    await settle();

    // The machine is told first, best effort, on its own connection…
    expect(studio.requests.map((record) => record.command.type)).toContain("unpair");
    // …and the local removal is what leaves the app with nothing paired.
    expect(remote.desktops).toEqual([]);
    expect(remote.catalogs.machines).toEqual([]);
  });

  test("the merged list refreshes and reaches every machine on its own connection", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    studio.requests.length = 0;
    office.requests.length = 0;

    await act(async () => { await remote.catalogs.refresh(); });
    // A refresh is one read per machine, each on its own runtime.
    expect(commandsFor("desktop_1")).toContain("list_sessions");
    expect(commandsFor("desktop_2")).toContain("list_sessions");

    // One machine gave up while the other is live: reaching them again is two
    // different answers, and neither may cost the healthy machine its socket.
    act(() => { office.callbacks.onConnectionState?.("failed" as never); });
    await settle();
    studio.requests.length = 0;
    act(() => { remote.catalogs.reconnect(); });
    await settle();
    expect(studio.recoverNow).toHaveBeenCalledWith("request-failure");
    expect(studio.close).not.toHaveBeenCalled();
    expect(clientsFor("desktop_2")).toHaveLength(2);
  });

  test("a named machine runs each of its commands on its own connection", async () => {
    await mount();
    await settle();
    const studio = clientFor("desktop_1");
    const office = clientFor("desktop_2");
    studio.requests.length = 0;
    office.requests.length = 0;

    const commands = remote.catalogs.commandsFor("desktop_2");
    expect(commands).not.toBeNull();
    await act(async () => { await commands!.setSessionPinned("b-1", "t-b-1", true); });
    await act(async () => { await commands!.deleteSession("b-1", "t-b-1"); });
    await act(async () => { await commands!.renameWorkspace("w1", "  Renamed  "); });
    await act(async () => { await commands!.setWorkspacePinned("w1", true); });
    await act(async () => { await commands!.deleteWorkspace("w1"); });
    await act(async () => { await commands!.archiveSession("b-1", "t-b-1"); });
    await act(async () => { await commands!.restoreSession("b-1", "t-b-1"); });
    await act(async () => { await commands!.abortSession("b-1"); });
    await act(async () => { await commands!.archiveWorkspace("w1"); });
    await act(async () => { await commands!.restoreWorkspace("w1"); });

    const sent = office.requests.map((record) => record.command);
    expect(sent).toEqual(expect.arrayContaining([
      { type: "set_session_pinned", sessionId: "b-1", threadId: "t-b-1", pinned: true },
      { type: "delete_session", sessionId: "b-1", threadId: "t-b-1" },
      // The name is trimmed here: the host applies its own rules to the rest.
      { type: "rename_workspace", workspaceId: "w1", name: "Renamed" },
      { type: "set_workspace_pinned", workspaceId: "w1", pinned: true },
      { type: "delete_workspace", workspaceId: "w1", deleteScope: "active" },
      { type: "archive_session", sessionId: "b-1", threadId: "t-b-1" },
      { type: "restore_session", sessionId: "b-1", threadId: "t-b-1" },
      // Stop-and-archive names the row's session so the host stops that run,
      // not whichever conversation this phone has open.
      { type: "abort", sessionId: "b-1" },
      // Shelving a workspace addresses the machine's list, not a session.
      { type: "archive_workspace", workspaceId: "w1" },
      { type: "restore_workspace", workspaceId: "w1" },
    ]));
    // The workspace verbs address the machine's list, not one of its sessions.
    expect(office.requests.filter((r) => r.command.type === "set_workspace_pinned")[0]!.sessionId)
      .toBe("list");
    expect(office.requests.filter((r) => r.command.type === "restore_workspace")[0]!.sessionId)
      .toBe("list");
    expect(office.requests.filter((r) => r.command.type === "abort")[0]!.sessionId)
      .toBe("b-1");
    expect(commandsFor("desktop_1")).not.toContain("delete_session");
    // Every accepted command is followed by the machine's own catalogue being
    // re-read: a push can be lost, and the row has to show what the host took.
    expect(office.requests.filter((r) => r.command.type === "list_sessions").length)
      .toBeGreaterThanOrEqual(5);
  });

  test("a generated title is read out of the machine's answer, and a missing one is a refusal", async () => {
    await mount();
    await settle();
    const office = clientFor("desktop_2");
    const commands = remote.catalogs.commandsFor("desktop_2");
    expect(commands).not.toBeNull();

    office.request.mockImplementation(async (command: { type: string }) =>
      command.type === "generate_session_title"
        ? { success: true, data: { title: "  Release notes  " } }
        : { success: true, data: mockReplyFor("desktop_2", command) });
    await expect(commands!.generateTitle("b-1", "en")).resolves.toBe("Release notes");

    // A machine that answers without a title refused; inventing one is not the
    // phone's to do, so the caller gets the failure it can report.
    office.request.mockImplementation(async (command: { type: string }) =>
      command.type === "generate_session_title"
        ? { success: true, data: {} }
        : { success: true, data: mockReplyFor("desktop_2", command) });
    await expect(commands!.generateTitle("b-1", "en")).rejects
      .toThrow("title_generation_failed");
  });

  /**
   * The process-wide lifecycle is applied to *every* machine.
   *
   * One listener serves all of them — a per-desktop copy would be N sockets
   * left open behind the app — so the two callbacks it drives have to reach
   * each runtime, the machine nobody is reading included.
   */
  test("going to the background and back holds and recovers every machine", async () => {
    jest.useFakeTimers();
    try {
      await mount();
      await settle();
      const studio = clientFor("desktop_1");
      const office = clientFor("desktop_2");
      const { AppState } = jest.requireMock("react-native") as {
        AppState: { addEventListener: jest.Mock };
      };
      const onChange = AppState.addEventListener.mock.calls.at(-1)![1] as (next: string) => void;

      act(() => { onChange("background"); });
      // The grace period exists for a quick app switch; once it expires every
      // socket is retired, not just the one the phone is reading.
      await act(async () => { jest.advanceTimersByTime(10_000); });
      expect(studio.setAppActive).toHaveBeenCalledWith(false);
      expect(office.setAppActive).toHaveBeenCalledWith(false);

      studio.setAppActive.mockClear();
      office.setAppActive.mockClear();
      studio.recoverNow.mockClear();
      office.recoverNow.mockClear();
      act(() => { onChange("active"); });
      await settle();
      // Coming back hands every machine its socket again and asks each one to
      // recover, so a desktop that fell behind while the app slept catches up.
      expect(studio.setAppActive).toHaveBeenCalledWith(true);
      expect(office.setAppActive).toHaveBeenCalledWith(true);
      expect(studio.recoverNow).toHaveBeenCalledWith("foreground");
      expect(office.recoverNow).toHaveBeenCalledWith("foreground");
    } finally {
      jest.useRealTimers();
    }
  });
});

