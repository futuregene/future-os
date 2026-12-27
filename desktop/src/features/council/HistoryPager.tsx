import type { Board } from "./useCouncil";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";

export function HistoryPager({ board }: { board: Board }) {
  const { t } = useTranslation("council");
  const { page, setPage, snapshot, problem, busy } = board;
  if (!page && !snapshot.moreHistory)
    return null;
  const disabled = !!problem || busy || (snapshot.historyPage !== undefined && snapshot.historyPage !== page);
  return (
    <div className="cc-row cc-history-pages">
      <button type="button" disabled={disabled || !page} onClick={() => setPage(page - 1)}>
        <ChevronLeft size={16} />
        {t("scan.previous")}
      </button>
      <small role="status">{t("daily.history", { n: (snapshot.historyPage ?? page) + 1 })}</small>
      <button type="button" disabled={disabled || !snapshot.moreHistory} onClick={() => setPage(page + 1)}>
        {t("scan.next")}
        <ChevronRight size={16} />
      </button>
    </div>
  );
}
