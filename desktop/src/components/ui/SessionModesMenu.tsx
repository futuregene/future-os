import { MousePointer2, SlidersHorizontal } from "lucide-react";
import { useState } from "react";
import { cn } from "../../lib/cn";
import { SelectMenu } from "./SelectMenu";

export interface ComputerUseModeView {
  title: string;
  status: string;
  hint?: string;
  enabled: boolean;
  effective: boolean;
  busy?: boolean;
  disabled?: boolean;
  toggleLabel: string;
  onToggle: () => void;
}

/**
 * One compact icon for the conversation's Computer Use switch. Persistent Mode
 * is shelved and no longer offered here.
 */
export function SessionModesMenu({
  label,
  triggerLabel,
  disabled,
  computerUse,
}: {
  /** Heading at the top of the menu. */
  label: string;
  /** Accessible name summarizing the mode for the icon trigger. */
  triggerLabel: string;
  disabled?: boolean;
  computerUse: ComputerUseModeView;
}) {
  const [open, setOpen] = useState(false);
  const lit = computerUse.effective;

  return (
    <SelectMenu
      align="left"
      open={open}
      onDismiss={() => setOpen(false)}
      panelClassName="w-80 overflow-hidden"
      trigger={(
        <button
          aria-expanded={open}
          aria-haspopup="menu"
          aria-label={triggerLabel}
          className={cn(
            "relative inline-flex size-7 shrink-0 items-center justify-center rounded-md transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-40",
            lit ? "text-primary" : "text-ink-soft",
          )}
          disabled={disabled}
          onClick={() => setOpen(value => !value)}
          title={triggerLabel}
          type="button"
        >
          <SlidersHorizontal className="size-3.5" />
          {lit && <span aria-hidden="true" className="absolute top-1 right-1 size-1.5 rounded-full bg-accent" />}
        </button>
      )}
    >
      <div>
        <div className="px-3 pt-2 pb-1 text-[11px] font-medium text-ink-muted">{label}</div>
        <button
          aria-checked={computerUse.enabled}
          aria-label={computerUse.toggleLabel}
          className="flex w-full items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-surface-subtle disabled:cursor-not-allowed disabled:opacity-50"
          disabled={computerUse.disabled || computerUse.busy}
          onClick={computerUse.onToggle}
          role="switch"
          title={computerUse.toggleLabel}
          type="button"
        >
          <MousePointer2 className={cn("size-3.5 shrink-0", computerUse.effective ? "text-primary" : "text-ink-soft")} />
          <span className="min-w-0 flex-1">
            <span className="block font-medium text-ink">{computerUse.title}</span>
            <span className={cn("block text-xs", computerUse.effective ? "text-primary" : "text-ink-muted")}>
              {computerUse.status}
            </span>
          </span>
          <span
            aria-hidden="true"
            className={cn(
              "relative inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors",
              computerUse.enabled ? "bg-accent" : "bg-line",
            )}
          >
            <span
              className={cn(
                "absolute size-3 rounded-full bg-surface shadow-sm transition-transform",
                computerUse.enabled ? "translate-x-3.5" : "translate-x-0.5",
              )}
            />
          </span>
        </button>
        {computerUse.hint && <div className="px-3 pb-2 text-xs leading-4 text-ink-muted">{computerUse.hint}</div>}
      </div>
    </SelectMenu>
  );
}
