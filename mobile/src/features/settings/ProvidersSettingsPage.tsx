import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ScrollView, Text, View } from "react-native";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import { useCliAdapter, type CliAdapter } from "./useCliAdapter";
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
  const adapters = (["codex", "opencode"] as const).filter(adapter => remote.capabilities?.has(`${adapter}_adapter_v1`));
  const resource = useDesktopResource(remote.listProviders, remote.desktopSettingsRevision, enabled && remote.desktopReadable);
  const builtin = orderBuiltin(resource.data?.builtin ?? []);
  const custom = resource.data?.custom ?? [];
  const visibleBuiltin = showAllBuiltin ? builtin : builtin.slice(0, BUILTIN_PREVIEW_COUNT);
  const foldedBuiltinCount = builtin.length - BUILTIN_PREVIEW_COUNT;
  const modelCount = (count: number) => t("desktopSettings.providerModelCount", { count });
  const keyState = (hasApiKey: boolean) => hasApiKey ? t("desktopSettings.providerKeySet") : t("desktopSettings.providerKeyMissing");

  return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
    <Text style={settingsStyles.description}>{t(adapters.length ? "desktopSettings.cliProvidersHint" : "desktopSettings.providersHint")}</Text>
    {!remote.desktopOnline || !supported
      ? <Text style={settingsStyles.description}>{t("desktopSettings.updateDesktop")}</Text>
      : null}
    {enabled && remote.desktopReadable && adapters.map(adapter =>
      <CliAdapterSettings key={`${remote.activeDesktopId}:${adapter}`} adapter={adapter} />)}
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
function CliAdapterSettings({ adapter }: { adapter: CliAdapter }) {
  const { t, i18n } = useTranslation();
  const styles = useSettingsStyles();
  const { data, failed, loading, reload, pending, saveFailed, change } = useCliAdapter(adapter);
  const state = pending || !data ? "checking" : data.state;
  const message = t(`desktopSettings.${adapter}.state.${state}`, { defaultValue: t(`desktopSettings.${adapter}.state.failed`) });
  const details = data?.enabled && state !== "checking" && !failed
    ? [
      data.version,
      data.checkedAtMs != null && t(`desktopSettings.${adapter}.checked`, { time: new Date(data.checkedAtMs).toLocaleString(i18n.language) }),
    ].filter(Boolean).join(" · ")
    : null;
  return <SettingsSection>
    <SettingsSwitch
      label={t(`desktopSettings.${adapter}.title`)}
      description={t(`desktopSettings.${adapter}.hint`)}
      value={data?.enabled ?? false}
      disabled={!data || failed || !!pending}
      onChange={value => void change(value ? "enable" : "disable")}
    />
    {!failed && !loading ? <Text accessibilityLiveRegion="polite" style={styles.description}>{[message, details].filter(Boolean).join(" · ")}</Text> : null}
    {saveFailed ? <Text accessibilityRole="alert" style={styles.error}>{t(`desktopSettings.${adapter}.saveFailed`)}</Text> : null}
    {data?.enabled && !failed ? <View style={styles.actions}>
      <Button compact variant="secondary" disabled={state === "checking"}
        label={t(`desktopSettings.${adapter}.recheck`)} onPress={() => void change("recheck")} />
    </View> : null}
    <ResourceStatus loading={loading} failed={failed} onReload={() => void reload()} />
  </SettingsSection>;
}
