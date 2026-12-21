// Client companion for shared/chunked-response.ts. Fetches every part, joins
// the raw bytes before decoding (so UTF-8 characters split across parts stay
// intact), and uses gzip when the host supports DecompressionStream, retrying
// uncompressed when it does not.
//
// Bundled app: import { fetchChunkedText } from "../shared/chunked-fetch.js";
// Unbundled app: import { fetchChunkedText } from "./_shared/chunked-fetch.js";

function buildUrl(url, params) {
  const base = (typeof location !== "undefined" && location.href) || "http://localhost/";
  const out = new URL(url, base);
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null) out.searchParams.set(key, String(value));
  }
  return out;
}

async function fetchParts(url, options = {}) {
  const {
    gzip = false,
    headers,
    fetchImpl = fetch,
    cache = "no-store",
    partParam = "part",
    gzipParam = "gz",
    partsHeader = "x-app-parts",
    gzipHeader = "x-app-gzip",
  } = options;

  const baseUrl = buildUrl(url, gzip ? { [gzipParam]: "1" } : {});
  const partUrl = (part) => {
    const next = new URL(baseUrl);
    next.searchParams.set(partParam, String(part));
    return next;
  };
  const init = { headers, cache };

  const first = await fetchImpl(partUrl(0), init);
  if (!first.ok) {
    let message = `HTTP ${first.status}`;
    try {
      const data = await first.json();
      if (data && data.error) message = String(data.error);
    } catch {
      /* non-JSON error body */
    }
    throw new Error(message);
  }
  const total = Math.max(1, parseInt(first.headers.get(partsHeader) || "1", 10) || 1);
  const chunks = [new Uint8Array(await first.arrayBuffer())];
  if (total > 1) {
    const rest = await Promise.all(
      Array.from({ length: total - 1 }, (_, index) => index + 1).map(async (part) => {
        const res = await fetchImpl(partUrl(part), init);
        if (!res.ok) throw new Error(`part ${part + 1}/${total} failed: HTTP ${res.status}`);
        return new Uint8Array(await res.arrayBuffer());
      }),
    );
    chunks.push(...rest);
  }
  let length = 0;
  for (const chunk of chunks) length += chunk.byteLength;
  const bytes = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return { bytes, gzip: gzip && first.headers.get(gzipHeader) === "1" };
}

async function gunzip(bytes) {
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/** Fetch a chunked response and return its raw bytes (decompressed if gzipped). */
export async function fetchChunkedBytes(url, options = {}) {
  const { gzip = false, ...rest } = options;
  const result = await fetchParts(url, { ...rest, gzip });
  if (!result.gzip) return result.bytes;
  if (typeof DecompressionStream !== "function" || typeof Blob === "undefined") {
    throw new Error("gzip response but DecompressionStream is unavailable");
  }
  return gunzip(result.bytes);
}

/**
 * Fetch a chunked text response. Tries gzip when supported, then retries
 * uncompressed; set gzip:false to skip compression entirely.
 */
export async function fetchChunkedText(url, options = {}) {
  const { gzip = true, ...rest } = options;
  const canGzip = gzip && typeof DecompressionStream === "function" && typeof Blob !== "undefined";
  if (canGzip) {
    try {
      const bytes = await fetchChunkedBytes(url, { ...rest, gzip: true });
      return new TextDecoder().decode(bytes);
    } catch (error) {
      if (rest.noFallback) throw error;
    }
  }
  const bytes = await fetchChunkedBytes(url, { ...rest, gzip: false });
  return new TextDecoder().decode(bytes);
}

/** Fetch and parse a chunked JSON response. */
export async function fetchChunkedJson(url, options = {}) {
  return JSON.parse(await fetchChunkedText(url, options));
}
