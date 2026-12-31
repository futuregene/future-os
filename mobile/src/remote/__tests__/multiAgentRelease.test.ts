import { multiAgentSupported } from "../multiAgent";

jest.mock("../../version.generated", () => ({ IS_RELEASE: true }));

test("release builds do not offer collaboration even on a capable host", () => {
  expect(multiAgentSupported(new Set(["multi_agent_v1"]))).toBe(false);
});
