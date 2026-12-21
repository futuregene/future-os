/**
 * Cross-feature refresh signal for the local app list.
 *
 * Creating an app from an artifact (or any other non-agent write) does not
 * come from the agent's filesystem watcher, so the apps feature listens for
 * this window event to rescan immediately instead of waiting for the next poll.
 */
export const APPS_CHANGED_EVENT = "future:apps-changed";

export function notifyAppsChanged(): void {
  if (typeof window !== "undefined")
    window.dispatchEvent(new Event(APPS_CHANGED_EVENT));
}
