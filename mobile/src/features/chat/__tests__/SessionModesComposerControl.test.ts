import type { ComponentProps } from "react";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { SessionComputerUseState } from "../../../remote/types";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Pressable, Text } from "react-native";
import { SessionModesComposerControl } from "../composer/SessionModesComposerControl";

jest.mock("../../../version.generated", () => ({ IS_RELEASE: false }));
jest.mock("react-native-safe-area-context", () =>
  jest.requireActual("react-native-safe-area-context/jest/mock").default);
jest.mock("lucide-react-native", () => ({
  Users: () => null,
  MousePointer2: () => null,
  SlidersHorizontal: () => null,
}));
jest.mock("../../../theme/ThemeContext", () => ({
  useTheme: () => ({
    colors: {
      accent: "#0a7", danger: "#d33", ink: "#111", inkMuted: "#666", inkSoft: "#888", line: "#ccc", surface: "#fff",
    },
  }),
}));

const t = ((key: string) => key) as ComponentProps<typeof SessionModesComposerControl>["t"];

const cuaOff: SessionComputerUseState = { enabled: false, globalEnabled: true, effective: false };

function controls(
  options?: {
    capabilities?: string[];
    cua?: SessionComputerUseState;
    setCua?: jest.Mock;
  },
): RemoteControls {
  const cua = options?.cua ?? cuaOff;
  return {
    selectedSessionId: "s1",
    getSessionMultiAgent: jest.fn(async () => ({ available: true, enabled: false })),
    setSessionMultiAgent: jest.fn(async (_id: string, enabled: boolean) => ({ available: true, enabled })),
    setDraftMultiAgent: jest.fn(),
    draftMultiAgent: false,
    capabilities: new Set(options?.capabilities ?? ["computer_use_v1"]),
    getSessionComputerUse: jest.fn(async () => cua),
    setSessionComputerUse: options?.setCua ?? jest.fn(async (_sessionId: string, enabled: boolean) => ({
      enabled,
      globalEnabled: cua.globalEnabled,
      effective: enabled && cua.globalEnabled,
    })),
  } as unknown as RemoteControls;
}

async function render(remote: RemoteControls) {
  let tree!: ReactTestRenderer;
  await act(async () => {
    tree = create(createElement(SessionModesComposerControl, { remote, t }));
    await Promise.resolve();
  });
  return tree;
}

function press(tree: ReactTestRenderer, label: string) {
  const node = tree.root.findAll(item => item.props.accessibilityLabel === label && typeof item.props.onPress === "function")[0];
  expect(node).toBeTruthy();
  return node!;
}

function openMenu(tree: ReactTestRenderer) {
  act(() => press(tree, "chat.sessionModesTriggerComputerUse").props.onPress());
}

afterEach(() => {
  jest.restoreAllMocks();
});

test("capability gating hides the control from an older host", async () => {
  const tree = await render(controls({ capabilities: [] }));
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});

test("a draft with no session can opt in without contacting the Agent", async () => {
  const remote = { ...controls({ capabilities: ["multi_agent_v1"] }), selectedSessionId: "", draft: true };
  const tree = await render(remote);
  act(() => press(tree, "chat.sessionModesTriggerTeam").props.onPress());
  act(() => press(tree, "chat.multiAgentEnable").props.onPress());
  expect(remote.setDraftMultiAgent).toHaveBeenCalledWith(true);
  expect(remote.getSessionMultiAgent).not.toHaveBeenCalled();
  expect(remote.setSessionMultiAgent).not.toHaveBeenCalled();
  act(() => tree.unmount());
});

test("collaboration works without Computer Use, even if an earlier read finishes after the toggle", async () => {
  const remote = controls({ capabilities: ["multi_agent_v1", "computer_use_v1"], cua: { ...cuaOff, globalEnabled: false } });
  const tree = await render(remote);
  let finish!: () => void;
  jest.mocked(remote.getSessionMultiAgent).mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ available: true, enabled: false });
  }));
  act(() => press(tree, "chat.sessionModesTriggerTeam").props.onPress());
  await act(async () => press(tree, "chat.multiAgentEnable").props.onPress());
  expect(remote.setSessionMultiAgent).toHaveBeenCalledWith("s1", true);
  await act(async () => finish());
  expect(press(tree, "chat.multiAgentDisable").props["aria-checked"]).toBe(true);
  act(() => tree.unmount());
});

test("both switches share one menu; a failed write keeps the original state", async () => {
  const remote = controls({ capabilities: ["multi_agent_v1", "computer_use_v1"] });
  jest.mocked(remote.setSessionMultiAgent).mockRejectedValueOnce(new Error("timeout"));
  const tree = await render(remote);
  await act(async () => press(tree, "chat.sessionModesTriggerBoth").props.onPress());
  const titles = tree.root.findAllByType(Text).map(node => node.props.children);
  expect(titles).toContain("chat.multiAgentTitle");
  expect(titles.indexOf("chat.computerUseTitle")).toBeGreaterThan(titles.indexOf("chat.multiAgentTitle"));
  await act(async () => press(tree, "chat.multiAgentEnable").props.onPress());
  expect(press(tree, "chat.multiAgentEnable").props["aria-checked"]).toBe(false);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.sessionModeFailed")).toBe(true);
  act(() => tree.unmount());
});

test("a child session cannot delegate again", async () => {
  const remote = controls({ capabilities: ["multi_agent_v1"] });
  jest.mocked(remote.getSessionMultiAgent).mockResolvedValue({ available: false, enabled: false });
  const tree = await render(remote);
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});

test("one icon opens a menu containing only Computer Use", async () => {
  const remote = controls();
  const tree = await render(remote);
  expect(remote.getSessionMultiAgent).not.toHaveBeenCalled();
  const triggers = tree.root.findAll(item => item.props.accessibilityLabel === "chat.sessionModesTriggerComputerUse" && typeof item.props.onPress === "function");
  expect(triggers).toHaveLength(1);
  openMenu(tree);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.sessionModesTitle")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.computerUseTitle")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.computerUseHint")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.persistentTitle")).toBe(false);
  expect((remote as unknown as { getPersistent?: unknown }).getPersistent).toBeUndefined();
  expect((remote as unknown as { controlPersistent?: unknown }).controlPersistent).toBeUndefined();
  act(() => tree.unmount());
});

test("the menu toggles the conversation Computer Use opt-in", async () => {
  const setCua = jest.fn(async (_sessionId: string, enabled: boolean) => ({
    enabled,
    globalEnabled: true,
    effective: enabled,
  }));
  const tree = await render(controls({ setCua }));
  openMenu(tree);
  const toggle = tree.root.findAll(item => item.props.accessibilityRole === "switch" && item.props.accessibilityLabel.startsWith("chat.computerUse"))[0]!;
  expect(toggle).toBeTruthy();
  expect(toggle.props["aria-checked"]).toBe(false);
  await act(async () => {
    await toggle.props.onPress();
  });
  expect(setCua).toHaveBeenCalledWith("s1", true);
  expect(tree.root.findAll(item => item.props.accessibilityRole === "switch" && item.props.accessibilityLabel.startsWith("chat.computerUse"))[0]!.props["aria-checked"]).toBe(true);
  act(() => tree.unmount());
});

test("hides the control while the global Computer Use switch is off", async () => {
  const tree = await render(controls({ cua: { enabled: true, globalEnabled: false, effective: false } }));
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});

test("hides the control when the model does not accept images", async () => {
  const tree = await render(controls({ cua: { enabled: true, globalEnabled: true, effective: true, modelSupportsImages: false } }));
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});
