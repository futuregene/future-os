import { COUNCIL_VISIBLE, councilSupported } from "../availability";

test("a test build offers Council only to hosts that advertise the capability", () => {
  expect(COUNCIL_VISIBLE).toBe(true);
  expect(councilSupported(new Set(["council_v1"]))).toBe(true);
  expect(councilSupported(new Set(["desktop_settings_v1"]))).toBe(false);
  expect(councilSupported(undefined)).toBe(false);
});
