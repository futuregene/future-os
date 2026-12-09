import { createElement } from "react";
import { act, create, type ReactTestInstance, type ReactTestRenderer } from "react-test-renderer";
import type { FusionConfiguration, FusionSettings } from "@future-os/thread-projection";
import type { RemoteModel } from "../../../remote/types";
import { FusionSettingsPage } from "../FusionSettingsPage";

jest.mock("lucide-react-native", () => ({ Check: () => null, ChevronDown: () => null, Trash2: () => null, X: () => null }));
jest.mock("react-native-safe-area-context", () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 0, left: 0, right: 0 }),
}));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) =>
      (values ? `${key}:${JSON.stringify(values)}` : key),
  }),
}));

const models: RemoteModel[] = [
  { id: "deepseek-flash", provider: "future", label: "DeepSeek Flash", thinkingLevels: ["default", "low", "high"], defaultThinkingLevel: "default" },
  { id: "glm-5.3-flash", provider: "future", label: "GLM 5.3 Flash", thinkingLevels: ["default", "high"], defaultThinkingLevel: "default" },
  { id: "qwen3.7-plus", provider: "future", label: "Qwen 3.7 Plus" },
];

function configuration(): FusionConfiguration {
  return {
    version: 3,
    panel: [
      { model: "future/glm-5.3-flash", thinking_level: "default" },
      { model: "future/qwen3.7-plus", thinking_level: "high" },
    ],
    moderator: { model: "future/deepseek-flash", thinking_level: "default" },
    step_timeout_secs: 60,
    run_timeout_secs: 600,
  };
}

let snapshot: FusionSettings;
let updateMock: jest.Mock;
const mockRemote = {
  desktopReadable: true,
  desktopSettingsRevision: 0,
  capabilities: new Set<string>(["fusion_settings_v1"]),
  getFusionSettings: jest.fn(async () => ({ ...snapshot, configuration: structuredClone(snapshot.configuration) })),
  listSettingsModels: jest.fn(async () => [...models]),
  listProviders: jest.fn(async () => ({
    builtin: [{ id: "future", name: "Future 平台", baseUrl: "", hasApiKey: true, modelCount: 3, requiresBaseUrl: false }],
    custom: [],
  })),
  updateFusionSettings: (...args: unknown[]) => updateMock(...args),
};
jest.mock("../../../remote/RemoteContext", () => ({ useRemoteControls: () => mockRemote }));

/**
 * The Fusion settings editor.
 *
 * Every write is a full configuration with the revision it was read at, so the
 * tests assert the payload — a save carries the edited draft, an add carries a
 * blank participant, a picker rewrites only its own field — rather than only the
 * strings the page paints.
 */
describe("FusionSettingsPage", () => {
  let tree: ReactTestRenderer | undefined;

  beforeEach(() => {
    snapshot = { enabled: true, configuration: configuration(), revision: 3 };
    updateMock = jest.fn(async (patch: { configuration?: FusionConfiguration }) => ({
      enabled: true,
      configuration: patch.configuration ?? configuration(),
      revision: 4,
    }));
    mockRemote.getFusionSettings.mockClear();
    mockRemote.listSettingsModels.mockClear();
    mockRemote.listProviders.mockClear();
  });

  afterEach(() => {
    if (tree) act(() => tree!.unmount());
    tree = undefined;
  });

  async function render(): Promise<ReactTestRenderer> {
    await act(async () => {
      tree = create(createElement(FusionSettingsPage));
    });
    return tree!;
  }

  function strings(node: ReactTestInstance | ReactTestRenderer): string[] {
    const out: string[] = [];
    const walk = (value: unknown): void => {
      if (value == null) return;
      if (typeof value === "string") { out.push(value); return; }
      if (typeof value === "number") { out.push(String(value)); return; }
      if (Array.isArray(value)) { value.forEach(walk); return; }
      const instance = value as ReactTestInstance;
      if (instance.children) { instance.children.forEach(walk); return; }
    };
    if ("root" in node) walk(node.root);
    else walk(node);
    return out;
  }

  function pressable(label: string): ReactTestInstance {
    const found = tree!.root.findAll(node =>
      typeof node.props.onPress === "function" && node.props.accessibilityLabel === label &&
      node.props.accessibilityState?.disabled !== true)[0];
    if (!found) throw new Error(`no pressable labelled ${label}`);
    return found;
  }

  function pressableStarting(prefix: string): ReactTestInstance {
    const found = tree!.root.findAll(node =>
      typeof node.props.onPress === "function" && typeof node.props.accessibilityLabel === "string" &&
      node.props.accessibilityLabel.startsWith(prefix))[0];
    if (!found) throw new Error(`no pressable labelled ${prefix}…`);
    return found;
  }

  function option(text: string): ReactTestInstance {
    const found = tree!.root.findAll(node =>
      node.props.accessibilityRole === "radio" && strings(node).includes(text))[0];
    if (!found) throw new Error(`no option ${text}`);
    return found;
  }

  function saveButton(): ReactTestInstance {
    return tree!.root.findAll(node =>
      typeof node.props.onPress === "function" && node.props.accessibilityLabel === "desktopSettings.fusionSave")[0]!;
  }

  test("the editor shows the host's configuration with its names resolved", async () => {
    const renderer = await render();
    const painted = strings(renderer);
    expect(painted).toContain("desktopSettings.fusionModerator");
    expect(painted).toContain("desktopSettings.fusionParticipant:{\"number\":1}");
    expect(painted).toContain("Future 平台/DeepSeek Flash");
    expect(painted).toContain("Future 平台/Qwen 3.7 Plus");
    // Nothing has changed, so saving is not offered.
    expect(saveButton().props.accessibilityState.disabled).toBe(true);
  });

  test("a picked model replaces only that role, and saving sends the draft", async () => {
    await render();
    act(() => pressable("desktopSettings.fusionModerator · desktopSettings.fusionModel").props.onPress());
    act(() => option("GLM 5.3 Flash").props.onPress());
    expect(strings(tree!)).toContain("Future 平台/GLM 5.3 Flash");

    await act(async () => { saveButton().props.onPress(); await Promise.resolve(); });
    expect(updateMock).toHaveBeenCalledTimes(1);
    const patch = updateMock.mock.calls[0]![0] as { expected_revision: number; configuration: FusionConfiguration };
    expect(patch.expected_revision).toBe(3);
    expect(patch.configuration.moderator.model).toBe("future/glm-5.3-flash");
    expect(patch.configuration.panel.map(entry => entry.model)).toEqual(["future/glm-5.3-flash", "future/qwen3.7-plus"]);
    expect(strings(tree!)).toContain("desktopSettings.fusionSaved");
  });

  test("a picked thinking level keeps the model and the other role untouched", async () => {
    await render();
    act(() => pressableStarting("desktopSettings.fusionModerator · desktopSettings.fusionThinking").props.onPress());
    act(() => option("high").props.onPress());
    await act(async () => { saveButton().props.onPress(); await Promise.resolve(); });
    const patch = updateMock.mock.calls[0]![0] as { configuration: FusionConfiguration };
    expect(patch.configuration.moderator).toEqual({ model: "future/deepseek-flash", thinking_level: "high" });
  });

  test("a participant can be added and removed", async () => {
    await render();
    act(() => pressable("desktopSettings.fusionAddParticipant").props.onPress());
    expect(strings(tree!)).toContain("desktopSettings.fusionParticipant:{\"number\":3}");
    // A blank participant is an incomplete configuration, so saving is withheld.
    expect(strings(tree!)).toContain("desktopSettings.fusionParticipantRequired");
    expect(saveButton().props.accessibilityState.disabled).toBe(true);

    act(() => pressableStarting("desktopSettings.fusionRemoveParticipant").props.onPress());
    expect(strings(tree!)).not.toContain("desktopSettings.fusionParticipant:{\"number\":3}");
    expect(saveButton().props.accessibilityState.disabled).toBe(true);
  });

  test("the enabled switch writes without touching the configuration", async () => {
    await render();
    const toggle = tree!.root.findAll(node =>
      typeof node.props.onValueChange === "function" && node.props.accessibilityLabel === "desktopSettings.fusionEnabled")[0]!;
    await act(async () => { toggle.props.onValueChange(false); await Promise.resolve(); });
    expect(updateMock).toHaveBeenCalledWith({ expected_revision: 3, configuration: undefined, enabled: false });
  });

  test("a refused save reports the host's message", async () => {
    updateMock.mockRejectedValueOnce(new Error("revision_conflict"));
    await render();
    act(() => pressable("desktopSettings.fusionModerator · desktopSettings.fusionModel").props.onPress());
    act(() => option("GLM 5.3 Flash").props.onPress());
    await act(async () => { saveButton().props.onPress(); await Promise.resolve(); });
    expect(strings(tree!)).toContain("revision_conflict");
  });

  test("a newer host revision locks the editor until it is reloaded", async () => {
    await render();
    act(() => pressable("desktopSettings.fusionAddParticipant").props.onPress());
    // The host moved on while this draft was open: the next read is a newer
    // revision than the save returned, which is what marks the conflict.
    snapshot = { ...snapshot, revision: 9 };
    updateMock.mockResolvedValueOnce({ enabled: true, configuration: configuration(), revision: 4 });
    await act(async () => { saveButton().props.onPress(); await Promise.resolve(); });
    await act(async () => { await Promise.resolve(); });
    expect(strings(tree!)).toContain("desktopSettings.fusionConflict");
    expect(saveButton().props.accessibilityState.disabled).toBe(true);

    act(() => pressable("desktopSettings.fusionReload").props.onPress());
    expect(strings(tree!)).not.toContain("desktopSettings.fusionConflict");
  });

  test("an unreadable desktop shows the resource status instead of an editor", async () => {
    mockRemote.desktopReadable = false;
    try {
      await render();
      expect(strings(tree!)).not.toContain("desktopSettings.fusionModerator");
    } finally {
      mockRemote.desktopReadable = true;
    }
  });
});
