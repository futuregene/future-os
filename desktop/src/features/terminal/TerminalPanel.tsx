import type { ErrorInfo, ReactNode } from "react";
/**
 * The terminal panel: tab strip, mounted view, and the notices a terminal needs
 * (exited shell, missing session, failed working directory, reconnecting).
 *
 * Only the active tab is mounted, exactly like opencode: switching tabs or
 * collapsing the panel serializes the screen into the tab store and closes the
 * socket, while the shell keeps running on the Rust side.
 */
import type { TerminalApi } from "./api";
import type { TerminalTransport } from "./transport";
import type { TerminalPanelController } from "./useTerminalPanel";
import type { TerminalTabsController } from "./useTerminalTabs";
import { Loader2, Maximize2, Minimize2, PanelBottom, PanelRight, Plus, RotateCcw, X } from "lucide-react";
import { Component, lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconButton } from "../../components/ui/IconButton";
import { cn } from "../../lib/cn";
import { RemoteStandbyNotice } from "../remote-peer/RemoteStandbyNotice";
import { remoteTerminalApi, remoteTerminalScope } from "./api";
import { localTransport } from "./localTransport";
import { terminalPanelLabel } from "./panelLabel";
import { remoteTerminalTransport } from "./remoteTerminal";
import { defaultTitle, useTerminalTabs } from "./useTerminalTabs";

/** xterm is heavy; the panel is the only consumer, so it loads on first open. */
const TerminalView = lazy(() => import("./TerminalView").then(module => ({ default: module.TerminalView })));

export interface TerminalPanelProps {
  threadId: string;
  panel: TerminalPanelController;
  /** Which machine owns the shells. Defaults to this one. */
  transport?: TerminalTransport;
  /** The host's name, shown while the shell is not on this machine. */
  hostLabel?: string;
}

/** This machine's terminal panel: the app's own shells over loopback. */
export function TerminalPanel({ threadId, panel, transport, hostLabel }: TerminalPanelProps) {
  const tabs = useTerminalTabs(threadId);
  return (
    <TerminalPanelShell
      hostLabel={hostLabel}
      panel={panel}
      tabs={tabs}
      transport={transport ?? localTransport}
    />
  );
}

export interface RemoteTerminalPanelProps {
  desktopId: string;
  sessionId: string;
  panel: TerminalPanelController;
  /** The host's name, so a tab strip never reads as this machine's. */
  hostLabel: string;
  /**
   * Another paired device drives the host, so every terminal command would be
   * refused with `superseded` until this machine takes it back.
   */
  held?: boolean;
  /** Who holds the host, when it said who it is. */
  holderName?: string | null;
  /** Ask the host to let this computer drive it again. */
  onTakeControl?: () => Promise<unknown> | void;
}

/**
 * A paired desktop's terminal panel.
 *
 * Same panel, same tab controller, different owner: the shells run on that
 * machine, in that conversation's directory, and closing the conversation here
 * only detaches this view. The tab state is namespaced per host and session so
 * switching machines cannot adopt another conversation's tabs.
 */
export function RemoteTerminalPanel({
  desktopId,
  sessionId,
  panel,
  hostLabel,
  held = false,
  holderName = null,
  onTakeControl,
}: RemoteTerminalPanelProps) {
  const api = useMemo<TerminalApi>(() => remoteTerminalApi(desktopId, sessionId), [desktopId, sessionId]);
  const transport = useMemo(
    () => remoteTerminalTransport(desktopId),
    [desktopId],
  );
  const tabs = useTerminalTabs(remoteTerminalScope(desktopId, sessionId), api, { enabled: !held });
  return (
    <TerminalPanelShell
      held={held}
      holderName={holderName}
      hostLabel={hostLabel}
      onTakeControl={onTakeControl}
      panel={panel}
      tabs={tabs}
      transport={transport}
    />
  );
}

interface TerminalPanelShellProps {
  panel: TerminalPanelController;
  tabs: TerminalTabsController;
  transport: TerminalTransport;
  hostLabel?: string;
  /** The host is driven by another device: say who, and offer to take over. */
  held?: boolean;
  holderName?: string | null;
  onTakeControl?: () => Promise<unknown> | void;
}

/**
 * How a tab's *first* attach is going, per tab.
 *
 * A shell that has never streamed looks exactly like a broken one, so the panel
 * says which it is: a spinner while the first attach is in flight, and a
 * failure with a retry once repeated attempts have not connected. A drop after
 * a working session is a different thing (the reconnecting badge) and never
 * counts here.
 */
interface TabConnection {
  everConnected: boolean;
  failures: number;
}

/** Failed first-attach attempts before the panel calls the start failed. */
const CONNECT_ATTEMPT_LIMIT = 3;

function TerminalPanelShell({ panel, tabs, transport, hostLabel, held = false, holderName = null, onTakeControl }: TerminalPanelShellProps) {
  const { t } = useTranslation("terminal");
  // Transient transport notice per tab, cleared when it reconnects.
  const [notices, setNotices] = useState<Record<string, string | undefined>>({});
  const [connections, setConnections] = useState<Record<string, TabConnection | undefined>>({});
  // Bumped to remount the view after a failed start, so the retry opens a fresh
  // connection instead of waiting out the view's own backoff schedule.
  const [reconnects, setReconnects] = useState<Record<string, number | undefined>>({});
  const autoCreatedRef = useRef(false);

  const activeId = tabs.activeId;
  const activeTab = tabs.activeTab;
  const exitCode = activeTab?.exitCode;
  const showExitBar = !held && Boolean(activeTab) && !activeTab?.missing && exitCode !== undefined && exitCode !== null;

  const connection = activeId ? connections[activeId] : undefined;
  // Starting, running and failed are three different pictures of the same
  // panel; before this, all three were a blank screen (issue #1519).
  const connectFailed = Boolean(activeTab)
    && !connection?.everConnected
    && (connection?.failures ?? 0) >= CONNECT_ATTEMPT_LIMIT;
  const connecting = Boolean(activeTab) && !connection?.everConnected && !connectFailed;

  const retryConnection = (id: string) => {
    setConnections((previous) => {
      const next = { ...previous };
      delete next[id];
      return next;
    });
    setReconnects(previous => ({ ...previous, [id]: (previous[id] ?? 0) + 1 }));
  };
  const noteConnected = (id: string) => {
    setConnections(previous => ({ ...previous, [id]: { everConnected: true, failures: 0 } }));
  };
  const noteDropped = (id: string) => {
    setConnections((previous) => {
      const current = previous[id];
      // A drop after a working session is the reconnecting badge's business.
      if (current?.everConnected)
        return previous;
      return { ...previous, [id]: { everConnected: false, failures: (current?.failures ?? 0) + 1 } };
    });
  };

  // Opening the panel with no tabs starts one — the only case where the UI
  // creates a shell without the user pressing "+". A held host refuses the
  // create, so wait until control returns before asking.
  useEffect(() => {
    if (!panel.open || held) {
      autoCreatedRef.current = false;
      return;
    }
    if (!tabs.ready || tabs.creating || tabs.tabs.length > 0 || tabs.createError)
      return;
    if (autoCreatedRef.current)
      return;
    autoCreatedRef.current = true;
    void tabs.create();
  }, [panel, tabs, held]);

  // One drag handler for both docks: the panel is a row at the bottom and a
  // column on the right, and the pointer moves along the axis its edge faces.
  const dockedRight = panel.dock === "right";
  const startResize = (event: React.PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    const startX = event.clientX;
    const startY = event.clientY;
    const startWidth = panel.width;
    const startHeight = panel.height;
    const onMove = (move: PointerEvent) => {
      if (dockedRight)
        panel.setWidth(startWidth + (startX - move.clientX));
      else
        panel.setHeight(startHeight + (startY - move.clientY));
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  // Collapsing hides the panel; the controller also hands the caret back to the
  // composer (see `useTerminalPanel`).
  const collapse = () => panel.setOpen(false);

  // The edge decides the border and which axis sizes the panel; maximized it is
  // neither, because the shell's flex layout gives it the whole content area.
  const frameClass = panel.maximized
    ? "min-h-0 min-w-0 flex-1"
    : cn("min-h-0 min-w-0 shrink-0", dockedRight
        ? "h-full border-l border-line-soft"
        : "border-t border-line-soft");

  return (
    <section
      aria-label={t("title")}
      className={cn("relative flex flex-col bg-surface-panel", frameClass)}
      data-component="terminal-panel"
      data-dock={panel.maximized ? "maximized" : panel.dock}
      style={panel.maximized
        ? undefined
        : dockedRight ? { width: panel.width } : { height: panel.height }}
    >
      {panel.maximized
        ? null
        : dockedRight
          ? (
              <div
                aria-label={t("resize")}
                aria-orientation="vertical"
                className="absolute inset-y-0 -left-1 z-20 w-2 cursor-col-resize"
                onPointerDown={startResize}
                role="separator"
              />
            )
          : (
              <div
                aria-label={t("resize")}
                aria-orientation="horizontal"
                className="absolute -top-1 left-0 z-20 h-2 w-full cursor-row-resize"
                onPointerDown={startResize}
                role="separator"
              />
            )}
      <header className="flex h-9 shrink-0 items-center gap-1 border-b border-line-soft px-2">
        <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto" role="tablist">
          {tabs.tabs.map(tab => (
            <div
              className={cn(
                "group flex h-7 shrink-0 items-center gap-1 rounded-md border border-transparent pl-2 pr-1 text-xs",
                tab.id === activeId
                  ? "border-line bg-surface text-ink"
                  : "text-ink-soft hover:bg-surface-subtle hover:text-ink",
              )}
              key={tab.id}
            >
              <button
                aria-selected={tab.id === activeId}
                className="max-w-40 truncate"
                onClick={() => tabs.setActive(tab.id)}
                role="tab"
                title={tab.title}
                type="button"
              >
                {tab.title || defaultTitle(tab.titleNumber || 1)}
                {tab.missing ? ` · ${t("endedShort")}` : ""}
              </button>
              <button
                aria-label={t("closeTab", { title: tab.title || defaultTitle(tab.titleNumber || 1) })}
                className="rounded p-0.5 text-ink-muted opacity-0 transition-opacity hover:bg-surface-subtle hover:text-ink group-hover:opacity-100 focus-visible:opacity-100 disabled:opacity-30"
                disabled={held}
                onClick={() => void tabs.close(tab.id)}
                title={t("closeTab", { title: tab.title || defaultTitle(tab.titleNumber || 1) })}
                type="button"
              >
                <X className="size-3" />
              </button>
            </div>
          ))}
          <IconButton
            className="size-7 shrink-0"
            disabled={held || tabs.creating || Boolean(tabs.error)}
            icon={tabs.creating ? <Loader2 className="size-3.5 animate-spin" /> : <Plus className="size-3.5" />}
            label={t("newTab")}
            onClick={() => void tabs.create()}
          />
        </div>
        {activeTab?.cwd
          ? (
              // Which project this shell runs in. The tab title is the shell's
              // own name (`zsh`), which attributes the output to nothing, and
              // the panel may be on another machine's host — so the directory
              // belongs in the header, next to the host badge (issue #1538).
              <span
                className="max-w-48 shrink-0 truncate font-mono text-2xs text-ink-muted"
                data-component="terminal-cwd"
                dir="ltr"
                title={t("workingDirectory", { path: activeTab.cwd })}
              >
                {activeTab.cwd}
              </span>
            )
          : null}
        {hostLabel
          ? (
              <span
                className="shrink-0 rounded border border-line px-1.5 py-0.5 text-2xs text-ink-muted"
                title={t("onHost", { host: hostLabel })}
              >
                {t("onHost", { host: hostLabel })}
              </span>
            )
          : null}
        {/* A right dock is offered only while the window can host the column
            and the panel is drawn at its docked size: a button that silently
            does nothing is worse than no button. */}
        {panel.canDockRight && !panel.maximized
          ? (
              <IconButton
                className="size-7 shrink-0"
                icon={dockedRight ? <PanelBottom className="size-3.5" /> : <PanelRight className="size-3.5" />}
                label={dockedRight ? t("dockBottom") : t("dockRight")}
                onClick={panel.toggleDock}
              />
            )
          : null}
        <IconButton
          className="size-7 shrink-0"
          icon={panel.maximized ? <Minimize2 className="size-3.5" /> : <Maximize2 className="size-3.5" />}
          label={panel.maximized ? t("restore") : t("maximize")}
          onClick={panel.toggleMaximized}
        />
        <IconButton
          className="size-7 shrink-0"
          icon={<X className="size-3.5" />}
          label={terminalPanelLabel(t, true, panel.shortcut)}
          onClick={collapse}
        />
      </header>

      <div className="flex min-h-0 flex-1 flex-col">
        {!held && tabs.createError
          ? <ErrorBar tabs={tabs} />
          : null}
        {showExitBar
          ? (
              <div className="flex shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-surface px-3 py-1 text-xs text-ink-soft">
                <span>{t("processExited", { code: exitCode })}</span>
                <button
                  className="inline-flex items-center gap-1 rounded-md border border-line px-2 py-0.5 text-xs text-ink-soft hover:bg-surface-subtle"
                  onClick={() => activeTab && void tabs.restart(activeTab.id)}
                  type="button"
                >
                  <RotateCcw className="size-3" />
                  {t("restart")}
                </button>
              </div>
            )
          : null}

        <div className="relative min-h-0 flex-1">
          {held
            ? (
                <div
                  className="flex h-full items-center justify-center p-4"
                  data-component="terminal-standby"
                >
                  <RemoteStandbyNotice holderName={holderName} onTakeControl={onTakeControl} />
                </div>
              )
            : null}
          {!held && tabs.error
            ? <Notice tone="danger" title={t("serverUnavailable")} description={tabs.error} />
            : null}
          {!held && !tabs.error && activeTab?.missing
            ? (
                <Notice
                  tone="warning"
                  title={t("sessionEnded")}
                  description={t("sessionEndedHint")}
                  actions={(
                    <button
                      className="rounded-md border border-warning-line bg-warning-soft px-2 py-1 text-xs font-medium text-warning"
                      onClick={() => void tabs.restart(activeTab.id)}
                      type="button"
                    >
                      {t("restart")}
                    </button>
                  )}
                />
              )
            : null}
          {!held && !tabs.error && !activeTab
            ? (
                <Notice
                  tone={tabs.createError ? "warning" : "neutral"}
                  title={tabs.createError ? t("createFailed") : t("emptyTitle")}
                  description={tabs.createError ? undefined : t("emptyHint")}
                  actions={tabs.createError
                    ? undefined
                    : (
                        <button
                          className="rounded-md border border-line px-2 py-1 text-xs text-ink-soft hover:bg-surface-subtle"
                          onClick={() => void tabs.create()}
                          type="button"
                        >
                          {t("newTab")}
                        </button>
                      )}
                />
              )
            : null}

          {!held && notices[activeId ?? ""]
            ? (
                <div className="absolute bottom-1 left-2 z-10 rounded bg-surface/90 px-2 py-0.5 text-2xs text-ink-muted">
                  {t("reconnecting")}
                </div>
              )
            : null}

          {!held && activeTab
            ? (
                <div className="absolute inset-0">
                  <Suspense
                    fallback={(
                      <div className="flex items-center gap-2 p-3 text-xs text-ink-muted">
                        <Loader2 className="size-3.5 animate-spin" />
                        {t("loading")}
                      </div>
                    )}
                  >
                    <TerminalBoundary>
                      <TerminalView
                        autoFocus
                        key={`${activeTab.id}:${reconnects[activeTab.id] ?? 0}`}
                        transport={transport}
                        onConnect={() => {
                          setNotice(setNotices, activeTab.id, undefined);
                          noteConnected(activeTab.id);
                        }}
                        onDisconnected={() => {
                          setNotice(setNotices, activeTab.id, "disconnected");
                          noteDropped(activeTab.id);
                        }}
                        onExit={code => tabs.markExit(activeTab.id, code)}
                        onMissing={() => tabs.markMissing(activeTab.id)}
                        onPersist={patch => tabs.save(activeTab.id, patch)}
                        tab={activeTab}
                      />
                    </TerminalBoundary>
                  </Suspense>
                </div>
              )
            : null}

          {/* The first attach, said out loud: a spinner instead of an empty
              screen, and a way out once attempts keep failing. Non-interactive
              so the terminal can still be clicked into while it connects. */}
          {!held && connecting
            ? (
                <div
                  className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center gap-2 text-xs text-ink-muted"
                  data-component="terminal-starting"
                >
                  <Loader2 className="size-3.5 animate-spin" />
                  {t("loading")}
                </div>
              )
            : null}
          {!held && connectFailed && activeTab
            ? (
                <Notice
                  tone="danger"
                  title={t("connectFailed")}
                  description={t("connectFailedHint")}
                  actions={(
                    <button
                      className="rounded-md border border-line bg-surface px-2 py-1 text-xs font-medium text-ink-soft hover:bg-surface-subtle"
                      onClick={() => retryConnection(activeTab.id)}
                      type="button"
                    >
                      {t("retry")}
                    </button>
                  )}
                />
              )
            : null}
        </div>
      </div>
    </section>
  );
}

/** Create failures render as a bar so an existing tab stays visible. */
function ErrorBar({ tabs }: { tabs: TerminalTabsController }) {
  const { t } = useTranslation("terminal");
  const error = tabs.createError;
  if (!error)
    return null;
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-warning-line bg-warning-soft px-3 py-1 text-xs text-warning">
      <span className="font-medium">{t("createFailed")}</span>
      <span className="min-w-0 flex-1 truncate text-ink-soft" title={error.message}>{error.message}</span>
      <button
        className="rounded-md border border-line bg-surface px-2 py-0.5 text-xs font-medium text-ink-soft hover:bg-surface-subtle"
        onClick={() => void tabs.retry()}
        type="button"
      >
        {t("retry")}
      </button>
      <button
        className="rounded-md px-2 py-0.5 text-xs text-ink-muted hover:text-ink"
        onClick={tabs.dismissCreateError}
        type="button"
      >
        {t("dismiss")}
      </button>
    </div>
  );
}

/** A chunk-load or render failure inside the terminal must not blank the app. */
class TerminalBoundary extends Component<{ children: ReactNode }, { message: string | null }> {
  override state: { message: string | null } = { message: null };

  static getDerivedStateFromError(error: unknown): { message: string | null } {
    return { message: error instanceof Error ? error.message : String(error) };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error("terminal view failed", error, info.componentStack);
  }

  override render(): ReactNode {
    if (this.state.message !== null)
      return <div className="p-3 text-xs text-danger">{this.state.message}</div>;
    return this.props.children;
  }
}

function Notice(props: {
  tone: "neutral" | "warning" | "danger" | "info";
  title: string;
  description?: string;
  actions?: ReactNode;
}) {
  const tones = {
    neutral: "text-ink-soft",
    info: "text-info",
    warning: "text-warning",
    danger: "text-danger",
  } as const;
  return (
    // Above the mounted screen (the terminal's own background is opaque, so a
    // notice painted under it is a notice nobody can see), yet transparent to
    // the mouse except for its own text and actions: the final screen of a
    // session the server lost must stay selectable.
    <div className="pointer-events-none absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 px-6 text-center">
      <div className={cn("pointer-events-auto text-sm font-medium", tones[props.tone])}>{props.title}</div>
      {props.description ? <div className="pointer-events-auto max-w-xl text-xs text-ink-muted">{props.description}</div> : null}
      {props.actions ? <div className="pointer-events-auto flex items-center gap-2">{props.actions}</div> : null}
    </div>
  );
}

type NoticeSetter = React.Dispatch<React.SetStateAction<Record<string, string | undefined>>>;

function setNotice(setter: NoticeSetter, id: string, value: string | undefined): void {
  setter(previous => (previous[id] === value ? previous : { ...previous, [id]: value }));
}
