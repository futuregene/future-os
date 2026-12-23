import type { ApprovalTier } from "../../integrations/storage/appSettings";
import type { ComputerUseRequest, ComputerUseStatus } from "../settings/ComputerUsePage";
import type { RemoteApprovalSettings, RemotePeer } from "./remotePeerClient";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Select } from "../../components/ui/Select";
import { ComputerUseSettings } from "../settings/ComputerUsePage";
import { RemoteFusionSettingsPage } from "../settings/FusionSettingsPage";
import { SettingsLinkRow, SettingsList, SettingsPage, SettingsRow, SettingsSection, Switch } from "../settings/SettingsPrimitives";
import { useUnsavedGuardHost } from "../settings/unsavedGuard";
import { PeerIconChip } from "./PeerIconChip";
import { peerBadgeText } from "./peerIcons";
import { useHostCatalogueInvalidation } from "./remoteHostCatalog";
import { RemoteModelsPanel } from "./RemoteModelsPanel";
import { getRemoteApprovalSettings, requestRemotePeer, setRemoteApprovalTier } from "./remotePeerClient";
import { RemoteProvidersPanel } from "./RemoteProvidersPanel";
import { RemoteSkillsPanel } from "./RemoteSkillsPanel";
import { RemoteWorkspacesPanel } from "./RemoteWorkspacesPanel";

/**
 * The sections too long to sit in the settings column.
 *
 * Each is a list a machine's own settings page shows in full — its skills, its
 * models, its providers, its workspaces — and stacked here they pushed every
 * later setting below a scroll. They are pages of their own instead, reached
 * from a row that says what is behind it.
 */
type SettingsSectionPage = "root" | "skills" | "fusion" | "models" | "providers" | "workspaces" | "computerUse";

/**
 * Settings for *another* machine, mirroring the phone's settings rows.
 *
 * Every value here lives on the host: this screen reads it over the wire and
 * writes it back as a command. That is why it is its own page rather than rows
 * in the app's Settings dialog — mixing the two would make "auto-upgrade
 * skills" ambiguous between this machine and the remote one, and the two have
 * genuinely different answers.
 *
 * Nothing local lives here, deliberately: the name and the icon are this
 * machine's own record of that computer (`remote_peer_set_label` never leaves
 * the credential book), so they are edited on its row in the list instead. Two
 * surfaces for one value meant one of them could show the old name after the
 * other had changed it, and a local field among these rows read as one more
 * remote setting — one that greyed out with the rest whenever the host was not
 * connected.
 *
 * Rows the host cannot serve are disabled rather than hidden: a user who paired
 * a machine running an older build should see that the capability exists and is
 * unavailable, not wonder why their settings look different from someone
 * else's.
 */
export function RemotePeerSettings({
  onBack,
  onChanged,
  onOpenTasks,
  peer,
}: {
  onBack: () => void;
  onChanged: () => void;
  /** Open that host's tasks: the editor needs the whole column. */
  onOpenTasks: () => void;
  peer: RemotePeer;
}) {
  const { t } = useTranslation("remotePeer");
  const [settings, setSettings] = useState<Record<string, unknown> | null>(null);
  const [approval, setApproval] = useState<RemoteApprovalSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Which page of these settings is open. See `SettingsSectionPage`. */
  const [page, setPage] = useState<SettingsSectionPage>("root");
  // The Fusion page keeps a draft of its own; leaving it — "back", the rail,
  // the dialog behind this one — asks before dropping it.
  const guard = useUnsavedGuardHost();

  // The host advertises which commands it serves; the approval rows are only
  // offered by a host that says it has them, so an older build shows fewer rows
  // rather than a control that silently does nothing.
  const supportsApprovalTier = peer.features.includes("approval_tier_v1");
  const supportsAutoApproval = peer.features.includes("auto_approval_v1");
  const providersSupported = peer.features.includes("provider_management_v1");
  const computerUseSettingsSupported = peer.features.includes("computer_use_settings_v1");

  const [revision, setRevision] = useState(0);
  const generationRef = useRef(0);
  const scopeRef = useRef<string | null>(null);
  useHostCatalogueInvalidation(peer.desktopId, (domain) => {
    if (domain === "settings") {
      generationRef.current += 1;
      setRevision(value => value + 1);
    }
  });

  useEffect(() => {
    const current = ++generationRef.current;
    const scope = JSON.stringify([peer.desktopId, peer.bridgeInstanceId, peer.connected]);
    if (scopeRef.current !== scope) {
      scopeRef.current = scope;
      setSettings(null);
      setApproval(null);
    }
    setBusy(true);
    setError(null);
    async function load() {
      try {
        // The models are *not* read here any more: their page does that, from
        // `list_models` (which carries each model's provider, so the page can group
        // and name them) rather than the bare id list this used to count.
        const values = await Promise.all([
          requestRemotePeer<Record<string, unknown>>(peer.desktopId, { type: "get_desktop_settings" }, "list"),
          supportsApprovalTier
            ? getRemoteApprovalSettings(peer.desktopId)
            : Promise.resolve(null),
        ]);
        if (current !== generationRef.current)
          return;
        setSettings(values[0]);
        setApproval(values[1]);
        setBusy(false);
      }
      catch (err) {
        // One machine's settings page can fail as a whole (the host went away);
        // that is a page-level error, not a per-row one.
        if (current === generationRef.current) {
          setError(err instanceof Error ? err.message : String(err));
          setBusy(false);
        }
      }
    }
    void load();
    return () => {
      generationRef.current += 1;
    };
  }, [peer.desktopId, peer.bridgeInstanceId, peer.connected, supportsApprovalTier, revision]);

  async function update(patch: Record<string, unknown>) {
    const current = ++generationRef.current;
    setBusy(true);
    setError(null);
    try {
      const next = await requestRemotePeer<Record<string, unknown>>(
        peer.desktopId,
        { type: "update_desktop_settings", settings: patch },
        "list",
      );
      if (current !== generationRef.current)
        return;
      setSettings(next);
      onChanged();
    }
    catch (err) {
      if (current === generationRef.current)
        setError(err instanceof Error ? err.message : String(err));
    }
    finally {
      if (current === generationRef.current)
        setBusy(false);
    }
  }

  async function setApprovalTier(tier: ApprovalTier) {
    const current = ++generationRef.current;
    setBusy(true);
    setError(null);
    try {
      // The host answers with the tier it settled on, not the one asked for:
      // `sandbox` on a host whose sandbox is missing comes back as `manual`.
      const settled = await setRemoteApprovalTier(peer.desktopId, tier);
      if (current !== generationRef.current)
        return;
      setApproval(current => current
        ? { ...current, approvalTier: settled }
        : { approvalTier: settled, sandboxAvailable: false });
    }
    catch (err) {
      if (current === generationRef.current)
        setError(err instanceof Error ? err.message : String(err));
    }
    finally {
      if (current === generationRef.current)
        setBusy(false);
    }
  }

  const available = peer.connected;
  const setting = (key: string, fallback: boolean): boolean =>
    typeof settings?.[key] === "boolean" ? settings[key] as boolean : fallback;
  // The machine, as the user named it: part of each row's accessible name,
  // because "Models" here means *that* machine's models and the word alone does
  // not say so.
  const machine = peerBadgeText(peer, peer.desktopId);
  const hiddenModels = Array.isArray(settings?.hiddenModels)
    ? (settings.hiddenModels as unknown[]).filter((item): item is string => typeof item === "string")
    : [];

  // The sections that became pages of their own. Rendered from one description
  // rather than four copies of the same header, so a page cannot end up with a
  // different back control or heading from its neighbours.
  const SUB_PAGES: Record<Exclude<SettingsSectionPage, "root">, {
    content: React.ReactNode;
    title: string;
  }> = {
    computerUse: {
      title: t("computerUse"),
      content: (
        <RemoteComputerUseSettings
          desktopId={peer.desktopId}
          disabled={!available || !computerUseSettingsSupported}
        />
      ),
    },
    fusion: { title: "Fusion", content: <RemoteFusionSettingsPage guard={guard.api} peer={peer} /> },
    models: {
      title: t("models"),
      content: (
        <RemoteModelsPanel
          key={peer.desktopId}
          available={available}
          hidden={hiddenModels}
          onChangeHidden={next => void update({ hiddenModels: next })}
          peer={peer}
        />
      ),
    },
    skills: { title: t("skills"), content: <RemoteSkillsPanel available={available} peer={peer} /> },
    providers: {
      title: t("providersRemoteSection"),
      content: <RemoteProvidersPanel available={available} peer={peer} />,
    },
    workspaces: {
      title: t("workspacesTitle"),
      content: <RemoteWorkspacesPanel available={available} onChanged={onChanged} peer={peer} />,
    },
  };

  if (page !== "root") {
    const modelSettings = page === "providers" || page === "models";
    return (
      <>
        <SettingsPage
          backLabel={t("backToSettings")}
          onBack={() => guard.api.confirm(() => setPage("root"))}
          key={page}
          title={modelSettings && providersSupported
            ? (
                <span className="flex items-center gap-3">
                  <span className="inline-flex shrink-0 gap-1 rounded-lg bg-surface-subtle p-0.5">
                    {(["providers", "models"] as const).map(section => (
                      <button
                        aria-pressed={page === section}
                        className="rounded-md px-3 py-1 text-xs font-medium text-ink-soft hover:text-ink aria-pressed:bg-surface aria-pressed:text-ink aria-pressed:shadow-xs"
                        disabled={!available}
                        key={section}
                        onClick={() => setPage(section)}
                        type="button"
                      >
                        {SUB_PAGES[section].title}
                      </button>
                    ))}
                  </span>
                  <span className="truncate text-xs font-normal text-ink-muted">{machine}</span>
                </span>
              )
            : SUB_PAGES[page].title}
        >
          {error ? <p className="text-xs text-danger">{error}</p> : null}
          {!available ? <p className="text-xs text-ink-muted">{t("settingsOfflineHint")}</p> : null}
          {SUB_PAGES[page].content}
        </SettingsPage>
        {guard.dialog}
      </>
    );
  }

  return (
    <SettingsPage
      backLabel={t("backToDesktops")}
      icon={<PeerIconChip id={peer.icon} variant="page" />}
      onBack={onBack}
      title={peerBadgeText(peer, peer.desktopId)}
    >
      {error ? <p className="text-xs text-danger">{error}</p> : null}
      {!available ? <p className="text-xs text-ink-muted">{t("settingsOfflineHint")}</p> : null}

      <SettingsSection
        description={t("settingsAutomationHint")}
        title={t("settingsAutomation")}
      >
        <SettingsList>
          <SettingsRow description={t("settingAutoUpgradeSkillsHint")} title={t("settingAutoUpgradeSkills")}>
            <Switch
              checked={setting("autoUpgradeSkills", false)}
              disabled={!available || busy}
              label={t("settingAutoUpgradeSkills")}
              onChange={value => void update({ autoUpgradeSkills: value })}
            />
          </SettingsRow>
          <SettingsRow description={t("settingAutoTitleHint")} title={t("settingAutoTitle")}>
            <Switch
              checked={setting("autoTitleFirstTurn", false)}
              disabled={!available || busy}
              label={t("settingAutoTitle")}
              onChange={value => void update({ autoTitleFirstTurn: value })}
            />
          </SettingsRow>
          <SettingsRow description={t("settingSkillRecommendHint")} title={t("settingSkillRecommend")}>
            <Switch
              checked={setting("skillRecommend", false)}
              disabled={!available || busy}
              label={t("settingSkillRecommend")}
              onChange={value => void update({ skillRecommend: value })}
            />
          </SettingsRow>
          {/* Its own switch, on that machine's row like the phone's: the value
              decides both that machine's prompt (whether its agent is told the
              fence) and whether its replies draw a card — so it has to be
              settable on a machine with no screen of its own. */}
          <SettingsRow description={t("settingChoiceCardsHint")} title={t("settingChoiceCards")}>
            <Switch
              checked={setting("choiceCards", true)}
              disabled={!available || busy}
              label={t("settingChoiceCards")}
              onChange={value => void update({ choiceCards: value })}
            />
          </SettingsRow>
          <SettingsRow description={t("settingAutoConnectHint")} title={t("settingAutoConnect")}>
            <Switch
              checked={setting("autoConnectRemote", false)}
              disabled={!available || busy}
              label={t("settingAutoConnect")}
              onChange={value => void update({ autoConnectRemote: value })}
            />
          </SettingsRow>
        </SettingsList>
      </SettingsSection>

      {/* The host's approval mode. It sits here rather than in the app's own
          Settings dialog because it is the *other* machine's mode: this machine
          has its own, and the two are genuinely different answers. */}
      {supportsApprovalTier && approval
        ? (
            <SettingsSection description={t("approvalHint")} title={t("approvalSection")}>
              <SettingsList>
                <SettingsRow
                  description={t(`approvalTierDescription.${approval.approvalTier}`, {
                    defaultValue: t("approvalTierDescription.default"),
                  })}
                  title={t("approvalTier")}
                >
                  <Select
                    aria-label={t("approvalTier")}
                    disabled={!available || busy}
                    onChange={event => void setApprovalTier(event.target.value as ApprovalTier)}
                    size="sm"
                    value={approval.approvalTier}
                    wrapperClassName="w-40"
                  >
                    <option value="manual">{t("approvalTierLabel.manual")}</option>
                    <option disabled={!approval.sandboxAvailable} value="sandbox">
                      {t(approval.sandboxAvailable ? "approvalTierLabel.sandbox" : "approvalTierLabel.sandboxUnavailable")}
                    </option>
                    <option disabled={!approval.sandboxAvailable || !supportsAutoApproval} value="auto">
                      {t(supportsAutoApproval ? "approvalTierLabel.auto" : "approvalTierLabel.autoUnsupported")}
                    </option>
                    <option value="off">{t("approvalTierLabel.off")}</option>
                  </Select>
                </SettingsRow>
                {approval.sandboxAvailable && approval.sandboxCode === "available_write_only"
                  ? <SettingsRow title={t("approvalTierLabel.sandbox")} description={t("approvalTierUpgrade")} />
                  : null}
              </SettingsList>
            </SettingsSection>
          )
        : null}

      {/* The long sections, as links. Each is a list a machine's own settings
          page shows in full; rendered inline they pushed everything below them
          off the screen. The rows say what is behind them, and stay visible
          but disabled when the host cannot serve them: a user who paired an
          older build should see that the capability exists. */}
      <SettingsSection description={t("settingsHostContentHint")} title={t("settingsHostContent")}>
        <SettingsList>
          <SettingsLinkRow
            ariaLabel={`${t("computerUse")} · ${machine}`}
            description={computerUseSettingsSupported
              ? t("computerUseSettingsHint")
              : t("computerUseSettingsUnsupported")}
            disabled={!available || !computerUseSettingsSupported}
            onClick={() => setPage("computerUse")}
            title={t("computerUse")}
          />
          {/* Only offered by a host that advertises it, like the panel itself:
              the command would be refused otherwise. */}
          {providersSupported
            ? (
                <SettingsLinkRow
                  ariaLabel={`${t("providersRemoteSection")} · ${machine}`}
                  description={t("providersRemoteHint")}
                  disabled={!available}
                  onClick={() => setPage("providers")}
                  title={t("providersRemoteSection")}
                />
              )
            : null}
          <SettingsLinkRow
            ariaLabel={`${t("models")} · ${machine}`}
            description={t("modelsHint")}
            disabled={!available}
            onClick={() => setPage("models")}
            title={t("models")}
          />
          <SettingsLinkRow ariaLabel={`Fusion · ${machine}`} title="Fusion" description={t("fusionHint")} disabled={!available || !peer.features.includes("fusion_settings_v1")} onClick={() => setPage("fusion")} />
          <SettingsLinkRow
            ariaLabel={`${t("skills")} · ${machine}`}
            description={t("skillsHint")}
            disabled={!available}
            onClick={() => setPage("skills")}
            title={t("skills")}
          />
          {peer.features.includes("workspace_create_v1")
            ? (
                <SettingsLinkRow
                  ariaLabel={`${t("workspacesTitle")} · ${machine}`}
                  description={t("workspacesHint")}
                  disabled={!available}
                  onClick={() => setPage("workspaces")}
                  title={t("workspacesTitle")}
                />
              )
            : null}
          {/* Tasks keep their own editor, which needs the whole column — so this
              row hands off to the caller, which shows it as a page like this
              one rather than inside it. */}
          <SettingsLinkRow
            ariaLabel={`${t("tasks")} · ${machine}`}
            description={t("tasksHint")}
            disabled={!available}
            onClick={onOpenTasks}
            title={t("tasks")}
          />
        </SettingsList>
      </SettingsSection>
    </SettingsPage>
  );
}

/** The paired desktop's global Computer Use switch, status and permission prompts. */
function RemoteComputerUseSettings({ desktopId, disabled }: { desktopId: string; disabled: boolean }) {
  const request = useMemo<ComputerUseRequest>(() => ({
    getStatus: () => requestRemotePeer<ComputerUseStatus>(desktopId, { type: "get_computer_use_status" }, "list"),
    setEnabled: enabled => requestRemotePeer<ComputerUseStatus>(
      desktopId,
      { type: "set_computer_use_enabled", enabled },
      "list",
    ),
    requestPermissions: () => requestRemotePeer<ComputerUseStatus>(
      desktopId,
      { type: "request_computer_use_permissions" },
      "list",
    ),
    openSettings: async (pane) => {
      await requestRemotePeer(desktopId, { type: "open_computer_use_settings", mode: pane }, "list");
      return requestRemotePeer<ComputerUseStatus>(desktopId, { type: "get_computer_use_status" }, "list");
    },
  }), [desktopId]);
  return <ComputerUseSettings disabled={disabled} request={request} />;
}
