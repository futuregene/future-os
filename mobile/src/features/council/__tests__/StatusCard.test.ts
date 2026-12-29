import { messages, mockDimensions, mount, mutations, press, response, screen, setLanguage, tree } from "./harness";
import { Card } from "../ui";
import { StatusCard, type CardStatus } from "../StatusCard";
import * as theme from "../../../theme/ThemeContext";
import { darkTheme, lightTheme } from "../../../theme/theme";
import { useStyles } from "../ui";
import { StyleSheet } from "react-native";

function surface(status: CardStatus) {
  const card = tree.root.findAllByType(StatusCard).find(row => row.props.status === status)!;
  return card.findByType(Card).props.surface.backgroundColor;
}

test("on a narrow phone, manual choices precede queued work; quiet reminders retain their deadline and context", async () => {
  mockDimensions.width = 320;
  const cover = response.sessions[0]!;
  const question = cover.question!;
  response.sessions.push(...["manual", "later", "auto"].map(id => ({ ...cover, id, question: { ...question, id, title: id,
    kind: "decision" as const, context: "", background: `Context for ${id}` } })));
  response.projects[0]!.sessionIds.push("auto");
  response.briefReviews = [{ id: "reply", status: "queued", projectId: "atlas", questionId: "auto", sessionId: "auto", title: "auto", updatedAtMs: 1, model: "demo" }];
  response.attention = ["later", "auto"].map(id => ({ sessionId: id, questionId: id, untilMs: id === "later" ? Date.now() + 10000 : 0, dueMs: Date.now() + 60000 }));
  await mount(screen());
  expect(messages()).toContain("Context for manual"); expect(messages()).not.toContain("Context for auto");
  expect(messages()).not.toContain("Context for later");
  await press("Review →"); expect(messages().replace(/\s+/g, " ")).toContain("1 / 2"); await press("Back");
  await press("All to-dos");
  await press("Review →"); expect(messages().replace(/\s+/g, " ")).toContain("1 / 2"); await press("Back");
  expect(messages()).not.toContain("Grid"); expect(messages()).toContain("Context for later");
  expect(messages().match(/Due /g)).toHaveLength(2);
  expect(surface("decision")).not.toBe(surface("invitation")); expect(surface("auto")).toBe(surface("later"));
  await press("Decisions"); expect(messages()).toContain("Context for manual"); expect(messages()).not.toContain("Context for auto");
  expect(mutations()).toEqual([]);
});

test("dark cards distinguish receipts, deliveries, verified results and completed runs; missing evidence cannot imply acceptance", async () => {
  jest.spyOn(theme, "useTheme").mockReturnValue(darkTheme); setLanguage("zh-CN");
  response.moreHistory = false;
  response.sessions[1]!.status = "completed";
  const proof = response.entries[0]!;
  response.entries.push({ ...proof, id: "sent", status: "accepted" }, { ...proof, id: "done", status: "verified" },
    { ...proof, id: "incomplete", evidence: "", status: "verified" });
  await mount(screen()); await press("全部待办"); expect(messages()).not.toContain("已交付"); await press("历史记录");
  for (const text of ["已送达 · 未确认完成", "已交付", "已验收", "运行已完成", "待核对"]) expect(messages()).toContain(text);
  expect(surface("verified")).toBe(surface("completed"));
  expect(new Set([surface("accepted"), surface("verified"), surface("delivered"), surface("check")]).size).toBe(4);
  expect(mutations()).toEqual([]);
});

test("an unfamiliar state from a newer host is not a success and does not hide sibling cards", async () => {
  const first = response.entries[0]!;
  response.entries.push({ ...first, id: "extra", status: "from-a-newer-host" as typeof first.status });
  await mount(screen()); await press("All to-dos"); await press("History");
  expect(messages()).toContain("Unconfirmed");
  expect(messages()).toContain("Delivered"); expect(messages()).not.toContain("awaiting review");
  expect(mutations()).toEqual([]);
});

test("accept, reply and primary action use the app theme in both schemes, not a green fork", () => {
  for (const theme of [lightTheme, darkTheme]) {
    const styles = useStyles.forTheme(theme);
    expect(StyleSheet.flatten(styles.actionText)?.color).toBe(theme.colors.accent);
    expect(StyleSheet.flatten(styles.primary)?.backgroundColor).toBe(theme.colors.accent);
    expect(StyleSheet.flatten(styles.screen)?.backgroundColor).toBe(theme.colors.canvas);
    expect(StyleSheet.flatten(styles.hint)?.color).not.toBe(StyleSheet.flatten(styles.actionText)?.color);
  }
});
