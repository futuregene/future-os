import type { TFunction } from "i18next";
import type { ReactNode } from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, ScrollView, StyleSheet, Text, View } from "react-native";
import Svg, { Circle as SvgCircle, Line as SvgLine, Polyline } from "react-native-svg";
import type { LiteBarItem, LiteComponent, RemoteAppSummary } from "../remote/appTypes";
import type {
  LiteComponentInput,
  LiteLoader,
  LiteSourceResults,
} from "../remote/liteApp";
import { fetchLiteSources, liteSources, resolveLiteInput } from "../remote/liteApp";
import { layout, radius, spacing } from "../theme/tokens";
import { createThemedStyles, useTheme } from "../theme/ThemeContext";
import { Button } from "./Button";

/**
 * One remote lite app, painted with React Native components.
 *
 * Unlike the WebView path there is no HTML bundle, manifest download or app
 * script: the paired desktop's `lite.components` are drawn with the phone's
 * own theme tokens. Inline components paint immediately; components with a
 * `source` read the app's read-only backend route through the remote app
 * session (`renew_app_token`) and the `app_http` proxy, never a WebView.
 */

export interface LiteAppViewProps {
  app: RemoteAppSummary;
  /** Remote commands used for sourced components. */
  loader: LiteLoader;
  /** Auto-refresh (lite.refreshSeconds) runs only while active. */
  active?: boolean;
  /** Bumped by the app header's refresh button to re-read sources. */
  reloadNonce?: number;
}

function formatNumber(value: number): string {
  if (!Number.isFinite(value)) return "—";
  if (Number.isInteger(value)) return String(value);
  return String(Math.round(value * 100) / 100);
}

function scalarText(value: unknown): string | null {
  if (value === null || value === undefined) return "—";
  if (typeof value === "string") return value;
  if (typeof value === "number") return formatNumber(value);
  if (typeof value === "boolean") return value ? "true" : "false";
  return null;
}

type LiteStyles = ReturnType<typeof useStyles>;

function commonState(input: LiteComponentInput, styles: LiteStyles, t: TFunction): ReactNode | null {
  if (input.status === "pending") {
    return <Text style={styles.muted}>{t("apps.lite.loadingShort")}</Text>;
  }
  if (input.status === "empty") {
    return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  }
  if (input.status === "error") {
    return (
      <Text accessibilityRole="alert" style={styles.error}>
        {t("apps.lite.sourceError", { error: input.error })}
      </Text>
    );
  }
  return null;
}

function InvalidData({ styles, t }: { styles: LiteStyles; t: TFunction }) {
  return (
    <Text accessibilityRole="alert" style={styles.error}>
      {t("apps.lite.invalidData")}
    </Text>
  );
}

function renderMetric(
  component: Extract<LiteComponent, { type: "metric" }>,
  input: LiteComponentInput,
  styles: LiteStyles,
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  const value = input.value;
  if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") {
    return <InvalidData styles={styles} t={t} />;
  }
  const text = typeof value === "number"
    ? formatNumber(value)
    : typeof value === "boolean"
      ? (value ? "true" : "false")
      : value.trim();
  if (!text) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  return (
    <>
      <Text style={styles.metricValue}>
        {text}
        {component.unit ? <Text style={styles.metricUnit}> {component.unit}</Text> : null}
      </Text>
      {component.hint ? <Text style={styles.hint}>{component.hint}</Text> : null}
    </>
  );
}

function renderText(
  input: LiteComponentInput,
  styles: LiteStyles,
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  const value = input.value;
  if (typeof value !== "string" && typeof value !== "number") {
    return <InvalidData styles={styles} t={t} />;
  }
  const text = typeof value === "number" ? formatNumber(value) : value;
  if (!text.trim()) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  return <Text style={styles.bodyText}>{text}</Text>;
}

function renderList(
  input: LiteComponentInput,
  styles: LiteStyles,
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  if (!Array.isArray(input.value)) return <InvalidData styles={styles} t={t} />;
  const items: string[] = [];
  for (const item of input.value) {
    const text = scalarText(item);
    if (text === null) return <InvalidData styles={styles} t={t} />;
    items.push(text);
  }
  if (items.length === 0) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  return (
    <View testID="apps-lite-list" style={styles.list}>
      {items.map((item, index) => (
        <View key={index} style={styles.listRow}>
          <Text style={styles.bullet}>•</Text>
          <Text style={styles.listText}>{item}</Text>
        </View>
      ))}
    </View>
  );
}

function renderTable(
  component: Extract<LiteComponent, { type: "table" }>,
  input: LiteComponentInput,
  styles: LiteStyles,
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  if (!Array.isArray(input.value)) return <InvalidData styles={styles} t={t} />;
  const rows: string[][] = [];
  for (const row of input.value) {
    if (!Array.isArray(row)) return <InvalidData styles={styles} t={t} />;
    const cells: string[] = [];
    for (let index = 0; index < component.columns.length; index += 1) {
      const cell = scalarText(index < row.length ? row[index] : null);
      if (cell === null) return <InvalidData styles={styles} t={t} />;
      cells.push(cell);
    }
    rows.push(cells);
  }
  if (rows.length === 0) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  return (
    <ScrollView
      horizontal
      showsHorizontalScrollIndicator={false}
      style={styles.tableScroll}
      contentContainerStyle={styles.tableContent}
      testID="apps-lite-table"
    >
      <View>
        <View style={[styles.tableRow, styles.tableHeadRow]}>
          {component.columns.map((column, index) => (
            <Text key={index} style={[styles.tableCell, styles.tableHeadCell]}>{column}</Text>
          ))}
        </View>
        {rows.map((row, rowIndex) => (
          <View key={rowIndex} style={styles.tableRow}>
            {row.map((cell, cellIndex) => (
              <Text key={cellIndex} style={styles.tableCell}>{cell}</Text>
            ))}
          </View>
        ))}
      </View>
    </ScrollView>
  );
}

function renderBar(
  input: LiteComponentInput,
  styles: LiteStyles,
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  if (!Array.isArray(input.value)) return <InvalidData styles={styles} t={t} />;
  const items: LiteBarItem[] = [];
  for (const item of input.value) {
    if (!item || typeof item !== "object") return <InvalidData styles={styles} t={t} />;
    const entry = item as { label?: unknown; value?: unknown };
    if (typeof entry.label !== "string" || typeof entry.value !== "number" || !Number.isFinite(entry.value)) {
      return <InvalidData styles={styles} t={t} />;
    }
    items.push({ label: entry.label, value: entry.value });
  }
  if (items.length === 0) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  const max = Math.max(0, ...items.map(item => Math.abs(item.value)));
  return (
    <View testID="apps-lite-bar" style={styles.bars}>
      {items.map((item, index) => {
        const percent = max > 0 ? Math.min(100, (Math.abs(item.value) / max) * 100) : 0;
        return (
          <View key={index} style={styles.barRow}>
            <View style={styles.barHead}>
              <Text numberOfLines={1} style={styles.barLabel}>{item.label}</Text>
              <Text style={styles.barValue}>{formatNumber(item.value)}</Text>
            </View>
            <View style={styles.barTrack}>
              <View style={[styles.barFill, { width: `${percent}%` }]} />
            </View>
          </View>
        );
      })}
    </View>
  );
}

function renderLine(
  component: Extract<LiteComponent, { type: "line" }>,
  input: LiteComponentInput,
  styles: LiteStyles,
  colors: { accent: string; lineSoft: string },
  t: TFunction,
): ReactNode {
  const state = commonState(input, styles, t);
  if (state) return state;
  if (input.status !== "ok") return null;
  if (!Array.isArray(input.value)) return <InvalidData styles={styles} t={t} />;
  const points: number[] = [];
  for (const point of input.value) {
    if (typeof point !== "number" || !Number.isFinite(point)) {
      return <InvalidData styles={styles} t={t} />;
    }
    points.push(point);
  }
  if (points.length === 0) return <Text style={styles.muted}>{t("apps.lite.empty")}</Text>;
  const width = 100;
  const height = 36;
  const min = Math.min(...points);
  const max = Math.max(...points);
  const range = max - min;
  const coords = points.map((point, index) => {
    const x = points.length === 1 ? width / 2 : (index / (points.length - 1)) * width;
    const y = range === 0 ? height / 2 : height - ((point - min) / range) * height;
    return [x, y] as const;
  });
  const polyline = coords.map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`).join(" ");
  const label = component.title || t("apps.lite.lineLabel");
  return (
    <View testID="apps-lite-line" style={styles.lineBox}>
      <Svg
        accessible
        accessibilityLabel={label}
        height={96}
        preserveAspectRatio="none"
        viewBox={`0 0 ${width} ${height}`}
        width="100%"
      >
        <SvgLine
          stroke={colors.lineSoft}
          strokeWidth={0.5}
          vectorEffect="non-scaling-stroke"
          x1={0}
          x2={width}
          y1={height}
          y2={height}
        />
        {coords.length === 1
          ? (
              <SvgCircle
                cx={coords[0]?.[0] ?? width / 2}
                cy={coords[0]?.[1] ?? height / 2}
                fill={colors.accent}
                r={1.2}
              />
            )
          : (
              <Polyline
                fill="none"
                points={polyline}
                stroke={colors.accent}
                strokeLinecap="round"
                strokeLinejoin="round"
                strokeWidth={1.5}
                vectorEffect="non-scaling-stroke"
              />
            )}
      </Svg>
      <View style={styles.lineScale}>
        <Text style={styles.muted}>{formatNumber(min)}</Text>
        <Text style={styles.muted}>{formatNumber(max)}</Text>
      </View>
    </View>
  );
}

function LiteComponentCard({
  component,
  input,
}: {
  component: LiteComponent;
  input: LiteComponentInput;
}) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  const title = component.type === "metric" ? component.label : component.title;
  let body: ReactNode;
  switch (component.type) {
    case "metric":
      body = renderMetric(component, input, styles, t);
      break;
    case "text":
      body = renderText(input, styles, t);
      break;
    case "list":
      body = renderList(input, styles, t);
      break;
    case "table":
      body = renderTable(component, input, styles, t);
      break;
    case "bar":
      body = renderBar(input, styles, t);
      break;
    case "line":
      body = renderLine(component, input, styles, colors, t);
      break;
  }
  return (
    <View accessibilityLabel={title || undefined} style={styles.card} testID={`apps-lite-component-${component.type}`}>
      {title
        ? <Text style={[styles.cardTitle, component.type === "metric" && styles.metricTitle]}>{title}</Text>
        : null}
      {body}
    </View>
  );
}

export function LiteAppView({ app, loader, active = true, reloadNonce = 0 }: LiteAppViewProps) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  const lite = app.lite;
  const components = useMemo(() => lite?.components ?? [], [lite]);
  const sources = useMemo(() => liteSources(lite), [lite]);
  const hasSources = sources.length > 0;
  const [results, setResults] = useState<LiteSourceResults>({});
  const [loading, setLoading] = useState(hasSources);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const refreshSeconds = typeof lite?.refreshSeconds === "number" && lite.refreshSeconds >= 5
    ? lite.refreshSeconds
    : null;
  const loaderRef = useRef(loader);
  useEffect(() => { loaderRef.current = loader; }, [loader]);

  useEffect(() => {
    let alive = true;
    if (!hasSources) {
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setResults({});
      setError(null);
      setLoading(false);
      return () => { alive = false; };
    }
    setLoading(true);
    setError(null);
    fetchLiteSources({ id: app.id, lite }, loaderRef.current)
      .then((next) => {
        if (!alive) return;
        setResults(next);
        setLoading(false);
      })
      .catch((caught) => {
        if (!alive) return;
        setError(caught instanceof Error ? caught.message : String(caught));
        setLoading(false);
      });
    return () => { alive = false; };
    // `lite` is driven by the manifest; the loader is read through a ref so a
    // fresh remote-controls object does not refetch the open app.
  }, [app.id, lite, hasSources, reloadNonce, tick]);

  useEffect(() => {
    if (!active || !hasSources || !refreshSeconds) return;
    const timer = setInterval(() => setTick(value => value + 1), refreshSeconds * 1000);
    return () => clearInterval(timer);
  }, [active, hasSources, refreshSeconds]);

  if (!lite) return null;
  const initialLoading = loading && hasSources && Object.keys(results).length === 0;

  return (
    <ScrollView
      style={styles.container}
      contentContainerStyle={styles.content}
      testID="apps-lite-view"
    >
      {error
        ? (
            <View testID="apps-lite-error" style={styles.errorBox}>
              <Text accessibilityRole="alert" style={styles.errorTitle}>{t("desktopSettings.appsOpenFailed")}</Text>
              <Text style={styles.errorBody}>{error}</Text>
              <Button
                compact
                label={t("common.retry")}
                onPress={() => setTick(value => value + 1)}
                variant="secondary"
              />
            </View>
          )
        : null}
      {!error && initialLoading
        ? (
            <View testID="apps-lite-loading" style={styles.loadingRow}>
              <ActivityIndicator color={colors.accent} />
              <Text style={styles.muted}>{t("apps.lite.loading")}</Text>
            </View>
          )
        : null}
      {!error && !initialLoading
        ? (
            <>
              {lite.title ? <Text style={styles.liteTitle}>{lite.title}</Text> : null}
              {components.length === 0
                ? <Text style={styles.muted}>{t("apps.lite.empty")}</Text>
                : components.map((component, index) => (
                    <LiteComponentCard
                      key={index}
                      component={component}
                      input={resolveLiteInput(component, results)}
                    />
                  ))}
            </>
          )
        : null}
    </ScrollView>
  );
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  container: { flex: 1, backgroundColor: theme.colors.surface },
  content: {
    padding: layout.gutter,
    gap: spacing.md,
    paddingBottom: spacing.xxl,
  },
  liteTitle: {
    color: theme.colors.inkStrong,
    fontSize: theme.font(16),
    fontWeight: "700",
  },
  card: {
    minWidth: 0,
    gap: spacing.sm,
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.lineSoft,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  cardTitle: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    fontWeight: "600",
  },
  metricTitle: { fontWeight: "500" },
  metricValue: {
    color: theme.colors.ink,
    fontSize: theme.font(26),
    fontWeight: "700",
    fontVariant: ["tabular-nums"],
  },
  metricUnit: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(14),
    fontWeight: "400",
  },
  hint: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(11),
    lineHeight: theme.leading(16),
  },
  muted: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    lineHeight: theme.leading(18),
  },
  bodyText: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(14),
    lineHeight: theme.leading(21),
  },
  error: {
    color: theme.colors.danger,
    fontSize: theme.font(12),
    lineHeight: theme.leading(18),
  },
  errorBox: {
    alignItems: "flex-start",
    gap: spacing.sm,
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.dangerLine,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.dangerSoft,
  },
  errorTitle: {
    color: theme.colors.ink,
    fontSize: theme.font(15),
    fontWeight: "600",
  },
  errorBody: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(13),
  },
  loadingRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingVertical: spacing.md,
  },
  list: { gap: spacing.xs },
  listRow: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: spacing.sm,
  },
  bullet: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(14),
    lineHeight: theme.leading(20),
  },
  listText: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkSoft,
    fontSize: theme.font(14),
    lineHeight: theme.leading(20),
  },
  tableScroll: { marginHorizontal: -spacing.xs },
  tableContent: { paddingHorizontal: spacing.xs },
  tableRow: {
    flexDirection: "row",
    alignItems: "flex-start",
    borderBottomWidth: 1,
    borderColor: theme.colors.lineSoft,
  },
  tableHeadRow: { borderColor: theme.colors.line },
  tableCell: {
    minWidth: 88,
    maxWidth: 200,
    paddingHorizontal: spacing.xs,
    paddingVertical: spacing.sm,
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    lineHeight: theme.leading(17),
  },
  tableHeadCell: {
    color: theme.colors.inkMuted,
    fontWeight: "600",
  },
  bars: { gap: spacing.sm },
  barRow: { gap: spacing.xs },
  barHead: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: spacing.sm,
  },
  barLabel: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
  },
  barValue: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    fontVariant: ["tabular-nums"],
  },
  barTrack: {
    height: 8,
    overflow: "hidden",
    borderRadius: radius.pill,
    backgroundColor: theme.colors.surface,
  },
  barFill: {
    height: "100%",
    borderRadius: radius.pill,
    backgroundColor: theme.colors.accent,
  },
  lineBox: { gap: spacing.xs },
  lineScale: {
    flexDirection: "row",
    justifyContent: "space-between",
  },
}));
