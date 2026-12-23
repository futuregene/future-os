import type { AgentSessionUsage } from "../../integrations/agent/agentStateCache";
import { useTranslation } from "react-i18next";
import { Dialog } from "../../components/ui/Dialog";
import { formatCostCny, formatNumber, formatUsageAmount } from "../../lib/format";

/** Credits and API-equivalent estimates are independent, never additive. */
export function SessionUsageDialog({
  onClose,
  open,
  title,
  usage,
}: {
  onClose: () => void;
  open: boolean;
  title: string;
  usage: AgentSessionUsage | undefined;
}) {
  const { t, i18n } = useTranslation("agent");
  // Input includes the cached subset. Reasoning is likewise part of output.
  const uncachedInput = usage
    ? Math.max(0, usage.inputTokens - usage.cacheReadTokens - usage.cacheWriteTokens)
    : 0;
  const rows = usage
    ? [
        { label: t("usage.input"), tokens: uncachedInput, cost: usage.costInputCny },
        { label: t("usage.output"), tokens: usage.outputTokens, cost: usage.costOutputCny },
        { label: t("usage.cacheRead"), tokens: usage.cacheReadTokens, cost: usage.costCacheReadCny },
        { label: t("usage.cacheWrite"), tokens: usage.cacheWriteTokens, cost: usage.costCacheWriteCny },
      ]
    : [];
  // Unpriced models also send an all-zero split. Only an explicit zero
  // estimate distinguishes that case from a genuinely free request.
  const hasSplit = usage?.estimatedCostCny === 0 || rows.some(row => (row.cost ?? 0) > 0);

  return (
    <Dialog
      bodyClassName="max-h-[65vh] overflow-y-auto"
      description={title}
      onClose={onClose}
      open={open}
      title={t("usage.title")}
    >
      {usage
        ? (
            <div className="space-y-3">
              <dl className="space-y-2 text-sm text-ink">
                <div className="flex items-baseline justify-between gap-2">
                  <dt>{t("usage.credits")}</dt>
                  <dd className="text-right font-medium tabular-nums" data-testid="usage-credits">
                    {usage.providerCredits != null && usage.creditsPartial && <span className="mr-2 text-xs text-ink-muted">{t("usage.partial")}</span>}
                    {usage.providerCredits == null ? "—" : formatUsageAmount(usage.providerCredits)}
                  </dd>
                </div>
                <div className="flex items-baseline justify-between gap-2">
                  <dt>{t("usage.estimate")}</dt>
                  <dd className="text-right font-medium tabular-nums" data-testid="usage-total">
                    {usage.estimatedCostCny != null && usage.estimatePartial && <span className="mr-2 text-xs text-ink-muted">{t("usage.partial")}</span>}
                    {usage.estimatedCostCny == null ? "—" : formatCostCny(usage.estimatedCostCny)}
                  </dd>
                </div>
              </dl>
              <div className="overflow-x-auto rounded-lg border border-line-soft">
                <table className="w-full text-right text-sm tabular-nums text-ink">
                  <thead className="border-b border-line-soft bg-surface-subtle text-xs text-ink-muted">
                    <tr>
                      <th className="px-3 py-1.5 text-left font-medium" scope="col">{t("usage.category")}</th>
                      <th className="px-3 py-1.5 font-medium" scope="col">{t("usage.tokens")}</th>
                      <th className="px-3 py-1.5 font-medium" scope="col">
                        {t("usage.cost")}
                        {hasSplit && usage.estimatePartial && <span className="block">{t("usage.partial")}</span>}
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map(row => (
                      <tr data-testid={`usage-row-${row.label}`} key={row.label}>
                        <th className="px-3 py-2 text-left font-normal text-ink-soft" scope="row">{row.label}</th>
                        <td className="px-3 py-2">{formatNumber(row.tokens, i18n.language)}</td>
                        <td className="px-3 py-2 text-ink-soft">
                          {hasSplit && row.cost != null ? formatCostCny(row.cost) : "—"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <div className="flex flex-wrap justify-between gap-2 text-xs text-ink-muted">
                <span>{t("usage.cacheHit", { rate: usage.inputTokens > 0 ? `${(100 * Math.min(1, usage.cacheReadTokens / usage.inputTokens)).toFixed(1)}%` : "—" })}</span>
                {usage.reasoningTokens != null && <span>{t("usage.reasoningSubset", { value: formatNumber(usage.reasoningTokens, i18n.language) })}</span>}
              </div>
              <p className="text-xs text-ink-muted">{t("usage.hint")}</p>
            </div>
          )
        : <p className="text-sm text-ink-muted">{t("usage.unavailable")}</p>}
    </Dialog>
  );
}
