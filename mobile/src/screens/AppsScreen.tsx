import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ActivityIndicator,
  BackHandler,
  Image,
  KeyboardAvoidingView,
  Modal,
  PanResponder,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";
import { WebView, type WebViewMessageEvent } from "react-native-webview";
import { ArrowLeft, Check, ChevronDown, GripVertical, ImagePlus, Pencil, Pin, PinOff, Play, Plus, RefreshCw, TriangleAlert, X } from "lucide-react-native";
import { SafeAreaView } from "react-native-safe-area-context";
import { ActionMenu } from "../components/ActionMenu";
import { AppWidgetCard } from "../components/AppWidgetCard";
import { Button } from "../components/Button";
import { DialogSurface } from "../components/DialogSurface";
import { useAppDialog } from "../components/useAppDialog";
import { useAttachmentPicker } from "../features/chat/useAttachmentPicker";
import { QUEUED_SEND_POLICY } from "../features/chat/useSendMessage";
import { deleteTemporaryAttachment } from "../remote/files";
import { desktopDraftKey } from "../remote/desktopDraftKey";
import { saveSessionDraft } from "../remote/draftStorage";
import { PeerIconGlyph } from "../remote/PeerIconGlyph";
import { readableDeviceName } from "../remote/deviceName";
import { DesktopScope, useRemoteControls } from "../remote/RemoteContext";
import type {
  RemoteAppBundle,
  RemoteAppHttpRequest,
  RemoteAppHttpResponse,
  RemoteAppSummary,
} from "../remote/appTypes";
import type { LiteLoader } from "../remote/liteApp";
import { LiteAppView } from "../components/LiteAppView";
import { useAppWidgets, widgetAppIds } from "../remote/useAppWidgets";
import {
  DesktopAppsProbes,
  useDesktopAppsCatalog,
  type DeviceAppsState,
} from "../remote/useDesktopApps";
import type { MobileAttachment, PairedDesktop } from "../remote/types";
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
interface PendingAnnotation {
  selector: string;
  text: string;
  comment: string;
}

interface CardLayout {
  y: number;
  height: number;
}

/**
 * Where a dragged card lands inside its own pinned or unpinned group.
 * Layout boxes come from the list's content coordinates, so the dragged
 * card's new center tells how many siblings it has passed.
 */
function moveTargetIndex(
  apps: RemoteAppSummary[],
  layouts: Record<string, CardLayout>,
  dragged: RemoteAppSummary,
  dy: number,
): number | null {
  const self = layouts[dragged.id];
  if (!self) return null;
  const center = self.y + self.height / 2 + dy;
  return apps.filter((item) => {
    if (item.id === dragged.id || item.pinned !== dragged.pinned) return false;
    const box = layouts[item.id];
    return box ? box.y + box.height / 2 < center : false;
  }).length;
}

/** Rename/describe one remote app (`apps_edit_v1`), matching the desktop list. */
function AppMetaDialog({ app, onClose, onSaved }: {
  app: RemoteAppSummary;
  onClose(): void;
  onSaved(): void;
}) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  const remote = useRemoteControls();
  const [title, setTitle] = useState(app.title || app.id);
  const [description, setDescription] = useState(app.description ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const close = () => { if (!saving) onClose(); };
  const save = async () => {
    if (saving) return;
    const nextTitle = title.trim();
    if (!nextTitle) {
      setError(t("apps.editTitleRequired"));
      return;
    }
    setSaving(true);
    setError(null);
    try {
      await remote.updateAppMeta(app.id, {
        title: nextTitle,
        description: description.trim(),
      });
      onSaved();
    } catch (caught) {
      setError(t("apps.modifyFailed", {
        error: caught instanceof Error ? caught.message : String(caught),
      }));
      setSaving(false);
    }
  };

  return <Modal animationType="fade" onRequestClose={close} transparent visible>
    <DialogSurface footer={
      <View style={styles.dialogActions}>
        <View style={styles.dialogAction}>
          <Button compact disabled={saving} label={t("apps.editCancel")} onPress={close} variant="secondary" />
        </View>
        <View style={styles.dialogAction}>
          <Button compact loading={saving} label={t("apps.editSave")} onPress={() => void save()} />
        </View>
      </View>
    }>
      <Text accessibilityRole="header" style={styles.dialogTitle}>{t("apps.editTitle")}</Text>
      <View style={styles.dialogField}>
        <Text style={styles.dialogLabel}>{t("apps.editName")}</Text>
        <TextInput
          accessibilityLabel={t("apps.editName")}
          editable={!saving}
          onChangeText={setTitle}
          placeholder={app.id}
          placeholderTextColor={colors.inkMuted}
          style={styles.dialogInput}
          value={title}
        />
      </View>
      <View style={styles.dialogField}>
        <Text style={styles.dialogLabel}>{t("apps.editDescription")}</Text>
        <TextInput
          accessibilityLabel={t("apps.editDescription")}
          editable={!saving}
          multiline
          onChangeText={setDescription}
          placeholder={t("apps.editDescription")}
          placeholderTextColor={colors.inkMuted}
          style={[styles.dialogInput, styles.dialogDescription]}
          value={description}
        />
      </View>
      {error ? <Text accessibilityRole="alert" style={styles.modifyError}>{error}</Text> : null}
    </DialogSurface>
  </Modal>;
}

function AppsPane({ desktopId, state, widgetReload, onReloadApps, onAppOpenChange, onModifySent }: {
  desktopId: string;
  state: DeviceAppsState | undefined;
  widgetReload: number;
  onReloadApps(): void;
  onAppOpenChange(desktopId: string, open: boolean): void;
  onModifySent(): void;
}) {
  const settingsStyles = useSettingsStyles();
  const styles = useStyles();
  const { colors, scheme } = useTheme();
  const theme = scheme;
  const { t } = useTranslation();
  const Alert = useAppDialog();
  const remote = useRemoteControls();
  const {
    openApp: openRemoteApp,
    renewAppToken: renewRemoteAppToken,
    requestAppHttp,
    prepareAppModify,
    workspaces,
    refreshWorkspaces,
    setAppPinned,
    moveApp: moveRemoteApp,
    openSessionOnDesktop,
    newConversationOn,
    listAppWidgetSummaries,
  } = remote;
  const canEdit = remote.capabilities.has("apps_edit_v1");
  const canManage = remote.capabilities.has("apps_manage_v1");
  const [openApp, setOpenApp] = useState<RemoteAppSummary | null>(null);
  // Only visible, healthy, non-draft apps that declare a widget are asked for;
  // an open app pauses the batch just like a hidden page.
  const widgetIds = useMemo(
    () => (openApp ? [] : widgetAppIds(state?.apps ?? [])),
    [openApp, state?.apps],
  );
  const widgetFetch = useCallback(
    (ids: string[]) => listAppWidgetSummaries(ids),
    [listAppWidgetSummaries],
  );
  const widgetOptions = useMemo(
    () => ({ scope: desktopId, fetch: widgetFetch }),
    [desktopId, widgetFetch],
  );
  const { widgets, refresh: refreshWidgets } = useAppWidgets(
    !openApp,
    !openApp,
    widgetIds,
    widgetOptions,
  );
  const lastWidgetReloadRef = useRef(widgetReload);
  useEffect(() => {
    if (lastWidgetReloadRef.current === widgetReload) return;
    lastWidgetReloadRef.current = widgetReload;
    refreshWidgets();
  }, [widgetReload, refreshWidgets]);
  const [bundle, setBundle] = useState<RemoteAppBundle | null>(null);
  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);
  const [bundleNonce, setBundleNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [editing, setEditing] = useState<RemoteAppSummary | null>(null);
  const [actionApp, setActionApp] = useState<RemoteAppSummary | null>(null);
  const [modifyOpen, setModifyOpen] = useState(false);
  const [annotations, setAnnotations] = useState<PendingAnnotation[]>([]);
  const [modifyDraft, setModifyDraft] = useState("");
  const [modifyAttachments, setModifyAttachments] = useState<MobileAttachment[]>([]);
  const [modifySending, setModifySending] = useState(false);
  const [modifyError, setModifyError] = useState<string | null>(null);
  const [createError, setCreateError] = useState<string | null>(null);
  const [manageError, setManageError] = useState<string | null>(null);
  const [managingId, setManagingId] = useState<string | null>(null);
  const [drag, setDrag] = useState<{ id: string; dy: number } | null>(null);
  const layoutsRef = useRef<Record<string, CardLayout>>({});
  const dragRef = useRef<{ id: string; startY: number; dy: number } | null>(null);
  const [modifyDragY, setModifyDragY] = useState(0);
  const modifyDragYRef = useRef(0);
  const modifyDragStartRef = useRef(0);
  const frameHeightRef = useRef(0);
  const modifyPanelHeightRef = useRef(0);
  const clampModifyDrag = useCallback(() => {
    const maxUp = Math.max(0, frameHeightRef.current - modifyPanelHeightRef.current - spacing.sm * 2);
    const next = Math.min(0, Math.max(-maxUp, modifyDragYRef.current));
    if (next !== modifyDragYRef.current) {
      modifyDragYRef.current = next;
      setModifyDragY(next);
    }
  }, []);
  const resetModifyDrag = useCallback(() => {
    modifyDragYRef.current = 0;
    setModifyDragY(0);
  }, []);
  // The responder reads drag geometry from refs only inside its handlers.
  // eslint-disable-next-line react-hooks/refs
  const [modifyPanResponder] = useState(() => PanResponder.create({
    onStartShouldSetPanResponder: () => false,
    onMoveShouldSetPanResponder: (_event, gesture) =>
      Math.abs(gesture.dy) > 4 && Math.abs(gesture.dy) > Math.abs(gesture.dx),
    onMoveShouldSetPanResponderCapture: (_event, gesture) =>
      Math.abs(gesture.dy) > 6 && Math.abs(gesture.dy) > Math.abs(gesture.dx),
    onPanResponderGrant: () => { modifyDragStartRef.current = modifyDragYRef.current; },
    onPanResponderMove: (_event, gesture) => {
      const maxUp = Math.max(0, frameHeightRef.current - modifyPanelHeightRef.current - spacing.sm * 2);
      const next = Math.min(0, Math.max(-maxUp, modifyDragStartRef.current + gesture.dy));
      modifyDragYRef.current = next;
      setModifyDragY(next);
    },
    onPanResponderTerminationRequest: () => false,
  }));
  const picker = useAttachmentPicker(
    modifyAttachments,
    setModifyAttachments,
    t,
    { scope: openApp?.id ?? "" },
  );
  const webRef = useRef<WebView>(null);
  const remoteRef = useRef(remote);
  useEffect(() => { remoteRef.current = remote; }, [remote]);
  const tokenRef = useRef("");
  const renewingRef = useRef(false);
  const lastRenewRef = useRef(0);
  const aliveRef = useRef(true);

  useEffect(() => {
    aliveRef.current = true;
    return () => { aliveRef.current = false; };
  }, []);

  const building = openApp?.draft === true;
  const liteLoader = useMemo<LiteLoader>(
    () => ({ renewToken: renewRemoteAppToken, requestHttp: requestAppHttp }),
    [renewRemoteAppToken, requestAppHttp],
  );

  // The open app's draft flag flips in the list snapshot when the agent
  // finishes building it; adopt the fresh entry so the frame opens on its own.
  useEffect(() => {
    if (!openApp) return;
    const current = state?.apps.find(item => item.id === openApp.id);
    if (!current || current.draft === openApp.draft) return;
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setOpenApp(current);
  }, [openApp, state?.apps]);

  // While the open app is still a draft, refresh its desktop's list until the
  // agent clears the flag and the frame can open the real page.
  const reloadAppsRef = useRef(onReloadApps);
  useEffect(() => { reloadAppsRef.current = onReloadApps; });
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(() => reloadAppsRef.current(), 5000);
    return () => clearInterval(timer);
  }, [building]);

  useEffect(() => {
    if (!openApp) return;
    let alive = true;
    // Reset the previous app's page before the new bundle arrives.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setBundle(null);
    setOpenError(null);
    setLoaded(false);
    tokenRef.current = "";
    if (openApp.lite) {
      // Lite apps render natively from the manifest; there is no HTML bundle
      // to fetch or WebView to load.
      setOpening(false);
      return () => { alive = false; };
    }
    if (openApp.draft === true) {
      // A draft is still the scaffold `future app new` wrote — wait for the
      // agent to clear the flag instead of loading the placeholder page.
      setOpening(false);
      return () => { alive = false; };
    }
    setOpening(true);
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
    setModifyOpen(false);
    resetModifyDrag();
    setAnnotations([]);
    setModifyDraft("");
    setModifyError(null);
    setModifyAttachments((items) => {
      for (const item of items) {
        try { deleteTemporaryAttachment(item); } catch { /* best-effort cleanup */ }
      }
      return [];
    });
    onAppOpenChange(desktopId, false);
  }, [desktopId, onAppOpenChange, resetModifyDrag]);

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

  // Annotation mode lives in the page bundle (the remote bridge installs the
  // same picker as the desktop runtime); tell it to enter/leave and pass the
  // labels its comment box paints.
  useEffect(() => {
    if (!modifyOpen || !loaded || !bundle) return;
    sendToPage({
      type: "future-app:annotate",
      enabled: true,
      palette: {
        surface: colors.surface,
        surfaceSubtle: colors.surfaceSubtle,
        ink: colors.ink,
        inkMuted: colors.inkMuted,
        line: colors.line,
        accent: colors.accent,
        accentFill: colors.accent,
        accentFillHover: colors.accentHover,
        accentFillDisabled: colors.accentDisabled,
        focus: colors.focus,
        warning: colors.warning,
        shadowDialog: "0 16px 40px rgba(0, 0, 0, 0.28)",
      },
      labels: {
        placeholder: t("apps.annotatePlaceholderSelected"),
        add: t("apps.annotateAdd"),
        cancel: t("apps.annotateCancel"),
      },
    });
    return () => { sendToPage({ type: "future-app:annotate", enabled: false }); };
  }, [
    modifyOpen, loaded, bundle, sendToPage, colors.surface, colors.surfaceSubtle, colors.ink,
    colors.inkMuted, colors.line, colors.accent, colors.accentHover, colors.accentDisabled,
    colors.focus, colors.warning, t,
  ]);

  const closeModify = useCallback(() => {
    setModifyOpen(false);
    resetModifyDrag();
    setAnnotations([]);
    setModifyDraft("");
    setModifyError(null);
    setModifyAttachments((items) => {
      for (const item of items) {
        try { deleteTemporaryAttachment(item); } catch { /* best-effort cleanup */ }
      }
      return [];
    });
    sendToPage({ type: "future-app:clear-selection" });
  }, [resetModifyDrag, sendToPage]);

  const renewToken = useCallback(() => {
    if (!openApp) return;
    const now = Date.now();
    if (renewingRef.current || now - lastRenewRef.current < 5000) return;
    renewingRef.current = true;
    lastRenewRef.current = now;
    renewRemoteAppToken(openApp.id)
      .catch(() => openRemoteApp(openApp.id, scheme).then(next => next.token))
      .then((token) => {
        if (!aliveRef.current) return;
        tokenRef.current = token;
        setBundle(current => (current ? { ...current, token } : current));
        webRef.current?.injectJavaScript(
          `window.__futureRemoteApp && window.__futureRemoteApp.event(${js({ type: "future-app:token", token })}); true;`,
        );
      })
      .catch(() => {})
      .finally(() => { renewingRef.current = false; });
  }, [openApp, openRemoteApp, renewRemoteAppToken, scheme]);

  const onMessage = useCallback((event: WebViewMessageEvent) => {
    if (!openApp) return;
    let data: {
      type?: unknown;
      requestId?: unknown;
      selector?: unknown;
      text?: unknown;
      comment?: unknown;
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
    if (data.type === "future-app:comment") {
      const comment = typeof data.comment === "string" ? data.comment.trim() : "";
      if (!comment || typeof data.selector !== "string") return;
      setAnnotations(list => [
        ...list,
        {
          selector: data.selector as string,
          text: typeof data.text === "string" ? data.text : "",
          comment,
        },
      ]);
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

  const commitModifyDraft = useCallback(() => {
    const comment = modifyDraft.trim();
    if (!comment) return;
    setAnnotations(list => [...list, { selector: "", text: "", comment }]);
    setModifyDraft("");
  }, [modifyDraft]);

  const createApp = useCallback(async () => {
    setCreateError(null);
    try {
      let workspaceId = state?.workspaceId;
      if (workspaceId === undefined) {
        // Older hosts only identify the shared root in the workspace catalogue.
        // Never guess from its display name or reuse an individual app's thread.
        const roots = workspaces.filter(row => row.description === "FutureOS 应用"
          && /[\\/]apps[\\/]?$/.test(row.path));
        if (roots.length === 1) workspaceId = roots[0]?.id;
      }
      if (!workspaceId) {
        setCreateError(t("apps.workspaceUnavailable"));
        return;
      }
      if (!workspaces.some(row => row.id === workspaceId)) void refreshWorkspaces();
      await saveSessionDraft(desktopDraftKey(desktopId), {
        text: t("apps.createPrompt"),
        attachments: [],
      });
      await newConversationOn(desktopId, "workspace", workspaceId);
      onModifySent();
    }
    catch (caught) {
      setCreateError(caught instanceof Error ? caught.message : String(caught));
    }
  }, [desktopId, newConversationOn, onModifySent, refreshWorkspaces, state, t, workspaces]);

  const pinApp = useCallback(async (target: RemoteAppSummary) => {
    if (managingId) return;
    setManagingId(target.id);
    setManageError(null);
    try {
      await setAppPinned(target.id, !target.pinned);
      onReloadApps();
    }
    catch (caught) {
      setManageError(t("apps.manageFailed", {
        error: caught instanceof Error ? caught.message : String(caught),
      }));
    }
    finally {
      setManagingId(null);
    }
  }, [managingId, onReloadApps, setAppPinned, t]);

  const finishDrag = useCallback(async () => {
    const current = dragRef.current;
    dragRef.current = null;
    setDrag(null);
    if (!current || Math.abs(current.dy) < 4) return;
    const list = state?.apps ?? [];
    const target = list.find(app => app.id === current.id);
    if (!target) return;
    const index = moveTargetIndex(list, layoutsRef.current, target, current.dy);
    if (index === null) return;
    const from = list.filter(app => app.pinned === target.pinned)
      .findIndex(app => app.id === target.id);
    if (index === from) return;
    setManagingId(target.id);
    setManageError(null);
    try {
      await moveRemoteApp(target.id, target.pinned, index);
      onReloadApps();
    }
    catch (caught) {
      setManageError(t("apps.manageFailed", {
        error: caught instanceof Error ? caught.message : String(caught),
      }));
    }
    finally {
      setManagingId(null);
    }
  }, [moveRemoteApp, onReloadApps, state?.apps, t]);

  const sendModify = useCallback(async () => {
    if (!openApp || modifySending) return;
    const comment = modifyDraft.trim();
    const items: PendingAnnotation[] = comment
      ? [...annotations, { selector: "", text: "", comment }]
      : annotations;
    if (items.length === 0 && modifyAttachments.length === 0) return;
    const lines = [t("apps.modifyPromptTitle", { title: openApp.title || openApp.id, id: openApp.id })];
    items.forEach((item, index) => {
      lines.push("");
      if (item.selector) {
        const hint = item.text ? t("apps.modifyElementText", { text: item.text }) : "";
        lines.push(`${index + 1}. ${t("apps.modifyElementLine", { selector: item.selector, hint })}`);
      } else {
        lines.push(`${index + 1}. ${t("apps.modifyGeneralLine")}`);
      }
      lines.push(item.comment);
    });
    if (items.length === 0) lines.push("", t("apps.modifyImageOnly"));
    const prompt = lines.join("\n");
    const files = modifyAttachments;
    setModifySending(true);
    setModifyError(null);
    try {
      const target = await prepareAppModify(openApp.id);
      if (target.sessionId) await openSessionOnDesktop(desktopId, target.sessionId);
      else await newConversationOn(desktopId, "workspace", target.workspace.id);
      // Opening/creating the conversation updates the machine's model and
      // selection; let that render land so the send uses the conversation's
      // own model rather than this pane's previous closure.
      await new Promise<void>(resolve => setTimeout(resolve, 0));
      // The app's conversation may still be streaming when the edit is sent.
      // Hand the prompt to the session's queue (as the chat composer does)
      // rather than letting the host refuse it as `session_busy`: the edit
      // belongs in the conversation that holds the app's context, and it must
      // not race another run in the same app workspace.
      await remoteRef.current.sendMessage(
        prompt,
        files.length > 0 ? files : undefined,
        undefined,
        { busyPolicy: QUEUED_SEND_POLICY, appId: openApp.id },
      );
      setModifyOpen(false);
      resetModifyDrag();
      setAnnotations([]);
      setModifyDraft("");
      setModifyAttachments([]);
      setModifySending(false);
      onModifySent();
    } catch (caught) {
      setModifyError(t("apps.modifyFailed", {
        error: caught instanceof Error ? caught.message : String(caught),
      }));
      setModifySending(false);
    }
  }, [
    openApp, modifySending, modifyDraft, annotations, modifyAttachments, t, prepareAppModify,
    openSessionOnDesktop, desktopId, newConversationOn, onModifySent, resetModifyDrag,
  ]);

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
    const canSendModify = annotations.length > 0 || modifyDraft.trim().length > 0 || modifyAttachments.length > 0;
    return <KeyboardAvoidingView
      behavior={Platform.OS === "ios" ? "padding" : undefined}
      style={styles.frameArea}
    >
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
        {canEdit && !openError && (openApp.lite ? !building : bundle !== null)
          ? <Pressable
              accessibilityLabel={t("apps.modify")}
              accessibilityRole="button"
              accessibilityState={{ selected: modifyOpen }}
              hitSlop={8}
              onPress={() => {
                if (modifyOpen) closeModify();
                else {
                  resetModifyDrag();
                  setModifyOpen(true);
                }
              }}
              style={({ pressed }) => [
                styles.iconButton,
                modifyOpen && styles.activeButton,
                pressed && styles.pressed,
              ]}
            >
              <Pencil size={18} color={modifyOpen ? colors.accent : colors.ink} />
            </Pressable>
          : null}
        <Pressable
          accessibilityLabel={t("desktopSettings.appsReload")}
          accessibilityRole="button"
          hitSlop={8}
          onPress={() => {
            if (building) onReloadApps();
            else setBundleNonce(value => value + 1);
          }}
          style={({ pressed }) => [styles.iconButton, pressed && styles.pressed]}
        >
          <RefreshCw size={18} color={colors.ink} />
        </Pressable>
      </View>
      <View
        testID="apps-app-frame"
        onLayout={(event) => {
          frameHeightRef.current = event.nativeEvent.layout.height;
          clampModifyDrag();
        }}
        style={styles.frame}
      >
        {openError
          ? <View style={styles.center}>
              <TriangleAlert size={20} color={colors.danger} />
              <Text style={styles.errorTitle}>{t("desktopSettings.appsOpenFailed")}</Text>
              <Text style={styles.errorBody}>{openError}</Text>
              <Button compact label={t("common.retry")} onPress={() => setBundleNonce(value => value + 1)} variant="secondary" />
            </View>
          : null}
        {building
          ? <View testID="apps-app-building" style={styles.center}>
              <ActivityIndicator color={colors.accent} />
              <Text style={styles.errorTitle}>{t("desktopSettings.appsBuildingTitle")}</Text>
              <Text style={styles.errorBody}>{t("desktopSettings.appsBuildingBody")}</Text>
            </View>
          : null}
        {!openError && !building && !openApp.lite && (opening || !bundle)
          ? <View style={styles.center}>
              <ActivityIndicator color={colors.accent} />
              <Text style={styles.loadingText}>{t("desktopSettings.appsLoading")}</Text>
            </View>
          : null}
        {!openError && !building && openApp.lite
          ? <LiteAppView
              active
              app={openApp}
              loader={liteLoader}
              reloadNonce={bundleNonce}
            />
          : null}
        {!openError && !building && !openApp.lite && bundle && source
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
        {modifyOpen && !openError && (openApp.lite ? !building : bundle !== null)
          ? <View
              testID="apps-modify-panel"
              onLayout={(event) => {
                modifyPanelHeightRef.current = event.nativeEvent.layout.height;
                clampModifyDrag();
              }}
              style={[styles.modifyPanel, { transform: [{ translateY: modifyDragY }] }]}
              {...modifyPanResponder.panHandlers}
            >
              <View style={styles.modifyDragHandleRow}>
                <View style={styles.modifyDragHandle} />
              </View>
              <View style={styles.modifyHead}>
                <Text style={styles.modifyHint}>
                  {t(openApp.lite ? "apps.liteModifyHint" : "apps.annotateHint")}
                </Text>
                <Pressable
                  accessibilityLabel={t("apps.annotateClose")}
                  accessibilityRole="button"
                  hitSlop={8}
                  onPress={closeModify}
                  style={({ pressed }) => [styles.smallIconButton, pressed && styles.pressed]}
                >
                  <X size={16} color={colors.inkMuted} />
                </Pressable>
              </View>
              {!openApp.lite && annotations.length > 0
                ? <ScrollView style={styles.annotationList} nestedScrollEnabled>
                    {annotations.map((item, index) => (
                      <View key={`${item.selector}-${index}`} style={styles.annotationRow}>
                        <View style={styles.annotationText}>
                          <Text numberOfLines={1} style={styles.annotationSelector}>
                            {item.selector || t("apps.annotateGeneralLabel")}
                          </Text>
                          <Text style={styles.annotationComment}>{item.comment}</Text>
                        </View>
                        <Pressable
                          accessibilityLabel={t("apps.annotateRemove")}
                          accessibilityRole="button"
                          hitSlop={8}
                          onPress={() => setAnnotations(list => list.filter((_, at) => at !== index))}
                          style={({ pressed }) => [styles.smallIconButton, pressed && styles.pressed]}
                        >
                          <X size={14} color={colors.inkMuted} />
                        </Pressable>
                      </View>
                    ))}
                  </ScrollView>
                : null}
              {modifyAttachments.length > 0
                ? <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.attachmentRow}>
                    {modifyAttachments.map((item) => (
                      <View key={item.localUri} style={styles.attachmentThumb}>
                        <Image source={{ uri: item.localUri }} style={styles.attachmentImage} />
                        <Pressable
                          accessibilityLabel={t("apps.annotateRemoveAttachment")}
                          accessibilityRole="button"
                          hitSlop={6}
                          onPress={() => {
                            try { deleteTemporaryAttachment(item); } catch { /* best-effort cleanup */ }
                            setModifyAttachments(list => list.filter(current => current.localUri !== item.localUri));
                          }}
                          style={styles.attachmentRemove}
                        >
                          <X size={12} color={colors.surface} />
                        </Pressable>
                      </View>
                    ))}
                  </ScrollView>
                : null}
              {modifyError
                ? <Text accessibilityRole="alert" style={styles.modifyError}>{modifyError}</Text>
                : null}
              <TextInput
                accessibilityLabel={t(openApp.lite ? "apps.liteModifyPlaceholder" : "apps.annotatePlaceholderGeneral")}
                editable={!modifySending}
                multiline
                onChangeText={setModifyDraft}
                placeholder={t(openApp.lite ? "apps.liteModifyPlaceholder" : "apps.annotatePlaceholderGeneral")}
                placeholderTextColor={colors.inkMuted}
                style={styles.modifyInput}
                value={modifyDraft}
              />
              <View style={styles.modifyActions}>
                <Pressable
                  accessibilityLabel={t("apps.annotateAttach")}
                  accessibilityRole="button"
                  disabled={modifySending}
                  hitSlop={8}
                  onPress={picker.openAttachmentMenu}
                  style={({ pressed }) => [styles.attachButton, pressed && styles.pressed]}
                >
                  <ImagePlus size={20} color={colors.inkSoft} />
                </Pressable>
                {!openApp.lite
                  ? <Button
                      compact
                      disabled={!modifyDraft.trim() || modifySending}
                      label={t("apps.annotateAdd")}
                      onPress={commitModifyDraft}
                      variant="secondary"
                    />
                  : null}
                <View style={styles.modifySend}>
                  <Button
                    compact
                    disabled={!canSendModify || modifySending}
                    label={t("apps.annotateSend")}
                    loading={modifySending}
                    onPress={() => void sendModify()}
                  />
                </View>
              </View>
            </View>
          : null}
      </View>
      {picker.attachmentMenu}
      {picker.albumPicker}
    </KeyboardAvoidingView>;
  }

  return <>
    <ScrollView scrollEnabled={!drag} style={styles.list} contentContainerStyle={settingsStyles.content}>
      {loading
        ? <View style={styles.listLoading}>
            <ActivityIndicator color={colors.accent} />
            <Text style={styles.loadingText}>{t("apps.loadingApps")}</Text>
          </View>
        : null}
      {state?.offline && apps.length > 0
        ? <Text style={styles.offlineNote}>{t("apps.offlineCached")}</Text>
        : null}
      {error
        ? <View style={styles.errorBox}>
            <Text accessibilityRole="alert" style={settingsStyles.error}>{error}</Text>
            <Button compact label={t("common.retry")} onPress={onReloadApps} variant="secondary" />
          </View>
        : null}
      {!loading && !error && apps.length > 0
        ? <Pressable
            accessibilityLabel={t("apps.createAppCard")}
            accessibilityRole="button"
            onPress={() => void createApp()}
            style={({ pressed }) => [styles.createCard, pressed && styles.pressed]}
          >
            <View style={styles.createCardIcon}>
              <Plus size={18} color={colors.accent} />
            </View>
            <View style={styles.createCardText}>
              <Text style={styles.createCardTitle}>{t("apps.createAppCard")}</Text>
              <Text style={styles.createCardHint}>{t("apps.createAppHint")}</Text>
            </View>
          </Pressable>
        : null}
      {createError && !loading && !error
        ? <Text accessibilityRole="alert" style={settingsStyles.error}>{createError}</Text>
        : null}
      {!loading && !error && apps.length === 0
        ? <View style={styles.emptyApps}>
            <Text style={settingsStyles.description}>{t("desktopSettings.appsEmpty")}</Text>
            <View style={styles.emptyAppsAction}>
              <Button
                compact
                label={t("apps.createApp")}
                onPress={() => void createApp()}
                variant="secondary"
              />
            </View>
          </View>
        : null}
      {manageError
        ? <Text accessibilityRole="alert" style={settingsStyles.error}>{manageError}</Text>
        : null}
      {apps.map((app) => {
        const title = app.title || app.id;
        const dragging = drag?.id === app.id;
        return <Pressable
          key={app.id}
          accessibilityRole="button"
          accessibilityLabel={t("desktopSettings.appsOpenHint", { name: title })}
          onLayout={(event) => {
            const { y, height } = event.nativeEvent.layout;
            layoutsRef.current[app.id] = { y, height };
          }}
          onPress={() => {
            setOpenApp(app);
            onAppOpenChange(desktopId, true);
          }}
          style={({ pressed }) => [
            styles.card,
            pressed && styles.pressed,
            dragging && { zIndex: 2, opacity: 0.96, transform: [{ translateY: drag.dy }] },
          ]}
        >
          <View style={styles.cardText}>
            <View style={styles.cardTitleRow}>
              <Text numberOfLines={1} style={styles.cardTitle}>{title}</Text>
              {canEdit
                ? <Pressable
                    accessibilityLabel={t("apps.editAction", { title })}
                    accessibilityRole="button"
                    hitSlop={10}
                    onPress={(event) => {
                      event?.stopPropagation();
                      setEditing(app);
                    }}
                    style={({ pressed }) => [styles.cardEdit, pressed && styles.pressed]}
                  >
                    <Pencil size={13} color={colors.inkMuted} />
                  </Pressable>
                : null}
              {app.draft
                ? <Text style={styles.badge}>{t("desktopSettings.appsBuilding")}</Text>
                : app.status !== "ok"
                  ? <Text style={styles.badgeWarn}>{t("desktopSettings.appsBroken")}</Text>
                  : null}
            </View>
            {app.description
              ? <Text numberOfLines={2} style={settingsStyles.description}>{app.description}</Text>
              : null}
            {app.hasWidget === true && app.status === "ok" && !app.draft
              ? <AppWidgetCard state={widgets[app.id]} />
              : null}
          </View>
          <View style={styles.cardActions}>
            {canManage
              ? (
                  <>
                    <Pressable
                      accessibilityLabel={t(app.pinned ? "apps.unpinAction" : "apps.pinAction", { title })}
                      accessibilityRole="button"
                      accessibilityState={{ disabled: managingId === app.id, selected: app.pinned }}
                      disabled={managingId === app.id}
                      hitSlop={6}
                      onPress={(event) => {
                        event?.stopPropagation();
                        void pinApp(app);
                      }}
                      style={({ pressed }) => [styles.cardAction, pressed && styles.pressed]}
                    >
                      {app.pinned
                        ? <PinOff size={15} color={colors.accent} />
                        : <Pin size={15} color={colors.inkMuted} />}
                    </Pressable>
                    <View
                      accessible
                      accessibilityRole="button"
                      accessibilityLabel={t("apps.moveAction", { title })}
                      onStartShouldSetResponder={() => managingId !== app.id}
                      onMoveShouldSetResponder={() => managingId !== app.id}
                      onResponderTerminationRequest={() => false}
                      onResponderGrant={(event) => {
                        const startY = event.nativeEvent.pageY;
                        dragRef.current = { id: app.id, startY, dy: 0 };
                        setDrag({ id: app.id, dy: 0 });
                      }}
                      onResponderMove={(event) => {
                        const current = dragRef.current;
                        if (!current || current.id !== app.id) return;
                        const dy = event.nativeEvent.pageY - current.startY;
                        current.dy = dy;
                        setDrag({ id: app.id, dy });
                      }}
                      onResponderRelease={() => { void finishDrag(); }}
                      onResponderTerminate={() => {
                        dragRef.current = null;
                        setDrag(null);
                      }}
                      style={styles.cardAction}
                    >
                      <GripVertical size={17} color={colors.inkMuted} />
                    </View>
                  </>
                )
              : null}
            {app.actions && app.actions.length > 0 && app.status === "ok" && !app.draft
              ? (
                  <Pressable
                    accessibilityLabel={t("apps.runAction", { title })}
                    accessibilityRole="button"
                    hitSlop={6}
                    onPress={(event) => {
                      event?.stopPropagation();
                      setActionApp(app);
                    }}
                    style={({ pressed }) => [styles.cardAction, pressed && styles.pressed]}
                  >
                    <Play size={15} color={colors.inkMuted} />
                  </Pressable>
                )
              : null}
          </View>
        </Pressable>;
      })}
    </ScrollView>
    <ActionMenu
      title={actionApp ? actionApp.title || actionApp.id : ""}
      visible={actionApp !== null}
      onClose={() => setActionApp(null)}
      actions={(actionApp?.actions ?? []).map(action => ({
        label: action.title || action.id,
        icon: <Play size={18} color={colors.accent} />,
        onPress: () => {
          const app = actionApp;
          if (!app) return;
          setActionApp(null);
          const run = () => {
            void remote.callAppAction(app.id, action.id)
              .then(result => {
                const body = result.body.length > 1800 ? `${result.body.slice(0, 1800)}…` : result.body;
                Alert.alert(action.title || action.id, `HTTP ${result.status}${body ? `\n${body}` : ""}`);
              })
              .catch((caught: unknown) => {
                Alert.alert(action.title || action.id, caught instanceof Error ? caught.message : String(caught));
              });
          };
          if (action.method !== "GET" && action.method !== "HEAD") {
            Alert.alert(
              action.title || action.id,
              t("apps.confirmAction"),
              [{ text: t("common.cancel"), style: "cancel" }, { text: t("apps.confirmActionRun"), onPress: run }],
            );
          } else {
            run();
          }
        },
      }))}
    />
    {editing
      ? <AppMetaDialog
          app={editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            onReloadApps();
          }}
        />
      : null}
  </>;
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

  // Only desktops that currently have apps are picked for the reader. Empty
  // or disconnected desktops stay selectable in the dropdown, but when none
  // has an app the destination opens on a blank no-apps page instead of
  // auto-selecting a desktop (which used to show an empty/offline error).
  const desktopsWithApps = useMemo(
    () => eligible.filter(desktop => (appsByDesktop[desktop.desktopId]?.apps.length ?? 0) > 0),
    [appsByDesktop, eligible],
  );
  const preferredDesktopId = desktopsWithApps.find(desktop => desktop.desktopId === remote.activeDesktopId)?.desktopId
    ?? desktopsWithApps[0]?.desktopId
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
              accessibilityState={{ disabled: eligible.length === 0 }}
              disabled={eligible.length === 0}
              hitSlop={8}
              onPress={() => {
                if (selectedDesktop) refreshDesktop(selectedDesktop.desktopId);
                else for (const desktop of eligible) refreshDesktop(desktop.desktopId);
              }}
              style={({ pressed }) => [
                styles.iconButton,
                pressed && styles.pressed,
                eligible.length === 0 && styles.disabled,
              ]}
            >
              <RefreshCw size={19} color={colors.ink} />
            </Pressable>
          </View>
        : null}

      {!fullScreenApp && eligible.length > 0
        ? <View style={styles.deviceRow}>
            <Pressable
              accessibilityLabel={selectedDesktop
                ? `${t("apps.chooseDesktop")}: ${selectedName}`
                : t("apps.chooseDesktop")}
              accessibilityRole="button"
              accessibilityState={{ expanded: pickerOpen }}
              onPress={() => setPickerOpen(true)}
              style={({ pressed }) => [styles.deviceTrigger, pressed && styles.pressed]}
            >
              <PeerIconGlyph id={selectedDesktop?.icon} size={20} />
              <Text numberOfLines={1} style={[styles.deviceName, !selectedDesktop && styles.devicePlaceholder]}>
                {selectedDesktop ? selectedName : t("apps.chooseDesktop")}
              </Text>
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
              widgetReload={refreshVersions[selectedDesktop.desktopId] ?? 0}
              onReloadApps={() => refreshDesktop(selectedDesktop.desktopId)}
              onAppOpenChange={handleAppOpenChange}
              onModifySent={onBack}
            />
          </DesktopScope>
        : <View style={styles.statusArea}>
            {probing
              ? <>
                  <ActivityIndicator color={colors.accent} />
                  <Text style={styles.loadingText}>{t("apps.lookingForApps")}</Text>
                </>
              : <Text style={[styles.emptyText, styles.statusText]}>
                  {eligible.length > 0 ? t("apps.noAppsAnywhere") : t("apps.noDesktopApps")}
                </Text>}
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
  devicePlaceholder: { color: theme.colors.inkMuted, fontWeight: "500" },
  list: { flex: 1 },
  createCard: {
    minHeight: layout.touchTarget,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.md,
    padding: spacing.md,
    borderWidth: 1,
    borderStyle: "dashed",
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surfaceSubtle,
    marginBottom: spacing.sm,
  },
  createCardIcon: {
    width: 36,
    height: 36,
    borderRadius: radius.md,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: theme.colors.accentSoft,
  },
  createCardText: { flex: 1, minWidth: 0, gap: 2 },
  createCardTitle: {
    color: theme.colors.ink,
    fontSize: theme.font(15),
    fontWeight: "600",
  },
  createCardHint: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    lineHeight: theme.leading(17),
  },
  emptyApps: { gap: spacing.sm },
  emptyAppsAction: { flexDirection: "row" },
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
    minWidth: 0,
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
    minHeight: layout.touchTarget,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
  },
  cardEdit: {
    width: 28,
    height: 28,
    borderRadius: radius.md,
    alignItems: "center",
    justifyContent: "center",
    flexShrink: 0,
  },
  cardActions: {
    flexDirection: "row",
    alignItems: "center",
    flexShrink: 0,
  },
  cardAction: {
    width: 32,
    height: 36,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: radius.md,
  },
  cardText: { flex: 1, minWidth: 0, gap: spacing.xs },
  cardTitleRow: { flexDirection: "row", alignItems: "center", gap: spacing.sm },
  cardTitle: {
    flexShrink: 1,
    minWidth: 0,
    color: theme.colors.ink,
    fontSize: theme.font(15),
    fontWeight: "600",
  },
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
  activeButton: { backgroundColor: theme.colors.accentSoft },
  smallIconButton: {
    width: 32,
    height: 32,
    borderRadius: radius.md,
    alignItems: "center",
    justifyContent: "center",
  },
  modifyPanel: {
    position: "absolute",
    left: spacing.sm,
    right: spacing.sm,
    bottom: spacing.sm,
    gap: spacing.sm,
    padding: spacing.md,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
    shadowColor: "#000",
    shadowOpacity: 0.2,
    shadowRadius: 12,
    shadowOffset: { width: 0, height: 4 },
    elevation: 6,
  },
  modifyDragHandleRow: { alignItems: "center", marginTop: -spacing.xs, marginBottom: -spacing.xs },
  modifyDragHandle: {
    width: 36,
    height: 4,
    borderRadius: 2,
    backgroundColor: theme.colors.line,
  },
  modifyHead: { flexDirection: "row", alignItems: "flex-start", gap: spacing.sm },
  modifyHint: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkMuted,
    fontSize: theme.font(11),
    lineHeight: theme.leading(16),
  },
  annotationList: { maxHeight: 96 },
  annotationRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingVertical: spacing.xs,
    paddingHorizontal: spacing.sm,
    borderWidth: 1,
    borderColor: theme.colors.lineSoft,
    borderRadius: radius.md,
    backgroundColor: theme.colors.surfaceSubtle,
    marginBottom: spacing.xs,
  },
  annotationText: { flex: 1, minWidth: 0 },
  annotationSelector: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(11),
    fontWeight: "600",
  },
  annotationComment: { color: theme.colors.inkMuted, fontSize: theme.font(12) },
  attachmentRow: { gap: spacing.sm },
  attachmentThumb: {
    width: 48,
    height: 48,
    borderRadius: radius.md,
    overflow: "hidden",
    borderWidth: 1,
    borderColor: theme.colors.lineSoft,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  attachmentImage: { width: "100%", height: "100%" },
  attachmentRemove: {
    position: "absolute",
    top: 2,
    right: 2,
    width: 18,
    height: 18,
    borderRadius: 9,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: "rgba(0, 0, 0, 0.65)",
  },
  modifyInput: {
    minHeight: 44,
    maxHeight: 100,
    paddingHorizontal: spacing.sm,
    paddingVertical: spacing.xs,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.md,
    color: theme.colors.ink,
    fontSize: theme.font(13),
    textAlignVertical: "top",
  },
  modifyActions: { flexDirection: "row", alignItems: "center", gap: spacing.sm },
  attachButton: {
    width: layout.touchTarget,
    height: layout.touchTarget,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: radius.md,
  },
  modifySend: { flex: 1, minWidth: 0 },
  modifyError: { color: theme.colors.danger, fontSize: theme.font(12) },
  dialogTitle: { color: theme.colors.inkStrong, fontSize: theme.font(20), fontWeight: "700" },
  dialogField: { gap: spacing.xs },
  dialogLabel: { color: theme.colors.inkSoft, fontSize: theme.font(13), fontWeight: "600" },
  dialogInput: {
    minHeight: 48,
    paddingHorizontal: spacing.md,
    paddingVertical: spacing.sm,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.md,
    color: theme.colors.ink,
    fontSize: theme.font(15),
  },
  dialogDescription: { minHeight: 84, textAlignVertical: "top" },
  dialogActions: { flexDirection: "row", gap: spacing.md },
  dialogAction: { flex: 1, minWidth: 0 },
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
  offlineNote: {
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    paddingHorizontal: layout.gutter,
    paddingBottom: spacing.xs,
  },
}));
