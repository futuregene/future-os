import type { CodexAdapterAction, CodexAdapterStatus } from "../../integrations/agent/providers";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { formatDateTime } from "../../lib/date";
import { onFutureEvent } from "../../lib/futureEvents";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { useHostCatalogueInvalidation } from "../remote-peer/remoteHostCatalog";
import { SettingsList, SettingsRow, Switch } from "./SettingsPrimitives";

/** One host-owned switch, whether this page addresses our Agent or a paired one. */
export function CodexAdapterSettings({ desktopId, request, onChanged }: {
  desktopId?: string;
  request: (action: CodexAdapterAction) => Promise<CodexAdapterStatus>;
  onChanged?: () => void;
}) {
  const { t, i18n } = useTranslation("settings");
  const [pending, setPending] = useState<CodexAdapterAction | null>(null);
  const [failed, setFailed] = useState(false);
  const { data, error, reload } = useAsyncResource(() => request("status"), [request], null);
  useEffect(() => desktopId ? undefined : onFutureEvent("providers-changed", reload), [desktopId, reload]);
  useHostCatalogueInvalidation(desktopId ?? null, (domain) => {
    if (domain === "models")
      reload();
  });
  // A different client may already be discovering models when the page opens.
  useEffect(() => {
    if (error || pending || data?.state !== "checking")
      return;
    const timer = window.setTimeout(reload, 1500);
    return () => window.clearTimeout(timer);
  }, [data, error, pending, reload]);

  async function change(action: CodexAdapterAction) {
    setFailed(false);
    setPending(action);
    try {
      await request(action);
      onChanged?.();
    }
    catch {
      setFailed(true);
    }
    finally {
      // A timed-out write can still have changed the host. Reconcile in either case.
      reload();
      setPending(null);
    }
  }

  const state = pending || !data ? "checking" : data.state;
  const diagnostic = !["checking", "disabled", "ready"].includes(state);
  const message = t(`providers.codex.state.${state}`, { defaultValue: t("providers.codex.state.failed") });
  const details = data?.enabled && state !== "checking" && !error
    ? [
        data.version,
        t("providers.modelsCount", { count: data.modelCount }),
        data.checkedAtMs != null && t("providers.codex.checked", { time: formatDateTime(new Date(data.checkedAtMs).toISOString(), i18n.language) }),
      ].filter(Boolean).join(" · ")
    : null;

  return (
    <SettingsList>
      <SettingsRow
        title={(
          <span className="flex items-center gap-2">
            {t("providers.codex.title")}
            {!error && !diagnostic ? <Badge tone={state === "ready" ? "success" : "neutral"}>{message}</Badge> : null}
          </span>
        )}
        description={(
          <div aria-live="polite">
            <p>{t("providers.codex.hint")}</p>
            {details ? <p>{details}</p> : null}
            {diagnostic && !error ? <p className="text-danger">{message}</p> : null}
            {error || failed ? <p className="text-danger">{t(error ? "providers.codex.unavailable" : "providers.codex.saveFailed")}</p> : null}
          </div>
        )}
      >
        <div className="flex items-center gap-3">
          {error
            ? <Button onClick={reload} size="sm" variant="ghost">{t("common:retry")}</Button>
            : data?.enabled && (
              <Button disabled={state === "checking"} onClick={() => void change("recheck")} size="sm" variant="ghost">
                {t("providers.codex.recheck")}
              </Button>
            )}
          <Switch
            checked={data?.enabled ?? false}
            disabled={!data || !!error || !!pending}
            label={t("providers.codex.title")}
            onChange={value => void change(value ? "enable" : "disable")}
          />
        </div>
      </SettingsRow>
    </SettingsList>
  );
}
