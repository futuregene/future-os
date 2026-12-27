import type { CliAdapter } from "./useCliAdapter";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { HelpTip } from "../../components/ui/HelpTip";
import { useCopyState } from "../../components/ui/useCopyState";
import { signInAgy, signInCodex } from "../../integrations/agent/providers";
import { openExternalUrl } from "../../integrations/storage/files";
import { formatDateTime } from "../../lib/date";
import { SettingsRow, Switch } from "./SettingsPrimitives";
import { useCliAdapter } from "./useCliAdapter";

/** One host-owned switch, whether this page addresses our Agent or a paired one. */
export function CliAdapterSettings({ adapter, desktopId, onChanged, onStartSetup }: {
  adapter: CliAdapter;
  desktopId?: string;
  onChanged?: () => void;
  /** Start a conversation that installs and signs in to this CLI on this computer. */
  onStartSetup?: (adapter: CliAdapter) => void;
}) {
  const { t, i18n } = useTranslation("settings");
  const { data, error, pending, failed, reload, change } = useCliAdapter(adapter, desktopId, onChanged);
  const state = pending || !data ? "checking" : data.state;
  const diagnostic = !["checking", "disabled", "ready"].includes(state);
  const setup = data?.enabled && !error
    && (state === "login_required" || state === "not_installed" || state === "incompatible");
  const message = t(`providers.${adapter}.state.${state}`, { defaultValue: t(`providers.${adapter}.state.failed`) });
  const details = data?.enabled && state !== "checking" && !error
    ? [
        data.version,
        data.checkedAtMs != null && t(`providers.${adapter}.checked`, { time: formatDateTime(new Date(data.checkedAtMs).toISOString(), i18n.language) }),
      ].filter(Boolean).join(" · ")
    : null;

  return (
    <SettingsRow
      compact
      title={(
        <span className="flex flex-wrap items-center gap-2">
          {t(`providers.${adapter}.title`)}
          {!error && !diagnostic ? <Badge tone={state === "ready" ? "success" : "neutral"}>{message}</Badge> : null}
          <HelpTip label={t("providers.cliHelp", { name: t(`providers.${adapter}.title`) })}>
            {t(`providers.${adapter}.hint`)}
            {details && <span className="mt-1 block">{details}</span>}
          </HelpTip>
        </span>
      )}
      description={(setup || diagnostic || error || failed) && (
        <div aria-live="polite">
          {setup
            ? (
                <CliSetup
                  adapter={adapter}
                  key={`${desktopId ?? "local"}:${state}`}
                  remote={desktopId !== undefined}
                  state={state}
                  onStartSetup={onStartSetup}
                  onDone={() => {
                    reload();
                    onChanged?.();
                  }}
                />
              )
            : diagnostic && !error ? <p className="text-danger">{message}</p> : null}
          {error || failed ? <p className="text-danger">{t(error ? `providers.${adapter}.unavailable` : `providers.${adapter}.saveFailed`)}</p> : null}
        </div>
      )}
    >
      <div className="flex items-center gap-3">
        {error
          ? <Button onClick={reload} size="sm" variant="ghost">{t("common:retry")}</Button>
          : data?.enabled && (
            <Button disabled={state === "checking"} onClick={() => void change("recheck")} size="sm" variant="ghost">
              {t(`providers.${adapter}.recheck`)}
            </Button>
          )}
        <Switch
          checked={data?.enabled ?? false}
          disabled={!data || !!error || pending}
          label={t(`providers.${adapter}.title`)}
          onChange={value => void change(value ? "enable" : "disable")}
        />
      </div>
    </SettingsRow>
  );
}

function CliSetup({ adapter, remote, state, onDone, onStartSetup }: {
  adapter: CliAdapter;
  remote: boolean;
  state: string;
  onDone: () => void;
  onStartSetup?: (adapter: CliAdapter) => void;
}) {
  const { t } = useTranslation("settings");
  const { copy, copiedKey } = useCopyState();
  const [waiting, setWaiting] = useState(false);
  const [failed, setFailed] = useState(false);
  const login = state === "login_required";
  const command = { codex: "codex login", opencode: "opencode auth login opencode", agy: "agy login" }[adapter];
  const install = {
    codex: "https://developers.openai.com/codex/cli/",
    opencode: "https://opencode.ai/docs/",
    agy: "https://antigravity.google/docs/install?tab=cli",
  }[adapter];
  const help = login
    ? remote ? "providers.agy.setup.paired" : `providers.${adapter}.setup.local`
    : `providers.${adapter}.state.${state}`;
  // A paired host runs its CLIs elsewhere, so the local assistant cannot fix it.
  const canSetupWithAssistant = !remote && onStartSetup !== undefined;
  const showSignIn = (!remote && adapter !== "opencode") || !login;

  async function start() {
    setFailed(false);
    try {
      if (!login) {
        await openExternalUrl(install);
        return;
      }
      if (remote || waiting || adapter === "opencode")
        return;
      setWaiting(true);
      if (await (adapter === "codex" ? signInCodex() : signInAgy()))
        onDone();
      else
        setFailed(true);
    }
    catch {
      setFailed(true);
    }
    finally {
      setWaiting(false);
    }
  }

  return (
    <div className="space-y-1.5 py-1">
      <p>{t(help)}</p>
      <div className="flex flex-wrap items-center gap-2">
        {canSetupWithAssistant
          ? (
              <Button onClick={() => onStartSetup(adapter)} size="xs" variant="primary">
                {t(`providers.${adapter}.setup.auto`)}
              </Button>
            )
          : (
              <>
                {showSignIn && (
                  <Button disabled={waiting} onClick={() => void start()} size="xs" variant={login ? "primary" : "secondary"}>
                    {login ? t(`providers.${adapter}.setup.${waiting ? "waiting" : "signIn"}`) : t("providers.agy.setup.guide")}
                  </Button>
                )}
                <Button size="xs" onClick={() => void copy(command)} variant="ghost">
                  <code className="select-text text-ink">{command}</code>
                  {copiedKey ? t("common:copied") : t("providers.agy.setup.copy")}
                </Button>
              </>
            )}
      </div>
      {failed && <p role="alert" className="wrap-break-word text-danger">{login ? t(`providers.${adapter}.setup.fallback`) : install}</p>}
    </div>
  );
}
