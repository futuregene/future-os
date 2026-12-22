import type { RemoteConversationSettingsState } from "./useRemoteConversationSettings";
import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { SelectMenu, SelectMenuItem } from "../../components/ui/SelectMenu";
import { modelThinkingLevels, resolveThinkingLevel, thinkingLevelName } from "../../integrations/agent/agentClient";
import { remoteAgentModelOptions, remoteModelReference } from "./remotePeerClient";

/**
 * A remote conversation's model and thinking level.
 *
 * Both are the *host's* settings for that conversation, applied there and run
 * there — which is why the labels say so and why a change is confirmed by the
 * host's own announcement rather than by this control.
 *
 * **The same picker as this app's own composer, in the same slot.** The model
 * and its thinking level share one trigger and one menu: the two run together
 * (the level list is derived from the model), so making the reader open a
 * second dropdown after a model change was one decision split in two. Built
 * from the local composer's trigger and item markup — the shape is what makes a
 * remote conversation's control row read as this app's.
 *
 * Disabled while a change is in flight: the host applies one at a time, and a
 * second choice fired at it would be a race the user cannot see.
 *
 * **What the trigger says when it has nothing to say is a *word*, not this
 * control's label.** `modelLabel` is a full sentence ("Model for this
 * conversation (on that computer)") written for the tooltip and the
 * screen-reader name; used as the visible fallback it filled a `max-w-48`
 * trigger with its own opening clause — "Model for this conversation (…" — every
 * time the value was unknown, which is every open, until the host answered. The
 * visible fallback is the same short word this app's own composer uses
 * (`common:modelFallback`), and while the read is in flight the control says so
 * instead, so a slow read reads as a slow read.
 *
 * A refusal is *shown*, not merely held: the control falls back to what the host
 * still has, and without the reason beside it the user sees a value snap back
 * for no stated cause. The message is a shell of one line under the pickers, and
 * carries the full text in its tooltip because the header has a fixed height.
 */
export function RemoteConversationSettings({
  settings,
}: {
  settings: RemoteConversationSettingsState;
}) {
  const { t } = useTranslation("remotePeer");
  const [modelThinkingMenuOpen, setModelThinkingMenuOpen] = useState(false);
  const busy = settings.saving;
  const activeModel = settings.models.find(model => remoteModelReference(model) === settings.model);
  // The host's catalogue, in this app's model-option shape: the host's rows carry
  // the same fields as a local one, so the same rule decides both pickers.
  const modelOptions = remoteAgentModelOptions(settings.models);
  // The thinking level this control shows. A level the host's model does not
  // offer (stored before its `thinkingLevels` narrowed, or written by an older
  // client) is shown as that model's own starting level — the host's agent clamps
  // it, so displaying it as the running effort would be wrong. With no level yet
  // the model's own starting level stands (`default` on a current host).
  const thinkingLevels = modelThinkingLevels(settings.model ?? "", modelOptions);
  const activeThinkingLevel = resolveThinkingLevel(settings.thinkingLevel, settings.model ?? "", modelOptions);
  // A list holding only the implicit `default` offers no choice, so the picker
  // is disabled rather than opening a menu with one row.
  const thinkingChoice = thinkingLevels.length > 1;
  // The host can name a model its catalogue lists without a label, and can be
  // using one the catalogue does not list at all — both of which the phone's
  // control already answers, in this order, so the two controls read the same.
  const modelText = activeModel?.label || activeModel?.id || settings.model || "";
  const modelFallback = settings.loading ? t("settingsLoading") : t("common:modelFallback");
  const disabled = busy || (settings.models.length === 0 && !thinkingChoice);
  // One line for whichever failed last, and the write's own reason first: it is
  // the one the user just caused, and it says their choice did not take.
  const failure = settings.writeError
    ? t("settingsSaveFailed", { message: settings.writeError })
    : settings.readError
      ? t("settingsReadFailed", { message: settings.readError })
      : null;

  return (
    <div className="flex shrink-0 flex-col items-end">
      <SelectMenu
        open={modelThinkingMenuOpen}
        onDismiss={() => setModelThinkingMenuOpen(false)}
        panelClassName="max-h-[60vh] w-56 overflow-y-auto"
        trigger={(
          <button
            aria-label={`${t("modelAndThinkingLabel")}: ${modelText || modelFallback}, ${thinkingLevelName(activeThinkingLevel)}`}
            className="inline-flex h-7 max-w-64 min-w-0 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-50"
            disabled={disabled}
            onClick={() => setModelThinkingMenuOpen(open => !open)}
            title={t("modelAndThinkingLabel")}
            type="button"
          >
            {/* The host's catalogue can arrive without the current model in it (a
                model removed there, or one it resolves itself). Keeping that value
                on screen is what stops the control from silently showing the first
                entry as if it were selected. */}
            <span className="truncate">{modelText || modelFallback}</span>
            <span className="shrink-0 rounded bg-surface-subtle px-1.5 py-0.5 text-[11px] leading-none text-ink-muted">
              {thinkingLevelName(activeThinkingLevel)}
            </span>
            <ChevronDown className="size-3 shrink-0" />
          </button>
        )}
      >
        <div data-model-options>
          {settings.model && !activeModel
            ? (
                <SelectMenuItem className="py-1" selected onSelect={() => setModelThinkingMenuOpen(false)}>
                  <span className="min-w-0 flex-1 truncate font-medium leading-tight text-ink">{settings.model}</span>
                </SelectMenuItem>
              )
            : null}
          {settings.models.map(model => (
            <SelectMenuItem
              className="py-1"
              key={remoteModelReference(model)}
              selected={remoteModelReference(model) === settings.model}
              onSelect={() => {
                setModelThinkingMenuOpen(false);
                void settings.setModel(remoteModelReference(model));
              }}
            >
              <span className="min-w-0 flex-1 space-y-0.5">
                <span className="block truncate font-medium leading-tight text-ink">{model.label ?? model.id}</span>
                {model.provider
                  ? <span className="block truncate text-xs leading-tight text-ink-muted">{model.provider}</span>
                  : null}
              </span>
            </SelectMenuItem>
          ))}
        </div>
        <div data-thinking-options>
          <div className="px-3 pt-2 pb-1 text-[11px] font-medium text-ink-muted">
            {t("thinkingLevelLabel")}
          </div>
          {thinkingLevels.map(level => (
            <SelectMenuItem
              disabled={busy || !thinkingChoice}
              key={level}
              selected={activeThinkingLevel === level}
              onSelect={() => {
                setModelThinkingMenuOpen(false);
                void settings.setThinkingLevel(level);
              }}
            >
              <span className="min-w-0 flex-1 truncate font-medium text-ink">{thinkingLevelName(level)}</span>
            </SelectMenuItem>
          ))}
        </div>
      </SelectMenu>
      {failure
        ? (
            <p
              className="mt-0.5 max-w-72 truncate text-xs text-danger"
              role="alert"
              title={failure}
            >
              {failure}
            </p>
          )
        : null}
    </div>
  );
}
