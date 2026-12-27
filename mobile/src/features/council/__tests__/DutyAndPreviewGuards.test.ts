import {
  a, action, api, dialogs, field, input, messages, more, mount, mutations, openCard, pick, press,
  rasterProof, response, screen, setResponse, settings, setupProof, tree,
} from "./harness";
import { Image } from "react-native";
import { AppAlert } from "../../../components/appAlerts";
import { checkedPreview } from "../Preview";

const runCheck = { check: "council:run-health:v1", target: "run-health" };
const watch = "Watch for run errors";
const custom = "Custom version check";
async function openDuty() {
  await mount(screen()); await more("duties"); await openCard("Preflight check");
}

test("fresh fault evidence shows the reported state, but a downgrade cannot offer activation or even open its confirmation", async () => {
  const confirm = dialogs();
  response.runHealth = true;
  const duty = { ...response.duties[0]!, ...runCheck, coverage: "fresh" as const, health: "deviated" as const, evidence: "Run error recorded" };
  response.duties = [duty];
  await openDuty();
  expect(messages()).toContain("Recent evidence · Deviated");
  expect(messages()).toContain("Run error recorded");
  expect(messages()).not.toContain("No run error reported");
  setResponse({ ...response, runHealth: false, duties: [{ ...duty, state: "paused", revision: 2 }] });
  await more("refresh");
  expect(action("Resume").props.disabled).toBe(true);
  await press("Resume");
  expect(AppAlert.alert).not.toHaveBeenCalled();
  expect(mutations()).toEqual([]);
  await press("End duty"); await confirm("Print proof");
  expect(mutations()).toEqual([expect.objectContaining({ op: "controlDuty", id: duty.id, revision: 2, action: "end" })]);
});

test("reselecting a check mode does not overwrite prior custom criteria or silently activate a revised duty", async () => {
  response.runHealth = true;
  await openDuty(); await press("Revise as draft");
  await input("Check criteria", "Review the new layout");
  await input("Version to watch (exact build ID)", "v7");
  await press(custom); await press(watch); await press(watch);
  expect(action(watch).props.selected).toBe(true);
  expect(field("Check criteria")).toBeUndefined();
  await press(custom); await press(custom);
  expect(field("Check criteria").props.value).toBe("Review the new layout");
  expect(field("Version to watch (exact build ID)").props.value).toBe("v7");
  expect(action("Save draft").props.disabled).toBe(true);
  expect(mutations()).toEqual([]);
});

test("editing an active reviewer keeps the authorized model visible until a separate confirmation", async () => {
  const confirm = dialogs();
  response.models = ["future/current", "future/proposed"];
  response.reviewPolicy = { supportsGlobal: true, global: true, projectId: "", mode: "execute", revision: 7,
    model: "future/current", learn: false, dailyLimit: 3, today: 1, examples: 0 };
  await mount(settings()); await press("Review details and comparison"); await pick("Review model · future/current", "future/proposed");
  expect(messages()).toContain("1/3 today");
  expect(messages()).toContain("future/current");
  expect(messages()).toContain("Unsaved");
  await press("Review details and comparison");
  expect(messages()).toContain("future/current"); expect(messages()).toContain("future/proposed");
  expect(messages()).toContain("Up to 3 paid reviews a day"); expect(mutations()).toEqual([]);
  await press("Save review settings"); expect(mutations()).toEqual([]);
  await confirm("Studio · All projects · future/proposed");
  expect(mutations()).toEqual([expect.objectContaining({ op: "setReviewPolicy", revision: 7, mode: "execute", global: true, model: "future/proposed" })]);
});

const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "base64");

test("a matching digest cannot authorize animation, repeated headers, absent image data, or a missing or invalid PNG terminator", () => {
  const entry = setupProof(false);
  const check = (bytes: Buffer) => checkedPreview({ ...response, preview: rasterProof(bytes, "image/png") }, "shot", entry, a.id);
  expect(check(png)).toBeDefined();
  const header = png.subarray(0, 33);
  const end = png.subarray(-12);
  const pixels = png.subarray(33, -12);
  const animation = Buffer.from("000000086163544c0000000100000000b42de9a0", "hex");
  const emptyPixels = Buffer.from("000000004944415435af061e", "hex");
  for (const bytes of [
    Buffer.concat([header, animation, pixels, end]),
    Buffer.concat([header, header.subarray(8), pixels, end]),
    Buffer.concat([header, end]),
    Buffer.concat([header, emptyPixels, end]),
    Buffer.concat([header, pixels]),
    Buffer.concat([header, pixels, end, Buffer.from([0])]),
  ]) expect(check(bytes)).toBeUndefined();
});

test("noncanonical Base64 is rejected before native decoding even when it represents the expected bytes", async () => {
  setupProof(false);
  const original = rasterProof(png, "image/png");
  const content = original.content.replace(/I=$/, "J=");
  expect(content).not.toEqual(original.content);
  expect(Buffer.from(content, "base64")).toEqual(png);
  await mount(screen()); await press("All items"); await openCard("Spring page proofs");
  api.mockResolvedValueOnce({ ...response, preview: { ...original, content } });
  await press("Preview 1 · First");
  expect(messages()).toContain("Preview missing, mismatched or stale");
  expect(tree.root.findAllByType(Image)).toHaveLength(0);
  expect(action("Select this version")).toBeUndefined();
  expect(mutations()).toEqual([]);
});
