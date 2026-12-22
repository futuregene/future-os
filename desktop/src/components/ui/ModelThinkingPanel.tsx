import type { ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { cn } from "../../lib/cn";
import { SelectMenuItem } from "./SelectMenu";

export interface ModelThinkingPanelOption {
  key: string;
  label: string;
  description?: ReactNode;
  /** Extra text the search box matches — ids, providers, untranslated blurbs. */
  descriptionText?: string;
  group?: string;
  title?: string;
  selected: boolean;
  disabled?: boolean;
  unavailable?: boolean;
  onSelect: () => void;
}

interface ModelThinkingPanelProps {
  currentModelLabelText: string;
  currentModelLabel: string;
  thinkingLabel: string;
  thinkingLevels: readonly string[];
  activeThinkingLevel: string;
  thinkingLevelName: (level: string) => string;
  onThinkingLevelSelect: (level: string) => void;
  thinkingUnsupportedHint?: string;
  /** Disable opening/changing the level (e.g. while a remote host writes). */
  thinkingDisabled?: boolean;
  models: readonly ModelThinkingPanelOption[];
  modelsEmptyState?: ReactNode;
  searchPlaceholder: string;
  noMatchesLabel: string;
  /** The model list gets a search box once it carries more rows than this. */
  searchThreshold?: number;
  footer?: ReactNode;
  /** Explicit way to close the menu; the strip stays pinned under the list. */
  doneLabel?: string;
  onDone?: () => void;
}

/**
 * The fixed thinking row above a model list that scrolls on its own.
 *
 * Thinking is a parameter of the selected model, not another row at the end of
 * the catalogue: a long model list used to push it out of sight, and changing
 * the model closed the menu before a second choice could be made. The row stays
 * pinned under the current model, opens its own bounded list in place, and the
 * model list below keeps a fixed searchable viewport. Selecting either side
 * leaves the panel open so both can be adjusted in one visit.
 */
export function ModelThinkingPanel({
  currentModelLabelText,
  currentModelLabel,
  thinkingLabel,
  thinkingLevels,
  activeThinkingLevel,
  thinkingLevelName,
  onThinkingLevelSelect,
  thinkingUnsupportedHint,
  thinkingDisabled = false,
  models,
  modelsEmptyState,
  searchPlaceholder,
  noMatchesLabel,
  searchThreshold = 6,
  footer,
  doneLabel,
  onDone,
}: ModelThinkingPanelProps) {
  const [thinkingOpen, setThinkingOpen] = useState(false);
  const [query, setQuery] = useState("");
  const searchable = models.length > searchThreshold;
  const needle = searchable ? query.trim().toLowerCase() : "";
  const filtered = needle
    ? models.filter(model => [
        model.label,
        model.descriptionText ?? "",
        model.group ?? "",
        model.key,
      ].some(value => value.toLowerCase().includes(needle)))
    : models;
  const thinkingChoice = thinkingLevels.length > 1;

  return (
    <>
      <div className="shrink-0 px-3 py-2.5" data-model-thinking-header>
        <div className="truncate text-[11px] font-medium text-ink-muted">{currentModelLabelText}</div>
        <div className="mt-0.5 truncate text-sm font-medium text-ink" title={currentModelLabel}>
          {currentModelLabel}
        </div>
        <button
          aria-expanded={thinkingOpen}
          aria-label={`${thinkingLabel}: ${thinkingLevelName(activeThinkingLevel)}`}
          className="mt-2 flex h-7 w-full items-center justify-between gap-2 rounded-md border border-line-soft bg-surface-subtle px-2 text-left text-xs transition-colors hover:bg-surface disabled:cursor-not-allowed disabled:opacity-60"
          data-thinking-trigger
          disabled={thinkingDisabled}
          onClick={() => setThinkingOpen(open => !open)}
          type="button"
        >
          <span className="truncate text-ink-muted">{thinkingLabel}</span>
          <span className="flex min-w-0 items-center gap-1">
            <span className="truncate font-medium text-ink" data-thinking-value>
              {thinkingLevelName(activeThinkingLevel)}
            </span>
            <ChevronDown className={cn("size-3 shrink-0 text-ink-muted transition-transform", thinkingOpen && "rotate-180")} />
          </span>
        </button>
      </div>
      {thinkingOpen
        ? (
            <div className="min-h-0 flex-1 overflow-y-auto py-1" data-thinking-options>
              {thinkingLevels.map(level => (
                <SelectMenuItem
                  disabled={!thinkingChoice || thinkingDisabled}
                  key={level}
                  selected={activeThinkingLevel === level}
                  onSelect={() => {
                    onThinkingLevelSelect(level);
                    setThinkingOpen(false);
                  }}
                  title={!thinkingChoice ? thinkingUnsupportedHint : undefined}
                >
                  <span className="min-w-0 flex-1 truncate font-medium text-ink">{thinkingLevelName(level)}</span>
                </SelectMenuItem>
              ))}
            </div>
          )
        : (
            <>
              {searchable
                ? (
                    <div className="shrink-0 px-2 py-1.5">
                      <input
                        aria-label={searchPlaceholder}
                        autoComplete="off"
                        className="h-7 w-full rounded-md border border-line-soft bg-surface px-2 text-xs text-ink outline-none placeholder:text-ink-muted focus:border-ink-muted"
                        onChange={event => setQuery(event.target.value)}
                        placeholder={searchPlaceholder}
                        spellCheck={false}
                        value={query}
                      />
                    </div>
                  )
                : null}
              <div className="min-h-0 flex-1 overflow-y-auto py-1" data-model-options>
                {models.length === 0
                  ? modelsEmptyState
                  : filtered.length === 0
                    ? <div className="px-3 py-2 text-sm text-ink-muted">{noMatchesLabel}</div>
                    : filtered.map((model, index) => {
                        const heading = model.group && model.group !== filtered[index - 1]?.group
                          ? model.group
                          : null;
                        return (
                          <div key={model.key}>
                            {heading
                              ? (
                                  <div className="px-3 pt-2 pb-1 text-[11px] font-medium text-ink-muted">
                                    {heading}
                                  </div>
                                )
                              : null}
                            <SelectMenuItem
                              className="py-1"
                              disabled={model.disabled}
                              selected={model.selected}
                              title={model.title}
                              unavailable={model.unavailable}
                              onSelect={model.onSelect}
                            >
                              <span className="min-w-0 flex-1 space-y-0.5">
                                <span className="block truncate font-medium leading-tight text-ink">{model.label}</span>
                                {model.description
                                  ? (
                                      <span className="block line-clamp-2 text-xs leading-tight text-ink-muted">
                                        {model.description}
                                      </span>
                                    )
                                  : null}
                              </span>
                            </SelectMenuItem>
                          </div>
                        );
                      })}
              </div>
            </>
          )}
      {footer || onDone
        ? (
            <div className="flex shrink-0 items-center gap-1 px-2 py-1.5" data-model-thinking-actions>
              {footer ? <div className="min-w-0 flex-1">{footer}</div> : null}
              {onDone
                ? (
                    <button
                      className="ml-auto inline-flex h-7 shrink-0 items-center rounded-md bg-ink px-3 text-xs font-medium text-surface transition-colors hover:bg-ink-soft disabled:cursor-not-allowed disabled:opacity-50"
                      data-thinking-done
                      onClick={onDone}
                      type="button"
                    >
                      {doneLabel}
                    </button>
                  )
                : null}
            </div>
          )
        : null}
    </>
  );
}
