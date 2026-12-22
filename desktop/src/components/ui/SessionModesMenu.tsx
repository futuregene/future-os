import type { ReactNode } from "react";
import { Infinity as InfinityIcon, MousePointer2, Pause, Play, SlidersHorizontal, Square } from "lucide-react";
import { useState } from "react";
import { cn } from "../../lib/cn";
import { SelectMenu, SelectMenuItem } from "./SelectMenu";

export interface PersistentModeView {
  title: string;
  status: string;
  /** The task is active or waiting. */
  active: boolean;
  /** The task is paused with the mode still enabled. */
  paused: boolean;
  /** The task is paused with the mode turned off after this round. */
  resumable: boolean;
  /** A live (not done/stopped) task exists, so its details and actions apply. */
  running: boolean;
  busy?: boolean;
  objective?: string;
  progress?: string;
  meta?: string;
  pauseReason?: string;
  /** A question from the server when the goal still needs the user's input. */
  clarification?: string;
  /** Current answer typed for the clarification question. */
  answer?: string;
  answerPlaceholder?: string;
  answerSubmitLabel?: string;
  onAnswerChange?: (value: string) => void;
  onAnswerSubmit?: () => void;
  /** Shown while an armed task has an empty objective and no question yet. */
  hint?: string;
  startLabel: string;
  pauseLabel: string;
  resumeLabel: string;
  offLabel: string;
  stopLabel: string;
  startDisabled?: boolean;
  /** Resolve `false` to keep the menu open (for example to answer a clarification). */
  onStart: () => void | Promise<boolean | void>;
  onPause: () => void;
  onResume: () => void;
  onOff: () => void;
  onStop: () => void;
}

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
 * One compact icon for a conversation's two execution modes: Persistent Mode
 * and Computer Use. The menu owns both switches and the task's pause/stop/off
 * actions, so the composer keeps a single slot instead of a row of controls.
 */
export function SessionModesMenu({
  label,
  triggerLabel,
  disabled,
  persistent,
  computerUse,
  onOpen,
}: {
  /** Heading at the top of the menu. */
  label: string;
  /** Accessible name summarizing both modes for the icon trigger. */
  triggerLabel: string;
  disabled?: boolean;
  persistent: PersistentModeView;
  computerUse?: ComputerUseModeView;
  /** Called whenever the menu opens so a remote surface can refresh state. */
  onOpen?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const lit = persistent.active || persistent.paused || computerUse?.enabled === true;
  const run = (action: () => void) => {
    setOpen(false);
    action();
  };

  const handleStart = () => {
    const result = persistent.onStart();
    if (result && typeof (result as Promise<boolean | void>).then === "function") {
      void (result as Promise<boolean | void>)
        .then((close) => {
          if (close !== false)
            setOpen(false);
        })
        .catch(() => setOpen(false));
    }
    else {
      setOpen(false);
    }
  };

  const details: ReactNode = persistent.running
    ? (
        <div className="space-y-1 border-b border-line-soft px-3 py-2 text-xs">
          {persistent.objective && <div className="line-clamp-2 font-medium text-ink" title={persistent.objective}>{persistent.objective}</div>}
          {persistent.progress && <div className="line-clamp-2 whitespace-pre-wrap text-ink-muted">{persistent.progress}</div>}
          {persistent.meta && <div className="text-ink-muted">{persistent.meta}</div>}
          {persistent.pauseReason && <div className="text-ink-muted">{persistent.pauseReason}</div>}
          {persistent.hint && <div className="text-ink-muted">{persistent.hint}</div>}
          {persistent.clarification && (
            <div className="space-y-1 border-t border-line-soft pt-2">
              <div className="whitespace-pre-wrap text-ink">{persistent.clarification}</div>
              <div className="flex items-center gap-1">
                <input
                  aria-label={persistent.answerPlaceholder ?? persistent.clarification}
                  className="min-w-0 flex-1 rounded border border-line bg-surface px-2 py-1 text-xs text-ink outline-none focus:border-accent"
                  disabled={persistent.busy}
                  onChange={event => persistent.onAnswerChange?.(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && persistent.answer?.trim() && !persistent.busy) {
                      event.preventDefault();
                      persistent.onAnswerSubmit?.();
                    }
                  }}
                  placeholder={persistent.answerPlaceholder}
                  value={persistent.answer ?? ""}
                />
                <button
                  className="shrink-0 rounded bg-accent px-2 py-1 text-xs text-surface disabled:opacity-40"
                  disabled={persistent.busy || !persistent.answer?.trim()}
                  onClick={() => persistent.onAnswerSubmit?.()}
                  type="button"
                >
                  {persistent.answerSubmitLabel}
                </button>
              </div>
            </div>
          )}
        </div>
      )
    : null;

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
          onClick={() => {
            if (!open)
              onOpen?.();
            setOpen(value => !value);
          }}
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
        <div className="flex items-start gap-2 px-3 py-1.5">
          <InfinityIcon className={cn("mt-0.5 size-3.5 shrink-0", persistent.active || persistent.paused ? "text-primary" : "text-ink-soft")} />
          <div className="min-w-0 flex-1">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium text-ink">{persistent.title}</span>
              <span className={cn("shrink-0 text-xs", persistent.active || persistent.paused ? "text-primary" : "text-ink-muted")}>
                {persistent.status}
              </span>
            </div>
          </div>
        </div>
        {details}
        {persistent.running
          ? (
              <div className="py-1">
                {persistent.active && (
                  <SelectMenuItem
                    className="py-1.5"
                    disabled={persistent.busy}
                    selected={false}
                    onSelect={() => run(persistent.onPause)}
                  >
                    <Pause className="size-3.5" />
                    <span>{persistent.pauseLabel}</span>
                  </SelectMenuItem>
                )}
                {(persistent.paused || persistent.resumable) && (
                  <SelectMenuItem
                    className="py-1.5"
                    disabled={persistent.busy}
                    selected={false}
                    onSelect={() => run(persistent.onResume)}
                  >
                    <Play className="size-3.5" />
                    <span>{persistent.resumeLabel}</span>
                  </SelectMenuItem>
                )}
                <SelectMenuItem
                  className="py-1.5"
                  disabled={persistent.busy}
                  selected={false}
                  onSelect={() => run(persistent.onOff)}
                >
                  <span>{persistent.offLabel}</span>
                </SelectMenuItem>
                <SelectMenuItem
                  className="py-1.5"
                  disabled={persistent.busy}
                  selected={false}
                  onSelect={() => run(persistent.onStop)}
                >
                  <Square className="size-3" />
                  <span>{persistent.stopLabel}</span>
                </SelectMenuItem>
              </div>
            )
          : (
              <div className="py-1">
                <SelectMenuItem
                  className="py-1.5"
                  disabled={persistent.busy || persistent.startDisabled}
                  selected={false}
                  onSelect={handleStart}
                >
                  <InfinityIcon className="size-3.5" />
                  <span>{persistent.startLabel}</span>
                </SelectMenuItem>
              </div>
            )}
      </div>
      {computerUse && (
        <div>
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
      )}
    </SelectMenu>
  );
}
