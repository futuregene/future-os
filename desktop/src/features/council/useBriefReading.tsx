import type { Board } from "./useCouncil";
import { CheckCheck } from "lucide-react";
import { useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

// The badge belongs to this reader, not to entry.seen or an answer receipt.
// A filtered list must reconnect even when the underlying snapshot didn't change.
export function useBriefReading(board: Board, reading: boolean, filters = "") {
  const { t } = useTranslation("council");
  const listRef = useRef<HTMLDivElement>(null);
  const { book, snapshot } = board;
  const keys = snapshot.briefKeys;
  const active = reading && !board.problem && board.enabled && snapshot.signedIn && snapshot.enabled && book.scopeId === snapshot.scopeId;
  // A page without any questions isn't proof that the host is an old one.
  const mapped = snapshot.historyPage !== undefined || snapshot.moreHistory !== undefined || snapshot.sessions.some(session => session.briefKey !== undefined);
  useLayoutEffect(() => {
    const root = listRef.current;
    if (!active || !root || !keys?.length || document.hidden)
      return;
    if (!mapped) {
      book.markSeen(keys);
      return;
    }
    if (typeof IntersectionObserver === "undefined")
      return; // Keep explicit acknowledgement available on older webviews.
    const unseen = new Set(keys.filter(key => !book.seen.includes(key)));
    if (!unseen.size)
      return;
    const targets = new Map<Element, string>();
    const observer = new IntersectionObserver((entries) => {
      if (document.hidden || !root.isConnected || root.closest("[hidden], [inert]"))
        return;
      const seen: string[] = [];
      for (const { target, isIntersecting, intersectionRatio } of entries) {
        const key = targets.get(target);
        if (key && isIntersecting && intersectionRatio >= 0.25 && root.contains(target) && target.getAttribute("data-brief-key") === key) {
          seen.push(key);
          observer.unobserve(target);
          targets.delete(target);
        }
      }
      if (seen.length)
        book.markSeen(seen);
    }, { threshold: 0.25 });
    for (const card of root.querySelectorAll<HTMLElement>("[data-brief-key]")) {
      const key = card.dataset.briefKey;
      if (key && unseen.has(key)) {
        targets.set(card, key);
        observer.observe(card);
      }
    }
    return () => {
      // disconnect() alone doesn't cancel an already queued callback.
      targets.clear();
      observer.disconnect();
    };
  }, [active, book, filters, keys, mapped, snapshot]);
  const count = keys?.filter(key => !book.seen.includes(key)).length;
  const markAll = active && mapped && keys && !!count && (
    <button
      type="button"
      className="cc-mark-all"
      title={t("daily.markHint")}
      onClick={() => {
        if (!document.hidden)
          book.markSeen(keys);
      }}
    >
      <CheckCheck size={15} />
      {t("daily.markAll", { n: count })}
    </button>
  );
  return { listRef, markAll };
}
