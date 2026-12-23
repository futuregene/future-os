import type { MessageAttachment } from "@future-os/thread-projection";
import type { ReactNode, PointerEvent as ReactPointerEvent } from "react";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import type { PendingAppAction } from "./AppActionConfirmDialog";
import type { AppDiagnosticsAdapter } from "./AppDiagnosticsDialog";
import type { AppFrameHandle } from "./AppFrame";
import type { AppActionCallResult, AppsSnapshot, AppSummary } from "./appsClient";
import type { KeptAliveFrames } from "./keptAlive";
import type { AppWidgetMap, AppWidgetOptions } from "./useAppWidgets";
import type { WidgetSize } from "./widgetLayout";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Activity, ChevronLeft, CircleHelp, GripVertical, Monitor, Pencil, Pin, PinOff, Plus, Puzzle, RefreshCw, Search, Trash2, TriangleAlert } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { TextInput } from "../../components/ui/TextInput";
import { cn } from "../../lib/cn";
import { noteModule } from "../../lib/telemetry";
import { useCommand } from "../keyboard/commands";
import { useShortcutScope } from "../keyboard/scopes";
import {
  callRemoteAppAction,
  deleteRemoteApp,
  getRemoteAppStatus,
  listRemoteWidgetSummaries,
  moveRemoteApp,
  setRemoteAppPinned,
  takeoverRemotePeer,
  updateRemoteAppMeta,
} from "../remote-peer/remotePeerClient";
import { actionNeedsConfirmation } from "./appActionConfirm";
import { AppActionConfirmDialog } from "./AppActionConfirmDialog";
import { AppActionResultDialog } from "./AppActionResultDialog";
import { AppDiagnosticsDialog } from "./AppDiagnosticsDialog";
import { AppFrame } from "./AppFrame";
import { APP_ICONS, appIconKey } from "./appIcons";
import { appMemoryStatus, appWidgetSummaries, callAppAction, matchApps, moveApp, orderApps, removeApp, setAppPinned, updateAppMeta } from "./appsClient";
import { AppsGuide } from "./AppsGuide";
import { APPS_LIST_GUIDE_KEY, hasSeenGuide, markGuideSeen } from "./appsGuideState";
import { AppWidgetCard } from "./AppWidgetCard";
import { activateKeptAlive, forgetKeptAlive, keptAliveLimit, keptAliveSuspendMs, readKeptAliveEnvironment, underMemoryPressure } from "./keptAlive";
import { LiteAppFrame } from "./LiteAppFrame";
import { RemoteAppFrame } from "./RemoteAppFrame";
import { fetchRemoteApps } from "./remoteAppsCache";
import { useAppWidgets } from "./useAppWidgets";
import { cycleWidgetSize, loadWidgetSizes, saveWidgetSizes, widgetSizeClass } from "./widgetLayout";

const NO_KEPT_ALIVE_LIMIT = Number.POSITIVE_INFINITY;

/** Absent snapshot: the same empty list every render. */
const NO_APPS: AppSummary[] = [];
/** Cards rendered per section before "show more"; keeps 1,000-app lists responsive. */
const CARD_RENDER_WINDOW = 48;

type DropTarget
  = | { kind: "card"; id: string; pinned: boolean }
    | { kind: "end"; pinned: boolean };

/** One card's box at the moment the drag began, before any preview moved it. */
interface DragCardRect {
  id: string;
  pinned: boolean;
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/**
 * Where everything sat when the card was picked up. Drop targets are resolved
 * against this frozen layout, never against the animated preview: hit-testing
 * the live DOM let the cards sliding away from the pointer change the target,
 * which moved them again — a feedback loop that made the list jitter.
 */
interface DragLayout {
  cards: DragCardRect[];
  scrollTop: number;
}

function captureDragLayout(root: HTMLElement): DragLayout {
  const cards: DragCardRect[] = [];
  for (const el of Array.from(root.querySelectorAll<HTMLElement>("[data-app-card-id]"))) {
    const rect = el.getBoundingClientRect();
    cards.push({
      id: el.getAttribute("data-app-card-id") ?? "",
      pinned: el.closest("[data-pinned-section]")?.getAttribute("data-pinned-section") === "true",
      left: rect.left,
      right: rect.right,
      top: rect.top,
      bottom: rect.bottom,
    });
  }
  return { cards, scrollTop: root.scrollTop };
}

/** Inline name/description edit of one card in the list. */
interface AppEditState {
  id: string;
  title: string;
  description: string;
  busy: boolean;
  error: string | null;
}

/**
 * Places the lifted card under the pointer, centred, a touch larger and leaning
 * with the drag direction so it reads as picked up rather than as a clipped copy.
 */
function ghostTransform(x: number, y: number, tilt: number): string {
  return `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0) translate(-50%, -50%) rotate(${tilt.toFixed(2)}deg) scale(1.04)`;
}

/**
 * Whether the apps view was left on the list or on one app, kept across
 * section switches and reloads. An empty value means the list.
 */
const OPEN_APP_KEY = "future.apps.openId";
function readStoredOpenId(): string | null {
  try {
    return window.localStorage.getItem(OPEN_APP_KEY) || null;
  }
  catch {
    return null;
  }
}

function writeStoredOpenId(id: string | null) {
  try {
    if (id)
      window.localStorage.setItem(OPEN_APP_KEY, id);
    else
      window.localStorage.removeItem(OPEN_APP_KEY);
  }
  catch {
    // Storage unavailable: the view simply forgets between visits.
  }
}

interface AppsViewProps {
  /** False while another section covers the apps view (it stays mounted hidden). */
  active?: boolean;
  snapshot: AppsSnapshot | null;
  loading: boolean;
  error: string | null;
  leftPanelExpanded: boolean;
  onCreateApp: () => void;
  /** Start a new app conversation on a paired desktop. */
  onCreateAppOnRemote?: (desktopId: string) => void;
  onSendModify: (appId: string, prompt: string, attachments?: MessageAttachment[]) => void | Promise<void>;
  onReload: () => void;
  onToggleLeftPanel: () => void;
  /**
   * An app the shell asks this view to open (the command palette's app rows).
   * `desktopId` names the paired desktop holding it; absent or `"local"` means
   * this computer. `nonce` makes the same app requestable again without
   * remounting the view, and the object is stable in the shell so
   * `memo(AppsView)` still holds.
   */
  openRequest?: { desktopId?: string; id: string; nonce: number } | null;
  /** Paired desktops; hosts advertising `apps_v1` are offered in the switcher. */
  remotePeers: RemotePeer[];
}

/**
 * The app list: search, pin, reorder, open.
 *
 * Opening happens in place rather than in a route: a app is a place you step
 * into and step back out of, and the list behind it keeps its query and scroll
 * position. `openId` therefore survives a reload of the frame, which is what
 * "reload this app" means to the person using it.
 *
 * Opened apps stay mounted (hidden) in the same view — the three most recent
 * ones — so stepping back to the list, switching to another app, or leaving
 * for another section and returning restores each app's page exactly as it
 * was: scroll, inputs, canvas, running work. The iframe is never moved or
 * remounted, because moving it would reload the page. Only the reload button or
 * opening a fourth app drops an old document; a theme switch updates the live
 * page in place and a hidden app is told to pause its polling.
 *
 * Cards are reordered (and pinned/unpinned) by dragging: the group a card is
 * dropped into decides its pin state, and the insertion point inside that
 * group is persisted as one order. Dragging is disabled while a search narrows
 * the list, because "before which of the hidden cards" has no answer.
 */
function AppsViewInner({
  active = true,
  snapshot,
  loading,
  error,
  leftPanelExpanded,
  onCreateApp,
  onCreateAppOnRemote,
  onSendModify,
  onReload,
  onToggleLeftPanel,
  openRequest = null,
  remotePeers,
}: AppsViewProps) {
  const { t } = useTranslation("apps");
  useEffect(() => {
    if (active)
      noteModule("apps");
  }, [active]);
  const [query, setQuery] = useState("");
  /** Card ids currently near the viewport; null means no IntersectionObserver support. */
  const [viewportIds, setViewportIds] = useState<Set<string> | null>(null);
  const capablePeers = useMemo(
    () => remotePeers.filter(peer => peer.features.includes("apps_v1")),
    [remotePeers],
  );
  const [desktopId, setDesktopId] = useState<string>("local");
  const remotePeer = desktopId !== "local"
    ? capablePeers.find(peer => peer.desktopId === desktopId)
    : undefined;
  const remoteTarget = remotePeer?.desktopId ?? null;
  // A standby host refuses app commands with `superseded` until this client
  // takes control. Opening the apps page is an explicit request to use that
  // desktop, so take control before asking it for its list.
  const remoteStandby = remotePeer?.control === "standby";
  const [remoteSnapshot, setRemoteSnapshot] = useState<AppsSnapshot | null>(null);
  /** The desktop `remoteSnapshot` belongs to, so a switch cannot read a stale list. */
  const [remoteSnapshotFor, setRemoteSnapshotFor] = useState<string | null>(null);
  const [remoteLoading, setRemoteLoading] = useState(false);
  const [remoteError, setRemoteError] = useState<string | null>(null);
  const [remoteOpenId, setRemoteOpenId] = useState<string | null>(null);
  const [remoteNonce, setRemoteNonce] = useState(0);
  const [selectedRemoteId, setSelectedRemoteId] = useState<string | null>(null);
  const [openId, setOpenId] = useState<string | null>(() => readStoredOpenId());
  /** App frames kept alive (cap 3): mount order for rendering, LRU order for eviction. */
  const [kept, setKept] = useState<KeptAliveFrames>(() => {
    const stored = readStoredOpenId();
    return stored ? { mounted: [stored], recent: [stored] } : { mounted: [], recent: [] };
  });
  const frameHandlesRef = useRef(new Map<string, AppFrameHandle>());
  const releasingRef = useRef(new Set<string>());
  const unreleasableRef = useRef(new Set<string>());
  const releaseKeepRef = useRef<string | null>(null);
  const [fullscreen, setFullscreen] = useState(false);
  /** Whether we put the window into native fullscreen (so leaving only undoes ours). */
  const enteredNativeRef = useRef(false);
  const [widgetSizes, setWidgetSizes] = useState<Record<string, WidgetSize>>(() => loadWidgetSizes());
  const [widgetActionResult, setWidgetActionResult] = useState<AppActionCallResult | null>(null);
  const [pendingWidgetAction, setPendingWidgetAction] = useState<PendingAppAction | null>(null);
  const [pinBusy, setPinBusy] = useState<string | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  /** The app whose delete confirmation is open. */
  const [deleteTarget, setDeleteTarget] = useState<AppSummary | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  /** The card whose name/description form is open in the list. */
  const [edit, setEdit] = useState<AppEditState | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const viewRef = useRef<HTMLElement | null>(null);
  const [listGuideOpen, setListGuideOpen] = useState(false);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  // Pointer position at the moment the card was picked up; the floating card
  // is positioned imperatively after that so moves do not re-render.
  const [dragOrigin, setDragOrigin] = useState<{ x: number; y: number } | null>(null);
  const dragGhostRef = useRef<HTMLDivElement | null>(null);
  /** The scrolling list, for reading its scroll offset and capturing drag geometry. */
  const listScrollRef = useRef<HTMLDivElement | null>(null);
  const dragLayoutRef = useRef<DragLayout | null>(null);
  /** Which card the keyboard acts on while the list is on screen. */
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null);
  const dropTargetRef = useRef<DropTarget | null>(null);
  const dragRef = useRef<{ id: string; startX: number; startY: number; active: boolean; lastX: number; lastY: number; tilt: number } | null>(null);
  const dragTeardownRef = useRef<(() => void) | null>(null);
  /** A release that ended a drag must not also press the card it started on. */
  const suppressClickRef = useRef(false);

  // Capture the layout once the drag is on screen: by then the pinned drop
  // zone exists if it had to appear, and no preview has moved a card yet.
  useLayoutEffect(() => {
    if (!dragId) {
      dragLayoutRef.current = null;
      return;
    }
    const root = listScrollRef.current;
    dragLayoutRef.current = root ? captureDragLayout(root) : null;
  }, [dragId]);

  const changeFullscreen = useCallback((next: boolean) => {
    setFullscreen((current) => {
      if (current === next)
        return current;
      if (next) {
        // Best effort: the app's own full-window page is what the button
        // promises. A window already in native fullscreen stays as it is.
        const win = getCurrentWindow();
        void win
          .isFullscreen()
          .then((full) => {
            if (full)
              return;
            enteredNativeRef.current = true;
            return win.setFullscreen(true);
          })
          .catch(() => {});
      }
      else if (enteredNativeRef.current) {
        enteredNativeRef.current = false;
        void getCurrentWindow().setFullscreen(false).catch(() => {});
      }
      return next;
    });
  }, []);

  useEffect(() => () => {
    dragTeardownRef.current?.();
    document.body.style.userSelect = "";
    document.body.style.cursor = "";
    if (enteredNativeRef.current) {
      enteredNativeRef.current = false;
      void getCurrentWindow().setFullscreen(false).catch(() => {});
    }
  }, []);

  // A module constant, so an absent snapshot does not hand the memos a fresh
  // array on every render.
  const apps = useMemo(() => snapshot?.apps ?? NO_APPS, [snapshot]);
  const ordered = useMemo(() => orderApps(apps), [apps]);
  const visible = useMemo(() => matchApps(ordered, query), [ordered, query]);
  const open = openId ? apps.find(app => app.id === openId) : undefined;
  const remoteApps = useMemo(() => remoteSnapshot?.apps ?? NO_APPS, [remoteSnapshot]);
  const orderedRemote = useMemo(() => orderApps(remoteApps), [remoteApps]);
  const visibleRemote = useMemo(() => matchApps(orderedRemote, query), [orderedRemote, query]);
  const remoteOpen = remoteOpenId ? remoteApps.find(app => app.id === remoteOpenId) : undefined;
  // Whichever desktop the list is showing drives every shared list surface:
  // cards, selection, editing, drag state and empty state.
  const activeApps = remoteTarget ? remoteApps : apps;
  const activeOpen = remoteTarget ? remoteOpen : open;
  const visibleActive = remoteTarget ? visibleRemote : visible;
  // Operating-system memory pressure is sampled while any warm app frame is
  // mounted; browser-only hints are absent in WebKit and cannot see pressure
  // from the rest of the machine.
  const [osMemoryPressure, setOsMemoryPressure] = useState(false);
  const hasWarmFrames = kept.recent.length > 0;
  useEffect(() => {
    if (!hasWarmFrames) {
      setOsMemoryPressure(false);
      return;
    }
    let cancelled = false;
    const sample = () => {
      void appMemoryStatus()
        .then((status) => {
          if (!cancelled && typeof status?.underPressure === "boolean")
            setOsMemoryPressure(status.underPressure);
        })
        .catch(() => {});
    };
    sample();
    const timer = window.setInterval(sample, 10_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [hasWarmFrames]);

  const backendIdKey = useMemo(
    () => apps.filter(app => app.hasBackend).map(app => app.id).sort().join("\0"),
    [apps],
  );
  const backendIds = useMemo(
    () => new Set(backendIdKey ? backendIdKey.split("\0") : []),
    [backendIdKey],
  );
  const keptEnvironment = { ...readKeptAliveEnvironment(), osPressure: osMemoryPressure };
  const keptDeviceMemory = keptEnvironment.deviceMemory;
  // Keep only the pressure decision, not the continuously changing heap ratio:
  // Chromium updates `performance.memory` as the page allocates, and using the
  // raw ratio as an effect dependency would reset hidden-frame suspend timers
  // on every unrelated render (including the periodic list snapshot refresh).
  const keptPressure = underMemoryPressure(keptEnvironment);
  const keptLimit = keptAliveLimit({ deviceMemory: keptDeviceMemory, osPressure: keptPressure });
  const activeSelectedId = remoteTarget ? selectedRemoteId : selectedId;
  const setActiveSelectedId = remoteTarget ? setSelectedRemoteId : setSelectedId;
  const currentLoading = remoteTarget ? remoteLoading : loading;
  const currentError = remoteTarget ? remoteError : error;
  const canManageActive = !remoteTarget
    || (remotePeer?.features.includes("apps_manage_v1") ?? false);
  const canEditActive = !remoteTarget
    || (remotePeer?.features.includes("apps_edit_v1") ?? false);
  // Only healthy, finished apps that declare a widget are asked for, and only
  // while the list is actually on screen — for this computer and for the paired
  // desktop whose list is showing.
  const widgetIds = useMemo(
    () => (active && !activeOpen
      ? visibleActive
          .filter(app => app.hasWidget === true && app.status === "ok" && app.draft !== true
            && (viewportIds === null || viewportIds.has(app.id)))
          .map(app => app.id)
      : []),
    [active, activeOpen, viewportIds, visibleActive],
  );
  const widgetOptions = useMemo<AppWidgetOptions>(
    () => ({
      scope: remoteTarget ?? "local",
      fetch: remoteTarget
        ? (ids: string[]) => listRemoteWidgetSummaries(remoteTarget, ids)
        : appWidgetSummaries,
    }),
    [remoteTarget],
  );
  const widgetState = useAppWidgets(active && !activeOpen, active, widgetIds, widgetOptions);
  // Only widgets whose cards are near the scroll viewport poll their summaries.
  useEffect(() => {
    if (!active || activeOpen || typeof IntersectionObserver === "undefined") {
      setViewportIds(null);
      return;
    }
    const root = listScrollRef.current;
    if (!root) {
      setViewportIds(null);
      return;
    }
    setViewportIds(null);
    const observer = new IntersectionObserver((entries) => {
      setViewportIds((previous) => {
        const next = new Set(previous ?? []);
        for (const entry of entries) {
          const id = (entry.target as HTMLElement).getAttribute("data-app-card-id");
          if (!id)
            continue;
          if (entry.isIntersecting)
            next.add(id);
          else
            next.delete(id);
        }
        return next;
      });
    }, { root, rootMargin: "200px" });
    const observed = new WeakSet<HTMLElement>();
    const observeCard = (card: HTMLElement) => {
      if (observed.has(card))
        return;
      observed.add(card);
      observer.observe(card);
    };
    for (const card of Array.from(root.querySelectorAll<HTMLElement>("[data-app-card-id]")))
      observeCard(card);
    // "Show more" appends cards after this effect ran; observe the new ones too.
    const mutations = new MutationObserver(() => {
      for (const card of Array.from(root.querySelectorAll<HTMLElement>("[data-app-card-id]")))
        observeCard(card);
    });
    mutations.observe(root, { childList: true, subtree: true });
    return () => {
      mutations.disconnect();
      observer.disconnect();
    };
  }, [active, activeOpen, remoteTarget, visibleActive]);
  // Stable per desktop so opening the diagnostics dialog does not refetch on
  // every render; local uses the dialog's built-in `apps_status` adapter.
  const remoteDiagnosticsAdapter = useMemo<AppDiagnosticsAdapter | undefined>(
    () => remoteTarget
      ? { load: (ids?: string[]) => getRemoteAppStatus(remoteTarget, ids) }
      : undefined,
    [remoteTarget],
  );
  const diagnosticsRuntimeAvailable = remoteTarget
    ? (remoteSnapshot ? remoteSnapshot.runtime != null : undefined)
    : (snapshot ? snapshot.runtime != null : undefined);
  // An inline edit is dropped when its app disappears from the active
  // snapshot (deleted elsewhere) so the form can never target a missing card.
  useEffect(() => {
    if (edit && !activeApps.some(app => app.id === edit.id))
      setEdit(null);
  }, [edit, activeApps]);

  useEffect(() => {
    if (desktopId === "local")
      return;
    if (!capablePeers.some(peer => peer.desktopId === desktopId))
      setDesktopId("local");
  }, [desktopId, capablePeers]);

  useEffect(() => {
    setRemoteOpenId(null);
    setRemoteSnapshot(null);
    setRemoteSnapshotFor(null);
    setSelectedRemoteId(null);
    setRemoteError(null);
    setRemoteNonce(0);
    setDiagnosticsOpen(false);
  }, [remoteTarget]);

  const loadRemote = useCallback(async (force = false) => {
    if (!remoteTarget)
      return;
    setRemoteLoading(true);
    setRemoteError(null);
    try {
      if (remoteStandby)
        await takeoverRemotePeer(remoteTarget);
      // The palette and this page share the list cache: opening an app the
      // palette just listed reuses that read instead of asking the host again.
      const next = await fetchRemoteApps(remoteTarget, force);
      setRemoteSnapshot(next);
      setRemoteSnapshotFor(remoteTarget);
      setRemoteError(next.error ?? null);
    }
    catch (caught) {
      setRemoteSnapshotFor(remoteTarget);
      setRemoteError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setRemoteLoading(false);
    }
  }, [remoteTarget, remoteStandby]);

  useEffect(() => {
    if (!active || !remoteTarget)
      return;
    void loadRemote(remoteNonce > 0);
  }, [active, remoteTarget, remoteNonce, loadRemote]);

  // A draft app on the remote desktop flips its flag in the list snapshot once
  // the agent finishes it; keep that snapshot fresh while the placeholder shows.
  useEffect(() => {
    if (!active || !remoteTarget || remoteOpen?.draft !== true)
      return;
    const timer = window.setInterval(() => void loadRemote(true), 5000);
    return () => window.clearInterval(timer);
  }, [active, remoteTarget, remoteOpen?.draft, loadRemote]);

  useEffect(() => {
    if (!remoteTarget || !remoteSnapshot || !remoteOpenId)
      return;
    if (!remoteSnapshot.apps.some(app => app.id === remoteOpenId))
      setRemoteOpenId(null);
  }, [remoteTarget, remoteSnapshot, remoteOpenId]);

  useEffect(() => {
    if (!remoteTarget || remoteOpen || visibleRemote.length === 0) {
      if (remoteTarget && visibleRemote.length === 0 && selectedRemoteId !== null)
        setSelectedRemoteId(null);
      return;
    }
    if (!selectedRemoteId || !visibleRemote.some(app => app.id === selectedRemoteId))
      setSelectedRemoteId(visibleRemote[0]?.id ?? null);
  }, [remoteTarget, remoteOpen, selectedRemoteId, visibleRemote]);

  // A remembered app that was removed on disk falls back to the list instead
  // of leaving the view pointing at nothing.
  useEffect(() => {
    if (!snapshot || !openId)
      return;
    if (!snapshot.apps.some(app => app.id === openId)) {
      setOpenId(null);
      writeStoredOpenId(null);
      changeFullscreen(false);
    }
  }, [snapshot, openId, changeFullscreen]);

  // React to any shell request to open an app without re-rendering the
  // memoised view on unrelated shell state. Wait for the snapshot before acting
  // so a request made while the list was still loading is not dropped, and mark
  // the nonce as handled only once the app is known to exist.
  const lastOpenRequestRef = useRef<number | null>(null);
  const remoteRequestRefreshRef = useRef<number | null>(null);
  useEffect(() => {
    if (!openRequest || lastOpenRequestRef.current === openRequest.nonce)
      return;
    const requestDesktop = openRequest.desktopId ?? "local";
    if (requestDesktop === "local") {
      if (!snapshot?.apps.some(app => app.id === openRequest.id))
        return;
      lastOpenRequestRef.current = openRequest.nonce;
      setDesktopId("local");
      setSelectedId(openRequest.id);
      setOpenId(openRequest.id);
      writeStoredOpenId(openRequest.id);
      const requested = snapshot?.apps.find(app => app.id === openRequest.id);
      // A lite app is rendered natively and never takes a kept-alive slot.
      if (!requested?.lite)
        setKept(prev => activateKeptAlive(prev, openRequest.id, NO_KEPT_ALIVE_LIMIT));
      return;
    }
    // A remote request first switches the view to the host that owns the app;
    // that change starts `loadRemote`, and the snapshot's arrival opens the
    // frame. The local kept-alive frames and their LRU order are untouched.
    if (!capablePeers.some(peer => peer.desktopId === requestDesktop))
      return;
    if (desktopId !== requestDesktop) {
      // The switch itself fetches (or reuses) the target's list; remember that
      // this request already gets a fresh read so a missing app does not cause
      // a second immediate refresh.
      remoteRequestRefreshRef.current = openRequest.nonce;
      setDesktopId(requestDesktop);
      return;
    }
    if (remoteSnapshotFor !== requestDesktop)
      return;
    if (!remoteSnapshot?.apps.some(app => app.id === openRequest.id)) {
      // The page's list may be older than the palette's; one forced refresh
      // gives the requested app a chance to appear without looping on errors.
      if (remoteRequestRefreshRef.current !== openRequest.nonce) {
        remoteRequestRefreshRef.current = openRequest.nonce;
        void loadRemote(true);
      }
      return;
    }
    lastOpenRequestRef.current = openRequest.nonce;
    setSelectedRemoteId(openRequest.id);
    setRemoteOpenId(openRequest.id);
  }, [openRequest, snapshot, capablePeers, desktopId, remoteSnapshot, remoteSnapshotFor, loadRemote]);

  // Release hidden warm frames after a minute so an app opened earlier does
  // not hold its DOM and JS heap forever. Reopening it restores the state its
  // lifecycle helper saved; the visible frame is kept for instant switching.
  const visibleLocalFrame = !remoteTarget && open && !open.lite ? open.id : null;
  releaseKeepRef.current = active ? visibleLocalFrame : null;
  const releaseFrames = useCallback(async (ids: string[]) => {
    const pending = [...new Set(ids)].filter(id => !releasingRef.current.has(id));
    if (pending.length === 0)
      return;
    for (const id of pending) releasingRef.current.add(id);
    const outcomes = await Promise.all(pending.map(async (id) => {
      const handle = frameHandlesRef.current.get(id);
      let safe = false;
      try {
        safe = handle ? await handle.flushState() : false;
      }
      catch {
        safe = false;
      }
      return { id, safe };
    }));
    for (const { id, safe } of outcomes) {
      releasingRef.current.delete(id);
      if (safe)
        unreleasableRef.current.delete(id);
      else
        unreleasableRef.current.add(id);
    }
    const released = new Set(outcomes.filter(outcome => outcome.safe).map(outcome => outcome.id));
    if (released.size === 0)
      return;
    setKept((prev) => {
      const keepNow = releaseKeepRef.current;
      const removable = (id: string) => released.has(id) && id !== keepNow;
      if (!prev.mounted.some(removable) && !prev.recent.some(removable))
        return prev;
      return {
        mounted: prev.mounted.filter(id => !removable(id)),
        recent: prev.recent.filter(id => !removable(id)),
      };
    });
  }, []);

  useEffect(() => {
    if (visibleLocalFrame)
      unreleasableRef.current.delete(visibleLocalFrame);
  }, [visibleLocalFrame]);

  // Release hidden frames after each frame's own grace period only once the
  // page confirms its state is persisted. Backend apps get the shorter grace
  // period whether or not another app is open (the list view included); legacy
  // pages without the lifecycle SDK stay warm.
  useEffect(() => {
    const keep = active ? visibleLocalFrame : null;
    const hidden = kept.recent.filter(id => id !== keep
      && !unreleasableRef.current.has(id)
      && !releasingRef.current.has(id));
    if (hidden.length === 0)
      return;
    // One timer per hidden app so each keeps its own backend/plain grace period.
    // eslint-disable-next-line react/web-api-no-leaked-timeout
    const timers = hidden.map(id => window.setTimeout(
      () => void releaseFrames([id]),
      keptAliveSuspendMs({
        deviceMemory: keptDeviceMemory,
        osPressure: keptPressure,
        hasBackend: backendIds.has(id),
      }),
    ));
    return () => timers.forEach(timer => window.clearTimeout(timer));
  }, [
    active,
    backendIds,
    kept.recent,
    keptDeviceMemory,
    keptPressure,
    releaseFrames,
    visibleLocalFrame,
  ]);

  // Keep the warm pool bounded, but only evict a page that acknowledged its
  // flush. More than `keptLimit` mounted pages are allowed while waiting.
  useEffect(() => {
    const excess = kept.recent.slice(0, Math.max(0, kept.recent.length - keptLimit));
    const candidates = excess.filter(id => id !== visibleLocalFrame
      && !unreleasableRef.current.has(id)
      && !releasingRef.current.has(id));
    if (candidates.length > 0)
      void releaseFrames(candidates);
  }, [kept.recent, keptLimit, visibleLocalFrame, releaseFrames]);
  // If the section was suspended while this app stayed open, returning to
  // the section mounts it again (the lifecycle helper restores saved state).
  useEffect(() => {
    if (!active || !visibleLocalFrame)
      return;
    setKept(prev => activateKeptAlive(prev, visibleLocalFrame, NO_KEPT_ALIVE_LIMIT));
  }, [active, visibleLocalFrame]);

  // Frames of removed apps (and lite apps, which have no iframe) go away
  // with their cards.
  useEffect(() => {
    if (!snapshot)
      return;
    const ids = new Set(snapshot.apps.filter(app => !app.lite).map(app => app.id));
    setKept(prev => forgetKeptAlive(prev, ids));
  }, [snapshot]);

  // The bare keys (arrows, Enter, Esc, f) are the app page's while this
  // section is on screen; every other section keeps its global meaning.
  useShortcutScope("appView", active);

  // Keep the selection on a card that exists, falling back to the first one.
  useEffect(() => {
    if (open)
      return;
    if (visible.length === 0) {
      if (selectedId !== null)
        setSelectedId(null);
      return;
    }
    const first = visible[0];
    if (first && (!selectedId || !visible.some(app => app.id === selectedId)))
      setSelectedId(first.id);
  }, [open, selectedId, visible]);

  useEffect(() => {
    if (open || !selectedId)
      return;
    const card = containerCard(selectedId);
    card?.scrollIntoView?.({ block: "nearest" });
  }, [open, selectedId]);

  function containerCard(id: string): HTMLElement | null {
    return document.querySelector<HTMLElement>(`[data-app-card-id="${id}"]`);
  }

  function selectBy(delta: number) {
    if (visible.length === 0)
      return;
    const current = selectedId ? visible.findIndex(app => app.id === selectedId) : -1;
    const next = current < 0
      ? (delta > 0 ? 0 : visible.length - 1)
      : (current + delta + visible.length) % visible.length;
    const chosen = visible[next];
    if (chosen)
      setSelectedId(chosen.id);
  }

  function switchOpenApp(delta: number) {
    if (!open || ordered.length === 0)
      return;
    const current = ordered.findIndex(app => app.id === open.id);
    const next = (current + delta + ordered.length) % ordered.length;
    const chosen = ordered[next];
    if (chosen)
      openApp(chosen.id);
  }

  function selectRemoteBy(delta: number) {
    if (visibleRemote.length === 0)
      return;
    const current = selectedRemoteId ? visibleRemote.findIndex(app => app.id === selectedRemoteId) : -1;
    const next = current < 0
      ? (delta > 0 ? 0 : visibleRemote.length - 1)
      : (current + delta + visibleRemote.length) % visibleRemote.length;
    const chosen = visibleRemote[next];
    if (chosen)
      setSelectedRemoteId(chosen.id);
  }

  function switchRemoteOpenApp(delta: number) {
    if (!remoteOpen || orderedRemote.length === 0)
      return;
    const current = orderedRemote.findIndex(app => app.id === remoteOpen.id);
    const next = (current + delta + orderedRemote.length) % orderedRemote.length;
    const chosen = orderedRemote[next];
    if (chosen)
      openRemoteApp(chosen.id);
  }

  function openRemoteApp(id: string) {
    setSelectedRemoteId(id);
    setRemoteOpenId(id);
  }

  function chooseDesktop(next: string) {
    setDesktopId(next);
    setRemoteOpenId(null);
    setRemoteSnapshot(null);
    setRemoteSnapshotFor(null);
    setRemoteError(null);
    setEdit(null);
    setDeleteTarget(null);
    setPinError(null);
    setQuery("");
    // Leaving an app page: fullscreen belongs to the page that was open.
    setFullscreen(false);
  }

  useCommand("apps.next", () => {
    if (remoteTarget) {
      if (remoteOpen)
        switchRemoteOpenApp(1);
      else
        selectRemoteBy(1);
      return;
    }
    if (open)
      switchOpenApp(1);
    else
      selectBy(1);
  }, active);
  useCommand("apps.previous", () => {
    if (remoteTarget) {
      if (remoteOpen)
        switchRemoteOpenApp(-1);
      else
        selectRemoteBy(-1);
      return;
    }
    if (open)
      switchOpenApp(-1);
    else
      selectBy(-1);
  }, active);
  useCommand("apps.open", () => {
    if (remoteTarget) {
      if (remoteOpen)
        return;
      const target = visibleRemote.find(app => app.id === selectedRemoteId) ?? visibleRemote[0];
      if (target)
        openRemoteApp(target.id);
      return;
    }
    if (open)
      return;
    const target = visible.find(app => app.id === selectedId) ?? visible[0];
    if (target)
      openApp(target.id);
  }, !(remoteTarget ? remoteOpen : open) && active);

  const pinned = visibleActive.filter(app => app.pinned);
  const rest = visibleActive.filter(app => !app.pinned);
  const searching = query.trim().length > 0;
  const canDrag = !searching && canManageActive;
  const dragging = dragId !== null;
  const dragApp = dragId ? activeApps.find(app => app.id === dragId) : undefined;

  async function togglePin(app: AppSummary) {
    if (remoteTarget && !canManageActive)
      return;
    setPinBusy(app.id);
    setPinError(null);
    try {
      if (remoteTarget)
        await setRemoteAppPinned(remoteTarget, app.id, !app.pinned);
      else
        await setAppPinned(app.id, !app.pinned);
      if (remoteTarget)
        await loadRemote(true);
      else
        onReload();
    }
    catch (caught) {
      setPinError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setPinBusy(null);
    }
  }

  function beginEdit(app: AppSummary) {
    setEdit({
      id: app.id,
      title: app.title,
      description: app.description ?? "",
      busy: false,
      error: null,
    });
  }

  function cancelEdit() {
    setEdit(current => (current?.busy ? current : null));
  }

  function changeEdit(field: "title" | "description", value: string) {
    setEdit(current => (current ? { ...current, [field]: value, error: null } : current));
  }

  async function saveEdit() {
    if (!edit || edit.busy)
      return;
    const title = edit.title.trim();
    if (!title) {
      setEdit({ ...edit, error: t("edit.titleRequired") });
      return;
    }
    const description = edit.description.trim();
    const id = edit.id;
    setEdit({ ...edit, busy: true, error: null });
    try {
      if (remoteTarget)
        await updateRemoteAppMeta(remoteTarget, id, { title, description: description || null });
      else
        await updateAppMeta(id, title, description || null);
      setEdit(current => (current && current.id === id ? null : current));
      if (remoteTarget)
        await loadRemote(true);
      else
        onReload();
    }
    catch (caught) {
      setEdit(current => (current && current.id === id
        ? { ...current, busy: false, error: caught instanceof Error ? caught.message : String(caught) }
        : current));
    }
  }

  async function confirmDelete() {
    if (!deleteTarget)
      return;
    setDeleteBusy(true);
    setDeleteError(null);
    try {
      if (remoteTarget) {
        await deleteRemoteApp(remoteTarget, deleteTarget.id);
        if (remoteOpenId === deleteTarget.id)
          setRemoteOpenId(null);
        if (selectedRemoteId === deleteTarget.id)
          setSelectedRemoteId(null);
        setDeleteTarget(null);
        await loadRemote(true);
      }
      else {
        await removeApp(deleteTarget.id);
        if (openId === deleteTarget.id) {
          setOpenId(null);
          writeStoredOpenId(null);
        }
        setDeleteTarget(null);
        onReload();
      }
    }
    catch (caught) {
      setDeleteError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setDeleteBusy(false);
    }
  }

  async function commitMove(id: string, pinnedTarget: boolean, index: number) {
    if (remoteTarget && !canManageActive)
      return;
    setPinBusy(id);
    setPinError(null);
    try {
      if (remoteTarget)
        await moveRemoteApp(remoteTarget, id, pinnedTarget, index);
      else
        await moveApp(id, pinnedTarget, index);
      if (remoteTarget)
        await loadRemote(true);
      else
        onReload();
    }
    catch (caught) {
      setPinError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setPinBusy(null);
      setDragId(null);
      setDropTarget(null);
    }
  }

  function applyDropTarget(next: DropTarget | null) {
    dropTargetRef.current = next;
    setDropTarget((current) => {
      if (current === next) {
        return current;
      }
      if (current && next && current.kind === next.kind) {
        if (current.kind === "card" && next.kind === "card"
          && current.id === next.id && current.pinned === next.pinned) {
          return current;
        }
        if (current.kind === "end" && next.kind === "end" && current.pinned === next.pinned)
          return current;
      }
      return next;
    });
  }

  function commitDrop(id: string, target: DropTarget) {
    if (target.kind === "card") {
      const targetApp = activeApps.find(app => app.id === target.id);
      if (!targetApp)
        return;
      // Dropping on a card always places the dragged card before it. Appending
      // to the end is the trailing drop slot's job.
      const group = (targetApp.pinned ? pinned : rest).filter(entry => entry.id !== id);
      let index = group.findIndex(entry => entry.id === targetApp.id);
      if (index < 0)
        index = group.length;
      void commitMove(id, targetApp.pinned, index);
      return;
    }
    const group = (target.pinned ? pinned : rest).filter(entry => entry.id !== id);
    void commitMove(id, target.pinned, group.length);
  }

  /**
   * What sits under the pointer, in the shape the move command wants.
   * `overSelf` means the pointer is still on the dragged card: keep the last
   * target rather than flickering off while the pointer crosses its own box.
   */
  function dropTargetAt(clientX: number, clientY: number): { target: DropTarget | null; overSelf: boolean } {
    const layout = dragLayoutRef.current;
    if (!layout)
      return { target: null, overSelf: false };
    const scrollDelta = listScrollRef.current ? listScrollRef.current.scrollTop - layout.scrollTop : 0;
    const y = clientY + scrollDelta;
    const dragIdNow = dragRef.current?.id;
    const dragged = layout.cards.find(item => item.id === dragIdNow);
    if (dragged && clientX >= dragged.left && clientX <= dragged.right && y >= dragged.top && y <= dragged.bottom)
      return { target: null, overSelf: true };
    const card = layout.cards.find(item =>
      item.id !== dragIdNow
      && clientX >= item.left && clientX <= item.right
      && y >= item.top && y <= item.bottom,
    );
    if (card)
      return { target: { kind: "card", id: card.id, pinned: card.pinned }, overSelf: false };
    // The trailing slot after the last card of each group is the only way to
    // drop at the end; it is read live because the preview can change how many
    // cards sit in front of it, and it never changes while it is the target
    // (the preview does not reorder for an end drop).
    const root = listScrollRef.current;
    if (root) {
      for (const element of Array.from(root.querySelectorAll<HTMLElement>("[data-drop-end]"))) {
        const rect = element.getBoundingClientRect();
        if (clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom)
          return { target: { kind: "end", pinned: element.getAttribute("data-drop-end") === "true" }, overSelf: false };
      }
    }
    return { target: null, overSelf: false };
  }

  /**
   * Pointer-driven reordering. HTML5 drag-and-drop does not start reliably
   * from a card whose content is a button inside a WebView, so pressing and
   * holding the card itself starts a drag after a small movement threshold; the
   * card under the pointer (or the group around it) is computed from hit
   * testing on every move, and releasing commits the move.
   */
  function startDrag(event: ReactPointerEvent<HTMLElement>, app: AppSummary) {
    if (!canDrag || event.button !== 0 || dragRef.current)
      return;
    const target = event.target as HTMLElement;
    if (target.closest("[data-app-pin],[data-app-delete],[data-app-edit],[data-app-edit-form]"))
      return;
    dragTeardownRef.current?.();
    const drag = {
      id: app.id,
      startX: event.clientX,
      startY: event.clientY,
      active: false,
      lastX: event.clientX,
      lastY: event.clientY,
      tilt: 0,
    };
    dragRef.current = drag;

    const onMove = (moveEvent: PointerEvent) => {
      const current = dragRef.current;
      if (!current || current.id !== drag.id)
        return;
      if (!current.active) {
        if (Math.hypot(moveEvent.clientX - current.startX, moveEvent.clientY - current.startY) < 6)
          return;
        current.active = true;
        current.lastX = moveEvent.clientX;
        current.lastY = moveEvent.clientY;
        suppressClickRef.current = true;
        document.body.style.userSelect = "none";
        document.body.style.cursor = "grabbing";
        document.getSelection()?.removeAllRanges?.();
        setDragId(current.id);
        setDragOrigin({ x: moveEvent.clientX, y: moveEvent.clientY });
        applyDropTarget(null);
      }
      moveEvent.preventDefault();
      // Lean the lifted card into the direction it is being pulled, capped so
      // fast sweeps do not spin it.
      const dx = moveEvent.clientX - current.lastX;
      current.lastX = moveEvent.clientX;
      current.lastY = moveEvent.clientY;
      current.tilt = Math.max(-6, Math.min(6, current.tilt * 0.55 + dx * 1.2));
      if (dragGhostRef.current) {
        dragGhostRef.current.style.transform = ghostTransform(moveEvent.clientX, moveEvent.clientY, current.tilt);
      }
      const found = dropTargetAt(moveEvent.clientX, moveEvent.clientY);
      if (found.overSelf)
        return;
      applyDropTarget(found.target);
    };

    const finish = (endEvent: PointerEvent | null) => {
      const current = dragRef.current;
      dragTeardownRef.current?.();
      dragRef.current = null;
      document.body.style.userSelect = "";
      document.body.style.cursor = "";
      if (!current || !current.active)
        return;
      setDragId(null);
      setDragOrigin(null);
      const target = dropTargetRef.current;
      applyDropTarget(null);
      // The click that follows pointerup belongs to the drag, not to the card.
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 0);
      if (target && endEvent)
        commitDrop(current.id, target);
    };
    const onUp = (upEvent: PointerEvent) => finish(upEvent);
    const onCancel = () => finish(null);
    const onBlur = () => finish(null);
    const detach = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("blur", onBlur);
      dragTeardownRef.current = null;
    };
    dragTeardownRef.current = detach;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("blur", onBlur);
  }

  function openApp(id: string) {
    setSelectedId(id);
    setOpenId(id);
    writeStoredOpenId(id);
    // Refresh LRU recency. The effect above trims past-limit frames after
    // their state is flushed. A mounted app is never remounted on reactivation.
    // Lite apps render natively and never occupy a kept-alive iframe slot.
    if (apps.find(app => app.id === id)?.lite)
      return;
    setKept(prev => activateKeptAlive(prev, id, NO_KEPT_ALIVE_LIMIT));
  }

  // While dragging, keep both groups visible as drop zones: an empty pinned
  // group still has to accept "drop here to pin", and an all-pinned list still
  // has to accept "drop here to unpin".
  // No pinned group until something is actually pinned: a drag must not
  // conjure one up. The "all" group carries the create card and stays up
  // whenever a pinned group sits above it.
  const showPinned = pinned.length > 0;
  const showRest = rest.length > 0
    || (dragging && dragApp !== undefined && dragApp.pinned)
    || (pinned.length > 0 && !searching);
  function createOnCurrent() {
    if (remoteTarget) {
      if (onCreateAppOnRemote)
        onCreateAppOnRemote(remoteTarget);
      else
        onCreateApp();
    }
    else {
      onCreateApp();
    }
  }
  const createCard = activeApps.length > 0 && !searching
    ? <CreateAppCard onCreateApp={createOnCurrent} />
    : undefined;
  const ghostApp = dragging ? dragApp : undefined;
  const GhostIcon = ghostApp ? (APP_ICONS[appIconKey(ghostApp.icon)] ?? Puzzle) : null;
  const activeSnapshotLoaded = remoteTarget ? remoteSnapshot !== null : snapshot !== null;
  // First run on the list: walk through create, pin, rename, delete and
  // reorder once, then remember it for this installation.
  useEffect(() => {
    if (!active || activeOpen || !activeSnapshotLoaded)
      return;
    if (hasSeenGuide(APPS_LIST_GUIDE_KEY))
      return;
    setListGuideOpen(true);
  }, [active, activeOpen, activeSnapshotLoaded]);

  const listGuideSteps = useMemo(() => {
    const steps = [
      {
        target: "[data-testid='app-create']",
        title: t("guide.list.create.title"),
        body: t("guide.list.create.body"),
      },
    ];
    if (activeApps.length > 0) {
      if (canManageActive) {
        steps.push({
          target: "[data-app-pin]",
          title: t("guide.list.pin.title"),
          body: t("guide.list.pin.body"),
        });
      }
      if (canEditActive) {
        steps.push({
          target: "[data-app-edit]",
          title: t("guide.list.edit.title"),
          body: t("guide.list.edit.body"),
        });
      }
      if (canManageActive) {
        steps.push(
          {
            target: "[data-app-delete]",
            title: t("guide.list.delete.title"),
            body: t("guide.list.delete.body"),
          },
          {
            target: "[data-testid='app-card']",
            title: t("guide.list.move.title"),
            body: t("guide.list.move.body"),
          },
        );
      }
    }
    return steps;
  }, [activeApps.length, canEditActive, canManageActive, t]);

  const resizeWidget = useCallback((id: string) => {
    setWidgetSizes((previous) => {
      const next = { ...previous, [id]: cycleWidgetSize(previous[id] ?? "regular") };
      saveWidgetSizes(next);
      return next;
    });
  }, []);
  const executeWidgetAction = useCallback(async (app: AppSummary, action: NonNullable<AppSummary["actions"]>[number]) => {
    try {
      const result = remoteTarget
        ? await callRemoteAppAction(remoteTarget, app.id, action.id)
        : await callAppAction(app.id, action.id);
      setWidgetActionResult(result);
    }
    catch (caught) {
      setWidgetActionResult({
        app: app.id,
        action,
        status: 0,
        ok: false,
        body: caught instanceof Error ? caught.message : String(caught),
      });
    }
  }, [remoteTarget]);
  const runWidgetAction = useCallback((app: AppSummary, actionId: string) => {
    const action = app.actions?.find(entry => entry.id === actionId);
    if (!action)
      return;
    if (actionNeedsConfirmation(action))
      setPendingWidgetAction({ app: app.id, appTitle: app.title, action, run: () => void executeWidgetAction(app, action) });
    else
      void executeWidgetAction(app, action);
  }, [executeWidgetAction]);

  const shared = {
    busy: pinBusy,
    canDrag,
    canEdit: canEditActive,
    canManage: canManageActive,
    dragId,
    dragApp,
    dropTarget,
    selectedId: activeSelectedId,
    onSelect: setActiveSelectedId,
    onOpen: (id: string) => {
      if (suppressClickRef.current)
        return;
      if (remoteTarget)
        openRemoteApp(id);
      else
        openApp(id);
    },
    onTogglePin: (app: AppSummary) => void togglePin(app),
    onDelete: (app: AppSummary) => {
      setDeleteError(null);
      setDeleteTarget(app);
    },
    showWidgets: true,
    widgets: widgetState.widgets,
    widgetSizes,
    onWidgetResize: resizeWidget,
    onWidgetAction: (app: AppSummary, actionId: string) => void runWidgetAction(app, actionId),
    editing: edit,
    onEditStart: beginEdit,
    onEditCancel: cancelEdit,
    onEditTitle: (value: string) => changeEdit("title", value),
    onEditDescription: (value: string) => changeEdit("description", value),
    onEditSave: () => void saveEdit(),
    onDragStart: startDrag,
    guideActive: listGuideOpen,
  };

  const listHeader = (
    <header className="flex h-14 shrink-0 items-center gap-3 border-b border-line-soft px-4">
      {!leftPanelExpanded
        ? (
            <Button aria-label={t("showSidebar")} size="xs" variant="ghost" onClick={onToggleLeftPanel}>
              <ChevronLeft className="size-4" />
            </Button>
          )
        : null}
      <h1 className="text-sm font-semibold text-ink">{t("title")}</h1>
      {capablePeers.length > 0
        ? (
            <label className="flex items-center gap-1.5 text-xs text-ink-muted">
              <Monitor className="size-3.5 shrink-0" />
              <span className="sr-only">{t("desktopSwitcher.label")}</span>
              <select
                aria-label={t("desktopSwitcher.label")}
                className="h-8 max-w-48 rounded-md border border-line-soft bg-surface px-2 text-xs text-ink outline-none focus:border-focus focus:ring-2 focus:ring-focus"
                data-testid="apps-desktop-switcher"
                onChange={event => chooseDesktop(event.target.value)}
                value={desktopId}
              >
                <option value="local">{t("desktopSwitcher.local")}</option>
                {capablePeers.map(peer => (
                  <option disabled={!peer.connected} key={peer.desktopId} value={peer.desktopId}>
                    {`${peer.name || peer.desktopId}${peer.connected ? "" : ` (${t("desktopSwitcher.offline")})`}`}
                  </option>
                ))}
              </select>
            </label>
          )
        : null}
      <span className="text-xs text-ink-muted">
        {t("count", { count: activeApps.length })}
      </span>
      <div className="relative ml-auto w-64">
        <Search className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-ink-muted" />
        <TextInput
          aria-label={t("search")}
          className="h-8 pl-8"
          onChange={event => setQuery(event.target.value)}
          placeholder={t("search")}
          value={query}
        />
      </div>
      <Button
        aria-label={t("guide.open")}
        data-testid="apps-guide-open"
        size="xs"
        title={t("guide.open")}
        variant="ghost"
        onClick={() => setListGuideOpen(true)}
      >
        <CircleHelp className="size-3.5" />
      </Button>
      <Button
        aria-label={t("diagnostics.open")}
        data-testid="apps-diagnostics-open"
        size="xs"
        title={t("diagnostics.open")}
        variant="ghost"
        onClick={() => setDiagnosticsOpen(true)}
      >
        <Activity className="size-3.5" />
      </Button>
      <Button
        aria-label={t("refresh")}
        size="xs"
        variant="ghost"
        onClick={() => {
          if (remoteTarget) {
            setRemoteNonce(value => value + 1);
          }
          else {
            onReload();
          }
          widgetState.refresh();
        }}
      >
        <RefreshCw className={cn("size-3.5", currentLoading && "animate-spin")} />
      </Button>
    </header>
  );

  return (
    <section className="flex h-full min-h-0 flex-col bg-surface" ref={viewRef}>
      <div
        className={cn("flex min-h-0 flex-1 flex-col", activeOpen && "hidden")}
        data-testid={remoteTarget ? "remote-app-list" : "app-list"}
        hidden={Boolean(activeOpen)}
      >
        {ghostApp && GhostIcon && dragOrigin
          ? (
              <div
                aria-hidden
                className={cn(
                  "pointer-events-none fixed left-0 top-0 z-50 flex w-76 cursor-grabbing flex-col gap-2 rounded-lg",
                  "border border-accent/70 bg-surface p-3 text-left shadow-2xl ring-2 ring-accent/40 will-change-transform",
                )}
                data-testid="app-drag-ghost"
                ref={dragGhostRef}
                style={{ transform: ghostTransform(dragOrigin.x, dragOrigin.y, 0) }}
              >
                <span className="flex min-w-0 flex-1 items-start gap-2.5">
                  <span className="mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-md border border-line-soft bg-surface-subtle text-accent">
                    <GhostIcon className="size-4" />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-sm font-medium text-ink">{ghostApp.title}</span>
                      {ghostApp.pinned
                        ? <Pin className="size-3 shrink-0 text-accent" />
                        : null}
                    </span>
                    <span className="mt-0.5 line-clamp-2 block min-h-10 text-xs leading-5 text-ink-muted">
                      {ghostApp.description || ghostApp.id}
                    </span>
                  </span>
                  <GripVertical className="mt-1 size-3.5 shrink-0 text-accent" />
                </span>
              </div>
            )
          : null}
        {listHeader}

        <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5" ref={listScrollRef}>
          {currentError
            ? (
                <div className="mb-4 flex items-start gap-2 rounded-md border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger">
                  <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                  <span>{currentError}</span>
                </div>
              )
            : null}
          {pinError
            ? (
                <div className="mb-4 rounded-md border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger">
                  {pinError}
                </div>
              )
            : null}

          {activeApps.length === 0 && !currentLoading
            ? <EmptyState onCreateApp={createOnCurrent} />
            : null}

          {activeApps.length > 0 && visibleActive.length === 0
            ? (
                <p className="py-10 text-center text-sm text-ink-muted">
                  {t("noMatches", { query: query.trim() })}
                </p>
              )
            : null}

          {showPinned
            ? (
                <AppSection
                  {...shared}
                  dropHint={t("dropPin")}
                  heading={searching ? t("pinnedMatches") : t("pinned")}
                  apps={pinned}
                  pinned
                  testId="app-section-pinned"
                />
              )
            : null}
          {showRest
            ? (
                <AppSection
                  {...shared}
                  dropHint={t("dropUnpin")}
                  heading={pinned.length > 0 && !searching ? t("allApps") : undefined}
                  leading={createCard}
                  apps={rest}
                  pinned={false}
                  testId="app-section-rest"
                />
              )
            : null}
        </div>
      </div>
      {remoteTarget && remoteOpen
        ? (
            <div className="flex min-h-0 flex-1 flex-col">
              <RemoteAppFrame
                active={active}
                app={remoteOpen}
                desktopId={remoteTarget}
                fullscreen={fullscreen}
                onBack={() => setRemoteOpenId(null)}
                onFullscreenChange={changeFullscreen}
              />
            </div>
          )
        : null}
      {!remoteTarget && open?.lite
        ? (
            <LiteAppFrame
              active={active}
              app={open}
              fullscreen={fullscreen}
              onAfterRollback={onReload}
              onBack={() => {
                setOpenId(null);
                writeStoredOpenId(null);
                changeFullscreen(false);
                onReload();
              }}
              onFullscreenChange={changeFullscreen}
              onSendModify={onSendModify}
            />
          )
        : null}
      {listGuideOpen && !activeOpen && active
        ? (
            <AppsGuide
              onDone={() => {
                markGuideSeen(APPS_LIST_GUIDE_KEY);
                setListGuideOpen(false);
              }}
              rootRef={viewRef}
              steps={listGuideSteps}
            />
          )
        : null}
      <AppActionResultDialog
        onClose={() => setWidgetActionResult(null)}
        result={widgetActionResult}
      />
      <AppActionConfirmDialog
        onClose={() => setPendingWidgetAction(null)}
        pending={pendingWidgetAction}
      />
      <AppDiagnosticsDialog
        adapter={remoteDiagnosticsAdapter}
        onClose={() => setDiagnosticsOpen(false)}
        open={diagnosticsOpen}
        runtimeAvailable={diagnosticsRuntimeAvailable}
      />
      <Dialog
        description={deleteTarget ? t("delete.body", { title: deleteTarget.title }) : undefined}
        footer={(
          <>
            <Button disabled={deleteBusy} size="sm" variant="secondary" onClick={() => setDeleteTarget(null)}>
              {t("delete.cancel")}
            </Button>
            <Button
              disabled={deleteBusy}
              leftIcon={<Trash2 className="size-3.5" />}
              size="sm"
              variant="danger"
              onClick={() => void confirmDelete()}
            >
              {deleteBusy ? t("delete.deleting") : t("delete.confirm")}
            </Button>
          </>
        )}
        onClose={() => {
          if (!deleteBusy)
            setDeleteTarget(null);
        }}
        open={deleteTarget !== null}
        title={deleteTarget ? t("delete.title", { title: deleteTarget.title }) : ""}
      >
        <ul className="list-disc space-y-1 pl-4 text-xs leading-5 text-ink-soft">
          <li>{t("delete.files")}</li>
          <li>{t("delete.tasks")}</li>
        </ul>
        {deleteError
          ? <p className="mt-3 text-xs text-danger">{deleteError}</p>
          : null}
      </Dialog>
      {kept.mounted.map((id) => {
        const app = apps.find(item => item.id === id);
        if (!app || app.lite)
          return null;
        const isActive = active && !remoteTarget && open?.id === id;
        return (
          <div
            className={isActive ? "flex h-full min-h-0 flex-col" : "hidden"}
            data-app-frame-active={isActive ? "true" : undefined}
            hidden={!isActive}
            key={id}
          >
            <AppFrame
              active={isActive}
              fullscreen={isActive && fullscreen}
              ref={(handle) => {
                if (handle)
                  frameHandlesRef.current.set(id, handle);
                else
                  frameHandlesRef.current.delete(id);
              }}
              onBack={() => {
                setOpenId(null);
                writeStoredOpenId(null);
                changeFullscreen(false);
                onReload();
              }}
              onFullscreenChange={changeFullscreen}
              onSendModify={onSendModify}
              app={app}
            />
          </div>
        );
      })}
    </section>
  );
}

/**
 * Memoised so the kept-alive app frames and the list are not re-rendered
 * when the shell re-renders for unrelated chat/streaming state: every prop is
 * either a primitive, a stable callback, or the snapshot object (which only
 * changes when a scan finds a change).
 */
export const AppsView = memo(AppsViewInner);

interface SharedSectionProps {
  busy: string | null;
  canDrag: boolean;
  canEdit: boolean;
  canManage: boolean;
  showWidgets: boolean;
  widgets: AppWidgetMap;
  widgetSizes: Record<string, WidgetSize>;
  onWidgetResize: (id: string) => void;
  onWidgetAction: (app: AppSummary, actionId: string) => void;
  guideActive?: boolean;
  dragId: string | null;
  dragApp: AppSummary | undefined;
  dropTarget: DropTarget | null;
  selectedId: string | null;
  onOpen: (id: string) => void;
  onSelect: (id: string) => void;
  onTogglePin: (app: AppSummary) => void;
  onDelete: (app: AppSummary) => void;
  onDragStart: (event: ReactPointerEvent<HTMLElement>, app: AppSummary) => void;
  editing: AppEditState | null;
  onEditStart: (app: AppSummary) => void;
  onEditCancel: () => void;
  onEditTitle: (value: string) => void;
  onEditDescription: (value: string) => void;
  onEditSave: () => void;
}

/**
 * Card order shown while a drag is in flight: the dragged card previews at its
 * landing slot (so the card under the pointer slides aside to open a gap), and
 * its original group closes the gap when it crosses groups. A drop on the
 * trailing slot at the end of a group keeps every card where it is — that slot
 * highlights instead — so the slot cannot move out from under the pointer. An
 * empty group keeps its drop zone instead of previewing a card-sized gap.
 */
function previewOrder(
  apps: AppSummary[],
  dragApp: AppSummary | undefined,
  dragId: string | null,
  dropTarget: DropTarget | null,
  pinned: boolean,
): AppSummary[] {
  if (!dragId || !dragApp)
    return apps;
  const base = apps.filter(app => app.id !== dragId);
  const inGroup = base.length !== apps.length;
  if (dropTarget?.kind === "card" && dropTarget.pinned === pinned) {
    const at = base.findIndex(app => app.id === dropTarget.id);
    if (at >= 0) {
      if (base.length === 0 && !inGroup)
        return apps;
      const dragged = apps.find(app => app.id === dragId) ?? dragApp;
      return [...base.slice(0, at), dragged, ...base.slice(at)];
    }
  }
  // The dragged card is leaving this group: close its old slot.
  if (inGroup && dropTarget !== null && dropTarget.pinned !== pinned)
    return base;
  return apps;
}

function AppSection({
  busy,
  canDrag,
  canEdit,
  canManage,
  showWidgets,
  widgets,
  widgetSizes,
  onWidgetResize,
  onWidgetAction,
  dragId,
  dragApp,
  dropHint,
  dropTarget,
  heading,
  leading,
  apps,
  pinned,
  selectedId,
  testId,
  editing,
  guideActive,
  onOpen,
  onSelect,
  onTogglePin,
  onDelete,
  onEditStart,
  onEditCancel,
  onEditTitle,
  onEditDescription,
  onEditSave,
  onDragStart,
}: SharedSectionProps & {
  dropHint: string;
  heading?: string;
  leading?: ReactNode;
  apps: AppSummary[];
  pinned: boolean;
  testId: string;
}) {
  const { t } = useTranslation("apps");
  const sectionRef = useRef<HTMLDivElement | null>(null);
  const flipRectsRef = useRef<Map<string, DOMRect>>(new Map());
  const flipAnimationsRef = useRef<WeakMap<HTMLElement, Animation>>(new WeakMap());
  const preview = previewOrder(apps, dragApp, dragId, dropTarget, pinned);
  const [renderLimit, setRenderLimit] = useState(CARD_RENDER_WINDOW);
  useEffect(() => {
    setRenderLimit(CARD_RENDER_WINDOW);
  }, [apps.length]);
  const shown = preview.length > renderLimit ? preview.slice(0, renderLimit) : preview;
  const sectionActive = dragId !== null
    && dropTarget?.kind === "end"
    && dropTarget.pinned === pinned;

  // FLIP: after a reorder, every card that stayed on screen slides from where
  // it was to where it now sits, so the target card visibly makes room instead
  // of jumping. Hidden sections have zero rects and are skipped.
  useLayoutEffect(() => {
    const root = sectionRef.current;
    if (!root)
      return;
    const nodes = Array.from(root.querySelectorAll<HTMLElement>("[data-flip-id]"));
    const next = new Map<string, DOMRect>();
    for (const node of nodes) {
      const key = node.getAttribute("data-flip-id");
      if (key)
        next.set(key, node.getBoundingClientRect());
    }
    const previous = flipRectsRef.current;
    flipRectsRef.current = next;
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches)
      return;
    for (const node of nodes) {
      const key = node.getAttribute("data-flip-id");
      const before = key ? previous.get(key) : undefined;
      const after = key ? next.get(key) : undefined;
      if (!before || !after || before.width < 1 || after.width < 1 || typeof node.animate !== "function")
        continue;
      const dx = before.left - after.left;
      const dy = before.top - after.top;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1)
        continue;
      flipAnimationsRef.current.get(node)?.cancel();
      const animation = node.animate(
        [{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "translate(0px, 0px)" }],
        { duration: 220, easing: "cubic-bezier(0.22, 1, 0.36, 1)" },
      );
      flipAnimationsRef.current.set(node, animation);
    }
  });

  return (
    <div
      ref={sectionRef}
      className={cn("mb-6 rounded-lg transition-shadow", sectionActive && "ring-2 ring-accent/30")}
      data-pinned-section={pinned ? "true" : "false"}
      data-testid={testId}
    >
      {heading
        ? <h2 className="mb-2 text-xs font-medium uppercase tracking-wide text-ink-muted">{heading}</h2>
        : null}
      <div className="flex flex-wrap items-stretch gap-3">
        {leading}
        {shown.map((app) => {
          const Icon = APP_ICONS[appIconKey(app.icon)] ?? Puzzle;
          const broken = app.status !== "ok";
          const draft = app.draft === true;
          const cardDrop = dropTarget?.kind === "card" && dropTarget.id === app.id ? dropTarget : null;
          const cardDragging = dragId === app.id;
          const selected = selectedId === app.id;
          const editingThis = editing?.id === app.id;
          const widgetSize = widgetSizes[app.id] ?? "regular";
          const widgetCard = app.hasWidget === true && !broken && !draft;
          return (
            <div
              className={cn(
                // A fixed width rather than a stretched grid track: three apps
                // should read as three cards, not as a row that is 75% empty
                // because the grid reserved a fourth column.
                "group relative flex shrink-0 flex-col gap-2 rounded-lg border border-line-soft bg-surface p-3 text-left",
                widgetCard ? widgetSizeClass(widgetSize) : "w-76",
                "transition-[color,background-color,border-color,opacity,transform,box-shadow] duration-150",
                !editingThis && "hover:border-line hover:bg-surface-subtle",
                canDrag && !editingThis && (dragId ? "cursor-grabbing" : "cursor-grab active:cursor-grabbing"),
                cardDragging && "scale-0.97 border-dashed border-accent/50 bg-surface-subtle opacity-40 shadow-none",
                cardDrop && "ring-2 ring-accent/60",
                selected && !cardDrop && !cardDragging && "border-accent ring-2 ring-accent/40",
                editingThis && "border-accent ring-2 ring-accent/40",
              )}
              data-dragging={cardDragging ? "true" : undefined}
              data-editing={editingThis ? "true" : undefined}
              data-flip-id={app.id}
              data-app-card-id={app.id}
              data-widget-size={widgetCard ? widgetSize : undefined}
              data-selected={selected ? "true" : undefined}
              data-testid="app-card"
              key={app.id}
              onPointerDown={(event) => {
                if (!editingThis)
                  onDragStart(event, app);
              }}
            >
              {editingThis && editing
                ? (
                    <form
                      className="flex min-w-0 flex-1 flex-col gap-2"
                      data-app-edit-form={app.id}
                      onKeyDown={(event) => {
                        if (event.key === "Escape") {
                          event.preventDefault();
                          event.stopPropagation();
                          onEditCancel();
                        }
                      }}
                      onSubmit={(event) => {
                        event.preventDefault();
                        onEditSave();
                      }}
                    >
                      <TextInput
                        aria-label={t("edit.name")}
                        autoFocus
                        className="h-8 px-2 text-xs"
                        disabled={editing.busy}
                        maxLength={80}
                        onChange={event => onEditTitle(event.target.value)}
                        placeholder={t("edit.name")}
                        value={editing.title}
                      />
                      <textarea
                        aria-label={t("edit.description")}
                        className="min-h-16 w-full resize-none rounded-md border border-line-soft bg-surface px-2 py-1.5 text-xs leading-5 text-ink outline-none transition-colors placeholder:text-ink-muted focus:border-focus focus:ring-2 focus:ring-focus disabled:bg-surface-subtle disabled:text-ink-muted"
                        disabled={editing.busy}
                        maxLength={240}
                        onChange={event => onEditDescription(event.target.value)}
                        placeholder={t("edit.description")}
                        rows={3}
                        value={editing.description}
                      />
                      {editing.error
                        ? <p className="text-[11px] text-danger" role="alert">{editing.error}</p>
                        : null}
                      <div className="mt-auto flex items-center justify-end gap-2 pt-0.5">
                        <Button disabled={editing.busy} onClick={onEditCancel} size="xs" type="button" variant="secondary">
                          {t("edit.cancel")}
                        </Button>
                        <Button disabled={editing.busy} size="xs" type="submit" variant="primary">
                          {editing.busy ? t("edit.saving") : t("edit.save")}
                        </Button>
                      </div>
                    </form>
                  )
                : (
                    <>
                      <span
                        aria-hidden
                        className={cn(
                          "pointer-events-none absolute right-20 top-2 inline-flex size-6 items-center justify-center text-ink-muted opacity-50 transition-opacity group-hover:opacity-100",
                          !canDrag && "invisible",
                        )}
                        title={t("dragHint")}
                      >
                        <GripVertical className="size-3.5" />
                      </span>
                      <button
                        className="flex min-w-0 flex-1 items-start gap-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-focus"
                        onClick={() => {
                          onSelect(app.id);
                          onOpen(app.id);
                        }}
                        type="button"
                      >
                        <span
                          className={cn(
                            "mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-md border border-line-soft bg-surface-subtle text-ink-soft",
                            broken && "border-danger-line text-danger",
                          )}
                        >
                          <Icon className="size-4" />
                        </span>
                        <span className="min-w-0 flex-1">
                          <span className="flex items-center gap-1.5">
                            <span className="truncate text-sm font-medium text-ink">{app.title}</span>
                            {app.pinned
                              ? <Pin className="size-3 shrink-0 text-accent" />
                              : null}
                            {draft
                              ? <span className="shrink-0 rounded border border-accent/40 bg-accent-soft px-1 py-px text-[10px] font-medium text-accent">{t("building.badge")}</span>
                              : null}
                            {app.lite
                              ? (
                                  <span
                                    className="shrink-0 rounded border border-line-soft bg-surface-subtle px-1 py-px text-[10px] font-medium text-ink-muted"
                                    data-testid="lite-badge"
                                  >
                                    {t("lite.badge")}
                                  </span>
                                )
                              : null}
                          </span>
                          <span className="mt-0.5 line-clamp-2 block min-h-10 text-xs leading-5 text-ink-muted">
                            {app.description || app.id}
                          </span>
                          {broken && !draft
                            ? (
                                <span className="mt-1 flex items-center gap-2 text-[11px] text-ink-muted">
                                  <span className="truncate text-danger" title={app.error ?? undefined}>
                                    {t(`state.${app.status}`)}
                                  </span>
                                </span>
                              )
                            : null}
                        </span>
                      </button>
                      {showWidgets && app.hasWidget === true && !broken && !draft
                        ? (
                            <AppWidgetCard
                              actions={app.actions}
                              onResize={() => onWidgetResize(app.id)}
                              onRunAction={actionId => onWidgetAction(app, actionId)}
                              size={widgetSize}
                              state={widgets[app.id]}
                            />
                          )
                        : null}
                      {canManage
                        ? (
                            <>
                              <button
                                aria-label={app.pinned ? t("unpin") : t("pin")}
                                className={cn(
                                  "absolute right-2 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                                  "hover:bg-surface hover:text-ink focus-visible:opacity-100 group-hover:opacity-100",
                                  app.pinned && "opacity-100",
                                  guideActive && "opacity-100",
                                )}
                                data-app-pin={app.id}
                                disabled={busy === app.id}
                                onClick={() => onTogglePin(app)}
                                title={app.pinned ? t("unpin") : t("pin")}
                                type="button"
                              >
                                {app.pinned
                                  ? <PinOff className="size-3.5" />
                                  : <Pin className="size-3.5" />}
                              </button>
                              <button
                                aria-label={t("delete.action", { title: app.title })}
                                className={cn(
                                  "absolute right-8 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                                  "hover:bg-surface hover:text-danger focus-visible:opacity-100 group-hover:opacity-100",
                                  guideActive && "opacity-100",
                                )}
                                data-app-delete={app.id}
                                disabled={busy === app.id}
                                onClick={() => onDelete(app)}
                                title={t("delete.action", { title: app.title })}
                                type="button"
                              >
                                <Trash2 className="size-3.5" />
                              </button>
                            </>
                          )
                        : null}
                      {canEdit
                        ? (
                            <button
                              aria-label={t("edit.action", { title: app.title })}
                              className={cn(
                                "absolute right-14 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                                "hover:bg-surface hover:text-ink focus-visible:opacity-100 group-hover:opacity-100",
                                guideActive && "opacity-100",
                              )}
                              data-app-edit={app.id}
                              disabled={busy === app.id || app.draft === true}
                              onClick={() => onEditStart(app)}
                              title={t("edit.action", { title: app.title })}
                              type="button"
                            >
                              <Pencil className="size-3.5" />
                            </button>
                          )
                        : null}
                    </>
                  )}
            </div>
          );
        })}
        {preview.length > shown.length
          ? (
              <button
                className="flex min-h-24 w-76 shrink-0 items-center justify-center rounded-lg border border-dashed border-line px-3 text-xs text-ink-muted transition-colors hover:border-accent hover:text-accent"
                data-testid="app-show-more"
                onClick={() => setRenderLimit(value => value + CARD_RENDER_WINDOW)}
                type="button"
              >
                {t("showMore", { count: preview.length - shown.length })}
              </button>
            )
          : null}
        {dragId !== null
          ? (
              <div
                className={cn(
                  "flex min-h-24 w-76 shrink-0 items-center justify-center rounded-lg border border-dashed px-3 text-center text-xs transition-colors",
                  sectionActive
                    ? "border-accent bg-accent-soft text-accent"
                    : "border-line-soft text-ink-muted",
                )}
                data-drop-end={pinned ? "true" : "false"}
                data-testid={pinned ? "app-pin-dropzone" : "app-unpin-dropzone"}
              >
                {preview.length === 0 ? dropHint : t("dropEnd")}
              </div>
            )
          : null}
      </div>
    </div>
  );
}

function CreateAppCard({ onCreateApp }: { onCreateApp: () => void }) {
  const { t } = useTranslation("apps");
  return (
    <button
      className={cn(
        "group flex w-76 shrink-0 items-start gap-2.5 rounded-lg border border-dashed border-line bg-surface p-3 text-left transition-colors",
        "hover:border-accent hover:bg-accent-soft/40 focus-visible:ring-2 focus-visible:ring-focus",
      )}
      data-testid="app-create"
      onClick={onCreateApp}
      type="button"
    >
      <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-md border border-line-soft bg-surface-subtle text-ink-muted transition-colors group-hover:border-accent group-hover:text-accent">
        <Plus className="size-4" />
      </span>
      <span className="min-w-0 flex-1">
        <span className="block text-sm font-medium text-ink">{t("create")}</span>
        <span className="mt-0.5 block text-xs leading-5 text-ink-muted">{t("createHint")}</span>
      </span>
    </button>
  );
}

function EmptyState({ onCreateApp }: { onCreateApp: () => void }) {
  const { t } = useTranslation("apps");
  return (
    <div className="mx-auto max-w-md py-16 text-center">
      <div className="mx-auto mb-3 inline-flex size-10 items-center justify-center rounded-lg border border-line-soft bg-surface-subtle text-ink-muted">
        <Plus className="size-5" />
      </div>
      <p className="text-sm font-medium text-ink">{t("empty.title")}</p>
      <p className="mt-1 text-xs leading-5 text-ink-muted">{t("empty.body")}</p>
      <Button
        className="mt-4"
        data-testid="app-create"
        leftIcon={<Plus className="size-3.5" />}
        size="sm"
        variant="primary"
        onClick={onCreateApp}
      >
        {t("create")}
      </Button>
    </div>
  );
}
