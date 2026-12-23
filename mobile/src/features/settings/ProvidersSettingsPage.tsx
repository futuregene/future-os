import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, ScrollView, Text, View } from "react-native";
import { Check, Square } from "lucide-react-native";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import { useTheme } from "../../theme/ThemeContext";
import type { CliAdapterArgs } from "../../remote/useDesktopManagement";
import type { RemoteBuiltinProvider, RemoteCustomProvider } from "../../remote/types";
import { ResourceStatus, SettingsLink, SettingsSection, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
import { useDesktopResource } from "./useDesktopResource";

/** The account provider is signed in from the desktop; never editable here. */
const FUTURE_PROVIDER_ID = "future";

/** Built-in providers listed before the rest fold behind the "more" button. */
const BUILTIN_PREVIEW_COUNT = 5;

/**
 * Built-in ordering: the account provider first (it is signed in from the
 * desktop), then the providers that already hold a key, then the rest — each
 * group keeping the desktop catalog's order.
 */
function orderBuiltin(providers: RemoteBuiltinProvider[]): RemoteBuiltinProvider[] {
  const rank = (provider: RemoteBuiltinProvider) =>
    provider.id === FUTURE_PROVIDER_ID ? 0 : provider.hasApiKey ? 1 : 2;
  return [...providers].sort((a, b) => rank(a) - rank(b));
}

/**
 * Providers and their models, as configured on the paired desktop. Everything
 * shown (and written) is desktop state: the phone keeps no copy, and a key that
 * already exists is only ever reported as set/not set.
 */
export function ProvidersSettingsPage({ onOpenBuiltin, onOpenCustom }: {
  onOpenBuiltin(provider: RemoteBuiltinProvider): void;
  onOpenCustom(provider: RemoteCustomProvider | null): void;
}) {
  const settingsStyles = useSettingsStyles();
  const { t } = useTranslation();
  const remote = useRemoteControls();
  const [showAllBuiltin, setShowAllBuiltin] = useState(false);
  const supported = remote.capabilities?.has("provider_management_v1") ?? false;
  const enabled = remote.desktopOnline && supported;
  const resource = useDesktopResource(remote.listProviders, remote.desktopSettingsRevision, enabled && remote.desktopReadable);
  const builtin = orderBuiltin(resource.data?.builtin ?? []);
  const custom = resource.data?.custom ?? [];
  const visibleBuiltin = showAllBuiltin ? builtin : builtin.slice(0, BUILTIN_PREVIEW_COUNT);
  const foldedBuiltinCount = builtin.length - BUILTIN_PREVIEW_COUNT;
  const modelCount = (count: number) => t("desktopSettings.providerModelCount", { count });
  const keyState = (hasApiKey: boolean) => hasApiKey ? t("desktopSettings.providerKeySet") : t("desktopSettings.providerKeyMissing");

  return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
    <Text style={settingsStyles.description}>{t("desktopSettings.providersHint")}</Text>
    {!remote.desktopOnline || !supported
      ? <Text style={settingsStyles.description}>{t("desktopSettings.updateDesktop")}</Text>
      : null}
    {enabled && remote.desktopReadable && (["codex", "opencode"] as const).map(adapter => remote.capabilities.has(`${adapter}_adapter_v1`)
      ? <CliAdapterSettings key={`${remote.activeDesktopId}:${adapter}`} adapter={adapter} />
      : null)}
    {/* Custom providers first, so the user's own entries stay above the built-in catalog. */}
    <SettingsSection title={t("desktopSettings.customProviders")}>
      {custom.length === 0
        ? <Text style={settingsStyles.description}>{t("desktopSettings.noCustomProviders")}</Text>
        : custom.map(provider => <SettingsLink
          key={provider.id}
          label={provider.name}
          description={`${modelCount(provider.models.length)} · ${keyState(provider.hasApiKey)}`}
          disabled={!enabled}
          onPress={() => onOpenCustom(provider)}
        />)}
      <Button compact disabled={!enabled} label={t("desktopSettings.addProvider")} onPress={() => onOpenCustom(null)} variant="secondary" />
    </SettingsSection>
    <SettingsSection title={t("desktopSettings.builtinProviders")}>
      {visibleBuiltin.map(provider => provider.id === FUTURE_PROVIDER_ID
        ? <View key={provider.id} style={settingsStyles.row}>
          <View style={settingsStyles.labelContainer}>
            <Text style={settingsStyles.label}>{provider.name}</Text>
            <Text style={settingsStyles.description}>{t("desktopSettings.providerManaged")}</Text>
          </View>
        </View>
        : <SettingsLink
          key={provider.id}
          label={provider.name}
          description={provider.requiresBaseUrl
            ? `${modelCount(provider.modelCount)} · ${t("desktopSettings.providerBaseUrlNeeded")}`
            : `${modelCount(provider.modelCount)} · ${keyState(provider.hasApiKey)}`}
          disabled={!enabled}
          onPress={() => onOpenBuiltin(provider)}
        />)}
      {foldedBuiltinCount > 0
        ? <Button compact variant="secondary"
          label={showAllBuiltin
            ? t("desktopSettings.hideMoreBuiltin")
            : t("desktopSettings.showMoreBuiltin", { count: foldedBuiltinCount })}
          onPress={() => setShowAllBuiltin(value => !value)} />
        : null}
      <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    </SettingsSection>
  </ScrollView>;
}

/** Always use the settings page's desktop scope, not the phone's current chat. */
function CliAdapterSettings({ adapter }: { adapter: "codex" | "opencode" }) {
  const { colors } = useTheme();
  const { t, i18n } = useTranslation();
  const styles = useSettingsStyles();
  const { codexAdapter, opencodeAdapter, desktopSettingsRevision, refreshModels } = useRemoteControls();
  const request = adapter === "codex" ? codexAdapter : opencodeAdapter;
  const load = useCallback(() => request("status"), [request]);
  const { data, failed, loading, reload } = useDesktopResource(load, desktopSettingsRevision, true);
  // undefined closes the editor; null follows all current and future models.
  const [draft, setDraft] = useState<string[] | null>();
  const [pending, setPending] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  useEffect(() => {
    if (failed || pending || data?.state !== "checking") return;
    const timer = setTimeout(() => void reload(), 1500);
    return () => clearTimeout(timer);
  }, [data, failed, pending, reload]);

  async function change(...args: CliAdapterArgs) {
    setPending(true);
    setSaveFailed(false);
    try {
      await request(...args);
      if (args[0] !== "recheck")
        setDraft(undefined);
      void refreshModels();
    } catch {
      setSaveFailed(true);
    } finally {
      // A lost reply need not mean the setting was left unchanged.
      await reload();
      setPending(false);
    }
  }

  const models = data?.models ?? [];
  const canChoose = data?.enabled && !failed && models.length > 0;
  // The section heading already names the route. Keep model names legible on narrow screens.
  const modelLabel = (label: string) => adapter === "opencode" ? label.replace(/^OpenCode(?: Go)? · /, "") : label;
  const groups = adapter === "codex"
    ? [{ title: null, rows: models }]
    : [
        { title: t("desktopSettings.adapterModels.go"), rows: models.filter(model => model.id.startsWith("opencode-go/")) },
        { title: t("desktopSettings.adapterModels.standard"), rows: models.filter(model => !model.id.startsWith("opencode-go/")) },
      ];
  const selected = draft ?? models.map(model => model.id);
  function editSelection() {
    setDraft(draft !== undefined ? undefined : data?.allModels ? null : models.filter(model => model.enabled).map(model => model.id));
  }
  function toggle(id: string) {
    setDraft(selected.includes(id) ? selected.filter(item => item !== id) : [...selected, id]);
  }
  function save() {
    if (draft === null)
      void change("all_models");
    else if (draft !== undefined)
      void change("set_models", draft);
  }

  const state = pending || !data ? "checking" : data.state;
  const message = t(`desktopSettings.${adapter}.state.${state}`, { defaultValue: t(`desktopSettings.${adapter}.state.failed`) });
  const details = data?.enabled && state !== "checking" && !failed
    ? [
      data.version,
      t("desktopSettings.providerModelCount", { count: data.modelCount }),
      data.checkedAtMs != null && t(`desktopSettings.${adapter}.checked`, { time: new Date(data.checkedAtMs).toLocaleString(i18n.language) }),
    ].filter(Boolean).join(" · ")
    : null;
  return <SettingsSection>
    <SettingsSwitch
      label={t(`desktopSettings.${adapter}.title`)}
      description={t(`desktopSettings.${adapter}.hint`)}
      value={data?.enabled ?? false}
      disabled={!data || failed || pending}
      onChange={value => void change(value ? "enable" : "disable")}
    />
    {!failed && !loading ? <Text accessibilityLiveRegion="polite" style={styles.description}>{[message, details].filter(Boolean).join(" · ")}</Text> : null}
    {saveFailed ? <Text accessibilityRole="alert" style={styles.error}>{t(`desktopSettings.${adapter}.saveFailed`)}</Text> : null}
    {data?.enabled && !failed ? <View style={styles.actions}>
      {canChoose ? <Button compact variant="secondary" disabled={state === "checking"}
        label={t(draft === undefined ? "desktopSettings.adapterModels.choose" : "common.close")} onPress={editSelection} /> : null}
      <Button compact variant="secondary" disabled={state === "checking"}
        label={t(`desktopSettings.${adapter}.recheck`)} onPress={() => void change("recheck")} />
    </View> : null}
    {canChoose && draft !== undefined ? <View style={[styles.card, styles.section]}>
      <View style={styles.actions}>
        <Button compact variant="secondary" label={t("desktopSettings.adapterModels.all")} onPress={() => setDraft(null)} disabled={state === "checking"} />
        <Button compact variant="ghost" label={t("desktopSettings.adapterModels.none")} onPress={() => setDraft([])} disabled={state === "checking"} />
        <Button compact label={t("desktopSettings.save")} onPress={save} disabled={state === "checking"} />
      </View>
      <Text style={styles.description}>{t("desktopSettings.adapterModels.selected", { selected: selected.length, total: models.length })} · {t(draft === null ? "desktopSettings.adapterModels.auto" : "desktopSettings.adapterModels.manual")}</Text>
      {groups.map(({ title, rows }) => rows.length > 0 ? <View key={title ?? adapter}>
        {title ? <Text accessibilityRole="header" style={styles.sectionTitle}>{title}</Text> : null}
        {rows.map(model => {
          const checked = selected.includes(model.id);
          return <Pressable key={model.id} accessibilityRole="checkbox" accessibilityState={{ checked, disabled: state === "checking" }}
            disabled={state === "checking"} onPress={() => toggle(model.id)}
            style={({ pressed }) => [styles.actions, { flexWrap: "nowrap", alignItems: "center", minHeight: 44 }, pressed && styles.pressed]}>
            {checked ? <Check size={18} color={colors.accent} /> : <Square size={18} color={colors.inkMuted} />}
            <Text style={[styles.label, { flex: 1 }]}>{modelLabel(model.label || model.id)}</Text>
            {model.free ? <Text style={[styles.fieldLabel, { color: colors.accent, backgroundColor: colors.accentSoft, paddingHorizontal: 6, borderRadius: 5 }]}>{t("desktopSettings.adapterModels.free")}</Text> : null}
          </Pressable>;
        })}
      </View> : null)}
    </View> : null}
    <ResourceStatus loading={loading} failed={failed} onReload={() => void reload()} />
  </SettingsSection>;
}
