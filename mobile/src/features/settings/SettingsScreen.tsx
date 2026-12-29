import { useCallback, useEffect, useImperativeHandle, useRef, useState, useSyncExternalStore, type ComponentType, type Ref } from "react";
import { KeyboardAvoidingView, Platform, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { useTranslation } from "react-i18next";
import { Archive, ArrowLeft, Blocks, Boxes, CalendarClock, Check, KeyRound, MessageSquare, MessagesSquare, Monitor, ShieldCheck } from "lucide-react-native";
import { Button } from "../../components/Button";
import { LanguageSettings } from "../../i18n/LanguageSettings";
import { getTaskFinishedReminders, initializeTaskFinishedReminders, setTaskFinishedReminders, subscribeTaskFinishedReminders } from "../../notifications/preferences";
import { AppearanceSettings } from "../../theme/AppearanceSettings";
import { PeerIconChip } from "../../remote/PeerIconChip";
import { computerLabel, readableDeviceName } from "../../remote/deviceName";
import { useRemoteControls } from "../../remote/RemoteContext";
import type { DesktopSettings, RemoteBuiltinProvider, RemoteCustomProvider } from "../../remote/types";
import { VERSION } from "../../version.generated";
import { openPrivacyPolicy } from "../../config/legal";
import { layout, radius, spacing } from "../../theme/tokens";
import { createThemedStyles, useTheme } from "../../theme/ThemeContext";
import { ComputerUseSettingsPage } from "./ComputerUseSettingsPage";
import { CustomProviderPage } from "./CustomProviderPage";
import { FollowAccountPage } from "./FollowAccountPage";
import { CouncilIcon } from "../council/CouncilIcon";
import { CouncilSettings } from "../council/Gate";
import { COUNCIL_VISIBLE, councilSupported } from "../council/availability";
import { FusionSettingsPage } from "./FusionSettingsPage";
import { ModelsSettingsPage } from "./ModelsSettingsPage";
import { ProviderKeyPage } from "./ProviderKeyPage";
import { ProvidersSettingsPage } from "./ProvidersSettingsPage";
import { SettingsSearchField, SettingsSearchResults } from "./SettingsSearch";
import { DEVICE_SETTINGS_ENTRIES, PHONE_SETTINGS_ENTRIES, searchMobileSettings } from "./settingsIndex";
import { SkillsSettingsPage } from "./SkillsSettingsPage";
import { TasksSettingsPage } from "./TasksSettingsPage";
import type { SettingsPageBack } from "./pageBack";
import { ResourceStatus, SettingsField, SettingsGroup, SettingsLink, SettingsSection, SettingsSwitch, createSettingsStyles, useSettingsStyles } from "./SettingsPrimitives";
import { TITLED_SETTINGS_PAGES, type TitledSettingsPage } from "./settingsPages";
import { ThisDeviceIdRow } from "./ThisDeviceIdRow";
import { useDesktopResource } from "./useDesktopResource";
import { useKeyboardHeight } from "../../lib/useKeyboardHeight";

// Declared in `settingsPages` so the search index can read the list without
// loading this module; re-exported here, where every caller expects it.
export { TITLED_SETTINGS_PAGES, type TitledSettingsPage };

export type SettingsScreenHandle = { goBack(): void };

/**
 * One screen level. Nested provider editors are levels too, so the system back
 * gesture and the header arrow always pop exactly one step — the same rule the
 * desktop dialog's single-level tabs cannot express.
 */
type SettingsRoute =
  | { name: "home" | TitledSettingsPage }
  | { name: "providerKey"; provider: RemoteBuiltinProvider }
  | { name: "providerForm"; provider: RemoteCustomProvider | null };

/** A refused write, as the key of what failed. Held rather than a boolean
 * because the two surfaces fail differently and say so on screen. */
type SettingsNotice = "desktopSettings.saveFailed" | "desktops.actionFailed";

/**
 * This phone's task-finished reminder switch.
 *
 * Through the store rather than as component state: the reminder path reads the
 * same store, so the row has to show what is actually in effect — and the saved
 * value arrives asynchronously, which the subscription carries in.
 */
function useTaskFinishedReminders(): boolean {
  useEffect(() => { void initializeTaskFinishedReminders(); }, []);
  return useSyncExternalStore(subscribeTaskFinishedReminders, getTaskFinishedReminders);
}

/**
 * The settings stack.
 *
 * Two entry points, one implementation. With no `deviceId` it is this phone's
 * own settings (reached from the session list header); with one it is that
 * paired desktop's page (reached from the paired list), which owns every
 * setting that is read from or written to that machine. Council links directly
 * to its device page. The phone's own screen must not silently edit
 * whichever desktop happens to be connected.
 *
 * What is *not* on the device page is the phone's own label for the machine —
 * its name and icon. Those live in the local credential book, so they are
 * edited from the row of the paired list that draws them (`DesktopLabelDialog`)
 * and stay reachable while the machine is switched off, which is what this page
 * cannot do.
 *
 * The device page reads the machine it names. Everything under it is scoped to
 * that desktop (`DesktopScope`, which its caller wraps it in), so the settings,
 * models and tasks on screen are that machine's, over that machine's own live
 * connection — which is why there is no "connect" step: every paired desktop is
 * already connected, and being the machine the phone is *reading* is a different
 * thing from being reachable.
 */
export function SettingsScreen({ deviceId, initialPage, onClose, onCheckUpdate, checkingUpdate, onOpenConversation, ref }: {
  /** The paired desktop to configure. Omitted: this phone's own settings. */
  deviceId?: string;
  /** A device shortcut returns directly to its caller. */
  initialPage?: "council";
  onClose(): void;
  /** Offered on the phone's own screen only. */
  onCheckUpdate?(): void;
  checkingUpdate?: boolean;
  /** Open a session in the chat (the caller closes settings first). */
  onOpenConversation?(sessionId: string): void;
  ref?: Ref<SettingsScreenHandle>;
}) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors } = useTheme();
  const { t, i18n } = useTranslation();
  const insets = useSafeAreaInsets();
  const remote = useRemoteControls();
  const [routes, setRoutes] = useState<SettingsRoute[]>([{ name: initialPage ?? "home" }]);
  const page = routes[routes.length - 1]!;
  const push = useCallback((route: SettingsRoute) => setRoutes(current => [...current, route]), []);
  // The visible page may have a level of its own to leave first. Held in a ref
  // (read at call time) rather than state: registering is not a render input,
  // and a stale render's closure is exactly what this must not capture.
  const pageBackRef = useRef<SettingsPageBack | null>(null);
  const registerPageBack = useCallback((handle: SettingsPageBack | null) => {
    pageBackRef.current = handle;
  }, []);
  const goBack = useCallback(() => {
    if (pageBackRef.current?.goBack()) return;
    if (routes.length === 1) onClose();
    else setRoutes(current => current.slice(0, -1));
  }, [routes.length, onClose]);
  // A native Modal consumes Android's edge-back before BackHandler. Its owner
  // delegates here so system back and the header pop the same settings level.
  useImperativeHandle(ref, () => ({ goBack }), [goBack]);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState<SettingsNotice | null>(null);
  // The home's search box. One string for both homes: only one of them is ever
  // mounted, and opening a page clears it, so coming back shows the list again.
  const [query, setQuery] = useState("");
  const active = useRef(true);
  const writing = useRef(false);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const device = deviceId ? remote.desktops.find(item => item.desktopId === deviceId) : undefined;
  const deviceName = device ? computerLabel(remote.desktops, device.desktopId) : t("desktops.title");
  // Which of the two surfaces this stack is: this phone's own settings, or one
  // paired desktop's.
  const deviceMode = deviceId !== undefined;
  // A shortcut from phone settings must name and keep the original pairing.
  const [phonePair] = useState(() => remote.credentials && { desktopId: remote.credentials.expectedDesktopId, pairId: remote.credentials.pairId });
  const phoneTarget = !deviceMode && phonePair && remote.activeDesktopId === phonePair.desktopId
    && remote.credentials?.pairId === phonePair.pairId && remote.credentials.expectedDesktopId === phonePair.desktopId
    ? remote.desktops.find(item => item.desktopId === phonePair.desktopId && item.pairId === phonePair.pairId) : undefined;
  const phoneCouncil = phoneTarget && councilSupported(remote.capabilities);
  // This phone's own reminder preference, read from the store the delivery path
  // reads: no desktop is written, and the row is reachable with none paired.
  const taskFinishedReminders = useTaskFinishedReminders();
  const [reminderSaveFailed, setReminderSaveFailed] = useState(false);
  // This machine is somebody else's right now: pages read nothing, and the way
  // out is the same takeover the session list offers.
  const standby = remote.presence?.control === "standby";
  const holderName = readableDeviceName(remote.presence?.holder?.name);
  const [takingControl, setTakingControl] = useState(false);
  const [takeControlFailed, setTakeControlFailed] = useState(false);
  const takeControl = async () => {
    if (takingControl) return;
    setTakingControl(true);
    setTakeControlFailed(false);
    try {
      await remote.takeControl();
    }
    catch {
      setTakeControlFailed(true);
    }
    finally {
      setTakingControl(false);
    }
  };
  const supported = remote.capabilities?.has("desktop_settings_v1") ?? false;
  const skillsSupported = remote.capabilities?.has("skill_management_v1") ?? false;
  const providersSupported = remote.capabilities?.has("provider_management_v1") ?? false;
  const tasksSupported = remote.capabilities?.has("tasks_v1") ?? false;
  // A machine another device drives answers every command with a refusal
  // before a handler runs, so it is *answering* and still not ours to
  // configure. Online is one question, "may this phone write to it" is another:
  // folding standby into `enabled` is what keeps a row from being offered for a
  // page whose every read would be refused.
  const enabled = deviceMode && remote.desktopOnline && supported && !standby;
  const resource = useDesktopResource(remote.getDesktopSettings, remote.desktopSettingsRevision, enabled && remote.desktopReadable);
  const disabled = !enabled || saving || resource.loading || resource.failed || !resource.data;
  // Provider pages read and write their own authoritative snapshot; the shared
  // settings revision refetches them whenever the desktop changes a provider.
  const goBackFromEditor = useCallback(() => {
    setRoutes(current => current.slice(0, -1));
  }, []);

  /**
   * A search result opens its page and clears the box, so the back arrow shows
   * the list the reader started from rather than the filter they finished with.
   */
  const openPage = useCallback((page: TitledSettingsPage) => {
    setQuery("");
    setRoutes(current => [...current, { name: page }]);
  }, []);

  /**
   * Whether this device page is reachable from the home right now.
   *
   * The same question its home row answers: a page whose row is missing or
   * disabled must not come back as a search result, or the result opens a page
   * that renders nothing.
   */
  function searchableDevicePage(page: TitledSettingsPage): boolean {
    switch (page) {
      case "models":
        return enabled;
      case "computerUse":
        return remote.capabilities?.has("computer_use_settings_v1") === true;
      case "providers":
        return providersSupported;
      case "skills":
        return skillsSupported;
      case "tasks":
        return tasksSupported;
      case "council":
        return councilSupported(remote.capabilities);
      case "fusion":
        return remote.capabilities?.has("fusion_settings_v1") === true;
      default:
        return true;
    }
  }

  const changeSettings = async (patch: Partial<DesktopSettings>) => {
    if (disabled || writing.current || !active.current) return;
    writing.current = true;
    setSaving(true);
    setFailed(null);
    try {
      await remote.updateDesktopSettings(patch);
    } catch {
      if (active.current) setFailed("desktopSettings.saveFailed");
    } finally {
      writing.current = false;
      if (active.current) {
        // Read back even on failure: a lost reply can follow a successful save.
        await resource.reload();
        if (active.current) setSaving(false);
      }
    }
  };
  const selectApproval = async (tier: string) => {
    // A standby machine refuses this write at the host, so it is not sent: the
    // page is not reachable in that state, and this keeps the rule true for any
    // later caller that forgets to ask.
    if (!remote.desktopOnline || standby || saving || writing.current) return;
    writing.current = true;
    setSaving(true);
    setFailed(null);
    try { await remote.setApprovalTier(tier); }
    catch { if (active.current) setFailed("desktopSettings.saveFailed"); }
    finally { writing.current = false; if (active.current) setSaving(false); }
  };

  /**
   * Turn this phone's task-finished reminders on or off.
   *
   * The write is the switch's only source of truth: the store commits after
   * persistence succeeds, so a refused write leaves the row showing the value
   * that is actually in effect. Switching them on is also when the OS is asked
   * for permission (preparation was skipped while they were off — see the
   * notifications module, which watches this store).
   */
  const changeTaskFinishedReminders = async (next: boolean) => {
    setReminderSaveFailed(false);
    try {
      await setTaskFinishedReminders(next);
    } catch {
      if (active.current) setReminderSaveFailed(true);
    }
  };

  // Every page of a machine's settings reads the same snapshot, so the "this
  // desktop is too old" notice and the load status belong to whichever of them
  // is on screen. They used to live inside one page's automation section, which
  // is also why they left with it.
  const devicePageStatus = enabled
    ? <ResourceStatus loading={resource.loading || saving} failed={resource.failed} onReload={() => void resource.reload()} />
    : null;
  const oldDesktopNotice = remote.desktopOnline && !supported
    ? <Text style={settingsStyles.description}>{t("desktopSettings.updateDesktop")}</Text>
    : null;

  // Each level renders on its own; the stack keeps only the visible one mounted,
  // so returning to the provider list always re-reads the desktop's snapshot.
  function renderLevel() {
    // Taken over while a level was open: its reads are already refused, so the
    // page would either show data it can no longer vouch for or answer with the
    // "could not read the desktop" banner this milestone exists to remove. The
    // banner above is the page in that state, and taking control brings it back
    // in the same render.
    if (deviceMode && standby && page.name !== "home")
      return null;
    switch (page.name) {
      case "computerUse":
        return remote.desktopOnline && remote.capabilities?.has("computer_use_settings_v1")
          ? <ComputerUseSettingsPage />
          : null;
      case "providers":
        return <ProvidersSettingsPage
          onOpenBuiltin={provider => push({ name: "providerKey", provider })}
          onOpenCustom={provider => push({ name: "providerForm", provider })}
        />;
      case "providerKey":
        return <ProviderKeyPage key={page.provider.id} provider={page.provider} onSaved={goBackFromEditor} />;
      case "providerForm":
        return <CustomProviderPage key={page.provider?.id ?? "new"} onDone={goBackFromEditor} provider={page.provider} />;
      case "council": {
        if (!COUNCIL_VISIBLE)
          return null;
        const target = deviceId ?? phoneTarget?.desktopId;
        return target ? <CouncilSettings desktopId={target} targetInHeader={deviceMode} key={target} /> : <Text style={styles.notice}>{t("desktopSettings.offline")}</Text>;
      }
      case "fusion":
        return <FusionSettingsPage />;
      case "models":
        return enabled
          ? <ModelsSettingsPage settings={resource.data} disabled={disabled} onChange={patch => void changeSettings(patch)} />
          : null;
      case "skills":
        return remote.desktopOnline && skillsSupported
          ? <SkillsSettingsPage
              disabled={disabled}
              onChange={patch => void changeSettings(patch)}
              settings={resource.data}
            />
          : null;
      case "tasks":
        return remote.desktopOnline && tasksSupported
          ? <TasksSettingsPage
              desktopOnline={remote.desktopOnline}
              settings={resource.data}
              onBackLevel={registerPageBack}
              onOpenConversation={onOpenConversation}
            />
          : null;
      case "language":
        return <ScrollView contentContainerStyle={settingsStyles.content}>
          <SettingsSection title={t("desktopSettings.thisPhone")}><View style={settingsStyles.card}><LanguageSettings /></View></SettingsSection>
        </ScrollView>;
      case "appearance":
        return <ScrollView contentContainerStyle={settingsStyles.content}>
          <SettingsSection title={t("desktopSettings.thisPhone")}><View style={settingsStyles.card}><AppearanceSettings /></View></SettingsSection>
        </ScrollView>;
      // Not scoped to the paired desktop: following the account needs no
      // connection, so this level stays usable while the desktop is offline.
      case "followAccount":
        return <FollowAccountPage />;
      case "permission":
        return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
          <SettingsSection title={t("approvalTier.title")}>
            <View accessibilityRole="radiogroup" style={settingsStyles.section}>
              {(["manual", "sandbox", "auto", "off"] as const).filter(tier => (tier !== "sandbox" && tier !== "auto" || remote.sandboxAvailable) && (tier !== "auto" || remote.capabilities?.has("auto_approval_v1"))).map(tier =>
                <Pressable key={tier} accessibilityRole="radio" accessibilityLabel={t(`approvalTier.${tier}`)}
                  accessibilityHint={t(`desktopSettings.approvalInfo.${tier}`)}
                  accessibilityState={{ checked: remote.approvalTier === tier, disabled: !remote.desktopOnline || saving }}
                  disabled={!remote.desktopOnline || saving} onPress={() => void selectApproval(tier)}
                  style={[styles.approval, remote.approvalTier === tier && styles.approvalSelected]}>
                  <View style={settingsStyles.labelContainer}>
                    <Text style={settingsStyles.label}>{t(`approvalTier.${tier}`)}</Text>
                    <Text style={settingsStyles.description}>{t(`desktopSettings.approvalInfo.${tier}`)}</Text>
                  </View>
                  {remote.approvalTier === tier ? <Check size={20} color={colors.accent} /> : null}
                </Pressable>)}
            </View>
            {remote.sandboxAvailable && remote.sandboxCode === "available_write_only"
              ? <Text style={settingsStyles.description}>{t("approvalTier.upgrade")}</Text>
              : null}
          </SettingsSection>
          {oldDesktopNotice}
          {devicePageStatus}
        </ScrollView>;
      case "reply":
        return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
          <SettingsGroup>
            {/* Same value the desktop's own reply page writes: off draws no card
                on either surface, and the desktop's agent is not taught the fence. */}
            <SettingsSwitch label={t("desktopSettings.choiceCards")} description={t("desktopSettings.choiceCardsHint")}
              value={resource.data?.choiceCards ?? false} disabled={disabled} onChange={choiceCards => void changeSettings({ choiceCards })} />
            <SettingsSwitch label={t("desktopSettings.autoTitleFirstTurn")} description={t("desktopSettings.autoTitleFirstTurnHint")}
              value={resource.data?.autoTitleFirstTurn ?? false} disabled={disabled} onChange={autoTitleFirstTurn => void changeSettings({ autoTitleFirstTurn })} />
          </SettingsGroup>
          {oldDesktopNotice}
          {devicePageStatus}
        </ScrollView>;
      case "storage":
        return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
          <SettingsSection title={t("desktopSettings.archiveSection")}>
            {/* Both switches sit together because archiving follows them as one
                behaviour: what is cleared, and when a conversation is shelved at
                all. The cleanup toggle is on by default on the desktop, so its
                value is read from the snapshot rather than defaulted here. */}
            <SettingsGroup>
              <SettingsSwitch label={t("desktopSettings.archiveRunLogCleanup")} description={t("desktopSettings.archiveRunLogCleanupHint")}
                value={resource.data?.archiveRunLogCleanup ?? true} disabled={disabled}
                onChange={archiveRunLogCleanup => void changeSettings({ archiveRunLogCleanup })} />
              <SettingsSwitch label={t("desktopSettings.autoArchive")} description={t("desktopSettings.autoArchiveHint")}
                value={resource.data?.autoArchiveEnabled ?? false} disabled={disabled}
                onChange={autoArchiveEnabled => void changeSettings({ autoArchiveEnabled })} />
            </SettingsGroup>
            {/* An older desktop does not report the period; 30 is its own
                default, so the row still describes what that machine does. */}
            <SettingsField label={t("desktopSettings.autoArchiveIdleDays")} hint={t("desktopSettings.autoArchiveIdleDaysHint")}>
              <TextInput
                accessibilityLabel={t("desktopSettings.autoArchiveIdleDays")}
                editable={!disabled && (resource.data?.autoArchiveEnabled ?? false)}
                keyboardType="number-pad"
                style={[settingsStyles.input, !(resource.data?.autoArchiveEnabled ?? false) && { opacity: 0.5 }]}
                value={String(resource.data?.autoArchiveIdleDays ?? 30)}
                onChangeText={(text) => {
                  const days = Number.parseInt(text.replace(/[^0-9]/g, ""), 10);
                  // Out-of-range input is left alone rather than clamped: the
                  // desktop rejects it, and clamping would report a value the
                  // machine never stored.
                  if (Number.isInteger(days) && days >= 1 && days <= 365)
                    void changeSettings({ autoArchiveIdleDays: days });
                }}
              />
            </SettingsField>
          </SettingsSection>
          {oldDesktopNotice}
          {devicePageStatus}
        </ScrollView>;
      default:
        return deviceMode ? renderDeviceHome() : renderPhoneHome();
    }
  }

  /**
   * This phone's own settings.
   *
   * The home itself never requests desktop data. The Council shortcut names
   * the computer whose page will open alongside the phone startup preference.
   */
  function renderPhoneHome() {
    const searching = query.trim().length > 0;
    return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
      <SettingsSearchField onChange={setQuery} value={query} />
      {searching
        ? <SettingsSearchResults matches={searchMobileSettings(t, query, PHONE_SETTINGS_ENTRIES.filter(entry => entry.page !== "council" || phoneCouncil))} onOpen={openPage} />
        : <>
            <SettingsSection title={t("desktopSettings.thisPhone")}>
              <SettingsLink label={t("appearance.title")} onPress={() => push({ name: "appearance" })} />
              <SettingsLink label={t("language.title")} onPress={() => push({ name: "language" })} />
              {phoneCouncil && <SettingsLink label={t("desktopSettings.council")} detail={computerLabel(remote.desktops, phoneTarget.desktopId)}
                onPress={() => openPage("council")} />}
              {/* Deliberately never disabled: following the official account needs no
                  desktop connection, unlike every other row that used to be here. */}
              <SettingsLink label={t("desktopSettings.followAccount")} onPress={() => push({ name: "followAccount" })} />
              {/* Identity of this phone, not of a paired machine: the id a machine
                  records when it pairs here, so the two screens can be matched. */}
              <ThisDeviceIdRow />
              {onCheckUpdate
                ? <SettingsLink label={t("update.check")} disabled={checkingUpdate} loading={checkingUpdate} onPress={onCheckUpdate} />
                : null}
            </SettingsSection>
            {/* The reminder is drawn by this phone, so it is set here and not on the
                paired machine that ran the task: one choice covers every desktop the
                phone is paired with. */}
            <SettingsSection title={t("notifications.title")}>
              <SettingsSwitch
                description={t("notifications.taskFinishedHint")}
                label={t("notifications.taskFinished")}
                onChange={enabled => void changeTaskFinishedReminders(enabled)}
                value={taskFinishedReminders}
              />
              {reminderSaveFailed
                ? <Text accessibilityRole="alert" style={settingsStyles.error}>{t("notifications.saveFailed")}</Text>
                : null}
            </SettingsSection>
            <View style={styles.versionRow}>
              <Text style={styles.version}>{t("common.version", { version: VERSION })}</Text>
              <Text style={styles.version}>·</Text>
              <Pressable
                accessibilityRole="link"
                accessibilityLabel={t("common.privacyPolicy")}
                onPress={() => void openPrivacyPolicy(i18n.language)}
                hitSlop={8}
              >
                <Text style={styles.privacyLink}>{t("common.privacyPolicy")}</Text>
              </Pressable>
            </View>
          </>}
    </ScrollView>;
  }

  /**
   * One paired desktop: everything that is read from or written to it.
   *
   * Its name and icon are the phone's own record of the machine, not the
   * machine's settings, so they are not here: they are edited from the row of
   * the paired list that draws them (see `DesktopLabelDialog`). That split is
   * what keeps this page to one subject — what the machine answers — and keeps
   * a label editable while the machine is switched off.
   */
  function renderDeviceHome() {
    function entry(name: TitledSettingsPage, Icon: ComponentType<{ color: string; size: number }>, detail?: string) {
      const supportedPage = searchableDevicePage(name);
      const needsUpdate = !supportedPage && (name === "computerUse" || name === "fusion" || name === "council");
      return <SettingsLink
        label={t(`desktopSettings.${name}`)}
        disabled={!remote.desktopOnline || !supportedPage}
        icon={<View style={styles.entryIcon}><Icon color={colors.accent} size={18} /></View>}
        detail={remote.desktopOnline ? detail : undefined}
        description={needsUpdate ? t("desktopSettings.updateDesktop") : undefined}
        onPress={() => openPage(name)}
      />;
    }
    const archive = resource.data?.autoArchiveEnabled;
    const approval = ["manual", "sandbox", "auto", "off"].includes(remote.approvalTier)
      ? t(`approvalTier.${remote.approvalTier}`) : undefined;
    // Nothing on this level is openable while the machine is offline or driven
    // by another device, so the box is not offered: an empty result list would
    // say the settings do not exist.
    const searchable = remote.desktopOnline && !standby;
    const searching = searchable && query.trim().length > 0;
    return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
      {searchable ? <SettingsSearchField onChange={setQuery} value={query} /> : null}
      {searching
        ? <SettingsSearchResults matches={searchMobileSettings(t, query, DEVICE_SETTINGS_ENTRIES.filter(entry => searchableDevicePage(entry.page)))} onOpen={openPage} />
        : null}
      {/* A machine somebody else drives has no settings to show here: every row
          below it opens a page the desktop would refuse to answer, which is how
          this phone used to offer a stack of dead ends. The banner above names
          the holder and carries the takeover, so the page keeps the one action
          that changes the state instead of a list that pretends otherwise. */}
      {standby || searching
        ? null
        : (
            <>
              <SettingsSection title={t("desktopSettings.modelsAndSkills")}>
                <SettingsGroup>
                  {entry("providers", KeyRound)}
                  {entry("models", Boxes)}
                  {entry("fusion", MessagesSquare)}
                  {entry("skills", Blocks)}
                </SettingsGroup>
              </SettingsSection>
              <SettingsSection title={t("desktopSettings.conversationsAndTasks")}>
                <SettingsGroup>
                  {entry("reply", MessageSquare)}
                  {entry("storage", Archive, archive ? t("desktopSettings.archiveAfter", { days: resource.data?.autoArchiveIdleDays ?? 30 }) : undefined)}
                  {COUNCIL_VISIBLE && entry("council", CouncilIcon)}
                  {entry("tasks", CalendarClock)}
                </SettingsGroup>
              </SettingsSection>
              <SettingsSection title={t("desktopSettings.accessAndControl")}>
                <SettingsGroup>
                  {entry("permission", ShieldCheck, approval)}
                  {entry("computerUse", Monitor)}
                </SettingsGroup>
              </SettingsSection>
              {remote.desktopOnline && !(supported && skillsSupported && providersSupported && tasksSupported)
                ? <Text style={settingsStyles.description}>{t("desktopSettings.updateDesktop")}</Text> : null}
            </>
          )}
    </ScrollView>;
  }

  // iOS gets its inset from the KeyboardAvoidingView's padding; Android
  // edge-to-edge measures it itself (see `useKeyboardHeight`) and replaces the
  // bottom safe-area inset with the keyboard's height, because the covered
  // strip is no longer visible. Without this, a field near the bottom of a long
  // form had no scrollable path above the keyboard.
  const keyboardHeight = useKeyboardHeight();
  const bottomInset = Platform.OS === "android" && keyboardHeight > 0
    ? keyboardHeight
    : insets.bottom;
  return <KeyboardAvoidingView
    behavior={Platform.OS === "ios" ? "padding" : undefined}
    onAccessibilityEscape={goBack}
    // JS insets rather than SafeAreaView: this stack is presented in a native
    // Modal, whose views are not descendants of the app's SafeAreaProvider, so
    // the native SafeAreaView contributes nothing on Android.
    style={[settingsStyles.page, { paddingTop: insets.top, paddingBottom: bottomInset }]}
  >
    <View style={styles.column}>
    <View style={[styles.header, deviceMode && styles.deviceHeader]}>
      <Pressable accessibilityLabel={t("common.back")} accessibilityRole="button"
        onPress={goBack}
        style={({ pressed }) => [styles.headerButton, pressed && styles.pressed]}>
        <ArrowLeft size={22} color={colors.ink} />
      </Pressable>
      {deviceMode ? <PeerIconChip id={device?.icon} size={36} /> : null}
      <View style={styles.heading}>
        <Text accessibilityRole="header" numberOfLines={1} style={deviceMode ? styles.deviceTitle : styles.title}>{page.name === "home"
          ? deviceMode ? deviceName : t("sessions.settings")
          : t(`desktopSettings.${page.name}`)}</Text>
        {deviceMode ? <Text numberOfLines={1} style={styles.deviceName}>
          {page.name === "home" ? t("desktops.deviceSettings") : t("desktopSettings.boundDesktop", { name: deviceName })}
        </Text> : null}
      </View>
      {deviceMode && page.name === "home" && remote.desktopOnline && !standby
        ? <View style={styles.connected}><Text style={styles.connectedText}>{t("connection.connected")}</Text></View> : null}
    </View>
    {/* A machine another device drives refuses every read this page makes, so
        the page used to answer "无法读取桌面端数据，请重试" over a desktop that was
        answering fine — just not to this phone. Say what is happening and offer
        the one action that changes it. */}
    {deviceMode && standby
      ? (
          <View style={styles.standby}>
            <Text style={styles.standbyTitle}>
              {holderName
                ? t("connection.controlHeldBy", { name: holderName })
                : t("connection.controlHeldByUnknown")}
            </Text>
            <Text style={settingsStyles.description}>{t("connection.standbyPageHint")}</Text>
            <View>
              <Button
                compact
                label={t("connection.takeControl")}
                loading={takingControl}
                onPress={() => void takeControl()}
                variant="secondary"
              />
            </View>
            {takeControlFailed
              ? <Text accessibilityRole="alert" style={settingsStyles.error}>{t("connection.takeControlFailed")}</Text>
              : null}
          </View>
        )
      : null}
    {failed ? <Text accessibilityRole="alert" style={[styles.notice, settingsStyles.error]}>{t(failed)}</Text> : null}
    {page.name === "models" && enabled && (resource.failed || resource.loading) ? <View style={styles.notice}>
      <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    </View> : null}
    {deviceMode && !remote.desktopOnline ? <Text style={styles.notice}>{t("desktopSettings.offline")}</Text> : null}
    {renderLevel()}
    </View>
  </KeyboardAvoidingView>;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  column: { flex: 1, width: "100%", maxWidth: layout.formMaxWidth, alignSelf: "center", paddingTop: spacing.sm },
  header: { flexDirection: "row", alignItems: "center", gap: spacing.sm, minHeight: 56, paddingHorizontal: layout.gutter, marginBottom: spacing.md },
  heading: { flex: 1, minWidth: 0 },
  title: { color: theme.colors.inkStrong, fontSize: theme.font(22), fontWeight: "700" },
  headerButton: { width: layout.touchTarget, height: layout.touchTarget, borderRadius: radius.md, alignItems: "center", justifyContent: "center" },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  deviceHeader: { marginBottom: 0, paddingLeft: spacing.sm, paddingBottom: spacing.sm, borderBottomColor: theme.colors.lineSoft, borderBottomWidth: StyleSheet.hairlineWidth },
  deviceTitle: { fontSize: theme.font(17), fontWeight: "700", color: theme.colors.inkStrong },
  deviceName: { color: theme.colors.inkMuted, fontSize: theme.font(12), marginTop: 2 },
  connected: { paddingHorizontal: spacing.sm, paddingVertical: spacing.xs, backgroundColor: theme.colors.successSoft, borderRadius: radius.pill },
  connectedText: { color: theme.colors.success, fontSize: theme.font(12), fontWeight: "600" },
  entryIcon: { alignItems: "center", justifyContent: "center", marginRight: spacing.xs, width: 28, height: 28, borderRadius: radius.sm, backgroundColor: theme.colors.accentSoft },
  version: { ...createSettingsStyles(theme).description, textAlign: "center", paddingBottom: 0 },
  versionRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: spacing.xs,
    paddingHorizontal: layout.gutter,
  },
  privacyLink: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    fontWeight: "600",
    textDecorationLine: "underline",
  },
  notice: { color: theme.colors.inkMuted, padding: layout.gutter, fontSize: theme.font(13) },
  standby: {
    marginHorizontal: layout.gutter,
    marginBottom: spacing.md,
    padding: spacing.md,
    gap: spacing.sm,
    borderWidth: 1,
    borderColor: theme.colors.warning,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.warningSoft,
  },
  standbyTitle: { color: theme.colors.inkStrong, fontSize: theme.font(14), fontWeight: "600" },
  approval: { minHeight: layout.touchTarget, flexDirection: "row", alignItems: "center", gap: spacing.sm, padding: spacing.md, borderWidth: 1, borderColor: theme.colors.line, borderRadius: radius.md, backgroundColor: theme.colors.surface },
  approvalSelected: { borderColor: theme.colors.accent, backgroundColor: theme.colors.accentSoft },
}));
