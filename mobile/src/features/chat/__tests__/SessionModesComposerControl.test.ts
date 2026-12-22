import type { ComponentProps } from "react";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { PersistentSnapshot, SessionComputerUseState } from "../../../remote/types";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Pressable, Text, TextInput } from "react-native";
import { SessionModesComposerControl } from "../composer/SessionModesComposerControl";

jest.mock("lucide-react-native", () => ({
  Infinity: () => null,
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

function snapshot(overrides: Partial<NonNullable<PersistentSnapshot["task"]>>): PersistentSnapshot {
  return {
    enabled: overrides.enabled ?? true,
    task: {
      id: "p1",
      revision: 4,
      generation: 2,
      phase: "active",
      enabled: true,
      objective: "修复失败的测试",
      progress: "已修复 2 个",
      rounds: 3,
      spentMicros: 12_000_000,
      limits: { maxRounds: 12, maxDurationMs: 1_800_000 },
      ...overrides,
    },
  };
}

const cuaOff: SessionComputerUseState = { enabled: false, globalEnabled: true, effective: false };

function controls(
  getPersistent: jest.Mock,
  controlPersistent: jest.Mock,
  options?: {
    capabilities?: string[];
    cua?: SessionComputerUseState;
    setCua?: jest.Mock;
  },
): RemoteControls {
  const cua = options?.cua ?? cuaOff;
  return {
    selectedSessionId: "s1",
    capabilities: new Set(options?.capabilities ?? ["persistent_v1", "computer_use_v1"]),
    getPersistent,
    controlPersistent,
    getSessionComputerUse: jest.fn(async () => cua),
    setSessionComputerUse: options?.setCua ?? jest.fn(async (_sessionId: string, enabled: boolean) => ({
      enabled,
      globalEnabled: cua.globalEnabled,
      effective: enabled && cua.globalEnabled,
    })),
  } as unknown as RemoteControls;
}

async function render(remote: RemoteControls, draft = "把测试修完") {
  let tree!: ReactTestRenderer;
  await act(async () => {
    tree = create(createElement(SessionModesComposerControl, { draft, remote, t }));
    await Promise.resolve();
  });
  return tree;
}

function press(tree: ReactTestRenderer, label: string) {
  const node = tree.root.findAll(item => item.props.accessibilityLabel === label && typeof item.props.onPress === "function")[0];
  expect(node).toBeTruthy();
  return node!;
}

function action(tree: ReactTestRenderer, label: string) {
  const text = tree.root.findAllByType(Text).find(node => node.props.children === label);
  expect(text).toBeTruthy();
  let node = text!.parent;
  while (node && typeof node.props.onPress !== "function")
    node = node.parent;
  expect(node).toBeTruthy();
  return node!;
}

function openMenu(tree: ReactTestRenderer) {
  act(() => press(tree, "chat.sessionModesTrigger").props.onPress());
}

afterEach(() => {
  jest.restoreAllMocks();
});

test("capability gating hides the control from an older host", async () => {
  const remote = controls(jest.fn(), jest.fn(), { capabilities: [] });
  const tree = await render(remote);
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});

test("one icon opens a menu containing both execution modes", async () => {
  const tree = await render(controls(jest.fn(async () => snapshot({})), jest.fn()));
  const triggers = tree.root.findAll(item => item.props.accessibilityLabel === "chat.sessionModesTrigger" && typeof item.props.onPress === "function");
  expect(triggers).toHaveLength(1);
  openMenu(tree);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.sessionModesTitle")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.persistentTitle")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.computerUseTitle")).toBe(true);
  act(() => tree.unmount());
});

test("an active task opens details and pauses with the revision", async () => {
  const next = snapshot({ phase: "paused", enabled: true, pauseReason: "user_pause" });
  const getPersistent = jest.fn(async () => snapshot({}));
  const controlPersistent = jest.fn(async () => next);
  const tree = await render(controls(getPersistent, controlPersistent));

  openMenu(tree);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "修复失败的测试")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "12.00")).toBe(false);

  const pause = action(tree, "chat.persistentAction.pause");
  await act(async () => {
    await pause.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", { action: "pause", reason: "user_pause", expectedRevision: 4 });
  act(() => tree.unmount());
});

test("turning the mode off leaves a resumable task and the menu offers resume", async () => {
  const off = snapshot({ phase: "paused", enabled: false, pauseReason: "user_off" });
  const getPersistent = jest.fn(async () => off);
  const controlPersistent = jest.fn(async () => snapshot({}));
  const tree = await render(controls(getPersistent, controlPersistent));

  openMenu(tree);
  const resume = action(tree, "chat.persistentAction.resume");
  expect(resume).toBeTruthy();

  await act(async () => {
    await resume.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", { action: "resume", expectedRevision: 4 });
  act(() => tree.unmount());
});

test("a completed task starts a fresh run without asking for an objective", async () => {
  const done = snapshot({ phase: "done", enabled: false });
  const started = snapshot({ phase: "active", enabled: true, objective: "整理发布说明" });
  const getPersistent = jest.fn(async () => done);
  const controlPersistent = jest.fn(async () => started);
  const tree = await render(controls(getPersistent, controlPersistent), "");

  openMenu(tree);
  const start = action(tree, "chat.persistentStart");
  expect(start).toBeTruthy();
  await act(async () => {
    await start.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", {
    action: "start",
    rootUserEntryId: "composer",
    expectedRevision: 4,
  });
  expect(tree.root.findAllByType(TextInput)).toHaveLength(0);
  act(() => tree.unmount());
});

test("a clarification question stays open and sends the answer as the start input", async () => {
  const asking = snapshot({ phase: "active", enabled: true, objective: "", clarification: "你想先处理哪个模块？" });
  const resolved = snapshot({ phase: "active", enabled: true, objective: "修复桌面设置页" });
  const controlPersistent = jest.fn(async () => resolved);
  const tree = await render(controls(jest.fn(async () => asking), controlPersistent), "");

  openMenu(tree);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "你想先处理哪个模块？")).toBe(true);
  const input = tree.root.findByType(TextInput);
  act(() => input.props.onChangeText("修复桌面设置页"));
  const submit = action(tree, "chat.persistentAnswerSubmit");
  await act(async () => {
    await submit.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", {
    action: "start",
    answer: "修复桌面设置页",
    rootUserEntryId: "composer",
    expectedRevision: 4,
  });
  act(() => tree.unmount());
});

test("the same menu toggles the conversation Computer Use opt-in", async () => {
  const setCua = jest.fn(async (_sessionId: string, enabled: boolean) => ({
    enabled,
    globalEnabled: true,
    effective: enabled,
  }));
  const tree = await render(controls(jest.fn(async () => snapshot({})), jest.fn(), { setCua }));
  openMenu(tree);
  const toggle = tree.root.findAll(item => item.props.accessibilityRole === "switch")[0]!;
  expect(toggle).toBeTruthy();
  expect(toggle.props.accessibilityState.checked).toBe(false);
  await act(async () => {
    await toggle.props.onPress();
  });
  expect(setCua).toHaveBeenCalledWith("s1", true);
  expect(tree.root.findAll(item => item.props.accessibilityRole === "switch")[0]!.props.accessibilityState.checked).toBe(true);
  act(() => tree.unmount());
});

test("an enabled conversation stays checked while the global Computer Use switch is off", async () => {
  const tree = await render(controls(jest.fn(async () => snapshot({})), jest.fn(), {
    cua: { enabled: true, globalEnabled: false, effective: false },
  }));
  openMenu(tree);
  const toggle = tree.root.findAll(item => item.props.accessibilityRole === "switch")[0]!;
  expect(toggle.props.accessibilityState.checked).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.computerUseGlobalOff")).toBe(true);
  act(() => tree.unmount());
});
