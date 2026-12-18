import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ActivityIndicator,
  BackHandler,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from "react-native";
import { WebView, type WebViewMessageEvent } from "react-native-webview";
import { ArrowLeft, Check, ChevronDown, RefreshCw, TriangleAlert } from "lucide-react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import { ActionMenu } from "../components/ActionMenu";
import { Button } from "../components/Button";
import { PeerIconGlyph } from "../remote/PeerIconGlyph";
import { readableDeviceName } from "../remote/deviceName";
import { DesktopScope, useRemoteControls } from "../remote/RemoteContext";
import type {
  RemoteAppBundle,
  RemoteAppHttpRequest,
  RemoteAppHttpResponse,
  RemoteAppSummary,
} from "../remote/appTypes";
import {
  DesktopAppsProbes,
  useDesktopAppsCatalog,
  type DeviceAppsState,
} from "../remote/useDesktopApps";
import type { PairedDesktop } from "../remote/types";
import { useSettingsStyles } from "../features/settings/SettingsPrimitives";
import { layout, radius, spacing } from "../theme/tokens";
import { createThemedStyles, useTheme } from "../theme/ThemeContext";

/** JSON that is safe to splice into a JS string passed to `injectJavaScript`. */
function js(value: unknown): string {
  return JSON.stringify(value)
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

/**
 * One desktop's apps and the open app's bridge-backed WebView.
 *
 * The app runtime listens on the desktop's loopback port, so the host sends
 * each app as a self-contained HTML bundle with a bridge that turns `fetch` /
 * `XMLHttpRequest` into `ReactNativeWebView.postMessage` requests. This pane
 * proxies those requests through the remote command lane (`app_http`) and hands
 * the replies back to the page.
 */
function AppsPane({ desktopId, state, onReloadApps, onAppOpenChange }: {
  desktopId: string;
  state: DeviceAppsState | undefined;
  onReloadApps(): void;
  onAppOpenChange(desktopId: string, open: boolean): void;
}) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors, scheme } = useTheme();
  const theme = scheme;
  const { t } = useTranslation();
  const { openApp: openRemoteApp, requestAppHttp } = useRemoteControls();
  const [openApp, setOpenApp] = useState<RemoteAppSummary | null>(null);
  const [bundle, setBundle] = useState<RemoteAppBundle | null>(null);
  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);
  const [bundleNonce, setBundleNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const webRef = useRef<WebView>(null);
  const tokenRef = useRef("");
  const renewingRef = useRef(false);
  const lastRenewRef = useRef(0);
  const aliveRef = useRef(true);

  useEffect(() => {
    aliveRef.current = true;
    return () => { aliveRef.current = false; };
  }, []);

  useEffect(() => {
    if (!openApp) return;
    let alive = true;
    // Reset the previous app's page before the new bundle arrives.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setBundle(null);
    setOpenError(null);
    setOpening(true);
    setLoaded(false);
    tokenRef.current = "";
    openRemoteApp(openApp.id, scheme)
      .then((next) => {
        if (!alive) return;
        tokenRef.current = next.token;
        setBundle(next);
      })
      .catch((caught) => {
        if (!alive) return;
        setOpenError(caught instanceof Error ? caught.message : String(caught));
      })
      .finally(() => {
        if (alive) setOpening(false);
      });
    return () => { alive = false; };
  }, [openApp, openRemoteApp, scheme, bundleNonce]);

  const leaveApp = useCallback(() => {
    setOpenApp(null);
    setBundle(null);
    setOpenError(null);
    setLoaded(false);
    setBundleNonce(0);
    onAppOpenChange(desktopId, false);
  }, [desktopId, onAppOpenChange]);

  // Android's edge-back gesture arrives as hardwareBackPress. Inside an app it
  // leaves the app for this desktop's list, not the whole FutureOS app.
  useEffect(() => {
    if (!openApp) return;
    const subscription = BackHandler.addEventListener("hardwareBackPress", () => {
      leaveApp();
      return true;
    });
    return () => subscription.remove();
  }, [openApp, leaveApp]);

  const sendToPage = useCallback((message: unknown) => {
    const script = `window.__futureRemoteApp && window.__futureRemoteApp.event(${js(message)}); true;`;
    webRef.current?.injectJavaScript(script);
  }, []);

  useEffect(() => {
    if (!loaded || !bundle) return;
    sendToPage({ type: "future-app:theme", theme });
  }, [theme, loaded, bundle, sendToPage]);

  const renewToken = useCallback(() => {
    if (!openApp) return;
    const now = Date.now();
    if (renewingRef.current || now - lastRenewRef.current < 5000) return;
    renewingRef.current = true;
    lastRenewRef.current = now;
    openRemoteApp(openApp.id, scheme)
      .then((next) => {
        if (!aliveRef.current) return;
        tokenRef.current = next.token;
        setBundle(current => (current ? { ...current, token: next.token } : current));
        webRef.current?.injectJavaScript(
          `window.__futureRemoteApp && window.__futureRemoteApp.event(${js({ type: "future-app:token", token: next.token })}); true;`,
        );
      })
      .catch(() => {})
      .finally(() => { renewingRef.current = false; });
  }, [openApp, openRemoteApp, scheme]);

  const onMessage = useCallback((event: WebViewMessageEvent) => {
    if (!openApp) return;
    let data: {
      type?: unknown;
      requestId?: unknown;
      request?: { method?: unknown; path?: unknown; headers?: unknown; body?: unknown } | null;
    } | null = null;
    try {
      data = JSON.parse(event.nativeEvent.data);
    }
    catch {
      return;
    }
    if (!data || typeof data !== "object") return;
    if (data.type === "future-app:unauthorized") {
      renewToken();
      return;
    }
    if (data.type !== "future-remote-app:request" || typeof data.requestId !== "string") return;
    const requestId = data.requestId;
    const raw = data.request ?? {};
    const headers: Record<string, string> = {};
    if (raw.headers && typeof raw.headers === "object") {
      for (const [name, value] of Object.entries(raw.headers as Record<string, unknown>)) {
        if (typeof value === "string") headers[name] = value;
      }
    }
    const request: RemoteAppHttpRequest = {
      method: typeof raw.method === "string" ? raw.method : "GET",
      path: typeof raw.path === "string" ? raw.path : "/",
      headers,
      ...(typeof raw.body === "string" ? { body: raw.body } : {}),
    };
    const settle = (script: string) => webRef.current?.injectJavaScript(`${script} true;`);
    requestAppHttp(openApp.id, tokenRef.current, request)
      .then((response: RemoteAppHttpResponse) => {
        settle(`window.__futureRemoteApp && window.__futureRemoteApp.resolve(${js(requestId)}, ${js(response)});`);
      })
      .catch((caught: unknown) => {
        const message = caught instanceof Error ? caught.message : String(caught);
        settle(`window.__futureRemoteApp && window.__futureRemoteApp.reject(${js(requestId)}, ${js(message)});`);
      });
  }, [openApp, requestAppHttp, renewToken]);

  const html = bundle?.html;
  const appId = openApp?.id;
  // A stable source object: the desktop context updates often, and a fresh
  // literal every render reloads the page underneath the reader.
  const source = useMemo(
    () => (html && appId ? { html, baseUrl: `http://future-app.local/a/${appId}/` } : null),
    [appId, html],
  );
  const apps = state?.apps ?? [];
  const loading = !state?.ready;
  const error = state?.error ?? null;

  if (openApp) {
    return <View style={styles.frameArea}>
      <View style={styles.appHeader}>
        <Pressable
          accessibilityLabel={t("common.back")}
          accessibilityRole="button"
          hitSlop={8}
          onPress={leaveApp}
          style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
        >
          <ArrowLeft size={20} color={colors.ink} />
        </Pressable>
        <Text accessibilityRole="header" numberOfLines={1} style={styles.appTitle}>{openApp.title || openApp.id}</Text>
        <Pressable
          accessibilityLabel={t("desktopSettings.appsReload")}
          accessibilityRole="button"
          hitSlop={8}
          onPress={() => setBundleNonce(value => value + 1)}
          style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
        >
          <RefreshCw size={18} color={colors.ink} />
        </Pressable>
      </View>
      <View style={styles.frame}>
        {openError
          ? <View style={styles.center}>
              <TriangleAlert size={20} color={colors.danger} />
              <Text style={styles.errorTitle}>{t("desktopSettings.appsOpenFailed")}</Text>
              <Text style={styles.errorBody}>{openError}</Text>
              <Button compact label={t("common.retry")} onPress={() => setBundleNonce(value => value + 1)} variant="secondary" />
            </View>
          : null}
        {!openError && (opening || !bundle)
          ? <View style={styles.center}>
              <ActivityIndicator color={colors.accent} />
              <Text style={styles.loadingText}>{t("desktopSettings.appsLoading")}</Text>
            </View>
          : null}
        {!openError && bundle && source
          ? <WebView<object>
              key={`${openApp.id}:${bundleNonce}`}
              ref={webRef}
              source={source}
              originWhitelist={["*"]}
              javaScriptEnabled
              domStorageEnabled
              onLoadEnd={() => setLoaded(true)}
              onMessage={onMessage}
              style={styles.webview}
            />
          : null}
      </View>
    </View>;
  }

  return <ScrollView style={styles.list} contentContainerStyle={settingsStyles.content}>
    {loading
      ? <View style={styles.listLoading}>
          <ActivityIndicator color={colors.accent} />
          <Text style={styles.loadingText}>{t("apps.loadingApps")}</Text>
        </View>
      : null}
    {error
      ? <View style={styles.errorBox}>
          <Text accessibilityRole="alert" style={settingsStyles.error}>{error}</Text>
          <Button compact label={t("common.retry")} onPress={onReloadApps} variant="secondary" />
        </View>
      : null}
    {!loading && !error && apps.length === 0
      ? <Text style={settingsStyles.description}>{t("desktopSettings.appsEmpty")}</Text>
      : null}
    {apps.map(app => (
      <Pressable
        key={app.id}
        accessibilityRole="button"
        accessibilityLabel={t("desktopSettings.appsOpenHint", { name: app.title || app.id })}
        onPress={() => {
          setOpenApp(app);
          onAppOpenChange(desktopId, true);
        }}
        style={({ pressed }) => [styles.card, pressed && styles.pressed]}
      >
        <View style={styles.cardText}>
          <View style={styles.cardTitleRow}>
            <Text numberOfLines={1} style={styles.cardTitle}>{app.title || app.id}</Text>
            {app.draft
              ? <Text style={styles.badge}>{t("desktopSettings.appsBuilding")}</Text>
              : app.status !== "ok"
                ? <Text style={styles.badgeWarn}>{t("desktopSettings.appsBroken")}</Text>
                : null}
          </View>
          {app.description
            ? <Text numberOfLines={2} style={settingsStyles.description}>{app.description}</Text>
            : null}
        </View>
      </Pressable>
    ))}
  </ScrollView>;
}

/**
 * The Apps destination from the conversation list's More menu.
 *
 * Every paired desktop is probed through its own runtime. Only desktops that
 * actually have apps appear in the device dropdown, and one is chosen for the
 * reader immediately — the active desktop when it has apps, otherwise the first
 * one that does — so a phone with one app-capable desktop lands straight on
 * that desktop's app list without an extra tap.
 */
export function AppsScreen({ onBack }: { onBack(): void }) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  const remote = useRemoteControls();
  const {
    appsByDesktop,
    refreshVersions,
    handleProbeResult,
    refreshDesktop,
    eligible,
    probing,
  } = useDesktopAppsCatalog();
  const [selectedDesktopId, setSelectedDesktopId] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [openAppDesktopId, setOpenAppDesktopId] = useState<string | null>(null);

  const handleAppOpenChange = useCallback((desktopId: string, open: boolean) => {
    setOpenAppDesktopId(current => (open ? desktopId : current === desktopId ? null : current));
  }, []);

  const desktopName = useCallback((desktop: PairedDesktop) =>
    readableDeviceName(desktop.name) ?? desktop.desktopId, []);

  const preferredDesktopId = eligible.find(desktop => desktop.desktopId === remote.activeDesktopId)?.desktopId
    ?? eligible[0]?.desktopId
    ?? null;
  const effectiveDesktopId = selectedDesktopId && eligible.some(desktop => desktop.desktopId === selectedDesktopId)
    ? selectedDesktopId
    : preferredDesktopId;
  const selectedDesktop = eligible.find(desktop => desktop.desktopId === effectiveDesktopId) ?? null;
  const selectedState = selectedDesktop ? appsByDesktop[selectedDesktop.desktopId] : undefined;
  const fullScreenApp = selectedDesktop !== null && openAppDesktopId === selectedDesktop.desktopId;
  const selectedName = selectedDesktop ? desktopName(selectedDesktop) : "";

  // With no app open, edge-back leaves the Apps destination for the list; an
  // open app registers its own handler (see AppsPane) and takes that step first.
  useEffect(() => {
    if (fullScreenApp) return;
    const subscription = BackHandler.addEventListener("hardwareBackPress", () => {
      onBack();
      return true;
    });
    return () => subscription.remove();
  }, [fullScreenApp, onBack]);

  const deviceActions = useMemo(() => eligible.map((desktop) => {
    const name = desktopName(desktop);
    const selected = desktop.desktopId === effectiveDesktopId;
    return {
      label: name,
      icon: selected
        ? <Check size={18} color={colors.accent} />
        : <PeerIconGlyph id={desktop.icon} size={18} />,
      onPress: () => {
        setSelectedDesktopId(desktop.desktopId);
        setOpenAppDesktopId(null);
        setPickerOpen(false);
      },
    };
  }), [colors.accent, desktopName, effectiveDesktopId, eligible]);

  return <SafeAreaView style={styles.safe}>
    <View style={styles.page}>
      <DesktopAppsProbes
        desktops={remote.desktops}
        refreshVersions={refreshVersions}
        onResult={handleProbeResult}
      />

      {!fullScreenApp
        ? <View style={styles.header}>
            <Pressable
              accessibilityLabel={t("common.back")}
              accessibilityRole="button"
              hitSlop={8}
              onPress={onBack}
              style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
            >
              <ArrowLeft size={22} color={colors.ink} />
            </Pressable>
            <Text accessibilityRole="header" numberOfLines={1} style={styles.title}>{t("apps.title")}</Text>
            <Pressable
              accessibilityLabel={t("desktopSettings.refresh")}
              accessibilityRole="button"
              accessibilityState={{ disabled: !selectedDesktop || !selectedState?.ready }}
              disabled={!selectedDesktop || !selectedState?.ready}
              hitSlop={8}
              onPress={() => { if (selectedDesktop) refreshDesktop(selectedDesktop.desktopId); }}
              style={({ pressed }) => [
                styles.iconButton,
                pressed && styles.pressed,
                (!selectedDesktop || !selectedState?.ready) && styles.disabled,
              ]}
            >
              <RefreshCw size={19} color={colors.ink} />
            </Pressable>
          </View>
        : null}

      {!fullScreenApp && selectedDesktop
        ? <View style={styles.deviceRow}>
            <Pressable
              accessibilityLabel={`${t("apps.chooseDesktop")}: ${selectedName}`}
              accessibilityRole="button"
              accessibilityState={{ expanded: pickerOpen }}
              onPress={() => setPickerOpen(true)}
              style={({ pressed }) => [styles.deviceTrigger, pressed && styles.pressed]}
            >
              <PeerIconGlyph id={selectedDesktop.icon} size={20} />
              <Text numberOfLines={1} style={styles.deviceName}>{selectedName}</Text>
              <ChevronDown size={18} color={colors.inkMuted} />
            </Pressable>
          </View>
        : null}

      <ActionMenu
        title={t("apps.deviceMenuTitle")}
        visible={pickerOpen}
        onClose={() => setPickerOpen(false)}
        actions={deviceActions}
      />

      {selectedDesktop
        ? <DesktopScope desktopId={selectedDesktop.desktopId}>
            <AppsPane
              key={selectedDesktop.desktopId}
              desktopId={selectedDesktop.desktopId}
              state={selectedState}
              onReloadApps={() => refreshDesktop(selectedDesktop.desktopId)}
              onAppOpenChange={handleAppOpenChange}
            />
          </DesktopScope>
        : <View style={styles.statusArea}>
            {probing
              ? <>
                  <ActivityIndicator color={colors.accent} />
                  <Text style={styles.loadingText}>{t("apps.lookingForApps")}</Text>
                </>
              : <Text style={[styles.emptyText, styles.statusText]}>{t("apps.noDesktopApps")}</Text>}
          </View>}
    </View>
  </SafeAreaView>;
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  safe: { flex: 1, backgroundColor: theme.colors.surface },
  page: {
    flex: 1,
    width: "100%",
    maxWidth: layout.contentMaxWidth,
    alignSelf: "center",
    backgroundColor: theme.colors.surface,
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    minHeight: 52,
    paddingHorizontal: layout.gutter,
  },
  title: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkStrong,
    fontSize: theme.font(18),
    fontWeight: "700",
  },
  deviceRow: {
    paddingHorizontal: layout.gutter,
    paddingBottom: spacing.sm,
  },
  deviceTrigger: {
    minHeight: layout.touchTarget,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingHorizontal: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
  },
  deviceName: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.ink,
    fontSize: theme.font(15),
    fontWeight: "600",
  },
  list: { flex: 1 },
  listLoading: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingVertical: spacing.md,
  },
  statusArea: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    gap: spacing.sm,
    padding: spacing.xl,
  },
  statusText: { textAlign: "center" },
  emptyText: { color: theme.colors.inkMuted, fontSize: theme.font(14) },
  iconButton: {
    width: layout.touchTarget,
    height: layout.touchTarget,
    borderRadius: radius.md,
    alignItems: "center",
    justifyContent: "center",
  },
  disabled: { opacity: 0.4 },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  errorBox: {
    gap: spacing.sm,
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.dangerLine,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.dangerSoft,
  },
  card: {
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
    minHeight: layout.touchTarget,
  },
  cardText: { gap: spacing.xs },
  cardTitleRow: { flexDirection: "row", alignItems: "center", gap: spacing.sm },
  cardTitle: { flex: 1, minWidth: 0, color: theme.colors.ink, fontSize: theme.font(15), fontWeight: "600" },
  badge: { color: theme.colors.accent, fontSize: theme.font(11), fontWeight: "600" },
  badgeWarn: { color: theme.colors.warning, fontSize: theme.font(11), fontWeight: "600" },
  frameArea: { flex: 1, minHeight: 0 },
  appHeader: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    minHeight: 48,
    paddingHorizontal: spacing.md,
  },
  appTitle: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkStrong,
    fontSize: theme.font(16),
    fontWeight: "600",
  },
  frame: {
    flex: 1,
    minHeight: 0,
    overflow: "hidden",
    borderTopWidth: 1,
    borderColor: theme.colors.line,
    backgroundColor: theme.colors.surface,
  },
  webview: { flex: 1, backgroundColor: theme.colors.surface },
  center: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    gap: spacing.sm,
    padding: spacing.lg,
  },
  errorTitle: { color: theme.colors.ink, fontSize: theme.font(15), fontWeight: "600" },
  errorBody: { color: theme.colors.inkMuted, fontSize: theme.font(13), textAlign: "center" },
  loadingText: { color: theme.colors.inkMuted, fontSize: theme.font(13) },
}));
