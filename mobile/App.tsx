import { StatusBar } from "expo-status-bar";
import "./src/i18n";
import { AppDialogHost } from "./src/components/AppDialogHost";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type PropsWithChildren } from "react";
import { ActivityIndicator, Animated, AppState, BackHandler, Easing, Linking, Platform, StyleSheet, View } from "react-native";
import { SafeAreaProvider, initialWindowMetrics } from "react-native-safe-area-context";
import { CouncilScreen } from "./src/features/council/CouncilScreen";
import { councilSupported } from "./src/features/council/availability";
import { SettingsScreen } from "./src/features/settings/SettingsScreen";
import { ChatScreen } from "./src/features/chat/ChatScreen";
import { PairingScreen } from "./src/screens/PairingScreen";
import { AppsScreen } from "./src/screens/AppsScreen";
import { SessionsScreen } from "./src/screens/SessionsScreen";
import { DesktopsScreen } from "./src/screens/DesktopsScreen";
import { DesktopScope, RemoteProvider, useRemoteControls as useRemote } from "./src/remote/RemoteContext";
import { ThemeProvider, createThemedStyles, useAppearanceReady, useTheme } from "./src/theme/ThemeContext";
import { shareLandedRevision, subscribeShareLanded } from "./src/share/shareInbox";
import { ShareIntakeMenu } from "./src/share/ShareIntakeMenu";
import { subscribeTaskNotificationTap } from "./src/notifications/taskNotifications";
import { useUpdateReminder } from "./src/update/useUpdateReminder";
import { useSystemLanguage } from "./src/i18n/useSystemLanguage";

// Enter transition for top-level screen swaps (there is no navigation library
// here — App switches screens by conditional render). The outgoing screen
// unmounts immediately; sliding/fading the incoming one over the shared
// background reads as a push/pop instead of a hard cut.
function EnterTransition({ fromRight, children }: PropsWithChildren<{ fromRight: boolean }>) {
  const styles = useStyles();
  // Stable holder (never re-set) — useState instead of useRef so the React
  // Compiler ref rules stay happy while the value survives re-renders.
  const [progress] = useState(() => new Animated.Value(0));
  useEffect(() => {
    Animated.timing(progress, {
      toValue: 1,
      duration: 180,
      easing: Easing.out(Easing.cubic),
      useNativeDriver: true,
    }).start();
  }, [progress]);
  const translateX = progress.interpolate({
    inputRange: [0, 1],
    outputRange: [fromRight ? 32 : -32, 0],
  });
  return (
    <Animated.View style={[styles.fill, { opacity: progress, transform: [{ translateX }] }]}>
      {children}
    </Animated.View>
  );
}

function AppContent() {
  const styles = useStyles();
  const { colors } = useTheme();
  const remote = useRemote();
  const [screen, setScreen] = useState<"main" | "desktops" | "pair" | "apps" | { council: string; all?: boolean; settings?: { desktopId: string; pairId: string }; startup?: { pairId: string; scopeId: string } }>("main");
  // One chance per cold start, tied to the first selection, never a peer
  // from the list filter or a later successful reconnect.
  const launch = useRef<{ desktopId?: string; pairId?: string; ready?: boolean } | null>({});
  const cancelLaunch = useCallback(() => { launch.current = null; }, []);
  useLayoutEffect(() => {
    const intent = launch.current;
    if (!intent) return;
    if (screen !== "main" || remote.selectedSessionId || remote.draft || remote.connectionPresentation.customerState === "desktopNotServing") return cancelLaunch();
    if (remote.phase === "booting" && !intent.desktopId) return;
    const desktop = remote.desktops.find(item => item.desktopId === remote.activeDesktopId);
    if (!desktop || (intent.desktopId && (intent.desktopId !== desktop.desktopId || intent.pairId !== desktop.pairId))) return cancelLaunch();
    intent.desktopId = desktop.desktopId;
    intent.pairId = desktop.pairId;
    if ((remote.phase === "booting" || remote.phase === "connecting") && !intent.ready && !remote.hasConnectedContent) return;
    if (remote.phase !== "ready" || !remote.desktopReadable || remote.credentials?.pairId !== desktop.pairId
        || remote.credentials.expectedDesktopId !== desktop.desktopId || !councilSupported(remote.capabilities)) return cancelLaunch();
    intent.ready = true;
  });
  const [normalLaunch, setNormalLaunch] = useState(Platform.OS === "web");
  useEffect(() => {
    if (Platform.OS !== "web") void Linking.getInitialURL().then(url => setNormalLaunch(!url), cancelLaunch);
    const state = AppState.addEventListener("change", next => { if (next !== "active") cancelLaunch(); });
    const links = Linking.addEventListener("url", cancelLaunch);
    return () => { state.remove(); links.remove(); };
  }, [cancelLaunch]);
  const startCouncil = useCallback((desktopId: string, pairId: string, scopeId?: string, all?: boolean) => {
    const intent = launch.current;
    cancelLaunch();
    if (intent?.ready && intent.desktopId === desktopId && intent.pairId === pairId && scopeId && AppState.currentState === "active")
      setScreen({ council: desktopId, all: all && remote.desktops.length > 1, startup: { pairId, scopeId } });
  }, [cancelLaunch, remote.desktops.length]);
  useEffect(() => {
    if (typeof screen !== "object" || !screen.settings) return;
    const back = BackHandler.addEventListener("hardwareBackPress", () => { setScreen({ ...screen, settings: undefined }); return true; });
    return () => back.remove();
  }, [screen]);
  const showDesktops = () => setScreen("desktops");
  // A device page's task runs can link to the conversation they ran in: the chat
  // belongs to this app, so leave the list and open the session there.
  const openFromDevices = (sessionId: string) => {
    setScreen("main");
    void remote.selectSession(sessionId);
  };
  useUpdateReminder();
  useEffect(() => subscribeShareLanded(() => { cancelLaunch(); setScreen("main"); }), [cancelLaunch]);
  // A task-completion reminder names the conversation it finished in, so a tap on
  // it opens that conversation on the machine that owns it — wherever the phone
  // happens to be and whichever screen is showing. The opener reports what it
  // could not reach (see the notifications module); leaving the desktops and
  // pairing screens is this layer's half, because they are drawn above the chat.
  const { openSessionOnDesktop } = remote;
  useEffect(() => subscribeTaskNotificationTap((target) => {
    cancelLaunch();
    setScreen("main");
    return openSessionOnDesktop(target.desktopId, target.sessionId);
  }), [openSessionOnDesktop, cancelLaunch]);
  // A share stages its payload in the composer draft; when the app is already
  // showing that same draft, the key below is what makes the composer re-read
  // it (see src/share/shareInbox.ts).
  const shareRevision = useSyncExternalStore(subscribeShareLanded, shareLandedRevision);

  if (remote.phase === "booting") {
    return (
      <View style={styles.loading}>
        <ActivityIndicator color={colors.accent} size="large" />
      </View>
    );
  }
  if (typeof screen === "object" && screen.settings) {
    const { desktopId, pairId } = screen.settings;
    const device = remote.desktops.find(item => item.desktopId === desktopId && item.pairId === pairId);
    if (device) return <DesktopScope desktopId={device.desktopId} key={device.pairId}>
      <SettingsScreen deviceId={device.desktopId} initialPage="council" onClose={() => setScreen({ ...screen, settings: undefined })} />
    </DesktopScope>;
  }
  if (typeof screen === "object") return <CouncilScreen
    desktopId={screen.council}
    startup={screen.startup}
    all={screen.all}
    onSettings={(desktopId, pairId) => {
      if (screen.all && (!desktopId || !pairId)) return;
      const target = remote.desktops.find(item => item.desktopId === (desktopId ?? screen.council));
      if (target && (!pairId || pairId === target.pairId) && (screen.all || !screen.startup || screen.startup.pairId === target.pairId))
        setScreen({ ...screen, settings: { desktopId: target.desktopId, pairId: target.pairId } });
    }}
    onSwitch={council => setScreen({ council })}
    onBack={() => setScreen("main")}
    onOpenSession={(sessionId, owner, current) => {
      if (!screen.all && !owner) return openSessionOnDesktop(screen.council, sessionId);
      if (!owner || !current || !remote.desktops.some(d => d.desktopId === owner.desktopId && d.pairId === owner.pairId))
        return Promise.reject(new Error("stale_desktop"));
      return openSessionOnDesktop(owner.desktopId, sessionId, { pairId: owner.pairId, current });
    }}
    renderChat={returnAction => <ChatScreen returnAction={returnAction} />}
  />;
  if (screen === "desktops") return <DesktopsScreen onAdd={() => setScreen("pair")} onBack={() => setScreen("main")} onOpenConversation={openFromDevices} />;
  if (screen === "pair") return <PairingScreen onBack={showDesktops} onPaired={() => setScreen("main")} />;
  if (screen === "apps") return <AppsScreen onBack={() => setScreen("main")} />;
  // No saved pair starts pairing. A phone with machines always has one open
  // (see `usePairedDesktops`), so the chooser is left to the one state that is
  // genuinely about choosing: nothing selected at all. Deciding this from the
  // *selection* rather than from the credential is what keeps a machine whose
  // credential is gone (or not read yet) inside the app: its own pages say
  // what happened and offer the way out, while the chooser has no back arrow
  // and nothing behind it — the reported "删除配对后返回按钮消失".
  if (remote.desktops.length === 0) return <PairingScreen />;
  if (!remote.activeDesktopId) return <DesktopsScreen onAdd={() => setScreen("pair")} />;
  const inChat = !!remote.credentials && remote.connectionPresentation.level !== "disconnected" && Boolean(remote.selectedSessionId || remote.draft);
  return (
    <View style={styles.fill} onTouchStart={cancelLaunch} onFocus={cancelLaunch}>
      {/* Keep the list and its native scroll position in place on pop. A new
          list + reverse entry animation caused a visible restoration jump. */}
      <View
        style={styles.fill}
        pointerEvents={inChat ? "none" : "auto"}
        accessibilityElementsHidden={inChat}
        importantForAccessibility={inChat ? "no-hide-descendants" : "auto"}
      >
        <SessionsScreen
          active={!inChat}
          onManageDesktops={showDesktops}
          onOpenApps={() => setScreen("apps")}
          onOpenCouncil={(council, all) => setScreen({ council, all })}
          onCouncilStartup={normalLaunch ? startCouncil : undefined}
          onInteract={cancelLaunch}
        />
      </View>
      {inChat && (
        <View style={StyleSheet.absoluteFill}>
          <EnterTransition key={shareRevision} fromRight>
            <ChatScreen />
          </EnterTransition>
        </View>
      )}
    </View>
  );
}

export default function App() {
  const styles = useStyles();
  // Both stored preferences are read before the first screen is drawn: the gate
  // is what keeps a saved language or scheme from flashing its default.
  const languageReady = useSystemLanguage();
  const appearanceReady = useAppearanceReady();
  return (
    <SafeAreaProvider initialMetrics={initialWindowMetrics}>
      <ThemeProvider>
        {/* The app's own canvas, full screen: on Android the system bars are
            drawn over it, so the strip below the content follows the scheme
            instead of the window's launch background. */}
        <View style={styles.root}>
          <ThemedStatusBar />
          {languageReady && appearanceReady ? (
            <RemoteProvider>
              <AppContent />
              <ShareIntakeMenu />
              <AppDialogHost />
            </RemoteProvider>
          ) : <BootScreen />}
        </View>
      </ThemeProvider>
    </SafeAreaProvider>
  );
}

/** Status-bar icons are content drawn on the scheme's canvas. */
function ThemedStatusBar() {
  const theme = useTheme();
  return <StatusBar style={theme.scheme === "dark" ? "light" : "dark"} />;
}

/** Shown while a stored preference is being read, before any screen is. */
function BootScreen() {
  const styles = useStyles();
  const { colors } = useTheme();
  return (
    <View style={styles.loading}>
      <ActivityIndicator color={colors.accent} size="large" />
    </View>
  );
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  root: { flex: 1, backgroundColor: theme.colors.canvas },
  fill: { flex: 1, backgroundColor: theme.colors.surface },
  loading: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: theme.colors.canvas,
  },
}));
