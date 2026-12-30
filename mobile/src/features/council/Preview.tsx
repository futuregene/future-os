import type { CouncilEntry, CouncilPreview, CouncilSnapshot } from "@future-os/remote-protocol";
import { useState } from "react";
import { Image, Text, View, useWindowDimensions } from "react-native";
import sha256 from "sha256-universal";
import { councilDocument } from "@future-os/remote-protocol";
import { DocumentReview } from "./DocumentReview";
import { Action, Card, Disclosure, useStyles, useWords } from "./ui";
import type { Controller } from "./useCouncil";

export function sameEntry(a: CouncilEntry, b?: CouncilEntry) {
  return !!b && a.series?.id === b.series?.id && a.series?.number === b.series?.number && a.series?.latest === b.series?.latest
    && a.id === b.id && a.kind === b.kind && a.projectId === b.projectId && a.sessionId === b.sessionId
    && a.runId === b.runId && a.revision === b.revision && a.status === b.status && a.buildId === b.buildId
    && a.sourceId === b.sourceId && a.evidence === b.evidence && a.artifactId === b.artifactId && a.artifactDigest === b.artifactDigest
    && a.artifacts?.length === b.artifacts?.length && (a.artifacts ?? []).every((item, index) => {
      const current = b.artifacts?.[index];
      return current?.id === item.id && current.title === item.title;
    });
}

// Limit both transfer and decoded size before handing any bytes to native Image.
function raster(bytes: Uint8Array, mime: string) {
  const valid = (width: number, height: number) => width > 0 && height > 0 && width <= 4096 && height <= 4096 && width * height <= 4_194_304;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  if (mime === "image/png") {
    if (bytes.length < 33 || view.getUint32(0) !== 0x89504e47 || view.getUint32(4) !== 0x0d0a1a0a
      || view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452 || !valid(view.getUint32(16), view.getUint32(20))) return false;
    let pixels = false;
    for (let i = 33; i + 12 <= bytes.length;) {
      const size = view.getUint32(i);
      const type = view.getUint32(i + 4);
      if (type === 0x49484452 || type === 0x6163544c) return false; // second IHDR or animation control
      if (type === 0x49454e44) return pixels && !size && i + 12 === bytes.length;
      if (type === 0x49444154 && size) pixels = true;
      i += size + 12;
    }
    return false;
  }
  if (mime !== "image/jpeg" || bytes[0] !== 255 || bytes[1] !== 216) return false;
  for (let i = 2; i + 9 < bytes.length;) {
    if (bytes[i++] !== 255) return false;
    while (bytes[i] === 255) i++;
    if (i + 8 >= bytes.length) return false;
    const marker = view.getUint8(i++);
    const length = view.getUint16(i);
    if (length < 2 || i + length > bytes.length) return false;
    if (marker === 192 || marker === 194) return length >= 8 && valid(view.getUint16(i + 5), view.getUint16(i + 3));
    if (![0xdb, 0xc4, 0xdd, 0xe0, 0xee].includes(marker)) return false;
    i += length;
  }
  return false;
}

export function checkedPreview(reply: CouncilSnapshot | undefined, scope: string, entry: CouncilEntry, id: string) {
  const p = reply?.preview;
  const artifacts = entry.artifacts?.filter(a => a.id === id);
  const rows = reply?.entries?.filter(x => x.id === entry.id);
  if (!reply?.signedIn || !reply.enabled || !scope || reply.scopeId !== scope || !p || entry.kind !== "work"
    || artifacts?.length !== 1 || !/^[a-f0-9]{64}$/.test(id) || !entry.runId || !entry.sessionId
    || !entry.id || !Number.isSafeInteger(entry.revision) || entry.revision <= 0 || rows?.length !== 1 || !sameEntry(entry, rows[0])
    || p.workId !== entry.id || p.revision !== entry.revision || p.runId !== entry.runId || p.id !== id || typeof p.title !== "string" || !p.title.trim() || p.title !== artifacts[0]?.title
    || (id === entry.artifactId && p.digest !== entry.artifactDigest) || typeof p.content !== "string" || !p.content.length) return;
  try {
    let bytes: Uint8Array;
    if (artifacts[0]?.mime && artifacts[0].mime !== p.mime) return;
    if (p.mime === "application/vnd.futureos.pages+json") {
      if (!councilDocument(p.content)) return;
      bytes = new TextEncoder().encode(p.content);
    } else if (p.mime === "text/plain" || p.mime === "text/html") {
      const limit = p.mime === "text/html" ? 262144 : 65536;
      if (p.content.length > limit || !p.content.trim()) return;
      bytes = new TextEncoder().encode(p.content);
      if (bytes.length > limit) return;
    } else {
      if (p.content.length > 1_398_104 || p.content.length % 4 || !/^[a-zA-Z0-9+/]+={0,2}$/.test(p.content)) return;
      const raw = globalThis.atob(p.content);
      if (raw.length > 1_048_576 || globalThis.btoa(raw) !== p.content) return;
      bytes = Uint8Array.from(raw, c => c.charCodeAt(0));
      if (!raster(bytes, p.mime)) return;
    }
    const hash = sha256();
    hash.update(bytes);
    if (hash.digest("hex") === p.digest) return p;
  } catch { return; }
}

type Proof = { data: CouncilSnapshot; views: CouncilPreview[]; error?: boolean; selected?: string; loaded?: string[] };
export function useProof(c: Controller, entry: CouncilEntry, changed: boolean) {
  const [state, setState] = useState<Proof>();
  const available = !changed && c.fresh && c.online && !c.loading;
  const proof = available && state?.data === c.data ? state : undefined;
  const views = proof?.views ?? [];
  const ready = (p: CouncilPreview) => p.mime === "text/plain" || p.mime === "text/html" || p.mime === "application/vnd.futureos.pages+json" || !!proof?.loaded?.includes(p.id);
  const selected = views.find(p => p.id === proof?.selected && ready(p));
  async function open(artifactId: string) {
    if (c.locked || !available || !entry.runId || !entry.sessionId || !entry.artifacts?.some(a => a.id === artifactId)) return;
    const reply = await c.inspect({ op: "preview", id: entry.id, revision: entry.revision, artifactId });
    const p = checkedPreview(reply, c.data.scopeId, entry, artifactId);
    if (!p) { setState({ data: c.data, error: true, views: [] }); return; }
    const next = [...views.filter(v => v.id !== p.id).slice(-1), p];
    setState({ data: c.data, views: next, selected: p.id, loaded: proof?.loaded?.filter(id => id !== p.id && next.some(v => v.id === id)) });
  }
  function imageLoaded(p: CouncilPreview, ok: boolean) {
    setState(old => !old?.views.includes(p) ? old : ok ? { ...old, loaded: [...(old.loaded ?? []), p.id] } : { data: old.data, views: [], error: true });
  }
  function select(id: string) {
    // A tap can arrive after the decoder rejected an image. Never restore
    // the closed-over views if the current preview set has been invalidated.
    setState(current => current && current === proof && current.views.some(v => v.id === id && ready(v))
      ? { ...current, selected: id } : current);
  }
  return { views, selected, select, ready, imageLoaded, open, available, error: proof?.error };
}

export function Preview({ c, entry, proof, resumeChat }: { c: Controller; entry: CouncilEntry; proof: ReturnType<typeof useProof>; resumeChat?: () => void }) {
  const s = useStyles(); const w = useWords();
  const { width, fontScale } = useWindowDimensions();
  const pair = proof.views.length === 2 && width >= 365 && fontScale <= 1.15
    && !proof.views.some(p => p.mime === "text/html" || p.mime === "application/vnd.futureos.pages+json");
  const artifacts = entry.artifacts ?? [];
  const details = entry.artifactDigest && <Disclosure label={w("查看交付文件的校验信息", "Delivery file details")}><Text selectable style={s.hint}>SHA-256 · {entry.artifactDigest}</Text></Disclosure>;
  if (!artifacts.length || !entry.runId || !entry.sessionId) return <>
    <Text style={s.hint}>{w("没有独立预览，打开原会话不代表验收。", "No separate preview. Opening the conversation does not verify a build.")}</Text>
    {details}
  </>;
  return <Card>
    {artifacts.length > 1 && <Text style={s.hint}>{w("打开两份就能对比。只保留最近打开的两份。", "Open two to compare them. Only the two most recent previews stay here.")}</Text>}
    {artifacts.map((a, i) => <Action key={a.id} label={`${w("预览", "Preview")} ${i + 1} · ${a.title}${a.id === entry.artifactId ? w(" · 交付版", " · delivered version") : ""}`}
      disabled={!proof.available || c.locked} onPress={() => void proof.open(a.id)} />)}
    {proof.error && <Text style={s.warn}>{w("预览缺失、内容不符或已过期，请重新核对。", "Preview missing, mismatched or stale. Refresh and check again.")}</Text>}
    <View style={pair ? s.tiles : s.group}>{proof.views.map(p => <View style={[s.group, pair && s.tile]} key={p.id}>
      <Text style={s.title}>{p.title}</Text>
      <Disclosure label={w(`核对文件 · ${p.title}`, `File details · ${p.title}`)}><Text selectable style={s.hint}>SHA-256 · {p.digest}</Text></Disclosure>
      {p.mime === "text/plain" ? <Text selectable style={s.text}>{p.content}</Text> : p.mime === "text/html" || p.mime === "application/vnd.futureos.pages+json"
        ? <DocumentReview key={`${p.workId}:${p.digest}`} c={c} entry={entry} preview={p} validate={checkedPreview} resumeChat={resumeChat} />
        : <Image accessibilityLabel={p.title} resizeMode="contain" style={{ width: "100%", height: 240 }}
          source={{ uri: `data:${p.mime};base64,${p.content}` }} onLoad={() => proof.imageLoaded(p, true)} onError={() => proof.imageLoaded(p, false)} />}
      <Action selected={proof.selected?.id === p.id} disabled={!proof.ready(p) || c.locked} label={proof.selected?.id === p.id ? w("已选中", "Selected") : w("选择这份", "Select this version")} onPress={() => proof.select(p.id)} />
    </View>)}</View>
    {details}
  </Card>;
}
