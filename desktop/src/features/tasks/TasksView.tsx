import type { AgentModelOption } from "../../integrations/agent/agentClient";
import type { TaskBackend } from "./taskBackend";
import type { TaskInput, TaskView } from "./useTasks";
import { open } from "@tauri-apps/plugin-dialog";
import { ChevronDown, ChevronLeft, ChevronRight, FolderOpen, Plus, Trash2 } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { Select } from "../../components/ui/Select";
import { TextInput } from "../../components/ui/TextInput";
import { modelThinkingLevels, resolveThinkingLevel, thinkingLevelName } from "../../integrations/agent/agentClient";
import { useProviderNames } from "../../integrations/agent/useProviderNames";
import { formatDateTime } from "../../lib/date";
import { noteModule } from "../../lib/telemetry";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { useTauriEvent } from "../../lib/useTauriEvent";
import { MarkdownContent } from "../markdown/MarkdownContent";
import { timezoneLabel, timezoneName } from "./timezoneChoice";
import { TimezoneField } from "./TimezoneField";
import { useTasks } from "./useTasks";

/**
 * Task times are epoch milliseconds; the date helpers take ISO strings.
 * `timeZone` is the task's own zone: the same instant must read as the time the
 * schedule means, even when the person looking at it sits elsewhere.
 */
function formatEpoch(ms: number | null, locale: string, timeZone?: string): string {
  return ms == null ? "" : formatDateTime(new Date(ms).toISOString(), locale, timeZone);
}

const WEEKDAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;

/**
 * Trigger modes the form can edit (mirrors the kernel's schedule modes). The
 * empty string is a new task's unchosen state: with the run-now button gone,
 * a manual task can no longer be fired from anywhere in the UI, so the form
 * stops offering "manual" as a fresh choice — it must be picked, like the
 * model is. A task that already is manual keeps the option so an edit
 * round-trips instead of silently rewriting it into a scheduled one.
 */
type TriggerMode = "" | "manual" | "once" | "interval" | "daily" | "weekly" | "monthly" | "yearly";

/**
 * Whether a schedule's times are wall-clock times. Only these read a time zone:
 * "every N seconds/minutes" counts from its anchor, and a manual task has no
 * schedule at all, so the form asks which clock the times belong to after one of these
 * modes is chosen — never before the trigger that uses it.
 */
function triggerReadsClock(mode: TriggerMode): boolean {
  return mode === "once" || mode === "daily" || mode === "weekly" || mode === "monthly" || mode === "yearly";
}

interface DraftTrigger {
  mode: TriggerMode;
  date: string;
  time: string;
  /** The number half of an interval, in `everyUnit`. */
  everyValue: number | "";
  /** The unit an interval is stored in; seconds is the shortest offered. */
  everyUnit: IntervalUnit;
  /** The CLI's grid origin is not an editable field. */
  anchor?: number;
  days: string[];
  day: number | "";
  month: number | "";
}

/**
 * Units the interval form offers, shortest first. Seconds and minutes are
 * stored as such; hours and days are converted to minutes on save, so a row
 * written by this form reads the same to every client that predates it.
 */
type IntervalUnit = "s" | "m" | "h" | "d";
const INTERVAL_UNITS: IntervalUnit[] = ["s", "m", "h", "d"];

/**
 * Zones offered by the time-zone picker live in `./timezoneChoice`: every zone
 * this webview knows, named in the reader's language with its offset beside it.
 */

const emptyTrigger: DraftTrigger = {
  mode: "",
  date: "",
  time: "",
  everyValue: 60,
  everyUnit: "m",
  days: ["mon"],
  day: 1,
  month: 12,
};

/**
 * A new task's starting point.
 *
 * It deliberately leaves the model and the thinking level unset: both are
 * per-run spending decisions that belong to the user, so the form makes them
 * pick (and refuses a save until they have) instead of inheriting an app
 * default nobody chose. The conversation mode is chat, which is what a task
 * that only reads, writes text or calls tools needs — and, unlike a workspace
 * conversation, it needs no working directory.
 */
const emptyDraft = {
  name: "",
  /** `prompt` (run the prompt with the agent) or `command` (run a line). */
  action: "prompt",
  prompt: "",
  /** The line a command task runs; empty for a prompt task. */
  command: "",
  /** A command's deadline in seconds; empty = the one-hour default. */
  commandTimeout: "",
  cwd: "",
  modelId: "",
  thinkingLevel: "",
  /**
   * The zone the schedule's wall-clock times are read in. Empty means "this
   * machine's zone", which the host resolves when it stores the task (Beijing
   * when it cannot read one); every other value is a concrete IANA name.
   */
  timezone: "",
  sessionPolicy: "new",
  sessionRetention: "keep",
  conversationMode: "chat",
  enabled: true,
  trigger: { ...emptyTrigger },
};

type Draft = typeof emptyDraft;

function triggerFromTask(task: TaskView): DraftTrigger {
  // A stored manual task keeps its mode so the edit round-trips: with the
  // run-now button gone it can no longer be fired by hand, but silently
  // rewriting it into a schedule would move a task the user did not touch.
  if (task.triggerKind !== "schedule")
    return { ...emptyTrigger, mode: "manual" };
  const trigger = task.trigger as Record<string, unknown>;
  const mode = String(trigger.mode ?? "daily") as TriggerMode;
  const interval = intervalDraft(trigger);
  return {
    mode,
    date: String(trigger.date ?? ""),
    time: String(trigger.time ?? ""),
    everyValue: interval.value,
    everyUnit: interval.unit,
    anchor: typeof trigger.anchor === "number" ? trigger.anchor : undefined,
    days: Array.isArray(trigger.days) ? (trigger.days as string[]) : ["mon"],
    day: Number(trigger.day ?? 1),
    month: Number(trigger.month ?? 12),
  };
}

/**
 * A stored interval as the form shows it: seconds when the row stores them,
 * otherwise the largest unit that divides the stored minutes evenly, so 720
 * comes back as "12 hours" and not "720 minutes".
 */
function intervalDraft(trigger: Record<string, unknown>): { value: number; unit: IntervalUnit } {
  const seconds = Number(trigger.every_seconds ?? 0);
  if (Number.isFinite(seconds) && seconds > 0)
    return { value: seconds, unit: "s" };
  // A trigger that is not an interval yet (the form was just switched to one)
  // starts at the old default cadence: an hour was only promoted because 60
  // minutes is a real stored value, and inventing it here would save 1 h for a
  // number the user never typed.
  if (trigger.every_minutes === undefined || trigger.every_minutes === null)
    return { value: 60, unit: "m" };
  const minutes = Number(trigger.every_minutes);
  if (Number.isFinite(minutes) && minutes > 0 && minutes % (24 * 60) === 0)
    return { value: minutes / (24 * 60), unit: "d" };
  if (Number.isFinite(minutes) && minutes > 0 && minutes % 60 === 0)
    return { value: minutes / 60, unit: "h" };
  return { value: Number.isFinite(minutes) && minutes > 0 ? minutes : 60, unit: "m" };
}

function intervalTrigger(value: number, unit: IntervalUnit) {
  if (unit === "s")
    return { mode: "interval", every_seconds: value };
  const minutes = value * (unit === "d" ? 1440 : unit === "h" ? 60 : 1);
  return { mode: "interval", every_minutes: minutes };
}

function validNumber(value: number | "", max = Number.MAX_SAFE_INTEGER) {
  return value !== "" && Number.isSafeInteger(value) && value >= 1 && value <= max;
}

function triggerPayload(draft: DraftTrigger): { kind: string; trigger: Record<string, unknown> } | null {
  // No mode chosen yet: the caller reports the missing field, the way it does
  // for an unchosen model. (A stored manual task keeps its own mode below.)
  if (!draft.mode)
    return null;
  if (draft.mode === "manual")
    return { kind: "manual", trigger: {} };
  switch (draft.mode) {
    case "once":
      // The form validates both fields before sending the trigger.
      return { kind: "schedule", trigger: { mode: "once", date: draft.date, time: draft.time } };
    case "interval":
      return {
        kind: "schedule",
        trigger: {
          ...intervalTrigger(Number(draft.everyValue), draft.everyUnit),
          ...(draft.anchor ? { anchor: draft.anchor } : {}),
        },
      };
    case "weekly":
      return { kind: "schedule", trigger: { mode: "weekly", days: draft.days, time: draft.time } };
    case "monthly":
      return { kind: "schedule", trigger: { mode: "monthly", day: draft.day, time: draft.time } };
    case "yearly":
      return {
        kind: "schedule",
        trigger: { mode: "yearly", month: draft.month, day: draft.day, time: draft.time },
      };
    default:
      return { kind: "schedule", trigger: { mode: "daily", time: draft.time } };
  }
}

/**
 * An interval in the briefest accurate wording: seconds below a minute, then
 * exact hours and days promoted to their own unit, and plain minutes otherwise.
 */
function intervalLabel(
  t: (key: string, options?: Record<string, unknown>) => string,
  trigger: Record<string, unknown>,
): string {
  const seconds = Number(trigger.every_seconds ?? 0);
  if (Number.isFinite(seconds) && seconds > 0)
    return t("trigger.everySeconds", { seconds });
  const minutes = Number(trigger.every_minutes ?? 0);
  if (minutes > 0 && minutes % (24 * 60) === 0)
    return t("trigger.everyDays", { days: minutes / (24 * 60) });
  if (minutes > 0 && minutes % 60 === 0)
    return t("trigger.everyHours", { hours: minutes / 60 });
  return t("trigger.every", { minutes });
}

function summarizeTrigger(
  t: (key: string, options?: Record<string, unknown>) => string,
  task: TaskView,
  locale: string,
): string {
  if (task.triggerKind !== "schedule")
    return t("trigger.manual");
  const trigger = task.trigger as Record<string, unknown>;
  const time = String(trigger.time ?? "");
  switch (String(trigger.mode ?? "")) {
    case "once": {
      // The stored value is an ISO day; a task list that prints `2026-12-24
      // 09:00` verbatim is untranslated in a locale that writes dates its own
      // way. Format it, and fall back to the raw pair if it is unparsable.
      const date = String(trigger.date ?? "");
      if (!/^\d{4}-\d{2}-\d{2}$/.test(date))
        return `${date} ${time}`.trim();
      return formatDateTime(`${date}T${time || "00:00"}:00`, locale);
    }
    case "interval":
      return intervalLabel(t, trigger);
    case "weekly": {
      // The stored codes are `mon`/`fri`; a list that shows them raw is
      // untranslated in a Chinese UI. Localize each selected day.
      const days = Array.isArray(trigger.days) ? (trigger.days as string[]) : [];
      const labels = days.map(day => t(`weekday.${day}`));
      return `${labels.join(", ")} ${time}`;
    }
    case "monthly":
      return t("trigger.monthly", {
        day: Number(trigger.day ?? 1),
        time,
      });
    case "yearly":
      return t("trigger.yearly", {
        month: Number(trigger.month ?? 1),
        day: Number(trigger.day ?? 1),
        time,
      });
    default:
      return `${t("trigger.daily")} ${time}`;
  }
}

/** Left-nav "Scheduled tasks" panel: list, edit, runs. */
export function TasksView({
  initialTaskId,
  backend,
  leftPanelExpanded,
  modelOptions,
  onToggleLeftPanel,
  onOpenThread,
}: {
  /**
   * Which machine's tasks these are. Defaults to this app's own store, so the
   * local panel and this one are the same screen.
   */
  backend?: TaskBackend;
  initialTaskId?: string;
  leftPanelExpanded: boolean;
  /** Models the user has enabled (Settings → Models), the same list the composer offers. */
  modelOptions: AgentModelOption[];
  onToggleLeftPanel: () => void;
  onOpenThread: (threadId: string) => void;
}) {
  const { t, i18n } = useTranslation("tasks");
  useEffect(() => {
    noteModule("tasks");
  }, []);
  const locale = i18n.language;
  // Provider id → display name, so the model picker can say which vendor a
  // model runs on (two providers often expose the same model name).
  const providerNames = useProviderNames();
  const store = useTasks(backend);
  const [selectedId, setSelectedId] = useState<string | null>(initialTaskId ?? null);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<Draft>({ ...emptyDraft });
  const editorRef = useRef<HTMLDivElement>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  /** The delete confirmation lives in a dialog, not a browser `confirm()`. */
  const [deleting, setDeleting] = useState(false);
  const [deleteBusy, setDeleteBusy] = useState(false);

  const selected = useMemo(
    () => store.tasks.find(task => task.id === selectedId) ?? null,
    [store.tasks, selectedId],
  );

  const startCreate = useCallback(() => {
    setSelectedId(null);
    setEditing(true);
    setSaveError(null);
    setDraft({ ...emptyDraft });
  }, []);

  /**
   * Open the editor on a stored task.
   *
   * The stored level is snapped to what the task's model offers, exactly as the
   * agent will snap it when the run starts: the form would otherwise open with a
   * blank picker (its value absent from the options) and then save a level the
   * run immediately replaces. A level the model does offer is left untouched.
   */
  const startEdit = useCallback((task: TaskView) => {
    setSelectedId(task.id);
    setEditing(true);
    setSaveError(null);
    setDraft({
      name: task.name,
      action: task.action ?? "prompt",
      prompt: task.prompt,
      command: task.command ?? "",
      commandTimeout: task.commandTimeoutSecs ? String(task.commandTimeoutSecs) : "",
      cwd: task.cwd,
      modelId: task.modelId ?? "",
      thinkingLevel: task.thinkingLevel
        ? resolveThinkingLevel(task.thinkingLevel, task.modelId ?? "", modelOptions)
        : "",
      timezone: task.timezone ?? "",
      sessionPolicy: task.sessionPolicy,
      sessionRetention: task.sessionRetention,
      conversationMode: task.conversationMode,
      enabled: task.enabled,
      trigger: triggerFromTask(task),
    });
  }, [modelOptions]);

  const save = useCallback(async () => {
    if (saving)
      return;
    const isCommand = draft.action === "command";
    const timeoutSeconds = Number(draft.commandTimeout);
    // Let the user clear a number and type its replacement without inserting
    // a leading 1. Only a blank month has an established default (January).
    const trigger = { ...draft.trigger, month: draft.trigger.month === "" ? 1 : draft.trigger.month };
    const input: TaskInput = {
      name: draft.name.trim(),
      action: draft.action,
      prompt: draft.prompt,
      // A command task stores the line and its deadline; a prompt task stores
      // neither (the columns are NULL, not an empty string).
      command: isCommand ? draft.command.trim() : null,
      commandTimeoutSecs: isCommand && draft.commandTimeout ? timeoutSeconds : null,
      cwd: draft.cwd.trim(),
      modelId: draft.modelId || null,
      thinkingLevel: draft.thinkingLevel || null,
      // Empty stands for "this machine's zone"; the host resolves and stores a
      // concrete name so the schedule keeps its meaning.
      timezone: draft.timezone,
      sessionPolicy: draft.sessionPolicy,
      // Only a per-run conversation can be deleted, so the form never sends the
      // combination that means nothing (see `parse_session_retention`).
      sessionRetention: draft.sessionPolicy === "new" ? draft.sessionRetention : "keep",
      conversationMode: draft.conversationMode,
      enabled: draft.enabled,
    };
    // One message per missing decision, in the form's own order: a task that
    // names no model would run on whatever the app happens to default to, and
    // the form does not offer that choice, so saving one is refused rather
    // than silently reinterpreted. The trigger comes last — with the run-now
    // button gone it is the one decision that must exist before a save, but
    // it sits at the bottom of the form.
    function invalid(field: string, message: string) {
      setSaveError(message);
      const control = editorRef.current?.querySelector<HTMLElement>(`[name="${field}"]`);
      control?.focus({ preventScroll: true });
      control?.scrollIntoView?.({ block: "center" });
    }
    if (!input.name) {
      return invalid("name", t("form.required"));
    }
    else if (isCommand ? !input.command : !input.prompt.trim()) {
      return invalid(isCommand ? "command" : "prompt", t(isCommand ? "form.commandRequired" : "form.promptRequired"));
    }
    else if (input.commandTimeoutSecs != null && !validNumber(input.commandTimeoutSecs)) {
      return invalid("commandTimeout", t("form.positiveInteger", { field: t("form.commandTimeout") }));
    }
    // A command has no conversation to carry a workspace, so its directory is
    // always asked for — that is where the line runs.
    else if ((draft.conversationMode === "workspace" || isCommand) && !input.cwd) {
      return invalid("cwd", t("form.cwdRequired"));
    }
    else if (!isCommand && !input.modelId) {
      return invalid("modelId", t("form.modelRequired"));
    }
    else if (!isCommand && !input.thinkingLevel) {
      return invalid("thinkingLevel", t("form.thinkingRequired"));
    }
    else {
      const payload = triggerPayload(trigger);
      if (!payload) {
        return invalid("mode", t("form.triggerRequired"));
      }
      else if (trigger.mode === "interval"
        && (!validNumber(trigger.everyValue)
          || !validNumber(Number(payload.trigger.every_seconds ?? payload.trigger.every_minutes)))) {
        return invalid("everyValue", t("form.positiveInteger", { field: t("form.every") }));
      }
      else if (trigger.mode === "yearly" && !validNumber(trigger.month, 12)) {
        return invalid("month", t("form.numberRange", { field: t("form.month"), max: 12 }));
      }
      else if ((trigger.mode === "monthly" || trigger.mode === "yearly") && !validNumber(trigger.day, 31)) {
        return invalid("day", t("form.numberRange", { field: t(trigger.mode === "monthly" ? "form.day" : "form.dayOfMonth"), max: 31 }));
      }
      else if (trigger.mode === "once" && !trigger.date.trim()) {
        return invalid("date", t("form.dateRequired"));
      }
      else if (trigger.mode === "weekly" && !trigger.days.length) {
        return invalid("days", t("form.weekdayRequired"));
      }
      else if (triggerReadsClock(trigger.mode) && !trigger.time.trim()) {
        return invalid("time", t("form.timeRequired"));
      }
      else {
        input.triggerKind = payload.kind;
        input.trigger = payload.trigger;
      }
    }
    setSaving(true);
    setSaveError(null);
    try {
      if (selectedId) {
        await store.updateTask(selectedId, input);
      }
      else {
        const created = await store.createTask(input);
        setSelectedId(created?.id ?? null);
      }
      setEditing(false);
    }
    catch (caught) {
      setSaveError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setSaving(false);
    }
  }, [draft, saving, selectedId, store, t]);

  /**
   * Remove the task, then drop the dialog. Deleting only marks the row
   * (`deleted_at`): a run already executing carries its own snapshot and
   * finishes into the ledger untouched, so there is nothing to cancel here —
   * the confirm dialog is about losing the schedule, not stopping a run.
   */
  const confirmDelete = useCallback(async () => {
    if (!selected)
      return;
    setDeleteBusy(true);
    try {
      await store.deleteTask(selected.id);
      setDeleting(false);
      setSelectedId(null);
      setEditing(false);
    }
    catch (caught) {
      setSaveError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setDeleteBusy(false);
    }
  }, [selected, store]);

  return (
    <section className="flex h-full min-h-0 flex-col bg-surface">
      <header className="flex h-14 shrink-0 items-center gap-3 border-b border-line-soft px-4">
        {!leftPanelExpanded
          ? (
              <Button aria-label={t("showSidebar")} size="xs" variant="ghost" onClick={onToggleLeftPanel}>
                <ChevronLeft className="size-4" />
              </Button>
            )
          : null}
        <h1 className="min-w-0 flex-1 truncate text-sm font-semibold text-ink">{t("title")}</h1>
        <Button disabled={saving} leftIcon={<Plus className="size-3.5" />} size="sm" variant="primary" onClick={startCreate}>
          {t("new")}
        </Button>
      </header>

      <div className="flex min-h-0 flex-1">
        <div className="w-72 shrink-0 overflow-y-auto border-r border-line-soft">
          {store.error
            ? <p className="px-4 py-3 text-xs text-danger">{store.error}</p>
            : null}
          {store.tasks.length === 0 && !store.loading && !store.error
            ? <p className="px-4 py-6 text-xs text-ink-muted">{t("empty")}</p>
            : null}
          {store.tasks.map((task) => {
            // A queued request wins over the last run's status: it is what the
            // user is waiting on after pressing "run now" while the task was
            // busy, and the panel would otherwise look like the button did
            // nothing until the in-flight run ends.
            const status = task.queued
              ? t("status.queued")
              : task.latestRun
                ? t(`status.${task.latestRun.status}`)
                : null;
            return (
              <button
                key={task.id}
                aria-current={task.id === selectedId ? "true" : undefined}
                disabled={saving}
                className={`flex w-full flex-col gap-1.5 border-b border-line-soft px-4 py-3 text-left transition-colors ${task.id === selectedId ? "bg-surface-selected" : "hover:bg-surface-subtle"}`}
                type="button"
                onClick={() => {
                  setSelectedId(task.id);
                  setEditing(false);
                }}
              >
                <span className="flex items-center gap-2">
                  <span className={`size-1.5 shrink-0 rounded-full ${task.enabled ? "bg-accent" : "bg-line"}`} />
                  <span className="min-w-0 flex-1 truncate text-sm text-ink">{task.name}</span>
                  {status
                    ? <span className={`shrink-0 text-xs ${task.queued ? "text-accent" : "text-ink-muted"}`}>{status}</span>
                    : null}
                </span>
                <span className="truncate pl-3.5 text-xs text-ink-soft">{summarizeTrigger(t, task, locale)}</span>
                {task.enabled && task.nextDueAt
                  ? (
                      <span className="truncate pl-3.5 text-xs tabular-nums text-ink-muted">
                        {t("nextDue")}
                        {" "}
                        {formatEpoch(task.nextDueAt, locale, task.timezone)}
                      </span>
                    )
                  : null}
                {!task.enabled && <span className="pl-3.5 text-xs text-ink-muted">{t("paused")}</span>}
              </button>
            );
          })}
        </div>

        <div ref={editorRef} key={editing ? "editor" : `task:${selectedId}`} className="min-w-0 flex-1 scroll-pb-32 overflow-y-auto">
          {editing
            ? (
                <TaskForm
                  draft={draft}
                  error={saveError}
                  saving={saving}
                  models={modelOptions}
                  providerNames={providerNames}
                  onCancel={() => setEditing(false)}
                  onChange={(patch) => {
                    setSaveError(null);
                    setDraft(current => ({ ...current, ...patch }));
                  }}
                  onSave={() => void save()}
                />
              )
            : selected
              ? (
                  <TaskDetail
                    deleteBusy={deleteBusy}
                    onDelete={() => {
                      setSaveError(null);
                      setDeleting(true);
                    }}
                    store={store}
                    task={selected}
                    onEdit={() => startEdit(selected)}
                    onOpenThread={onOpenThread}
                  />
                )
              : <p className="px-6 py-10 text-sm text-ink-muted">{selectedId ? !store.loading && !store.error && t("unavailable") : t("selectHint")}</p>}
        </div>
      </div>

      <Dialog
        description={t("deleteConfirm", { name: selected?.name ?? "" })}
        footer={(
          <>
            <Button disabled={deleteBusy} onClick={() => setDeleting(false)} type="button" variant="ghost">
              {t("common:cancel")}
            </Button>
            <Button disabled={deleteBusy} onClick={() => void confirmDelete()} type="button" variant="danger">
              {deleteBusy ? t("deleting") : t("common:delete")}
            </Button>
          </>
        )}
        onClose={() => !deleteBusy && setDeleting(false)}
        open={deleting}
        title={t("deleteTitle")}
      >
        <p className="text-sm leading-5 text-ink-soft">{t("deleteDetail")}</p>
        {saveError && <p className="mt-2 text-sm text-danger" role="alert">{saveError}</p>}
      </Dialog>
    </section>
  );
}

function TaskForm({
  draft,
  error,
  saving,
  models,
  providerNames,
  onChange,
  onCancel,
  onSave,
}: {
  draft: Draft;
  error: string | null;
  saving: boolean;
  /** Enabled models only — the same list the composer offers. */
  models: AgentModelOption[];
  /** Provider id → display name, so each model option can name its vendor. */
  providerNames: Record<string, string>;
  onChange: (patch: Partial<Draft>) => void;
  onCancel: () => void;
  onSave: () => void;
}) {
  const { i18n, t } = useTranslation("tasks");
  const [browseError, setBrowseError] = useState<string | null>(null);
  const locale = i18n.language;
  const trigger = draft.trigger;
  const workspaceConversation = draft.conversationMode === "workspace";
  const commandAction = draft.action === "command";
  const setTrigger = (patch: Partial<DraftTrigger>) => onChange({ trigger: { ...trigger, ...patch } });
  // A task may already point at a model the user has since disabled. It stays
  // selectable (dropping it would silently rewrite the task on the next save),
  // listed after the enabled ones so the difference is visible.
  const enabledKeys = new Set(models.map(model => `${model.provider}/${model.id}`));
  const pinned = draft.modelId && !enabledKeys.has(draft.modelId) ? draft.modelId : null;
  // The levels this task's model offers — the agent clamps anything else, so the
  // form does not offer it in the first place. A list holding only the implicit
  // `default` means there is no level to choose, so the control is disabled.
  const thinkingLevels = modelThinkingLevels(draft.modelId, models);
  const supportsThinking = thinkingLevels.length > 1;
  /**
   * Switching models keeps the level when the new model offers it and otherwise
   * resets it to that model's starting level. A task can hold a level from an
   * earlier model, and saving it unchanged onto a model that does not offer it
   * would pin an effort the run snaps away from.
   */
  const chooseModel = (modelId: string) =>
    onChange({ modelId, thinkingLevel: resolveThinkingLevel(draft.thinkingLevel, modelId, models) });

  /**
   * Pick the working directory in the OS directory chooser. Cancelling leaves
   * the field alone (the dialog answers null, not an error), and a picker that
   * cannot open at all must not clear a path the user already typed.
   */
  const chooseDirectory = async () => {
    setBrowseError(null);
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: draft.cwd || undefined });
      if (typeof picked === "string")
        onChange({ cwd: picked });
    }
    catch (error) {
      setBrowseError(error instanceof Error ? error.message : String(error));
    }
  };

  return (
    <div className="min-w-0 space-y-5 px-6 pt-5" inert={saving}>
      <h2 className="text-sm font-semibold text-ink">{t("form.title")}</h2>

      <label className="block space-y-1.5">
        <span className="text-xs text-ink-soft">{t("form.name")}</span>
        {/* The visible caption is a sibling span, not a `<label>` text node, so an
            assistive reader (and anything else that matches by accessible name)
            would see an unnamed edit field: the name is stated here as well. */}
        <TextInput name="name" aria-label={t("form.name")} value={draft.name} onChange={e => onChange({ name: e.target.value })} />
      </label>

      {/* One action per task, asked first: it decides what the rest of the
          form means. A command task has no agent turn, so the model, thinking
          and conversation settings below are not shown for it. */}
      <div className="block space-y-1.5">
        <span className="text-xs text-ink-soft">{t("form.action")}</span>
        <Select aria-label={t("form.action")} value={draft.action} onChange={e => onChange({ action: e.target.value })}>
          <option value="prompt">{t("form.actionPrompt")}</option>
          <option value="command">{t("form.actionCommand")}</option>
        </Select>
        <p className="text-xs text-ink-muted">{t("form.actionHint")}</p>
      </div>

      {commandAction
        ? (
            <>
              <label className="block space-y-1.5">
                <span className="text-xs text-ink-soft">{t("form.command")}</span>
                <textarea
                  name="command"
                  aria-label={t("form.command")}
                  className="min-h-20 w-full rounded-md border border-line-soft bg-surface px-3 py-2 font-mono text-sm text-ink outline-none focus:border-focus focus:ring-2 focus:ring-focus"
                  placeholder={t("form.commandPlaceholder")}
                  spellCheck={false}
                  value={draft.command}
                  onChange={e => onChange({ command: e.target.value })}
                />
                <p className="text-xs text-ink-muted">{t("form.commandHint")}</p>
              </label>
              <label className="block space-y-1.5">
                <span className="text-xs text-ink-soft">{t("form.commandTimeout")}</span>
                <TextInput
                  name="commandTimeout"
                  aria-label={t("form.commandTimeout")}
                  min={1}
                  placeholder={t("form.commandTimeoutPlaceholder")}
                  type="number"
                  value={draft.commandTimeout}
                  onChange={e => onChange({ commandTimeout: e.target.value })}
                />
              </label>
            </>
          )
        : (
            <label className="block space-y-1.5">
              <span className="text-xs text-ink-soft">{t("form.prompt")}</span>
              <textarea
                name="prompt"
                aria-label={t("form.prompt")}
                className="min-h-32 w-full rounded-md border border-line-soft bg-surface px-3 py-2 text-sm text-ink outline-none focus:border-focus focus:ring-2 focus:ring-focus"
                spellCheck={false}
                value={draft.prompt}
                onChange={e => onChange({ prompt: e.target.value })}
              />
            </label>
          )}

      {/* The directory belongs to the conversation's type, so it is asked for
          where that choice is made: a workspace conversation *is* its folder,
          while a chat conversation runs in the workspace it carries with it.
          A command task has no conversation at all — its directory is simply
          where the line runs. */}
      {commandAction
        ? null
        : (
            <div className="block space-y-1.5">
              <span className="text-xs text-ink-soft">{t("form.conversationMode")}</span>
              <Select aria-label={t("form.conversationMode")} value={draft.conversationMode} onChange={e => onChange({ conversationMode: e.target.value })}>
                <option value="chat">{t("form.conversationChat")}</option>
                <option value="workspace">{t("form.conversationWorkspace")}</option>
              </Select>
              <p className="text-xs text-ink-muted">{t("form.conversationModeHint")}</p>
            </div>
          )}

      {workspaceConversation || commandAction
        ? (
            <div className="block space-y-1.5">
              <span className="text-xs text-ink-soft">{t("form.cwd")}</span>
              {/* `min-w-0 flex-1` on the field and `shrink-0` on the button:
                  the input's own width used to push the button past the panel
                  edge, leaving "browse" half cut off. */}
              {browseError && <p className="text-xs text-danger" role="alert">{browseError}</p>}
              <div className="flex items-center gap-2">
                <TextInput
                  name="cwd"
                  aria-label={t("form.cwd")}
                  className="min-w-0 flex-1"
                  placeholder={t("form.cwdPlaceholder")}
                  value={draft.cwd}
                  onChange={e => onChange({ cwd: e.target.value })}
                />
                <Button
                  className="shrink-0"
                  leftIcon={<FolderOpen className="size-3.5" />}
                  size="md"
                  variant="secondary"
                  onClick={() => void chooseDirectory()}
                >
                  {t("form.browse")}
                </Button>
              </div>
            </div>
          )
        : null}

      {/* Everything below describes an agent turn: which model, how hard it
          thinks, and which conversation the run opens. A command task has none
          of those, so they are not offered. */}
      {commandAction
        ? null
        : (
            <>
              <div className="grid grid-cols-2 gap-3">
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.model")}</span>
                  <Select name="modelId" value={draft.modelId} onChange={e => chooseModel(e.target.value)}>
                    {/* No "default" entry: the model is the user's decision, and an
                empty value only ever means "not chosen yet". */}
                    <option value="" disabled>{t("form.modelPlaceholder")}</option>
                    {pinned ? <option value={pinned}>{pinned}</option> : null}
                    {models.map(model => (
                      <option key={`${model.provider}/${model.id}`} value={`${model.provider}/${model.id}`}>
                        {/* The vendor goes on every row: two providers often expose the
                    same model name, and a picker that only says the name cannot
                    tell them apart. Same shape as the composer's menu. */}
                        {`${model.label || model.id} · ${providerNames[model.provider] ?? model.provider}`}
                      </option>
                    ))}
                  </Select>
                  {models.length === 0
                    ? <p className="text-xs text-ink-muted">{t("form.modelsEmpty")}</p>
                    : null}
                </label>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.thinking")}</span>
                  <Select
                    name="thinkingLevel"
                    value={draft.thinkingLevel}
                    disabled={!supportsThinking}
                    title={supportsThinking ? undefined : t("agent:composer.thinkingUnsupported")}
                    onChange={e => onChange({ thinkingLevel: e.target.value })}
                  >
                    <option value="" disabled>{t("form.thinkingPlaceholder")}</option>
                    {/* The model's own list: a level outside it is clamped by the agent,
                so offering the full six would let the user pin an effort the run
                does not use. Not the model's `ThinkingLevelMap` (sparse, and an
                unmapped level is still accepted) — see `modelThinkingLevels`. */}
                    {thinkingLevels.map(level => (
                      <option key={level} value={level}>{thinkingLevelName(level)}</option>
                    ))}
                  </Select>
                  {!supportsThinking
                    ? <p className="text-xs text-ink-muted">{t("agent:composer.thinkingUnsupported")}</p>
                    : null}
                </label>
              </div>

              <div className="grid grid-cols-2 gap-4">
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.session")}</span>
                  <Select value={draft.sessionPolicy} onChange={e => onChange({ sessionPolicy: e.target.value })}>
                    <option value="new">{t("form.sessionNew")}</option>
                    <option value="existing">{t("form.sessionExisting")}</option>
                  </Select>
                </label>
                {/* Only a conversation that is opened per run can be thrown away after
            it: deleting a reused one would delete what the next run continues,
            so the choice is not offered there. */}
                {draft.sessionPolicy === "new"
                  ? (
                      <label className="block space-y-1.5">
                        <span className="text-xs text-ink-soft">{t("form.sessionRetention")}</span>
                        <Select value={draft.sessionRetention} onChange={e => onChange({ sessionRetention: e.target.value })}>
                          <option value="keep">{t("form.sessionRetentionKeep")}</option>
                          <option value="delete">{t("form.sessionRetentionDelete")}</option>
                        </Select>
                      </label>
                    )
                  : null}
              </div>
              {draft.sessionPolicy === "existing"
                ? <p className="text-xs text-ink-muted">{t("form.sessionExistingHint")}</p>
                : null}
              {draft.sessionPolicy === "new" && draft.sessionRetention === "delete"
                ? <p className="text-xs text-ink-muted">{t("form.sessionRetentionHint")}</p>
                : null}
            </>
          )}

      <fieldset className="space-y-3 rounded-md border border-line-soft p-3">
        <legend className="px-1 text-xs text-ink-soft">{t("form.trigger")}</legend>
        <Select
          aria-label={t("form.trigger")}
          name="mode"
          value={trigger.mode}
          onChange={e => setTrigger({ mode: e.target.value as TriggerMode })}
        >
          {/* An unchosen trigger is the empty option, required like the model:
              the run-now button is gone, so a task that runs only when the
              trigger fires must have one that can fire. A task that is already
              manual keeps its option below so an edit round-trips. */}
          <option value="" disabled>{t("form.triggerPlaceholder")}</option>
          {trigger.mode === "manual"
            ? <option value="manual">{t("triggerMode.manual")}</option>
            : null}
          <option value="once">{t("triggerMode.once")}</option>
          <option value="interval">{t("triggerMode.interval")}</option>
          <option value="daily">{t("triggerMode.daily")}</option>
          <option value="weekly">{t("triggerMode.weekly")}</option>
          <option value="monthly">{t("triggerMode.monthly")}</option>
          <option value="yearly">{t("triggerMode.yearly")}</option>
        </Select>

        {trigger.mode === "once"
          ? (
              <div className="grid grid-cols-2 gap-3">
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.date")}</span>
                  {/* Native date picker: a placeholder like "2026-12-24" read as
                      a date already chosen, and typed days were easy to fumble.
                      The picker starts empty and reports no value until one is
                      actually picked; the save refuses an empty one. */}
                  <TextInput required type="date" name="date" value={trigger.date} onChange={e => setTrigger({ date: e.target.value })} />
                </label>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.time")}</span>
                  {/* Same for the time: no default minute the user never chose. */}
                  <TextInput required type="time" name="time" value={trigger.time} onChange={e => setTrigger({ time: e.target.value })} />
                </label>
              </div>
            )
          : null}

        {trigger.mode === "interval"
          ? (
              <div className="grid grid-cols-2 gap-3">
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.every")}</span>
                  {/* Seconds are a real choice, not a rounded-away fraction: the
                      scheduler honours a cadence down to one second, so the
                      unit sits beside the number instead of being implied by
                      the label. */}
                  <TextInput
                    type="number"
                    min={1}
                    name="everyValue"
                    value={trigger.everyValue}
                    onChange={e => setTrigger({ everyValue: e.target.value === "" ? "" : e.target.valueAsNumber })}
                  />
                </label>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.everyUnit")}</span>
                  <Select
                    value={trigger.everyUnit}
                    onChange={e => setTrigger({ everyUnit: e.target.value as IntervalUnit })}
                  >
                    {INTERVAL_UNITS.map(unit => (
                      <option key={unit} value={unit}>{t(`form.unit.${unit}`)}</option>
                    ))}
                  </Select>
                </label>
              </div>
            )
          : null}

        {trigger.mode === "daily"
          ? (
              <label className="block space-y-1.5">
                <span className="text-xs text-ink-soft">{t("form.time")}</span>
                <TextInput type="time" name="time" value={trigger.time} onChange={e => setTrigger({ time: e.target.value })} />
              </label>
            )
          : null}

        {trigger.mode === "weekly"
          ? (
              <div className="space-y-2">
                <div className="flex flex-wrap gap-2">
                  {WEEKDAYS.map(day => (
                    <label key={day} className="flex items-center gap-1 text-xs text-ink">
                      <input
                        name="days"
                        checked={trigger.days.includes(day)}
                        type="checkbox"
                        onChange={(e) => {
                          const days = e.target.checked
                            ? [...trigger.days, day]
                            : trigger.days.filter(value => value !== day);
                          setTrigger({ days });
                        }}
                      />
                      {t(`weekday.${day}`)}
                    </label>
                  ))}
                </div>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.time")}</span>
                  <TextInput type="time" name="time" value={trigger.time} onChange={e => setTrigger({ time: e.target.value })} />
                </label>
              </div>
            )
          : null}

        {trigger.mode === "monthly"
          ? (
              <div className="space-y-2">
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.day")}</span>
                  <TextInput
                    type="number"
                    max={31}
                    min={1}
                    name="day"
                    value={trigger.day}
                    onChange={e => setTrigger({ day: e.target.value === "" ? "" : e.target.valueAsNumber })}
                  />
                </label>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.time")}</span>
                  <TextInput type="time" name="time" value={trigger.time} onChange={e => setTrigger({ time: e.target.value })} />
                </label>
                {/* The short-month rule is user-visible by design. */}
                <p className="text-2xs text-ink-muted">{t("form.shortMonthHint")}</p>
              </div>
            )
          : null}

        {trigger.mode === "yearly"
          ? (
              <div className="space-y-2">
                <div className="grid grid-cols-2 gap-3">
                  <label className="block space-y-1.5">
                    <span className="text-xs text-ink-soft">{t("form.month")}</span>
                    <TextInput
                      type="number"
                      max={12}
                      min={1}
                      placeholder="1"
                      name="month"
                      value={trigger.month}
                      onChange={e => setTrigger({ month: e.target.value === "" ? "" : e.target.valueAsNumber })}
                    />
                  </label>
                  <label className="block space-y-1.5">
                    <span className="text-xs text-ink-soft">{t("form.dayOfMonth")}</span>
                    <TextInput
                      type="number"
                      max={31}
                      min={1}
                      name="day"
                      value={trigger.day}
                      onChange={e => setTrigger({ day: e.target.value === "" ? "" : e.target.valueAsNumber })}
                    />
                  </label>
                </div>
                <label className="block space-y-1.5">
                  <span className="text-xs text-ink-soft">{t("form.time")}</span>
                  <TextInput type="time" name="time" value={trigger.time} onChange={e => setTrigger({ time: e.target.value })} />
                </label>
                {/* A clamped day is user-visible by design, the same rule the
                    monthly mode states. */}
                <p className="text-2xs text-ink-muted">{t("form.shortMonthHint")}</p>
              </div>
            )
          : null}

        {/* The zone belongs to the schedule, not to the task: it says which
            clock the times just chosen are read on, so it is asked for inside
            the trigger, after the mode that has times. Each row names the zone
            in the reader's language and spells out its offset: `Asia/Shanghai`
            is what gets saved, not what anyone reads. */}
        {triggerReadsClock(trigger.mode)
          ? (
              <TimezoneField
                locale={locale}
                onChange={zone => onChange({ timezone: zone })}
                value={draft.timezone}
              />
            )
          : null}
      </fieldset>

      <label className="flex items-center gap-2 text-xs text-ink">
        <input checked={draft.enabled} type="checkbox" onChange={e => onChange({ enabled: e.target.checked })} />
        {t("form.enabled")}
      </label>

      <div className="sticky bottom-0 z-10 space-y-2 border-t border-line-soft bg-surface py-3">
        <p className="rounded-md border border-warning-line bg-warning-soft px-3 py-2 text-xs text-warning">
          {t("form.fullPermissionWarning")}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <Button disabled={saving} size="sm" variant="primary" onClick={onSave}>{t(saving ? "form.saving" : "form.save")}</Button>
          <Button disabled={saving} size="sm" variant="ghost" onClick={onCancel}>{t("form.cancel")}</Button>
          {error && <p className="max-h-20 min-w-32 flex-1 overflow-y-auto text-xs wrap-break-word text-danger" role="alert">{error}</p>}
        </div>
      </div>
    </div>
  );
}

function TaskDetail({
  deleteBusy,
  onDelete,
  task,
  store,
  onEdit,
  onOpenThread,
}: {
  /** The delete dialog in the parent is working; the row button waits. */
  deleteBusy: boolean;
  /** Ask the parent to open the delete confirmation dialog. */
  onDelete: () => void;
  task: TaskView;
  store: ReturnType<typeof useTasks>;
  onEdit: () => void;
  onOpenThread: (threadId: string) => void;
}) {
  const { t, i18n } = useTranslation("tasks");
  const locale = i18n.language;
  // The trigger times are read on this clock: a detail page that omits it
  // cannot explain why 09:00 printed differently than the user's own morning.
  // The offset is taken at the next run rather than "now": the times that
  // follow are the ones this instant applies to, and a zone that observes
  // daylight saving is a different offset on the two sides of its own change.
  const timezoneRow: [string, string] = [
    t("colTimezone"),
    task.nextDueAt
      ? timezoneLabel(
          task.timezone,
          locale,
          new Date(task.nextDueAt),
          t("form.timezoneSystem"),
        )
      : timezoneName(task.timezone, locale) || t("form.timezoneSystem"),
  ];
  // A command task has no agent turn, so the rows that describe one (model,
  // thinking, conversation, session) would be defaults nothing reads. It gets
  // the line, its deadline and the directory it runs in instead.
  const settingsRows: Array<[string, string]> = task.action === "command"
    ? [
        [t("colAction"), t("actionCommand")],
        [t("colCommand"), task.command ?? ""],
        [
          t("form.commandTimeout"),
          t("form.commandTimeoutValue", { seconds: task.commandTimeoutSecs ?? 3600 }),
        ],
        [t("colCwd"), task.cwd.trim() || t("cwdHostProcess")],
        timezoneRow,
      ]
    : [
        // What the run will actually be: the model and thinking level are
        // per-task, so a detail page that omits them cannot answer "what
        // does this run on?".
        [t("colModel"), task.modelId ?? t("modelDefault")],
        // An unset level is the implicit `default` the agent applies
        // (send no thinking parameter); `thinkingLevelName` names that
        // value, so the row never reads as "missing".
        [t("colThinking"), thinkingLevelName(task.thinkingLevel)],
        // A chat task may name no directory at all: it runs in its own
        // conversation's workspace, and an empty row would read as "missing".
        [t("colCwd"), task.cwd.trim() || (task.conversationMode === "chat" ? t("cwdChatWorkspace") : "—")],
        timezoneRow,
        [t("colConversation"), t(task.conversationMode === "chat" ? "form.conversationChat" : "form.conversationWorkspace")],
        [t("form.session"), t(task.sessionPolicy === "existing" ? "form.sessionExisting" : "form.sessionNew")],
        [
          t("form.sessionRetention"),
          t(task.sessionPolicy === "new" && task.sessionRetention === "delete"
            ? "form.sessionRetentionDelete"
            : "form.sessionRetentionKeep"),
        ],
      ];
  // Closed by default: the page opens on what the task did, not on how it is
  // configured (see the section's comment).
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [toggleBusy, setToggleBusy] = useState(false);
  const [toggleError, setToggleError] = useState<string | null>(null);
  const { listRuns } = store;
  const { data: runs, error: runsError, loading, reload: refresh } = useAsyncResource(
    () => listRuns(task.id),
    [listRuns, task.id],
    [],
  );

  async function toggleEnabled() {
    setToggleBusy(true);
    setToggleError(null);
    try {
      await store.setEnabled(task.id, !task.enabled);
    }
    catch (error) {
      setToggleError(error instanceof Error ? error.message : String(error));
    }
    finally {
      setToggleBusy(false);
    }
  }

  // The runs of a task change while it is on screen (a run finishing). The host
  // announces those with the same "threads-updated" event the sidebar listens
  // to, so the detail re-reads its list rather than showing a ledger frozen at
  // open time.
  useTauriEvent("threads-updated", () => {
    void refresh();
  });

  return (
    <div className="space-y-6 px-6 py-5 pb-10">
      <div className="flex flex-wrap items-start gap-2.5">
        <div className="min-w-0 flex-[1_1_15rem]">
          <h2 className="text-base font-semibold wrap-break-word text-ink">{task.name}</h2>
          <p className="mt-1 text-xs text-ink-muted">
            {summarizeTrigger(t, task, locale)}
            {task.enabled && task.nextDueAt ? ` · ${t("nextDue")} ${formatEpoch(task.nextDueAt, locale, task.timezone)}` : ""}
          </p>
        </div>
        <Button size="sm" variant="secondary" onClick={() => onEdit()}>{t("edit")}</Button>
        <Button
          size="sm"
          variant={task.enabled ? "ghost" : "secondary"}
          disabled={toggleBusy}
          onClick={() => void toggleEnabled()}
        >
          {task.enabled ? t("disable") : t("enable")}
        </Button>
        <Button
          aria-label={t("delete")}
          disabled={deleteBusy}
          size="sm"
          variant="danger-soft"
          onClick={onDelete}
        >
          <Trash2 className="size-3.5" />
        </Button>
      </div>

      {toggleError && <p className="text-sm text-danger" role="alert">{toggleError}</p>}

      {/* The way into the definition sits above the history, not below it: a
          task that has run many times would otherwise push a one-line control
          far out of reach. The definition itself is still folded — you come
          here to see what happened, and the form is one click away. */}
      <section className="space-y-2">
        <button
          aria-expanded={settingsOpen}
          className="flex w-full cursor-pointer items-center gap-1.5 pl-3.5 text-left text-xs font-medium text-ink-soft hover:text-ink"
          onClick={() => setSettingsOpen(open => !open)}
          type="button"
        >
          {settingsOpen
            ? <ChevronDown className="size-3.5" />
            : <ChevronRight className="size-3.5" />}
          {t("settings")}
        </button>
        {settingsOpen
          ? (
              <div className="space-y-6 pt-1">
                <section className="space-y-2">
                  {/* The disclosure button above *is* this block's heading;
                      repeating it here would read as a second, nested
                      "Settings". */}
                  <dl className="grid grid-cols-[minmax(0,8rem)_minmax(0,1fr)] gap-x-4 gap-y-2.5 rounded-md border border-line-soft bg-surface-subtle px-3.5 py-3.5 text-xs">
                    {settingsRows.map(([label, value]) => (
                      <Fragment key={label}>
                        <dt className="text-ink-soft">{label}</dt>
                        <dd className="min-w-0 wrap-break-word text-ink">{value}</dd>
                      </Fragment>
                    ))}
                  </dl>
                </section>

                <section className="space-y-2">
                  <h3 className="pl-3.5 text-xs font-medium text-ink-soft">
                    {task.action === "command" ? t("command") : t("prompt")}
                  </h3>
                  <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-md border border-line-soft bg-surface-subtle px-3.5 py-3.5 text-xs leading-relaxed text-ink">
                    {task.action === "command" ? task.command ?? "" : task.prompt}
                  </pre>
                  {/* Only a prompt has versions; a command is edited in place. */}
                  {task.action === "command"
                    ? null
                    : (
                        <p className="pl-3.5 text-xs text-ink-muted">
                          {t("promptVersion", { version: task.promptVersion })}
                        </p>
                      )}
                </section>

              </div>
            )
          : null}
      </section>

      <section className="space-y-3">
        <h3 className="pl-3.5 text-xs font-medium text-ink-soft">{t("runs")}</h3>
        {runsError && <p className="pl-3.5 text-sm text-danger" role="alert">{runsError}</p>}
        {runs.length === 0
          ? (!runsError && <p className="pl-3.5 text-xs text-ink-muted">{t(loading ? "common:loading" : "runsNone")}</p>)
          : (
              // One card per run, with space between the cards: consecutive runs
              // used to share a single box separated by hairlines, and a run that
              // ends in a paragraph of summary ran into the next one's header.
              <ul className="space-y-3">
                {runs.map(run => (
                  <li key={run.id} className="overflow-hidden rounded-md border border-line-soft">
                    <div className="flex flex-wrap items-center gap-2 border-b border-line-soft bg-surface-subtle px-3.5 py-2.5 text-xs">
                      <span className="font-medium text-ink">{t(`status.${run.status}`)}</span>
                      <span aria-hidden className="text-line">·</span>
                      <span className="text-ink-muted">{t(`kind.${run.kind}`)}</span>
                      {run.promptVersion != null
                        ? (
                            <>
                              <span aria-hidden className="text-line">·</span>
                              <span className="text-ink-muted">
                                {t("runPromptVersion", { version: run.promptVersion })}
                              </span>
                            </>
                          )
                        : null}
                      <span aria-hidden className="text-line">·</span>
                      <span className="flex-auto tabular-nums text-ink-muted">
                        {run.startedAt ? formatEpoch(run.startedAt, locale, task.timezone) : ""}
                      </span>
                      {run.threadId
                        ? (
                            <Button size="xs" variant="ghost" onClick={() => onOpenThread(run.threadId as string)}>
                              {t("openConversation")}
                            </Button>
                          )
                        : null}
                    </div>
                    <div className="space-y-3 px-3.5 py-3">
                      {/* Only model replies are Markdown. In a command log, the
                          shell prompt and a price can look like math delimiters. */}
                      {run.errorMessage
                        ? <p className="text-xs leading-relaxed text-danger">{run.errorMessage}</p>
                        : run.resultSummary
                          ? (
                              <div className="text-xs leading-relaxed">
                                {task.action === "command"
                                  ? <pre className="whitespace-pre-wrap wrap-anywhere font-mono">{run.resultSummary}</pre>
                                  : <MarkdownContent content={run.resultSummary} />}
                              </div>
                            )
                          : <p className="text-xs leading-relaxed text-ink-soft">{t("runNoSummary")}</p>}
                      {/* The run's conversation is gone by design: say so, so the
                          missing "open conversation" reads as intended rather
                          than broken, and point at where the output is. */}
                      {run.sessionDeleted
                        ? <p className="text-2xs text-ink-muted">{t("runSessionDeleted")}</p>
                        : null}
                    </div>
                  </li>
                ))}
              </ul>
            )}
      </section>

    </div>
  );
}
