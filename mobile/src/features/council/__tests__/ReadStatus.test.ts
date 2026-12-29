import { action, messages, mount, mutations, press, response, screen, setLanguage, setResponse } from "./harness";

test("a mixed page keeps Check until the failed read recovers, without claiming all work is loaded", async () => {
  setResponse({ ...response, partial: true, moreHistory: true, readIncomplete: true, sessions: [], entries: [], duties: [] });
  await mount(screen());
  expect(messages()).toContain("Only some records");
  setResponse({ ...response, readIncomplete: false });
  await press("Check");
  expect(messages()).not.toContain("Only some records");
  expect(messages()).not.toContain("Nothing needs your decision");
  expect(action("Check")).toBeUndefined();
  expect(mutations()).toEqual([]);
});

test("an older host with paged history shows uncertainty without a retry alarm", async () => {
  setLanguage("zh-CN");
  setResponse({ ...response, partial: true, moreHistory: true });
  await mount(screen());
  expect(messages()).toContain("部分会话可能未载入");
  expect(action("核对")).toBeUndefined();
});

test("known unreadable sessions on an older paged host still offer a retry", async () => {
  response.sessions[1]!.status = "unknown";
  setResponse({ ...response, partial: true, moreHistory: true });
  await mount(screen());
  expect(messages()).toContain("Only some records");
  expect(action("Check")).toBeDefined();
});
