// @vitest-environment jsdom
import type { FusionSettings, FusionSettingsPatch } from "@future-os/thread-projection";
import type { AgentModelOption } from "../../integrations/agent/agentClient";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLanguage } from "../../i18n";
import { FusionSettingsPage, RemoteFusionSettingsPage } from "./FusionSettingsPage";
import { useUnsavedGuardHost } from "./unsavedGuard";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const remotes = vi.hoisted(() => ({
  request: vi.fn(),
  providers: vi.fn(),
  invalidation: vi.fn(),
}));
vi.mock("../remote-peer/remotePeerClient", () => ({
  requestRemotePeer: remotes.request,
  listRemoteProviders: remotes.providers,
}));
vi.mock("../remote-peer/remoteHostCatalog", () => ({
  useHostCatalogueInvalidation: (desktopId: string | null, onChange: (domain: string) => void) => {
    remotes.invalidation(desktopId, onChange);
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

const MODELS: AgentModelOption[] = [
  { id: "deepseek-flash", label: "DeepSeek Flash", provider: "future", thinkingLevels: ["default", "medium", "high"] },
  { id: "glm-5.3-flash", label: "GLM 5.3 Flash", provider: "future", thinkingLevels: ["default", "medium", "high"] },
  { id: "tiny-flash", label: "Tiny Flash", provider: "future", thinkingLevels: ["default"] },
];

function role(model: string, thinking = "high") {
  return { model: `future/${model}`, thinking_level: thinking };
}

/** Three participants: a removal is the cheapest edit that changes the draft. */
const SETTINGS: FusionSettings = {
  enabled: true,
  revision: 3,
  configuration: {
    version: 2,
    moderator: role("deepseek-flash"),
    panel: [role("deepseek-flash"), role("glm-5.3-flash"), role("deepseek-flash", "medium")],
    step_timeout_secs: 120,
    run_timeout_secs: 600,
  },
};

function makeSource(
  save = vi.fn(async (patch: { configuration?: FusionSettings["configuration"]; enabled?: boolean }) => ({
    ...SETTINGS,
    enabled: patch.enabled ?? SETTINGS.enabled,
    configuration: patch.configuration ?? SETTINGS.configuration,
    revision: SETTINGS.revision + 1,
  })),
) {
  return {
    load: async () => SETTINGS,
    save,
    models: async () => MODELS,
    providers: async () => ({ builtin: [], custom: [] }),
  };
}

type Source = ReturnType<typeof makeSource>;

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  setLanguage("en");
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
});

/** The surface that owns navigation: it guards its own "leave" action. */
function Harness({ onLeave, source }: { onLeave: () => void; source: Source }) {
  const guard = useUnsavedGuardHost();
  const [leaves, setLeaves] = useState(0);
  return (
    <>
      <button
        data-leave
        onClick={() => guard.api.confirm(() => {
          setLeaves(value => value + 1);
          onLeave();
        })}
        type="button"
      >
        leave
      </button>
      <span data-leaves={leaves} />
      <FusionSettingsPage guard={guard.api} source={source} />
      {guard.dialog}
    </>
  );
}

async function flush() {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 0));
  });
}

async function mount(source: Source = makeSource(), onLeave = vi.fn()) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  await act(async () => {
    root.render(<Harness onLeave={onLeave} source={source} />);
  });
  await flush();
  return { container, onLeave, source };
}

function button(container: HTMLElement, label: string) {
  return [...container.querySelectorAll("button")].find(item => item.textContent?.trim() === label)!;
}

async function click(container: HTMLElement, label: string) {
  await act(async () => {
    button(container, label).click();
  });
  await flush();
}

function dialogTitle(container: HTMLElement) {
  return [...container.querySelectorAll("[role=dialog] h2")].map(item => item.textContent);
}

function saveAction(container: HTMLElement) {
  return button(container, "Save model configuration") as HTMLButtonElement;
}

function removeParticipant(container: HTMLElement, index: number) {
  return container.querySelector<HTMLButtonElement>(`[aria-label="Remove Participant ${index}"]`)!;
}

describe("fusion settings save bar", () => {
  it("keeps the save action in a bar that says where the draft stands", async () => {
    const { container } = await mount();

    const save = saveAction(container);
    expect(save.disabled).toBe(true);
    expect(save.closest(".sticky") !== null).toBe(true);
    expect(container.textContent).toContain("Changes apply only after you save.");
  });

  it("enables the action and says the draft is unsaved as soon as it changes", async () => {
    const { container } = await mount();

    await act(async () => removeParticipant(container, 3).click());
    await flush();

    expect(saveAction(container).disabled).toBe(false);
    expect(container.textContent).toContain("Unsaved changes");
    expect(container.textContent).not.toContain("Changes apply only after you save.");
  });
});

describe("fusion settings unsaved guard", () => {
  it("leaves without a prompt when nothing was edited", async () => {
    const { container, onLeave } = await mount();

    await click(container, "leave");

    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(dialogTitle(container)).toEqual([]);
  });

  it("asks before dropping a draft, and staying keeps it", async () => {
    const { container, onLeave, source } = await mount();

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "leave");

    expect(dialogTitle(container)).toEqual(["Save your changes?"]);
    expect(container.textContent).toContain("Fusion model configuration has edits you haven't saved.");
    expect(onLeave).not.toHaveBeenCalled();

    await click(container, "Keep editing");

    expect(dialogTitle(container)).toEqual([]);
    expect(onLeave).not.toHaveBeenCalled();
    // The draft survived the question.
    expect(saveAction(container).disabled).toBe(false);
    expect(source.save).not.toHaveBeenCalled();
  });

  it("saves from the prompt and only then leaves", async () => {
    const { container, onLeave, source } = await mount();

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "leave");
    await click(container, "Save and leave");

    expect(source.save).toHaveBeenCalledTimes(1);
    expect((source.save.mock.calls[0]![0] as { configuration?: { panel: unknown[] } }).configuration?.panel).toHaveLength(2);
    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(dialogTitle(container)).toEqual([]);
  });

  it("leaves without saving when the draft is discarded", async () => {
    const { container, onLeave, source } = await mount();

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "leave");
    await click(container, "Discard changes");

    expect(source.save).not.toHaveBeenCalled();
    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(dialogTitle(container)).toEqual([]);
  });

  it("stays on the page when the save the prompt asked for fails", async () => {
    const save = vi.fn(async () => {
      throw new Error("host refused");
    });
    const { container, onLeave } = await mount(makeSource(save));

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "leave");
    await click(container, "Save and leave");

    expect(onLeave).not.toHaveBeenCalled();
    expect(dialogTitle(container)).toEqual([]);
    expect(container.textContent).toContain("host refused");
  });
});

/** The picker panel is this app's `SelectMenu`, which draws no role of its own. */
function openPicker(container: HTMLElement, label: string) {
  const trigger = container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  expect(trigger, `a control labelled "${label}"`).toBeTruthy();
  act(() => trigger!.click());
}

function panelRows() {
  return [...document.querySelectorAll<HTMLButtonElement>("div.shadow-panel button")];
}

function pick(label: string) {
  const row = panelRows().find(item => item.textContent?.includes(label));
  expect(row, `a picker row titled "${label}" among ${panelRows().map(item => item.textContent).join(" | ")}`).toBeTruthy();
  act(() => row!.click());
}

describe("fusion settings pickers", () => {
  beforeEach(() => {
    remotes.request.mockReset();
    remotes.providers.mockReset();
    remotes.invalidation.mockReset();
  });

  it("opens each picker from its own trigger and closes it on an outside press", async () => {
    const { container } = await mount();

    openPicker(container, "Moderator · Model");
    expect(panelRows().length, "the model picker lists the catalogue").toBeGreaterThan(0);
    act(() => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    expect(panelRows(), "an outside press closes the model picker").toHaveLength(0);

    openPicker(container, "Moderator · Thinking level");
    expect(panelRows().length, "the thinking picker lists the model's levels").toBeGreaterThan(0);
    act(() => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    expect(panelRows(), "an outside press closes the thinking picker").toHaveLength(0);
  });

  it("keeps a thinking level the new model also offers, and falls back when it does not", async () => {
    const { container, source } = await mount();

    openPicker(container, "Moderator · Model");
    pick("GLM 5.3 Flash");
    expect(container.querySelector<HTMLButtonElement>("button[aria-label=\"Moderator · Model\"]")?.textContent).toContain("GLM 5.3 Flash");
    await click(container, "Save model configuration");
    let patch = source.save.mock.calls[0]![0] as FusionSettingsPatch;
    expect(patch.configuration?.moderator, "high is offered by GLM too, so it survives the change").toEqual({ model: "future/glm-5.3-flash", thinking_level: "high" });

    openPicker(container, "Moderator · Model");
    pick("Tiny Flash");
    await click(container, "Save model configuration");
    patch = source.save.mock.calls[1]![0] as FusionSettingsPatch;
    expect(patch.configuration?.moderator, "the new model has no high level, so its first level is used").toEqual({ model: "future/tiny-flash", thinking_level: "default" });
  });

  it("picks a thinking level for a participant", async () => {
    const { container, source } = await mount();

    openPicker(container, "Participant 1 · Thinking level");
    pick("medium");
    await click(container, "Save model configuration");

    const patch = source.save.mock.calls[0]![0] as FusionSettingsPatch;
    expect(patch.configuration?.panel[0]).toEqual({ model: "future/deepseek-flash", thinking_level: "medium" });
    expect(patch.configuration?.panel[1], "the other participants keep their levels").toEqual(role("glm-5.3-flash"));
  });

  it("changes the moderator from its own picker", async () => {
    const { container, source } = await mount();

    openPicker(container, "Moderator · Model");
    pick("Tiny Flash");
    await click(container, "Save model configuration");

    const patch = source.save.mock.calls[0]![0] as FusionSettingsPatch;
    expect(patch.configuration?.moderator.model).toBe("future/tiny-flash");
    expect(patch.configuration?.panel, "the moderator change leaves the panel untouched").toHaveLength(3);
  });
});

describe("fusion settings participant list", () => {
  beforeEach(() => {
    remotes.request.mockReset();
    remotes.providers.mockReset();
    remotes.invalidation.mockReset();
  });

  it("adds participants up to five and asks for the model each new one needs", async () => {
    const { container } = await mount();

    await click(container, "Add participant");
    expect(container.textContent).toContain("Participant 4");
    // A fresh row carries no model, so the draft becomes unsaveable until one is chosen.
    expect(saveAction(container).disabled, "a new empty row blocks saving").toBe(true);
    expect(container.textContent).toContain("Choose a model for every participant.");

    await click(container, "Add participant");
    expect(container.textContent).toContain("Participant 5");
    expect(button(container, "Add participant").disabled, "the list stops at five participants").toBe(true);
  });

  it("rebuilds the draft from the host's newer configuration", async () => {
    let revision = 3;
    const load = vi.fn(async () => ({ ...SETTINGS, revision: revision++ }));
    const save = vi.fn(async (patch: { configuration?: FusionSettings["configuration"]; enabled?: boolean }) => ({
      ...SETTINGS,
      revision: revision++,
      enabled: patch.enabled ?? SETTINGS.enabled,
      configuration: patch.configuration ?? SETTINGS.configuration,
    }));
    const { container } = await mount({ load, save, models: async () => MODELS, providers: async () => ({ builtin: [], custom: [] }) });

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "Save model configuration");
    expect(container.textContent, "a snapshot newer than the saved one is a conflict").toContain("Settings changed elsewhere. Reload before saving.");

    await click(container, "Reload");
    expect(container.textContent, "reloading clears the conflict").not.toContain("Settings changed elsewhere. Reload before saving.");
    expect(container.textContent, "the host's three-participant configuration is back").toContain("Participant 3");
    expect(saveAction(container).disabled, "a freshly loaded configuration has nothing to save").toBe(true);
  });

  it("turns fusion off from the page's own switch", async () => {
    const { container, source } = await mount();

    const toggle = container.querySelector<HTMLButtonElement>("[role=switch]");
    expect(toggle?.getAttribute("aria-checked"), "fusion starts enabled").toBe("true");
    await act(async () => toggle!.click());
    await flush();

    const patch = source.save.mock.calls[0]![0] as FusionSettingsPatch;
    expect(patch).toEqual({ expected_revision: 3, configuration: undefined, enabled: false });
    expect(source.save, "saving the switch does not rewrite the model draft").toHaveBeenCalledTimes(1);
  });
});

describe("remote fusion settings", () => {
  beforeEach(() => {
    remotes.request.mockReset();
    remotes.providers.mockReset();
    remotes.invalidation.mockReset();
    remotes.providers.mockResolvedValue({ builtin: [], custom: [] });
    remotes.request.mockImplementation(async (_desktopId, request: { type: string }) => {
      if (request.type === "get_fusion_settings")
        return SETTINGS;
      if (request.type === "list_settings_models")
        return { models: MODELS };
      if (request.type === "update_fusion_settings")
        return { ...SETTINGS, revision: SETTINGS.revision + 1, enabled: false };
      throw new Error(`unexpected request ${request.type}`);
    });
  });

  function peer(over: Partial<RemotePeer> = {}): RemotePeer {
    return { desktopId: "desk-2", pairId: "p1", name: null, icon: null, connected: true, stopped: false, error: null, bridgeInstanceId: "b-1", features: [], agentAvailable: true, control: "active", ...over };
  }

  async function mountRemote(target: RemotePeer = peer()) {
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    roots.push({ container, root });
    await act(async () => {
      root.render(<RemoteFusionSettingsPage peer={target} />);
    });
    await flush();
    return { container, peer: target };
  }

  it("reads the page from the host that owns it and follows that host's catalogue", async () => {
    const { container } = await mountRemote();
    expect(remotes.request).toHaveBeenCalledWith("desk-2", { type: "get_fusion_settings" }, "list");
    expect(remotes.request).toHaveBeenCalledWith("desk-2", { type: "list_settings_models" }, "list");
    expect(remotes.invalidation).toHaveBeenCalledWith("desk-2", expect.any(Function));
    const readCount = () => remotes.request.mock.calls.filter(([, request]) => (request as { type: string }).type === "get_fusion_settings").length;
    expect(readCount()).toBe(1);
    const onChange = remotes.invalidation.mock.calls[0]![1] as (domain: string) => void;

    await act(async () => onChange("settings"));
    await flush();
    expect(readCount(), "a settings change on the host re-reads the page").toBe(2);

    await act(async () => onChange("themes"));
    await flush();
    expect(readCount(), "an unrelated domain leaves the page alone").toBe(2);
    expect(container.textContent).toContain("Moderator");
  });

  it("saves through the host's mutation lane, not a local one", async () => {
    const { container } = await mountRemote();

    const toggle = container.querySelector<HTMLButtonElement>("[role=switch]");
    await act(async () => toggle!.click());
    await flush();

    expect(remotes.request).toHaveBeenCalledWith(
      "desk-2",
      { type: "update_fusion_settings", fusionSettings: { expected_revision: 3, configuration: undefined, enabled: false } },
      "mutation",
    );
  });

  it("locks the page while another device drives that host", async () => {
    const { container } = await mountRemote(peer({ control: "standby" }));
    const toggle = container.querySelector<HTMLButtonElement>("[role=switch]");
    expect(toggle?.disabled, "a standby host cannot be edited through this device").toBe(true);
    expect(container.textContent).toContain("Moderator");
  });
});

describe("fusion settings under a conflict", () => {
  it("refuses to save a dirty draft over a newer snapshot the host already has", async () => {
    let revision = 3;
    let releaseReload: (() => void) | null = null;
    const load = vi.fn(async () => {
      // The second read is the post-save refresh; it is held open so the reader
      // can edit while the host's newer snapshot is still on the wire.
      if (revision === 5) {
        await new Promise<void>((resolve) => {
          releaseReload = resolve;
        });
      }
      return { ...SETTINGS, revision: revision++ };
    });
    const save = vi.fn(async (patch: { configuration?: FusionSettings["configuration"]; enabled?: boolean }) => ({
      ...SETTINGS,
      revision: revision++,
      enabled: patch.enabled ?? SETTINGS.enabled,
      configuration: patch.configuration ?? SETTINGS.configuration,
    }));
    const { container, onLeave } = await mount({ load, save, models: async () => MODELS, providers: async () => ({ builtin: [], custom: [] }) });

    await act(async () => removeParticipant(container, 3).click());
    await flush();
    await click(container, "Save model configuration");
    expect(save, "the first save went through").toHaveBeenCalledTimes(1);
    expect(releaseReload, "the refresh is still pending").not.toBeNull();

    // Edit while the newer snapshot is in flight: this draft is dirty, still
    // valid, and the snapshot is about to arrive.
    openPicker(container, "Participant 1 · Thinking level");
    pick("medium");
    await act(async () => releaseReload!());
    await flush();
    expect(container.textContent).toContain("Settings changed elsewhere. Reload before saving.");
    expect(saveAction(container).disabled, "a conflict cannot be saved over").toBe(true);

    await click(container, "leave");
    await click(container, "Save and leave");

    expect(save, "the conflict refused the guard's save too").toHaveBeenCalledTimes(1);
    expect(onLeave, "the page stays where the conflict is").not.toHaveBeenCalled();
    expect(dialogTitle(container), "the question closes on a refused save").toEqual([]);
    expect(container.textContent, "the page keeps saying why it refused").toContain("Settings changed elsewhere. Reload before saving.");
  });
});
