import type { TFunction } from "i18next";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { thinkingLevelLabel } from "../../../i18n/thinkingLevelLabel";
import type { useRemote } from "../../../remote/RemoteContext";
import { localizedModelDescription, modelReference, modelThinkingLevels, resolveModelReference, resolveModelThinkingLevel } from "../../../remote/types";

type Remote = ReturnType<typeof useRemote>;

/** Chat adapter for the same sheet used by Fusion's independent role settings. */
export function ModelSelectorSheet({ selector, setSelector, remote, t, language }: {
  selector: "model" | "thinking" | null;
  setSelector: (value: "model" | "thinking" | null) => void;
  remote: Remote;
  t: TFunction;
  /** UI language, so a catalogue blurb is read in the reader's own language. */
  language?: string;
}) {
  const selectedModel = resolveModelReference(remote.modelId ?? "", remote.models);
  const thinkingLevels = modelThinkingLevels(selectedModel);
  const thinkingLevel = resolveModelThinkingLevel(remote.thinkingLevel, selectedModel);
  return <SelectionSheet
    visible={selector !== null}
    title={t(selector === "model" ? "chat.model" : "chat.thinkingLevel")}
    closeLabel={t("common.close")}
    emptyLabel={t("connection.noModels")}
    // The platform's own one-line reason for the model, which is what tells a
    // reader which of two similar names to pick. The provider stays as the
    // fallback for a model no catalogue describes (a user-configured endpoint).
    options={selector === "model" ? remote.models.map(model => ({ value: modelReference(model), label: model.label || model.id, description: localizedModelDescription(model, language) ?? model.provider })) : thinkingLevels.map(level => ({ value: level, label: thinkingLevelLabel(t, level) }))}
    selectedValue={selector === "model" ? (selectedModel ? modelReference(selectedModel) : remote.modelId) : thinkingLevel ?? null}
    onClose={() => setSelector(null)}
    onSelect={value => {
      if (selector === "model") void remote.setModel(value);
      else if (selector === "thinking") void remote.setThinkingLevel(value);
    }}
  />;
}
