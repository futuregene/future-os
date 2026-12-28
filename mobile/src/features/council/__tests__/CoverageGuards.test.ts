import {
  a, action, api, dialogs, field, input, messages, more, mount, mutations, openCard, pick, press,
  rasterProof, response, screen, setResponse, settings, setupProof, tree,
} from "./harness";
import { Image } from "react-native";
import { AppAlert } from "../../../components/appAlerts";
import { checkedPreview } from "../Preview";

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
