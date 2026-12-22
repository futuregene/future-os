import type { TFunction } from "i18next";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { thinkingLevelLabel } from "../../../i18n/thinkingLevelLabel";
import type { useRemote } from "../../../remote/RemoteContext";
import { localizedModelDescription, modelReference, modelThinkingLevels, resolveModelReference, resolveModelThinkingLevel } from "../../../remote/types";

type Remote = ReturnType<typeof useRemote>;
const MODEL_PREFIX = "model:";
const THINKING_PREFIX = "thinking:";
const NO_MODELS = "model:__none__";

/** One sheet for how a turn runs: which model, and how hard that model thinks. */
export function ModelSelectorSheet({ open, onOpenChange, remote, t, language }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  remote: Remote;
  t: TFunction;
  /** UI language, so a catalogue blurb is read in the reader's own language. */
  language?: string;
}) {
  const selectedModel = resolveModelReference(remote.modelId ?? "", remote.models);
  const thinkingLevels = modelThinkingLevels(selectedModel);
  const thinkingLevel = resolveModelThinkingLevel(remote.thinkingLevel, selectedModel);
  // Two runs, the way the desktop's picker reads: the platform's models first,
  // the reader's own after them. The model section always has a heading so the
  // thinking section below it has a clear boundary, while the two runs inside
  // the model section are titled only when both exist.
  const platformModels = remote.models.filter(model => model.provider === "future");
  const customModels = remote.models.filter(model => model.provider !== "future");
  const showGroups = platformModels.length > 0 && customModels.length > 0;
  const platformGroup = t("chat.platformModels");
  const myModelsGroup = t("chat.myModels");
  const modelGroup = (model: typeof remote.models[number]) => showGroups
    ? (model.provider === "future" ? `${t("chat.model")} · ${platformGroup}` : `${t("chat.model")} · ${myModelsGroup}`)
    : t("chat.model");
  const modelOptions = [...platformModels, ...customModels].map(model => ({
    value: `${MODEL_PREFIX}${modelReference(model)}`,
    label: model.label || model.id,
    description: localizedModelDescription(model, language) ?? model.provider,
    group: modelGroup(model),
  }));
  const thinkingChoice = thinkingLevels.length > 1;
  const options = [
    ...(modelOptions.length > 0
      ? modelOptions
      : [{
        value: NO_MODELS,
        label: t("connection.noModels"),
        group: t("chat.model"),
        disabled: true,
      }]),
    ...thinkingLevels.map(level => ({
      value: `${THINKING_PREFIX}${level}`,
      label: thinkingLevelLabel(t, level),
      group: t("chat.thinkingLevel"),
      disabled: !thinkingChoice,
    })),
  ];
  const selectedValues = [
    `${MODEL_PREFIX}${selectedModel ? modelReference(selectedModel) : remote.modelId ?? ""}`,
    ...(thinkingLevel != null ? [`${THINKING_PREFIX}${thinkingLevel}`] : []),
  ];
  return <SelectionSheet
    visible={open}
    title={`${t("chat.model")} · ${t("chat.thinkingLevel")}`}
    closeLabel={t("common.close")}
    emptyLabel={t("connection.noModels")}
    options={options}
    selectedValue={null}
    selectedValues={selectedValues}
    onClose={() => onOpenChange(false)}
    onSelect={value => {
      if (value.startsWith(MODEL_PREFIX))
        void remote.setModel(value.slice(MODEL_PREFIX.length));
      else if (value.startsWith(THINKING_PREFIX))
        void remote.setThinkingLevel(value.slice(THINKING_PREFIX.length));
    }}
  />;
}
