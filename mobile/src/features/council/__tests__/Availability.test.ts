import { COUNCIL_HIDDEN, COUNCIL_VISIBLE, councilCapable, councilSupported } from "../availability";

test("Council is temporarily hidden even on test builds and hosts with the capability", () => {
  expect(COUNCIL_HIDDEN).toBe(true);
  expect(COUNCIL_VISIBLE).toBe(false);
  expect(councilCapable(new Set(["council_v1"]))).toBe(true);
  expect(councilCapable(new Set(["desktop_settings_v1"]))).toBe(false);
  expect(councilCapable(undefined)).toBe(false);
  expect(councilSupported(new Set(["council_v1"]))).toBe(false);
  expect(councilSupported(undefined)).toBe(false);
});
