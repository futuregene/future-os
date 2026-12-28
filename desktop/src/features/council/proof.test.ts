import type { CouncilPreview } from "@future-os/remote-protocol";
import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import { checkedPreview } from "./proof";

const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

function check(mime: CouncilPreview["mime"], content: string) {
  const view = exampleCouncil("host", true);
  const work = view.entries[0]!;
  const item = work.artifacts![1]!;
  const bytes = Buffer.from(content, mime === "text/plain" || mime === "text/html" ? "utf8" : "base64");
  const digest = createHash("sha256").update(bytes).digest("hex");
  view.preview = { ...item, workId: work.id, revision: work.revision, runId: work.runId!, mime, content, digest };
  return checkedPreview(work, item, view);
}

describe("preview bytes", () => {
  it("verifies SHA-256 over exact UTF-8 or the decoded raster, not a base64 label", async () => {
    await expect(check("text/plain", "First\r\n第二行")).resolves.toMatchObject({ content: "First\r\n第二行" });
    await expect(check("image/png", pixel)).resolves.toMatchObject({ content: pixel });
  });

  it("accepts a UTF-8 HTML report page up to 256 KiB and rejects anything larger or blank", async () => {
    const page = "<!DOCTYPE html><html><body><h1>奏折</h1><script>parent.postMessage({}, '*')\x3c/script></body></html>";
    await expect(check("text/html", page)).resolves.toMatchObject({ mime: "text/html", content: page });
    await expect(check("text/html", "字".repeat(87381))).resolves.toMatchObject({ mime: "text/html" });
    await expect(check("text/html", "字".repeat(87382))).rejects.toThrow();
    await expect(check("text/html", " \n ")).rejects.toThrow();
  });

  it("uses mobile bounds and rejects animated, incomplete or appended PNG payloads before decoding", async () => {
    const png = Buffer.from(pixel, "base64");
    const oversized = Buffer.from(png);
    oversized.writeUInt32BE(2049, 16);
    oversized.writeUInt32BE(2048, 20);
    const animation = Buffer.concat([png.subarray(0, 33), Buffer.from("000000086163544c000000020000000000000000", "hex"), png.subarray(33)]);
    const broken = Buffer.from(png);
    broken.writeUInt32BE(0xFFFFFFFF, 33);
    // A PNG containing only metadata and IEND has no pixel data, even if the
    // envelope's digest is correct. The ancillary chunk here is a tEXt record.
    const metadataOnly = Buffer.concat([png.subarray(0, 33), Buffer.from("000000037445587461006200000000", "hex"), png.subarray(-12)]);
    for (const bytes of [oversized, animation, broken, metadataOnly, png.subarray(0, 33), png.subarray(0, -1), Buffer.concat([png, Buffer.from("<svg/>")]), Buffer.concat([png, Buffer.alloc(1_048_577 - png.length)])]) {
      await expect(check("image/png", bytes.toString("base64"))).rejects.toThrow("COUNCIL_STALE");
    }
    // Same decoded bytes, nonzero unused bits in the last base64 sextet.
    await expect(check("image/png", `${pixel.slice(0, -2)}J=`)).rejects.toThrow("COUNCIL_STALE");
  });

  it("requires a live account and an unambiguous, unchanged work and delivery binding", async () => {
    const view = exampleCouncil("host", true);
    const entry = view.entries[0]!;
    const item = entry.artifacts![1]!;
    const proof = await check("image/png", pixel);
    const reply = { ...view, preview: proof };
    await expect(checkedPreview(entry, item, reply)).resolves.toEqual(proof);
    for (const delta of [
      { enabled: false },
      { signedIn: false },
      { scopeId: "" },
      { entries: [entry, entry] },
      { entries: [{ ...entry, evidence: "changed" }] },
      { entries: [{ ...entry, artifacts: [] }] },
      { preview: { ...proof, digest: "0".repeat(64) } },
      { preview: { ...proof, runId: "other" } },
    ]) {
      await expect(checkedPreview(entry, item, { ...reply, ...delta })).rejects.toThrow("COUNCIL_STALE");
    }
    const bound = { ...entry, artifactId: item.id, artifactDigest: "0".repeat(64) };
    await expect(checkedPreview(bound, item, { ...reply, entries: [bound] })).rejects.toThrow("COUNCIL_STALE");
  });

  it("rejects oversized content, excessive image dimensions, wrong signatures and active formats", async () => {
    const large = Buffer.from(pixel, "base64");
    large.writeUInt32BE(100000, 16);
    await expect(check("text/plain", "字".repeat(22000))).rejects.toThrow();
    await expect(check("image/png", large.toString("base64"))).rejects.toThrow();
    await expect(check("image/jpeg", pixel)).rejects.toThrow();
    await expect(check("image/png", Buffer.from("<svg></svg>").toString("base64"))).rejects.toThrow();
    await expect(check("image/png", `data:image/png;base64,${pixel}`)).rejects.toThrow();
    await expect(check("image/png", "https://example.invalid/image")).rejects.toThrow();
    await expect(check("image/png", "a".repeat(3 * 1024 * 1024))).rejects.toThrow();
  });
});

it("bounds JPEG frames before decoding and rejects missing or malformed markers", async () => {
  const jpg = (...bytes: number[]) => check("image/jpeg", Buffer.from([255, 216, ...bytes]).toString("base64"));
  await expect(jpg(255, 224, 0, 2, 255, 192, 0, 8, 8, 0, 8, 0, 12, 0)).resolves.toMatchObject({ mime: "image/jpeg" });
  await expect(jpg(255, 255, 194, 0, 8, 8, 0, 8, 0, 12, 0)).resolves.toMatchObject({ mime: "image/jpeg" });
  await expect(jpg(255, 255, 255, 255)).rejects.toThrow();
  await expect(jpg(255, 225, 0, 2, 255, 192, 0, 8, 8, 0, 8, 0, 12, 0)).rejects.toThrow();
  await expect(jpg(255, 193, 0, 8, 8, 0, 0, 0, 12, 0)).rejects.toThrow();
  await expect(jpg(255, 194, 0, 8, 8, 0, 1, 255, 255, 0)).rejects.toThrow();
  await expect(jpg(255, 224, 0, 1)).rejects.toThrow();
  await expect(jpg(255, 224, 0, 88)).rejects.toThrow();
  await expect(jpg(255, 218, 0, 2)).rejects.toThrow();
  await expect(jpg(255, 224, 0, 2)).rejects.toThrow();
  await expect(check("text/plain", "")).rejects.toThrow();
  await expect(check("text/plain", "    ")).rejects.toThrow();
  await expect(check("text/plain", "a".repeat(65537))).rejects.toThrow();
});
