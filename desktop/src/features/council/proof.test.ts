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
  const bytes = Buffer.from(content, mime === "text/plain" ? "utf8" : "base64");
  const digest = createHash("sha256").update(bytes).digest("hex");
  view.preview = { ...item, workId: work.id, revision: work.revision, runId: work.runId!, mime, content, digest };
  return checkedPreview(work, item, view);
}

describe("preview bytes", () => {
  it("verifies SHA-256 over exact UTF-8 or the decoded raster, not a base64 label", async () => {
    await expect(check("text/plain", "First\r\n第二行")).resolves.toMatchObject({ content: "First\r\n第二行" });
    await expect(check("image/png", pixel)).resolves.toMatchObject({ content: pixel });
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
