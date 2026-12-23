import type { CliAdapterArgs, CliAdapterStatus } from "../../integrations/agent/providers";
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
export function CliAdapterSettings({ adapter, desktopId, request, onChanged }: {
  adapter: "codex" | "opencode";
  desktopId?: string;
  request: (...args: CliAdapterArgs) => Promise<CliAdapterStatus>;
  onChanged?: () => void;
}) {
  const { t, i18n } = useTranslation("settings");
  // undefined closes the editor; null follows all current and future models.
  const [draft, setDraft] = useState<string[] | null>();
  const [pending, setPending] = useState(false);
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

  async function change(...args: CliAdapterArgs) {
    setFailed(false);
    setPending(true);
    try {
      await request(...args);
      if (args[0] !== "recheck")
        setDraft(undefined);
      onChanged?.();
    }
    catch {
      setFailed(true);
    }
    finally {
      // A timed-out write can still have changed the host. Reconcile in either case.
      reload();
      setPending(false);
    }
  }

  const models = data?.models ?? [];
  const canChoose = data?.enabled && !error && models.length > 0;
  // The section heading already names the route. Keep model names legible on narrow screens.
  const modelLabel = (label: string) => adapter === "opencode" ? label.replace(/^OpenCode(?: Go)? · /, "") : label;
  const groups = adapter === "codex"
    ? [{ title: null, rows: models }]
    : [
        { title: t("providers.adapterModels.go"), rows: models.filter(model => model.id.startsWith("opencode-go/")) },
        { title: t("providers.adapterModels.standard"), rows: models.filter(model => !model.id.startsWith("opencode-go/")) },
      ];
  const selected = draft ?? models.map(model => model.id);
  function editSelection() {
    setDraft(draft !== undefined ? undefined : data?.allModels ? null : models.filter(model => model.enabled).map(model => model.id));
  }
  function toggle(id: string) {
    setDraft(selected.includes(id) ? selected.filter(item => item !== id) : [...selected, id]);
  }
  function save() {
    if (draft === null)
      void change("all_models");
    else if (draft !== undefined)
      void change("set_models", draft);
  }

  const state = pending || !data ? "checking" : data.state;
  const diagnostic = !["checking", "disabled", "ready"].includes(state);
  const message = t(`providers.${adapter}.state.${state}`, { defaultValue: t(`providers.${adapter}.state.failed`) });
  const details = data?.enabled && state !== "checking" && !error
    ? [
        data.version,
        t("providers.modelsCount", { count: data.modelCount }),
        data.checkedAtMs != null && t(`providers.${adapter}.checked`, { time: formatDateTime(new Date(data.checkedAtMs).toISOString(), i18n.language) }),
      ].filter(Boolean).join(" · ")
    : null;

  return (
    <SettingsList>
      <SettingsRow
        title={(
          <span className="flex items-center gap-2">
            {t(`providers.${adapter}.title`)}
            {!error && !diagnostic ? <Badge tone={state === "ready" ? "success" : "neutral"}>{message}</Badge> : null}
          </span>
        )}
        description={(
          <div aria-live="polite">
            <p>{t(`providers.${adapter}.hint`)}</p>
            {details ? <p>{details}</p> : null}
            {diagnostic && !error ? <p className="text-danger">{message}</p> : null}
            {error || failed ? <p className="text-danger">{t(error ? `providers.${adapter}.unavailable` : `providers.${adapter}.saveFailed`)}</p> : null}
          </div>
        )}
      >
        <div className="flex items-center gap-3">
          {canChoose && (
            <Button aria-expanded={draft !== undefined} disabled={state === "checking"} onClick={editSelection} size="sm" variant="secondary">
              {t(draft === undefined ? "providers.adapterModels.choose" : "common:cancel")}
            </Button>
          )}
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
      {canChoose && draft !== undefined && (
        <fieldset className="min-w-0 space-y-2 px-4 py-3" disabled={state === "checking"}>
          <div className="flex flex-wrap items-center gap-2">
            <Button onClick={() => setDraft(null)} size="sm" variant="secondary">{t("providers.adapterModels.all")}</Button>
            <Button onClick={() => setDraft([])} size="sm" variant="ghost">{t("providers.adapterModels.none")}</Button>
            <span className="ml-auto text-xs text-ink-muted">{t("providers.adapterModels.selected", { selected: selected.length, total: models.length })}</span>
            <Button onClick={save} size="sm" variant="primary">{t("common:save")}</Button>
          </div>
          <p className="text-xs text-ink-muted">{t(draft === null ? "providers.adapterModels.auto" : "providers.adapterModels.manual")}</p>
          <div className="max-h-72 space-y-3 overflow-y-auto">
            {groups.map(({ title, rows }) => rows.length > 0 && (
              <div key={title ?? adapter}>
                {title && <h4 className="mb-1 text-xs font-semibold text-ink-soft">{title}</h4>}
                <div className="grid grid-cols-2 gap-x-3">
                  {rows.map(model => (
                    <label className="flex min-w-0 cursor-pointer items-center gap-2 rounded-md px-2 py-2 text-sm text-ink hover:bg-surface-subtle" key={model.id} title={model.id}>
                      <input checked={selected.includes(model.id)} className="accent-accent-fill" onChange={() => toggle(model.id)} type="checkbox" />
                      <span className="truncate">{modelLabel(model.label || model.id)}</span>
                      {model.free && <Badge tone="success">{t("providers.adapterModels.free")}</Badge>}
                    </label>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </fieldset>
      )}
    </SettingsList>
  );
}
