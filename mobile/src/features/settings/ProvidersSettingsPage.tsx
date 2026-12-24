import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight } from "lucide-react-native";
import * as Clipboard from "expo-clipboard";
import { Linking, Pressable, ScrollView, Text, View } from "react-native";
import { Button } from "../../components/Button";
import { useTheme } from "../../theme/ThemeContext";
import { useRemoteControls } from "../../remote/RemoteContext";
import { CLI_ADAPTERS, useCliAdapter, type CliAdapter } from "./useCliAdapter";
import type { RemoteBuiltinProvider, RemoteCustomProvider } from "../../remote/types";
import { ResourceStatus, SettingsGroup, SettingsLink, SettingsSection, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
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
  const adapters = CLI_ADAPTERS.filter(adapter => remote.capabilities?.has(`${adapter}_adapter_v1`));
  const resource = useDesktopResource(remote.listProviders, remote.desktopSettingsRevision, enabled && remote.desktopReadable);
  const builtin = orderBuiltin(resource.data?.builtin ?? []);
  const custom = resource.data?.custom ?? [];
  const visibleBuiltin = showAllBuiltin ? builtin : builtin.slice(0, BUILTIN_PREVIEW_COUNT);
  const foldedBuiltinCount = builtin.length - BUILTIN_PREVIEW_COUNT;
  const modelCount = (count: number) => t("desktopSettings.providerModelCount", { count });
  const keyState = (hasApiKey: boolean) => hasApiKey ? t("desktopSettings.providerKeySet") : t("desktopSettings.providerKeyMissing");

  return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
    <Text style={settingsStyles.description}>{t("desktopSettings.providersHint")}</Text>
    {!supported && remote.desktopOnline ? <Text style={settingsStyles.description}>{t("desktopSettings.updateDesktop")}</Text> : null}
    <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    <SettingsSection title={t("desktopSettings.customProviders")} action={
      <Button compact disabled={!enabled} label={t("desktopSettings.addProvider")} onPress={() => onOpenCustom(null)} variant="ghost" />
    }>
      {!custom.length && resource.data ? <Text style={settingsStyles.description}>{t("desktopSettings.noCustomProviders")}</Text> : null}
      <SettingsGroup>
        {custom.map(provider => <SettingsLink
          key={provider.id}
          label={provider.name}
          description={`${modelCount(provider.models.length)} · ${keyState(provider.hasApiKey)}`}
          disabled={!enabled}
          onPress={() => onOpenCustom(provider)}
        />)}
      </SettingsGroup>
    </SettingsSection>
    {enabled && remote.desktopReadable && adapters.length > 0 ? <SettingsSection title={t("desktopSettings.cliTitle")}>
      <SettingsGroup>
        {adapters.map(adapter => <CliAdapterSettings key={`${remote.activeDesktopId}:${adapter}`} adapter={adapter} />)}
      </SettingsGroup>
      <Text style={settingsStyles.description}>{t("desktopSettings.cliProvidersHint")}</Text>
    </SettingsSection> : null}
    <SettingsSection title={t("desktopSettings.builtinProviders")}>
      <SettingsGroup>
        {visibleBuiltin.map(provider => provider.id === FUTURE_PROVIDER_ID
          ? <View key={provider.id} style={[settingsStyles.row, settingsStyles.groupRow]}>
            <Text style={settingsStyles.label}>{provider.name}</Text>
            <Text style={settingsStyles.description}>{t("desktopSettings.providerManaged")}</Text>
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
      </SettingsGroup>
      {foldedBuiltinCount > 0
        ? <Button compact variant="secondary"
          label={showAllBuiltin
            ? t("desktopSettings.hideMoreBuiltin")
            : t("desktopSettings.showMoreBuiltin", { count: foldedBuiltinCount })}
          onPress={() => setShowAllBuiltin(value => !value)} />
        : null}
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
  const { colors } = useTheme();
  const [expanded, setExpanded] = useState(false);
  const title = t(`desktopSettings.${adapter}.title`);
  const diagnostic = !["disabled", "checking", "ready"].includes(state);
  const guest = adapter === "opencode" && state === "ready" && data?.loginSuggested;
  const setup = data?.enabled && !failed
    && (guest || state === "login_required" || state === "not_installed" || state === "incompatible");
  const Chevron = expanded ? ChevronDown : ChevronRight;
  return <View>
    <View style={styles.cliLine}>
      <Pressable accessibilityRole="button" accessibilityLabel={t("desktopSettings.showDetails", { name: title })}
        accessibilityState={{ expanded }} onPress={() => setExpanded(value => !value)} style={styles.cliDetails}>
        <Chevron size={16} color={colors.inkMuted} />
        <View style={styles.labelContainer}>
          <Text style={styles.label}>{title}</Text>
          {!failed && !diagnostic ? <Text style={styles.description} accessibilityLiveRegion="polite">{message}</Text> : null}
        </View>
      </Pressable>
      {data?.enabled && !failed ? <Button compact variant="ghost" disabled={state === "checking"}
        label={t(`desktopSettings.${adapter}.recheck`)} onPress={() => void change("recheck")} /> : null}
      <SettingsSwitch label={title} controlOnly value={data?.enabled ?? false} disabled={!data || failed || !!pending}
        onChange={value => void change(value ? "enable" : "disable")} />
    </View>
    {setup || expanded || diagnostic || failed || loading || saveFailed ? <View style={styles.cliInfo}>
      {expanded ? <Text style={styles.description}>{t(`desktopSettings.${adapter}.hint`)}</Text> : null}
      {expanded && details ? <Text style={styles.description}>{details}</Text> : null}
      {setup ? <CliSetup adapter={adapter} key={state} state={guest ? "guest" : state} /> : diagnostic && !failed ? <Text accessibilityRole="alert" style={styles.error}>{message}</Text> : null}
      {saveFailed ? <Text accessibilityRole="alert" style={styles.error}>{t(`desktopSettings.${adapter}.saveFailed`)}</Text> : null}
      <ResourceStatus loading={loading} failed={failed} onReload={() => void reload()} />
    </View> : null}
  </View>;
}

function CliSetup({ state, adapter }: { state: string; adapter: CliAdapter }) {
  const { t } = useTranslation();
  const styles = useSettingsStyles();
  const [feedback, setFeedback] = useState("");
  const guide = {
    codex: "https://developers.openai.com/codex/cli/",
    opencode: "https://opencode.ai/docs/",
    agy: "https://antigravity.google/docs/install?tab=cli",
  }[adapter];
  const command = { codex: "codex login", opencode: "opencode auth login opencode", agy: "agy login" }[adapter];
  const login = state === "login_required" || state === "guest";
  const help = state === "guest" ? "desktopSettings.opencode.guest" : login && adapter === "agy"
    ? "desktopSettings.agy.setup.paired" : `desktopSettings.${adapter}.state.${state}`;
  async function copy() {
    try {
      if (await Clipboard.setStringAsync(command)) {
        setFeedback(t("desktopSettings.agy.setup.copied"));
        return;
      }
    } catch { /* Leave the selectable command available. */ }
    setFeedback(t("desktopSettings.agy.setup.manual"));
  }
  return <>
    <Text accessibilityLiveRegion="polite" style={styles.description}>
      {t(help)}
    </Text>
    <View style={[styles.actions, { alignItems: "center" }]}>
      <Text selectable style={styles.label}>{command}</Text>
      <Button compact variant="ghost" label={t("desktopSettings.agy.setup.copy")} onPress={() => void copy()} />
      {!login ? <Button compact variant="ghost" label={t("desktopSettings.agy.setup.guide")}
        onPress={() => void Linking.openURL(guide).catch(() => setFeedback(guide))} /> : null}
    </View>
    {feedback ? <Text selectable accessibilityLiveRegion="polite" style={styles.description}>{feedback}</Text> : null}
  </>;
}
