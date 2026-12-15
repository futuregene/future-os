/** Once-per-install flags: the list tour and the in-panel tour are independent. */
export const PANELS_LIST_GUIDE_KEY = "future.panels.guide.list";
export const PANEL_MODIFY_GUIDE_KEY = "future.panels.guide.panel";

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

export interface PanelsGuideStep {
  /** CSS selector inside `rootRef` for the element to spotlight; null centres the card. */
  target: string | null;
  title: string;
  body: string;
}
