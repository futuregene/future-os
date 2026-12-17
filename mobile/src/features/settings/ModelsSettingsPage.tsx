import { useMemo, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react-native";
import { Pressable, SectionList, StyleSheet, Switch, Text, TextInput, View } from "react-native";
import { useTranslation } from "react-i18next";
import { useRemoteControls } from "../../remote/RemoteContext";
import { modelReference, isModelPickerVisible, localizedModelDescription, type DesktopSettings, type RemoteModel } from "../../remote/types";
import { spacing } from "../../theme/tokens";
import { createThemedStyles, useTheme } from "../../theme/ThemeContext";
import { ResourceStatus, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
import { useDesktopResource } from "./useDesktopResource";

/** One provider and the models it contributes to the visibility list. */
interface ModelGroup {
  id: string;
  title: string;
  models: RemoteModel[];
  /** The models actually rendered: a folded group renders none. */
  data: RemoteModel[];
  expanded: boolean;
}

/**
 * One provider heading. Tapping the title folds the group; the switch is the
 * same bulk toggle the flat list used to offer, and stays outside the press
 * target so flipping it never folds the group.
 */
function GroupHeader({ description, disabled, expanded, foldDisabled, title, value, onChange, onFold }: {
  description: string;
  disabled: boolean;
  expanded: boolean;
  foldDisabled: boolean;
  title: string;
  value: boolean;
  onChange(visible: boolean): void;
  onFold(): void;
}) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  return <View style={[settingsStyles.row, styles.group]}>
    <Pressable accessibilityLabel={title} accessibilityRole="button"
      accessibilityState={{ disabled: foldDisabled, expanded }} disabled={foldDisabled} onPress={onFold}
      style={styles.groupLabel}>
      {expanded ? <ChevronDown size={18} color={colors.inkMuted} /> : <ChevronRight size={18} color={colors.inkMuted} />}
      <View style={styles.groupText}>
        <Text style={styles.groupTitle}>{title}</Text>
        <Text style={settingsStyles.description}>{description}</Text>
      </View>
    </Pressable>
    <Switch accessibilityLabel={t("desktopSettings.toggleProvider", { name: title })} disabled={disabled}
      onValueChange={onChange} trackColor={{ false: colors.line, true: colors.accent }} value={value} />
  </View>;
}

export function ModelsSettingsPage({ settings, disabled, onChange }: {
  settings: DesktopSettings | null;
  disabled: boolean;
  onChange(patch: Partial<DesktopSettings>): void;
}) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors } = useTheme();
  const { t, i18n } = useTranslation();
  const remote = useRemoteControls();
  const resource = useDesktopResource(remote.listSettingsModels, remote.desktopSettingsRevision, remote.desktopReadable);
  // The desktop's own view, read for provider display names only. Whether a
  // provider can be called is already decided before the list ever reaches the
  // phone: the agent reports user-defined models as-is (a local endpoint may be
  // deliberately keyless) and built-in catalog models only when their provider
  // holds a credential. Nothing here filters on key state again.
  const named = remote.capabilities?.has("provider_management_v1") ?? false;
  const providers = useDesktopResource(remote.listProviders, remote.desktopSettingsRevision, remote.desktopReadable && named);
  const [query, setQuery] = useState("");
  const [folded, setFolded] = useState<ReadonlySet<string>>(() => new Set());
  /**
   * The switches as the reader just left them, until the write is acknowledged.
   *
   * The value comes from the desktop's settings snapshot, which only changes
   * after a round trip — so without this the switch sat on its old position
   * (disabled, because a save was in flight) and then jumped to the new one.
   * Cleared the moment a fresh snapshot arrives, so the desktop stays the
   * authority: a refused write falls back to what it holds.
   */
  const [pendingHidden, setPendingHidden] = useState<ReadonlySet<string> | null>(null);
  // Memoised because they feed the `visibility` memo below: an inline
  // `pending ?? new Set(...)` is a new object on every render, which would make
  // that memo re-run for nothing (and `react-hooks/exhaustive-deps` refuses it).
  const hidden = useMemo(
    () => pendingHidden ?? new Set<string>(settings?.hiddenModels ?? []),
    [pendingHidden, settings?.hiddenModels],
  );
  /**
   * The other half of an "on": a platform model the user turned on is recorded
   * in `enabledModels`, because the picker lists one only when the platform
   * recommends it or the reader enabled it. Held here for the same reason as the
   * hidden list — the snapshot only moves after a round trip.
   */
  const [pendingEnabled, setPendingEnabled] = useState<ReadonlySet<string> | null>(null);
  const enabled = useMemo(
    () => pendingEnabled ?? new Set<string>(settings?.enabledModels ?? []),
    [pendingEnabled, settings?.enabledModels],
  );
  const visibility = useMemo(
    () => ({
      hiddenModels: [...hidden],
      enabledModels: [...enabled],
      entitledModels: settings?.entitledModels,
    }),
    [hidden, enabled, settings?.entitledModels],
  );
  /**
   * Whether this desktop speaks the shortened picker's second list.
   *
   * A desktop older than the shortened picker answers the snapshot without
   * `enabledModels` and refuses a patch that carries it: its write surface
   * rejects fields it does not know, so the whole save failed with "unknown
   * field `enabledModels`" (the released v2.1.2 host, measured 2026-12-11). The
   * snapshot's own keys are the signal — the desktop echoes every writable
   * field — so a key it never sent is one it cannot accept, and the page keeps
   * that desktop's rule: hidden wins, everything else is listed.
   */
  const hostKnowsEnabledModels = settings?.enabledModels !== undefined;
  const isVisible = (model: RemoteModel) => hostKnowsEnabledModels
    ? isModelPickerVisible(model, visibility)
    : !hidden.has(modelReference(model));
  // Adjust during render rather than in an effect: the overlay exists only
  // until a snapshot that already carries the write arrives, and re-syncing it
  // in an effect would paint one frame of the old value first.
  const [seenSnapshot, setSeenSnapshot] = useState(settings?.hiddenModels);
  if (seenSnapshot !== settings?.hiddenModels) {
    setSeenSnapshot(settings?.hiddenModels);
    if (pendingHidden !== null) setPendingHidden(null);
    if (pendingEnabled !== null) setPendingEnabled(null);
  }

  const needle = query.trim().toLowerCase();
  const searching = needle.length > 0;
  const providerNames = useMemo(() => new Map(
    [...providers.data?.builtin ?? [], ...providers.data?.custom ?? []].map(provider => [provider.id, provider.name]),
  ), [providers.data]);

  const groups = useMemo<ModelGroup[]>(() => {
    const byProvider = new Map<string, RemoteModel[]>();
    for (const model of resource.data ?? []) {
      const provider = model.provider ?? "";
      const name = providerNames.get(provider) ?? provider;
      if (needle && !`${provider} ${name} ${model.label ?? ""} ${model.id}`.toLowerCase().includes(needle)) continue;
      const models = byProvider.get(provider) ?? [];
      models.push(model);
      byProvider.set(provider, models);
    }
    return [...byProvider].map(([id, models]) => {
      const expanded = searching || !folded.has(id);
      // A folded group keeps its heading (and bulk switch) but no model rows.
      return { id, title: providerNames.get(id) ?? id, models, data: expanded ? models : [], expanded };
    }).sort((left, right) => left.title.localeCompare(right.title));
  }, [folded, needle, providerNames, resource.data, searching]);

  /**
   * Turn one model on or off.
   *
   * Off is always recorded in `hiddenModels` (an explicit off beats a
   * recommendation) and drops any `enabledModels` entry it had. On removes it
   * from `hiddenModels` and — for a platform model the platform does not
   * recommend — records it in `enabledModels`, which is what makes it appear in
   * the picker. A model the reader connected themselves needs no entry: it is
   * visible unless turned off.
   */
  /**
   * The patch for one visibility change.
   *
   * `enabledModels` is sent only to a desktop that answered with the key: an
   * older one rejects the whole patch rather than ignoring half of it, and the
   * hidden set alone already says what its picker (which lists every model it
   * was given) has to honour.
   */
  const writeVisibility = (hiddenModels: ReadonlySet<string>, enabledModels: ReadonlySet<string>) =>
    hostKnowsEnabledModels
      ? { hiddenModels: [...hiddenModels], enabledModels: [...enabledModels] }
      : { hiddenModels: [...hiddenModels] };
  const setVisibility = (models: RemoteModel[], visible: boolean) => {
    if (!settings || disabled) return;
    const keys = models.map(modelReference);
    const keySet = new Set(keys);
    if (!visible) {
      const nextHidden = new Set(hidden);
      for (const key of keys) nextHidden.add(key);
      const nextEnabled = new Set([...enabled].filter(key => !keySet.has(key)));
      setPendingHidden(nextHidden);
      setPendingEnabled(nextEnabled);
      onChange(writeVisibility(nextHidden, nextEnabled));
      return;
    }
    const nextHidden = new Set([...hidden].filter(key => !keySet.has(key)));
    const toEnable = models
      .filter(model => model.provider === "future" && !model.recommended)
      .map(modelReference);
    const nextEnabled = new Set([...enabled, ...toEnable]);
    setPendingHidden(nextHidden);
    setPendingEnabled(nextEnabled);
    onChange(writeVisibility(nextHidden, nextEnabled));
  };
  const toggleFolded = (id: string) => setFolded(current => {
    const next = new Set(current);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  });

  // A background refresh is not a reason to disable the rows: the reader is
  // mid-gesture, and the page already draws a complete list.
  const rowsDisabled = disabled || !settings || (resource.failed && resource.data === null);
  return <SectionList<RemoteModel, ModelGroup>
    sections={groups}
    keyExtractor={modelReference}
    contentContainerStyle={settingsStyles.content}
    keyboardShouldPersistTaps="handled"
    stickySectionHeadersEnabled={false}
    ListHeaderComponent={<View style={settingsStyles.section}>
      <Text style={settingsStyles.description}>{t("desktopSettings.modelsHint")}</Text>
      <TextInput accessibilityLabel={t("desktopSettings.searchModels")} placeholder={t("desktopSettings.searchModels")}
        placeholderTextColor={colors.inkMuted} value={query} onChangeText={setQuery} style={settingsStyles.search} />
      <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    </View>}
    renderSectionHeader={({ section }) => {
      const hiddenCount = section.models.filter(model => !isVisible(model)).length;
      const description = hiddenCount > 0
        ? `${t("desktopSettings.providerModelCount", { count: section.models.length })} · ${t("desktopSettings.hiddenModelCount", { count: hiddenCount })}`
        : t("desktopSettings.providerModelCount", { count: section.models.length });
      return <GroupHeader description={description} disabled={rowsDisabled} expanded={section.expanded}
        foldDisabled={searching} onFold={() => toggleFolded(section.id)}
        onChange={visible => setVisibility(section.models, visible)}
        title={section.title || t("desktopSettings.models")}
        value={section.models.every(model => isVisible(model))} />;
    }}
    renderItem={({ item }) => <View style={styles.model}>
      <SettingsSwitch
        label={item.label || item.id}
        description={localizedModelDescription(item, i18n.language) ?? item.id}
        value={isVisible(item)}
        disabled={rowsDisabled}
        onChange={visible => setVisibility([item], visible)} />
    </View>}
    ListEmptyComponent={!resource.loading
      ? <Text style={settingsStyles.description}>{t("desktopSettings.noModels")}</Text>
      : undefined}
  />;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  group: { backgroundColor: theme.colors.surfaceSubtle },
  groupLabel: { alignItems: "center", flex: 1, flexDirection: "row", gap: spacing.sm, minWidth: 0 },
  groupText: { flex: 1, minWidth: 0, gap: spacing.xs },
  groupTitle: { color: theme.colors.ink, flexShrink: 1, fontSize: theme.font(15), fontWeight: "600" },
  model: { marginStart: spacing.lg },
}));
