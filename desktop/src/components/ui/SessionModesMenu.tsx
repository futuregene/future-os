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
  /** Shown while an armed task has an empty objective. */
  hint?: string;
  startLabel: string;
  pauseLabel: string;
  resumeLabel: string;
  offLabel: string;
  stopLabel: string;
  startDisabled?: boolean;
  onStart: () => void;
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

function ModeSwitch({ mode, Icon }: { mode: ComputerUseModeView; Icon: typeof MousePointer2 }) {
  return (
    <button
      aria-checked={mode.enabled}
      aria-label={mode.toggleLabel}
      className="flex w-full items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-surface-subtle disabled:cursor-not-allowed disabled:opacity-50"
      disabled={mode.disabled || mode.busy}
      onClick={mode.onToggle}
      role="switch"
      title={mode.toggleLabel}
      type="button"
    >
      <Icon className={cn("size-3.5 shrink-0", mode.effective ? "text-primary" : "text-ink-soft")} />
      <span className="min-w-0 flex-1">
        <span className="block font-medium text-ink">{mode.title}</span>
        <span className={cn("block text-xs", mode.effective ? "text-primary" : "text-ink-muted")}>
          {mode.status}
        </span>
      </span>
      <span
        aria-hidden="true"
        className={cn(
          "relative inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors",
          mode.enabled ? "bg-accent" : "bg-line",
        )}
      >
        <span
          className={cn(
            "absolute size-3 rounded-full bg-surface shadow-sm transition-transform",
            mode.enabled ? "translate-x-3.5" : "translate-x-0.5",
          )}
        />
      </span>
    </button>
  );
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

  const enabled = persistent.active || persistent.paused;

  const details: ReactNode = persistent.running
    ? (
        <div className="space-y-1 border-b border-line-soft px-3 py-2 text-xs">
          {persistent.objective && <div className="line-clamp-2 font-medium text-ink" title={persistent.objective}>{persistent.objective}</div>}
          {persistent.progress && <div className="line-clamp-2 whitespace-pre-wrap text-ink-muted">{persistent.progress}</div>}
          {persistent.meta && <div className="text-ink-muted">{persistent.meta}</div>}
          {persistent.pauseReason && <div className="text-ink-muted">{persistent.pauseReason}</div>}
          {persistent.hint && <div className="text-ink-muted">{persistent.hint}</div>}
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
        <ModeSwitch
          Icon={InfinityIcon}
          mode={{
            title: persistent.title,
            status: persistent.status,
            enabled,
            effective: enabled,
            busy: persistent.busy,
            disabled: persistent.startDisabled,
            toggleLabel: enabled ? persistent.offLabel : persistent.resumable ? persistent.resumeLabel : persistent.startLabel,
            onToggle: () => run(enabled ? persistent.onOff : persistent.resumable ? persistent.onResume : persistent.onStart),
          }}
        />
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
                  onSelect={() => run(persistent.onStop)}
                >
                  <Square className="size-3" />
                  <span>{persistent.stopLabel}</span>
                </SelectMenuItem>
              </div>
            )
          : null}
      </div>
      {computerUse && (
        <div>
          <ModeSwitch mode={computerUse} Icon={MousePointer2} />
          {computerUse.hint && <div className="px-3 pb-2 text-xs leading-4 text-ink-muted">{computerUse.hint}</div>}
        </div>
      )}
    </SelectMenu>
  );
}
