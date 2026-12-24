import type { CliAdapterArgs, CliAdapterModel } from "../../integrations/agent/providers";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { codexAdapter, opencodeAdapter } from "../../integrations/agent/providers";
import { forgetHostCatalogue, hostModels } from "../remote-peer/remoteHostCatalog";
import { remoteCodexAdapter, remoteOpencodeAdapter } from "../remote-peer/remotePeerClient";
import { useCliAdapter } from "./useCliAdapter";

function useAdapterModels(adapter: "codex" | "opencode", peer?: RemotePeer, onChanged?: () => void) {
  const { t } = useTranslation("settings");
  const desktopId = peer?.desktopId;
  const supported = !peer || peer.features.includes(`${adapter}_adapter_v1`);
  const request = useCallback((...args: CliAdapterArgs) => {
    if (desktopId !== undefined)
      return adapter === "codex" ? remoteCodexAdapter(desktopId, ...args) : remoteOpencodeAdapter(desktopId, ...args);
    return adapter === "codex" ? codexAdapter(...args) : opencodeAdapter(...args);
  }, [adapter, desktopId]);
  const { data, pending, error, failed, change, reload } = useCliAdapter(
    supported && (!peer || peer.connected) ? request : null,
    desktopId,
    () => {
      if (desktopId !== undefined) {
        forgetHostCatalogue(desktopId, "models");
        void hostModels(desktopId).catch(() => undefined);
      }
      else {
        onChanged?.();
      }
    },
  );
  // Hosts predating model selection may advertise the adapter but return
  // only a count. Keep their ordinary settings rows and visibility behavior.
  if (!supported || (peer && (data?.state === "conflict" || (data?.enabled && !data.models))))
    return null;

  const provider = `${adapter}-cli`;
  const models = data?.enabled && data.state !== "conflict" ? data.models ?? [] : [];
  const byId = new Map(models.map(model => [model.id, model]));
  const title = t(`providers.${adapter}.title`);
  const notice = error || failed
    ? (
        <div className="flex items-center gap-2 text-xs text-danger" key={provider} role="alert">
          {title}
          {" · "}
          {t(error ? `providers.${adapter}.unavailable` : `providers.${adapter}.saveFailed`)}
          {error && <Button onClick={reload} size="sm" variant="ghost">{t("common:retry")}</Button>}
        </div>
      )
    : null;

  function setVisible(rows: { id: string }[], visible: boolean, wholeGroup: boolean) {
    // Only an explicit, unfiltered group-on opts in to future models. A
    // single switch (even the last one) always writes an explicit allowlist.
    if (wholeGroup && visible) {
      void change("all_models");
      return;
    }
    const changed = new Set(rows.map(row => row.id));
    const ids = [...byId.values()].filter(model => changed.has(model.id) ? visible : model.enabled).map(model => model.id);
    void change("set_models", ids);
  }

  return {
    provider,
    title,
    byId,
    notice,
    hint: t(data?.allModels ? "models.cliAuto" : "models.cliManual"),
    disabled: !!error || pending || data?.state === "checking",
    setVisible,
  };
}

/** Replace the picker's enabled-only rows, never append a second set of switches. */
export function useCliModels<T extends { provider?: string; id: string }>(catalogue: T[], peer?: RemotePeer, onChanged?: () => void) {
  const codex = useAdapterModels("codex", peer, onChanged);
  const opencode = useAdapterModels("opencode", peer, onChanged);
  const adapters = new Map<string, NonNullable<typeof codex>>();
  const models: (T | (CliAdapterModel & { provider: string }))[] = [];
  for (const adapter of [codex, opencode]) {
    if (!adapter)
      continue;
    const { provider, byId } = adapter;
    adapters.set(provider, adapter);
    const existing = new Map(catalogue.filter(row => row.provider === provider).map(row => [row.id, row]));
    for (const row of byId.values()) {
      models.push({ ...existing.get(row.id), ...row, label: row.label || row.id, provider });
    }
  }
  for (const model of catalogue) {
    if (!adapters.has(model.provider ?? ""))
      models.push(model);
  }
  return { adapters, models, notices: [codex?.notice, opencode?.notice] };
}
