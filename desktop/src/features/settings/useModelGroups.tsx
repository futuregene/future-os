import { Search } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";

/** Search temporarily opens every matching group, without losing manual folds. */
export function useModelGroups(ids: string[], query: string, setQuery: (value: string) => void) {
  const { t } = useTranslation("settings");
  const [folded, setFolded] = useState<ReadonlySet<string>>(() => new Set());
  const searching = !!query.trim();
  const allFolded = ids.length > 0 && ids.every(id => folded.has(id));

  function groupProps(id: string) {
    return {
      expanded: searching || !folded.has(id),
      searching,
      onToggle: () => setFolded((current) => {
        const next = new Set(current);
        if (next.has(id))
          next.delete(id);
        else
          next.add(id);
        return next;
      }),
    };
  }

  const toolbar = (
    <div className="flex items-center gap-3">
      <div className="relative min-w-0 flex-1">
        <Search aria-hidden className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-ink-muted" />
        <TextInput
          aria-label={t("models.searchPlaceholder")}
          className="pl-9"
          onChange={event => setQuery(event.target.value)}
          placeholder={t("models.searchPlaceholder")}
          type="search"
          value={query}
        />
      </div>
      <Button
        disabled={searching || !ids.length}
        onClick={() => setFolded(new Set(allFolded ? [] : ids))}
        size="sm"
        variant="ghost"
      >
        {t(allFolded && !searching ? "review:expandAll" : "review:collapseAll")}
      </Button>
    </div>
  );
  return { groupProps, toolbar };
}
