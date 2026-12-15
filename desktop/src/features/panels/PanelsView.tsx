import type { DragEvent as ReactDragEvent } from "react";
import type { PanelsSnapshot, PanelSummary } from "./panelsClient";
import { ChevronLeft, GripVertical, Pencil, Pin, PinOff, Plus, Puzzle, RefreshCw, Search, TriangleAlert } from "lucide-react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";
import { cn } from "../../lib/cn";
import { PanelFrame } from "./PanelFrame";
import { PANEL_ICONS, panelIconKey } from "./panelIcons";
import { matchPanels, movePanel, orderPanels, setPanelPinned } from "./panelsClient";

/** Absent snapshot: the same empty list every render. */
const NO_PANELS: PanelSummary[] = [];

type DropTarget
  = | { kind: "card"; id: string; position: "before" | "after"; pinned: boolean }
    | { kind: "section"; pinned: boolean };

interface PanelsViewProps {
  snapshot: PanelsSnapshot | null;
  loading: boolean;
  error: string | null;
  leftPanelExpanded: boolean;
  onCreatePanel: () => void;
  onSendModify: (panelId: string, prompt: string) => void | Promise<void>;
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
 * Cards are reordered (and pinned/unpinned) by dragging: the group a card is
 * dropped into decides its pin state, and the insertion point inside that
 * group is persisted as one order. Dragging is disabled while a search narrows
 * the list, because "before which of the hidden cards" has no answer.
 */
export function PanelsView({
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
  const [openId, setOpenId] = useState<string | null>(null);
  const [modifyOnOpen, setModifyOnOpen] = useState(false);
  const [pinBusy, setPinBusy] = useState<string | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const [dragId, setDragId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null);

  // A module constant, so an absent snapshot does not hand the memos a fresh
  // array on every render.
  const panels = useMemo(() => snapshot?.panels ?? NO_PANELS, [snapshot]);
  const ordered = useMemo(() => orderPanels(panels), [panels]);
  const visible = useMemo(() => matchPanels(ordered, query), [ordered, query]);
  const open = openId ? panels.find(panel => panel.id === openId) : undefined;

  if (open) {
    return (
      <PanelFrame
        initialModify={modifyOnOpen}
        onBack={() => {
          setOpenId(null);
          setModifyOnOpen(false);
          onReload();
        }}
        onSendModify={onSendModify}
        panel={open}
      />
    );
  }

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

  function startDrag(event: ReactDragEvent<HTMLElement>, panel: PanelSummary) {
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", panel.id);
    setDragId(panel.id);
    setDropTarget(null);
  }

  function endDrag() {
    setDragId(null);
    setDropTarget(null);
  }

  function cardDropPosition(event: ReactDragEvent<HTMLElement>): "before" | "after" {
    const rect = event.currentTarget.getBoundingClientRect();
    return event.clientX < rect.left + rect.width / 2 ? "before" : "after";
  }

  function dragOverCard(event: ReactDragEvent<HTMLElement>, panel: PanelSummary) {
    if (!dragId)
      return;
    event.stopPropagation();
    event.preventDefault();
    if (event.dataTransfer)
      event.dataTransfer.dropEffect = "move";
    if (dragId === panel.id)
      return;
    const position = cardDropPosition(event);
    setDropTarget(current =>
      current?.kind === "card" && current.id === panel.id && current.position === position
        ? current
        : { kind: "card", id: panel.id, position, pinned: panel.pinned },
    );
  }

  function dropOnCard(event: ReactDragEvent<HTMLElement>, panel: PanelSummary) {
    if (!dragId)
      return;
    event.preventDefault();
    event.stopPropagation();
    if (dragId === panel.id)
      return;
    const position = cardDropPosition(event);
    const group = (panel.pinned ? pinned : rest).filter(entry => entry.id !== dragId);
    let index = group.findIndex(entry => entry.id === panel.id);
    if (index < 0)
      index = group.length;
    else if (position === "after")
      index += 1;
    void commitMove(dragId, panel.pinned, index);
  }

  function dragOverSection(event: ReactDragEvent<HTMLElement>, pinnedSection: boolean) {
    if (!dragId)
      return;
    event.preventDefault();
    if (event.dataTransfer)
      event.dataTransfer.dropEffect = "move";
    setDropTarget(current =>
      current?.kind === "section" && current.pinned === pinnedSection
        ? current
        : { kind: "section", pinned: pinnedSection },
    );
  }

  function dropOnSection(event: ReactDragEvent<HTMLElement>, pinnedSection: boolean) {
    if (!dragId)
      return;
    event.preventDefault();
    const group = (pinnedSection ? pinned : rest).filter(entry => entry.id !== dragId);
    void commitMove(dragId, pinnedSection, group.length);
  }

  function openPanel(id: string, modify = false) {
    setModifyOnOpen(modify);
    setOpenId(id);
  }

  // While dragging, keep both groups visible as drop zones: an empty pinned
  // group still has to accept "drop here to pin", and an all-pinned list still
  // has to accept "drop here to unpin".
  const showPinned = pinned.length > 0 || (dragging && dragPanel !== undefined && !dragPanel.pinned);
  const showRest = rest.length > 0 || (dragging && dragPanel !== undefined && dragPanel.pinned);
  const shared = {
    busy: pinBusy,
    canDrag,
    dragId,
    dropTarget,
    onOpen: (id: string) => openPanel(id),
    onTogglePin: (panel: PanelSummary) => void togglePin(panel),
    onModify: (panel: PanelSummary) => openPanel(panel.id, true),
    onDragStart: startDrag,
    onDragEnd: endDrag,
    onDragOverCard: dragOverCard,
    onDropCard: dropOnCard,
    onDragOverSection: dragOverSection,
    onDropSection: dropOnSection,
  };

  return (
    <section className="flex h-full min-h-0 flex-col bg-surface">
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
        <Button
          data-testid="panel-create"
          leftIcon={<Plus className="size-3.5" />}
          size="xs"
          variant="primary"
          onClick={onCreatePanel}
        >
          {t("create")}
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
                panels={rest}
                pinned={false}
                testId="panel-section-rest"
              />
            )
          : null}
      </div>
    </section>
  );
}

interface SharedSectionProps {
  busy: string | null;
  canDrag: boolean;
  dragId: string | null;
  dropTarget: DropTarget | null;
  onOpen: (id: string) => void;
  onTogglePin: (panel: PanelSummary) => void;
  onModify: (panel: PanelSummary) => void;
  onDragStart: (event: ReactDragEvent<HTMLElement>, panel: PanelSummary) => void;
  onDragEnd: () => void;
  onDragOverCard: (event: ReactDragEvent<HTMLElement>, panel: PanelSummary) => void;
  onDropCard: (event: ReactDragEvent<HTMLElement>, panel: PanelSummary) => void;
  onDragOverSection: (event: ReactDragEvent<HTMLElement>, pinned: boolean) => void;
  onDropSection: (event: ReactDragEvent<HTMLElement>, pinned: boolean) => void;
}

function PanelSection({
  busy,
  canDrag,
  dragId,
  dropHint,
  dropTarget,
  heading,
  panels,
  pinned,
  testId,
  onOpen,
  onTogglePin,
  onModify,
  onDragStart,
  onDragEnd,
  onDragOverCard,
  onDropCard,
  onDragOverSection,
  onDropSection,
}: SharedSectionProps & {
  dropHint: string;
  heading?: string;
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
      onDragOver={event => onDragOverSection(event, pinned)}
      onDrop={event => onDropSection(event, pinned)}
    >
      {heading
        ? <h2 className="mb-2 text-xs font-medium uppercase tracking-wide text-ink-muted">{heading}</h2>
        : null}
      <div className="flex flex-wrap items-stretch gap-3">
        {panels.map((panel) => {
          const Icon = PANEL_ICONS[panelIconKey(panel.icon)] ?? Puzzle;
          const broken = panel.status !== "ok";
          const cardDrop = dropTarget?.kind === "card" && dropTarget.id === panel.id ? dropTarget : null;
          const cardDragging = dragId === panel.id;
          return (
            <div
              className={cn(
                // A fixed width rather than a stretched grid track: three panels
                // should read as three cards, not as a row that is 75% empty
                // because the grid reserved a fourth column.
                "group relative flex w-76 shrink-0 flex-col gap-2 rounded-lg border border-line-soft bg-surface p-3 text-left transition-colors",
                "hover:border-line hover:bg-surface-subtle",
                canDrag && "cursor-grab active:cursor-grabbing",
                cardDragging && "opacity-50",
                cardDrop && "ring-2 ring-accent/60",
              )}
              data-drop-position={cardDrop?.position}
              data-testid="panel-card"
              draggable={canDrag}
              key={panel.id}
              onDragEnd={onDragEnd}
              onDragOver={event => onDragOverCard(event, panel)}
              onDragStart={event => onDragStart(event, panel)}
              onDrop={event => onDropCard(event, panel)}
            >
              <span
                aria-hidden
                className={cn(
                  "pointer-events-none absolute right-9 top-2 inline-flex size-6 items-center justify-center text-ink-muted opacity-50 transition-opacity group-hover:opacity-100",
                  !canDrag && "invisible",
                )}
                title={t("dragHint")}
              >
                <GripVertical className="size-3.5" />
              </span>
              <button
                className="flex min-w-0 flex-1 items-start gap-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-focus"
                onClick={() => onOpen(panel.id)}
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
                  </span>
                  <span className="mt-0.5 line-clamp-2 block min-h-10 text-xs leading-5 text-ink-muted">
                    {panel.description || panel.id}
                  </span>
                  <span className="mt-1 flex items-center gap-2 text-[11px] text-ink-muted">
                    {panel.hasBackend
                      ? <span className="rounded border border-line-soft px-1 py-px">{t("backend")}</span>
                      : null}
                    {broken
                      ? (
                          <span className="truncate text-danger" title={panel.error ?? undefined}>
                            {t(`state.${panel.status}`)}
                          </span>
                        )
                      : null}
                  </span>
                </span>
              </button>
              <div className="flex items-center justify-end border-t border-line-soft/70 pt-2">
                <button
                  className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-muted transition-colors hover:bg-surface hover:text-ink focus-visible:ring-2 focus-visible:ring-focus"
                  data-panel-modify={panel.id}
                  onClick={() => onModify(panel)}
                  title={t("modifyNamed", { title: panel.title })}
                  type="button"
                >
                  <Pencil className="size-3" />
                  {t("modify")}
                </button>
              </div>
              <button
                aria-label={panel.pinned ? t("unpin") : t("pin")}
                className={cn(
                  "absolute right-2 top-2 inline-flex size-6 items-center justify-center rounded-md text-ink-muted opacity-0 transition-opacity",
                  "hover:bg-surface hover:text-ink focus-visible:opacity-100 group-hover:opacity-100",
                  panel.pinned && "opacity-100",
                )}
                disabled={busy === panel.id}
                onClick={() => onTogglePin(panel)}
                title={panel.pinned ? t("unpin") : t("pin")}
                type="button"
              >
                {panel.pinned
                  ? <PinOff className="size-3.5" />
                  : <Pin className="size-3.5" />}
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
