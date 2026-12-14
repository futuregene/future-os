import type { PanelSummary } from "./panelsClient";
import { ExternalLink, RefreshCw, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { openExternalUrl } from "../../integrations/storage/files";
import { useResolvedTheme } from "../../lib/theme";
import { openPanel } from "./panelsClient";

interface PanelFrameProps {
  panel: PanelSummary;
  onBack: () => void;
}

/**
 * One panel, filling the main column.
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
 */
export function PanelFrame({ panel, onBack }: PanelFrameProps) {
  const { t } = useTranslation("panels");
  const theme = useResolvedTheme();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);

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

  return (
    <section className="flex h-full min-h-0 flex-col bg-surface">
      <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line-soft px-3">
        <Button aria-label={t("back")} size="xs" variant="ghost" onClick={onBack}>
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
