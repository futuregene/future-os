import { action, api, compose, field, input, messages, mutations, pick, press, response, tree } from "./harness";
import { SelectionSheet } from "../../../components/SelectionSheet";
import { TextInput } from "react-native";

test("one sentence starts ordinary work without choosing technical settings", async () => {
  await compose("Make a packing list");
  expect(messages()).not.toContain("How to help");
  expect(messages()).toContain("What do you need?");
  expect(messages()).toContain("More options");
  expect(messages()).not.toContain("Workspace on host");
  expect(action("Suggest project and model")).toBeUndefined();
  expect(action("References · 0")).toBeUndefined();
  expect(action("Implement")).toBeUndefined();
  expect(tree.root.findAllByType(TextInput).some(i => i.props.accessibilityLabel === "What counts as done? (optional)")).toBe(false);
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status", "snapshot"]);
  await press("Send");
  expect(mutations()).toEqual([expect.objectContaining({ op: "submit", intent: "delegate", text: "Make a packing list", phase: "implement", accept: "" })]);
});

test("closing options keeps explicit instructions, a named model and shared references visible before sending", async () => {
  response.models = ["press/model"];
  await compose("Check copies");
  await press("More options");
  await pick("How to help · Auto", "unsupported");
  await pick("Project · Create a new project", "atlas");
  await input("What counts as done? (optional)", "No purchases");
  await pick("Model · Computer default", "press/model");
  await pick("References · 0", "proof");
  await press("Review");
  await press("More options");
  expect(action("References · 1")).toBeUndefined();
  for (const text of ["No purchases", "press/model", "Spring page proofs", "Review"]) expect(messages()).toContain(text);
  await press("More options");
  expect(field("What counts as done? (optional)").props.value).toBe("No purchases");
  expect(mutations()).toEqual([]);
});

test("repeated model IDs do not make a user choose between identical entries", async () => {
  response.models = ["team/model", "team/model", "other/model"];
  await compose("One page"); await press("More options"); await press("Model · Computer default");
  const options = tree.root.findByType(SelectionSheet).props.options;
  expect(options.map((option: { value: string }) => option.value)).toEqual(["", "team/model", "other/model"]);
  expect(mutations()).toEqual([]);
});
