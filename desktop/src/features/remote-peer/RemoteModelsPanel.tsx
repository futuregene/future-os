import type { RemoteModelInfo, RemotePeer } from "./remotePeerClient";
import { ChevronDown, ChevronRight, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Switch } from "../../components/ui/Switch";
import { TextInput } from "../../components/ui/TextInput";
import { errorMessage } from "../../lib/errors";
import { useCliModels } from "../settings/useCliModels";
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
  /** Providers whose models are folded away. Searching overrides it. */
  const [folded, setFolded] = useState<ReadonlySet<string>>(() => new Set());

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

  const { adapters, models: catalogue, notices } = useCliModels(models, peer);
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
      .map(([id, rows]) => ({
        id,
        models: rows,
        // A search shows what matched: folding groups during a search would hide
        // the rows the user just asked for.
        visible: searching || !folded.has(id),
      }))
      .sort((left, right) => left.id.localeCompare(right.id));
  }, [adapters, catalogue, folded, needle, searching]);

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

  function toggleFolded(id: string) {
    setFolded((current) => {
      const next = new Set(current);
      if (next.has(id))
        next.delete(id);
      else
        next.add(id);
      return next;
    });
  }

  const rowsDisabled = !available || loading;

  const allFolded = groups.every(group => !group.visible);

  return (
    <div className="space-y-4">
      <p className="text-xs leading-5 text-ink-soft">{t("modelsHiddenHint", { name: peerBadgeText(peer, peer.desktopId) })}</p>
      <div className="flex items-center gap-3">
        <div className="relative min-w-0 flex-1">
          <Search aria-hidden className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-ink-muted" />
          <TextInput
            aria-label={t("modelsSettingsSearch")}
            className="pl-9"
            onChange={event => setQuery(event.target.value)}
            placeholder={t("modelsSettingsSearch")}
            type="search"
            value={query}
          />
        </div>
        <Button
          disabled={searching || !groups.length}
          onClick={() => setFolded(new Set(allFolded ? [] : groups.map(group => group.id)))}
          size="sm"
          variant="ghost"
        >
          {t(allFolded && !searching ? "review:expandAll" : "review:collapseAll")}
        </Button>
      </div>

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
            <div className="overflow-hidden rounded-lg border border-line-soft bg-surface" key={group.id}>
              <div className="flex items-center gap-3 bg-surface-subtle px-4 py-2.5">
                <button
                  aria-expanded={group.visible}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  disabled={searching}
                  onClick={() => toggleFolded(group.id)}
                  type="button"
                >
                  {group.visible
                    ? <ChevronDown aria-hidden className="size-3.5 shrink-0 text-ink-muted" />
                    : <ChevronRight aria-hidden className="size-3.5 shrink-0 text-ink-muted" />}
                  <span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3">
                    <span className="truncate text-sm font-semibold text-ink">
                      {title}
                    </span>
                    <span className="block text-xs text-ink-muted">
                      {hiddenInGroup.length > 0
                        ? t("modelsCountHidden", { count: group.models.length, hidden: hiddenInGroup.length })
                        : t("modelsCount", { count: group.models.length })}
                      {adapter && ` · ${adapter.hint}`}
                    </span>
                  </span>
                </button>
                {/* The bulk switch sits outside the fold control, so flipping it
                    never folds the group (the local models page learned this). */}
                <Switch
                  checked={hiddenInGroup.length === 0}
                  disabled={disabled}
                  mixed={hiddenInGroup.length > 0 && hiddenInGroup.length < group.models.length}
                  label={t(searching ? "modelsToggleMatches" : "modelsToggleProvider", { name: title })}
                  onChange={visible => adapter ? adapter.setVisible(group.models, visible, !searching) : setVisibility(group.models, visible)}
                />
              </div>
              {group.visible
                ? (
                    <div className="border-t border-line-soft px-4 [&>*+*]:border-t [&>*+*]:border-line-soft">
                      {group.models.map((model) => {
                        const reference = remoteModelReference(model);
                        return (
                          <div className="flex items-center gap-3 py-2 pl-5" key={reference}>
                            <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3">
                              <div className="truncate text-sm text-ink" title={model.label || model.id}>{model.label || model.id}</div>
                              {/* The reference, not the id: with two providers
                                  holding an id, only the reference names which. */}
                              {reference !== (model.label || model.id) && <div className="truncate text-xs text-ink-muted" title={reference}>{reference}</div>}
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
                    </div>
                  )
                : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}
