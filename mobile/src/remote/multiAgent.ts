import { IS_RELEASE } from "../version.generated";

export interface SessionMultiAgentState {
  available: boolean;
  enabled: boolean;
}

/** Same test-build gate as the desktop composer; older hosts cannot apply a draft opt-in. */
export function multiAgentSupported(capabilities?: ReadonlySet<string>): boolean {
  return !IS_RELEASE && capabilities?.has("multi_agent_v1") === true;
}
