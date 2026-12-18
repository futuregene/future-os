// Serve bytes in parts small enough for the FutureOS remote bridge, which caps
// one app HTTP response at 512 KiB (base64-encoded on the wire).
//
// Usage in server.ts:
//   import { chunkedResponse } from "../shared/chunked-response.ts";
//   return chunkedResponse(Buffer.from(html, "utf8"), req.query, {
//     contentType: "text/html; charset=utf-8",
//     gzip: req.query.get("gz") === "1",
//   });
//
// Response headers: x-app-parts = total part count; x-app-gzip = "1" when the
// body is gzip-compressed. Query params: part=0..N-1 selects a chunk (raw
// bytes, application/octet-stream); no part returns the whole payload.
import { gzipSync } from "node:zlib";

export type ChunkedOptions = {
  contentType?: string;
  /** Default 350_000: raw part + base64 overhead + envelope stays under 512 KiB. */
  chunkSize?: number;
  /** Gzip the payload before splitting (client decodes after reassembly). */
  gzip?: boolean;
  headers?: Record<string, string>;
  partParam?: string;
  partsHeader?: string;
  gzipHeader?: string;
};

export function chunkedResponse(
  bytes: Uint8Array,
  query: URLSearchParams,
  options: ChunkedOptions = {},
): Response {
  const {
    contentType = "application/octet-stream",
    chunkSize = 350_000,
    gzip = false,
    headers = {},
    partParam = "part",
    partsHeader = "x-app-parts",
    gzipHeader = "x-app-gzip",
  } = options;
  const size = Math.max(1, Math.floor(chunkSize));
  const body: Uint8Array = gzip ? new Uint8Array(gzipSync(bytes)) : bytes;
  const total = Math.max(1, Math.ceil(body.length / size));
  const baseHeaders: Record<string, string> = {
    "cache-control": "no-store",
    ...headers,
    [partsHeader]: String(total),
  };
  if (gzip) baseHeaders[gzipHeader] = "1";

  const partRaw = query.get(partParam);
  if (partRaw !== null) {
    const part = Number(partRaw);
    if (!Number.isInteger(part) || part < 0 || part >= total) {
      return new Response(JSON.stringify({ error: `invalid part: ${partRaw}` }), {
        status: 400,
        headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
      });
    }
    const start = part * size;
    const chunk = body.subarray(start, Math.min(body.length, start + size));
    return new Response(chunk, {
      status: 200,
      headers: { ...baseHeaders, "content-type": "application/octet-stream" },
    });
  }
  return new Response(body, {
    status: 200,
    headers: { ...baseHeaders, "content-type": contentType },
  });
}
