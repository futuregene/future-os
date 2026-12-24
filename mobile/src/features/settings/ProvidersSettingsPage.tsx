import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight } from "lucide-react-native";
import * as Clipboard from "expo-clipboard";
import { Linking, Pressable, ScrollView, Text, View } from "react-native";
import { Button } from "../../components/Button";
import { useTheme } from "../../theme/ThemeContext";
import { useRemoteControls } from "../../remote/RemoteContext";
import { CLI_ADAPTERS, useCliAdapter, type CliAdapter } from "./useCliAdapter";
import type { CliAdapterStatus } from "../../remote/useDesktopManagement";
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
  const setup = adapter === "agy" && data?.enabled && !failed
    && (state === "login_required" || state === "not_installed" || state === "incompatible");
  const showQuota = adapter === "agy" && data?.enabled && state === "ready" && !failed;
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
    {showQuota || expanded || diagnostic || failed || loading || saveFailed ? <View style={styles.cliInfo}>
      {showQuota ? <AgyQuota quota={data.agyQuota} /> : null}
      {expanded ? <Text style={styles.description}>{t(`desktopSettings.${adapter}.hint`)}</Text> : null}
      {expanded && details ? <Text style={styles.description}>{details}</Text> : null}
      {setup ? <AgySetup key={state} state={state} /> : diagnostic && !failed ? <Text accessibilityRole="alert" style={styles.error}>{message}</Text> : null}
      {saveFailed ? <Text accessibilityRole="alert" style={styles.error}>{t(`desktopSettings.${adapter}.saveFailed`)}</Text> : null}
      <ResourceStatus loading={loading} failed={failed} onReload={() => void reload()} />
    </View> : null}
  </View>;
}

function AgyQuota({ quota }: { quota: CliAdapterStatus["agyQuota"] }) {
  const { t, i18n } = useTranslation();
  const styles = useSettingsStyles();
  const limits = quota?.state === "reported" && Array.isArray(quota.limits)
    ? quota.limits.filter(row => typeof row?.group === "string" && row.group)
    : [];
  // Expire each window locally. A reset is not evidence of a full allowance.
  const [now, setNow] = useState(Date.now);
  const next = Math.min(...limits.map(({ resetAtMs }) => resetAtMs != null && resetAtMs > now ? resetAtMs : Infinity));
  useEffect(() => {
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.min(next - Date.now(), 2_147_483_647));
    return () => clearTimeout(timer);
  }, [next, now]);

  if (quota?.state === "api_key")
    return <Text style={styles.description}>{t("desktopSettings.agy.quota.apiKey")}</Text>;
  if (!limits.length)
    return <Text style={styles.description}>{t("desktopSettings.agy.quota.unknown")}</Text>;
  const names: Record<string, string> = {
    gemini: "Gemini", claude: "Claude", gpt: "GPT", pro: "Pro", flash: "Flash",
    "5h": t("desktopSettings.agy.quota.fiveHours"), weekly: t("desktopSettings.agy.quota.weekly"), daily: t("desktopSettings.agy.quota.daily"),
  };
  const date = new Intl.DateTimeFormat(i18n.language, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
  return limits.map(({ group, remainingFraction: fraction, resetAtMs }) => {
    const label = group.toLowerCase().replace("claude-gpt", "Claude / GPT").split("-").map(part => names[part] ?? part).join(" ");
    const reset = typeof resetAtMs === "number" && Number.isFinite(new Date(resetAtMs).getTime()) ? resetAtMs : null;
    const expired = reset != null && reset <= now;
    const percent = fraction > 0 && fraction < 0.001 ? "<0.1%" : `${Math.round(fraction * 1000) / 10}%`;
    const remaining = Number.isFinite(fraction) && fraction >= 0 && fraction <= 1
      ? t("desktopSettings.agy.quota.remaining", { percent })
      : t("desktopSettings.agy.quota.unknown");
    const detail = expired ? t("desktopSettings.agy.quota.expired") : remaining;
    const time = reset != null && !expired ? t("desktopSettings.agy.quota.reset", { time: date.format(reset) }) : null;
    return <Text key={`${group}-${resetAtMs}`} style={styles.description}>{[label, detail, time].filter(Boolean).join(" · ")}</Text>;
  });
}

function AgySetup({ state }: { state: string }) {
  const { t } = useTranslation();
  const styles = useSettingsStyles();
  const [feedback, setFeedback] = useState("");
  const guide = "https://antigravity.google/docs/install?tab=cli";
  const login = state === "login_required";
  async function copy() {
    try {
      if (await Clipboard.setStringAsync("agy login")) {
        setFeedback(t("desktopSettings.agy.setup.copied"));
        return;
      }
    } catch { /* Leave the selectable command available. */ }
    setFeedback(t("desktopSettings.agy.setup.manual"));
  }
  return <>
    <Text accessibilityLiveRegion="polite" style={styles.description}>
      {login ? t("desktopSettings.agy.setup.paired") : t(`desktopSettings.agy.state.${state}`)}
    </Text>
    <View style={[styles.actions, { alignItems: "center" }]}>
      <Text selectable style={styles.label}>agy login</Text>
      <Button compact variant="ghost" label={t("desktopSettings.agy.setup.copy")} onPress={() => void copy()} />
      {!login ? <Button compact variant="ghost" label={t("desktopSettings.agy.setup.guide")}
        onPress={() => void Linking.openURL(guide).catch(() => setFeedback(guide))} /> : null}
    </View>
    {feedback ? <Text selectable accessibilityLiveRegion="polite" style={styles.description}>{feedback}</Text> : null}
  </>;
}
