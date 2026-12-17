import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ActivityIndicator, Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
import { WebView, type WebViewMessageEvent } from "react-native-webview";
import { useTranslation } from "react-i18next";
import { ArrowLeft, RefreshCw, TriangleAlert } from "lucide-react-native";
import { Button } from "../../components/Button";
import { useRemoteControls } from "../../remote/RemoteContext";
import type { RemoteAppBundle, RemoteAppHttpRequest, RemoteAppHttpResponse, RemoteAppSnapshot, RemoteAppSummary } from "../../remote/appTypes";
import { layout, radius, spacing } from "../../theme/tokens";
import { createThemedStyles, useTheme } from "../../theme/ThemeContext";
import type { SettingsPageBack } from "./pageBack";
import { ResourceStatus, useSettingsStyles } from "./SettingsPrimitives";

/** JSON that is safe to splice into a JS string passed to `injectJavaScript`. */
function js(value: unknown): string {
  return JSON.stringify(value)
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

/**
 * One paired desktop's apps, reached from that desktop's settings page.
 *
 * The app runtime listens on the desktop's loopback port, so the host sends
 * each app as a self-contained HTML bundle with a bridge that turns `fetch` /
 * `XMLHttpRequest` into `ReactNativeWebView.postMessage` requests. This page
 * proxies those requests through the remote command lane (`app_http`) and hands
 * the replies back to the page.
 */
interface AppsSettingsPageProps {
  /** Leaves the apps page from the list's own back arrow. */
  onBack?(): void;
  /** Lets the stack's back leave an open app before leaving the page. */
  onBackLevel?(handle: SettingsPageBack | null): void;
}

export function AppsSettingsPage({ onBack, onBackLevel }: AppsSettingsPageProps) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors, scheme } = useTheme();
  const theme = scheme;
  const { t } = useTranslation();
  const remote = useRemoteControls();
  const { listApps, openApp: openRemoteApp, requestAppHttp } = remote;
  const [snapshot, setSnapshot] = useState<RemoteAppSnapshot | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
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

  const loadApps = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const next = await listApps();
      if (!aliveRef.current) return;
      setSnapshot(next);
      setError(next.error ?? null);
    }
    catch (caught) {
      if (!aliveRef.current) return;
      setError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      if (aliveRef.current) setLoading(false);
    }
  }, [listApps]);

  useEffect(() => {
    // Loading/error state belongs to this asynchronous desktop read lifecycle.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    void loadApps();
  }, [loadApps, reloadKey]);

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
  }, []);

  // A page's own level goes first on back: an open app returns to the list,
  // not straight to the desktop's settings home.
  useEffect(() => {
    if (!onBackLevel) return;
    onBackLevel({
      goBack: () => {
        if (!openApp) return false;
        leaveApp();
        return true;
      },
    });
    return () => onBackLevel(null);
  }, [onBackLevel, openApp, leaveApp]);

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
  // A stable source object: WebView re-renders whenever the desktop context
  // updates, and a fresh literal every render reloads the page underneath the
  // reader.
  const source = useMemo(
    () => (html && appId ? { html, baseUrl: `http://future-app.local/a/${appId}/` } : null),
    [appId, html],
  );
  const apps = snapshot?.apps ?? [];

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

  return <ScrollView contentContainerStyle={settingsStyles.content}>
    <View style={styles.introRow}>
      <Pressable
        accessibilityLabel={t("common.back")}
        accessibilityRole="button"
        hitSlop={8}
        onPress={onBack}
        style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
      >
        <ArrowLeft size={20} color={colors.ink} />
      </Pressable>
      <Text style={[settingsStyles.description, styles.introText]}>{t("desktopSettings.appsHint")}</Text>
      <Button compact label={t("desktopSettings.refresh")} loading={loading} onPress={() => setReloadKey(value => value + 1)} variant="secondary" />
    </View>
    {error
      ? <View style={styles.errorBox}>
          <Text accessibilityRole="alert" style={settingsStyles.error}>{error}</Text>
          <Button compact label={t("common.retry")} onPress={() => setReloadKey(value => value + 1)} variant="secondary" />
        </View>
      : null}
    <ResourceStatus loading={loading && !snapshot} failed={false} onReload={() => setReloadKey(value => value + 1)} />
    {!loading && !error && apps.length === 0
      ? <Text style={settingsStyles.description}>{t("desktopSettings.appsEmpty")}</Text>
      : null}
    {apps.map(app => (
      <Pressable
        key={app.id}
        accessibilityRole="button"
        accessibilityLabel={t("desktopSettings.appsOpenHint", { name: app.title || app.id })}
        onPress={() => setOpenApp(app)}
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

const useStyles = createThemedStyles(theme => StyleSheet.create({
  introRow: { flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: spacing.md },
  introText: { flex: 1, minWidth: 0 },
  errorBox: { gap: spacing.sm, padding: spacing.md, borderWidth: 1, borderColor: theme.colors.dangerLine, borderRadius: radius.lg, backgroundColor: theme.colors.dangerSoft },
  card: {
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
    minHeight: layout.touchTarget,
  },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  cardText: { gap: spacing.xs },
  cardTitleRow: { flexDirection: "row", alignItems: "center", gap: spacing.sm },
  cardTitle: { flex: 1, minWidth: 0, color: theme.colors.ink, fontSize: theme.font(15), fontWeight: "600" },
  badge: { color: theme.colors.accent, fontSize: theme.font(11), fontWeight: "600" },
  badgeWarn: { color: theme.colors.warning, fontSize: theme.font(11), fontWeight: "600" },
  frameArea: { flex: 1, minHeight: 0 },
  appHeader: { flexDirection: "row", alignItems: "center", gap: spacing.sm, minHeight: 48, paddingHorizontal: spacing.md },
  appTitle: { flex: 1, minWidth: 0, color: theme.colors.inkStrong, fontSize: theme.font(16), fontWeight: "600" },
  iconButton: { width: layout.touchTarget, height: layout.touchTarget, borderRadius: radius.md, alignItems: "center", justifyContent: "center" },
  frame: { flex: 1, minHeight: 0, overflow: "hidden", borderTopWidth: 1, borderColor: theme.colors.line, backgroundColor: theme.colors.surface },
  webview: { flex: 1, backgroundColor: theme.colors.surface },
  center: { flex: 1, alignItems: "center", justifyContent: "center", gap: spacing.sm, padding: spacing.lg },
  errorTitle: { color: theme.colors.ink, fontSize: theme.font(15), fontWeight: "600" },
  errorBody: { color: theme.colors.inkMuted, fontSize: theme.font(13), textAlign: "center" },
  loadingText: { color: theme.colors.inkMuted, fontSize: theme.font(13) },
}));
