import type { ComputerUseStatus } from "../../remote/types";
import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { ScrollView, Text, View } from "react-native";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import { ResourceStatus, SettingsGroup, SettingsSection, SettingsSwitch, useSettingsStyles } from "./SettingsPrimitives";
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
  const [expanded, setExpanded] = useState(false);
  const [pending, setPending] = useState(false);
  const [actionFailed, setActionFailed] = useState(false);
  const [permissionFailed, setPermissionFailed] = useState(false);

  async function run(work: () => Promise<ComputerUseStatus>) {
    setPending(true);
    setActionFailed(false);
    setPermissionFailed(false);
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
        // The helper has to be running to ask the OS for permissions.
        // Starting it failed: the switch is saved, only the prompt cannot run.
        if (!updated.running) {
          setPermissionFailed(true);
          return updated;
        }
        try {
          return await requestComputerUsePermissions();
        }
        catch {
          // The switch itself was saved. Only the OS permission prompt could
          // not run, so say that instead of claiming the save could not be
          // confirmed.
          setPermissionFailed(true);
          return updated;
        }
      }
      return updated;
    });
  }

  const status = resource.data;
  const permissions = status?.permissions ?? { screenRecording: false, accessibility: false };
  const controlsDisabled = !status || pending || !desktopReadable;
  const permissionsRequired = status?.permissionsRequired ?? true;
  const prerequisites = status?.prerequisites ?? [];

  const missing = prerequisites.filter(check => check.required && !check.ok);
  const visibleChecks = expanded ? prerequisites : missing;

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
      {permissionFailed ? <Text accessibilityRole="alert" style={settingsStyles.error}>{t("desktopSettings.computerUsePermissionRequestFailed")}</Text> : null}
      {status?.enabled && permissionsRequired && (!permissions.screenRecording || !permissions.accessibility) ? <Text style={settingsStyles.description}>{t("desktopSettings.computerUseEnabledHint")}</Text> : null}
      <ResourceStatus loading={resource.loading} failed={resource.failed} onReload={() => void resource.reload()} />
    </SettingsSection>

    {status && !status.platformSupported
      ? <SettingsSection title={t("desktopSettings.computerUsePlatformUnsupported")}>
        {status.error ? <Text style={settingsStyles.description}>{status.error}</Text> : null}
      </SettingsSection>
      : null}

    {status?.platformSupported && status.error ? <Text accessibilityRole="alert" style={settingsStyles.error}>{status.error}</Text> : null}
    {status && status.platformSupported && status.enabled && permissionsRequired
      ? <SettingsSection title={t("desktopSettings.computerUsePermissionsTitle")}>
        <Text style={settingsStyles.description}>{t("desktopSettings.computerUsePermissionsDescription")}</Text>
        <SettingsGroup>
          {(["screenRecording", "accessibility"] as const).map(key => <View key={key} style={[settingsStyles.row, settingsStyles.groupRow]}>
            <Text style={settingsStyles.label}>{t(key === "screenRecording" ? "desktopSettings.computerUseScreenRecording" : "desktopSettings.computerUseAccessibility")}</Text>
            <Text style={permissions[key] ? settingsStyles.description : settingsStyles.error}>
              {t(permissions[key] ? "desktopSettings.computerUseGranted" : "desktopSettings.computerUseNotGranted")}
            </Text>
          </View>)}
        </SettingsGroup>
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
      ? <SettingsSection title={t("desktopSettings.computerUseStatusTitle")} action={
        <Button compact disabled={controlsDisabled} label={t("desktopSettings.computerUseRecheck")} onPress={() => void resource.reload()} variant="ghost" />
      }>
        <SettingsGroup>
          <View style={[settingsStyles.row, settingsStyles.groupRow]}>
            <View style={settingsStyles.labelContainer}>
              <Text style={settingsStyles.label}>{t("desktopSettings.computerUseHelper")}</Text>
              {!status.helperInstalled || expanded ? <Text style={settingsStyles.description}>
                {status.helperInstalled ? status.helperPath : t("desktopSettings.computerUseHelperMissing")}
              </Text> : null}
            </View>
            <Text style={settingsStyles.description}>{t(status.helperInstalled ? "desktopSettings.computerUseInstalled" : "desktopSettings.computerUseNotInstalled")}</Text>
          </View>
          <View style={[settingsStyles.row, settingsStyles.groupRow]}>
            <Text style={settingsStyles.label}>{t("desktopSettings.computerUseRunning")}</Text>
            <Text style={settingsStyles.description}>
              {status.running
                ? `${t("desktopSettings.computerUseRunningValue")}${status.helperVersion ? ` · v${status.helperVersion}` : ""}`
                : t("desktopSettings.computerUseNotRunning")}
            </Text>
          </View>
          {expanded && status.frontmost?.app ? <View style={[settingsStyles.row, settingsStyles.groupRow]}>
            <View style={settingsStyles.labelContainer}>
              <Text style={settingsStyles.label}>{t("desktopSettings.computerUseFrontmost")}</Text>
              <Text style={settingsStyles.description}>{status.frontmost.title || status.frontmost.app}</Text>
            </View>
          </View> : null}
        </SettingsGroup>
      </SettingsSection>
      : null}
    {status && (expanded || missing.length > 0 || prerequisites.some(check => check.required)) && prerequisites.length > 0
      ? <SettingsSection title={t("desktopSettings.computerUsePrerequisitesTitle")}>
        {prerequisites.some(check => check.required) ? <Text style={missing.length ? settingsStyles.error : settingsStyles.description}>
          {t(missing.length ? "desktopSettings.checksMissing" : "desktopSettings.checksOk")}
        </Text> : null}
        {expanded ? <Text style={settingsStyles.description}>{t("desktopSettings.computerUsePrerequisitesDescription")}</Text> : null}
        <SettingsGroup>{visibleChecks.map((check) => {
          const labelKey = PREREQUISITE_LABEL_KEYS[check.id];
          const stateKey = check.ok
            ? (check.required ? "desktopSettings.computerUsePrerequisiteReady" : "desktopSettings.computerUsePrerequisiteOptionalReady")
            : (check.required ? "desktopSettings.computerUsePrerequisiteMissing" : "desktopSettings.computerUsePrerequisiteOptionalMissing");
          return (
            <View key={check.id} style={[settingsStyles.row, settingsStyles.groupRow]}>
              <View style={settingsStyles.labelContainer}>
                <Text style={settingsStyles.label}>{labelKey ? t(labelKey) : check.id}</Text>
                <Text style={settingsStyles.description}>{check.detail}</Text>
              </View>
              <Text style={settingsStyles.description}>{t(stateKey)}</Text>
            </View>
          );
        })}</SettingsGroup>
      </SettingsSection>
      : null}

    {prerequisites.length > 0 || (status?.enabled && status.platformSupported) ? <Button compact variant="secondary"
      label={t(expanded ? "desktopSettings.hideDiagnostics" : "desktopSettings.advancedChecks")}
      onPress={() => setExpanded(current => !current)} /> : null}
  </ScrollView>;
}
