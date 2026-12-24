import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import type { ComputerUseStatus } from "../../../remote/types";
import { Button } from "../../../components/Button";
import { ComputerUseSettingsPage } from "../ComputerUseSettingsPage";

jest.mock("lucide-react-native", () => ({ ChevronRight: () => null }));
jest.mock("react-native-safe-area-context", () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) =>
      (values ? `${key}:${JSON.stringify(values)}` : key),
  }),
}));

function status(overrides: Partial<ComputerUseStatus> = {}): ComputerUseStatus {
  return {
    enabled: false,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/Users/me/Library/Application Support/FutureOS/Helpers/FutureOS Computer Use.app",
    socketPath: "/Users/me/.future/run/computer-use.sock",
    running: false,
    permissions: { screenRecording: false, accessibility: false, secureInput: false },
    helperVersion: "1.0.0",
    frontmost: null,
    error: null,
    ...overrides,
  };
}

let snapshot: ComputerUseStatus;
const mockRemote = {
  desktopReadable: true,
  desktopSettingsRevision: 0,
  getComputerUseStatus: jest.fn(async () => snapshot),
  setComputerUseEnabled: jest.fn(async (enabled: boolean) => {
    // Turning the switch on starts the helper; the status reply says whether
    // it came up.
    snapshot = { ...snapshot, enabled, running: snapshot.running || enabled };
    return snapshot;
  }),
  requestComputerUsePermissions: jest.fn(async () => snapshot),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote }));

let tree: ReactTestRenderer | undefined;

async function flush() {
  await act(async () => {
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
  });
}

function strings(): string[] {
  const out: string[] = [];
  const walk = (value: unknown): void => {
    if (value == null) return;
    if (typeof value === "string" || typeof value === "number") { out.push(String(value)); return; }
    if (Array.isArray(value)) { value.forEach(walk); return; }
    const node = value as { children?: unknown[] };
    node.children?.forEach(walk);
  };
  walk(tree!.root);
  return out;
}

function switchFor(label: string) {
  return tree!.root.findAll(node =>
    typeof node.props.onValueChange === "function" && node.props.accessibilityLabel === label)[0];
}

beforeEach(async () => {
  jest.clearAllMocks();
  snapshot = status();
  mockRemote.desktopReadable = true;
  await act(async () => {
    tree = create(createElement(ComputerUseSettingsPage));
  });
  await flush();
});

afterEach(() => {
  if (tree) act(() => tree!.unmount());
  tree = undefined;
});

describe("ComputerUseSettingsPage", () => {
  test("loads the paired desktop's global switch and hides permissions while it is off", () => {
    expect(mockRemote.getComputerUseStatus).toHaveBeenCalledTimes(1);
    const toggle = switchFor("desktopSettings.computerUse")!;
    expect(toggle.props.value).toBe(false);
    expect(strings()).not.toContain("desktopSettings.computerUsePermissionsTitle");
    expect(strings()).not.toContain("desktopSettings.computerUseStatusTitle");
  });

  test("turning it on writes the desktop switch and requests missing permissions", async () => {
    const toggle = switchFor("desktopSettings.computerUse")!;
    await act(async () => {
      toggle.props.onValueChange(true);
      await Promise.resolve();
    });
    await flush();

    expect(mockRemote.setComputerUseEnabled).toHaveBeenCalledWith(true);
    expect(mockRemote.requestComputerUsePermissions).toHaveBeenCalledTimes(1);
    expect(switchFor("desktopSettings.computerUse")!.props.value).toBe(true);
    expect(strings()).toContain("desktopSettings.computerUsePermissionsTitle");
    expect(strings()).toContain("desktopSettings.computerUseNotGranted");
    expect(strings()).toContain("desktopSettings.computerUseHelper");
    expect(strings()).toContain("desktopSettings.computerUseRunningValue · v1.0.0");
  });

  test("turning it on while the helper cannot start keeps the saved switch and does not claim the save failed", async () => {
    mockRemote.setComputerUseEnabled.mockImplementationOnce(async (enabled: boolean) => {
      snapshot = {
        ...snapshot,
        enabled,
        running: false,
        error: "could not launch Computer Use helper: nobody is signed in at this Mac's screen",
      };
      return snapshot;
    });
    const toggle = switchFor("desktopSettings.computerUse")!;
    await act(async () => {
      toggle.props.onValueChange(true);
      await Promise.resolve();
    });
    await flush();

    expect(mockRemote.setComputerUseEnabled).toHaveBeenCalledWith(true);
    // The helper is not running, so there is nothing to ask for permissions.
    expect(mockRemote.requestComputerUsePermissions).not.toHaveBeenCalled();
    expect(switchFor("desktopSettings.computerUse")!.props.value).toBe(true);
    expect(strings()).not.toContain("desktopSettings.saveFailed");
    expect(strings()).toContain("desktopSettings.computerUsePermissionRequestFailed");
    expect(strings().some(text => text.includes("nobody is signed in"))).toBe(true);
  });

  test("a failed permission prompt after a saved switch is not reported as a failed save", async () => {
    mockRemote.setComputerUseEnabled.mockImplementationOnce(async (enabled: boolean) => {
      snapshot = { ...snapshot, enabled, running: true };
      return snapshot;
    });
    mockRemote.requestComputerUsePermissions.mockRejectedValueOnce(new Error("helper did not start"));
    const toggle = switchFor("desktopSettings.computerUse")!;
    await act(async () => {
      toggle.props.onValueChange(true);
      await Promise.resolve();
    });
    await flush();

    expect(mockRemote.setComputerUseEnabled).toHaveBeenCalledWith(true);
    expect(mockRemote.requestComputerUsePermissions).toHaveBeenCalledTimes(1);
    expect(switchFor("desktopSettings.computerUse")!.props.value).toBe(true);
    expect(strings()).not.toContain("desktopSettings.saveFailed");
    expect(strings()).toContain("desktopSettings.computerUsePermissionRequestFailed");
  });

  test("a still-running helper with unreadable permission flags still asks for permissions", async () => {
    mockRemote.setComputerUseEnabled.mockImplementationOnce(async (enabled: boolean) => {
      snapshot = { ...snapshot, enabled, running: true };
      return snapshot;
    });
    const toggle = switchFor("desktopSettings.computerUse")!;
    await act(async () => {
      toggle.props.onValueChange(true);
      await Promise.resolve();
    });
    await flush();
    expect(mockRemote.requestComputerUsePermissions).toHaveBeenCalledTimes(1);
    expect(strings()).not.toContain("desktopSettings.computerUsePermissionRequestFailed");
  });

  test("a real save failure still reports that the save could not be confirmed", async () => {
    mockRemote.setComputerUseEnabled.mockRejectedValueOnce(new Error("desktop offline"));
    const toggle = switchFor("desktopSettings.computerUse")!;
    await act(async () => {
      toggle.props.onValueChange(true);
      await Promise.resolve();
    });
    await flush();
    expect(strings()).toContain("desktopSettings.saveFailed");
    expect(strings()).not.toContain("desktopSettings.computerUsePermissionRequestFailed");
  });

  test("shows unsupported platforms without offering another switch action", async () => {
    jest.clearAllMocks();
    act(() => tree!.unmount());
    snapshot = status({ platformSupported: false, helperInstalled: false, error: "no backend" });
    await act(async () => {
      tree = create(createElement(ComputerUseSettingsPage));
    });
    await flush();

    expect(strings()).toContain("desktopSettings.computerUsePlatformUnsupported");
    expect(strings()).toContain("no backend");
  });

  test("shows prerequisite checks with required and optional gaps", async () => {
    jest.clearAllMocks();
    act(() => tree!.unmount());
    snapshot = status({
      prerequisites: [
        { id: "helper", ok: false, required: true, detail: "helper not installed" },
        { id: "future_cli", ok: false, required: false, detail: "not found on PATH" },
      ],
    });
    await act(async () => {
      tree = create(createElement(ComputerUseSettingsPage));
    });
    await flush();
    expect(strings()).toContain("desktopSettings.computerUsePrerequisitesTitle");
    expect(strings()).toContain("desktopSettings.computerUsePrerequisiteHelper");
    expect(strings()).toContain("helper not installed");
    expect(strings()).toContain("desktopSettings.computerUsePrerequisiteMissing");
    expect(strings()).not.toContain("desktopSettings.computerUsePrerequisiteFutureCli");
    const expand = tree!.root.findAllByType(Button).find(button => button.props.label === "desktopSettings.advancedChecks")!;
    act(() => expand.props.onPress());
    expect(strings()).toContain("desktopSettings.computerUsePrerequisiteFutureCli");
    expect(strings()).toContain("desktopSettings.computerUsePrerequisiteOptionalMissing");
  });
});
