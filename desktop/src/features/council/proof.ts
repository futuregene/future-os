import type { CouncilArtifact, CouncilEntry, CouncilPreview, CouncilSnapshot } from "@future-os/remote-protocol";

const token = /^[a-f0-9]{64}$/;
const maxText = 64 * 1024;
const maxImage = 2 * 1024 * 1024;

function validId(value: unknown): value is string {
  return typeof value === "string" && !!value.length && value.trim() === value;
}

// The run is the entry's run, not necessarily the conversation's latest one.
export function currentEntry(entry: CouncilEntry, view: CouncilSnapshot) {
  const matches = view.entries.filter(row => row.id === entry.id);
  const row = matches[0];
  return matches.length === 1 && !!row && row.kind === entry.kind && row.status === entry.status
    && row.revision === entry.revision && row.buildId === entry.buildId && row.projectId === entry.projectId
    && row.sessionId === entry.sessionId && row.runId === entry.runId && row.sourceId === entry.sourceId
    && row.artifactId === entry.artifactId && row.artifactDigest === entry.artifactDigest
    && JSON.stringify(row.artifacts?.map(a => [a.id, a.title])) === JSON.stringify(entry.artifacts?.map(a => [a.id, a.title]));
}

export function canPreview(entry: CouncilEntry, artifact: CouncilArtifact) {
  return entry.kind === "work" && validId(entry.id) && validId(entry.sessionId) && validId(entry.runId)
    && Number.isSafeInteger(entry.revision) && entry.revision > 0 && validId(artifact.id) && token.test(artifact.id)
    && typeof artifact.title === "string" && !!artifact.title.trim()
    && entry.artifacts?.filter(a => a.id === artifact.id).length === 1 && entry.artifacts.some(a => a.id === artifact.id && a.title === artifact.title);
}

function bounded(width: number, height: number) {
  return width > 0 && height > 0 && width <= 4096 && height <= 4096 && width * height <= 8_388_608;
}

// Check type and dimensions before asking a browser decoder to allocate pixels.
function raster(bytes: Uint8Array, mime: string) {
  const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  if (mime === "image/png") {
    return bytes.length >= 33 && data.getUint32(0) === 0x89504E47 && data.getUint32(4) === 0x0D0A1A0A
      && data.getUint32(8) === 13 && data.getUint32(12) === 0x49484452 && bounded(data.getUint32(16), data.getUint32(20));
  }
  if (mime !== "image/jpeg" || bytes[0] !== 255 || bytes[1] !== 216)
    return false;
  for (let i = 2; i + 4 <= bytes.length && bytes[i] === 255;) {
    const marker = bytes[i + 1];
    const size = data.getUint16(i + 2);
    if (size < 2 || i + 2 + size > bytes.length || marker === 0xDA)
      return false;
    if (marker === 0xC0 || marker === 0xC1 || marker === 0xC2)
      return size >= 8 && bounded(data.getUint16(i + 7), data.getUint16(i + 5));
    i += size + 2;
  }
  return false;
}

async function matchesDigest({ content, mime, digest }: CouncilPreview) {
  if (typeof digest !== "string" || !token.test(digest) || typeof content !== "string" || !content.length)
    return false;
  let bytes: Uint8Array<ArrayBuffer>;
  if (mime === "text/plain") {
    if (content.length > maxText || !content.trim())
      return false;
    bytes = new TextEncoder().encode(content);
    if (bytes.length > maxText)
      return false;
  }
  else {
    if (content.length > Math.ceil(maxImage / 3) * 4 || content.length % 4 || !/^[A-Z0-9+/]+={0,2}$/i.test(content))
      return false;
    const raw = atob(content);
    bytes = Uint8Array.from(raw, c => c.charCodeAt(0));
    if (raw.length > maxImage || !raster(bytes, mime))
      return false;
  }
  const hash = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, "0")).join("") === digest;
}

export async function checkedPreview(entry: CouncilEntry, artifact: CouncilArtifact, view: CouncilSnapshot) {
  const preview = view.preview;
  if (!currentEntry(entry, view) || !canPreview(entry, artifact) || !preview || preview.id !== artifact.id
    || preview.title !== artifact.title || preview.workId !== entry.id || preview.revision !== entry.revision
    || preview.runId !== entry.runId || (entry.artifactId === preview.id && preview.digest !== entry.artifactDigest)
    || !await matchesDigest(preview)) {
    throw new Error("COUNCIL_STALE");
  }
  return preview;
}
