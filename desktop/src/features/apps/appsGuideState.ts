/** Once-per-install flags: the list tour and the in-app tour are independent. */
export const APPS_LIST_GUIDE_KEY = "future.apps.guide.list";
export const APP_MODIFY_GUIDE_KEY = "future.apps.guide.app";

export function hasSeenGuide(key: string): boolean {
  try {
    return window.localStorage.getItem(key) === "1";
  }
  catch {
    return true;
  }
}

export function markGuideSeen(key: string) {
  try {
    window.localStorage.setItem(key, "1");
  }
  catch {
    // Storage unavailable (private mode): the tour will simply appear again.
  }
}

export interface AppsGuideStep {
  /** CSS selector inside `rootRef` for the element to spotlight; null centres the card. */
  target: string | null;
  title: string;
  body: string;
}
