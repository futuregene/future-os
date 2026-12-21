import type { ComponentProps } from "react";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { Pressable, Text } from "react-native";
import type { RemoteControls } from "../../../remote/RemoteContext";
import type { PersistentSnapshot } from "../../../remote/types";
import { PersistentComposerControl } from "../composer/PersistentComposerControl";

jest.mock("lucide-react-native", () => ({ Infinity: () => null }));
jest.mock("../../../theme/ThemeContext", () => ({
  useTheme: () => ({
    colors: {
      accent: "#0a7", danger: "#d33", ink: "#111", inkMuted: "#666", inkSoft: "#888", line: "#ccc", surface: "#fff",
    },
  }),
}));

const t = ((key: string) => key) as ComponentProps<typeof PersistentComposerControl>["t"];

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

function controls(getPersistent: jest.Mock, controlPersistent: jest.Mock): RemoteControls {
  return {
    selectedSessionId: "s1",
    capabilities: new Set(["persistent_v1"]),
    getPersistent,
    controlPersistent,
  } as unknown as RemoteControls;
}

async function render(remote: RemoteControls, draft = "把测试修完") {
  let tree!: ReactTestRenderer;
  await act(async () => {
    tree = create(createElement(PersistentComposerControl, { draft, remote, t }));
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

afterEach(() => {
  jest.restoreAllMocks();
});

test("capability gating hides the control from an older host", async () => {
  const remote = controls(jest.fn(), jest.fn());
  remote.capabilities = new Set();
  const tree = await render(remote);
  expect(tree.root.findAllByType(Pressable)).toHaveLength(0);
  act(() => tree.unmount());
});

test("an active task opens details and pauses with the revision", async () => {
  const next = snapshot({ phase: "paused", enabled: true, pauseReason: "user_pause" });
  const getPersistent = jest.fn(async () => snapshot({}));
  const controlPersistent = jest.fn(async () => next);
  const tree = await render(controls(getPersistent, controlPersistent));

  act(() => press(tree, "chat.persistentTitle").props.onPress());
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "修复失败的测试")).toBe(true);
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "12.00")).toBe(false);

  const pause = action(tree, "chat.persistentAction.pause");
  await act(async () => {
    await pause.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", { action: "pause", reason: "user_pause", expectedRevision: 4 });
  act(() => tree.unmount());
});

test("turning the mode off leaves a resumable task and the sheet offers resume", async () => {
  const off = snapshot({ phase: "paused", enabled: false, pauseReason: "user_off" });
  const getPersistent = jest.fn(async () => off);
  const controlPersistent = jest.fn(async () => snapshot({}));
  const tree = await render(controls(getPersistent, controlPersistent));

  act(() => press(tree, "chat.persistentTitle").props.onPress());
  const resume = action(tree, "chat.persistentAction.resume");
  expect(resume).toBeTruthy();

  await act(async () => {
    await resume.props.onPress();
  });
  expect(controlPersistent).toHaveBeenCalledWith("s1", { action: "resume", expectedRevision: 4 });
  act(() => tree.unmount());
});

test("a completed task can start a new objective from the sheet", async () => {
  const done = snapshot({ phase: "done", enabled: false });
  const getPersistent = jest.fn(async () => done);
  const tree = await render(controls(getPersistent, jest.fn()));

  act(() => press(tree, "chat.persistentTitle").props.onPress());
  const start = action(tree, "chat.persistentDone");
  expect(start).toBeTruthy();
  act(() => start.props.onPress());
  expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.persistentObjective")).toBe(true);
  act(() => tree.unmount());
});
