import type { FutureBalanceStatus, FutureSessionStatus } from "../../components/layout/hooks/useFutureAccount";
import type { UpdateStatus } from "../../components/layout/hooks/useUpdateChecker";
import type { AgentModelOption } from "../../integrations/agent/agentClient";
import type { AppSettings } from "../../integrations/storage/appSettings";
import type { Council } from "../council/useCouncil";
import type { AppsSetupView } from "./AppsPage";
import type { SettingsEntry } from "./settingsIndex";
import type { CliAdapter } from "./useCliAdapter";
import { Boxes, FlaskConical, HardDrive, Info, Keyboard, MessageSquareText, MousePointer2, Palette, PanelsTopLeft, Puzzle, RefreshCw, RotateCcw, ShieldCheck, Sparkles, UserRound, UserRoundGroup } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Overlay } from "../../components/ui/Overlay";
import { TextInput } from "../../components/ui/TextInput";
import { useBuildInfo } from "../../integrations/tauri/useBuildInfo";
import { cn } from "../../lib/cn";
import { COUNCIL_HIDDEN } from "../../lib/featureFlags";
import { CouncilIcon } from "../council/CouncilIcon";
import { CouncilSettings } from "../council/CouncilSettings";
import { AboutPage } from "./AboutPage";
import { AccountPage } from "./AccountPage";
import { AppearancePage } from "./AppearancePage";
import { AppsPage } from "./AppsPage";
import { ComputerUsePage } from "./ComputerUsePage";
import { EnvironmentPage } from "./EnvironmentPage";
import { FusionSettingsPage } from "./FusionSettingsPage";
import { ModelsPage } from "./ModelsPage";
import { PermissionPage } from "./PermissionPage";
import { ProvidersPage } from "./ProvidersPage";
import { ReplyPage } from "./ReplyPage";
import { ResetPage } from "./ResetPage";
import { searchSettings, settingsEntriesForBuild, settingsTabTitleKey } from "./settingsIndex";
import { ShortcutsPage } from "./ShortcutsPage";
import { SkillsPage } from "./SkillsPage";
import { StoragePage } from "./StoragePage";
import { useUnsavedGuardHost } from "./unsavedGuard";
import { UpdatePage } from "./UpdatePage";

export type SettingsTab = "appearance" | "shortcuts" | "permission" | "reply" | "storage" | "providers" | "models" | "fusion" | "skills" | "apps" | "council" | "computerUse" | "account" | "update" | "about" | "reset" | "environment";

// `devOnly` items are only shown on non-release (test) builds.
const NAV_GROUPS = [
  {
    items: [
      { icon: Palette, labelKey: "dialog.tabs.appearance", value: "appearance" as const },
      { icon: Keyboard, labelKey: "dialog.tabs.shortcuts", value: "shortcuts" as const },
    ],
    labelKey: "dialog.nav.app",
  },
  {
    items: [
      { icon: ShieldCheck, labelKey: "dialog.tabs.permission", value: "permission" as const },
      { icon: MessageSquareText, labelKey: "dialog.tabs.reply", value: "reply" as const },
      { icon: HardDrive, labelKey: "dialog.tabs.storage", value: "storage" as const },
    ],
    labelKey: "dialog.nav.conversation",
  },
  {
    items: [
      { icon: Boxes, labelKey: "dialog.tabs.providers", value: "providers" as const },
      { icon: Sparkles, labelKey: "dialog.tabs.models", value: "models" as const },
      { icon: Puzzle, labelKey: "dialog.tabs.skills", value: "skills" as const },
      { icon: PanelsTopLeft, labelKey: "dialog.tabs.apps", value: "apps" as const },
      { icon: CouncilIcon, labelKey: "dialog.tabs.council", value: "council" as const, devOnly: true },
      { icon: MousePointer2, labelKey: "dialog.tabs.computerUse", value: "computerUse" as const },
      { icon: UserRoundGroup, labelKey: "dialog.tabs.fusion", value: "fusion" as const },
    ],
    labelKey: "dialog.nav.models",
  },
  {
    items: [
      { icon: UserRound, labelKey: "dialog.tabs.account", value: "account" as const },
      { icon: RefreshCw, labelKey: "dialog.tabs.update", value: "update" as const },
      { icon: Info, labelKey: "dialog.tabs.about", value: "about" as const },
    ],
    labelKey: "dialog.nav.account",
  },
  {
    items: [
      { icon: RotateCcw, labelKey: "dialog.tabs.reset", value: "reset" as const },
      { icon: FlaskConical, labelKey: "dialog.tabs.environment", value: "environment" as const, devOnly: true },
    ],
    labelKey: "dialog.nav.debug",
  },
];

const TAB_TITLE_KEYS: Record<SettingsTab, string> = {
  appearance: "dialog.tabs.appearance",
  shortcuts: "dialog.tabs.shortcuts",
  permission: "dialog.tabs.permission",
  reply: "dialog.tabs.reply",
  storage: "dialog.tabs.storage",
  models: "dialog.tabs.models",
  fusion: "dialog.tabs.fusion",
  providers: "dialog.tabs.providers",
  skills: "dialog.tabs.skills",
  apps: "dialog.tabs.apps",
  council: "dialog.tabs.council",
  computerUse: "dialog.tabs.computerUse",
  environment: "dialog.tabs.environment",
  reset: "dialog.tabs.reset",
  account: "dialog.tabs.account",
  update: "dialog.tabs.update",
  about: "dialog.tabs.about",
};

// Hidden pages are not in TAB_TITLE_KEYS; normalize them back to Appearance
// even if an old caller or persisted value passes one through at runtime.
function normalizeTab(value: string): SettingsTab {
  return Object.keys(TAB_TITLE_KEYS).includes(value)
    ? value as SettingsTab
    : "appearance";
}

export function SettingsDialog({
  appSettings,
  council,
  cachedUpdateStatus,
  cachedUpdateCheckedAt,
  futureBalance,
  futureBalanceStatus,
  futureEmail,
  futureSessionStatus,
  onRefreshFutureAuth,
  onRefreshFutureBalance,
  hasUpdate,
  initialTab = "appearance",
  modelOptions,
  entitledModels,
  onChangeSettings,
  onClose,
  onProvidersChanged,
  onStartCliSetup,
  appsSetup,
  onUpdateSeen,
  open,
}: {
  appSettings: AppSettings;
  council?: Council;
  /** Cached update-check result from the background checker. */
  cachedUpdateStatus?: UpdateStatus | null;
  /** When `cachedUpdateStatus` was produced (epoch ms). */
  cachedUpdateCheckedAt?: number | null;
  /** Shared account state from AppShell; prevents tab-specific profile loads. */
  futureBalance: number | null;
  futureBalanceStatus: FutureBalanceStatus;
  futureEmail: string | null;
  futureSessionStatus: FutureSessionStatus;
  onRefreshFutureAuth: () => void;
  onRefreshFutureBalance: () => void;
  /** Whether a new app version is available (shows a dot on the update nav item). */
  hasUpdate?: boolean;
  /** Tab to show when the dialog opens (e.g. a "Models" quick entry). */
  initialTab?: SettingsTab;
  modelOptions: AgentModelOption[];
  /** Models the active plan pays for; the models page shows them switched on. */
  entitledModels?: string[];
  onChangeSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onClose: () => void;
  /** Refresh the available model list after a provider mutation. */
  onProvidersChanged?: () => void;
  /** Start a conversation that installs and signs in to a host CLI (codex/opencode/agy). */
  onStartCliSetup?: (adapter: CliAdapter) => void;
  /** The apps switch's server side: runtime, skill and starter apps. */
  appsSetup?: AppsSetupView;
  /** Called when the user navigates to the "Check for updates" tab. */
  onUpdateSeen?: () => void;
  open: boolean;
}) {
  const { t } = useTranslation("settings");
  const [tab, setTab] = useState<SettingsTab>(() => normalizeTab(initialTab));
  // Every way out of this dialog — a nav item, a search result, the backdrop,
  // Escape — goes through the guard, so a page that keeps a draft asks before
  // the draft is dropped.
  const guard = useUnsavedGuardHost();
  // What the rail's search field holds. Kept beside the tab rather than inside
  // the field so that choosing a result can clear it in the same update.
  const [query, setQuery] = useState("");
  const build = useBuildInfo();
  const isTestBuild = build.data?.isRelease === false;
  const results = searchSettings(t, query, settingsEntriesForBuild(isTestBuild));
  const showCouncil = isTestBuild && !COUNCIL_HIDDEN;
  const openResult = (entry: SettingsEntry) => {
    guard.api.confirm(() => {
      setTab(entry.tab);
      setQuery("");
      if (entry.tab === "update")
        onUpdateSeen?.();
    });
  };

  // Reset to the requested tab each time the dialog opens, and drop any search
  // the reader left behind in it.
  useEffect(() => {
    if (open) {
      setTab(normalizeTab(initialTab));
      setQuery("");
    }
  }, [open, initialTab]);

  // Never strand on a hidden tab, including when opened through initialTab.
  // Environment stays test-build only; Council is hidden on every build for now.
  useEffect(() => {
    if ((!isTestBuild && tab === "environment") || (tab === "council" && !showCouncil)) {
      setTab("appearance");
    }
  }, [isTestBuild, showCouncil, tab]);

  return (
    <Overlay onClose={() => guard.api.confirm(onClose)} open={open}>
      <section
        aria-label={t("dialog.ariaLabel")}
        aria-modal="true"
        className="relative z-10 flex h-[min(52rem,calc(100vh-3rem))] w-full max-w-3xl overflow-hidden rounded-xl border border-line-soft bg-surface shadow-dialog"
        role="dialog"
      >
        <nav
          className={cn(
            "settings-nav-scroll flex w-52 shrink-0 flex-col overflow-y-auto scroll-pt-13 border-r border-line-soft bg-surface-subtle px-3",
            isTestBuild && "scroll-pb-9",
          )}
        >
          {/* Fourteen pages no longer fit one glance, so the column carries its own
              way to reach one by name. The field replaces the groups while it has
              text: a filtered rail that still printed all five group headings read
              as a list with holes in it. */}
          <div className="sticky top-0 z-10 shrink-0 bg-surface-subtle pt-3 pb-2">
            <TextInput
              aria-label={t("dialog.search")}
              className="h-8 px-2 text-xs"
              onChange={event => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape" && query) {
                  // The overlay closes the dialog on Escape from the window, so a
                  // field that is merely being cleared has to stop the report here.
                  event.stopPropagation();
                  setQuery("");
                }
                else if (event.key === "Enter" && results[0]) {
                  event.preventDefault();
                  openResult(results[0]);
                }
              }}
              placeholder={t("dialog.searchPlaceholder")}
              type="search"
              value={query}
            />
          </div>
          {query
            ? (
                <div className="grow space-y-1 pb-3" data-settings-results>
                  {results.length === 0
                    ? <p className="px-2 py-1 text-xs text-ink-muted">{t("dialog.searchNoResults")}</p>
                    : results.map(entry => (
                        <button
                          className="flex w-full flex-col items-start gap-0.5 rounded-md border border-transparent px-2 py-1.5 text-left transition-colors hover:bg-line-soft focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-inset focus-visible:outline-none"
                          key={`${entry.tab}:${entry.labelKey}`}
                          onClick={() => openResult(entry)}
                          type="button"
                        >
                          <span className="truncate text-sm font-medium text-ink">{t(entry.labelKey)}</span>
                          <span className="truncate text-xs text-ink-muted">{t(settingsTabTitleKey(entry.tab))}</span>
                        </button>
                      ))}
                </div>
              )
            : (
                <div className="grow space-y-3 pb-3">
                  {NAV_GROUPS.map(group => (
                    <div key={group.labelKey} className="space-y-1">
                      <div className="px-2 pb-1 text-xs font-medium uppercase tracking-wide text-ink-muted">{t(group.labelKey)}</div>
                      {group.items
                        .filter(item => item.value === "council" ? showCouncil : (isTestBuild || !("devOnly" in item && item.devOnly)))
                        .map((item) => {
                          const Icon = item.icon;
                          const showDot = item.value === "update" && hasUpdate;
                          // The selected item paints the rail's own `surface`; the
                          // hover tint must stay a *different* fill (`line-soft`) —
                          // an item that hovers to the same block as the selected one
                          // reads as a second selected tab while the pane shows
                          // another page. `aria-current` names the one that counts,
                          // for screen readers and for anything reading the DOM.
                          return (
                            <button
                              aria-current={tab === item.value ? "page" : undefined}
                              key={item.value}
                              className={cn(
                                "flex h-8 w-full items-center gap-2 rounded-md border border-transparent px-2 text-sm font-medium text-ink-soft transition-colors hover:bg-line-soft hover:text-ink",
                                tab === item.value && "border-line-soft bg-surface text-ink shadow-xs",
                              )}
                              onClick={() => {
                                guard.api.confirm(() => {
                                  setTab(item.value);
                                  if (item.value === "update")
                                    onUpdateSeen?.();
                                });
                              }}
                              type="button"
                            >
                              <span className="relative inline-flex shrink-0">
                                <Icon className="size-4" />
                                {showDot ? <span className="absolute -right-1 -top-1 size-2 rounded-full bg-accent" /> : null}
                              </span>
                              <span className="truncate">{t(item.labelKey)}</span>
                            </button>
                          );
                        })}
                    </div>
                  ))}
                </div>
              )}
          {/* The app name + version now live on the About page; only the
              test-build hint stays here (release builds show nothing). The hint
              carries its own soft fill: the nav behind it is `surface-subtle`,
              where the warning ink lands at 4.49:1 in one palette, just under
              AA — the palette contract covers `bg-warning-soft text-warning`.
              Sized to its text (`w-fit`): one word in a block element painted
              the whole 184px nav column and read as a band, not a label — the
              same warning chip the About page shows as a `Badge`. */}
          {isTestBuild
            ? (
                <div className="sticky bottom-0 z-10 shrink-0 bg-surface-subtle pb-3">
                  <div className="w-fit max-w-full rounded bg-warning-soft px-2 py-1 text-xs text-warning">{t("dialog.testBuild")}</div>
                </div>
              )
            : null}
        </nav>

        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex h-14 shrink-0 items-center border-b border-line-soft px-6">
            <h2 className="text-base font-semibold text-ink">{t(TAB_TITLE_KEYS[tab])}</h2>
          </header>
          <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
            {tab === "appearance"
              ? (
                  <AppearancePage
                    bellOnComplete={appSettings.bellOnComplete}
                    onToggleBellOnComplete={value => onChangeSettings({ bellOnComplete: value })}
                  />
                )
              : null}
            {tab === "council" && (council && futureSessionStatus === "authenticated"
              ? <CouncilSettings council={council} />
              : <p className="text-sm text-ink-soft">{t("council:signIn")}</p>)}
            {tab === "permission"
              ? (
                  <PermissionPage
                    approvalTier={appSettings.approvalTier}
                    futureSessionStatus={futureSessionStatus}
                    onChangeApprovalTier={value => onChangeSettings({ approvalTier: value })}
                  />
                )
              : null}
            {tab === "reply"
              ? (
                  <ReplyPage
                    autoTitleFirstTurn={appSettings.autoTitleFirstTurn}
                    choiceCards={appSettings.choiceCards}
                    onToggleAutoTitleFirstTurn={value => onChangeSettings({ autoTitleFirstTurn: value })}
                    onToggleChoiceCards={value => onChangeSettings({ choiceCards: value })}
                  />
                )
              : null}
            {tab === "storage"
              ? (
                  <StoragePage
                    archiveRunLogCleanup={appSettings.archiveRunLogCleanup}
                    onToggleArchiveRunLogCleanup={value => onChangeSettings({ archiveRunLogCleanup: value })}
                    autoArchiveEnabled={appSettings.autoArchiveEnabled}
                    onToggleAutoArchive={value => onChangeSettings({ autoArchiveEnabled: value })}
                    autoArchiveIdleDays={appSettings.autoArchiveIdleDays}
                    onChangeAutoArchiveIdleDays={value => onChangeSettings({ autoArchiveIdleDays: value })}
                  />
                )
              : null}
            {tab === "skills"
              ? (
                  <SkillsPage
                    autoUpgradeSkills={appSettings.autoUpgradeSkills}
                    onToggleAutoUpgradeSkills={value => onChangeSettings({ autoUpgradeSkills: value })}
                    skillRecommend={appSettings.skillRecommend}
                    onToggleSkillRecommend={value => onChangeSettings({ skillRecommend: value })}
                  />
                )
              : null}
            {tab === "apps"
              ? (
                  <AppsPage
                    enabled={appSettings.appsEnabled}
                    onToggle={value => onChangeSettings({ appsEnabled: value })}
                    setup={appsSetup}
                  />
                )
              : null}
            {tab === "computerUse" ? <ComputerUsePage /> : null}
            {tab === "fusion" ? <FusionSettingsPage guard={guard.api} /> : null}
            {tab === "shortcuts" ? <ShortcutsPage /> : null}
            {tab === "account"
              ? (
                  <AccountPage
                    balance={futureBalance}
                    balanceStatus={futureBalanceStatus}
                    communityEdition={appSettings.communityEdition}
                    email={futureEmail}
                    sessionStatus={futureSessionStatus}
                    onRefreshAuth={onRefreshFutureAuth}
                    onRefreshBalance={onRefreshFutureBalance}
                  />
                )
              : null}
            {tab === "update" ? <UpdatePage cachedStatus={cachedUpdateStatus} cachedStatusCheckedAt={cachedUpdateCheckedAt} /> : null}
            {tab === "about"
              ? (
                  <AboutPage
                    communityEdition={appSettings.communityEdition}
                    telemetryEnabled={appSettings.telemetryEnabled}
                    onChangeTelemetryEnabled={value => onChangeSettings({ telemetryEnabled: value })}
                  />
                )
              : null}
            {tab === "providers"
              ? (
                  <ProvidersPage
                    communityEdition={appSettings.communityEdition}
                    futureSessionStatus={futureSessionStatus}
                    onOpenAccount={() => setTab("account")}
                    onProvidersChanged={onProvidersChanged}
                    onRefreshFutureAuth={onRefreshFutureAuth}
                    onStartCliSetup={onStartCliSetup}
                  />
                )
              : null}
            {tab === "models"
              ? (
                  <ModelsPage
                    enabledModels={appSettings.enabledModels}
                    hiddenModels={appSettings.hiddenModels}
                    entitledModels={entitledModels}
                    modelOptions={modelOptions}
                    onChangeVisibility={({ hiddenModels, enabledModels }) => onChangeSettings({ hiddenModels, enabledModels })}
                    onModelsChanged={onProvidersChanged}
                  />
                )
              : null}
            {tab === "environment" && isTestBuild ? <EnvironmentPage /> : null}
            {tab === "reset" ? <ResetPage /> : null}
          </div>
        </div>
      </section>
      {/* The prompt lives inside the overlay so the settings dialog keeps one
          root element: it only appears while a draft is being left behind. */}
      {guard.dialog}
    </Overlay>
  );
}
