import { IS_RELEASE } from "../../version.generated";

/**
 * Council is still a test-build feature (versions starting with `0`, such as
 * `0.0.2-130+nightly`). Release packages hide every Council entry, matching
 * the desktop settings gate.
 */
export const COUNCIL_VISIBLE = !IS_RELEASE;

/** Whether this build and a paired host's capabilities can offer Council. */
export function councilSupported(capabilities?: { has(feature: string): boolean } | null): boolean {
  return COUNCIL_VISIBLE && capabilities?.has("council_v1") === true;
}
