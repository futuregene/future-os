import { COUNCIL_VISIBLE, councilSupported } from "../availability";

jest.mock("../../../version.generated", () => ({ VERSION: "2.3.0", IS_RELEASE: true }));

test("a release build hides Council even when the host advertises the capability", () => {
  expect(COUNCIL_VISIBLE).toBe(false);
  expect(councilSupported(new Set(["council_v1"]))).toBe(false);
});
