import { useMemo, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react-native";
import { Pressable, SectionList, StyleSheet, Switch, Text, TextInput, View } from "react-native";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import { modelReference, isModelPickerVisible, localizedModelDescription, type DesktopSettings, type RemoteModel } from "../../remote/types";
import { layout, radius, spacing } from "../../theme/tokens";
import { createThemedStyles, useTheme } from "../../theme/ThemeContext";
import { ResourceStatus, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
import { CLI_ADAPTERS, useCliAdapter, type CliAdapter } from "./useCliAdapter";
import { useDesktopResource } from "./useDesktopResource";

type SettingsModel = RemoteModel & { adapter?: CliAdapter; enabled?: boolean; free?: boolean };

function useAdapterModels(adapter: CliAdapter) {
  const status = useCliAdapter(adapter);
  const { supported, data, pending, change } = status;
  const disabled = !!pending || status.failed || data?.state === "checking";
  const rows = useMemo<SettingsModel[] | undefined>(() => {
    // Hosts without a model-selection API still own ordinary catalogue rows.
    // A conflicting provider ID likewise belongs to the user's custom provider.
    if (!supported || data?.state === "conflict") return undefined;
    if (!data?.enabled) return [];
    const selected = pending?.[0] === "set_models" ? new Set(pending[1]) : null;
    return data.models?.map(model => ({
      ...model, adapter, provider: `${adapter}-cli`,
      enabled: pending?.[0] === "all_models" || (selected?.has(model.id) ?? model.enabled),
    }));
  }, [adapter, supported, data, pending]);

  function setVisibility(models: SettingsModel[], visible: boolean, all: boolean) {
    if (disabled || !rows?.length) return;
    // Only the full group switch opts in to future discoveries. A search or
    // individual switch changes just those IDs, preserving off-screen choices.
    if (visible && all) return void change("all_models");
    const targets = new Set(models.map(model => model.id));
    const ids = rows.filter(row => targets.has(row.id) ? visible : row.enabled).map(row => row.id);
    void change("set_models", ids);
  }
  const automatic = pending ? pending[0] === "all_models" : data?.allModels;
  return { ...status, rows, disabled, automatic, setVisibility };
}

/** One provider and the models it contributes to the visibility list. */
interface ModelGroup {
  id: string;
  title: string;
  models: SettingsModel[];
  /** The models actually rendered: a folded group renders none. */
  data: SettingsModel[];
  expanded: boolean;
}

/**
 * One provider heading. Tapping the title folds the group; the switch is the
 * same bulk toggle the flat list used to offer, and stays outside the press
 * target so flipping it never folds the group.
 */
function GroupHeader({ description, disabled, mixed, expanded, foldDisabled, title, value, onChange, onFold }: {
  description: string;
  mixed: boolean;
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
  return <View style={[settingsStyles.row, styles.group, expanded && styles.openGroup]}>
    <Pressable accessibilityLabel={title} accessibilityRole="button"
      accessibilityState={{ disabled: foldDisabled, expanded }} disabled={foldDisabled} onPress={onFold}
      style={styles.groupLabel}>
      {expanded ? <ChevronDown size={18} color={colors.inkMuted} /> : <ChevronRight size={18} color={colors.inkMuted} />}
      <View style={styles.groupText}>
        <Text style={styles.groupTitle}>{title}</Text>
        <Text style={settingsStyles.description}>{description}</Text>
      </View>
    </Pressable>
    <Switch accessibilityState={{ checked: mixed ? "mixed" : value, disabled }} accessibilityLabel={t("desktopSettings.toggleProvider", { name: title })} disabled={disabled}
      onValueChange={onChange} trackColor={{ false: mixed ? colors.accentDisabled : colors.line, true: colors.accent }} value={value} />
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
  const codex = useAdapterModels("codex");
  const opencode = useAdapterModels("opencode");
  const agy = useAdapterModels("agy");
  const adapters = { codex, opencode, agy };
  const resources = [resource, ...Object.values(adapters)];
  const loading = resources.some(item => item.loading);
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
  const isVisible = (model: SettingsModel) => model.adapter
    ? !!model.enabled
    : hostKnowsEnabledModels ? isModelPickerVisible(model, visibility) : !hidden.has(modelReference(model));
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
  const catalog = useMemo(() => {
    // The normal list contains only enabled CLI models. Replace, don't append
    // to, that subset when the adapter supplies its complete catalogue.
    const models: SettingsModel[] = [];
    const existing = new Map<string, RemoteModel>();
    const adapterRows = new Map([
      ["codex-cli", codex.rows], ["opencode-cli", opencode.rows], ["agy-cli", agy.rows],
    ]);
    for (const model of resource.data ?? []) {
      if (model.provider && adapterRows.get(model.provider))
        existing.set(modelReference(model), model);
      else models.push(model);
    }
    for (const rows of adapterRows.values()) {
      // Only advertise the inputs on the agy adapter row, not stale picker flags.
      for (const row of rows ?? []) models.push(row.adapter === "agy" ? row : { ...existing.get(modelReference(row)), ...row });
    }
    return models;
  }, [resource.data, codex.rows, opencode.rows, agy.rows]);

  const groups = useMemo<ModelGroup[]>(() => {
    const providerNames = new Map(
      [...providers.data?.builtin ?? [], ...providers.data?.custom ?? []].map(provider => [provider.id, provider.name]),
    );
    const byProvider = new Map<string, SettingsModel[]>();
    for (const model of catalog) {
      const provider = model.provider ?? "";
      if (model.adapter) providerNames.set(provider, t(`desktopSettings.${model.adapter}.title`));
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
  }, [catalog, folded, needle, providers.data, searching, t]);

  /**
   * Turn ordinary catalogue models on or off. CLI rows use the host allowlist.
   *
   * Off is always recorded in `hiddenModels` (an explicit off beats a
   * recommendation) and drops any `enabledModels` entry it had. On removes it
   * from `hiddenModels` and — for a platform model the platform does not
   * recommend — records it in `enabledModels`, which is what makes it appear in
   * the picker. A model the reader connected themselves needs no entry: it is
   * visible unless turned off.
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
  const setVisibility = (models: SettingsModel[], visible: boolean, all = false) => {
    if (!settings || disabled) return;
    const adapter = models[0]?.adapter;
    if (adapter) return adapters[adapter].setVisibility(models, visible, all);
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

  function modelDescription(item: SettingsModel) {
    if (item.adapter === "agy") {
      const inputs = [
        item.supportsImages && t("desktopSettings.adapterModels.images"),
        item.supportsAudio && t("desktopSettings.adapterModels.audio"),
        item.supportsVideo && t("desktopSettings.adapterModels.mp4"),
      ].filter(Boolean).join(" ");
      if (inputs) return `${item.id} · ${inputs}`;
    }
    if (item.free) return `${item.id} · ${t("desktopSettings.adapterModels.free")}`;
    return localizedModelDescription(item, i18n.language) ?? item.id;
  }

  // A background refresh is not a reason to disable the rows: the reader is
  // mid-gesture, and the page already draws a complete list.
  const rowsDisabled = (model: SettingsModel) => disabled || !settings || (model.adapter
    ? adapters[model.adapter].disabled
    : resource.failed && resource.data === null);
  const allFolded = groups.length > 0 && groups.every(group => !group.expanded);
  return <SectionList<SettingsModel, ModelGroup>
    sections={groups}
    keyExtractor={modelReference}
    contentContainerStyle={[settingsStyles.content, styles.list]}
    keyboardShouldPersistTaps="handled"
    stickySectionHeadersEnabled={false}
    ListHeaderComponent={<View style={settingsStyles.section}>
      <Text style={settingsStyles.description}>{t("desktopSettings.modelsHint")}</Text>
      <View style={styles.tools}>
        <TextInput accessibilityLabel={t("desktopSettings.searchModels")} placeholder={t("desktopSettings.searchModels")}
          autoCapitalize="none" autoCorrect={false} placeholderTextColor={colors.inkMuted} value={query} onChangeText={setQuery} style={[settingsStyles.search, styles.search]} />
        <Button compact variant="ghost" disabled={searching || !groups.length}
          label={t(allFolded ? "desktopSettings.expandAll" : "desktopSettings.collapseAll")}
          onPress={() => setFolded(new Set(allFolded ? [] : groups.map(group => group.id)))} />
      </View>
      <ResourceStatus loading={loading} failed={resources.some(item => item.failed)}
        onReload={() => resources.forEach(item => { if (item.failed) void item.reload(); })} />
      {CLI_ADAPTERS.map(adapter => adapters[adapter].saveFailed
        ? <Text key={adapter} accessibilityRole="alert" style={settingsStyles.error}>{t(`desktopSettings.${adapter}.saveFailed`)}</Text>
        : null)}
    </View>}
    renderSectionHeader={({ section }) => {
      const hiddenCount = section.models.filter(model => !isVisible(model)).length;
      const first = section.models[0]!;
      const count = hiddenCount > 0
        ? `${t("desktopSettings.providerModelCount", { count: section.models.length })} · ${t("desktopSettings.hiddenModelCount", { count: hiddenCount })}`
        : t("desktopSettings.providerModelCount", { count: section.models.length });
      const automatic = first.adapter && adapters[first.adapter].automatic;
      const description = !searching && automatic != null
        ? `${count} · ${t(automatic ? "desktopSettings.adapterModels.auto" : "desktopSettings.adapterModels.manual")}`
        : count;
      return <GroupHeader description={description} disabled={rowsDisabled(first)} expanded={section.expanded}
        mixed={hiddenCount > 0 && hiddenCount < section.models.length}
        foldDisabled={searching} onFold={() => toggleFolded(section.id)}
        onChange={visible => setVisibility(section.models, visible, !searching)}
        title={section.title || t("desktopSettings.models")}
        value={section.models.every(model => isVisible(model))} />;
    }}
    renderItem={({ item, index, section }) => <View style={[styles.model, index === section.data.length - 1 && styles.lastModel]}>
      <SettingsSwitch compact
        label={item.label || item.id}
        description={modelDescription(item)}
        value={isVisible(item)}
        disabled={rowsDisabled(item)}
        onChange={visible => setVisibility([item], visible)} />
    </View>}
    ListEmptyComponent={!loading
      ? <Text style={settingsStyles.description}>{t("desktopSettings.noModels")}</Text>
      : undefined}
  />;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  list: { gap: 0 },
  tools: { flexDirection: "row", alignItems: "center", gap: spacing.xs },
  search: { flex: 1, minWidth: 0 },
  group: { marginTop: spacing.md, paddingVertical: spacing.sm, borderWidth: StyleSheet.hairlineWidth, backgroundColor: theme.colors.surfaceSubtle },
  openGroup: { borderBottomLeftRadius: 0, borderBottomRightRadius: 0 },
  groupLabel: { minHeight: layout.touchTarget, alignItems: "center", flex: 1, flexDirection: "row", gap: spacing.sm, minWidth: 0 },
  groupText: { flex: 1, minWidth: 0, gap: spacing.xs },
  groupTitle: { color: theme.colors.ink, flexShrink: 1, fontSize: theme.font(15), fontWeight: "600" },
  model: { backgroundColor: theme.colors.surface, borderColor: theme.colors.line, borderWidth: StyleSheet.hairlineWidth, borderTopWidth: 0, paddingStart: spacing.lg, overflow: "hidden" },
  lastModel: { borderBottomLeftRadius: radius.lg, borderBottomRightRadius: radius.lg },
}));
