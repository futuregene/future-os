import type { ComputerUseStatus } from "../../remote/types";
import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { ScrollView, Text, View } from "react-native";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import { ResourceStatus, SettingsSection, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
import { useDesktopResource } from "./useDesktopResource";

const PREREQUISITE_LABEL_KEYS: Record<string, string> = {
  platform: "desktopSettings.computerUsePrerequisitePlatform",
  helper: "desktopSettings.computerUsePrerequisiteHelper",
  helper_running: "desktopSettings.computerUsePrerequisiteHelperRunning",
  helper_version: "desktopSettings.computerUsePrerequisiteHelperVersion",
  permissions: "desktopSettings.computerUsePrerequisitePermissions",
  environment: "desktopSettings.computerUsePrerequisiteEnvironment",
  future_cli: "desktopSettings.computerUsePrerequisiteFutureCli",
};

/**
 * The paired desktop's global Computer Use switch, helper status and OS
 * permission prompts. A conversation still needs its own opt-in beside the
 * composer once this master switch is on.
 */
export function ComputerUseSettingsPage() {
  const { t } = useTranslation();
  const settingsStyles = useSettingsStyles();
  const remote = useRemoteControls();
  const {
    desktopReadable,
    desktopSettingsRevision,
    getComputerUseStatus,
    requestComputerUsePermissions,
    setComputerUseEnabled,
  } = remote;
  const load = useCallback(() => getComputerUseStatus(), [getComputerUseStatus]);
  const resource = useDesktopResource(load, desktopSettingsRevision, desktopReadable);
  const [pending, setPending] = useState(false);
  const [actionFailed, setActionFailed] = useState(false);

  async function run(work: () => Promise<ComputerUseStatus>) {
    setPending(true);
    setActionFailed(false);
    try {
      await work();
    }
    catch {
      setActionFailed(true);
    }
    finally {
      // A lost reply need not mean the setting was left unchanged.
      await resource.reload();
      setPending(false);
    }
  }

  function change(next: boolean) {
    void run(async () => {
      const updated = await setComputerUseEnabled(next);
      if (
        next
        && updated.enabled
        && updated.platformSupported
        && updated.permissionsRequired
        && updated.helperInstalled
        && (!updated.permissions.screenRecording || !updated.permissions.accessibility)
      ) {
        return requestComputerUsePermissions();
      }
      return updated;
    });
  }

  const status = resource.data;
  const permissions = status?.permissions ?? { screenRecording: false, accessibility: false };
  const controlsDisabled = !status || pending || !desktopReadable;
  const permissionsRequired = status?.permissionsRequired ?? true;
  const prerequisites = status?.prerequisites ?? [];

  return <ScrollView contentContainerStyle={settingsStyles.content} keyboardShouldPersistTaps="handled">
    <SettingsSection>
      <SettingsSwitch
        label={t("desktopSettings.computerUse")}
        description={t("desktopSettings.computerUseHint")}
        value={status?.enabled ?? false}
        disabled={controlsDisabled}
        onChange={next => change(next)}
      />
      {actionFailed ? <Text accessibilityRole="alert" style={settingsStyles.error}>{t("desktopSettings.saveFailed")}</Text> : null}
      {status?.enabled ? <Text style={settingsStyles.description}>{t("desktopSettings.computerUseEnabledHint")}</Text> : null}
      <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    </SettingsSection>

    {status && !status.platformSupported
      ? <SettingsSection title={t("desktopSettings.computerUsePlatformUnsupported")}>
        {status.error ? <Text style={settingsStyles.description}>{status.error}</Text> : null}
      </SettingsSection>
      : null}

    {status && prerequisites.length > 0
      ? <SettingsSection title={t("desktopSettings.computerUsePrerequisitesTitle")}>
        <Text style={settingsStyles.description}>{t("desktopSettings.computerUsePrerequisitesDescription")}</Text>
        {prerequisites.map((check) => {
          const labelKey = PREREQUISITE_LABEL_KEYS[check.id];
          const stateKey = check.ok
            ? (check.required ? "desktopSettings.computerUsePrerequisiteReady" : "desktopSettings.computerUsePrerequisiteOptionalReady")
            : (check.required ? "desktopSettings.computerUsePrerequisiteMissing" : "desktopSettings.computerUsePrerequisiteOptionalMissing");
          return (
            <View key={check.id} style={settingsStyles.row}>
              <View style={settingsStyles.labelContainer}>
                <Text style={settingsStyles.label}>{labelKey ? t(labelKey) : check.id}</Text>
                <Text style={settingsStyles.description}>{check.detail}</Text>
              </View>
              <Text style={settingsStyles.description}>{t(stateKey)}</Text>
            </View>
          );
        })}
      </SettingsSection>
      : null}

    {status && status.platformSupported && status.enabled && permissionsRequired
      ? <SettingsSection title={t("desktopSettings.computerUsePermissionsTitle")}>
        <Text style={settingsStyles.description}>{t("desktopSettings.computerUsePermissionsDescription")}</Text>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.labelContainer}>
            <Text style={settingsStyles.label}>{t("desktopSettings.computerUseScreenRecording")}</Text>
            <Text style={settingsStyles.description}>
              {t(permissions.screenRecording
                ? "desktopSettings.computerUseGranted"
                : "desktopSettings.computerUseNotGranted")}
            </Text>
          </View>
        </View>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.labelContainer}>
            <Text style={settingsStyles.label}>{t("desktopSettings.computerUseAccessibility")}</Text>
            <Text style={settingsStyles.description}>
              {t(permissions.accessibility
                ? "desktopSettings.computerUseGranted"
                : "desktopSettings.computerUseNotGranted")}
            </Text>
          </View>
        </View>
        <Button
          compact
          disabled={pending || !desktopReadable}
          label={pending
            ? t("desktopSettings.computerUseRequesting")
            : t("desktopSettings.computerUsePermissionRequest")}
          onPress={() => void run(() => requestComputerUsePermissions())}
          variant="secondary"
        />
      </SettingsSection>
      : null}

    {status && status.platformSupported && status.enabled
      ? <SettingsSection title={t("desktopSettings.computerUseStatusTitle")}>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.labelContainer}>
            <Text style={settingsStyles.label}>{t("desktopSettings.computerUseHelper")}</Text>
            <Text style={settingsStyles.description}>
              {status.helperInstalled ? status.helperPath : t("desktopSettings.computerUseHelperMissing")}
            </Text>
          </View>
          <Text style={settingsStyles.description}>
            {t(status.helperInstalled
              ? "desktopSettings.computerUseInstalled"
              : "desktopSettings.computerUseNotInstalled")}
          </Text>
        </View>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.labelContainer}>
            <Text style={settingsStyles.label}>{t("desktopSettings.computerUseRunning")}</Text>
            <Text style={settingsStyles.description}>
              {status.running
                ? `${t("desktopSettings.computerUseRunningValue")}${status.helperVersion ? ` · v${status.helperVersion}` : ""}`
                : t("desktopSettings.computerUseNotRunning")}
            </Text>
          </View>
        </View>
        {status.frontmost?.app
          ? <View style={settingsStyles.row}>
            <View style={settingsStyles.labelContainer}>
              <Text style={settingsStyles.label}>{t("desktopSettings.computerUseFrontmost")}</Text>
              <Text style={settingsStyles.description}>{status.frontmost.title || status.frontmost.app}</Text>
            </View>
          </View>
          : null}
        <Button
          compact
          disabled={pending || !desktopReadable}
          label={t("desktopSettings.computerUseRecheck")}
          onPress={() => void resource.reload()}
          variant="secondary"
        />
      </SettingsSection>
      : null}
  </ScrollView>;
}
