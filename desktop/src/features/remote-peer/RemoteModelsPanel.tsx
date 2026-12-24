import type { RemoteModelInfo, RemotePeer } from "./remotePeerClient";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Switch } from "../../components/ui/Switch";
import { errorMessage } from "../../lib/errors";
import { ModelGroup } from "../settings/ModelGroup";
import { useCliModels } from "../settings/useCliModels";
import { useModelGroups } from "../settings/useModelGroups";
import { peerBadgeText } from "./peerIcons";
import { listRemoteSettingsModels, remoteModelReference } from "./remotePeerClient";

/**
 * The models a host offers, grouped by provider, with a visibility switch.
 *
 * It is a page of its own because it is long: a machine with several providers
 * configured offers dozens of models, and as a section in the settings column
 * every other setting sat below that list.
 *
 * Ordinary models use the host's own `hiddenModels` list, not a local filter — the
 * same setting the phone edits. Hiding a model there is what decides which models
 * that machine offers, so a model this page hides really is gone from the
 * machine's pickers (including, later, its own).
 */
export function RemoteModelsPanel({
  available,
  hidden,
  onChangeHidden,
  peer,
}: {
  available: boolean;
  /** The host's `hiddenModels`, as references (`provider/id`). */
  hidden: readonly string[];
  onChangeHidden: (next: string[]) => void;
  peer: RemotePeer;
}) {
  const { t } = useTranslation("remotePeer");
  const [models, setModels] = useState<RemoteModelInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      // The *settings* list, not the picker's: the picker's omits hidden models,
      // and a switch that cannot see a hidden model cannot switch it back on.
      setModels(await listRemoteSettingsModels(peer.desktopId));
    }
    catch (err) {
      setError(errorMessage(err));
    }
    finally {
      setLoading(false);
    }
  }, [peer.desktopId]);

  useEffect(() => {
    void load();
  }, [load]);

  const { adapters, models: catalogue, inputLabel, notices } = useCliModels(models, peer);
  const hiddenSet = useMemo(() => new Set(hidden), [hidden]);
  const needle = query.trim().toLowerCase();
  const searching = needle.length > 0;

  const groups = useMemo(() => {
    const byProvider = new Map<string, RemoteModelInfo[]>();
    for (const model of catalogue) {
      const provider = model.provider ?? "";
      if (needle && !`${adapters.get(provider)?.title ?? ""} ${provider} ${model.label ?? ""} ${model.id}`.toLowerCase().includes(needle))
        continue;
      byProvider.set(provider, [...(byProvider.get(provider) ?? []), model]);
    }
    return [...byProvider]
      .map(([id, rows]) => ({ id, models: rows }))
      .sort((left, right) => left.id.localeCompare(right.id));
  }, [adapters, catalogue, needle]);

  function setVisibility(rows: RemoteModelInfo[], visible: boolean) {
    const next = new Set(hiddenSet);
    for (const model of rows) {
      const reference = remoteModelReference(model);
      if (visible)
        next.delete(reference);
      else
        next.add(reference);
    }
    onChangeHidden([...next]);
  }

  const rowsDisabled = !available || loading;
  const { groupProps, toolbar } = useModelGroups(groups.map(group => group.id), query, setQuery);

  return (
    <div className="space-y-4">
      <p className="text-xs leading-5 text-ink-soft">{t("modelsHiddenHint", { name: peerBadgeText(peer, peer.desktopId) })}</p>
      {toolbar}

      {notices}
      {error
        ? (
            <div className="rounded-md border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger">
              <div>{error}</div>
              <Button className="mt-2" onClick={() => void load()} size="sm" variant="ghost">
                {t("retry")}
              </Button>
            </div>
          )
        : null}

      {loading ? <p className="text-xs text-ink-muted">{t("modelsLoading")}</p> : null}

      {!loading && !error && groups.length === 0
        ? <p className="text-xs text-ink-muted">{t(searching ? "noMatchingModels" : "modelsEmpty")}</p>
        : null}

      <div className="space-y-3">
        {groups.map((group) => {
          const adapter = adapters.get(group.id);
          const title = adapter?.title ?? (group.id || t("models"));
          const disabled = rowsDisabled || adapter?.disabled;
          const isVisible = (model: RemoteModelInfo) => adapter?.byId.get(model.id)?.enabled ?? !hiddenSet.has(remoteModelReference(model));
          const hiddenInGroup = group.models.filter(model => !isVisible(model));
          return (
            <ModelGroup
              key={group.id}
              {...groupProps(group.id)}
              title={title}
              count={group.models.length}
              hidden={hiddenInGroup.length}
              hint={adapter?.hint}
              action={(
                <Switch
                  checked={hiddenInGroup.length === 0}
                  disabled={disabled}
                  mixed={hiddenInGroup.length > 0 && hiddenInGroup.length < group.models.length}
                  label={t(searching ? "modelsToggleMatches" : "modelsToggleProvider", { name: title })}
                  onChange={visible => adapter ? adapter.setVisible(group.models, visible, !searching) : setVisibility(group.models, visible)}
                />
              )}
            >
              {group.models.map((model) => {
                const reference = remoteModelReference(model);
                return (
                  <div className="flex items-center gap-3 py-2 pl-5" key={reference}>
                    <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3">
                      <div className="truncate text-sm text-ink" title={model.label || model.id}>{model.label || model.id}</div>
                      {/* The reference, not the id: with two providers
                          holding an id, only the reference names which. */}
                      {reference !== (model.label || model.id) && <div className="truncate text-xs text-ink-muted" title={reference}>{reference}</div>}
                      {adapter?.provider === "agy-cli" && <div className="text-xs text-ink-muted">{inputLabel(model)}</div>}
                    </div>
                    {adapter?.byId.get(model.id)?.free && <Badge tone="success">{t("settings:models.free")}</Badge>}
                    <Switch
                      checked={isVisible(model)}
                      disabled={disabled}
                      label={model.label || model.id}
                      onChange={visible => adapter ? adapter.setVisible([model], visible, false) : setVisibility([model], visible)}
                    />
                  </div>
                );
              })}
            </ModelGroup>
          );
        })}
      </div>
    </div>
  );
}
