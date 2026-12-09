import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { AppState } from "react-native";
import type { ConnectionState } from "@future-os/remote-client/connectionState";
import { RemoteApiError } from "@future-os/remote-client/connectionState";
import { discardPendingContinuation } from "../pendingContinuationStorage";
import { discardPendingPrompt } from "../pendingPromptStorage";
import { loadCredentials, saveCredentials } from "../storage";
import type { SyncEngine } from "@future-os/remote-client/syncEngine";
import type {
  Presence,
  PresenceSession,
  RemoteCredentials,
  SessionActivity,
  SnapshotVersion,
  StreamEvent,
} from "../types";
import { useDesktopConnection, FIRST_ANSWER_BUDGET_MS } from "../useDesktopConnection";

jest.mock("../storage", () => ({
  __esModule: true,
  loadCredentials: jest.fn(async () => null),
  saveCredentials: jest.fn(async () => {}),
}));

jest.mock("../pendingPromptStorage", () => ({
  __esModule: true,
  discardPendingPrompt: jest.fn(async () => {}),
}));

jest.mock("../pendingContinuationStorage", () => ({
  __esModule: true,
  discardPendingContinuation: jest.fn(async () => {}),
}));

/**
 * Whether the mocked client's `open()` reaches the desktop at all.
 *
 * Declared with the `mock` prefix so the (hoisted) factory above may close over
 * it: it is only read when `open()` runs, long after this module is evaluated.
 */
let mockOpenNeverAnswers = false;

jest.mock("../client", () => {
  class MockRemoteClient {
    credentials: unknown;
    callbacks: Record<string, (...args: never[]) => unknown>;
    close = jest.fn(async (_reason?: string) => {});
    shutdown = jest.fn(async (_budget: number, reason?: string) => {
      await this.close(reason);
      return { complete: true, pendingTasks: [] };
    });
    waitTasks = jest.fn(async () => ({ complete: true, pendingTasks: [] }));
    connectionState: ConnectionState = "ready";
    setAppActive = jest.fn();
    setVisibleSession = jest.fn();
    open = jest.fn(async () => {
      // A desktop nothing has ever answered: the attempt runs and comes back
      // with no handshake, which is what the real client does when its
      // requests go unanswered (it retries behind its own timers).
      if (mockOpenNeverAnswers) return;
      this.callbacks.onConnectionState?.("ready" as never);
      this.callbacks.onReconnected?.();
    });
    recoverNow = jest.fn(async () => {});
    request = jest.fn(async () => ({ success: true, data: {} }));
    constructor(credentials: unknown, callbacks: Record<string, (...args: never[]) => unknown>) {
      this.credentials = credentials;
      this.callbacks = callbacks;
    }
  }
  return { RemoteClient: MockRemoteClient };
});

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

interface MockClientCallbacks {
  onCredentials(c: RemoteCredentials): Promise<void>;
  onEvent(e: StreamEvent, sessionId: string): void;
  onEventDecodeFailure(sessionId: string, error: Error): void;
  onCatalogEpoch(epoch: string | undefined): void;
  onPresence(p: Presence): void;
  onControl?(control: "active" | "standby"): void;
  onSessions(s: PresenceSession[], version?: SnapshotVersion): void;
  // A catalog activity packet: the rows that moved, and the version they moved
  // to (see `RemoteClientCallbacks`). `useDesktopConnection` always wires this
  // one, so the harness keeps it required and the frames below are real ones.
  onSessionActivity(activity: SessionActivity[], version?: SnapshotVersion): void;
  /** The row-level catalogue packet, when the desktop declared the lane. */
  onSessionDelta?(packet: {
    full: boolean;
    rows: PresenceSession[];
    removed: string[];
    version?: SnapshotVersion;
  }): void;
  // The harness types this loosely on purpose: the frames it feeds are the ones
  // the hook forwards verbatim, and a test may carry either an epoch-stamped
  // version or (for the old shape) a bare number.
  onWorkspaces(w: unknown[], version?: SnapshotVersion | number): void;
  onFeatures(f: string[]): void;
  onConnectionState(s: ConnectionState): void;
  onReconnected(): void;
  onError(e: unknown): void;
}

interface MockClient {
  credentials: RemoteCredentials;
  callbacks: MockClientCallbacks;
  close: jest.Mock;
  shutdown: jest.Mock;
  waitTasks: jest.Mock;
  setAppActive: jest.Mock;
  setVisibleSession: jest.Mock;
  open: jest.Mock;
  recoverNow: jest.Mock;
  request: jest.Mock;
  connectionState: ConnectionState;
}

const credentials: RemoteCredentials = {
  pairId: "pair",
  deviceId: "device",
  seed: "seed",
  userJwt: "jwt",
  refreshToken: "refresh",
  natsWsUrl: "wss://nats.test",
  tokenUrl: "https://example.test/auth/token",
  expectedDesktopId: "desktop",
  expectedDesktopPublicKey: "pubkey",
};

const presence: Presence = {
  online: true,
  pairId: "pair",
  bridgeInstanceId: "bridge",
  lastHeartbeatTs: 0,
};

function presenceSession(id: string, streaming = false): PresenceSession {
  return {
    sessionId: id,
    threadId: `t-${id}`,
    title: `Title ${id}`,
    streaming,
  };
}

type Options = Parameters<typeof useDesktopConnection>[0];
type Result = ReturnType<typeof useDesktopConnection>;

function makeOptions(): Options {
  return {
    desktopId: "desktop",
    clientRef: { current: null } as Options["clientRef"],
    credentialsRef: { current: null } as Options["credentialsRef"],
    selectedRef: { current: "" } as Options["selectedRef"],
    syncEngineRef: { current: null } as Options["syncEngineRef"],
    handleEvent: jest.fn(),
    reconcileSession: jest.fn(),
    setCatalogEpoch: jest.fn(),
    applySessionSnapshot: jest.fn(),
    applySessionDelta: jest.fn(),
    applySessionActivity: jest.fn(),
    applySessionStreaming: jest.fn(),
    setWorkspaces: jest.fn(),
    refreshModels: jest.fn(async () => {}),
    refreshSessions: jest.fn(async () => {}),
    refreshSettings: jest.fn(async () => {}),
    refreshWorkspaces: jest.fn(async () => {}),
    noteCatalogRevisions: jest.fn(),
    controlChanged: jest.fn(),
    closeConversation: jest.fn(),
    resetConversation: jest.fn(),
    resetCatalog: jest.fn(),
    resetTimeline: jest.fn(),
  };
}

function cast<T>(value: unknown): T {
  return value as T;
}

describe("useDesktopConnection", () => {
  let options: Options;
  let result: { current: Result };
  let renderer: ReactTestRenderer | null;
  let consoleError: jest.SpyInstance;

  function Harness(): null {
    result.current = useDesktopConnection(options);
    return null;
  }

  function render(): void {
    act(() => {
      renderer = create(createElement(Harness));
    });
  }

  async function drain(times = 40): Promise<void> {
    for (let i = 0; i < times; i += 1) await Promise.resolve();
  }

  async function flush(): Promise<void> {
    await act(async () => { await drain(); });
  }

  function client(): MockClient {
    return cast<MockClient>(options.clientRef.current);
  }

  async function mountConnected(): Promise<void> {
    cast<jest.Mock>(loadCredentials).mockResolvedValue(credentials);
    render();
    await flush();
  }

  beforeEach(() => {
    consoleError = jest.spyOn(console, "error");
    jest.clearAllMocks();
    mockOpenNeverAnswers = false;
    options = makeOptions();
    result = { current: undefined as unknown as Result };
    renderer = null;
    cast<jest.Mock>(loadCredentials).mockResolvedValue(null);
    cast<{ currentState: string }>(AppState).currentState = "active";
  });

  afterEach(async () => {
    if (renderer) {
      await act(async () => { renderer!.unmount(); await drain(); });
      renderer = null;
    }
    try { expect(consoleError).not.toHaveBeenCalled(); }
    finally { consoleError.mockRestore(); }
  });

  describe("bootstrap", () => {
    test("connects when this desktop's credentials are stored", async () => {
      await mountConnected();
      expect(loadCredentials).toHaveBeenCalledWith("desktop");
      expect(options.clientRef.current).not.toBeNull();
      expect(result.current.phase).toBe("ready");
      expect(result.current.credentials).toEqual(credentials);
    });

    // The desktop's own "you were unpaired" notice is not a connection problem:
    // the app is told to drop the machine instead of offering a retry.
    test("the host's unpaired notice tells the app to drop this desktop", async () => {
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onPresence({ ...presence, unpaired: true }));
      await flush();

      expect(options.onUnpaired).toHaveBeenCalledTimes(1);
      expect(result.current.phase).toBe("revoked");
    });

    // A credential the platform refused to renew is the same ending as the
    // host's own notice: nothing here can be retried, so the app is told.
    test("a revoked credential tells the app to drop this desktop too", async () => {
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onConnectionState("revoked"));
      await flush();

      expect(options.onUnpaired).toHaveBeenCalledTimes(1);
    });

    // The FSM reports `unpaired` as its initial state and on a shutdown; it is
    // not a verdict about the pairing and must not remove anything.
    test("the client's own unpaired state is not a verdict", async () => {
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onConnectionState("unpaired"));
      await flush();

      expect(options.onUnpaired).not.toHaveBeenCalled();
    });

    // A handshake that got no answer is also what a pairing revoked while the
    // phone was in the background looks like. The platform is the only authority
    // on which one it is.
    test("a failed connection asks the platform whether the pairing still exists", async () => {
      options.verifyPairing = jest.fn(async () => {
        throw new RemoteApiError("revoked", "invalid_remote_credential", 401);
      });
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onConnectionState("failed"));
      await flush();

      expect(options.verifyPairing).toHaveBeenCalledWith(credentials);
      expect(options.onUnpaired).toHaveBeenCalledTimes(1);
      // The confirmation is the ending, not a failure to retry: the connection
      // settles where the desktop's own `unpaired` notice would leave it, so the
      // screens say the pairing is over and offer the way out.
      expect(result.current.phase).toBe("revoked");
      expect(result.current.error).toBe("credentials_revoked");
    });

    test("a pairing that can still renew its credentials is left to the desktop", async () => {
      options.verifyPairing = jest.fn(async () => credentials);
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onConnectionState("failed"));
      await flush();

      expect(options.verifyPairing).toHaveBeenCalledTimes(1);
      expect(options.onUnpaired).not.toHaveBeenCalled();
    });

    // A check that fails for another reason (the platform is unreachable) says
    // nothing about the pairing, and must not drop it.
    test("a verification that failed for an unrelated reason keeps the pairing", async () => {
      options.verifyPairing = jest.fn(async () => {
        throw new Error("network unreachable");
      });
      options.onUnpaired = jest.fn();
      await mountConnected();
      act(() => client().callbacks.onConnectionState("failed"));
      await flush();

      expect(options.onUnpaired).not.toHaveBeenCalled();
    });

    test("no stored credentials leaves the machine failed, not silently empty", async () => {
      cast<jest.Mock>(loadCredentials).mockResolvedValue(null);
      render();
      await flush();
      expect(options.clientRef.current).toBeNull();
      expect(result.current.phase).toBe("failed");
      expect(result.current.error).toBe("incomplete_desktop_credentials");
    });

    test("a credential read failure is reported as a failed machine", async () => {
      cast<jest.Mock>(loadCredentials).mockRejectedValue(new Error("keychain_unavailable"));
      render();
      await flush();
      expect(result.current.phase).toBe("failed");
      expect(result.current.error).toBe("keychain_unavailable");
    });
  });

  describe("client callbacks", () => {
    test("onConnectionState maps every lifecycle state to a phase", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      expect(result.current.phase).toBe("ready");
      act(() => c.callbacks.onConnectionState("revoked"));
      expect(result.current.phase).toBe("revoked");
      act(() => c.callbacks.onConnectionState("unpaired"));
      expect(result.current.phase).toBe("revoked");
      act(() => c.callbacks.onConnectionState("refreshing"));
      expect(result.current.phase).toBe("refreshing");
      act(() => c.callbacks.onConnectionState("failed"));
      expect(result.current.phase).toBe("failed");
      act(() => c.callbacks.onConnectionState("connecting"));
      expect(result.current.phase).toBe("connecting");
      act(() => c.callbacks.onConnectionState("reconnecting"));
      expect(result.current.phase).toBe("reconnecting");
      act(() => c.callbacks.onConnectionState("stopped"));
      expect(result.current.phase).toBe("reconnecting");
    });

    test("onPresence updates presence and desktop online once ready", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      act(() => c.callbacks.onPresence(presence));
      expect(result.current.presence).toBe(presence);
    });

    test("handshake presence becomes usable as soon as ready arrives", async () => {
      await mountConnected();
      act(() => client().callbacks.onConnectionState("reconnecting"));
      act(() => client().callbacks.onPresence({ ...presence, lastHeartbeatTs: Date.now() / 1000 }));
      expect(result.current.desktopOnline).toBe(false);
      act(() => client().callbacks.onConnectionState("ready"));
      expect(result.current.desktopOnline).toBe(true);
    });

    test("onPresence before ready clears desktop online", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onPresence(presence));
      expect(result.current.presence).toBe(presence);
      expect(result.current.desktopOnline).toBe(false);
    });

    test("a heartbeat that moves control is reported once, and repeats are not", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      // The first presence after a connect describes the control the handshake
      // already read under, so it is not a move.
      act(() => c.callbacks.onPresence({ ...presence, control: "active" }));
      expect(options.controlChanged).not.toHaveBeenCalled();

      act(() => c.callbacks.onPresence({ ...presence, control: "standby" }));
      expect(options.controlChanged).toHaveBeenCalledWith("standby");
      expect(result.current.presence?.control).toBe("standby");

      // Presence repeats the fact every tick; a second report would make the
      // runtime drop a catalogue it already dropped (and re-read on return).
      act(() => c.callbacks.onPresence({ ...presence, control: "standby" }));
      expect(options.controlChanged).toHaveBeenCalledTimes(1);
    });

    test("a first presence that already says standby is a move, not a baseline", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      // A runtime rebuilt after a transport fault has no memory of the control
      // it had, and a machine is the phone's until it says otherwise. So a
      // standby word on this first heartbeat must take the mirrored rows away
      // rather than be swallowed as the baseline — nothing else would ever say
      // it moved.
      act(() => c.callbacks.onPresence({ ...presence, control: "standby" }));
      expect(options.controlChanged).toHaveBeenCalledWith("standby");
    });

    test("a control packet is the host's first word, heard without waiting for a heartbeat", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      act(() => c.callbacks.onPresence({ ...presence, control: "active" }));

      // Control moved to another device: the packet says so as it happens, and
      // the same tick that stops the phone driving this machine must stop it
      // drawing the machine's conversations.
      act(() => c.callbacks.onControl!("standby"));
      expect(result.current.presence?.control).toBe("standby");
      expect(options.controlChanged).toHaveBeenCalledWith("standby");

      // The heartbeat repeating it is not news.
      act(() => c.callbacks.onPresence({ ...presence, control: "standby" }));
      expect(options.controlChanged).toHaveBeenCalledTimes(1);

      act(() => c.callbacks.onControl!("active"));
      expect(result.current.presence?.control).toBe("active");
      expect(result.current.presence?.holder).toBeNull();
      expect(options.controlChanged).toHaveBeenLastCalledWith("active");
    });

    test("a catalog snapshot in flight behind the takeover is not applied", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      act(() => c.callbacks.onPresence({ ...presence, control: "standby" }));
      // Published before control moved, delivered after: the machine has no
      // catalogue for this client any more, so the rows must not reappear under
      // the standby state that just emptied them.
      act(() => c.callbacks.onSessions([presenceSession("late")], { epoch: "E", revision: 3 }));
      expect(options.applySessionSnapshot).not.toHaveBeenCalled();
      act(() => c.callbacks.onWorkspaces([], { epoch: "E", revision: 3 }));
      expect(options.setWorkspaces).not.toHaveBeenCalled();
    });

    test("a standby heartbeat asks for no catalogue: there is nothing to heal towards", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onConnectionState("ready"));
      act(() => c.callbacks.onPresence({
        ...presence,
        control: "standby",
        catalogVersion: { epoch: "E", sessions: 7, workspaces: 2 },
      }));
      expect(options.noteCatalogRevisions).not.toHaveBeenCalled();
    });

    test("onPresence unpaired tears down this machine but keeps its pairing", async () => {
      await mountConnected();
      const c = client();
      await act(async () => {
        c.callbacks.onPresence({ ...presence, unpaired: true });
        await drain();
      });
      expect(saveCredentials).toHaveBeenCalled();
      expect(discardPendingContinuation).toHaveBeenCalled();
      expect(discardPendingPrompt).toHaveBeenCalled();
      expect(options.resetCatalog).toHaveBeenCalled();
      expect(options.resetConversation).toHaveBeenCalled();
      expect(options.resetTimeline).toHaveBeenCalled();
      expect(result.current.phase).toBe("revoked");
      expect(result.current.credentials).toEqual(credentials);
      expect(options.clientRef.current).toBeNull();
    });

    test.each(["user_disconnect", "system_sleep", "app_exit"])(
      "desktop %s stops retries and clears this machine's mirrored catalogue",
      async (reason) => {
        await mountConnected();
        const c = client();
        act(() =>
          c.callbacks.onPresence({
            ...presence,
            online: false,
            disconnected: true,
            reason,
          }),
        );
        expect(c.close).toHaveBeenCalledWith("UserInitiated");
        expect(options.clientRef.current).toBeNull();
        expect(options.resetCatalog).toHaveBeenCalled();
        expect(options.resetConversation).toHaveBeenCalled();
        expect(options.resetTimeline).toHaveBeenCalled();
        expect(result.current.phase).toBe("stopped");
        expect(result.current.credentials).toEqual(credentials);
      });

    test("onSessions closes the conversation when the selected session is gone", async () => {
      await mountConnected();
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessions([presenceSession("s2")]));
      expect(options.applySessionSnapshot).toHaveBeenCalledWith(
        [
          {
            sessionId: "s2",
            threadId: "t-s2",
            title: "Title s2",
            streaming: false,
          },
        ],
        undefined,
      );
      expect(options.closeConversation).toHaveBeenCalled();
    });

    test("onSessions applies streaming for the selected session", async () => {
      await mountConnected();
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessions([presenceSession("s1", true)]));
      expect(options.applySessionStreaming).toHaveBeenCalledWith("s1", true);
    });

    test("onSessions with an empty list applies a non-streaming selected session", async () => {
      await mountConnected();
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessions([]));
      expect(options.applySessionStreaming).toHaveBeenCalledWith("s1", false);
    });

    /**
     * The row-level catalogue lane does the same three things a snapshot does:
     * retire the merge's own casualties, keep the open conversation consistent
     * with the row that just arrived, and close it when its row was removed. A
     * packet the gate refuses — or one that arrives while another device holds
     * control — must not touch the screen at all.
     */
    test("a row-level packet keeps the open conversation consistent with its row", async () => {
      await mountConnected();
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessionDelta!({
        full: false,
        rows: [presenceSession("s1", true)],
        removed: [],
      }));
      expect(options.applySessionDelta).toHaveBeenCalled();
      expect(options.applySessionStreaming).toHaveBeenCalledWith("s1", true);
      expect(options.closeConversation).not.toHaveBeenCalled();
    });

    test("a packet that removes the open conversation closes it", async () => {
      await mountConnected();
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessionDelta!({
        full: false,
        rows: [],
        removed: ["s1"],
      }));
      expect(options.closeConversation).toHaveBeenCalled();
      // No row to read a liveness flag from, so nothing is restated.
      expect(options.applySessionStreaming).not.toHaveBeenCalled();
    });

    test("a refused packet, or one with no conversation open, changes nothing", async () => {
      await mountConnected();
      cast<jest.Mock>(options.applySessionDelta).mockReturnValueOnce(false);
      options.selectedRef.current = "s1";
      act(() => client().callbacks.onSessionDelta!({
        full: true,
        rows: [presenceSession("s1", true)],
        removed: [],
      }));
      expect(options.applySessionStreaming).not.toHaveBeenCalled();
      expect(options.closeConversation).not.toHaveBeenCalled();

      // Nothing is open: the catalogue still merges, but no row of it is this
      // screen's, so the conversation controls stay as they are.
      options.selectedRef.current = "";
      act(() => client().callbacks.onSessionDelta!({
        full: false,
        rows: [presenceSession("s1", true)],
        removed: [],
      }));
      expect(options.applySessionStreaming).not.toHaveBeenCalled();
      expect(options.closeConversation).not.toHaveBeenCalled();
    });

    test("onFeatures updates capabilities", async () => {
      await mountConnected();
      act(() => client().callbacks.onFeatures(["file_transfer_v1", "prompt_receipt_v1"]));
      expect(result.current.fileTransferSupported).toBe(true);
      expect(result.current.promptReceiptSupported).toBe(true);
    });

    test("onReconnected restarts the lanes and refreshes this machine's state", async () => {
      await mountConnected();
      options.syncEngineRef.current = {
        restartAll: jest.fn(),
      } as unknown as SyncEngine;
      await act(async () => client().callbacks.onReconnected());
      expect(options.syncEngineRef.current!.restartAll).toHaveBeenCalledWith("reconnect");
      expect(options.refreshModels).toHaveBeenCalled();
      expect(options.refreshSessions).toHaveBeenCalled();
      expect(options.refreshWorkspaces).toHaveBeenCalled();
      expect(options.refreshSettings).toHaveBeenCalled();
    });

    test("onCredentials persists a refreshed credential set", async () => {
      await mountConnected();
      const refreshed = { ...credentials, userJwt: "new-jwt" };
      await act(async () => {
        await client().callbacks.onCredentials(refreshed);
      });
      expect(saveCredentials).toHaveBeenCalledWith(refreshed);
      expect(result.current.credentials).toEqual(refreshed);
    });

    test("onEventDecodeFailure reconciles the session", async () => {
      await mountConnected();
      act(() => client().callbacks.onEventDecodeFailure("s1", new Error("decode")));
      expect(options.reconcileSession).toHaveBeenCalledWith("s1", "resend");
    });

    test("live events and catalogue epochs reach their sinks on the current generation only", async () => {
      await mountConnected();
      const event = { type: "agent_start", data: "{}" } as StreamEvent;
      act(() => client().callbacks.onEvent(event, "s1"));
      expect(options.handleEvent).toHaveBeenCalledWith(event, "s1");
      act(() => client().callbacks.onCatalogEpoch("epoch-1"));
      expect(options.setCatalogEpoch).toHaveBeenCalledWith("epoch-1");
      act(() => client().callbacks.onWorkspaces([], 2));
      expect(options.setWorkspaces).toHaveBeenCalledWith([], 2);
    });

    test("recordError ignores transport errors and records non-transport errors", async () => {
      await mountConnected();
      act(() => result.current.recordError(new Error("plain transport")));
      expect(result.current.error).toBeNull();
      act(() => result.current.recordError(new Error("invalid_jwt")));
      expect(result.current.error).toBe("invalid_jwt");
    });

    test("onError routes through recordError", async () => {
      await mountConnected();
      act(() => client().callbacks.onError(new Error("invalid_jwt")));
      expect(result.current.error).toBe("invalid_jwt");
    });
  });

  describe("lifecycle controls", () => {
    test("a visible session is declared to this machine's client", async () => {
      await mountConnected();
      act(() => result.current.setVisibleSession("s1"));
      expect(client().setVisibleSession).toHaveBeenCalledWith("s1");
    });

    test("holding or releasing the socket reaches the client", async () => {
      await mountConnected();
      const c = client();
      act(() => result.current.setAppActive(false));
      expect(c.setAppActive).toHaveBeenLastCalledWith(false);
      act(() => result.current.setAppActive(true));
      expect(c.setAppActive).toHaveBeenLastCalledWith(true);
    });

    test("a desktop backgrounded at connect time is not left holding a socket", async () => {
      cast<jest.Mock>(loadCredentials).mockResolvedValue(credentials);
      render();
      await flush();
      act(() => result.current.setAppActive(false));
      expect(client().setAppActive).toHaveBeenLastCalledWith(false);
    });

    test("recover probes this machine's own socket", async () => {
      await mountConnected();
      const c = client();
      await act(async () => { await result.current.recover("foreground"); });
      expect(c.recoverNow).toHaveBeenCalledWith("foreground");
    });

    test("a fatal client is rebuilt on recover, not probed", async () => {
      await mountConnected();
      const previous = client();
      previous.connectionState = "failed";
      await act(async () => { await result.current.recover("request-failure"); });
      // `recoverNow` is a no-op for a terminal client, so probing would leave
      // the conversation and the composer dead until the app was killed. The
      // state machine's own answer is a fresh client with the same credentials.
      expect(previous.recoverNow).not.toHaveBeenCalled();
      expect(previous.shutdown).toHaveBeenCalled();
      expect(options.clientRef.current).not.toBe(previous);
      expect(client().open).toHaveBeenCalled();
      expect(client().connectionState).toBe("ready");
    });

    test("a revoked client is not rebuilt by a retry", async () => {
      await mountConnected();
      const previous = client();
      previous.connectionState = "revoked";
      await act(async () => { await result.current.recover("request-failure"); });
      // A revoked pairing needs a new pair, not another connection attempt.
      expect(options.clientRef.current).toBe(previous);
      expect(previous.open).toHaveBeenCalledTimes(1);
    });

    test("a recovery that fails after a reconnect is reported rather than swallowed", async () => {
      const warn = jest.spyOn(console, "warn").mockImplementation(() => {});
      try {
        options.syncEngineRef.current = cast({
          restartAll: () => {
            throw new RemoteApiError("recovery exploded", "invalid_remote_credential", 401);
          },
        });
        await mountConnected();
        act(() => client().callbacks.onReconnected());
        await flush();
        // The reconnect is only complete once the lanes it restarts are
        // actually rebuilt; a failure there must reach the user.
        expect(result.current.error).toBe("recovery exploded");
        expect(warn).toHaveBeenCalledWith("[remote] unexpected non-transport error", expect.anything());
      } finally {
        warn.mockRestore();
      }
    });

    test("recover does nothing while the app is not in the foreground", async () => {
      await mountConnected();
      const c = client();
      cast<{ currentState: string }>(AppState).currentState = "background";
      await act(async () => { await result.current.recover("network-restored"); });
      expect(c.recoverNow).not.toHaveBeenCalled();
    });

    test("a recovery whose socket is replaced mid-probe does not refresh the new one", async () => {
      await mountConnected();
      const c = client();
      cast<jest.Mock>(options.refreshModels).mockClear();
      let release!: () => void;
      c.recoverNow.mockImplementationOnce(() => new Promise<void>(done => { release = done; }));

      let pending!: Promise<void>;
      act(() => { pending = result.current.recover("foreground"); });
      // The phone moved on while the old socket was still being probed: the
      // refresh belongs to the connection that asked for it, not to whatever
      // replaced it.
      options.clientRef.current = cast({ close: jest.fn(), shutdown: jest.fn(async () => ({ complete: true, pendingTasks: [] })), waitTasks: jest.fn(), requestRetry: jest.fn() });
      await act(async () => { release(); await pending; });
      expect(options.refreshModels).not.toHaveBeenCalled();
    });

    test("a failed recovery is reported instead of leaving the machine silently stale", async () => {
      const warn = jest.spyOn(console, "warn").mockImplementation(() => {});
      try {
        await mountConnected();
        client().recoverNow.mockRejectedValueOnce(
          new RemoteApiError("probe exploded", "remote_service_misconfigured", 503));
        await act(async () => { await result.current.recover("network-restored"); });
        // A probe that failed for a reason the machine cannot retry past is the
        // user's to know about; swallowing it would leave a stale screen with no
        // way to find out why.
        expect(warn).toHaveBeenCalledWith(
          "[remote] unexpected non-transport error", expect.anything(),
        );
        expect(result.current.error).toBe("probe exploded");
      } finally {
        warn.mockRestore();
      }
    });

    test("a session activity frame reaches this machine's own sink", async () => {
      await mountConnected();
      const activity: SessionActivity[] = [{ sessionId: "s1", lastMessageAt: 7 }];
      const version: SnapshotVersion = { epoch: "epoch", revision: 3 };
      act(() => client().callbacks.onSessionActivity(activity, version));
      expect(options.applySessionActivity).toHaveBeenCalledWith(activity, version);
    });

    test("a desktop whose agent comes back re-reads the catalogue it missed", async () => {
      await mountConnected();
      const c = client();
      cast<jest.Mock>(options.refreshModels).mockClear();
      // The machine answered while its agent was down: nothing was readable.
      act(() => c.callbacks.onPresence({ ...presence, agentAvailable: false }));
      expect(options.refreshModels).not.toHaveBeenCalled();

      // The agent is back and the connection is ready, so the missed state is
      // read now rather than waiting for the next heartbeat to notice.
      await act(async () => {
        c.callbacks.onPresence({ ...presence, agentAvailable: true });
        await drain();
      });
      expect(options.refreshModels).toHaveBeenCalled();
      expect(options.refreshSessions).toHaveBeenCalled();
    });

    /**
     * Re-pointing this runtime at a different pairing is not a reconnection.
     *
     * The credentials name a different pair, so everything this runtime mirrored
     * from the old one — the catalogue, the open conversation, the transcript —
     * belongs to a machine the phone is no longer on. Carrying it across would
     * show one machine's sessions under another's name.
     */
    test("connecting to a different pairing clears what the old one mirrored", async () => {
      await mountConnected();
      // The old pairing leaves content behind that must not survive the move.
      act(() => client().callbacks.onConnectionState("ready"));
      cast<jest.Mock>(options.refreshSettings).mockClear();

      options.desktopId = "desktop-2";
      cast<jest.Mock>(loadCredentials).mockResolvedValue({
        ...credentials, pairId: "pair-2", expectedDesktopId: "desktop-2",
      });
      cast<jest.Mock>(options.resetCatalog).mockClear();
      await act(async () => {
        renderer!.update(createElement(Harness));
        await drain();
      });

      expect(options.resetCatalog).toHaveBeenCalledTimes(1);
      expect(options.resetConversation).toHaveBeenCalledTimes(1);
      expect(options.resetTimeline).toHaveBeenCalledTimes(1);
      // The mirror is gone and the new pairing's own connection took its place:
      // whatever the phone reads now is read from the machine it moved to.
      expect(result.current.credentials?.pairId).toBe("pair-2");
      expect(client().credentials).toEqual(
        expect.objectContaining({ pairId: "pair-2" }),
      );
    });

    test("unmount closes this machine's socket", async () => {
      await mountConnected();
      const c = client();
      await act(async () => {
        renderer!.unmount();
        renderer = null;
        await drain();
      });
      expect(c.close).toHaveBeenCalled();
      expect(options.clientRef.current).toBeNull();
    });
  });

  describe("presence heartbeat interval", () => {
    beforeEach(() => { jest.useFakeTimers(); });
    afterEach(() => { jest.useRealTimers(); });

    test("interval refreshes presence while ready", async () => {
      await mountConnected();
      act(() => {
        client().callbacks.onConnectionState("ready");
        client().callbacks.onPresence({ ...presence, lastHeartbeatTs: Date.now() / 1000 });
      });
      expect(result.current.desktopOnline).toBe(true);
      act(() => { jest.advanceTimersByTime(11_000); });
      expect(result.current.desktopOnline).toBe(true);
    });

    test("interval clears desktop online while not ready", async () => {
      await mountConnected();
      act(() => client().callbacks.onConnectionState("reconnecting"));
      act(() => { jest.advanceTimersByTime(11_000); });
      expect(result.current.desktopOnline).toBe(false);
    });
  });

  /**
   * A phone that has never reached its desktop.
   *
   * The transport has two words for it — `connecting` while an attempt is in
   * flight, `reconnecting` between them — and both are also its words for a
   * healthy connection on its way back, so the screen had nothing to say but
   * "connecting" for as long as the pairing was left alone, while the client
   * quietly retried behind its own timers. This is the clock that ends it, and
   * the two ordinary paths, which must not change.
   */
  describe("a desktop that never answers", () => {
    beforeEach(() => { jest.useFakeTimers(); });
    afterEach(() => { jest.useRealTimers(); });

    test("nothing answered for the whole budget, so the wait ends as a terminal", async () => {
      mockOpenNeverAnswers = true;
      await mountConnected();
      expect(result.current.phase).toBe("connecting");
      expect(result.current.desktopUnanswered).toBe(false);
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS - 1); });
      expect(result.current.desktopUnanswered).toBe(false);
      act(() => { jest.advanceTimersByTime(1); });
      expect(result.current.desktopUnanswered).toBe(true);
    });

    // Ordinary path one: a connection that answers is never one that waited.
    test("a connection that answers never reaches that state", async () => {
      await mountConnected();
      expect(result.current.phase).toBe("ready");
      expect(result.current.hasConnectedContent).toBe(true);
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS * 3); });
      expect(result.current.desktopUnanswered).toBe(false);
    });

    // Ordinary path two: connected and then lost. This desktop has answered
    // before, so the ordinary reconnect is still the true story — however long
    // it takes to come back.
    test("a connection that was up and dropped keeps the reconnect story", async () => {
      await mountConnected();
      act(() => client().callbacks.onConnectionState("reconnecting"));
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS * 3); });
      expect(result.current.phase).toBe("reconnecting");
      expect(result.current.desktopUnanswered).toBe(false);
    });

    // Nothing is attempted while the app is away, so time spent there is not
    // evidence that the desktop is silent.
    test("a backgrounded phone does not run down the budget", async () => {
      mockOpenNeverAnswers = true;
      await mountConnected();
      act(() => { result.current.setAppActive(false); });
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS * 3); });
      expect(result.current.desktopUnanswered).toBe(false);
      act(() => { result.current.setAppActive(true); });
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS); });
      expect(result.current.desktopUnanswered).toBe(true);
    });

    // The retry on that page asks for a new attempt, so it gets a new window
    // rather than the same verdict on the same frame.
    test("a manual retry gets a fresh budget", async () => {
      mockOpenNeverAnswers = true;
      await mountConnected();
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS); });
      expect(result.current.desktopUnanswered).toBe(true);
      await act(async () => {
        await result.current.recover("request-failure");
        await drain();
      });
      expect(result.current.desktopUnanswered).toBe(false);
      act(() => { jest.advanceTimersByTime(FIRST_ANSWER_BUDGET_MS); });
      expect(result.current.desktopUnanswered).toBe(true);
    });
  });

  describe("interrupted and superseded attempts", () => {
    test("a replaced client cannot write credentials or reconcile sessions", async () => {
      await mountConnected();
      const first = client();
      await act(async () => {
        await first.callbacks.onCredentials({ ...credentials, userJwt: "first" });
        await drain();
      });
      cast<jest.Mock>(saveCredentials).mockClear();
      // A second connect (a re-pair) supersedes the first generation.
      await act(async () => {
        await first.callbacks.onCredentials({ ...credentials, userJwt: "late" });
        await drain();
      });
      expect(saveCredentials).toHaveBeenCalledWith({ ...credentials, userJwt: "late" });
      act(() => first.callbacks.onEventDecodeFailure("s1", new Error("decode")));
      expect(options.reconcileSession).toHaveBeenCalledWith("s1", "resend");
    });

    test("a bootstrap that lands after unmount never connects", async () => {
      let resolveCredentials: (value: RemoteCredentials | null) => void = () => undefined;
      cast<jest.Mock>(loadCredentials).mockReturnValue(
        new Promise<RemoteCredentials | null>((resolve) => { resolveCredentials = resolve; }),
      );
      render();
      await act(async () => {
        renderer!.unmount();
        renderer = null;
        resolveCredentials(credentials);
        await drain();
      });
      expect(options.clientRef.current).toBeNull();
    });

    test("a credential rotation that lands after teardown is not adopted", async () => {
      await mountConnected();
      const c = client();
      act(() => c.callbacks.onPresence({ ...presence, unpaired: true }));
      cast<jest.Mock>(saveCredentials).mockClear();
      await act(async () => {
        await c.callbacks.onCredentials({ ...credentials, userJwt: "late" });
        await drain();
      });
      expect(saveCredentials).not.toHaveBeenCalled();
      expect(result.current.credentials).toEqual(credentials);
    });
  });

  test("unmount uses bounded shutdown and keeps observing cleanup after a timeout", async () => {
    const warn = jest.spyOn(console, "warn").mockImplementation(() => {});
    let finish!: (result: { complete: boolean; pendingTasks: string[] }) => void;
    try {
      await mountConnected();
      const c = client();
      c.shutdown.mockResolvedValueOnce({ complete: false, pendingTasks: ["connection-close"] });
      c.waitTasks.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
      await act(async () => { renderer!.unmount(); renderer = null; await drain(); });
      expect(c.shutdown).toHaveBeenCalledWith(2_000, "UserInitiated");
      expect(c.waitTasks).toHaveBeenCalledTimes(1);
      expect(options.clientRef.current).toBeNull();
      expect(warn).toHaveBeenCalledWith("remote_cleanup_timeout", ["connection-close"]);
      await act(async () => { finish({ complete: true, pendingTasks: [] }); await drain(); });
      expect(c.open).toHaveBeenCalledTimes(1);
    } finally { warn.mockRestore(); }
  });

  test("a cleanup that fails after the timeout is logged, not reported as done", async () => {
    const warn = jest.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await mountConnected();
      const c = client();
      const failure = new Error("connection already gone");
      // The budget expired, and the observer that was left watching the real
      // work then sees it fail: the client stays "closing" until it is released
      // by a success, so the failure has to be said out loud.
      c.shutdown.mockResolvedValueOnce({ complete: false, pendingTasks: ["connection-close"] });
      c.waitTasks.mockReturnValueOnce(Promise.reject(failure));
      await act(async () => { renderer!.unmount(); renderer = null; await drain(); });
      expect(warn).toHaveBeenCalledWith("remote_cleanup_failed", failure);
    } finally { warn.mockRestore(); }
  });

  test("a shutdown that throws is logged once, and the screen still lets go", async () => {
    const warn = jest.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await mountConnected();
      const c = client();
      const failure = new Error("transport closed");
      c.shutdown.mockRejectedValueOnce(failure);
      // Leaving the conversation must not depend on the desktop answering the
      // goodbye: a local failure is reported and the runtime moves on.
      act(() => c.callbacks.onPresence({ ...presence, disconnected: true }));
      await act(async () => { await drain(); });
      expect(warn).toHaveBeenCalledWith("remote_cleanup_failed", failure);
      expect(result.current.phase).toBe("stopped");
    } finally { warn.mockRestore(); }
  });

  test("explicit desktop offline retires the UI before its cleanup budget completes", async () => {
    await mountConnected();
    const c = client();
    let finish!: (result: { complete: boolean; pendingTasks: string[] }) => void;
    c.shutdown.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    act(() => c.callbacks.onPresence({ ...presence, disconnected: true }));
    expect(result.current.phase).toBe("stopped");
    expect(options.clientRef.current).toBeNull();
    expect(c.shutdown).toHaveBeenCalledWith(2_000, "UserInitiated");
    await act(async () => { finish({ complete: true, pendingTasks: [] }); await drain(); });
    expect(c.waitTasks).not.toHaveBeenCalled();
  });

});

