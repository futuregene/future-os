// The Computer Use settings page: drives the sessionless RPCs for the
// product switch, helper status and OS permissions.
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

type ComputerUseBackend
  = | string
    | { name?: string; id?: string; kind?: string; platform?: string; route?: string }
    | null;

type ComputerUseCapabilityValue = boolean | string | number | string[] | null | undefined;

type ComputerUseCapabilities
  = | Record<string, ComputerUseCapabilityValue>
    | string[]
    | null;

type ComputerUseDegradation
  = | string
    | string[]
    | { active?: boolean; degraded?: boolean; reason?: string; reasons?: string[]; detail?: string }
    | null;

export interface ComputerUsePrerequisite {
  id: string;
  ok: boolean;
  required: boolean;
  detail: string;
}

export interface ComputerUseStatus {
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
  // Optional shared-core diagnostics; older agents omit them entirely.
  backend?: ComputerUseBackend;
  capabilities?: ComputerUseCapabilities;
  features?: ComputerUseCapabilities;
  degradation?: ComputerUseDegradation;
  lastRequestMs?: number | null;
  prerequisites?: ComputerUsePrerequisite[];
}

/** How a Computer Use settings surface talks to the Agent that owns the state. */
export interface ComputerUseRequest {
  getStatus: () => Promise<ComputerUseStatus>;
  setEnabled: (enabled: boolean) => Promise<ComputerUseStatus>;
  requestPermissions: () => Promise<ComputerUseStatus>;
  openSettings: (pane: "screen_recording" | "accessibility") => Promise<ComputerUseStatus>;
}

function formatBackend(backend: ComputerUseBackend | undefined): string | null {
  if (typeof backend === "string") {
    return backend.trim() || null;
  }
  if (backend && typeof backend === "object") {
    const label = [backend.name, backend.id, backend.kind, backend.platform, backend.route]
      .find(value => typeof value === "string" && value.trim().length > 0);
    return typeof label === "string" ? label.trim() : null;
  }
  return null;
}

function formatCapabilities(capabilities: ComputerUseCapabilities | undefined): string[] {
  if (!capabilities) {
    return [];
  }
  if (Array.isArray(capabilities)) {
    return capabilities.map(String).filter(value => value.trim().length > 0);
  }
  const entries: string[] = [];
  for (const key of Object.keys(capabilities).sort()) {
    const value = capabilities[key];
    if (value === false || value === null || value === undefined || value === "") {
      continue;
    }
    if (value === true) {
      entries.push(key);
    }
    else if (Array.isArray(value)) {
      entries.push(`${key}: ${value.join(", ")}`);
    }
    else {
      entries.push(`${key}: ${String(value)}`);
    }
  }
  return entries;
}

function formatDegradation(degradation: ComputerUseDegradation | undefined): string[] {
  if (!degradation) {
    return [];
  }
  if (typeof degradation === "string") {
    return degradation.trim() ? [degradation.trim()] : [];
  }
  if (Array.isArray(degradation)) {
    return degradation.map(String).filter(value => value.trim().length > 0);
  }
  const reasons: string[] = [];
  if (Array.isArray(degradation.reasons)) {
    reasons.push(...degradation.reasons.filter(value => typeof value === "string" && value.trim().length > 0));
  }
  if (typeof degradation.reason === "string" && degradation.reason.trim().length > 0) {
    reasons.push(degradation.reason.trim());
  }
  if (typeof degradation.detail === "string" && degradation.detail.trim().length > 0) {
    reasons.push(degradation.detail.trim());
  }
  if (reasons.length > 0) {
    return [...new Set(reasons)];
  }
  if (degradation.degraded === true || degradation.active === true) {
    return ["degraded"];
  }
  return [];
}

const PREREQUISITE_LABEL_KEYS: Record<string, string> = {
  platform: "computerUse.prerequisitePlatform",
  helper: "computerUse.prerequisiteHelper",
  helper_running: "computerUse.prerequisiteHelperRunning",
  helper_version: "computerUse.prerequisiteHelperVersion",
  permissions: "computerUse.prerequisitePermissions",
  environment: "computerUse.prerequisiteEnvironment",
  future_cli: "computerUse.prerequisiteFutureCli",
};

function formatLastRequestMs(value: number | null | undefined): string | null {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return null;
  }
  const rounded = Number.isInteger(value) ? value : Number(value.toFixed(2));
  return `${rounded} ms`;
}

/**
 * The Computer Use switch: off by default, and when on reports the helper,
 * OS permission state (Screen Recording / Accessibility on macOS) and the
 * live frontmost app. The Agent owns the setting (`computerUse.enabled`);
 * this page only drives the sessionless RPCs so every client and the CLI read
 * the same switch.
 */
export function ComputerUseSettings({
  disabled = false,
  onEnabledChanged,
  request,
}: {
  disabled?: boolean;
  onEnabledChanged?: (enabled: boolean) => void;
  request: ComputerUseRequest;
}) {
  const { t } = useTranslation("settings");
  const [status, setStatus] = useState<ComputerUseStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setStatus(await request.getStatus());
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }, [request]);

  useEffect(() => {
    if (!disabled)
      void load();
  }, [disabled, load]);

  const run = useCallback(async (work: (onSaved: (status: ComputerUseStatus) => void) => Promise<ComputerUseStatus>) => {
    setBusy(true);
    setError(null);
    try {
      // A write that already saved passes its fresh status through onSaved,
      // so a later step (the OS permission prompt) failing cannot hide the
      // saved switch state.
      setStatus(await work(status => setStatus(status)));
    }
    catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
    finally {
      setBusy(false);
    }
  }, []);

  const enabled = status?.enabled ?? false;
  const controlsDisabled = disabled || busy;
  const permissions = status?.permissions ?? { screenRecording: false, accessibility: false };
  const unsupported = status !== null && !status.platformSupported;
  // Older agents did not send this field; keep the macOS-style permission
  // section as the fallback, and hide it only when the agent says this
  // platform needs no per-process grants.
  const permissionsRequired = status?.permissionsRequired ?? true;
  const backendLabel = formatBackend(status?.backend);
  const capabilityLabels = formatCapabilities(status?.capabilities ?? status?.features);
  const featureNames = Array.isArray(status?.features) ? status.features : [];
  const hasPermissionDrag = featureNames.includes("permission-drag");
  const degradationReasons = formatDegradation(status?.degradation);
  const lastRequestLabel = formatLastRequestMs(status?.lastRequestMs);
  const prerequisites = status?.prerequisites ?? [];
  const required = prerequisites.filter(check => check.required);
  const missing = required.filter(check => !check.ok);
  function checkLabel(check: ComputerUsePrerequisite) {
    const key = PREREQUISITE_LABEL_KEYS[check.id];
    return key ? t(key) : check.id;
  }
  const hasDiagnostics = Boolean(
    status && (status.backend || status.capabilities || status.features || status.degradation || status.lastRequestMs !== undefined),
  );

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
              disabled={controlsDisabled}
              label={t("computerUse.title")}
              onChange={(next) => {
                void run(async (onSaved) => {
                  const updated = await request.setEnabled(next);
                  onSaved(updated);
                  // Other open surfaces (notably the composer's per-session
                  // control) must reflect whether the master switch still
                  // makes their opt-in effective.
                  onEnabledChanged?.(next);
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
                    // Asking the OS for permissions needs the helper running.
                    // The switch is already saved; a failed prompt is a
                    // separate result, not a failed save.
                    if (!updated.running) {
                      setError(t("computerUse.permissionRequestFailed", { message: updated.error ?? t("computerUse.notRunning") }));
                      return updated;
                    }
                    try {
                      return await request.requestPermissions();
                    }
                    catch (cause) {
                      setError(t("computerUse.permissionRequestFailed", { message: cause instanceof Error ? cause.message : String(cause) }));
                      return updated;
                    }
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

      {status && !unsupported && (
        <SettingsSection
          title={t("computerUse.statusTitle")}
          action={<Button disabled={controlsDisabled} onClick={() => void load()} size="xs" variant="ghost">{t("computerUse.recheck")}</Button>}
        >
          <SettingsList>
            <SettingsRow compact title={t("computerUse.running")}>
              <span className="text-xs text-ink-soft">{t(status.running ? "computerUse.runningValue" : "computerUse.notRunning")}</span>
            </SettingsRow>
            {required.length > 0 && (
              <SettingsRow
                compact
                title={t("computerUse.prerequisitesTitle")}
                description={missing.length > 0 && missing.map(check => (
                  <div className="wrap-anywhere" key={check.id}>{`${checkLabel(check)} · ${check.detail}`}</div>
                ))}
              >
                <span className={missing.length ? "text-xs text-danger" : "text-xs text-success"}>
                  {t(missing.length ? "computerUse.checksFailed" : "computerUse.checksPassed")}
                </span>
              </SettingsRow>
            )}
            {!status.helperInstalled && !missing.some(check => check.id === "helper") && (
              <SettingsRow compact title={t("computerUse.helper")} description={t("computerUse.helperMissing")} />
            )}
            {status.error && <SettingsRow compact title={t("computerUse.note")} description={status.error} />}
            {degradationReasons.length > 0 && <SettingsRow compact title={t("computerUse.degradation")} description={degradationReasons.join(" · ")} />}
          </SettingsList>
        </SettingsSection>
      )}

      {status?.platformSupported && enabled && permissionsRequired && (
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
                disabled={controlsDisabled}
                onClick={() => {
                  void run(() => request.openSettings("screen_recording"));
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
                disabled={controlsDisabled}
                onClick={() => {
                  void run(() => request.openSettings("accessibility"));
                }}
                size="xs"
                variant="secondary"
              >
                {t("computerUse.openSettings")}
              </Button>
            </SettingsRow>
            {hasPermissionDrag && (
              <SettingsRow
                stacked
                title={t("computerUse.dragHintTitle")}
                description={t("computerUse.dragHint")}
              />
            )}
            <SettingsRow
              title={t("computerUse.requestPermissions")}
              description={t("computerUse.requestPermissionsDescription")}
            >
              <Button
                disabled={controlsDisabled}
                onClick={() => {
                  void run(() => request.requestPermissions());
                }}
                size="xs"
                variant="secondary"
              >
                {busy ? t("computerUse.requesting") : t("computerUse.permissionRequest")}
              </Button>
            </SettingsRow>
          </SettingsList>
        </SettingsSection>
      )}

      {status && (prerequisites.length > 0 || (status.platformSupported && (enabled || hasDiagnostics))) && (
        <details className="rounded-lg border border-line-soft">
          <summary className="cursor-pointer px-4 py-3 text-sm font-medium text-ink">{t("computerUse.advanced")}</summary>
          <div className="space-y-4 px-4 pb-4 wrap-anywhere">
            {prerequisites.length > 0
              ? (
                  <SettingsSection
                    title={t("computerUse.prerequisitesTitle")}
                    description={t("computerUse.prerequisitesDescription")}
                  >
                    <SettingsList>
                      {prerequisites.map((check) => {
                        const stateKey = check.ok
                          ? (check.required ? "computerUse.prerequisiteReady" : "computerUse.prerequisiteOptionalReady")
                          : (check.required ? "computerUse.prerequisiteMissing" : "computerUse.prerequisiteOptionalMissing");
                        const tone = !check.ok && check.required
                          ? "text-danger"
                          : check.ok ? "text-success" : "text-ink-muted";
                        return (
                          <SettingsRow
                            key={check.id}
                            title={checkLabel(check)}
                            description={<span className="wrap-anywhere">{check.detail}</span>}
                          >
                            <span className={`text-xs ${tone}`}>{t(stateKey)}</span>
                          </SettingsRow>
                        );
                      })}
                    </SettingsList>
                  </SettingsSection>
                )
              : null}

            {status.platformSupported && enabled && (
              <SettingsSection>
                <SettingsList>
                  <SettingsRow
                    title={t("computerUse.helper")}
                    description={status.helperInstalled ? <span className="wrap-anywhere">{status.helperPath}</span> : t("computerUse.helperMissing")}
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
                </SettingsList>
              </SettingsSection>
            )}

            {status.platformSupported && (enabled || hasDiagnostics)
              ? (
                  <SettingsSection
                    title={t("computerUse.diagnosticsTitle")}
                    action={(
                      <Button disabled={controlsDisabled} onClick={() => void load()} size="xs" variant="secondary">
                        {t("computerUse.refresh")}
                      </Button>
                    )}
                  >
                    <SettingsList>
                      <SettingsRow
                        title={t("computerUse.backend")}
                        description={backendLabel ?? t("computerUse.backendFallback")}
                      />
                      <SettingsRow
                        stacked
                        title={t("computerUse.capabilities")}
                        description={capabilityLabels.length > 0 ? capabilityLabels.join(" · ") : t("computerUse.notReported")}
                      />
                      <SettingsRow
                        stacked
                        title={t("computerUse.degradation")}
                        description={degradationReasons.length > 0 ? degradationReasons.join(" · ") : t("computerUse.degradationNone")}
                      />
                      <SettingsRow
                        title={t("computerUse.lastRequest")}
                        description={lastRequestLabel ?? t("computerUse.notReported")}
                      />
                    </SettingsList>
                  </SettingsSection>
                )
              : null}
          </div>
        </details>
      )}
    </div>
  );
}

const LOCAL_COMPUTER_USE_REQUEST: ComputerUseRequest = {
  getStatus: () => invokeCommand<ComputerUseStatus>("get_computer_use_status"),
  setEnabled: enabled => invokeCommand<ComputerUseStatus>("set_computer_use_enabled", { enabled }),
  requestPermissions: () => invokeCommand<ComputerUseStatus>("request_computer_use_permissions"),
  openSettings: async (pane) => {
    await invokeCommand<ComputerUseStatus>("open_computer_use_settings", { pane });
    return invokeCommand<ComputerUseStatus>("get_computer_use_status");
  },
};

/** This computer's Computer Use page; a paired desktop passes its own request. */
export function ComputerUsePage() {
  return (
    <ComputerUseSettings
      onEnabledChanged={(enabled) => {
        window.dispatchEvent(new CustomEvent("future:computer-use-changed", { detail: { enabled } }));
      }}
      request={LOCAL_COMPUTER_USE_REQUEST}
    />
  );
}
