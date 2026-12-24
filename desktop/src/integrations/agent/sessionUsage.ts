/** Session-level usage from local and remote get_state payloads. */
export interface AgentSessionUsage {
  inputTokens: number;
  outputTokens: number;
  /** Provider-reported subset of outputTokens. Missing is not zero. */
  reasoningTokens?: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  providerCredits?: number;
  creditsPartial?: boolean;
  estimatedCostCny?: number;
  estimatedCostUsd?: number;
  openCodeCostUsd?: number;
  openCodePartial?: boolean;
  estimatePartial?: boolean;
  /** Per-category API estimates, never a split of provider credits. */
  costInputCny?: number;
  costOutputCny?: number;
  costCacheReadCny?: number;
  costCacheWriteCny?: number;
}

/** Ignore costCny: older hosts mixed credits and CNY in this compatibility field. */
export function parseSessionUsage(value: unknown): AgentSessionUsage | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value))
    return undefined;
  const usage = value as Record<string, unknown>;
  const amount = (field: unknown) =>
    typeof field === "number" && Number.isFinite(field) && field >= 0 ? field : undefined;
  return {
    inputTokens: amount(usage.inputTokens) ?? 0,
    outputTokens: amount(usage.outputTokens) ?? 0,
    reasoningTokens: amount(usage.reasoningTokens),
    cacheReadTokens: amount(usage.cacheReadTokens) ?? 0,
    cacheWriteTokens: amount(usage.cacheWriteTokens) ?? 0,
    providerCredits: amount(usage.providerCredits),
    creditsPartial: typeof usage.creditsPartial === "boolean" ? usage.creditsPartial : undefined,
    estimatedCostCny: amount(usage.estimatedCostCny),
    estimatedCostUsd: amount(usage.estimatedCostUsd),
    openCodeCostUsd: amount(usage.openCodeCostUsd),
    openCodePartial: typeof usage.openCodePartial === "boolean" ? usage.openCodePartial : undefined,
    estimatePartial: typeof usage.estimatePartial === "boolean" ? usage.estimatePartial : undefined,
    costInputCny: amount(usage.costInputCny),
    costOutputCny: amount(usage.costOutputCny),
    costCacheReadCny: amount(usage.costCacheReadCny),
    costCacheWriteCny: amount(usage.costCacheWriteCny),
  };
}
