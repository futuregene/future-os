import type { TFunction } from "i18next";
import { ChevronDown } from "lucide-react-native";
import { useState } from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { thinkingLevelLabel } from "../../../i18n/thinkingLevelLabel";
import type { useRemote } from "../../../remote/RemoteContext";
import { localizedModelDescription, modelReference, modelThinkingLevels, resolveModelReference, resolveModelThinkingLevel } from "../../../remote/types";
import { layout, radius, spacing } from "../../../theme/tokens";
import { createThemedStyles, useTheme } from "../../../theme/ThemeContext";

type Remote = ReturnType<typeof useRemote>;
const MODEL_PREFIX = "model:";
const THINKING_PREFIX = "thinking:";
const NO_MODELS = "model:__none__";
const SEARCH_THRESHOLD = 6;

/** One sheet for how a turn runs: which model, and how hard that model thinks. */
export function ModelSelectorSheet(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  remote: Remote;
  t: TFunction;
  /** UI language, so a catalogue blurb is read in the reader's own language. */
  language?: string;
}) {
  // Mount the stateful content only while open: closing and reopening always
  // starts from the model list without an extra reset effect.
  return props.open ? <ModelSelectorSheetContent {...props} /> : null;
}

function ModelSelectorSheetContent({ open, onOpenChange, remote, t, language }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  remote: Remote;
  t: TFunction;
  /** UI language, so a catalogue blurb is read in the reader's own language. */
  language?: string;
}) {
  const { colors } = useTheme();
  const styles = useStyles();
  const [thinkingOpen, setThinkingOpen] = useState(false);

  const selectedModel = resolveModelReference(remote.modelId ?? "", remote.models);
  const thinkingLevels = modelThinkingLevels(selectedModel);
  const thinkingLevel = resolveModelThinkingLevel(remote.thinkingLevel, selectedModel);
  const thinkingChoice = thinkingLevels.length > 1;
  // Two runs, the way the desktop's picker reads: the platform's models first,
  // the reader's own after them. The model section always has a heading so the
  // scrolling catalogue has a clear boundary, while the two runs inside it are
  // titled only when both exist.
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
    searchText: `${model.id} ${model.provider ?? ""} ${model.description ?? ""} ${model.descriptionEn ?? ""}`,
    group: modelGroup(model),
  }));
  const thinkingOptions = thinkingLevels.map(level => ({
    value: `${THINKING_PREFIX}${level}`,
    label: thinkingLevelLabel(t, level),
    disabled: !thinkingChoice,
  }));
  const modelListOptions = modelOptions.length > 0
    ? modelOptions
    : [{
        value: NO_MODELS,
        label: t("connection.noModels"),
        group: t("chat.model"),
        disabled: true,
      }];
  const options = thinkingOpen ? thinkingOptions : modelListOptions;
  const selectedValues = thinkingOpen
    ? (thinkingLevel != null ? [`${THINKING_PREFIX}${thinkingLevel}`] : [])
    : [`${MODEL_PREFIX}${selectedModel ? modelReference(selectedModel) : remote.modelId ?? ""}`];
  const selectedModelLabel = selectedModel?.label || selectedModel?.id || remote.modelId || t("connection.noModels");
  const thinkingLevelText = thinkingLevelLabel(t, thinkingLevel ?? remote.thinkingLevel ?? "default");
  const searchable = remote.models.length > SEARCH_THRESHOLD;
  const selectedThinkingLabel = `${t("chat.thinkingLevel")}: ${thinkingLevelText}`;

  const pinnedHeader = (
    <View style={styles.pinnedHeader}>
      <Text style={styles.pinnedLabel}>{t("chat.currentModel")}</Text>
      <Text numberOfLines={1} style={styles.pinnedModel}>{selectedModelLabel}</Text>
      <Pressable
        accessibilityLabel={selectedThinkingLabel}
        accessibilityRole="button"
        accessibilityState={{ expanded: thinkingOpen, disabled: !thinkingChoice }}
        disabled={!thinkingChoice}
        onPress={() => setThinkingOpen(prev => !prev)}
        style={({ pressed }) => [
          styles.thinkingRow,
          pressed && styles.pressed,
          !thinkingChoice && styles.disabled,
        ]}
      >
        <Text style={styles.thinkingRowLabel}>{t("chat.thinkingLevel")}</Text>
        <View style={styles.thinkingValue}>
          <Text numberOfLines={1} style={styles.thinkingValueText}>{thinkingLevelText}</Text>
          <ChevronDown
            color={colors.inkMuted}
            size={16}
            style={thinkingOpen ? styles.chevronOpen : undefined}
          />
        </View>
      </Pressable>
    </View>
  );

  return <SelectionSheet
    visible={open}
    title={`${t("chat.model")} · ${t("chat.thinkingLevel")}`}
    closeLabel={t("common.close")}
    emptyLabel={remote.models.length === 0 ? t("connection.noModels") : t("chat.noMatchingModels")}
    options={options}
    selectedValue={null}
    selectedValues={selectedValues}
    onClose={() => onOpenChange(false)}
    closeOnSelect={false}
    scrollKey={thinkingOpen ? "thinking" : "models"}
    pinnedHeader={pinnedHeader}
    searchPlaceholder={!thinkingOpen && searchable ? t("chat.searchModels") : undefined}
    onSelect={value => {
      if (value.startsWith(MODEL_PREFIX)) {
        void remote.setModel(value.slice(MODEL_PREFIX.length));
      }
      else if (value.startsWith(THINKING_PREFIX)) {
        setThinkingOpen(false);
        void remote.setThinkingLevel(value.slice(THINKING_PREFIX.length));
      }
    }}
  />;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  pinnedHeader: {
    paddingHorizontal: spacing.md,
    paddingTop: spacing.xs,
    paddingBottom: spacing.sm,
    gap: 2,
  },
  pinnedLabel: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    fontWeight: "600",
  },
  pinnedModel: {
    color: theme.colors.inkStrong,
    fontSize: theme.font(15),
    fontWeight: "700",
  },
  thinkingRow: {
    marginTop: spacing.sm,
    minHeight: layout.touchTarget,
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: spacing.md,
    paddingHorizontal: spacing.md,
    borderRadius: radius.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  thinkingRowLabel: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(14),
    fontWeight: "600",
  },
  thinkingValue: {
    minWidth: 0,
    flexShrink: 1,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.xs,
  },
  thinkingValueText: {
    color: theme.colors.ink,
    fontSize: theme.font(14),
    fontWeight: "700",
    flexShrink: 1,
  },
  chevronOpen: { transform: [{ rotate: "180deg" }] },
  pressed: { opacity: 0.72 },
  disabled: { opacity: 0.5 },
}));
