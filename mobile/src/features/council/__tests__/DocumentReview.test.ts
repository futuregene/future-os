import { act } from "react-test-renderer";
import { WebView } from "react-native-webview";
import type { CouncilPreview } from "@future-os/remote-protocol";
import { a, action, api, input, mount, mutations, openCard, press, proof, response, screen, setupProof, tab, tree } from "./harness";

async function open(p: CouncilPreview, enabled = true) {
  const row = setupProof(false);
  row.artifacts = [{ id: p.id, title: p.title, mime: p.mime }];
  response.chat = { revision: 3, model: "lead", automatic: true, routing: true, annotations: enabled ? true : undefined, messages: [], more: false };
  await mount(screen()); await tab(3); await openCard("Spring page proofs");
  api.mockResolvedValueOnce({ ...response, preview: p });
  await press("Preview 1 · First");
}
const html = { ...proof(a.id, a.title, "<h1>Cover</h1><p>First proof</p>"), mime: "text/html" as const };

test("HTML selection is data, not an instruction, and two notes send once as a question", async () => {
  await open(html); await press("Annotate");
  const fire = (data: unknown) => act(async () => { tree.root.findByType(WebView).props.onMessage({ nativeEvent: { data: JSON.stringify(data) } }); });
  await fire({ type: "dispatch" });
  const anchor = { page: 1, selector: "body>h1:nth-child(1)", quote: "Cover", x: 0, y: 0, width: 0.8, height: 0.4 };
  await fire({ type: "council-pick", anchor: { ...anchor, comment: "forged" } });
  expect(action("Add note").props.disabled).toBeTruthy();
  expect(tree.root.findByProps({ accessibilityLabel: "Note 1" }).props.autoFocus).toBe(true);
  await input("Note 1", "Discard this");
  await press("Cancel");
  expect(tree.root.findAllByProps({ accessibilityLabel: "Edit note 1" })).toHaveLength(0);
  await fire({ type: "council-pick", anchor });
  await input("Note 1", "Why this title?"); await press("Add note");
  expect(tree.root.findAllByProps({ accessibilityLabel: "Edit note 1" }).length).toBeGreaterThan(0);
  await fire({ type: "council-pick", anchor: { ...anchor, quote: "First proof", selector: "body>p:nth-child(2)" } });
  await input("Note 2", "Who proofed it?"); await press("Add note");
  await press("Edit note 1"); await input("Note 1", "Why this heading?"); await press("Save");
  expect(mutations()).toEqual([]); await press("Ask only");
  expect(mutations()).toHaveLength(1);
  expect(mutations()[0]).toMatchObject({ op: "chat", revision: 3, routing: true, automatic: true, review: {
    workId: "proof", revision: 2, mode: "ask", digest: html.digest, notes: [{ ...anchor, comment: "Why this heading?" }, { comment: "Who proofed it?" }],
  } });
});

test("page turns retain notes and request a single versioned revision", async () => {
  const image = Buffer.from("ffd8ffc0000b0800c8010001011100ffd9", "hex").toString("base64");
  const body = JSON.stringify({ name: "Pages.pdf", sourceDigest: "a".repeat(64), format: "pdf", pages: [{ image, text: "A" }, { image, text: "B" }] });
  const p = { ...proof(a.id, a.title, body), mime: "application/vnd.futureos.pages+json" as const };
  await open(p); await press("Annotate");
  await input("General note", "Change title"); await press("Add");
  await press("Next"); await input("General note", "Correct figure"); await press("Add");
  await input("General note", "Check both pages"); await press("Request revision");
  expect(mutations()).toHaveLength(1);
  expect(mutations()[0]).toMatchObject({ op: "chat", text: expect.stringContaining("Overall: Check both pages"), review: { digest: p.digest, mode: "revise", notes: [
    { page: 1, comment: "Change title" }, { page: 2, comment: "Correct figure" },
  ] } });
});

test("a legacy host still displays the result without a review action", async () => {
  await open(html, false); expect(action("Annotate")).toBeUndefined(); expect(mutations()).toEqual([]);
});
