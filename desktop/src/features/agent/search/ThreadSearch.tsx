import type { AgentMessage } from "@future-os/thread-projection";
import type { RefObject } from "react";
import { ArrowDown, ArrowUp, Search, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconButton } from "../../../components/ui/IconButton";
import { useCommand } from "../../keyboard/commands";
import { mayContainThreadSearch } from "../threadSearchCache";
import { isThreadSearchQuery } from "../threadSearchQuery";
import { findThreadTextRanges } from "../threadSearchRanges";

const MATCH_HIGHLIGHT = "thread-search-match";
const CURRENT_HIGHLIGHT = "thread-search-current";
/** Bound highlight painting without truncating the searchable result list. */
const MAX_PAINTED_MATCHES = 80;
interface HighlightRegistryLike {
  delete: (name: string) => boolean;
  get?: (name: string) => { clear?: () => void } | undefined;
  set: (name: string, highlight: Highlight) => void;
}

interface ThreadSearchProps {
  contentKey: unknown;
  onPrepareSearch?: (query: string, signal: AbortSignal) => Promise<void>;
  onRevealMatch?: (range: Range) => void;
  rootRef: RefObject<HTMLElement | null>;
  /**
   * Full data window (oldest first). When supplied with
   * `onEnsureMessageMounted`, search matches are located by message id from
   * this data source and each target is mounted before its text range is
   * highlighted — the mounted DOM is no longer the search authority.
   */
  searchMessages?: readonly AgentMessage[];
  onEnsureMessageMounted?: (messageId: string) => Promise<HTMLElement | null>;
}

interface DeferredWork {
  firstFrame: number;
  secondFrame: number | null;
}

export function ThreadSearch({ contentKey, onPrepareSearch, onRevealMatch, rootRef, searchMessages, onEnsureMessageMounted }: ThreadSearchProps) {
  const { t } = useTranslation("agent");
  const currentIndexRef = useRef(-1);
  const currentMessageIdRef = useRef<string | null>(null);
  const candidateIdsRef = useRef<string[]>([]);
  const dataTokenRef = useRef(0);
  const deferredWorkRef = useRef<DeferredWork | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const previousQueryRef = useRef("");
  const rangesRef = useRef<Range[]>([]);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [composing, setComposing] = useState(false);
  const eligible = !composing && isThreadSearchQuery(query);
  const [currentIndex, setCurrentIndex] = useState(-1);
  const [matchCount, setMatchCount] = useState(0);
  const [searching, setSearching] = useState(false);
  const [searchFailed, setSearchFailed] = useState(false);
  const [preparedQuery, setPreparedQuery] = useState<string | null>(null);
  const pendingRevealRef = useRef(false);
  const dataSearchActive = searchMessages !== undefined && onEnsureMessageMounted !== undefined;

  useEffect(() => {
    if (!open || !eligible) {
      setSearching(false);
      setPreparedQuery(null);
      setSearchFailed(false);
      rangesRef.current = [];
      candidateIdsRef.current = [];
      currentIndexRef.current = -1;
      currentMessageIdRef.current = null;
      dataTokenRef.current += 1;
      setCurrentIndex(-1);
      setMatchCount(0);
      return;
    }
    const controller = new AbortController();
    setSearching(true);
    setPreparedQuery(null);
    setSearchFailed(false);
    pendingRevealRef.current = true;
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          await onPrepareSearch?.(query, controller.signal);
          if (!controller.signal.aborted)
            setPreparedQuery(query);
        }
        catch {
          if (!controller.signal.aborted)
            setSearchFailed(true);
        }
        finally {
          if (!controller.signal.aborted)
            setSearching(false);
        }
      })();
    }, 300);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [eligible, onPrepareSearch, open, query]);

  const clearHighlights = useCallback(() => {
    const registry = getHighlightRegistry();
    registry?.get?.(MATCH_HIGHLIGHT)?.clear?.();
    registry?.get?.(CURRENT_HIGHLIGHT)?.clear?.();
    registry?.delete(MATCH_HIGHLIGHT);
    registry?.delete(CURRENT_HIGHLIGHT);
  }, []);

  const cancelDeferredWork = useCallback(() => {
    const work = deferredWorkRef.current;
    if (!work)
      return;
    window.cancelAnimationFrame(work.firstFrame);
    if (work.secondFrame !== null)
      window.cancelAnimationFrame(work.secondFrame);
    deferredWorkRef.current = null;
  }, []);

  // Interaction-triggered effects can run before the browser paints. Waiting
  // across two animation frames guarantees the open/close/input update gets a
  // paint before a full DOM scan or CSS Highlight registry mutation begins.
  const deferUntilAfterPaint = useCallback((callback: () => void) => {
    cancelDeferredWork();
    const work: DeferredWork = { firstFrame: 0, secondFrame: null };
    work.firstFrame = window.requestAnimationFrame(() => {
      work.secondFrame = window.requestAnimationFrame(() => {
        if (deferredWorkRef.current !== work)
          return;
        deferredWorkRef.current = null;
        callback();
      });
    });
    deferredWorkRef.current = work;
  }, [cancelDeferredWork]);

  const showMatch = useCallback((index: number, scroll = true) => {
    const ranges = rangesRef.current;
    const registry = getHighlightRegistry();
    clearHighlights();
    if (ranges.length === 0) {
      currentIndexRef.current = -1;
      setCurrentIndex(-1);
      return;
    }

    const normalized = (index + ranges.length) % ranges.length;
    const current = ranges[normalized]!;
    const paintStart = Math.max(0, normalized - Math.floor(MAX_PAINTED_MATCHES / 2));
    const paintEnd = Math.min(ranges.length, paintStart + MAX_PAINTED_MATCHES);
    const otherRanges = ranges.slice(paintStart, paintEnd).filter(range => range !== current);
    if (registry && typeof Highlight !== "undefined") {
      registry.set(MATCH_HIGHLIGHT, new Highlight(...otherRanges));
      registry.set(CURRENT_HIGHLIGHT, new Highlight(current));
    }
    currentIndexRef.current = normalized;
    setCurrentIndex(normalized);
    if (scroll) {
      if (onRevealMatch)
        onRevealMatch(current);
      else
        current.startContainer.parentElement?.scrollIntoView({ block: "center", inline: "nearest" });
    }
  }, [clearHighlights, onRevealMatch]);

  const showDataMatch = useCallback((index: number, scroll = true) => {
    const candidates = candidateIdsRef.current;
    const registry = getHighlightRegistry();
    clearHighlights();
    const token = ++dataTokenRef.current;
    if (candidates.length === 0) {
      rangesRef.current = [];
      currentIndexRef.current = -1;
      currentMessageIdRef.current = null;
      setCurrentIndex(-1);
      return;
    }
    const normalized = ((index % candidates.length) + candidates.length) % candidates.length;
    const messageId = candidates[normalized]!;
    currentIndexRef.current = normalized;
    currentMessageIdRef.current = messageId;
    setCurrentIndex(normalized);
    const ensure = onEnsureMessageMounted;
    if (!ensure)
      return;
    void Promise.resolve(ensure(messageId)).then((mountedRow) => {
      if (token !== dataTokenRef.current || !eligible)
        return;
      const mounted = mountedRow
        ?? rootRef.current?.querySelector<HTMLElement>(`[data-message-id="${messageId.replace(/"/g, "\\\"")}"]`)
        ?? null;
      if (!mounted) {
        rangesRef.current = [];
        return;
      }
      const { ranges } = findThreadTextRanges(mounted, query, MAX_PAINTED_MATCHES);
      rangesRef.current = ranges;
      if (ranges.length === 0)
        return;
      const current = ranges[0]!;
      const others = ranges.slice(1, MAX_PAINTED_MATCHES);
      if (registry && typeof Highlight !== "undefined") {
        registry.set(MATCH_HIGHLIGHT, new Highlight(...others));
        registry.set(CURRENT_HIGHLIGHT, new Highlight(current));
      }
      if (scroll) {
        if (onRevealMatch)
          onRevealMatch(current);
        else
          current.startContainer.parentElement?.scrollIntoView({ block: "center", inline: "nearest" });
      }
    }).catch(() => {});
  }, [clearHighlights, eligible, onEnsureMessageMounted, onRevealMatch, query, rootRef]);

  const recompute = useCallback(() => {
    if (!eligible) {
      clearHighlights();
      return;
    }
    if (query && (searching || preparedQuery !== query))
      return;
    if (dataSearchActive) {
      const previousId = currentMessageIdRef.current;
      const queryChanged = previousQueryRef.current !== query;
      if (queryChanged)
        pendingRevealRef.current = true;
      previousQueryRef.current = query;
      const candidates = searchMessages!.filter(message => mayContainThreadSearch(message, query)).map(message => message.id);
      candidateIdsRef.current = candidates;
      rangesRef.current = [];
      setMatchCount(candidates.length);
      if (candidates.length === 0) {
        clearHighlights();
        currentIndexRef.current = -1;
        currentMessageIdRef.current = null;
        setCurrentIndex(-1);
        return;
      }
      const preserved = !queryChanged && previousId ? candidates.indexOf(previousId) : -1;
      const nextIndex = preserved >= 0 ? preserved : 0;
      const shouldScroll = pendingRevealRef.current;
      pendingRevealRef.current = false;
      showDataMatch(nextIndex, shouldScroll);
      return;
    }
    const root = rootRef.current;
    const previousRange = rangesRef.current[currentIndexRef.current];
    const result = root && query
      ? findThreadTextRanges(root, query)
      : { hasMore: false, ranges: [] };
    const { ranges } = result;
    rangesRef.current = ranges;
    setMatchCount(ranges.length);
    const queryChanged = previousQueryRef.current !== query;
    if (queryChanged) {
      pendingRevealRef.current = true;
    }
    previousQueryRef.current = query;
    const preservedIndex = previousRange
      ? ranges.findIndex(range => range.startContainer === previousRange.startContainer
        && range.startOffset === previousRange.startOffset
        && range.endContainer === previousRange.endContainer
        && range.endOffset === previousRange.endOffset)
      : -1;
    const nextIndex = queryChanged
      ? 0
      : preservedIndex >= 0
        ? preservedIndex
        : Math.min(Math.max(currentIndexRef.current, 0), ranges.length - 1);
    showMatch(nextIndex, pendingRevealRef.current && ranges.length > 0);
    if (ranges.length > 0)
      pendingRevealRef.current = false;
  }, [clearHighlights, dataSearchActive, eligible, preparedQuery, query, rootRef, searchMessages, searching, showDataMatch, showMatch]);

  // The find bar's key is an ordinary command (Settings → Keyboard shortcuts),
  // not this component's private listener: one dispatcher owns every global
  // shortcut, so a user can rebind this one like any other. Registration also
  // says when it is available — no conversation open, no `ThreadSearch` mounted,
  // so `⌘F` stays the platform's own.
  useCommand("thread.find", useCallback(() => {
    setOpen(true);
    window.requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
  }, []));

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!open)
        return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener("keydown", handleKeyDown, { capture: true });
    return () => window.removeEventListener("keydown", handleKeyDown, { capture: true });
  }, [open]);

  useEffect(() => {
    if (open)
      inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) {
      deferUntilAfterPaint(clearHighlights);
      return cancelDeferredWork;
    }
    deferUntilAfterPaint(recompute);
    return cancelDeferredWork;
  }, [cancelDeferredWork, clearHighlights, contentKey, deferUntilAfterPaint, open, recompute]);

  useEffect(() => {
    return () => {
      cancelDeferredWork();
      clearHighlights();
    };
  }, [cancelDeferredWork, clearHighlights]);

  useEffect(() => {
    if (!open || !rootRef.current)
      return;
    let frame = 0;
    const observer = new MutationObserver(() => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => deferUntilAfterPaint(recompute));
    });
    observer.observe(rootRef.current, { characterData: true, childList: true, subtree: true });
    return () => {
      observer.disconnect();
      window.cancelAnimationFrame(frame);
    };
  }, [deferUntilAfterPaint, open, recompute, rootRef]);

  const move = useCallback((delta: number) => {
    if (!eligible || searching || searchFailed)
      return;
    if (dataSearchActive) {
      if (candidateIdsRef.current.length === 0)
        return;
      pendingRevealRef.current = true;
      showDataMatch(currentIndexRef.current + delta, true);
      return;
    }
    if (rangesRef.current.length > 0)
      showMatch(currentIndexRef.current + delta);
  }, [dataSearchActive, eligible, searchFailed, searching, showDataMatch, showMatch]);

  return (
    <>
      {open
        ? (
            <div
              className="absolute right-6 top-4 z-30 w-85 overflow-hidden rounded-3xl border border-line-soft bg-surface shadow-dialog"
              data-thread-search-ignore="true"
            >
              <div className="flex h-14 items-center gap-3 px-4">
                <Search aria-hidden="true" className="size-5 shrink-0 text-ink-soft" />
                <input
                  ref={inputRef}
                  aria-label={t("thread.searchPlaceholder")}
                  autoCapitalize="none"
                  autoComplete="off"
                  autoCorrect="off"
                  onCompositionStart={() => {
                    setComposing(true);
                    clearHighlights();
                  }}
                  onCompositionEnd={() => setComposing(false)}
                  className="min-w-0 flex-1 bg-transparent text-base text-ink outline-none placeholder:text-ink-muted"
                  onChange={(event) => {
                    // The expensive DOM scan is deferred, but results from the old
                    // query must stop being interactive and visible immediately.
                    // Keep the previous counters rendered until the replacement
                    // result is ready so typing never flashes through "0 results".
                    rangesRef.current = [];
                    currentIndexRef.current = -1;
                    setQuery(event.target.value);
                    // Removing two named registry entries is cheap and must not wait
                    // for requestAnimationFrame: a throttled WebView can otherwise
                    // leave the previous query painted for many seconds.
                    clearHighlights();
                  }}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter" || event.nativeEvent.isComposing)
                      return;
                    event.preventDefault();
                    move(event.shiftKey ? -1 : 1);
                  }}
                  placeholder={t("thread.searchPlaceholder")}
                  spellCheck={false}
                  type="text"
                  value={query}
                />
                <div className="h-7 w-px bg-line-soft" />
                <IconButton
                  className="size-8 text-ink"
                  icon={<X className="size-5" />}
                  label={t("thread.searchClose")}
                  onClick={() => setOpen(false)}
                  type="button"
                />
              </div>
              <div className="flex h-12 items-center border-t border-line-soft px-3">
                <IconButton
                  className="size-8 disabled:cursor-default disabled:opacity-35"
                  disabled={!eligible || matchCount === 0 || searching || searchFailed}
                  icon={<ArrowUp className="size-5" />}
                  label={t("thread.searchPrevious")}
                  onClick={() => move(-1)}
                  type="button"
                />
                <IconButton
                  className="size-8 disabled:cursor-default disabled:opacity-35"
                  disabled={!eligible || matchCount === 0 || searching || searchFailed}
                  icon={<ArrowDown className="size-5" />}
                  label={t("thread.searchNext")}
                  onClick={() => move(1)}
                  type="button"
                />
                <span className="ml-auto pr-2 text-sm tabular-nums text-ink-muted">
                  {t("thread.searchResults", {
                    current: currentIndex + 1,
                    total: matchCount,
                  })}
                </span>
              </div>
              {(searching || searchFailed) && (
                <div role="status" className="border-t border-line-soft px-3 py-2 text-sm text-ink-muted">
                  {t(searchFailed ? "thread.searchFailed" : "thread.searching")}
                </div>
              )}
            </div>
          )
        : null}
    </>
  );
}

function getHighlightRegistry(): HighlightRegistryLike | null {
  if (typeof CSS === "undefined")
    return null;
  return (CSS as typeof CSS & { highlights?: HighlightRegistryLike }).highlights ?? null;
}
