// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n, { setLanguage } from "../../i18n";
import { setFontSize } from "../../lib/fontSize";
import { DEFAULT_REPLY_DETAIL, getReplyDetail, setReplyDetail } from "../../lib/replyDisplay";
import { setThemeMode, setThemePalette } from "../../lib/theme";
import { AppearancePage } from "./AppearancePage";
import { PermissionPage } from "./PermissionPage";
import { ReplyPage } from "./ReplyPage";
import { SkillsPage } from "./SkillsPage";
import { StoragePage } from "./StoragePage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  availability: { available: true, code: null as string | null, resolved: true },
  isLinux: false,
  isWindows: true,
}));

vi.mock("../../integrations/agent/useSandboxAvailability", async importOriginal => ({
  ...await importOriginal<typeof import("../../integrations/agent/useSandboxAvailability")>(),
  useSandboxAvailability: () => mocks.availability,
}));
vi.mock("../../lib/platform", () => ({
  get isLinux() {
    return mocks.isLinux;
  },
  get isWindows() {
    return mocks.isWindows;
  },
}));

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  // The picker shows the *preference* ("system" until someone chooses), which
  // `i18n` keeps at module scope, so `changeLanguage("en")` was not enough: a
  // test that picked a language left the preference — and therefore the
  // picker — on that choice for whichever test ran next. Reset it through the
  // module's own setter.
  setLanguage("system");
  mocks.availability = { available: true, code: null, resolved: true };
  mocks.isLinux = false;
  mocks.isWindows = true;
  setThemeMode("system");
  setThemePalette("futureos");
  setFontSize("medium");
  // Back to the shipped level rather than whatever the last case left.
  setReplyDetail(DEFAULT_REPLY_DETAIL);
  setLanguage("system");
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
  setLanguage("system");
});

interface PageProps {
  approvalTier: "off" | "manual" | "sandbox" | "auto";
  futureSessionStatus: string;
  onChangeApprovalTier: (value: "off" | "manual" | "sandbox" | "auto") => void;
  autoUpgradeSkills: boolean;
  onToggleAutoUpgradeSkills: (value: boolean) => void;
  skillRecommend: boolean;
  onToggleSkillRecommend: (value: boolean) => void;
  choiceCards: boolean;
  onToggleChoiceCards: (value: boolean) => void;
  bellOnComplete: boolean;
  onToggleBellOnComplete: (value: boolean) => void;
  autoTitleFirstTurn: boolean;
  onToggleAutoTitleFirstTurn: (value: boolean) => void;
  archiveRunLogCleanup: boolean;
  onToggleArchiveRunLogCleanup: (value: boolean) => void;
  autoArchiveEnabled: boolean;
  onToggleAutoArchive: (value: boolean) => void;
  autoArchiveIdleDays: number;
  onChangeAutoArchiveIdleDays: (value: number) => void;
}

/**
 * The five settings pages are mounted in the order the old General page held
 * their rows, so the controls keep their relative order: the appearance page's
 * rings first, then permission, replies, skills and storage. Each page owns its
 * own props; this harness only feeds them the whole settings object.
 */
function mount(overrides: Partial<PageProps> = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  const props: PageProps = {
    approvalTier: "off",
    futureSessionStatus: "authenticated",
    onChangeApprovalTier: vi.fn(),
    autoUpgradeSkills: false,
    onToggleAutoUpgradeSkills: vi.fn(),
    skillRecommend: true,
    onToggleSkillRecommend: vi.fn(),
    choiceCards: false,
    onToggleChoiceCards: vi.fn(),
    bellOnComplete: true,
    onToggleBellOnComplete: vi.fn(),
    autoTitleFirstTurn: true,
    onToggleAutoTitleFirstTurn: vi.fn(),
    archiveRunLogCleanup: true,
    onToggleArchiveRunLogCleanup: vi.fn(),
    autoArchiveEnabled: false,
    onToggleAutoArchive: vi.fn(),
    autoArchiveIdleDays: 30,
    onChangeAutoArchiveIdleDays: vi.fn(),
    ...overrides,
  };
  act(() => {
    root.render(
      <>
        <AppearancePage
          bellOnComplete={props.bellOnComplete}
          onToggleBellOnComplete={props.onToggleBellOnComplete}
        />
        <PermissionPage
          approvalTier={props.approvalTier}
          futureSessionStatus={props.futureSessionStatus}
          onChangeApprovalTier={props.onChangeApprovalTier}
        />
        <ReplyPage
          autoTitleFirstTurn={props.autoTitleFirstTurn}
          choiceCards={props.choiceCards}
          onToggleAutoTitleFirstTurn={props.onToggleAutoTitleFirstTurn}
          onToggleChoiceCards={props.onToggleChoiceCards}
        />
        <SkillsPage
          autoUpgradeSkills={props.autoUpgradeSkills}
          onToggleAutoUpgradeSkills={props.onToggleAutoUpgradeSkills}
          onToggleSkillRecommend={props.onToggleSkillRecommend}
          skillRecommend={props.skillRecommend}
        />
        <StoragePage
          archiveRunLogCleanup={props.archiveRunLogCleanup}
          autoArchiveEnabled={props.autoArchiveEnabled}
          autoArchiveIdleDays={props.autoArchiveIdleDays}
          onChangeAutoArchiveIdleDays={props.onChangeAutoArchiveIdleDays}
          onToggleArchiveRunLogCleanup={props.onToggleArchiveRunLogCleanup}
          onToggleAutoArchive={props.onToggleAutoArchive}
        />
      </>,
    );
  });
  return { container, props };
}

function select(container: HTMLElement, index: number) {
  return container.querySelectorAll<HTMLSelectElement>("select")[index]!;
}

function choose(input: HTMLSelectElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

describe("appearancePage language picker", () => {
  it("reflects the active language and switches it", () => {
    const { container } = mount();
    const language = select(container, 0);

    // Nothing chosen yet, so the picker sits on "follow the system" (en-US here).
    expect(language.value).toBe("system");
    expect([...language.options].map(option => option.textContent)).toEqual(["Follow system", "中文", "English"]);

    choose(language, "zh");

    expect(i18n.language).toBe("zh");
    expect(document.documentElement.lang).toBe("zh-CN");
    // Stored so the next launch starts in the chosen language.
    expect(localStorage.getItem("future.language")).toBe("zh");
  });

  it("goes back to following the system without pinning a language", () => {
    const { container } = mount();

    choose(select(container, 0), "zh");
    choose(select(container, 0), "system");

    // jsdom's OS locale is en-US, so the system preference resolves to English.
    expect(i18n.language).toBe("en");
    expect(document.documentElement.lang).toBe("en");
    expect(localStorage.getItem("future.language")).toBe("system");
  });

  it("switches back to English and restores the document language", () => {
    const { container } = mount();

    choose(select(container, 0), "zh");
    choose(select(container, 0), "en");

    expect(i18n.language).toBe("en");
    expect(document.documentElement.lang).toBe("en");
  });
});

describe("appearancePage appearance picker", () => {
  it("reflects the active theme and switches the document palette", () => {
    const { container } = mount();
    const theme = select(container, 1);

    expect(theme.value).toBe("system");
    expect([...theme.options].map(option => option.textContent)).toEqual(["Light", "Dark", "System"]);

    choose(theme, "dark");

    expect(container.ownerDocument.documentElement.classList.contains("dark")).toBe(true);
    expect(localStorage.getItem("future.theme")).toBe("dark");
    expect(theme.value).toBe("dark");

    choose(theme, "light");

    expect(container.ownerDocument.documentElement.classList.contains("dark")).toBe(false);
    expect(localStorage.getItem("future.theme")).toBe("light");
  });
});

describe("appearancePage color theme picker", () => {
  const cards = (container: HTMLElement) =>
    [...container.querySelectorAll<HTMLButtonElement>("[role=radiogroup][aria-label='Color theme'] [role=radio]")];

  const toggle = (container: HTMLElement) =>
    container.querySelector<HTMLButtonElement>("button[aria-expanded]")!;

  const expand = (container: HTMLElement) => {
    act(() => toggle(container).click());
  };

  /** The one-window preview the row shows while it is collapsed. */
  const collapsedPreview = (container: HTMLElement) =>
    container.querySelector<HTMLElement>("[data-palette]");

  it("shows only the active palette until the catalogue is asked for", () => {
    const { container } = mount();

    expect(toggle(container).getAttribute("aria-expanded")).toBe("false");
    // Collapsed, there is nothing to choose between: no radio, one preview.
    expect(cards(container)).toHaveLength(0);
    expect(collapsedPreview(container)?.dataset.palette).toBe("futureos");
    expect(container.querySelector("[role=radiogroup]")).toBeNull();
    // The count is in the label, so the size of what is hidden is not a surprise.
    expect(toggle(container).textContent).toBe("Show all 14 color themes");
  });

  it("keeps the toggle in the row's control column, above the grid", () => {
    const { container } = mount();
    const row = toggle(container).closest("[role=radiogroup]") ?? null;

    // Collapsed: the control sits in the row, and no grid exists yet.
    expect(row).toBeNull();
    expect(toggle(container).closest("div[class*='py-3.5']")).not.toBeNull();

    expand(container);

    // Expanded: still in the row (not under the grid), and the grid follows it.
    const rowAfter = toggle(container).closest("div[class*='py-3.5']");
    expect(rowAfter).not.toBeNull();
    expect(toggle(container).closest("[role=radiogroup]")).toBeNull();

    const grid = container.querySelector("[role=radiogroup]")!;
    expect(rowAfter!.compareDocumentPosition(grid) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The grid is a sibling of the row, so the list's row divider does not cut
    // the row off from its own grid.
    expect(grid.parentElement).toBe(rowAfter!.parentElement);
  });

  it("offers every palette as a named radio, with the active one checked", () => {
    const { container } = mount();

    expand(container);

    expect(cards(container).map(card => card.getAttribute("aria-label")))
      .toEqual(["FutureOS", "Ayu", "Catppuccin", "Dracula", "Everforest", "Gruvbox", "Kanagawa", "Nightfox", "Nord", "One Dark", "Rosé Pine", "Solarized", "Tokyo Night", "Vesper"]);
    expect(cards(container).map(card => card.getAttribute("aria-checked")))
      .toEqual(cards(container).map((_, index) => String(index === 0)));
    expect(toggle(container).textContent).toBe("Show the current theme only");
  });

  it("paints each preview in its own palette while the app keeps the active one", () => {
    const { container } = mount();

    expand(container);

    // A card previews a palette by carrying its `data-palette`: the CSS blocks
    // match a nested preview as well as the root.
    expect(cards(container).map(card => card.dataset.palette))
      .toEqual(["futureos", "ayu", "catppuccin", "dracula", "everforest", "gruvbox", "kanagawa", "nightfox", "nord", "one-dark", "rose-pine", "solarized", "tokyo-night", "vesper"]);
    // ...and the app itself is still on the default.
    expect(document.documentElement.dataset.palette).toBe("futureos");
  });

  it("switches the palette and remembers it", () => {
    const { container } = mount();

    expand(container);
    const nord = container.querySelector<HTMLButtonElement>("[role=radio][aria-label='Nord']")!;
    act(() => nord.click());

    expect(document.documentElement.dataset.palette).toBe("nord");
    expect(localStorage.getItem("future.palette")).toBe("nord");
    expect(nord.getAttribute("aria-checked")).toBe("true");
    // Comparing themes means picking a few in a row: the catalogue stays open.
    expect(toggle(container).getAttribute("aria-expanded")).toBe("true");
    // The appearance choice is a separate axis and stays where it was.
    expect(localStorage.getItem("future.theme")).toBe("system");
    expect(select(container, 1).value).toBe("system");
  });

  it("leaves the light/dark palette alone when only the color theme changes", () => {
    const { container } = mount();

    expand(container);
    const dark = container.querySelector<HTMLButtonElement>("[role=radio][aria-label='Catppuccin']")!;
    act(() => dark.click());

    expect(container.ownerDocument.documentElement.classList.contains("dark")).toBe(false);
    expect(localStorage.getItem("future.palette")).toBe("catppuccin");
  });

  it("collapses back onto the palette that is now active", () => {
    const { container } = mount();

    expand(container);
    act(() => container.querySelector<HTMLButtonElement>("[role=radio][aria-label='Nord']")!.click());
    act(() => toggle(container).click());

    expect(cards(container)).toHaveLength(0);
    expect(collapsedPreview(container)?.dataset.palette).toBe("nord");
    expect(container.textContent).toContain("Nord");
  });

  it("restores the stored palette on mount, collapsed onto that palette", () => {
    setThemePalette("gruvbox");
    const { container } = mount();

    expect(collapsedPreview(container)?.dataset.palette).toBe("gruvbox");
    expect(container.textContent).toContain("Gruvbox");
    expect(document.documentElement.dataset.palette).toBe("gruvbox");
  });
});

describe("appearancePage font size picker", () => {
  it("reflects the active text size and scales the document", () => {
    const { container } = mount();
    const fontSize = select(container, 2);

    expect(fontSize.value).toBe("medium");
    expect([...fontSize.options].map(option => option.textContent)).toEqual(["Small", "Medium", "Large", "Extra large"]);
    expect(document.documentElement.style.getPropertyValue("--app-font-scale")).toBe("1");

    choose(fontSize, "xlarge");

    expect(fontSize.value).toBe("xlarge");
    expect(document.documentElement.style.getPropertyValue("--app-font-scale")).toBe("1.35");
    expect(localStorage.getItem("future.fontSize")).toBe("xlarge");

    choose(fontSize, "small");

    expect(document.documentElement.style.getPropertyValue("--app-font-scale")).toBe("0.85");
    expect(localStorage.getItem("future.fontSize")).toBe("small");
  });
});

describe("appearancePage model output level", () => {
  it("offers default and detailed, opens on default, and remembers the choice", () => {
    const { container } = mount();
    // The fifth picker: language, theme, text size, model output, approval.
    const level = select(container, 3);

    expect(level.value).toBe("default");
    expect([...level.options].map(option => option.value)).toEqual(["default", "detailed"]);
    expect([...level.options].map(option => option.textContent)).toEqual(["Default", "Detailed"]);
    expect(container.textContent).toContain("shows its final answer");

    choose(level, "detailed");

    expect(getReplyDetail()).toBe("detailed");
    expect(localStorage.getItem("future.reply.detail")).toBe("detailed");
    // The row's own words follow the level it is on.
    expect(container.textContent).toContain("keeps everything");

    choose(level, "default");
    expect(getReplyDetail()).toBe("default");
    expect(localStorage.getItem("future.reply.detail")).toBe("default");
  });
});

describe("permissionPage approval tier picker", () => {
  it("reports every tier change to the settings owner", () => {
    const onChangeApprovalTier = vi.fn();
    const { container } = mount({ approvalTier: "off", onChangeApprovalTier });
    const tier = select(container, 4);

    expect(tier.value).toBe("off");
    expect([...tier.options].map(option => option.value)).toEqual(["manual", "sandbox", "auto", "off"]);

    choose(tier, "manual");
    expect(onChangeApprovalTier).toHaveBeenLastCalledWith("manual");
    choose(tier, "auto");
    expect(onChangeApprovalTier).toHaveBeenLastCalledWith("auto");
  });

  it.each(["signed_out", "invalid", "checking"])("gates automatic review for %s without changing a pending preference", (futureSessionStatus) => {
    const { container } = mount({ approvalTier: "auto", futureSessionStatus });
    const tier = select(container, 4);
    expect(tier.value).toBe(futureSessionStatus === "checking" ? "auto" : "sandbox");
    expect([...tier.options].find(option => option.value === "auto")!.disabled).toBe(true);
    expect([...tier.options].find(option => option.value === "sandbox")!.disabled).toBe(false);
  });

  it("enables the sandbox option when the sandbox is available", () => {
    const { container } = mount({ approvalTier: "sandbox" });
    const sandbox = [...select(container, 4).options].find(option => option.value === "sandbox")!;

    expect(sandbox.disabled).toBe(false);
    expect(sandbox.textContent).toBe("Sandboxed");
  });

  it("disables the sandbox option and explains it while the probe is unresolved", () => {
    mocks.availability = { available: false, code: null, resolved: false };
    const { container } = mount();

    const sandbox = [...select(container, 4).options].find(option => option.value === "sandbox")!;
    expect(sandbox.disabled).toBe(true);
    expect(sandbox.textContent).toBe("Sandboxed (checking)");
  });

  it("labels an unavailable sandbox", () => {
    mocks.availability = { available: false, code: "probe_failed", resolved: true };
    const { container } = mount();

    const sandbox = [...select(container, 4).options].find(option => option.value === "sandbox")!;
    expect(sandbox.disabled).toBe(true);
    expect(sandbox.textContent).toBe("Sandboxed (unavailable)");
  });

  it.each([
    ["manual", "File access follows approval rules"],
    ["off", "No prompts, no sandbox"],
  ] as const)("describes the %s tier", (approvalTier, expected) => {
    const { container } = mount({ approvalTier });

    expect(container.textContent).toContain(expected);
  });

  it("uses the Windows wording for the sandbox tier on Windows", () => {
    mocks.isWindows = true;
    mocks.isLinux = false;
    const { container } = mount({ approvalTier: "sandbox" });

    expect(container.textContent).toContain("Commands run with Windows write protection");
  });

  it("uses the Linux wording for the sandbox tier on Linux", () => {
    mocks.isWindows = false;
    mocks.isLinux = true;
    const { container } = mount({ approvalTier: "sandbox" });

    expect(container.textContent).toContain("Commands run in the Linux sandbox");
  });

  it("falls back to the generic sandbox wording on macOS", () => {
    mocks.isWindows = false;
    mocks.isLinux = false;
    const { container } = mount({ approvalTier: "sandbox" });

    expect(container.textContent).toContain("Commands run in the macOS sandbox");
  });

  it("explains an unavailable Linux sandbox with the probe code", () => {
    mocks.isWindows = false;
    mocks.isLinux = true;
    mocks.availability = { available: false, code: "binary_missing", resolved: true };
    const { container } = mount();

    expect(container.textContent).toContain("Linux sandbox unavailable");
    expect(container.textContent).toContain("Bubblewrap is not installed");
    expect(container.textContent).toContain("(binary_missing)");
  });

  it.each([
    ["path_rejected", "No trusted system Bubblewrap was found"],
    ["version_too_old", "This Bubblewrap package cannot provide the required protection"],
    ["user_namespace_disabled", "Unprivileged user namespaces are disabled"],
    ["probe_transport_error", "could not contact the Agent"],
  ] as const)("maps the %s diagnostic to its remediation copy", (code, expected) => {
    mocks.isWindows = false;
    mocks.isLinux = true;
    mocks.availability = { available: false, code, resolved: true };
    const { container } = mount();

    expect(container.textContent).toContain(expected);
  });

  it("uses the generic probe-failed code when the probe reported none", () => {
    mocks.isWindows = false;
    mocks.isLinux = true;
    mocks.availability = { available: false, code: null, resolved: true };
    const { container } = mount();

    expect(container.textContent).toContain("Linux sandbox unavailable");
    expect(container.textContent).toContain("probe_failed");
  });

  it("hides the Linux guidance once the probe reports the sandbox available", () => {
    mocks.isWindows = false;
    mocks.isLinux = true;
    mocks.availability = { available: true, code: null, resolved: true };
    const { container } = mount();

    expect(container.textContent).not.toContain("Linux sandbox unavailable");
  });

  it("does not show the Linux guidance on Windows", () => {
    mocks.isWindows = true;
    mocks.isLinux = false;
    mocks.availability = { available: false, code: "binaryMissing", resolved: true };
    const { container } = mount();

    expect(container.textContent).not.toContain("Linux sandbox unavailable");
  });
});

describe("settings page switches", () => {
  it("exposes every toggle as an accessible switch with its current value", () => {
    const { container } = mount({ autoUpgradeSkills: true, skillRecommend: false, bellOnComplete: false, autoTitleFirstTurn: true });

    const switches = [...container.querySelectorAll<HTMLButtonElement>("[role=switch]")];
    expect(switches.map(item => item.getAttribute("aria-label"))).toEqual([
      "Show Models",
      "Show Skills",
      "Show Scheduled tasks",
      "Show Panels",
      "Show Remote",
      "Completion bell",
      "Choice cards",
      "Generate a title after the first answer",
      "Auto-upgrade skills",
      "Skill recommendations",
      "Clear run logs when archiving",
      "Archive idle conversations automatically",
    ]);
    expect(switches.map(item => item.getAttribute("aria-checked"))).toEqual(["true", "true", "true", "true", "true", "false", "false", "true", "true", "false", "true", "false"]);
  });

  it("reports each toggle to its own callback, inverted", () => {
    const { container, props } = mount({ autoUpgradeSkills: true, bellOnComplete: true, choiceCards: false });

    const toggle = (label: string) => container.querySelector<HTMLButtonElement>(`[role=switch][aria-label='${label}']`)!;

    act(() => toggle("Auto-upgrade skills").click());
    act(() => toggle("Completion bell").click());
    act(() => toggle("Choice cards").click());

    expect(props.onToggleAutoUpgradeSkills).toHaveBeenCalledExactlyOnceWith(false);
    expect(props.onToggleBellOnComplete).toHaveBeenCalledExactlyOnceWith(false);
    // The choice-card switch reaches its own writer, and the default it starts
    // from is off — the shipped value.
    expect(props.onToggleChoiceCards).toHaveBeenCalledExactlyOnceWith(true);
  });

  it("reports the archive toggles and leaves the run-log cleanup wording on the row", () => {
    const { container, props } = mount({ archiveRunLogCleanup: true, autoArchiveEnabled: true });

    const toggle = (label: string) => container.querySelector<HTMLButtonElement>(`[role=switch][aria-label='${label}']`)!;

    act(() => toggle("Clear run logs when archiving").click());
    act(() => toggle("Archive idle conversations automatically").click());

    expect(props.onToggleArchiveRunLogCleanup).toHaveBeenCalledExactlyOnceWith(false);
    expect(props.onToggleAutoArchive).toHaveBeenCalledExactlyOnceWith(false);
    // The row explains what is kept, so the irreversible part is not a surprise.
    expect(container.textContent).toContain("Preserve conversation prose");
  });
});

describe("storage page archive settings", () => {
  it("keeps the archive block on the storage page beside the database pass", () => {
    const { container } = mount();

    // One heading for the archive block, and no separate cleanup section.
    expect(container.textContent).toContain("Automatic conversation archiving");
    expect(container.textContent).toContain("Clear run logs when archiving");
    // The batch pass that reclaims storage lives on the same page: archiving
    // and organizing both decide what a conversation keeps.
    expect(container.textContent).toContain("Organize database");
    // Nothing explains how auto archiving interacts with the cleanup switch.
    expect(container.textContent).not.toContain("Run logs are cleared");
    // The heading carries no sub-line about the schedule or workspace scope.
    expect(container.textContent).not.toContain("checks once per day");
    expect(container.textContent).not.toContain("Workspaces themselves");
  });

  it("explains what an idle conversation is beside the idle days, on click", () => {
    const { container } = mount();
    const help = container.querySelector<HTMLButtonElement>("[aria-label='About idle days']");

    expect(help).not.toBeNull();
    // A button rather than a hover-only icon: the explanation is two sentences
    // about the term the number depends on, so it has to survive the pointer
    // leaving it, and it has to be reachable from the keyboard and from touch.
    expect(help!.getAttribute("aria-expanded")).toBe("false");
    // `title` would put the native hover popup back on top of the click panel.
    expect(help!.getAttribute("title")).toBeNull();
    expect(document.body.textContent).not.toContain("no new message or run activity");

    act(() => help!.click());

    expect(help!.getAttribute("aria-expanded")).toBe("true");
    // Portalled out of the card (which is `overflow-hidden`), so the panel is
    // asserted on the document rather than inside `container`.
    expect(document.body.textContent).toContain("no new message or run activity");
    expect(document.body.textContent).toContain("restoring an archived conversation starts a fresh idle period");
  });

  it("only accepts a whole number of idle days in range", () => {
    const onChangeAutoArchiveIdleDays = vi.fn();
    const { container } = mount({ autoArchiveEnabled: true, autoArchiveIdleDays: 30, onChangeAutoArchiveIdleDays });

    const days = container.querySelector<HTMLInputElement>("input[type=number][aria-label='Idle days']")!;
    expect(days.value).toBe("30");
    expect(days.disabled).toBe(false);

    const type = (value: string) => act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(days, value);
      days.dispatchEvent(new Event("input", { bubbles: true }));
    });

    type("45");
    expect(onChangeAutoArchiveIdleDays).toHaveBeenLastCalledWith(45);
    type("0");
    type("366");
    type("7.5");
    // Out-of-range and fractional values are rejected instead of clamped.
    expect(onChangeAutoArchiveIdleDays).toHaveBeenCalledExactlyOnceWith(45);
  });

  it("greys out the idle days until auto archiving is switched on", () => {
    const { container } = mount({ autoArchiveEnabled: false });

    expect(container.querySelector<HTMLInputElement>("input[type=number]")!.disabled).toBe(true);
  });
});
