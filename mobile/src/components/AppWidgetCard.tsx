import { useTranslation } from "react-i18next";
import { StyleSheet, Text, View } from "react-native";
import type { AppWidgetState } from "../remote/useAppWidgets";
import { radius, spacing } from "../theme/tokens";
import { createThemedStyles } from "../theme/ThemeContext";

/** Compact local time for a widget's timestamp. */
function formatWidgetTime(ms: number, locale?: string): string {
  try {
    return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" })
      .format(new Date(ms));
  }
  catch {
    return new Date(ms).toLocaleTimeString();
  }
}

/**
 * The native summary block on an app card. Everything comes from host data:
 * no WebView, iframe or page session. `undefined` state means the first batch
 * is still in flight; a failed first read leaves the ordinary card with a
 * compact unavailable note; a failed refresh keeps the last good summary and
 * marks it stale.
 */
export function AppWidgetCard({ state }: { state?: AppWidgetState }) {
  const { t, i18n } = useTranslation();
  const styles = useStyles();

  if (!state || (state.loading && !state.summary)) {
    return <View
        accessibilityState={{ busy: true }}
        style={styles.loading}
        testID="apps-widget-loading"
      >
      <View style={styles.loadingBarWide} />
      <View style={styles.loadingBarNarrow} />
      <Text style={styles.muted}>{t("apps.widget.loading")}</Text>
    </View>;
  }

  const summary = state.summary;
  if (!summary) {
    return <Text
        accessibilityHint={state.error ?? undefined}
        numberOfLines={1}
        style={[styles.muted, styles.block]}
        testID="apps-widget-error"
      >
        {t("apps.widget.unavailable")}
      </Text>;
  }

  const timestamp = summary.updatedAt ?? summary.fetchedAt;
  const empty = summary.metrics.length === 0 && !summary.text;
  return <View style={[styles.block, styles.widget]} testID="apps-widget">
    {summary.text
      ? <Text numberOfLines={2} style={styles.text}>{summary.text}</Text>
      : null}
    {summary.metrics.length > 0
      ? <View style={styles.metrics}>
          {summary.metrics.map(metric => (
            <View key={metric.label} style={styles.metric}>
              <Text numberOfLines={1} style={styles.metricLabel}>{metric.label}</Text>
              <Text numberOfLines={1} style={styles.metricValue}>{metric.value}</Text>
            </View>
          ))}
        </View>
      : null}
    {empty
      ? <Text style={styles.muted} testID="apps-widget-empty">{t("apps.widget.empty")}</Text>
      : null}
    <Text style={styles.updated}>
      {t("apps.widget.updated", { time: formatWidgetTime(timestamp, i18n?.language) })}
    </Text>
    {state.error
      ? <Text style={styles.muted} testID="apps-widget-stale">
          {t("apps.widget.unavailable")}
        </Text>
      : null}
  </View>;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  block: {
    marginTop: spacing.xs,
    paddingTop: spacing.xs,
    borderTopWidth: 1,
    borderTopColor: theme.colors.lineSoft,
  },
  widget: { gap: spacing.xs },
  loading: { gap: spacing.xs },
  loadingBarWide: {
    height: 8,
    width: "65%",
    borderRadius: radius.sm,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  loadingBarNarrow: {
    height: 8,
    width: "45%",
    borderRadius: radius.sm,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  text: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    lineHeight: theme.leading(17),
  },
  metrics: { flexDirection: "row", flexWrap: "wrap", columnGap: spacing.md },
  metric: { minWidth: "42%", flexGrow: 1, flexBasis: 0 },
  metricLabel: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(10),
    lineHeight: theme.leading(14),
  },
  metricValue: {
    color: theme.colors.ink,
    fontSize: theme.font(12),
    fontWeight: "600",
    lineHeight: theme.leading(17),
  },
  updated: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(10),
    fontVariant: ["tabular-nums"],
  },
  muted: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(11),
    lineHeight: theme.leading(16),
  },
}));
