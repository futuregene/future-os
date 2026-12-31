// @vitest-environment jsdom
import type { UpdateStatus } from "../../components/layout/hooks/useUpdateChecker";
import type { AppSettings } from "../../integrations/storage/appSettings";
import type { UnsavedGuardApi } from "./unsavedGuard";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_APP_SETTINGS } from "../../integrations/storage/appSettings";
import { SettingsDialog } from "./SettingsDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  buildInfo: null as { version: string; isRelease: boolean } | null,
  fusionDirty: false,
  fusionSave: null as (() => Promise<boolean>) | null,
}));

vi.mock("../../integrations/tauri/useBuildInfo", () => ({
  useBuildInfo: () => ({ data: mocks.buildInfo }),
}));

// Each page has its own suite and its own IPC surface. Here the dialog itself is
// under test: every page is a probe that reports the props the dialog handed it,
// so routing, the dev-only gate and the settings-patch mapping are what fail if
// they regress.
vi.mock("./AppearancePage", () => ({
  AppearancePage: (props: Record<string, unknown>) => (
    <div data-page="appearance" data-bell={String(props.bellOnComplete)}>
      <button data-toggle-bell onClick={() => (props.onToggleBellOnComplete as (v: boolean) => void)(false)}>bell</button>
    </div>
  ),
}));
vi.mock("./PermissionPage", () => ({
  PermissionPage: (props: Record<string, unknown>) => (
    <div data-page="permission" data-approval={String(props.approvalTier)}>
      <button data-approval-manual onClick={() => (props.onChangeApprovalTier as (v: string) => void)("manual")}>approval</button>
    </div>
  ),
}));
vi.mock("./ReplyPage", () => ({
  ReplyPage: (props: Record<string, unknown>) => (
    <div data-page="reply" data-auto-title={String(props.autoTitleFirstTurn)} data-choice-cards={String(props.choiceCards)}>
      <button data-toggle-title onClick={() => (props.onToggleAutoTitleFirstTurn as (v: boolean) => void)(false)}>title</button>
      <button data-toggle-choice-cards onClick={() => (props.onToggleChoiceCards as (v: boolean) => void)(true)}>choice-cards</button>
    </div>
  ),
}));
vi.mock("./SkillsPage", () => ({
  SkillsPage: (props: Record<string, unknown>) => (
    <div data-page="skills" data-auto-upgrade={String(props.autoUpgradeSkills)} data-skill-recommend={String(props.skillRecommend)}>
      <button data-toggle-upgrade onClick={() => (props.onToggleAutoUpgradeSkills as (v: boolean) => void)(true)}>upgrade</button>
      <button data-toggle-recommend onClick={() => (props.onToggleSkillRecommend as (v: boolean) => void)(false)}>recommend</button>
    </div>
  ),
}));
vi.mock("./StoragePage", () => ({
  StoragePage: (props: Record<string, unknown>) => (
    <div
      data-page="storage"
      data-cleanup={String(props.archiveRunLogCleanup)}
      data-auto-archive={String(props.autoArchiveEnabled)}
      data-idle-days={String(props.autoArchiveIdleDays)}
    >
      <button data-toggle-cleanup onClick={() => (props.onToggleArchiveRunLogCleanup as (v: boolean) => void)(false)}>cleanup</button>
      <button data-toggle-auto-archive onClick={() => (props.onToggleAutoArchive as (v: boolean) => void)(true)}>archive</button>
      <button data-change-idle-days onClick={() => (props.onChangeAutoArchiveIdleDays as (v: number) => void)(45)}>days</button>
    </div>
  ),
}));
vi.mock("./AccountPage", () => ({
  AccountPage: (props: Record<string, unknown>) => (
    <div
      data-page="account"
      data-balance={String(props.balance)}
      data-balance-status={String(props.balanceStatus)}
      data-email={String(props.email)}
      data-session={String(props.sessionStatus)}
      data-community={String(props.communityEdition)}
    >
      <button data-refresh-auth onClick={() => (props.onRefreshAuth as () => void)()} />
      <button data-refresh-balance onClick={() => (props.onRefreshBalance as () => void)()} />
    </div>
  ),
}));
vi.mock("./UpdatePage", () => ({
  UpdatePage: (props: { cachedStatus: unknown; cachedStatusCheckedAt?: number | null }) => (
    <div data-page="update" data-cached={String(props.cachedStatus !== null)} data-checked-at={String(props.cachedStatusCheckedAt ?? "")} />
  ),
}));
vi.mock("./AboutPage", () => ({ AboutPage: () => <div data-page="about" /> }));
vi.mock("./ProvidersPage", () => ({
  ProvidersPage: (props: Record<string, unknown>) => (
    <div
      data-page="providers"
      data-community={String(props.communityEdition)}
      data-session={String(props.futureSessionStatus)}
    >
      <button data-refresh-providers-auth onClick={() => (props.onRefreshFutureAuth as () => void)()} />
      <button data-providers-changed onClick={() => (props.onProvidersChanged as (() => void) | undefined)?.()} />
      <button data-start-cli-setup onClick={() => (props.onStartCliSetup as ((adapter: string) => void) | undefined)?.(`codex`)} />
    </div>
  ),
}));
vi.mock("./ModelsPage", () => ({
  ModelsPage: (props: { enabledModels: string[]; hiddenModels: string[]; modelOptions: unknown[]; onChangeVisibility: (v: { hiddenModels: string[]; enabledModels: string[] }) => void }) => (
    <div data-enabled={props.enabledModels.join(",")} data-page="models" data-hidden={props.hiddenModels.join(",")} data-options={String(props.modelOptions.length)}>
      <button data-hide-model onClick={() => props.onChangeVisibility({ hiddenModels: ["future/gpt-5"], enabledModels: ["future/qwen4-max"] })}>hide</button>
    </div>
  ),
}));
vi.mock("./FusionSettingsPage", async () => {
  // The real page is a draft form that registers itself with the dialog's
  // unsaved guard; the probe stands in for it so this suite can decide whether
  // a draft exists.
  const { useUnsavedGuard } = await import("./unsavedGuard");
  return {
    FusionSettingsPage: (props: { guard?: UnsavedGuardApi | null }) => {
      useUnsavedGuard(props.guard, {
        subject: "Fusion model configuration",
        isDirty: () => mocks.fusionDirty,
        save: () => mocks.fusionSave?.() ?? Promise.resolve(false),
      });
      return <div data-page="fusion" />;
    },
  };
});
vi.mock("./EnvironmentPage", () => ({ EnvironmentPage: () => <div data-page="environment" /> }));
vi.mock("./ComputerUsePage", () => ({ ComputerUsePage: () => <div data-page="computerUse" /> }));
vi.mock("./ResetPage", () => ({ ResetPage: () => <div data-page="reset" /> }));

const APP_SETTINGS: AppSettings = {
  ...DEFAULT_APP_SETTINGS,
  approvalTier: "manual",
  autoUpgradeSkills: true,
  autoConnectRemote: true,
  bellOnComplete: false,
  autoTitleFirstTurn: false,
  communityEdition: true,
  hiddenModels: ["deepseek/deepseek-chat"],
  enabledModels: ["future/qwen4-max"],
  skillRecommend: false,
  choiceCards: false,
};

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  mocks.buildInfo = { version: "1.0.0-dev.abc", isRelease: false };
  mocks.fusionDirty = false;
  mocks.fusionSave = null;
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
});

interface DialogOverrides {
  appSettings?: Partial<AppSettings>;
  cachedUpdateStatus?: UpdateStatus | null;
  cachedUpdateCheckedAt?: number | null;
  futureBalance?: number | null;
  futureSessionStatus?: "signed_out" | "authenticated" | "invalid" | "unavailable" | "checking";
  hasUpdate?: boolean;
  initialTab?: string;
  modelOptions?: unknown[];
  onChangeSettings?: (patch: Record<string, unknown>) => Promise<void>;
  onClose?: () => void;
  onProvidersChanged?: () => void;
  onRefreshFutureAuth?: () => void;
  onStartCliSetup?: (adapter: string) => void;
  onRefreshFutureBalance?: () => void;
  onUpdateSeen?: () => void;
  open?: boolean;
}

function mount(overrides: DialogOverrides = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  const current: DialogOverrides = { ...overrides };
  function render(next: Partial<DialogOverrides> = {}) {
    Object.assign(current, next);
    act(() => {
      root.render(
        <SettingsDialog
          appSettings={{ ...APP_SETTINGS, ...current.appSettings }}
          cachedUpdateStatus={current.cachedUpdateStatus ?? null}
          cachedUpdateCheckedAt={current.cachedUpdateCheckedAt ?? null}
          futureBalance={current.futureBalance ?? null}
          futureBalanceStatus="available"
          futureEmail="user@example.com"
          futureSessionStatus={current.futureSessionStatus ?? "authenticated"}
          hasUpdate={current.hasUpdate}
          initialTab={current.initialTab as never}
          modelOptions={(current.modelOptions ?? [{ id: "m" }]) as never}
          onChangeSettings={current.onChangeSettings ?? vi.fn().mockResolvedValue(undefined)}
          onClose={current.onClose ?? vi.fn()}
          onProvidersChanged={current.onProvidersChanged}
          onRefreshFutureAuth={current.onRefreshFutureAuth ?? vi.fn()}
          onStartCliSetup={current.onStartCliSetup}
          onRefreshFutureBalance={current.onRefreshFutureBalance ?? vi.fn()}
          onUpdateSeen={current.onUpdateSeen}
          open={current.open ?? true}
        />,
      );
    });
  }
  render();
  return { container, render };
}

function navButton(container: HTMLElement, label: string) {
  return [...container.querySelectorAll("button")].find(item => item.textContent === label) as HTMLButtonElement;
}

function navLabels(container: HTMLElement) {
  return [...container.querySelectorAll("nav button")].map(item => item.textContent);
}

function page(container: HTMLElement) {
  return container.querySelector<HTMLElement>("[data-page]")?.dataset.page ?? null;
}

function header(container: HTMLElement) {
  return container.querySelector("header h2")!.textContent;
}

describe("settingsDialog shell", () => {
  it("renders nothing while closed", () => {
    const { container } = mount({ open: false });

    expect(container.textContent).toBe("");
    expect(page(container)).toBeNull();
  });

  it("is a modal dialog labelled for assistive tech", () => {
    const { container } = mount();

    const dialog = container.querySelector("[role=dialog]")!;
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-label")).toBe("Settings");
  });

  it("groups the navigation into app / conversation / models / account / debug sections", () => {
    const { container } = mount();

    const labels = container.querySelectorAll("nav [class*=uppercase]");
    expect([...labels].map(node => node.textContent)).toEqual([
      "App",
      "Conversation",
      "Models and skills",
      "Account",
      "Debug",
    ]);
  });

  it("closes on Escape and on the backdrop", () => {
    const onClose = vi.fn();
    const { container } = mount({ onClose });

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    expect(onClose).toHaveBeenCalledTimes(1);

    act(() => container.querySelector<HTMLButtonElement>("button[aria-label=Close]")!.click());
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it("shows the test-build hint on a dev build and nothing on a release build", () => {
    const dev = mount();
    expect(dev.container.textContent).toContain("Test build");

    mocks.buildInfo = { version: "1.0.0", isRelease: true };
    const release = mount();
    expect(release.container.textContent).not.toContain("Test build");
  });
});

describe("settingsDialog tab routing", () => {
  it("opens on Appearance by default", () => {
    const { container } = mount();

    expect(page(container)).toBe("appearance");
    expect(header(container)).toBe("Appearance");
  });

  it.each([
    ["Permissions", "permission", "Permissions"],
    ["Replies", "reply", "Replies"],
    ["Storage", "storage", "Storage"],
    ["Skills", "skills", "Skills"],
    ["Account", "account", "Account"],
    ["Check for updates", "update", "Check for updates"],
    ["About", "about", "About"],
    ["Providers", "providers", "Providers"],
    ["Models", "models", "Models"],
    ["Computer Use", "computerUse", "Computer Use"],
    ["Fusion", "fusion", "Fusion"],
    ["Environment", "environment", "Environment"],
    ["Reset", "reset", "Reset"],
  ] as const)("switches to %s", (nav, expectedPage, expectedHeader) => {
    const { container } = mount();

    act(() => navButton(container, nav).click());

    expect(page(container)).toBe(expectedPage);
    expect(header(container)).toBe(expectedHeader);
  });

  it("marks the active tab and moves the marker with the selection", () => {
    const { container } = mount();

    expect(navButton(container, "Appearance").className).toContain("shadow-xs");
    expect(navButton(container, "Reset").className).not.toContain("shadow-xs");

    act(() => navButton(container, "Reset").click());

    expect(navButton(container, "Reset").className).toContain("shadow-xs");
    expect(navButton(container, "Appearance").className).not.toContain("shadow-xs");
  });

  it("names the shown page as the current one, and only that one", () => {
    const { container } = mount();
    const current = () => [...container.querySelectorAll<HTMLButtonElement>("nav button[aria-current=page]")]
      .map(item => item.textContent);

    expect(current()).toEqual(["Appearance"]);

    act(() => navButton(container, "Check for updates").click());
    expect(current()).toEqual(["Check for updates"]);
    expect(page(container)).toBe("update");
    expect(header(container)).toBe("Check for updates");
  });

  it("does not paint a hovered item like the selected one", () => {
    // A hovered entry that takes the selected entry's fill and ink reads as a
    // second selected tab while the pane shows another page (#1530). The state
    // is one value; the *styles* must keep the two states apart.
    const { container } = mount();
    const selected = navButton(container, "Appearance").className.split(" ");
    const idle = navButton(container, "Reset").className.split(" ");

    expect(selected).toContain("bg-surface");
    expect(selected).toContain("text-ink");
    expect(idle).not.toContain("bg-surface");
    expect(idle).not.toContain("text-ink");
    expect(idle).toContain("hover:bg-line-soft");
    expect(idle).not.toContain("hover:bg-surface");
  });

  it("honours initialTab and resets to it on every reopen", () => {
    const { container, render } = mount({ initialTab: "models" });
    expect(page(container)).toBe("models");

    act(() => navButton(container, "About").click());
    expect(page(container)).toBe("about");

    // Close, then reopen with a different requested tab.
    render({ open: false });
    expect(page(container)).toBeNull();
    render({ open: true, initialTab: "reset" });
    expect(page(container)).toBe("reset");
  });

  it("opens the Computer Use tab directly through initialTab", () => {
    const { container, render } = mount({ initialTab: "computerUse" });
    expect(navLabels(container)).toContain("Computer Use");
    expect(page(container)).toBe("computerUse");

    render({ open: false });
    render({ open: true, initialTab: "computerUse" });
    expect(page(container)).toBe("computerUse");
  });

  it("keeps the chosen tab while the dialog stays open", () => {
    const { container, render } = mount({ initialTab: "about" });

    act(() => navButton(container, "Account").click());
    // A re-render with the same props must not snap back to initialTab.
    render({});
    expect(page(container)).toBe("account");
  });
});

describe("settingsDialog dev-only environment tab", () => {
  it("hides the environment tab on a release build", () => {
    mocks.buildInfo = { version: "1.0.0", isRelease: true };
    const { container } = mount();

    expect(navLabels(container)).not.toContain("Environment");
    expect(navLabels(container)).not.toContain("Council");
    expect(navLabels(container)).toEqual([
      "Appearance",
      "Keyboard shortcuts",
      "Permissions",
      "Replies",
      "Storage",
      "Providers",
      "Models",
      "Skills",
      "Apps",
      "Computer Use",
      "Fusion",
      "Account",
      "Check for updates",
      "About",
      "Reset",
    ]);
  });

  it("hides the Council page on test and release builds", () => {
    const test = mount();
    expect(navLabels(test.container)).not.toContain("Council");

    mocks.buildInfo = { version: "2.3.0", isRelease: true };
    const release = mount();
    expect(navLabels(release.container)).not.toContain("Council");
  });

  it("falls back to Appearance when opening the hidden Council tab directly", () => {
    const test = mount({ initialTab: "council" });
    expect(page(test.container)).toBe("appearance");
    expect(header(test.container)).toBe("Appearance");

    mocks.buildInfo = { version: "2.3.0", isRelease: true };
    const release = mount({ initialTab: "council" });
    expect(page(release.container)).toBe("appearance");
    expect(header(release.container)).toBe("Appearance");
  });

  it("shows the environment tab on a dev build without the community-edition switch", () => {
    const { container } = mount();

    expect(navLabels(container)).toContain("Environment");

    act(() => navButton(container, "Environment").click());
    expect(container.querySelector("[data-page=environment]")).not.toBeNull();
    expect(container.querySelector("[data-page=community-edition]")).toBeNull();
    // No other tab body leaks into the environment view.
    expect(container.querySelectorAll("[data-page]")).toHaveLength(1);
  });

  it("falls back to Appearance when the build turns out to be a release while the environment tab is open", () => {
    const { container, render } = mount();

    act(() => navButton(container, "Environment").click());
    expect(page(container)).toBe("environment");

    // Build info arrives/updates after the user opened the dev-only tab.
    mocks.buildInfo = { version: "1.0.0", isRelease: true };
    render({});

    expect(page(container)).toBe("appearance");
    expect(navLabels(container)).not.toContain("Environment");
  });

  it("hides the environment tab until the build info resolves", () => {
    mocks.buildInfo = null;
    const { container } = mount();

    expect(navLabels(container)).not.toContain("Environment");
    expect(container.textContent).not.toContain("Test build");
  });
});

describe("settingsDialog Fusion entry", () => {
  it.each([null, { version: "1.0.0", isRelease: true }, { version: "1.0.0-dev.abc", isRelease: false }])("opens Fusion regardless of build information (%s)", (buildInfo) => {
    mocks.buildInfo = buildInfo;
    const { container } = mount({ initialTab: "fusion" });
    expect(navLabels(container)).toContain("Fusion");
    expect(page(container)).toBe("fusion");
    expect(container.querySelector("[data-page=fusion]")).not.toBeNull();
  });
});

describe("settingsDialog unsaved-guard wiring", () => {
  const prompt = (container: HTMLElement) => container.textContent?.includes("Save your changes?") ?? false;
  const dialogButton = (container: HTMLElement, label: string) =>
    [...container.querySelectorAll("button")].find(item => item.textContent?.trim() === label)!;

  it("asks before a tab change drops a page's unsaved edits", () => {
    mocks.fusionDirty = true;
    const { container } = mount({ initialTab: "fusion" });

    act(() => navButton(container, "About").click());

    expect(prompt(container)).toBe(true);
    expect(page(container)).toBe("fusion");
    expect(header(container)).toBe("Fusion");

    act(() => dialogButton(container, "Discard changes").click());

    expect(prompt(container)).toBe(false);
    expect(page(container)).toBe("about");
  });

  it("asks before the dialog closes, and saves on request", async () => {
    mocks.fusionDirty = true;
    const save = vi.fn(async () => true);
    mocks.fusionSave = save;
    const onClose = vi.fn();
    const { container } = mount({ initialTab: "fusion", onClose });

    // The backdrop is the overlay's own close control; the first one belongs to
    // the settings dialog (the prompt's overlay is not up yet).
    act(() => container.querySelectorAll<HTMLButtonElement>("button[aria-label=Close]")[0]!.click());

    expect(onClose).not.toHaveBeenCalled();
    expect(prompt(container)).toBe(true);

    await act(async () => {
      dialogButton(container, "Save and leave").click();
    });

    expect(save).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes straight away when the page holds no edits", () => {
    const onClose = vi.fn();
    const { container } = mount({ initialTab: "fusion", onClose });

    act(() => container.querySelectorAll<HTMLButtonElement>("button[aria-label=Close]")[0]!.click());

    expect(prompt(container)).toBe(false);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("routes a search result through the guard too", () => {
    mocks.fusionDirty = true;
    const { container } = mount({ initialTab: "fusion" });

    // Typing moves the rail into its results list; picking one is navigation.
    const field = container.querySelector<HTMLInputElement>("input[type=search]")!;
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(field, "models");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });

    act(() => container.querySelector<HTMLButtonElement>("[data-settings-results] button")!.click());

    expect(prompt(container)).toBe(true);
    expect(page(container)).toBe("fusion");
  });
});

describe("settingsDialog update tab", () => {
  it("reports the update tab to the caller and shows a dot when an update exists", () => {
    const onUpdateSeen = vi.fn();
    const { container } = mount({ hasUpdate: true, onUpdateSeen });

    expect(navButton(container, "Check for updates").querySelector("span.bg-accent")).not.toBeNull();

    act(() => navButton(container, "Check for updates").click());
    expect(onUpdateSeen).toHaveBeenCalledTimes(1);
    expect(page(container)).toBe("update");
  });

  it("shows no dot without an update, and tolerates a missing onUpdateSeen", () => {
    const { container } = mount();
    expect(navButton(container, "Check for updates").querySelector("span.bg-accent")).toBeNull();

    // No onUpdateSeen supplied: navigating must not throw.
    act(() => navButton(container, "Check for updates").click());
    expect(page(container)).toBe("update");

    // Only the update tab notifies; another tab must not.
    const onUpdateSeen = vi.fn();
    const second = mount({ onUpdateSeen });
    act(() => navButton(second.container, "About").click());
    expect(onUpdateSeen).not.toHaveBeenCalled();
  });

  it("passes the cached update status and its timestamp down", () => {
    const cachedUpdateStatus: UpdateStatus = {
      currentVersion: "1.0.0",
      latestVersion: "1.1.0",
      hasUpdate: true,
      platformSupported: true,
      canInstallInApp: true,
      downloadUrl: "https://example.com/app.dmg",
    };
    const { container } = mount({ cachedUpdateStatus, cachedUpdateCheckedAt: 1_700_000_000_000 });
    act(() => navButton(container, "Check for updates").click());

    expect(container.querySelector("[data-page=update]")!.getAttribute("data-cached")).toBe("true");
    expect(container.querySelector("[data-page=update]")!.getAttribute("data-checked-at")).toBe("1700000000000");
  });

  it("marks the update nav item without a dot when the cached status says up to date", () => {
    const { container } = mount({ hasUpdate: false });

    const nav = navButton(container, "Check for updates");
    expect(nav.querySelector("span.bg-accent")).toBeNull();
    expect(nav.querySelector("svg")).not.toBeNull();
  });
});

describe("settingsDialog search", () => {
  function searchField(container: HTMLElement) {
    return container.querySelector<HTMLInputElement>("nav input[type=search]")!;
  }

  function type(container: HTMLElement, value: string) {
    const field = searchField(container);
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    // A plain `field.value = …` is invisible to React, which tracks the last
    // value it wrote; the prototype setter makes the change look like typing.
    act(() => {
      setter.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  function results(container: HTMLElement) {
    return [...container.querySelectorAll("[data-settings-results] button")].map(item => item.textContent);
  }

  it("replaces the groups with matches while the field has text", () => {
    const { container } = mount();
    expect(container.querySelector("nav [class*=uppercase]")).not.toBeNull();

    type(container, "archive");

    // Group headings are gone: a filtered rail still printing all five reads as
    // a list with holes in it.
    expect(container.querySelector("nav [class*=uppercase]")).toBeNull();
    expect(results(container).join("|")).toContain("Archive idle conversations automaticallyStorage");
  });

  it("opens the page a result belongs to and clears the field", () => {
    const { container } = mount();

    type(container, "Completion bell");
    act(() => container.querySelector<HTMLButtonElement>("[data-settings-results] button")!.click());

    // The bell is this machine's own notification, so its row lives on the
    // appearance page — searching for it must land there, not on replies.
    expect(page(container)).toBe("appearance");
    expect(header(container)).toBe("Appearance");
    expect(searchField(container).value).toBe("");
    expect(container.querySelector("[data-settings-results]")).toBeNull();
  });

  it("opens the first match on Enter", () => {
    const { container } = mount();

    type(container, "Approval mode");
    act(() => {
      searchField(container).dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
    });

    expect(page(container)).toBe("permission");
  });

  it("clears the field on Escape without closing the dialog", () => {
    const onClose = vi.fn();
    const { container } = mount({ onClose });

    type(container, "archive");
    act(() => {
      searchField(container).dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape" }));
    });

    expect(searchField(container).value).toBe("");
    expect(onClose).not.toHaveBeenCalled();
  });

  it("says so when nothing matches", () => {
    const { container } = mount();

    type(container, "zzz-not-a-setting");

    expect(results(container)).toEqual([]);
    expect(container.textContent).toContain("No matching settings");
  });
});

describe("settingsDialog settings wiring", () => {
  it("maps every settings control to its settings patch", async () => {
    const onChangeSettings = vi.fn().mockResolvedValue(undefined);
    const { container } = mount({ onChangeSettings });

    const clickOn = async (nav: string, selector: string) => {
      act(() => navButton(container, nav).click());
      await act(async () => {
        container.querySelector<HTMLButtonElement>(selector)!.click();
      });
    };

    await clickOn("Permissions", "[data-approval-manual]");
    await clickOn("Replies", "[data-toggle-title]");
    await clickOn("Appearance", "[data-toggle-bell]");
    await clickOn("Skills", "[data-toggle-upgrade]");
    await clickOn("Skills", "[data-toggle-recommend]");
    await clickOn("Replies", "[data-toggle-choice-cards]");
    await clickOn("Storage", "[data-toggle-cleanup]");
    await clickOn("Storage", "[data-toggle-auto-archive]");
    await clickOn("Storage", "[data-change-idle-days]");

    expect(onChangeSettings.mock.calls.map(([patch]) => patch)).toEqual([
      { approvalTier: "manual" },
      { autoTitleFirstTurn: false },
      { bellOnComplete: false },
      { autoUpgradeSkills: true },
      { skillRecommend: false },
      { choiceCards: true },
      { archiveRunLogCleanup: false },
      { autoArchiveEnabled: true },
      { autoArchiveIdleDays: 45 },
    ]);
  });

  it("forwards the stored settings into the page that shows them", () => {
    const { container } = mount();

    act(() => navButton(container, "Permissions").click());
    expect(page(container)).toBe("permission");
    expect(container.querySelector("[data-page=permission]")!.getAttribute("data-approval")).toBe("manual");

    act(() => navButton(container, "Replies").click());
    const reply = container.querySelector("[data-page=reply]")!;
    expect(reply.getAttribute("data-auto-title")).toBe("false");
    expect(reply.getAttribute("data-choice-cards")).toBe("false");
    // The reply page no longer carries the bell: it is this machine's own
    // notification, so it is handed to the appearance page.
    expect(container.querySelector("[data-page=reply] [data-bell]")).toBeNull();

    act(() => navButton(container, "Appearance").click());
    expect(page(container)).toBe("appearance");
    expect(container.querySelector("[data-page=appearance]")!.getAttribute("data-bell")).toBe("false");

    act(() => navButton(container, "Skills").click());
    const skills = container.querySelector("[data-page=skills]")!;
    expect(skills.getAttribute("data-auto-upgrade")).toBe("true");
    expect(skills.getAttribute("data-skill-recommend")).toBe("false");

    act(() => navButton(container, "Storage").click());
    const storage = container.querySelector("[data-page=storage]")!;
    expect(storage.getAttribute("data-cleanup")).toBe("true");
    expect(storage.getAttribute("data-auto-archive")).toBe("false");
    expect(storage.getAttribute("data-idle-days")).toBe("30");
  });

  it("wires the account page to the shared account state and both refresh callbacks", () => {
    const onRefreshFutureAuth = vi.fn();
    const onRefreshFutureBalance = vi.fn();
    const { container } = mount({ futureBalance: 42.75, futureSessionStatus: "unavailable", onRefreshFutureAuth, onRefreshFutureBalance });

    act(() => navButton(container, "Account").click());
    const account = container.querySelector("[data-page=account]")!;
    expect(account.getAttribute("data-balance")).toBe("42.75");
    expect(account.getAttribute("data-balance-status")).toBe("available");
    expect(account.getAttribute("data-email")).toBe("user@example.com");
    expect(account.getAttribute("data-session")).toBe("unavailable");
    expect(account.getAttribute("data-community")).toBe("true");

    act(() => container.querySelector<HTMLButtonElement>("[data-refresh-auth]")!.click());
    act(() => container.querySelector<HTMLButtonElement>("[data-refresh-balance]")!.click());
    expect(onRefreshFutureAuth).toHaveBeenCalledTimes(1);
    expect(onRefreshFutureBalance).toHaveBeenCalledTimes(1);
  });

  it("maps the model visibility change onto both settings lists", async () => {
    const onChangeSettings = vi.fn().mockResolvedValue(undefined);
    const { container } = mount({ onChangeSettings });

    act(() => navButton(container, "Models").click());
    expect(container.querySelector("[data-page=models]")!.getAttribute("data-hidden")).toBe("deepseek/deepseek-chat");
    expect(container.querySelector("[data-page=models]")!.getAttribute("data-enabled")).toBe("future/qwen4-max");
    expect(container.querySelector("[data-page=models]")!.getAttribute("data-options")).toBe("1");

    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-hide-model]")!.click();
    });

    expect(onChangeSettings).toHaveBeenCalledExactlyOnceWith({
      hiddenModels: ["future/gpt-5"],
      enabledModels: ["future/qwen4-max"],
    });
  });

  it("wires the providers page to the account gate and forwards its change signal", () => {
    const onProvidersChanged = vi.fn();
    const onRefreshFutureAuth = vi.fn();
    const { container } = mount({ onProvidersChanged, onRefreshFutureAuth, futureSessionStatus: "signed_out" });

    act(() => navButton(container, "Providers").click());
    const providers = container.querySelector("[data-page=providers]")!;
    expect(providers.getAttribute("data-session")).toBe("signed_out");
    expect(providers.getAttribute("data-community")).toBe("true");

    act(() => container.querySelector<HTMLButtonElement>("[data-providers-changed]")!.click());
    expect(onProvidersChanged).toHaveBeenCalledTimes(1);

    act(() => container.querySelector<HTMLButtonElement>("[data-refresh-providers-auth]")!.click());
    expect(onRefreshFutureAuth).toHaveBeenCalledTimes(1);
  });

  it("tolerates a missing onProvidersChanged", () => {
    const { container } = mount();

    act(() => navButton(container, "Providers").click());
    expect(() => act(() => container.querySelector<HTMLButtonElement>("[data-providers-changed]")!.click())).not.toThrow();
  });

  it("forwards the CLI setup action from the providers page", () => {
    const onStartCliSetup = vi.fn();
    const { container } = mount({ onStartCliSetup });

    act(() => navButton(container, "Providers").click());
    act(() => container.querySelector<HTMLButtonElement>("[data-start-cli-setup]")!.click());
    expect(onStartCliSetup).toHaveBeenCalledWith("codex");
  });
});
