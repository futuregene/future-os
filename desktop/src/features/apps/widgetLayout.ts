/** Card widths available for app cards with a live widget summary. */
export type WidgetSize = "compact" | "regular" | "wide";

export const WIDGET_SIZE_STORAGE_KEY = "future.apps.widgetSizes";
const SIZES: WidgetSize[] = ["compact", "regular", "wide"];

/** Tailwind width classes for each card size. */
export function widgetSizeClass(size: WidgetSize): string {
  switch (size) {
    case "compact":
      return "w-68";
    case "wide":
      return "w-[27rem] max-w-full";
    default:
      return "w-76";
  }
}

export function cycleWidgetSize(size: WidgetSize): WidgetSize {
  const index = SIZES.indexOf(size);
  return SIZES[(index + 1) % SIZES.length] ?? "regular";
}

/** Read the persisted per-app widget sizes, safely degrading when storage is unavailable. */
export function loadWidgetSizes(): Record<string, WidgetSize> {
  try {
    if (typeof localStorage === "undefined")
      return {};
    const raw = JSON.parse(localStorage.getItem(WIDGET_SIZE_STORAGE_KEY) ?? "{}") as Record<string, unknown>;
    const result: Record<string, WidgetSize> = {};
    for (const [id, size] of Object.entries(raw)) {
      if (SIZES.includes(size as WidgetSize))
        result[id] = size as WidgetSize;
    }
    return result;
  }
  catch {
    return {};
  }
}

export function saveWidgetSizes(sizes: Record<string, WidgetSize>): void {
  try {
    if (typeof localStorage !== "undefined")
      localStorage.setItem(WIDGET_SIZE_STORAGE_KEY, JSON.stringify(sizes));
  }
  catch {
    // A full or disabled storage only loses the layout preference.
  }
}
