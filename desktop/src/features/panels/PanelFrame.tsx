import type { PanelSummary } from "./panelsClient";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ExternalLink, Maximize2, Minimize2, RefreshCw, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { openExternalUrl } from "../../integrations/storage/files";
import { cn } from "../../lib/cn";
import { useResolvedTheme } from "../../lib/theme";
import { openPanel } from "./panelsClient";

interface PanelFrameProps {
  panel: PanelSummary;
  onBack: () => void;
}

/**
 * One panel, filling the main column — or the whole window, in fullscreen.
 *
 * The iframe is a separate origin (`http://127.0.0.1:<port>`), so the panel's
 * script cannot reach Tauri's IPC or this app's storage — that is the whole
 * point of hosting it outside. `sandbox` keeps it from navigating the app's own
 * window; `allow-same-origin` is required because the panel's own pages and its
 * API share the port and the runtime reads its session from `sessionStorage`.
 *
 * The URL carries the session token in its fragment, which the injected runtime
 * moves into `sessionStorage` and strips from the address bar. It is minted per
 * open, so a reload reuses it (`sessionStorage` survives) and reopening the
 * panel from the list mints a new one.
 *
 * Fullscreen covers both senses at once, because either one alone feels
 * broken: the page takes the window (the rail and the app's chrome step aside)
 * and the window goes native-fullscreen, so the OS title bar goes too. The
 * document is never remounted — only the wrapper's class changes — so a panel
 * keeps its scroll position and its running work. `Esc` leaves, which is the
 * key a reader reaches for; leaving the panel leaves fullscreen with it.
 */
export function PanelFrame({ panel, onBack }: PanelFrameProps) {
  const { t } = useTranslation("panels");
  const theme = useResolvedTheme();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  /**
   * Whether *we* put the window into native fullscreen. A reader who was
   * already fullscreen (the macOS green button) must be left there when they
   * close the panel, so leaving only undoes what this button did.
   */
  const enteredNativeRef = useRef(false);

  useEffect(() => {
    let alive = true;
    setUrl(null);
    setError(null);
    setLoaded(false);
    openPanel(panel.id, theme)
      .then((next) => {
        if (alive)
          setUrl(next);
      })
      .catch((caught) => {
        if (alive)
          setError(caught instanceof Error ? caught.message : String(caught));
      });
    return () => {
      alive = false;
    };
  }, [panel.id, theme, nonce]);

  const leaveFullscreen = useCallback(() => {
    setFullscreen(false);
    if (!enteredNativeRef.current)
      return;
    enteredNativeRef.current = false;
    // Best effort: a refusal leaves the app's own full page in place, which is
    // still the reader's intended view.
    void getCurrentWindow().setFullscreen(false).catch(() => {});
  }, []);

  const toggleFullscreen = useCallback(() => {
    if (fullscreen) {
      leaveFullscreen();
      return;
    }
    setFullscreen(true);
    // The window half is best effort — the panel's own full-window page is
    // what the button promises, and that part cannot fail. A window already in
    // native fullscreen stays as it is (`toggle` is not used for that reason:
    // it would *undo* the reader's own fullscreen).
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
  }, [fullscreen, leaveFullscreen]);

  useEffect(() => {
    if (!fullscreen)
      return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape")
        return;
      event.preventDefault();
      leaveFullscreen();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [fullscreen, leaveFullscreen]);

  const back = () => {
    leaveFullscreen();
    onBack();
  };

  return (
    <section
      aria-label={panel.title}
      className={cn(
        "flex flex-col bg-surface",
        fullscreen ? "fixed inset-0 z-50" : "h-full min-h-0",
      )}
      data-fullscreen={fullscreen ? "true" : undefined}
    >
      <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line-soft px-3">
        <Button aria-label={t("back")} size="xs" variant="ghost" onClick={back}>
          <X className="size-4" />
        </Button>
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-sm font-semibold text-ink">{panel.title}</h1>
          {panel.description
            ? <p className="truncate text-xs text-ink-muted">{panel.description}</p>
            : null}
        </div>
        <Button
          aria-label={t("reload")}
          size="xs"
          variant="ghost"
          onClick={() => setNonce(value => value + 1)}
        >
          <RefreshCw className="size-3.5" />
        </Button>
        <Button
          aria-label={fullscreen ? t("exitFullscreen") : t("fullscreen")}
          size="xs"
          title={fullscreen ? t("exitFullscreen") : t("fullscreen")}
          variant="ghost"
          onClick={toggleFullscreen}
        >
          {fullscreen
            ? <Minimize2 className="size-3.5" />
            : <Maximize2 className="size-3.5" />}
        </Button>
        <Button
          disabled={!url}
          leftIcon={<ExternalLink className="size-3.5" />}
          size="xs"
          variant="ghost"
          onClick={() => {
            if (url)
              void openExternalUrl(url).catch(() => {});
          }}
        >
          {t("openInBrowser")}
        </Button>
      </header>
      <div className="relative min-h-0 flex-1">
        {error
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
        {!error && !loaded
          ? (
              <div className="absolute inset-0 flex items-center justify-center">
                <p className="text-xs text-ink-muted">{t("loading")}</p>
              </div>
            )
          : null}
        {url && !error
          ? (
              <iframe
                key={url}
                allow="clipboard-read; clipboard-write"
                className="size-full border-0 bg-surface"
                data-testid="panel-frame"
                onLoad={() => setLoaded(true)}
                sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
                src={url}
                title={panel.title}
              />
            )
          : null}
      </div>
    </section>
  );
}
