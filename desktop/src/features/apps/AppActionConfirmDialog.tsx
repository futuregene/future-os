import type { AppActionSummary } from "./appsClient";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";

export interface PendingAppAction {
  app: string;
  appTitle: string;
  action: AppActionSummary;
  run: () => void;
}

/**
 * Confirmation for an action that changes app state. Read-only actions run
 * immediately; POST/PUT/PATCH/DELETE ask first so a palette or widget click
 * cannot silently write.
 */
export function AppActionConfirmDialog({
  onClose,
  pending,
}: {
  onClose: () => void;
  pending: PendingAppAction | null;
}) {
  const { t } = useTranslation("apps");
  const action = pending?.action;
  const title = action?.title || action?.id || "";
  return (
    <Dialog
      className="max-w-md"
      description={pending ? `${pending.appTitle} · ${action?.method ?? ""} ${action?.path ?? ""}` : undefined}
      footer={(
        <>
          <Button size="sm" variant="secondary" onClick={onClose}>{t("actions.cancel")}</Button>
          <Button
            data-testid="app-action-confirm"
            size="sm"
            variant="primary"
            onClick={() => {
              const run = pending?.run;
              onClose();
              run?.();
            }}
          >
            {t("actions.confirm")}
          </Button>
        </>
      )}
      onClose={onClose}
      open={pending !== null}
      title={title ? t("actions.confirmTitle", { title }) : t("actions.confirmTitleFallback")}
    >
      <p className="text-xs leading-5 text-ink-soft">
        {action?.description || t("actions.confirmBody")}
      </p>
      {action
        ? (
            <p className="mt-2 rounded bg-surface-subtle px-2 py-1.5 font-mono text-[11px] text-ink-muted">
              {`${action.method} ${action.path}`}
            </p>
          )
        : null}
    </Dialog>
  );
}
