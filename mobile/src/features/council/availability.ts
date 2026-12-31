import { IS_RELEASE } from "../../version.generated";

/**
 * Temporary switch: hide Council on every build, including test builds
 * (versions starting with `0`, such as `0.0.2-130+nightly`). Set to false to
 * show it again on test builds; release packages always hide it.
 */
export const COUNCIL_HIDDEN = true;

/** Whether this build shows Council entries. */
export const COUNCIL_VISIBLE = !COUNCIL_HIDDEN && !IS_RELEASE;

/** Whether a paired host advertises Council support. */
export function councilCapable(capabilities?: { has(feature: string): boolean } | null): boolean {
  return capabilities?.has("council_v1") === true;
}

/** Whether this build and a paired host's capabilities can offer Council. */
export function councilSupported(capabilities?: { has(feature: string): boolean } | null): boolean {
  return COUNCIL_VISIBLE && councilCapable(capabilities);
}
