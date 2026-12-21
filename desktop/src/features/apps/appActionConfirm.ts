import type { AppActionSummary } from "./appsClient";

/** Whether an action needs confirmation before it runs. */
export function actionNeedsConfirmation(action: Pick<AppActionSummary, "method">): boolean {
  const method = action.method.toUpperCase();
  return method !== "GET" && method !== "HEAD";
}
