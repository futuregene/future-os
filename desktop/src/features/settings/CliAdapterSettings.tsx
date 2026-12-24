import type { CliAdapterStatus } from "../../integrations/agent/providers";
import type { CliAdapter } from "./useCliAdapter";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { HelpTip } from "../../components/ui/HelpTip";
import { useCopyState } from "../../components/ui/useCopyState";
import { signInAgy } from "../../integrations/agent/providers";
import { openExternalUrl } from "../../integrations/storage/files";
import { formatDateTime } from "../../lib/date";
import { SettingsRow, Switch } from "./SettingsPrimitives";
import { useCliAdapter } from "./useCliAdapter";

/** One host-owned switch, whether this page addresses our Agent or a paired one. */
export function CliAdapterSettings({ adapter, desktopId, onChanged }: {
  adapter: CliAdapter;
  desktopId?: string;
  onChanged?: () => void;
}) {
  const { t, i18n } = useTranslation("settings");
  const { data, error, pending, failed, reload, change } = useCliAdapter(adapter, desktopId, onChanged);
  const state = pending || !data ? "checking" : data.state;
  const diagnostic = !["checking", "disabled", "ready"].includes(state);
  const setup = adapter === "agy" && data?.enabled && !error
    && (state === "login_required" || state === "not_installed" || state === "incompatible");
  const showQuota = adapter === "agy" && data?.enabled && state === "ready" && !error;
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
      description={(showQuota || diagnostic || error || failed) && (
        <div aria-live="polite">
          {showQuota && <AgyQuota quota={data.agyQuota} />}
          {setup
            ? (
                <AgySetup
                  key={`${desktopId ?? "local"}:${state}`}
                  remote={desktopId !== undefined}
                  state={state}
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

function AgyQuota({ quota }: { quota: CliAdapterStatus["agyQuota"] }) {
  const { t, i18n } = useTranslation("settings");
  const limits = quota?.state === "reported" && Array.isArray(quota.limits)
    ? quota.limits.filter(row => typeof row?.group === "string" && row.group)
    : [];
  // Expire each window locally. A reset is not evidence of a full allowance.
  const [now, setNow] = useState(Date.now);
  const next = Math.min(...limits.map(({ resetAtMs }) => resetAtMs != null && resetAtMs > now ? resetAtMs : Infinity));
  useEffect(() => {
    if (!Number.isFinite(next))
      return;
    const timer = setTimeout(() => setNow(Date.now()), Math.min(next - Date.now(), 2_147_483_647));
    return () => clearTimeout(timer);
  }, [next, now]);

  if (quota?.state === "api_key")
    return t("providers.agy.quota.apiKey");
  if (!limits.length)
    return t("providers.agy.quota.unknown");
  const names: Record<string, string> = {
    "gemini": "Gemini",
    "claude": "Claude",
    "gpt": "GPT",
    "pro": "Pro",
    "flash": "Flash",
    "5h": t("providers.agy.quota.fiveHours"),
    "weekly": t("providers.agy.quota.weekly"),
    "daily": t("providers.agy.quota.daily"),
  };
  const date = new Intl.DateTimeFormat(i18n.language, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
  return limits.map(({ group, remainingFraction: fraction, resetAtMs }) => {
    const label = group.toLowerCase().replace("claude-gpt", "Claude / GPT").split("-").map(part => names[part] ?? part).join(" ");
    const reset = typeof resetAtMs === "number" && Number.isFinite(new Date(resetAtMs).getTime()) ? resetAtMs : null;
    const expired = reset != null && reset <= now;
    const percent = fraction > 0 && fraction < 0.001 ? "<0.1%" : `${Math.round(fraction * 1000) / 10}%`;
    const remaining = Number.isFinite(fraction) && fraction >= 0 && fraction <= 1
      ? t("providers.agy.quota.remaining", { percent })
      : t("providers.agy.quota.unknown");
    return (
      <p className="flex flex-wrap gap-x-2 tabular-nums" key={`${group}-${resetAtMs}`}>
        <span>{label}</span>
        <span className="font-medium text-ink">{expired ? t("providers.agy.quota.expired") : remaining}</span>
        {reset != null && !expired && <span>{t("providers.agy.quota.reset", { time: date.format(reset) })}</span>}
      </p>
    );
  });
}

function AgySetup({ remote, state, onDone }: { remote: boolean; state: string; onDone: () => void }) {
  const { t } = useTranslation("settings");
  const { copy, copiedKey } = useCopyState();
  const [waiting, setWaiting] = useState(false);
  const [failed, setFailed] = useState(false);
  const login = state === "login_required";
  const install = "https://antigravity.google/docs/install?tab=cli";

  async function start() {
    setFailed(false);
    try {
      if (!login) {
        await openExternalUrl(install);
        return;
      }
      if (remote || waiting)
        return;
      setWaiting(true);
      if (await signInAgy())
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
      <p>{login ? t(remote ? "providers.agy.setup.paired" : "providers.agy.setup.local") : t(`providers.agy.state.${state}`)}</p>
      <div className="flex flex-wrap items-center gap-2">
        {(!remote || !login) && (
          <Button disabled={waiting} onClick={() => void start()} size="xs" variant={login ? "primary" : "secondary"}>
            {login ? t(waiting ? "providers.agy.setup.waiting" : "providers.agy.setup.signIn") : t("providers.agy.setup.guide")}
          </Button>
        )}
        <Button size="xs" onClick={() => void copy("agy login")} variant="ghost">
          <code className="select-text text-ink">agy login</code>
          {copiedKey ? t("common:copied") : t("providers.agy.setup.copy")}
        </Button>
      </div>
      {failed && <p role="alert" className="wrap-break-word text-danger">{login ? t("providers.agy.setup.fallback") : install}</p>}
    </div>
  );
}
