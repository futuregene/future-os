// Dormant implementation for the hidden Computer Use page: intentionally not
// imported, routed, or indexed in Settings while the product gate is off.
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { invokeCommand } from "../../integrations/tauri/invoke";
import { SettingsList, SettingsRow, SettingsSection, Switch } from "./SettingsPrimitives";

interface ComputerUsePermissions {
  screenRecording: boolean;
  accessibility: boolean;
  secureInput?: boolean;
}

interface ComputerUseStatus {
  enabled: boolean;
  platformSupported: boolean;
  permissionsRequired?: boolean;
  helperInstalled: boolean;
  helperPath: string;
  socketPath: string;
  running: boolean;
  permissions: ComputerUsePermissions;
  helperVersion: string;
  frontmost?: { app?: string; title?: string } | null;
  error?: string | null;
}

/**
 * The Computer Use switch: off by default, and when on reports the helper,
 * OS permission state (Screen Recording / Accessibility on macOS) and the
 * live frontmost app. The Agent owns the setting (`computerUse.enabled`);
 * this page only drives the sessionless RPCs so every client and the CLI read
 * the same switch.
 */
export function ComputerUsePage() {
  const { t } = useTranslation("settings");
  const [status, setStatus] = useState<ComputerUseStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setStatus(await invokeCommand<ComputerUseStatus>("get_computer_use_status"));
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const run = useCallback(async (work: () => Promise<ComputerUseStatus>) => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await work());
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
    finally {
      setBusy(false);
    }
  }, []);

  const enabled = status?.enabled ?? false;
  const permissions = status?.permissions ?? { screenRecording: false, accessibility: false };
  const unsupported = status !== null && !status.platformSupported;
  // Older agents did not send this field; keep the macOS-style permission
  // section as the fallback, and hide it only when the agent says this
  // platform needs no per-process grants.
  const permissionsRequired = status?.permissionsRequired ?? true;

  return (
    <div className="space-y-6">
      <SettingsSection>
        <SettingsList>
          <SettingsRow
            title={t("computerUse.title")}
            description={t("computerUse.description")}
          >
            <Switch
              checked={enabled}
              disabled={busy}
              label={t("computerUse.title")}
              onChange={(next) => {
                void run(async () => {
                  const updated = await invokeCommand<ComputerUseStatus>("set_computer_use_enabled", { enabled: next });
                  // Turning the switch on is the user's authorization to start
                  // the capability: trigger the OS permission prompts right
                  // away when the helper is installed and a permission is still
                  // missing, instead of making them hunt for a second button.
                  if (
                    next
                    && updated.enabled
                    && updated.platformSupported
                    && updated.permissionsRequired
                    && updated.helperInstalled
                    && (!updated.permissions.screenRecording || !updated.permissions.accessibility)
                  ) {
                    return invokeCommand<ComputerUseStatus>("request_computer_use_permissions");
                  }
                  return updated;
                });
              }}
            />
          </SettingsRow>
        </SettingsList>
      </SettingsSection>

      {error
        ? <p className="text-xs text-danger">{t("computerUse.error", { message: error })}</p>
        : null}

      {enabled
        ? (
            <p className="text-xs leading-5 text-ink-muted">{t("computerUse.enabledNote")}</p>
          )
        : null}

      {status === null && !error
        ? <p className="text-xs text-ink-muted">{t("computerUse.loading")}</p>
        : null}

      {unsupported
        ? (
            <SettingsSection>
              <SettingsList>
                <SettingsRow
                  title={t("computerUse.platformUnsupported.title")}
                  description={status?.error || t("computerUse.platformUnsupported.description")}
                />
              </SettingsList>
            </SettingsSection>
          )
        : null}

      {status !== null && status.platformSupported && enabled
        ? (
            <>
              {permissionsRequired
                ? (
                    <SettingsSection
                      title={t("computerUse.permissionsTitle")}
                      description={t("computerUse.permissionsDescription")}
                    >
                      <SettingsList>
                        <SettingsRow
                          title={t("computerUse.screenRecording")}
                          description={permissions.screenRecording ? t("computerUse.granted") : t("computerUse.notGranted")}
                        >
                          <Button
                            disabled={busy}
                            onClick={() => {
                              void run(() => invokeCommand<ComputerUseStatus>("open_computer_use_settings", { pane: "screen_recording" }).then(() => invokeCommand<ComputerUseStatus>("get_computer_use_status")));
                            }}
                            size="xs"
                            variant="secondary"
                          >
                            {t("computerUse.openSettings")}
                          </Button>
                        </SettingsRow>
                        <SettingsRow
                          title={t("computerUse.accessibility")}
                          description={permissions.accessibility ? t("computerUse.granted") : t("computerUse.notGranted")}
                        >
                          <Button
                            disabled={busy}
                            onClick={() => {
                              void run(() => invokeCommand<ComputerUseStatus>("open_computer_use_settings", { pane: "accessibility" }).then(() => invokeCommand<ComputerUseStatus>("get_computer_use_status")));
                            }}
                            size="xs"
                            variant="secondary"
                          >
                            {t("computerUse.openSettings")}
                          </Button>
                        </SettingsRow>
                        <SettingsRow
                          title={t("computerUse.requestPermissions")}
                          description={t("computerUse.requestPermissionsDescription")}
                        >
                          <Button
                            disabled={busy}
                            onClick={() => {
                              void run(() => invokeCommand<ComputerUseStatus>("request_computer_use_permissions"));
                            }}
                            size="xs"
                            variant="secondary"
                          >
                            {busy ? t("computerUse.requesting") : t("computerUse.permissionRequest")}
                          </Button>
                        </SettingsRow>
                      </SettingsList>
                    </SettingsSection>
                  )
                : null}

              <SettingsSection
                title={t("computerUse.statusTitle")}
                action={(
                  <Button disabled={busy} onClick={() => void load()} size="xs" variant="secondary">
                    {t("computerUse.recheck")}
                  </Button>
                )}
              >
                <SettingsList>
                  <SettingsRow
                    title={t("computerUse.helper")}
                    description={status.helperInstalled ? status.helperPath : t("computerUse.helperMissing")}
                  >
                    <span className="text-xs text-ink-muted">
                      {status.helperInstalled ? t("computerUse.installed") : t("computerUse.notInstalled")}
                    </span>
                  </SettingsRow>
                  <SettingsRow
                    stacked
                    title={t("computerUse.running")}
                    description={status.running
                      ? `${t("computerUse.runningValue")}${status.helperVersion ? ` · v${status.helperVersion}` : ""}`
                      : t("computerUse.notRunning")}
                  >
                    <span className="min-w-0 break-all text-xs text-ink-muted">{status.socketPath}</span>
                  </SettingsRow>
                  {status.frontmost?.app
                    ? (
                        <SettingsRow
                          title={t("computerUse.frontmost")}
                          description={status.frontmost.title || status.frontmost.app}
                        >
                          <span className="text-xs text-ink-muted">{status.frontmost.app}</span>
                        </SettingsRow>
                      )
                    : null}
                  {status.error
                    ? (
                        <SettingsRow
                          title={t("computerUse.note")}
                          description={status.error}
                        />
                      )
                    : null}
                </SettingsList>
              </SettingsSection>
            </>
          )
        : null}
    </div>
  );
}
