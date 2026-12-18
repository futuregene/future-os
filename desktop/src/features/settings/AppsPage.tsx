import type { AppsSetupStatus } from "../apps/appsClient";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { SettingsList, SettingsRow, SettingsSection, Switch } from "./SettingsPrimitives";

/** What the shell knows about the apps switch's server side. */
export interface AppsSetupView {
  status: AppsSetupStatus | null;
  busy: boolean;
  error: string | null;
  onRecheck: () => void;
  onStartRuntimeSetup: () => void;
}

/**
 * The apps switch: off by default, and when on it reports what enabling
 * actually put on disk — the TypeScript runtime, the `future-app` skill and
 * the starter apps — instead of leaving the user to guess.
 */
export function AppsPage({
  enabled,
  onToggle,
  setup,
}: {
  enabled: boolean;
  onToggle: (value: boolean) => void;
  setup?: AppsSetupView;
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
            title={t("apps.title")}
            description={t("apps.description")}
          >
            <Switch checked={enabled} label={t("apps.title")} onChange={onToggle} />
          </SettingsRow>
        </SettingsList>
      </SettingsSection>

      {enabled
        ? (
            <SettingsSection
              title={t("apps.statusTitle")}
              description={busy ? t("apps.recheck.busy") : undefined}
            >
              <SettingsList>
                <SettingsRow
                  title={runtime ? t("apps.runtime.present", { kind: runtime.kind === "bun" ? "Bun" : "Node.js", version: runtime.version }) : t("apps.runtime.missing")}
                  description={runtime ? t("apps.runtime.program", { program: runtime.program }) : (status?.runtimeError || t("apps.runtime.missingDescription"))}
                >
                  {missingRuntime
                    ? (
                        <Button disabled={busy} onClick={() => setup?.onStartRuntimeSetup()} size="xs" variant="secondary">
                          {t("apps.runtime.install")}
                        </Button>
                      )
                    : null}
                </SettingsRow>
                <SettingsRow
                  title={t("apps.skill.title")}
                  description={status?.skillInstalled ? t("apps.skill.installed") : t("apps.skill.missing")}
                />
                <SettingsRow
                  title={t("apps.starters.title")}
                  description={status
                    ? t("apps.starters.installed", {
                        installed: status.defaultsInstalled.length,
                        total: 2,
                        count: status.apps,
                      })
                    : t("apps.loading")}
                />
                <SettingsRow
                  title={t("apps.recheck.title")}
                  description={setup?.error ? t("apps.error", { message: setup.error }) : t("apps.recheck.description")}
                >
                  <Button disabled={busy} onClick={() => setup?.onRecheck()} size="xs" variant="ghost">
                    {t("apps.recheck.action")}
                  </Button>
                </SettingsRow>
              </SettingsList>
            </SettingsSection>
          )
        : null}
    </div>
  );
}
