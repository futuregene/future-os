import type { AdapterRequest } from "./useCliAdapter";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { HelpTip } from "../../components/ui/HelpTip";
import { formatDateTime } from "../../lib/date";
import { SettingsList, SettingsRow, Switch } from "./SettingsPrimitives";
import { useCliAdapter } from "./useCliAdapter";

/** One host-owned switch, whether this page addresses our Agent or a paired one. */
export function CliAdapterSettings({ adapter, desktopId, request, onChanged }: {
  adapter: "codex" | "opencode";
  desktopId?: string;
  request: AdapterRequest;
  onChanged?: () => void;
}) {
  const { t, i18n } = useTranslation("settings");
  const { data, error, pending, failed, reload, change } = useCliAdapter(request, desktopId, onChanged);
  const state = pending || !data ? "checking" : data.state;
  const diagnostic = !["checking", "disabled", "ready"].includes(state);
  const message = t(`providers.${adapter}.state.${state}`, { defaultValue: t(`providers.${adapter}.state.failed`) });
  const details = data?.enabled && state !== "checking" && !error
    ? [
        data.version,
        data.checkedAtMs != null && t(`providers.${adapter}.checked`, { time: formatDateTime(new Date(data.checkedAtMs).toISOString(), i18n.language) }),
      ].filter(Boolean).join(" · ")
    : null;

  // The remote page groups supported adapters in a single list.
  const grouped = desktopId !== undefined;
  const row = (
    <SettingsRow
      compact={grouped}
      title={(
        <span className="flex flex-wrap items-center gap-2">
          {t(`providers.${adapter}.title`)}
          {!error && !diagnostic ? <Badge tone={state === "ready" ? "success" : "neutral"}>{message}</Badge> : null}
          {grouped && (
            <HelpTip label={t("remotePeer:providersCliHelp", { name: t(`providers.${adapter}.title`) })}>
              {t(`providers.${adapter}.hint`)}
              {details && <span className="mt-1 block">{details}</span>}
            </HelpTip>
          )}
        </span>
      )}
      description={(!grouped || diagnostic || error || failed) && (
        <div aria-live="polite">
          {!grouped && <p>{t(`providers.${adapter}.hint`)}</p>}
          {!grouped && details ? <p>{details}</p> : null}
          {diagnostic && !error ? <p className="text-danger">{message}</p> : null}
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
  return grouped ? row : <SettingsList>{row}</SettingsList>;
}
