import type { PanelsSnapshot, PanelSummary } from "./panelsClient";
import { ChevronLeft, Pin, PinOff, Plus, Puzzle, RefreshCw, Search, TriangleAlert } from "lucide-react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";
import { cn } from "../../lib/cn";
import { PanelFrame } from "./PanelFrame";
import { PANEL_ICONS, panelIconKey } from "./panelIcons";
import { matchPanels, orderPanels, setPanelPinned } from "./panelsClient";

/** Absent snapshot: the same empty list every render. */
const NO_PANELS: PanelSummary[] = [];

interface PanelsViewProps {
  snapshot: PanelsSnapshot | null;
  loading: boolean;
  error: string | null;
  leftPanelExpanded: boolean;
  onReload: () => void;
  onToggleLeftPanel: () => void;
}

/**
 * The panel list: search, pin, open.
 *
 * Opening happens in place rather than in a route: a panel is a place you step
 * into and step back out of, and the list behind it keeps its query and scroll
 * position. `openId` therefore survives a reload of the frame, which is what
 * "reload this panel" means to the person using it.
 */
export function PanelsView({
  snapshot,
  loading,
  error,
  leftPanelExpanded,
  onReload,
  onToggleLeftPanel,
}: PanelsViewProps) {
  const { t } = useTranslation("panels");
  const [query, setQuery] = useState("");
  const [openId, setOpenId] = useState<string | null>(null);
  const [pinBusy, setPinBusy] = useState<string | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);

  // A module constant, so an absent snapshot does not hand the memos a fresh
  // array on every render.
  const panels = useMemo(() => snapshot?.panels ?? NO_PANELS, [snapshot]);
  const ordered = useMemo(() => orderPanels(panels), [panels]);
  const visible = useMemo(() => matchPanels(ordered, query), [ordered, query]);
  const open = openId ? panels.find(panel => panel.id === openId) : undefined;

  if (open) {
    return (
      <PanelFrame
        panel={open}
        onBack={() => {
          setOpenId(null);
          onReload();
        }}
      />
    );
  }

  const pinned = visible.filter(panel => panel.pinned);
  const rest = visible.filter(panel => !panel.pinned);
  const searching = query.trim().length > 0;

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
          ? <EmptyState />
          : null}

        {panels.length > 0 && visible.length === 0
          ? (
              <p className="py-10 text-center text-sm text-ink-muted">
                {t("noMatches", { query: query.trim() })}
              </p>
            )
          : null}

        {pinned.length > 0
          ? (
              <PanelSection
                busy={pinBusy}
                heading={searching ? t("pinnedMatches") : t("pinned")}
                onOpen={setOpenId}
                onTogglePin={panel => void togglePin(panel)}
                panels={pinned}
              />
            )
          : null}
        {rest.length > 0
          ? (
              <PanelSection
                busy={pinBusy}
                heading={pinned.length > 0 && !searching ? t("allPanels") : undefined}
                onOpen={setOpenId}
                onTogglePin={panel => void togglePin(panel)}
                panels={rest}
              />
            )
          : null}
      </div>
    </section>
  );
}

function PanelSection({
  busy,
  heading,
  panels,
  onOpen,
  onTogglePin,
}: {
  busy: string | null;
  heading?: string;
  panels: PanelSummary[];
  onOpen: (id: string) => void;
  onTogglePin: (panel: PanelSummary) => void;
}) {
  const { t } = useTranslation("panels");
  return (
    <div className="mb-6">
      {heading
        ? <h2 className="mb-2 text-xs font-medium uppercase tracking-wide text-ink-muted">{heading}</h2>
        : null}
      {/* Cards fill the row they are in, and the row fills the page: with two
          or three panels a fixed card width left most of the window empty,
          which read as an unfinished page rather than as a short list. */}
      <div className="grid grid-cols-[repeat(auto-fit,minmax(17rem,1fr))] gap-3">
        {panels.map((panel) => {
          const Icon = PANEL_ICONS[panelIconKey(panel.icon)] ?? Puzzle;
          const broken = panel.status !== "ok";
          return (
            <div
              className={cn(
                "group relative flex w-full flex-col gap-2 rounded-lg border border-line-soft bg-surface p-3 text-left transition-colors",
                "hover:border-line hover:bg-surface-subtle",
              )}
              data-testid="panel-card"
              key={panel.id}
            >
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
                  <span className="mt-0.5 line-clamp-2 block min-h-10 max-w-184 text-xs leading-5 text-ink-muted">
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
      </div>
    </div>
  );
}

function EmptyState() {
  const { t } = useTranslation("panels");
  return (
    <div className="mx-auto max-w-md py-16 text-center">
      <div className="mx-auto mb-3 inline-flex size-10 items-center justify-center rounded-lg border border-line-soft bg-surface-subtle text-ink-muted">
        <Plus className="size-5" />
      </div>
      <p className="text-sm font-medium text-ink">{t("empty.title")}</p>
      <p className="mt-1 text-xs leading-5 text-ink-muted">{t("empty.body")}</p>
      <code className="mt-3 inline-block rounded-md border border-line-soft bg-surface-subtle px-2 py-1 text-[11px] text-ink-soft">
        {t("empty.example")}
      </code>
    </div>
  );
}
