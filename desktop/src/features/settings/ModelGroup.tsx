import type { ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";

/** The fold target and bulk visibility switch must remain separate controls. */
export function ModelGroup({ title, count, hidden, hint, expanded, searching, onToggle, action, children }: {
  title: string;
  count: number;
  hidden: number;
  hint?: string;
  expanded: boolean;
  searching: boolean;
  onToggle: () => void;
  action: ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation("settings");
  const Chevron = expanded ? ChevronDown : ChevronRight;
  return (
    <section className="overflow-hidden rounded-lg border border-line-soft bg-surface">
      <div className="flex items-center gap-3 bg-surface-subtle px-4 py-2.5">
        <h3 className="min-w-0 flex-1">
          <button
            aria-expanded={expanded}
            aria-label={title}
            className="flex w-full min-w-0 items-center gap-2 text-left"
            disabled={searching}
            onClick={onToggle}
            type="button"
          >
            <Chevron aria-hidden className="size-3.5 shrink-0 text-ink-muted" />
            <span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3">
              <span className="truncate text-sm font-semibold text-ink">{title}</span>
              <span className="text-xs text-ink-muted">
                {hidden ? t("models.countHidden", { count, hidden }) : t("providers.modelsCount", { count })}
                {hint && ` · ${hint}`}
              </span>
            </span>
          </button>
        </h3>
        {action}
      </div>
      {expanded && <div className="border-t border-line-soft px-4 [&>*+*]:border-t [&>*+*]:border-line-soft">{children}</div>}
    </section>
  );
}
