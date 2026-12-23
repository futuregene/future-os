import { X } from "lucide-react-native";
import {
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from "react-native";
import type { TFunction } from "i18next";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import type { RemoteSessionUsage } from "../../../remote/types";
import { layout, radius, spacing } from "../../../theme/tokens";
import { createThemedStyles, useTheme } from "../../../theme/ThemeContext";
import { formatCostCny } from "../utils";

function formatUsd(value: number): string {
  if (value > 0 && value < 0.000001) return "$<0.000001";
  return `$${value.toLocaleString("en-US", { maximumFractionDigits: 6 })}`;
}

function knownAmount(value: number | undefined): value is number {
  return value != null && Number.isFinite(value) && value >= 0;
}

export function SessionUsageSheet({
  title,
  usage,
  visible,
  onClose,
  t,
}: {
  title: string;
  usage: RemoteSessionUsage | null;
  visible: boolean;
  onClose: () => void;
  t: TFunction;
}) {
  const styles = useStyles();
  const { colors } = useTheme();
  // A Modal is its own native window, so a `SafeAreaView` here would resolve no
  // insets (see `previewInsets.ts`); the provider's context describes the window
  // the sheet is actually drawn in.
  const insets = useSafeAreaInsets();
  // Never substitute the legacy mixed total. The host supplies both currencies.
  const credits = usage?.providerCredits;
  const estimate = usage?.estimatedCostCny;
  const usd = usage?.estimatedCostUsd;
  const openCode = usage?.openCodeCostUsd;
  const hasOpenCode = knownAmount(openCode) || usage?.openCodePartial === true;
  const totals = [
    {
      label: t("chat.usageApiEstimate"),
      value: knownAmount(estimate) ? formatCostCny(estimate) : null,
      usd: knownAmount(estimate) && knownAmount(usd) ? formatUsd(usd) : null,
      partial: usage?.estimatePartial,
    },
    ...(hasOpenCode ? [{
      label: t("chat.usageOpenCode"),
      value: knownAmount(openCode) ? formatUsd(openCode) : null,
      partial: usage?.openCodePartial,
      usd: null,
    }] : []),
    ...(knownAmount(credits) ? [{
      label: t("chat.usageCredits"),
      value: new Intl.NumberFormat("en-US", { maximumSignificantDigits: 12 }).format(credits),
      partial: usage?.creditsPartial,
      usd: null,
    }] : []),
  ];
  // `inputTokens` includes the cached subset; bill the remainder as plain input
  // so the categories line up with the same token accounting the agent used.
  const uncachedInput = usage
    ? Math.max(0, usage.inputTokens - usage.cacheReadTokens - usage.cacheWriteTokens)
    : 0;
  const formatCount = (value: number) => new Intl.NumberFormat(undefined).format(value);
  const rows = usage
    ? [
        { label: t("chat.usageInput"), tokens: uncachedInput, cost: usage.costInputCny },
        { label: t("chat.usageOutput"), tokens: usage.outputTokens, cost: usage.costOutputCny },
        { label: t("chat.usageCacheRead"), tokens: usage.cacheReadTokens, cost: usage.costCacheReadCny },
        { label: t("chat.usageCacheWrite"), tokens: usage.cacheWriteTokens, cost: usage.costCacheWriteCny },
      ]
    : [];
  // Older hosts sent category estimates but no separate API total. All-zero
  // rows alone don't distinguish a free model from missing prices.
  const hasBreakdown = knownAmount(estimate) || rows.some(row => row.cost > 0);

  return (
    <Modal animationType="slide" onRequestClose={onClose} transparent visible={visible}>
      <View
        style={[styles.overlay, {
          paddingTop: insets.top + layout.gutter,
          paddingBottom: insets.bottom + layout.gutter,
          paddingLeft: insets.left + layout.gutter,
          paddingRight: insets.right + layout.gutter,
        }]}
      >
        <Pressable accessible={false} onPress={onClose} style={StyleSheet.absoluteFill} />
        <View accessibilityViewIsModal style={styles.sheet}>
          <View style={styles.header}>
            <Text accessibilityRole="header" style={styles.title} numberOfLines={2}>
              {t("chat.usageTitle")}
            </Text>
            <Pressable
              accessibilityLabel={t("common.close")}
              accessibilityRole="button"
              onPress={onClose}
              style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
            >
              <X color={colors.inkSoft} size={20} />
            </Pressable>
          </View>
          <ScrollView bounces={false} contentContainerStyle={styles.body}>
            {/* The conversation this accounts for. Renaming stays in the top
                bar; this sheet is only about what the conversation spent. */}
            <View style={styles.subject}>
              <Text numberOfLines={2} style={styles.subjectTitle}>{title}</Text>
            </View>

            {usage ? (
              <View style={styles.table}>
                <View style={[styles.row, styles.headRow]}>
                  <Text style={[styles.headCell, styles.grow]}>{t("chat.usageCategory")}</Text>
                  <Text style={[styles.headCell, styles.numberCell]}>{t("chat.usageTokens")}</Text>
                  <Text style={[styles.headCell, styles.numberCell]}>{t("chat.usageCostEstimate")}</Text>
                </View>
                {rows.map(row => (
                  <View key={row.label} style={styles.row}>
                    <Text style={[styles.cell, styles.grow]}>{row.label}</Text>
                    <Text style={[styles.cell, styles.numberCell]}>{formatCount(row.tokens)}</Text>
                    <Text style={[styles.cell, styles.numberCell, styles.muted]}>
                      {hasBreakdown && knownAmount(row.cost) ? formatCostCny(row.cost) : "—"}
                    </Text>
                  </View>
                ))}
                {totals.map(total => (
                  <View key={total.label} style={[styles.row, styles.totalRow]}>
                    <View style={styles.totalLabel}>
                      <Text style={styles.totalCell}>{total.label}</Text>
                      {total.value !== null && total.partial ? (
                        <Text style={styles.headCell}>{t("chat.usagePartial")}</Text>
                      ) : null}
                    </View>
                    <View style={styles.amounts}>
                      <Text style={styles.totalCell}>{total.value ?? t("chat.usageUnknown")}</Text>
                      {total.usd ? (
                        <Text style={styles.totalCell}>
                          <Text style={styles.muted}>/ </Text>
                          <Text>{total.usd}</Text>
                        </Text>
                      ) : null}
                    </View>
                  </View>
                ))}
              </View>
            ) : (
              <Text style={styles.hint}>{t("chat.usageUnavailable")}</Text>
            )}
            {usage ? <Text style={styles.hint}>{t("chat.usageHint")}{hasOpenCode ? ` ${t("chat.usageOpenCodeHint")}` : null}</Text> : null}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  overlay: {
    flex: 1,
    justifyContent: "flex-end",
    backgroundColor: theme.colors.overlay,
  },
  sheet: {
    width: "100%",
    maxWidth: layout.formMaxWidth,
    alignSelf: "center",
    maxHeight: "85%",
    overflow: "hidden",
    padding: spacing.sm,
    borderRadius: radius.xl,
    backgroundColor: theme.colors.surface,
  },
  header: { flexDirection: "row", alignItems: "center", paddingLeft: spacing.md, marginBottom: spacing.sm },
  title: { flex: 1, paddingVertical: spacing.sm, color: theme.colors.inkStrong, fontSize: theme.font(18), fontWeight: "700" },
  iconButton: {
    width: layout.touchTarget,
    height: layout.touchTarget,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: radius.pill,
  },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  body: { gap: spacing.sm, paddingBottom: spacing.sm },
  subject: {
    paddingHorizontal: spacing.md,
  },
  subjectTitle: { color: theme.colors.inkStrong, fontSize: theme.font(15), fontWeight: "600" },
  table: { borderRadius: radius.md, overflow: "hidden", borderWidth: 1, borderColor: theme.colors.line },
  row: { flexDirection: "row", alignItems: "center", gap: spacing.sm, paddingHorizontal: spacing.md, paddingVertical: spacing.sm },
  headRow: { backgroundColor: theme.colors.surfaceSubtle },
  totalLabel: { flexGrow: 1, flexShrink: 0, maxWidth: "100%" },
  amounts: { marginLeft: "auto", flexDirection: "row", flexWrap: "wrap", justifyContent: "flex-end", gap: spacing.xs, maxWidth: "100%" },
  totalRow: { flexWrap: "wrap", borderTopWidth: 1, borderTopColor: theme.colors.line, backgroundColor: theme.colors.surfaceSubtle },
  headCell: { color: theme.colors.inkMuted, fontSize: theme.font(12), fontWeight: "600" },
  cell: { color: theme.colors.ink, fontSize: theme.font(14) },
  totalCell: { color: theme.colors.inkStrong, fontSize: theme.font(14), fontWeight: "600" },
  muted: { color: theme.colors.inkSoft },
  grow: { flex: 1, minWidth: 0 },
  numberCell: { minWidth: 78, textAlign: "right" },
  hint: { paddingHorizontal: spacing.md, color: theme.colors.inkMuted, fontSize: theme.font(12), lineHeight: theme.leading(18) },
}));
