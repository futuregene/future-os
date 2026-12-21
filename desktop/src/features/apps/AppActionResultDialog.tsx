import type { AppActionCallResult } from "./appsClient";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { formatActionResultBody } from "./appActionResult";

export function AppActionResultDialog({
  onClose,
  result,
}: {
  onClose: () => void;
  result: AppActionCallResult | null;
}) {
  const { t } = useTranslation("apps");
  const [copied, setCopied] = useState(false);
  const body = useMemo(() => (result ? formatActionResultBody(result.body) : ""), [result]);
  const title = result?.action.title || result?.action.id || "";
  const copy = () => {
    if (!body || typeof navigator === "undefined" || !navigator.clipboard)
      return;
    void navigator.clipboard.writeText(body).then(() => setCopied(true)).catch(() => {});
  };
  return (
    <Dialog
      className="max-w-xl"
      description={result ? `${result.app} · HTTP ${result.status}` : undefined}
      footer={(
        <>
          {body
            ? (
                <Button disabled={copied} size="sm" variant="secondary" onClick={copy}>
                  {t(copied ? "actions.copied" : "actions.copy")}
                </Button>
              )
            : null}
          <Button size="sm" variant="secondary" onClick={onClose}>{t("actions.close")}</Button>
        </>
      )}
      onClose={onClose}
      open={result !== null}
      title={title ? t("actions.resultTitle", { title }) : t("actions.resultTitleFallback")}
    >
      {result
        ? (
            <pre
              className="max-h-80 overflow-auto whitespace-pre-wrap wrap-break-word rounded-lg bg-surface-subtle p-3 text-xs leading-5 text-ink"
              data-testid="app-action-result-body"
            >
              {body || t("actions.empty")}
            </pre>
          )
        : null}
    </Dialog>
  );
}
