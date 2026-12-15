import type { PanelSummary } from "./panelsClient";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ExternalLink, Maximize2, Pencil, RefreshCw, X } from "lucide-react";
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
  /** Open straight into the in-page modification composer (from a card's 「修改」). */
  initialModify?: boolean;
  /** Send the collected change requests to the agent as one message. */
  onSendModify: (panelId: string, prompt: string) => void | Promise<void>;
}

interface SelectedElement {
  selector: string;
  text: string;
}

interface PanelAnnotation {
  /** Empty for a general request that is not anchored to one element. */
  selector: string;
  text: string;
  comment: string;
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
 * broken: the page takes the window (the rail, the app's chrome and this
 * frame's own toolbar step aside) and the window goes native-fullscreen, so
 * the OS title bar goes too. The document is never remounted — only the
 * wrapper's class changes — so a panel keeps its scroll position and its
 * running work. `Esc` leaves, which is the key a reader reaches for (also when
 * the panel's own frame has focus: its injected runtime forwards the key up);
 * leaving the panel leaves fullscreen with it.
 *
 * Modification is done in place: the injected panel runtime puts an element
 * picker inside the iframe on request, the composer stays down here (the app's
 * own DOM, not inside the sandbox), and every picked element crosses origins as
 * a `postMessage` descriptor. The reader ends up with one message listing every
 * annotated element and every general request.
 */
export function PanelFrame({ panel, onBack, initialModify = false, onSendModify }: PanelFrameProps) {
  const { t } = useTranslation("panels");
  const theme = useResolvedTheme();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [loaded, setLoaded] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [modifyOpen, setModifyOpen] = useState(initialModify);
  const [selected, setSelected] = useState<SelectedElement | null>(null);
  const [annotations, setAnnotations] = useState<PanelAnnotation[]>([]);
  const [draft, setDraft] = useState("");
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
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

  const postToFrame = useCallback((message: unknown) => {
    const frame = iframeRef.current;
    if (!frame?.contentWindow || !url)
      return;
    let targetOrigin = "*";
    try {
      targetOrigin = new URL(url).origin;
    }
    catch {
      // keep the wildcard for an unparseable URL
    }
    frame.contentWindow.postMessage(message, targetOrigin);
  }, [url]);

  // Element picks arrive from the panel's injected runtime. Only the panel's
  // own frame and origin are accepted, so another window cannot forge one.
  useEffect(() => {
    if (!modifyOpen)
      return;
    const onMessage = (event: MessageEvent) => {
      const frame = iframeRef.current;
      if (!frame || event.source !== frame.contentWindow)
        return;
      if (url) {
        try {
          if (new URL(url).origin !== event.origin)
            return;
        }
        catch {
          return;
        }
      }
      const data = event.data as { type?: unknown; selector?: unknown; text?: unknown } | null;
      if (data?.type !== "future-panel:element" || typeof data.selector !== "string")
        return;
      setSelected({ selector: data.selector, text: typeof data.text === "string" ? data.text : "" });
      setDraft("");
      window.requestAnimationFrame(() => textareaRef.current?.focus());
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [modifyOpen, url]);

  // Tell the iframe when it is in annotation mode, and tell it again after a
  // reload: the runtime script is re-created with the document.
  useEffect(() => {
    if (!modifyOpen || !loaded)
      return;
    postToFrame({ type: "future-panel:annotate", enabled: true });
    return () => {
      postToFrame({ type: "future-panel:annotate", enabled: false });
    };
  }, [modifyOpen, loaded, url, nonce, postToFrame]);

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
      if (event.key !== "Escape" && event.key !== "Esc")
        return;
      event.preventDefault();
      leaveFullscreen();
    };
    window.addEventListener("keydown", onKeyDown, true);
    // The panel is a separate origin: while its frame has focus, Escape never
    // reaches this window. Its injected runtime forwards the key as a message,
    // and only the panel's own frame may ask for this.
    const onMessage = (event: MessageEvent) => {
      const frame = iframeRef.current;
      if (!frame || event.source !== frame.contentWindow)
        return;
      const data = event.data as { type?: string } | null;
      if (data?.type === "future-panel:escape")
        leaveFullscreen();
    };
    window.addEventListener("message", onMessage);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("message", onMessage);
    };
  }, [fullscreen, leaveFullscreen]);

  const closeModify = useCallback(() => {
    setModifyOpen(false);
    setSelected(null);
    setAnnotations([]);
    setDraft("");
  }, []);

  const clearSelection = () => {
    setSelected(null);
    postToFrame({ type: "future-panel:clear-selection" });
  };

  function commitDraft() {
    const comment = draft.trim();
    if (!comment)
      return;
    setAnnotations(list => [
      ...list,
      selected
        ? { selector: selected.selector, text: selected.text, comment }
        : { selector: "", text: "", comment },
    ]);
    setDraft("");
    clearSelection();
  }

  function sendModify() {
    const comment = draft.trim();
    const items: PanelAnnotation[] = comment
      ? [
          ...annotations,
          selected
            ? { selector: selected.selector, text: selected.text, comment }
            : { selector: "", text: "", comment },
        ]
      : annotations;
    if (items.length === 0)
      return;
    const lines = [t("modifyPromptTitle", { title: panel.title, id: panel.id })];
    items.forEach((item, index) => {
      lines.push("");
      if (item.selector) {
        const hint = item.text ? t("modifyElementText", { text: item.text }) : "";
        lines.push(`${index + 1}. ${t("modifyElementLine", { selector: item.selector, hint })}`);
      }
      else {
        lines.push(`${index + 1}. ${t("modifyGeneralLine")}`);
      }
      lines.push(item.comment);
    });
    closeModify();
    void onSendModify(panel.id, lines.join("\n"));
  }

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
      {fullscreen
        ? null
        : (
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
                aria-label={t("modify")}
                leftIcon={<Pencil className="size-3.5" />}
                size="xs"
                title={t("modifyNamed", { title: panel.title })}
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
          )}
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
                allow="clipboard-read; clipboard-write"
                className="size-full border-0 bg-surface"
                data-testid="panel-frame"
                key={url}
                onLoad={() => setLoaded(true)}
                ref={iframeRef}
                sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
                src={url}
                title={panel.title}
              />
            )
          : null}
        {modifyOpen && !error
          ? (
              <div className="pointer-events-none absolute inset-x-0 bottom-0 z-20 flex justify-center p-3">
                <div
                  className="pointer-events-auto w-full max-w-3xl rounded-xl border border-line bg-surface/95 p-3 shadow-lg backdrop-blur-sm"
                  data-testid="panel-modify-panel"
                >
                  <div className="flex items-start gap-2">
                    <p className="min-w-0 flex-1 text-xs text-ink-muted">{t("annotateHint")}</p>
                    <Button aria-label={t("annotateClose")} size="xs" variant="ghost" onClick={closeModify}>
                      <X className="size-3.5" />
                    </Button>
                  </div>
                  {selected
                    ? (
                        <div className="mt-2 flex items-center gap-2 rounded-md border border-info-line bg-accent-soft px-2 py-1 text-[11px] text-accent" data-testid="panel-annotation-selection">
                          <span className="min-w-0 flex-1 truncate" title={selected.selector}>
                            {t("annotateSelected", { selector: selected.selector })}
                          </span>
                          <button
                            className="shrink-0 font-medium underline-offset-2 hover:underline"
                            onClick={clearSelection}
                            type="button"
                          >
                            {t("annotateClearSelection")}
                          </button>
                        </div>
                      )
                    : null}
                  {annotations.length > 0
                    ? (
                        <ul className="mt-2 max-h-28 space-y-1 overflow-y-auto" data-testid="panel-annotation-list">
                          {annotations.map((item, index) => (
                            <li
                              className="flex items-start gap-2 rounded-md border border-line-soft bg-surface-subtle px-2 py-1 text-[11px]"
                              data-testid="panel-annotation"
                              key={`${item.selector}-${index}`}
                            >
                              <span className="min-w-0 flex-1">
                                <span className="block truncate font-medium text-ink-soft" title={item.selector}>
                                  {item.selector || t("annotateGeneralLabel")}
                                </span>
                                <span className="block text-ink-muted">{item.comment}</span>
                              </span>
                              <button
                                aria-label={t("annotateRemove")}
                                className="shrink-0 rounded p-0.5 text-ink-muted hover:bg-surface hover:text-ink"
                                onClick={() => setAnnotations(list => list.filter((_, at) => at !== index))}
                                type="button"
                              >
                                <X className="size-3" />
                              </button>
                            </li>
                          ))}
                        </ul>
                      )
                    : null}
                  <div className="mt-2 flex items-end gap-2">
                    <textarea
                      className="min-h-9 flex-1 resize-none rounded-md border border-line bg-surface px-2.5 py-1.5 text-xs text-ink outline-none focus-visible:ring-2 focus-visible:ring-focus"
                      data-testid="panel-annotation-input"
                      onChange={event => setDraft(event.target.value)}
                      placeholder={selected ? t("annotatePlaceholderSelected") : t("annotatePlaceholderGeneral")}
                      ref={textareaRef}
                      rows={2}
                      value={draft}
                    />
                    <Button disabled={!draft.trim()} size="sm" variant="secondary" onClick={commitDraft}>
                      {t("annotateAdd")}
                    </Button>
                    <Button
                      disabled={annotations.length === 0 && !draft.trim()}
                      size="sm"
                      variant="primary"
                      onClick={sendModify}
                    >
                      {t("annotateSend")}
                    </Button>
                  </div>
                </div>
              </div>
            )
          : null}
      </div>
    </section>
  );
}
