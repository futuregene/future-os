import type { MessageAttachment } from "@future-os/thread-projection";
import type { ReactNode, PointerEvent as ReactPointerEvent } from "react";
import type { PanelsSnapshot, PanelSummary } from "./panelsClient";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChevronLeft, GripVertical, Pin, PinOff, Plus, Puzzle, RefreshCw, Search, Trash2, TriangleAlert } from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { TextInput } from "../../components/ui/TextInput";
import { cn } from "../../lib/cn";
import { useCommand } from "../keyboard/commands";
import { useShortcutScope } from "../keyboard/scopes";
import { PanelFrame } from "./PanelFrame";
import { PANEL_ICONS, panelIconKey } from "./panelIcons";
import { matchPanels, movePanel, orderPanels, removePanel, setPanelPinned } from "./panelsClient";

/** Absent snapshot: the same empty list every render. */
const NO_PANELS: PanelSummary[] = [];

type DropTarget
  = | { kind: "card"; id: string; position: "before" | "after"; pinned: boolean }
    | { kind: "section"; pinned: boolean };

/**
 * Places the lifted card under the pointer, centred, a touch larger and leaning
 * with the drag direction so it reads as picked up rather than as a clipped copy.
 */
function ghostTransform(x: number, y: number, tilt: number): string {
  return `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0) translate(-50%, -50%) rotate(${tilt.toFixed(2)}deg) scale(1.04)`;
}

/**
 * Whether the panels view was left on the list or on one panel, kept across
 * section switches and reloads. An empty value means the list.
 */
const OPEN_PANEL_KEY = "future.panels.openId";

function readStoredOpenId(): string | null {
  try {
    return window.localStorage.getItem(OPEN_PANEL_KEY) || null;
  }
  catch {
    return null;
  }
}

function writeStoredOpenId(id: string | null) {
  try {
    if (id)
      window.localStorage.setItem(OPEN_PANEL_KEY, id);
    else
      window.localStorage.removeItem(OPEN_PANEL_KEY);
  }
  catch {
    // Storage unavailable: the view simply forgets between visits.
  }
}

interface PanelsViewProps {
  /** False while another section covers the panels view (it stays mounted hidden). */
  active?: boolean;
  snapshot: PanelsSnapshot | null;
  loading: boolean;
  error: string | null;
  leftPanelExpanded: boolean;
  onCreatePanel: () => void;
  onSendModify: (panelId: string, prompt: string, attachments?: MessageAttachment[]) => void | Promise<void>;
  onReload: () => void;
  onToggleLeftPanel: () => void;
}

/**
 * The panel list: search, pin, reorder, open.
 *
 * Opening happens in place rather than in a route: a panel is a place you step
 * into and step back out of, and the list behind it keeps its query and scroll
 * position. `openId` therefore survives a reload of the frame, which is what
 * "reload this panel" means to the person using it.
 *
 * Opened panels stay mounted (hidden) in the same view — the three most recent
 * ones — so stepping back to the list, switching to another panel, or leaving
 * for another section and returning restores each panel's page exactly as it
 * was: scroll, inputs, canvas, running work. The iframe is never moved or
 * remounted, because moving it would reload the page. Only the reload button or
 * opening a fourth panel drops an old document; a theme switch updates the live
 * page in place and a hidden panel is told to pause its polling.
 *
 * Cards are reordered (and pinned/unpinned) by dragging: the group a card is
 * dropped into decides its pin state, and the insertion point inside that
 * group is persisted as one order. Dragging is disabled while a search narrows
 * the list, because "before which of the hidden cards" has no answer.
 */
function PanelsViewInner({
  active = true,
  snapshot,
  loading,
  error,
  leftPanelExpanded,
  onCreatePanel,
  onSendModify,
  onReload,
  onToggleLeftPanel,
}: PanelsViewProps) {
  const { t } = useTranslation("panels");
  const [query, setQuery] = useState("");
  const [openId, setOpenId] = useState<string | null>(() => readStoredOpenId());
  /** Panel ids whose frame is kept alive, in mount order (cap 3, oldest evicted). */
  const [visited, setVisited] = useState<string[]>(() => {
    const stored = readStoredOpenId();
    return stored ? [stored] : [];
  });
  const [fullscreen, setFullscreen] = useState(false);
  /** Whether we put the window into native fullscreen (so leaving only undoes ours). */
  const enteredNativeRef = useRef(false);
  const [pinBusy, setPinBusy] = useState<string | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  /** The panel whose delete confirmation is open. */
  const [deleteTarget, setDeleteTarget] = useState<PanelSummary | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  // Pointer position at the moment the card was picked up; the floating card
  // is positioned imperatively after that so moves do not re-render.
  const [dragOrigin, setDragOrigin] = useState<{ x: number; y: number } | null>(null);
  const dragGhostRef = useRef<HTMLDivElement | null>(null);
  /** Which card the keyboard acts on while the list is on screen. */
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null);
  const dropTargetRef = useRef<DropTarget | null>(null);
  const dragRef = useRef<{ id: string; startX: number; startY: number; active: boolean; lastX: number; lastY: number; tilt: number } | null>(null);
  const dragTeardownRef = useRef<(() => void) | null>(null);
  /** A release that ended a drag must not also press the card it started on. */
  const suppressClickRef = useRef(false);

  const changeFullscreen = useCallback((next: boolean) => {
    setFullscreen((current) => {
      if (current === next)
        return current;
      if (next) {
        // Best effort: the panel's own full-window page is what the button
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
  const panels = useMemo(() => snapshot?.panels ?? NO_PANELS, [snapshot]);
  const ordered = useMemo(() => orderPanels(panels), [panels]);
  const visible = useMemo(() => matchPanels(ordered, query), [ordered, query]);
  const open = openId ? panels.find(panel => panel.id === openId) : undefined;

  // A remembered panel that was removed on disk falls back to the list instead
  // of leaving the view pointing at nothing.
  useEffect(() => {
    if (!snapshot || !openId)
      return;
    if (!snapshot.panels.some(panel => panel.id === openId)) {
      setOpenId(null);
      writeStoredOpenId(null);
      changeFullscreen(false);
    }
  }, [snapshot, openId, changeFullscreen]);

  // Frames of removed panels go away with their cards.
  useEffect(() => {
    if (!snapshot)
      return;
    const ids = new Set(snapshot.panels.map(panel => panel.id));
    setVisited(prev => (prev.every(id => ids.has(id)) ? prev : prev.filter(id => ids.has(id))));
  }, [snapshot]);

  // The bare keys (arrows, Enter, Esc, f) are the panel page's while this
  // section is on screen; every other section keeps its global meaning.
  useShortcutScope("panelView", active);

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
    if (first && (!selectedId || !visible.some(panel => panel.id === selectedId)))
      setSelectedId(first.id);
  }, [open, selectedId, visible]);

  useEffect(() => {
    if (open || !selectedId)
      return;
    const card = containerCard(selectedId);
    card?.scrollIntoView?.({ block: "nearest" });
  }, [open, selectedId]);

  function containerCard(id: string): HTMLElement | null {
    return document.querySelector<HTMLElement>(`[data-panel-card-id="${id}"]`);
  }

  function selectBy(delta: number) {
    if (visible.length === 0)
      return;
    const current = selectedId ? visible.findIndex(panel => panel.id === selectedId) : -1;
    const next = current < 0
      ? (delta > 0 ? 0 : visible.length - 1)
      : (current + delta + visible.length) % visible.length;
    const chosen = visible[next];
    if (chosen)
      setSelectedId(chosen.id);
  }

  function switchOpenPanel(delta: number) {
    if (!open || ordered.length === 0)
      return;
    const current = ordered.findIndex(panel => panel.id === open.id);
    const next = (current + delta + ordered.length) % ordered.length;
    const chosen = ordered[next];
    if (chosen)
      openPanel(chosen.id);
  }

  useCommand("panels.next", () => {
    if (open)
      switchOpenPanel(1);
    else
      selectBy(1);
  }, active);
  useCommand("panels.previous", () => {
    if (open)
      switchOpenPanel(-1);
    else
      selectBy(-1);
  }, active);
  useCommand("panels.open", () => {
    if (open)
      return;
    const target = visible.find(panel => panel.id === selectedId) ?? visible[0];
    if (target)
      openPanel(target.id);
  }, !open && active);

  const pinned = visible.filter(panel => panel.pinned);
  const rest = visible.filter(panel => !panel.pinned);
  const searching = query.trim().length > 0;
  const canDrag = !searching;
  const dragging = dragId !== null;
  const dragPanel = dragId ? panels.find(panel => panel.id === dragId) : undefined;

  async function togglePin(panel: PanelSummary) {
    setPinBusy(panel.id);
    setPinError(null);
    try {
      await setPanelPinned(panel.id, !panel.pinned);
      onReload();
    }
    catch (caught) {
      setPinError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setPinBusy(null);
    }
  }

  async function confirmDelete() {
    if (!deleteTarget)
      return;
    setDeleteBusy(true);
    setDeleteError(null);
    try {
      await removePanel(deleteTarget.id);
      if (openId === deleteTarget.id) {
        setOpenId(null);
        writeStoredOpenId(null);
      }
      setDeleteTarget(null);
      onReload();
    }
    catch (caught) {
      setDeleteError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setDeleteBusy(false);
    }
  }

  async function commitMove(id: string, pinnedTarget: boolean, index: number) {
    setPinBusy(id);
    setPinError(null);
    try {
      await movePanel(id, pinnedTarget, index);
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
          && current.id === next.id && current.position === next.position && current.pinned === next.pinned) {
          return current;
        }
        if (current.kind === "section" && next.kind === "section" && current.pinned === next.pinned)
          return current;
      }
      return next;
    });
  }

  function commitDrop(id: string, target: DropTarget) {
    if (target.kind === "card") {
      const targetPanel = panels.find(panel => panel.id === target.id);
      if (!targetPanel)
        return;
      const group = (targetPanel.pinned ? pinned : rest).filter(entry => entry.id !== id);
      let index = group.findIndex(entry => entry.id === targetPanel.id);
      if (index < 0)
        index = group.length;
      else if (target.position === "after")
        index += 1;
      void commitMove(id, targetPanel.pinned, index);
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
    const hit = document.elementFromPoint(clientX, clientY) as HTMLElement | null;
    if (!hit)
      return { target: null, overSelf: false };
    const cardEl = hit.closest<HTMLElement>("[data-panel-card-id]");
    if (cardEl) {
      const id = cardEl.getAttribute("data-panel-card-id") ?? "";
      if (id === dragRef.current?.id)
        return { target: null, overSelf: true };
      const rect = cardEl.getBoundingClientRect();
      const position = clientX < rect.left + rect.width / 2 ? "before" : "after";
      const targetPinned = cardEl.closest("[data-pinned-section]")?.getAttribute("data-pinned-section") === "true";
      return { target: { kind: "card", id, position, pinned: targetPinned }, overSelf: false };
    }
    const sectionEl = hit.closest<HTMLElement>("[data-pinned-section]");
    if (sectionEl) {
      const targetPinned = sectionEl.getAttribute("data-pinned-section") === "true";
      return { target: { kind: "section", pinned: targetPinned }, overSelf: false };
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
  function startDrag(event: ReactPointerEvent<HTMLElement>, panel: PanelSummary) {
    if (!canDrag || event.button !== 0 || dragRef.current)
      return;
    const target = event.target as HTMLElement;
    if (target.closest("[data-panel-pin],[data-panel-delete]"))
      return;
    dragTeardownRef.current?.();
    const drag = {
      id: panel.id,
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

  function openPanel(id: string) {
    setSelectedId(id);
    setOpenId(id);
    writeStoredOpenId(id);
    // Append to the kept-alive frames; a fourth distinct panel evicts the
    // oldest document, its state going with it.
    setVisited(prev => (prev.includes(id) ? prev : [...prev, id].slice(-3)));
  }

  // While dragging, keep both groups visible as drop zones: an empty pinned
  // group still has to accept "drop here to pin", and an all-pinned list still
  // has to accept "drop here to unpin".
  const showPinned = pinned.length > 0 || (dragging && dragPanel !== undefined && !dragPanel.pinned);
  const showRest = rest.length > 0 || (dragging && dragPanel !== undefined && dragPanel.pinned);
  const createCard = panels.length > 0 && !searching
    ? <CreatePanelCard onCreatePanel={onCreatePanel} />
    : undefined;
  const ghostPanel = dragging ? dragPanel : undefined;
  const GhostIcon = ghostPanel ? (PANEL_ICONS[panelIconKey(ghostPanel.icon)] ?? Puzzle) : null;
  const shared = {
    busy: pinBusy,
    canDrag,
    dragId,
    dropTarget,
    selectedId,
    onSelect: setSelectedId,
    onOpen: (id: string) => {
      if (suppressClickRef.current)
        return;
      openPanel(id);
    },
    onTogglePin: (panel: PanelSummary) => void togglePin(panel),
    onDelete: (panel: PanelSummary) => {
      setDeleteError(null);
      setDeleteTarget(panel);
    },
    onDragStart: startDrag,
  };

  return (
    <section className="flex h-full min-h-0 flex-col bg-surface">
      <div
        className={cn("flex min-h-0 flex-1 flex-col", open && "hidden")}
        data-testid="panel-list"
        hidden={Boolean(open)}
      >
        {ghostPanel && GhostIcon && dragOrigin
          ? (
              <div
                aria-hidden
                className={cn(
                  "pointer-events-none fixed left-0 top-0 z-50 flex w-76 cursor-grabbing flex-col gap-2 rounded-lg",
                  "border border-accent/70 bg-surface p-3 text-left shadow-2xl ring-2 ring-accent/40 will-change-transform",
                )}
                data-testid="panel-drag-ghost"
                ref={dragGhostRef}
                style={{ transform: ghostTransform(dragOrigin.x, dragOrigin.y, 0) }}
              >
                <span className="flex min-w-0 flex-1 items-start gap-2.5">
                  <span className="mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-md border border-line-soft bg-surface-subtle text-accent">
                    <GhostIcon className="size-4" />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-sm font-medium text-ink">{ghostPanel.title}</span>
                      {ghostPanel.pinned
                        ? <Pin className="size-3 shrink-0 text-accent" />
                        : null}
                    </span>
                    <span className="mt-0.5 line-clamp-2 block min-h-10 text-xs leading-5 text-ink-muted">
                      {ghostPanel.description || ghostPanel.id}
                    </span>
                  </span>
                  <GripVertical className="mt-1 size-3.5 shrink-0 text-accent" />
                </span>
              </div>
            )
          : null}
        <header className="flex h-14 shrink-0 items-center gap-3 border-b border-line-soft px-4">
          {!leftPanelExpanded
            ? (
                <Button aria-label={t("showSidebar")} size="xs" variant="ghost" onClick={onToggleLeftPanel}>
                  <ChevronLeft className="size-4" />
                </Button>
              )
            : null}
          <h1 className="text-sm font-semibold text-ink">{t("title")}</h1>
          <span className="text-xs text-ink-muted">
            {t("count", { count: panels.length })}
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
            aria-label={t("refresh")}
            size="xs"
            variant="ghost"
            onClick={() => onReload()}
          >
            <RefreshCw className={cn("size-3.5", loading && "animate-spin")} />
          </Button>
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
          {error
            ? (
                <div className="mb-4 flex items-start gap-2 rounded-md border border-danger-line bg-danger-soft px-3 py-2 text-xs text-danger">
                  <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                  <span>{error}</span>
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

          {panels.length === 0 && !loading
            ? <EmptyState onCreatePanel={onCreatePanel} />
            : null}

          {panels.length > 0 && visible.length === 0
            ? (
                <p className="py-10 text-center text-sm text-ink-muted">
                  {t("noMatches", { query: query.trim() })}
                </p>
              )
            : null}

          {showPinned
            ? (
                <PanelSection
                  {...shared}
                  dropHint={t("dropPin")}
                  heading={searching ? t("pinnedMatches") : t("pinned")}
                  leading={createCard}
                  panels={pinned}
                  pinned
                  testId="panel-section-pinned"
                />
              )
            : null}
          {showRest
            ? (
                <PanelSection
                  {...shared}
                  dropHint={t("dropUnpin")}
                  heading={pinned.length > 0 && rest.length > 0 && !searching ? t("allPanels") : undefined}
                  leading={showPinned ? undefined : createCard}
                  panels={rest}
                  pinned={false}
                  testId="panel-section-rest"
                />
              )
            : null}
        </div>
      </div>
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
          <li>{t("delete.workspace")}</li>
          <li>{t("delete.tasks")}</li>
        </ul>
        {deleteError
          ? <p className="mt-3 text-xs text-danger">{deleteError}</p>
          : null}
      </Dialog>
      {visited.map((id) => {
        const panel = panels.find(item => item.id === id);
        if (!panel)
          return null;
        const isActive = open?.id === id;
        return (
          <div
            className={isActive ? "flex h-full min-h-0 flex-col" : "hidden"}
            data-panel-frame-active={isActive ? "true" : undefined}
            hidden={!isActive}
            key={id}
          >
            <PanelFrame
              active={isActive}
              fullscreen={isActive && fullscreen}
              onBack={() => {
                setOpenId(null);
                writeStoredOpenId(null);
                changeFullscreen(false);
                onReload();
              }}
              onFullscreenChange={changeFullscreen}
              onSendModify={onSendModify}
              panel={panel}
            />
          </div>
        );
      })}
    </section>
  );
}

/**
 * Memoised so the kept-alive panel frames and the list are not re-rendered
 * when the shell re-renders for unrelated chat/streaming state: every prop is
 * either a primitive, a stable callback, or the snapshot object (which only
 * changes when a scan finds a change).
 */
export const PanelsView = memo(PanelsViewInner);

interface SharedSectionProps {
  busy: string | null;
  canDrag: boolean;
  dragId: string | null;
  dropTarget: DropTarget | null;
  selectedId: string | null;
  onOpen: (id: string) => void;
  onSelect: (id: string) => void;
  onTogglePin: (panel: PanelSummary) => void;
  onDelete: (panel: PanelSummary) => void;
  onDragStart: (event: ReactPointerEvent<HTMLElement>, panel: PanelSummary) => void;
}

function PanelSection({
  busy,
  canDrag,
  dragId,
  dropHint,
  dropTarget,
  heading,
  leading,
  panels,
  pinned,
  selectedId,
  testId,
  onOpen,
  onSelect,
  onTogglePin,
  onDelete,
  onDragStart,
}: SharedSectionProps & {
  dropHint: string;
  heading?: string;
  leading?: ReactNode;
  panels: PanelSummary[];
  pinned: boolean;
  testId: string;
}) {
  const { t } = useTranslation("panels");
  const sectionActive = dragId !== null
    && dropTarget?.kind === "section"
    && dropTarget.pinned === pinned;
  return (
    <div
      className={cn("mb-6 rounded-lg transition-shadow", sectionActive && "ring-2 ring-accent/30")}
      data-pinned-section={pinned ? "true" : "false"}
      data-testid={testId}
    >
      {heading
        ? <h2 className="mb-2 text-xs font-medium uppercase tracking-wide text-ink-muted">{heading}</h2>
        : null}
      <div className="flex flex-wrap items-stretch gap-3">
        {leading}
        {panels.map((panel) => {
          const Icon = PANEL_ICONS[panelIconKey(panel.icon)] ?? Puzzle;
          const broken = panel.status !== "ok";
          const draft = panel.draft === true;
          const cardDrop = dropTarget?.kind === "card" && dropTarget.id === panel.id ? dropTarget : null;
          const cardDragging = dragId === panel.id;
          const selected = selectedId === panel.id;
          return (
            <div
              className={cn(
                // A fixed width rather than a stretched grid track: three panels
                // should read as three cards, not as a row that is 75% empty
                // because the grid reserved a fourth column.
                "group relative flex w-76 shrink-0 flex-col gap-2 rounded-lg border border-line-soft bg-surface p-3 text-left",
                "transition-[color,background-color,border-color,opacity,transform,box-shadow] duration-150",
                "hover:border-line hover:bg-surface-subtle",
                canDrag && (dragId ? "cursor-grabbing" : "cursor-grab active:cursor-grabbing"),
                cardDragging && "scale-0.97 border-dashed border-accent/50 bg-surface-subtle opacity-40 shadow-none",
                cardDrop && "ring-2 ring-accent/60",
                selected && !cardDrop && !cardDragging && "border-accent ring-2 ring-accent/40",
              )}
              data-dragging={cardDragging ? "true" : undefined}
              data-drop-position={cardDrop?.position}
              data-panel-card-id={panel.id}
              data-selected={selected ? "true" : undefined}
              data-testid="panel-card"
              key={panel.id}
              onPointerDown={event => onDragStart(event, panel)}
            >
              <span
                aria-hidden
                className={cn(
                  "pointer-events-none absolute right-14 top-2 inline-flex size-6 items-center justify-center text-ink-muted opacity-50 transition-opacity group-hover:opacity-100",
                  !canDrag && "invisible",
                )}
                title={t("dragHint")}
              >
                <GripVertical className="size-3.5" />
              </span>
              <button
                className="flex min-w-0 flex-1 items-start gap-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-focus"
                onClick={() => {
                  onSelect(panel.id);
                  onOpen(panel.id);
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
                    <span className="truncate text-sm font-medium text-ink">{panel.title}</span>
                    {panel.pinned
                      ? <Pin className="size-3 shrink-0 text-accent" />
                      : null}
                    {draft
                      ? <span className="shrink-0 rounded border border-accent/40 bg-accent-soft px-1 py-px text-[10px] font-medium text-accent">{t("building.badge")}</span>
                      : null}
                  </span>
                  <span className="mt-0.5 line-clamp-2 block min-h-10 text-xs leading-5 text-ink-muted">
                    {panel.description || panel.id}
                  </span>
                  <span className="mt-1 flex items-center gap-2 text-[11px] text-ink-muted">
                    {panel.hasBackend && !draft
                      ? <span className="rounded border border-line-soft px-1 py-px">{t("backend")}</span>
                      : null}
                    {broken && !draft
                      ? (
                          <span className="truncate text-danger" title={panel.error ?? undefined}>
                            {t(`state.${panel.status}`)}
                          </span>
                        )
                      : null}
                  </span>
                </span>
              </button>
              <button
                aria-label={panel.pinned ? t("unpin") : t("pin")}
                className={cn(
                  "absolute right-2 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                  "hover:bg-surface hover:text-ink focus-visible:opacity-100 group-hover:opacity-100",
                  panel.pinned && "opacity-100",
                )}
                data-panel-pin={panel.id}
                disabled={busy === panel.id}
                onClick={() => onTogglePin(panel)}
                title={panel.pinned ? t("unpin") : t("pin")}
                type="button"
              >
                {panel.pinned
                  ? <PinOff className="size-3.5" />
                  : <Pin className="size-3.5" />}
              </button>
              <button
                aria-label={t("delete.action", { title: panel.title })}
                className={cn(
                  "absolute right-8 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                  "hover:bg-surface hover:text-danger focus-visible:opacity-100 group-hover:opacity-100",
                )}
                data-panel-delete={panel.id}
                disabled={busy === panel.id}
                onClick={() => onDelete(panel)}
                title={t("delete.action", { title: panel.title })}
                type="button"
              >
                <Trash2 className="size-3.5" />
              </button>
            </div>
          );
        })}
        {panels.length === 0 && dragId !== null
          ? (
              <div
                className={cn(
                  "flex min-h-24 w-76 shrink-0 items-center justify-center rounded-lg border border-dashed border-line-soft text-xs text-ink-muted transition-colors",
                  sectionActive && "border-accent bg-accent-soft text-accent",
                )}
                data-testid={pinned ? "panel-pin-dropzone" : "panel-unpin-dropzone"}
              >
                {dropHint}
              </div>
            )
          : null}
      </div>
    </div>
  );
}

function CreatePanelCard({ onCreatePanel }: { onCreatePanel: () => void }) {
  const { t } = useTranslation("panels");
  return (
    <button
      className={cn(
        "group flex w-76 shrink-0 items-start gap-2.5 rounded-lg border border-dashed border-line bg-surface p-3 text-left transition-colors",
        "hover:border-accent hover:bg-accent-soft/40 focus-visible:ring-2 focus-visible:ring-focus",
      )}
      data-testid="panel-create"
      onClick={onCreatePanel}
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

function EmptyState({ onCreatePanel }: { onCreatePanel: () => void }) {
  const { t } = useTranslation("panels");
  return (
    <div className="mx-auto max-w-md py-16 text-center">
      <div className="mx-auto mb-3 inline-flex size-10 items-center justify-center rounded-lg border border-line-soft bg-surface-subtle text-ink-muted">
        <Plus className="size-5" />
      </div>
      <p className="text-sm font-medium text-ink">{t("empty.title")}</p>
      <p className="mt-1 text-xs leading-5 text-ink-muted">{t("empty.body")}</p>
      <Button
        className="mt-4"
        leftIcon={<Plus className="size-3.5" />}
        size="sm"
        variant="primary"
        onClick={onCreatePanel}
      >
        {t("create")}
      </Button>
      <div className="mt-3">
        <code className="inline-block rounded-md border border-line-soft bg-surface-subtle px-2 py-1 text-[11px] text-ink-soft">
          {t("empty.example")}
        </code>
      </div>
    </div>
  );
}
