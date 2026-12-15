import type { PanelsSetupStatus } from "../panels/panelsClient";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { SettingsList, SettingsRow, SettingsSection, Switch } from "./SettingsPrimitives";

/** What the shell knows about the panels switch's server side. */
export interface PanelsSetupView {
  status: PanelsSetupStatus | null;
  busy: boolean;
  error: string | null;
  onRecheck: () => void;
  onStartRuntimeSetup: () => void;
}

/**
 * The panels switch: off by default, and when on it reports what enabling
 * actually put on disk — the TypeScript runtime, the `future-panel` skill and
 * the starter panels — instead of leaving the user to guess.
 */
export function PanelsPage({
  enabled,
  onToggle,
  setup,
}: {
  enabled: boolean;
  onToggle: (value: boolean) => void;
  setup?: PanelsSetupView;
}) {
  const { t } = useTranslation("settings");
  const status = setup?.status ?? null;
  const busy = setup?.busy ?? false;
  const runtime = status?.runtime ?? null;
  const missingRuntime = enabled && status !== null && !runtime;

  return (
    <div className="space-y-6">
      <SettingsSection>
        <SettingsList>
          <SettingsRow
            title={t("panels.title")}
            description={t("panels.description")}
          >
            <Switch checked={enabled} label={t("panels.title")} onChange={onToggle} />
          </SettingsRow>
        </SettingsList>
      </SettingsSection>

      {enabled
        ? (
            <SettingsSection
              title={t("panels.statusTitle")}
              description={busy ? t("panels.recheck.busy") : undefined}
            >
              <SettingsList>
                <SettingsRow
                  title={runtime ? t("panels.runtime.present", { kind: runtime.kind === "bun" ? "Bun" : "Node.js", version: runtime.version }) : t("panels.runtime.missing")}
                  description={runtime ? t("panels.runtime.program", { program: runtime.program }) : (status?.runtimeError || t("panels.runtime.missingDescription"))}
                >
                  {missingRuntime
                    ? (
                        <Button disabled={busy} onClick={() => setup?.onStartRuntimeSetup()} size="xs" variant="secondary">
                          {t("panels.runtime.install")}
                        </Button>
                      )
                    : null}
                </SettingsRow>
                <SettingsRow
                  title={t("panels.skill.title")}
                  description={status?.skillInstalled ? t("panels.skill.installed") : t("panels.skill.missing")}
                />
                <SettingsRow
                  title={t("panels.starters.title")}
                  description={status
                    ? t("panels.starters.installed", {
                        installed: status.defaultsInstalled.length,
                        total: 2,
                        count: status.panels,
                      })
                    : t("panels.loading")}
                />
                <SettingsRow
                  title={t("panels.recheck.title")}
                  description={setup?.error ? t("panels.error", { message: setup.error }) : t("panels.recheck.description")}
                >
                  <Button disabled={busy} onClick={() => setup?.onRecheck()} size="xs" variant="ghost">
                    {t("panels.recheck.action")}
                  </Button>
                </SettingsRow>
              </SettingsList>
            </SettingsSection>
          )
        : null}
    </div>
  );
}
