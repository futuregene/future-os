import type { MessageAttachment } from "@future-os/thread-projection";
import type { RemoteAppBundle } from "../remote-peer/remotePeerClient";
import type { AppHistoryAdapter } from "./AppHistoryDialog";
import type { AppSummary } from "./appsClient";
import { Loader2, Maximize2, Pencil, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { cn } from "../../lib/cn";
import { useResolvedTheme } from "../../lib/theme";
import { useCommand } from "../keyboard/commands";
import { openRemoteApp, renewRemoteAppToken, requestRemoteAppHttp } from "../remote-peer/remotePeerClient";
import { AppHistoryButton, AppHistoryDialog, AppUndoButton } from "./AppHistoryDialog";
import { LiteAppFrame } from "./LiteAppFrame";
import { ModifyBox } from "./ModifyBox";
import { openRemoteAppCached } from "./remoteAppResources";
import { fetchRemoteLiteSources } from "./remoteLiteData";

interface RemoteAppFrameProps {
  /** The paired host that owns this app. */
  desktopId: string;
  app: AppSummary;
  active: boolean;
  fullscreen: boolean;
  onFullscreenChange: (fullscreen: boolean) => void;
  onBack: () => void;
  /**
   * History/rollback over the remote lane. Absent until the host advertises
   * the operations: the toolbar then keeps its current layout.
   */
  historyAdapter?: AppHistoryAdapter;
  /**
   * Send an in-app modification to this remote app. Passed only when the host
   * declares `apps_edit_v1`; absent leaves the Modify control out of the frame.
   */
  onSendModify?: (appId: string, prompt: string, attachments?: MessageAttachment[]) => void | Promise<void>;
}

/**
 * One app running on a paired desktop.
 *
 * The host sends the page as a self-contained HTML bundle (local CSS/JS/assets
 * inlined, plus the remote bridge) because its app runtime listens on its own
 * loopback port. The bridge turns every `/api` call into a `postMessage` up to
 * this component, which proxies it through `requestRemoteAppHttp` on the
 * ordinary remote command lane and posts the response back.
 */
export function RemoteAppFrame(props: RemoteAppFrameProps) {
  // A remote lite app has no page to bundle: paint it with the same native
  // components the local desktop uses and read its routes over the host's
  // app session lane, leaving ordinary HTML apps on the iframe/bridge path.
  if (props.app.lite) {
    const { desktopId, app, active, fullscreen, onFullscreenChange, onBack, historyAdapter, onSendModify } = props;
    return (
      <LiteAppFrame
        active={active}
        app={app}
        fetchSources={(nextApp, theme) => fetchRemoteLiteSources(desktopId, nextApp, theme)}
        fullscreen={fullscreen}
        historyAdapter={historyAdapter ?? null}
        onBack={onBack}
        onFullscreenChange={onFullscreenChange}
        onSendModify={onSendModify}
      />
    );
  }
  return <RemoteHtmlAppFrame {...props} />;
}

function RemoteHtmlAppFrame({
  desktopId,
  app,
  active,
  fullscreen,
  onFullscreenChange,
  onBack,
  historyAdapter,
  onSendModify,
}: RemoteAppFrameProps) {
  const { t } = useTranslation("apps");
  const theme = useResolvedTheme();
  const [bundle, setBundle] = useState<RemoteAppBundle | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [modifyOpen, setModifyOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyUndo, setHistoryUndo] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const tokenRef = useRef("");
  tokenRef.current = bundle?.token ?? "";
  const renewingRef = useRef(false);
  const lastRenewRef = useRef(0);
  const hasBundle = bundle !== null;
  // A draft app is still the scaffold `future app new` wrote: show the
  // building placeholder and wait for the list snapshot to clear the flag.
  const building = app.draft === true;
  const canModify = onSendModify !== undefined;

  useEffect(() => {
    let alive = true;
    setBundle(null);
    setError(null);
    setLoaded(false);
    if (building)
      return () => { alive = false; };
    openRemoteAppCached(desktopId, app.id, themeRef.current)
      .then((next) => {
        if (alive)
          setBundle(next);
      })
      .catch((caught) => {
        if (alive)
          setError(caught instanceof Error ? caught.message : String(caught));
      });
    return () => {
      alive = false;
    };
  }, [desktopId, app.id, app.draft, building, nonce]);

  const postToFrame = useCallback((message: unknown) => {
    const frame = iframeRef.current;
    if (!frame?.contentWindow || !hasBundle)
      return;
    frame.contentWindow.postMessage(message, "*");
  }, [hasBundle]);

  const isFrameMessage = useCallback((event: MessageEvent) => {
    const frame = iframeRef.current;
    return Boolean(frame?.contentWindow && event.source === frame.contentWindow);
  }, []);

  // The bridge asks this component to perform one app HTTP request. The
  // response carries base64url bytes; the bridge turns it back into a Response.
  useEffect(() => {
    if (!hasBundle)
      return;
    const onMessage = (event: MessageEvent) => {
      if (!isFrameMessage(event))
        return;
      const data = event.data as {
        type?: unknown;
        requestId?: unknown;
        request?: { method?: unknown; path?: unknown; headers?: unknown; body?: unknown } | null;
        key?: unknown;
        code?: unknown;
        altKey?: unknown;
        ctrlKey?: unknown;
        metaKey?: unknown;
        shiftKey?: unknown;
        repeat?: unknown;
      } | null;
      if (!data || typeof data !== "object")
        return;
      if (data.type === "future-app:key" && typeof data.key === "string") {
        window.dispatchEvent(new KeyboardEvent("keydown", {
          key: data.key,
          code: typeof data.code === "string" ? data.code : "",
          altKey: data.altKey === true,
          ctrlKey: data.ctrlKey === true,
          metaKey: data.metaKey === true,
          shiftKey: data.shiftKey === true,
          repeat: data.repeat === true,
          bubbles: true,
          cancelable: true,
        }));
        return;
      }
      if (data.type === "future-app:unauthorized") {
        const now = Date.now();
        if (renewingRef.current || now - lastRenewRef.current < 5000)
          return;
        renewingRef.current = true;
        lastRenewRef.current = now;
        renewRemoteAppToken(desktopId, app.id)
          .catch(() => openRemoteApp(desktopId, app.id, themeRef.current).then(next => next.token))
          .then((token) => {
            tokenRef.current = token;
            setBundle(current => (current ? { ...current, token } : current));
            const frame = iframeRef.current;
            frame?.contentWindow?.postMessage({ type: "future-app:token", token }, "*");
          })
          .catch(() => {})
          .finally(() => {
            renewingRef.current = false;
          });
        return;
      }
      if (data.type !== "future-remote-app:request" || typeof data.requestId !== "string")
        return;
      const requestId = data.requestId;
      const request = data.request ?? {};
      const headers: Record<string, string> = {};
      if (request.headers && typeof request.headers === "object") {
        for (const [name, value] of Object.entries(request.headers as Record<string, unknown>)) {
          if (typeof value === "string")
            headers[name] = value;
        }
      }
      requestRemoteAppHttp(desktopId, app.id, tokenRef.current, {
        method: typeof request.method === "string" ? request.method : "GET",
        path: typeof request.path === "string" ? request.path : "/",
        headers,
        ...(typeof request.body === "string" ? { body: request.body } : {}),
      })
        .then((response) => {
          const frame = iframeRef.current;
          frame?.contentWindow?.postMessage({ type: "future-remote-app:response", requestId, response }, "*");
        })
        .catch((caught) => {
          const frame = iframeRef.current;
          const message = caught instanceof Error ? caught.message : String(caught);
          frame?.contentWindow?.postMessage({ type: "future-remote-app:reject", requestId, error: message }, "*");
        });
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [app.id, hasBundle, desktopId, isFrameMessage]);

  useEffect(() => {
    if (!loaded || !hasBundle)
      return;
    postToFrame({ type: "future-app:theme", theme });
  }, [theme, loaded, hasBundle, postToFrame]);

  useEffect(() => {
    if (!loaded || !hasBundle)
      return;
    postToFrame({ type: "future-app:visibility", active });
  }, [active, loaded, hasBundle, postToFrame]);

  const leaveFullscreen = useCallback(() => onFullscreenChange(false), [onFullscreenChange]);
  const toggleFullscreen = useCallback(() => onFullscreenChange(!fullscreen), [fullscreen, onFullscreenChange]);
  const closeModify = useCallback(() => setModifyOpen(false), []);

  useEffect(() => {
    setModifyOpen(false);
    setHistoryOpen(false);
    setHistoryUndo(false);
  }, [app.id]);
  useEffect(() => {
    if (!active) {
      setModifyOpen(false);
      setHistoryOpen(false);
      setHistoryUndo(false);
    }
  }, [active]);

  useCommand("apps.fullscreen", toggleFullscreen, active);
  useCommand("apps.back", () => {
    if (fullscreen) {
      leaveFullscreen();
      return;
    }
    if (modifyOpen) {
      closeModify();
      return;
    }
    onBack();
  }, active);

  return (
    <section
      aria-label={app.title}
      className={cn(
        "flex flex-col bg-surface",
        fullscreen ? "fixed inset-0 z-50" : "h-full min-h-0",
      )}
      data-fullscreen={fullscreen ? "true" : undefined}
    >
      {fullscreen
        ? null
        : (
            <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line-soft px-3">
              <Button aria-label={t("back")} size="xs" variant="ghost" onClick={onBack}>
                <X className="size-4" />
              </Button>
              <div className="min-w-0 flex-1">
                <h1 className="truncate text-sm font-semibold text-ink">{app.title}</h1>
                {app.description
                  ? <p className="truncate text-xs text-ink-muted">{app.description}</p>
                  : null}
              </div>
              {!building && canModify
                ? (
                    <Button
                      aria-label={t("modify")}
                      data-testid="remote-app-modify-button"
                      leftIcon={<Pencil className="size-3.5" />}
                      size="xs"
                      title={t("modifyNamed", { title: app.title })}
                      variant={modifyOpen ? "primary" : "ghost"}
                      onClick={() => {
                        if (modifyOpen)
                          closeModify();
                        else
                          setModifyOpen(true);
                      }}
                    >
                      {t("modify")}
                    </Button>
                  )
                : null}
              {historyAdapter
                ? (
                    <>
                      <AppHistoryButton
                        onClick={() => {
                          setHistoryUndo(false);
                          setHistoryOpen(true);
                        }}
                      />
                      <AppUndoButton
                        onClick={() => {
                          setHistoryUndo(true);
                          setHistoryOpen(true);
                        }}
                      />
                    </>
                  )
                : null}
              <Button
                aria-label={t("reload")}
                size="xs"
                variant="ghost"
                onClick={() => setNonce(value => value + 1)}
              >
                <RefreshCw className="size-3.5" />
              </Button>
              <Button
                aria-label={t("fullscreen")}
                size="xs"
                title={t("fullscreen")}
                variant="ghost"
                onClick={toggleFullscreen}
              >
                <Maximize2 className="size-3.5" />
              </Button>
            </header>
          )}
      <div className="relative min-h-0 flex-1" data-testid="remote-app-frame-area">
        {building
          ? (
              <div
                className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center"
                data-testid="remote-app-building"
              >
                <Loader2 className="size-5 animate-spin text-accent" />
                <p className="text-sm font-medium text-ink">{t("building.title")}</p>
                <p className="max-w-sm text-xs leading-5 text-ink-muted">{t("building.body")}</p>
              </div>
            )
          : null}
        {!building && error
          ? (
              <div className="flex h-full items-center justify-center p-8">
                <div className="max-w-md space-y-2 text-center">
                  <p className="text-sm font-medium text-ink">{t("frameError")}</p>
                  <p className="text-xs text-ink-muted">{error}</p>
                  <Button size="sm" variant="secondary" onClick={() => setNonce(value => value + 1)}>
                    {t("retry")}
                  </Button>
                </div>
              </div>
            )
          : null}
        {!building && !error && !bundle
          ? (
              <div className="absolute inset-0 flex items-center justify-center gap-2 text-xs text-ink-muted">
                <Loader2 className="size-3.5 animate-spin" />
                <span>{t("loading")}</span>
              </div>
            )
          : null}
        {!building && !error && bundle
          ? (
              <iframe
                className="size-full border-0 bg-surface"
                data-testid="remote-app-frame"
                key={`${desktopId}:${app.id}:${nonce}`}
                onLoad={() => setLoaded(true)}
                ref={iframeRef}
                sandbox="allow-scripts allow-forms allow-modals allow-downloads allow-popups"
                srcDoc={bundle.html}
                title={app.title}
              />
            )
          : null}
        {onSendModify
          ? (
              <ModifyBox
                annotate
                app={app}
                frameKey={`${desktopId}:${app.id}:${nonce}`}
                frameReady={loaded && hasBundle}
                isFrameMessage={isFrameMessage}
                onClose={closeModify}
                onSend={(appId, prompt, attachments) => {
                  setModifyOpen(false);
                  return onSendModify(appId, prompt, attachments);
                }}
                open={modifyOpen && canModify && !building && !error}
                postToFrame={postToFrame}
              />
            )
          : null}
      </div>
      {historyAdapter
        ? (
            <AppHistoryDialog
              adapter={historyAdapter}
              app={app}
              open={active && historyOpen && !building}
              startWithPrevious={historyUndo}
              onClose={() => {
                setHistoryOpen(false);
                setHistoryUndo(false);
              }}
              onRolledBack={() => setNonce(value => value + 1)}
            />
          )
        : null}
    </section>
  );
}
