import type { AgentModelOption } from "../../integrations/agent/agentClient";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "../../components/ui/Badge";
import { Select } from "../../components/ui/Select";
import { TextInput } from "../../components/ui/TextInput";
import { defaultModelOption, isModelVisible, localizedModelDescription, modelKey } from "../../integrations/agent/agentClient";
import { requestModelCatalogRefresh } from "../../integrations/agent/modelCatalogRefresh";
import { useProviderNames } from "../../integrations/agent/useProviderNames";
import { invokeCommand } from "../../integrations/tauri/invoke";
import { SettingsList, SettingsRow, SettingsSection, Switch } from "./SettingsPrimitives";
import { useCliModels } from "./useCliModels";

/** The two lists that decide which models the picker offers. */
export interface ModelVisibilityPatch {
  hiddenModels: string[];
  enabledModels: string[];
}

/**
 * Model settings — the one place that decides what the composer's picker offers.
 *
 * The picker is deliberately short: platform models are shown when the platform
 * recommends them, everything else waits here until the user turns it on. Models
 * the user configured themselves are on by default; the platform's recommendation
 * policy never hides something the user paid to connect.
 */
export function ModelsPage({
  enabledModels,
  hiddenModels,
  entitledModels,
  modelOptions,
  onChangeVisibility,
  onModelsChanged,
}: {
  enabledModels: string[];
  hiddenModels: string[];
  /** Models the active plan pays for (bare ids) — on here, like recommended ones. */
  entitledModels?: string[];
  modelOptions: AgentModelOption[];
  onChangeVisibility: (next: ModelVisibilityPatch) => void;
  /** Re-read the agent's model list after a change the agent owns (the default or a CLI allowlist). */
  onModelsChanged?: () => void;
}) {
  const { t, i18n } = useTranslation("settings");
  const [query, setQuery] = useState("");
  const [savingDefault, setSavingDefault] = useState(false);
  const [defaultError, setDefaultError] = useState<string | null>(null);
  const providerNames = useProviderNames();

  // Opening the models page is the same "show me the catalogue" moment as
  // opening the composer's picker: ask for a background refresh (TTL-gated, one
  // request per 10 minutes across both places) so a model published since the
  // agent started appears here without a restart. The refreshed list arrives
  // through `providers-changed`, which the caller already re-reads on.
  useEffect(() => {
    requestModelCatalogRefresh();
  }, []);

  const visibility = useMemo(
    () => ({ hiddenModels, enabledModels, entitledModels }),
    [hiddenModels, enabledModels, entitledModels],
  );
  const hidden = useMemo(() => new Set(hiddenModels), [hiddenModels]);
  const { adapters, models: catalogue, notices } = useCliModels(modelOptions, undefined, onModelsChanged);
  const isVisible = (model: AgentModelOption) => adapters.get(model.provider)?.byId.get(model.id)?.enabled ?? isModelVisible(model, visibility);

  // Built-in catalog providers (deepseek, openai, …) have no name → fall back to id.
  const providerLabel = (providerId: string) => adapters.get(providerId)?.title ?? providerNames[providerId] ?? providerId;

  // The model new conversations start on: the agent's own effective default
  // (`isDefault`), which is what the composer, the onboarding picker and panel
  // conversations all resolve to. Choosing one writes the agent's settings
  // through `set_default_model` — there is no second copy in app settings.
  const effectiveDefault = useMemo(() => defaultModelOption(modelOptions), [modelOptions]);
  const effectiveDefaultKey = effectiveDefault ? modelKey(effectiveDefault) : "";
  const [selectedDefault, setSelectedDefault] = useState(effectiveDefaultKey);
  useEffect(() => {
    setSelectedDefault(effectiveDefaultKey);
  }, [effectiveDefaultKey]);

  const defaultOptions = useMemo(() => {
    const seen = new Set<string>();
    return modelOptions.filter((model) => {
      const key = modelKey(model);
      if (seen.has(key))
        return false;
      seen.add(key);
      return isModelVisible(model, visibility) || key === effectiveDefaultKey;
    });
  }, [effectiveDefaultKey, modelOptions, visibility]);

  async function changeDefaultModel(reference: string) {
    if (!reference || savingDefault)
      return;
    const previous = selectedDefault;
    setSelectedDefault(reference);
    setSavingDefault(true);
    setDefaultError(null);
    try {
      await invokeCommand("set_default_model", { modelId: reference });
      onModelsChanged?.();
    }
    catch (error) {
      setSelectedDefault(previous);
      setDefaultError(error instanceof Error ? error.message : String(error));
    }
    finally {
      setSavingDefault(false);
    }
  }

  const needle = query.trim().toLowerCase();
  const groups = useMemo(() => {
    const label = (id: string) => adapters.get(id)?.title ?? providerNames[id] ?? id;
    const byProvider = new Map<string, AgentModelOption[]>();
    for (const model of catalogue) {
      if (needle
        && !model.label.toLowerCase().includes(needle)
        && !model.id.toLowerCase().includes(needle)
        && !model.provider.toLowerCase().includes(needle)
        && !label(model.provider).toLowerCase().includes(needle)) {
        continue;
      }
      const list = byProvider.get(model.provider) ?? [];
      list.push(model);
      byProvider.set(model.provider, list);
    }
    return [...byProvider.entries()].sort(([a], [b]) => label(a).localeCompare(label(b)));
  }, [adapters, catalogue, needle, providerNames]);

  // Subtitle = optional model id + input modality ("Text" / "Text Image").
  function modelSubtitle(model: AgentModelOption) {
    const modality = [
      t("models.modality.text"),
      model.supportsImages ? t("models.modality.image") : null,
      model.supportsAudio ? t("models.modality.audio") : null,
      model.supportsVideo ? t("models.modality.video") : null,
    ].filter(Boolean).join(" ");
    const id = model.label === model.id ? null : model.id;
    return id ? `${id} · ${modality}` : modality;
  }

  /**
   * Turn ordinary catalogue models on or off. CLI selections go to their adapter.
   *
   * Off is always recorded in `hiddenModels` (an explicit off beats a
   * recommendation). On removes it from `hiddenModels` and — for a platform model
   * the platform does not recommend — records it in `enabledModels`, which is
   * what makes it appear in the picker. A user-configured model needs no
   * `enabledModels` entry: it is visible unless turned off.
   */
  function changeModels(models: AgentModelOption[], visible: boolean) {
    const keys = models.map(modelKey);
    const keySet = new Set(keys);
    if (!visible) {
      const nextHidden = [...hiddenModels, ...keys.filter(key => !hidden.has(key))];
      onChangeVisibility({
        hiddenModels: nextHidden,
        enabledModels: enabledModels.filter(key => !keySet.has(key)),
      });
      return;
    }
    const stillHidden = hiddenModels.filter(key => !keySet.has(key));
    const toEnable = models
      .filter(model => model.provider === "future" && !model.recommended)
      .map(modelKey);
    const nextEnabled = [...new Set([...enabledModels, ...toEnable])];
    onChangeVisibility({ hiddenModels: stillHidden, enabledModels: nextEnabled });
  }

  return (
    <div className="space-y-8">
      {defaultOptions.length > 0
        ? (
            <SettingsList>
              <SettingsRow
                title={t("models.defaultModel.title")}
                description={t("models.defaultModel.hint")}
              >
                <div className="flex flex-col items-end gap-1">
                  <Select
                    aria-label={t("models.defaultModel.title")}
                    data-testid="default-model-select"
                    disabled={savingDefault}
                    onChange={event => void changeDefaultModel(event.target.value)}
                    size="sm"
                    value={selectedDefault}
                    wrapperClassName="min-w-56"
                  >
                    {selectedDefault
                      ? null
                      : (
                          <option value="">{t("models.defaultModel.placeholder")}</option>
                        )}
                    {defaultOptions.map(model => (
                      <option key={modelKey(model)} value={modelKey(model)}>
                        {model.label}
                      </option>
                    ))}
                  </Select>
                  {defaultError
                    ? <p className="text-xs text-danger">{defaultError}</p>
                    : null}
                </div>
              </SettingsRow>
            </SettingsList>
          )
        : null}
      <p className="text-sm text-ink-muted">{t("models.pickerHint")}</p>
      <TextInput
        onChange={event => setQuery(event.target.value)}
        placeholder={t("models.searchPlaceholder")}
        value={query}
      />

      {notices}
      {catalogue.length === 0
        ? <p className="text-sm text-ink-muted">{t("models.noModels")}</p>
        : null}

      {groups.map(([provider, models]) => {
        const adapter = adapters.get(provider);
        const visibleCount = models.filter(isVisible).length;
        // While nothing in a group is on, the switch reads as off; a partly
        // enabled group is neither on nor off. Rendering that as "off" hides the
        // fact that some of its models are usable, which is what the Terra rerun
        // caught on 2026-11-18 (omlx: Qwen3.8 on, Qwen3.6 off).
        const mixed = visibleCount > 0 && visibleCount < models.length;
        return (
          <SettingsSection
            key={provider}
            title={providerLabel(provider)}
            description={adapter?.hint}
            action={(
              <div className="pr-4" data-testid="provider-visibility-switch">
                <Switch
                  checked={visibleCount === models.length}
                  disabled={adapter?.disabled}
                  label={providerLabel(provider)}
                  mixed={mixed}
                  onChange={visible => adapter ? adapter.setVisible(models, visible, !needle) : changeModels(models, visible)}
                />
              </div>
            )}
          >
            <SettingsList>
              {models.map((model) => {
                // Curated platform blurb in the active UI language; trimmed so
                // whitespace-only counts as empty (handled by the helper).
                const description = localizedModelDescription(model, i18n.language);
                return (
                  <SettingsRow
                    key={modelKey(model)}
                    title={adapter?.byId.get(model.id)?.free
                      ? (
                          <span className="flex items-center gap-2">
                            {model.label}
                            <Badge tone="success">{t("models.free")}</Badge>
                          </span>
                        )
                      : model.label}
                    // Muted sub-text: the curated platform description (clamped to
                    // three lines, omitted entirely when empty) stacked above the
                    // input modality, e.g. "Text" or "Text Image". A one-line
                    // description yields a three-line row; with no description the
                    // row collapses to the two-line title + modality layout.
                    description={(
                      <>
                        {description
                          ? <div className="line-clamp-3 wrap-break-word">{description}</div>
                          : null}
                        <div>{modelSubtitle(model)}</div>
                      </>
                    )}
                  >
                    <Switch
                      checked={isVisible(model)}
                      disabled={adapter?.disabled}
                      label={model.label}
                      onChange={visible => adapter ? adapter.setVisible([model], visible, false) : changeModels([model], visible)}
                    />
                  </SettingsRow>
                );
              })}
            </SettingsList>
          </SettingsSection>
        );
      })}

      {catalogue.length > 0 && groups.length === 0
        ? <p className="text-sm text-ink-muted">{t("models.noMatch")}</p>
        : null}
    </div>
  );
}
