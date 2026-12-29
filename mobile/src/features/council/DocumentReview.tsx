import { useMemo, useState } from "react";
import { Image, Pressable, Text, TextInput, View } from "react-native";
import { WebView } from "react-native-webview";
import { councilAnchor, councilDocument, councilReviewHtml, councilReviewText, councilVersionEntry,
  type CouncilAnchor, type CouncilEntry, type CouncilNote, type CouncilPreview, type CouncilVersion } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { checkedPreview } from "./Preview";
import type { Controller } from "./useCouncil";
import { Action, Disclosure, useInk, useStyles, useWords } from "./ui";

interface Props {
  c: Controller; entry: CouncilEntry; preview: CouncilPreview; resumeChat?: () => void;
  validate: typeof checkedPreview;
}

// A previous edition never enters the current delivery/verification selector.
export function DocumentReview(props: Props) {
  const { c, preview, entry, validate } = props;
  const s = useStyles(); const w = useWords();
  const [prior, setPrior] = useState<{ entry: CouncilEntry; preview: CouncilPreview }>();
  const [failed, setFailed] = useState(false);
  const series = entry.series;
  async function compare(v: CouncilVersion) {
    if (c.locked || !c.live()) return;
    setFailed(false); setPrior(undefined);
    const reply = await c.inspect({ op: "preview", id: v.workId, revision: v.revision, artifactId: v.artifactId });
    const row = reply && councilVersionEntry(entry, v, reply);
    const p = row && validate(reply, c.data.scopeId, row, v.artifactId);
    if (row && p) setPrior({ entry: row, preview: p });
    else setFailed(true);
  }
  return <View style={s.group}>
    {series && series.versions.length > 1 && <Disclosure label={w(`版本记录 · V${series.number} / V${series.latest}`, `Version history · V${series.number} / V${series.latest}`)}>
      {series.versions.filter(v => v.workId !== entry.id).map(v => <Action key={v.workId} selected={prior?.entry.id === v.workId}
        label={`${w("对比", "Compare")} V${v.number} · ${new Date(v.atMs).toLocaleDateString()}`} disabled={c.locked} onPress={() => void compare(v)} />)}
      {failed && <Text style={s.warn}>{w("该版本已变更，请重新打开成果。", "Version changed. Reopen this result.")}</Text>}
    </Disclosure>}
    {prior && <View style={s.inset}>
      <View style={s.row}><Text style={[s.title, s.fill]}>V{prior.entry.series?.number} · {prior.preview.title}</Text>
        <Action compact label={w("收起", "Close")} onPress={() => setPrior(undefined)} /></View>
      {prior.preview.mime === "text/plain" ? <Text style={s.text}>{prior.preview.content}</Text>
        : <Reader key={prior.preview.id} {...props} entry={prior.entry} preview={prior.preview} />}
    </View>}
    {!!prior && <Text style={s.accent}>V{series?.number} · {preview.title}</Text>}
    <Reader {...props} />
  </View>;
}

function Reader({ c, entry, preview, resumeChat }: Props) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [index, setIndex] = useState(0);
  const [editing, setEditing] = useState(false);
  const [sending, setSending] = useState(false);
  const [failed, setFailed] = useState(false);
  const [height, setHeight] = useState(420);
  const [bounds, setBounds] = useState({ width: 0, height: 0 });
  const [aspect, setAspect] = useState<Record<number, number>>({});
  const key = slot("review", entry.id, entry.runId, entry.revision, preview.id, preview.digest);
  const notes = c.journal.drafts[key]?.reviewNotes ?? [];
  const chat = c.data.chat;
  const enabled = chat?.annotations === true && chat.routing === true && chat.automatic === true;
  const active = enabled && editing;
  const pages = useMemo(() => preview.mime === "application/vnd.futureos.pages+json" ? councilDocument(preview.content) : undefined, [preview]);
  const page = pages?.pages[index];
  const locked = c.blocked(key) || sending;
  const canRevise = !entry.series || entry.series.number === entry.series.latest;
  const complete = !!notes.length && notes.every(n => !!n.comment.trim());
  // Do not reload the WebView for each keystroke or include draft text in it.
  const positions = JSON.stringify(notes.map(n => [n.x, n.y]));
  const source = useMemo(() => {
    if (preview.mime !== "text/html") return;
    const points: [number, number][] = JSON.parse(positions);
    return { html: active ? councilReviewHtml(preview.content, points.map(([x, y]) => ({ page: 1, x, y, width: 0, height: 0, quote: "" }))) : preview.content };
  }, [active, positions, preview]);
  function update(next: CouncilNote[]) {
    if (!active || locked) return;
    c.edit(key, next.length ? { reviewNotes: next } : null);
  }
  function add(anchor: CouncilAnchor) {
    if (notes.length < 12) update([...notes, { ...anchor, comment: "" }]);
  }
  async function submit(mode: "ask" | "revise") {
    if (!active || !complete || locked || !chat || !c.live() || (mode === "revise" && !canRevise)) return;
    setSending(true); setFailed(false);
    const receipt = await c.send({ op: "chat", revision: chat.revision, automatic: true, routing: true, projectId: entry.projectId,
      text: councilReviewText(notes, mode, w("zh", "en") === "zh"),
      review: { mode, workId: entry.id, revision: entry.revision, runId: preview.runId, artifactId: preview.id, digest: preview.digest, notes } }, key);
    setSending(false);
    if (receipt?.status === "saved") { setEditing(false); resumeChat?.(); }
    else setFailed(true);
  }
  return <View style={s.group}>
    <View style={s.row}>
      {pages && <>
        <Action compact label={w("上页", "Prev")} disabled={!index} onPress={() => setIndex(index - 1)} />
        <Text style={s.accent}>{index + 1} / {pages.pages.length}</Text>
        <Action compact label={w("下页", "Next")} disabled={index + 1 >= pages.pages.length} onPress={() => setIndex(index + 1)} />
      </>}
      <View style={s.fill} />
      {enabled && <Action testID="review-start" compact selected={active} disabled={locked} onPress={() => setEditing(!active)}
        label={active ? w("收起批注", "Close notes") : notes.length ? w(`批注 ${notes.length}`, `Notes ${notes.length}`) : w("批注", "Annotate")} />}
    </View>
    {active && <Text style={s.hint}>{page ? w("轻点页面标注位置，可跨页添加。", "Tap a point. Add more notes across pages.") : w("轻点要提问或修改的元素。", "Tap the element to discuss or change.")}</Text>}
    {source && <WebView key={active ? "review" : "read"} testID="review-web" originWhitelist={["*"]} source={source} allowFileAccess={false}
      onShouldStartLoadWithRequest={request => request.url === "about:blank" || request.url.startsWith("data:text/html")}
      style={{ width: "100%", height, backgroundColor: "transparent" }} scrollEnabled={!active}
      onMessage={e => {
        if (!active || e.nativeEvent.data.length > 4096) return;
        try {
          const data = JSON.parse(e.nativeEvent.data);
          if (data?.type === "futureos-report-height" && Number.isFinite(data.height)) setHeight(Math.min(20000, Math.max(300, data.height)));
          const anchor = councilAnchor(data);
          if (anchor) add(anchor);
        } catch { /* untrusted report content */ }
      }} />}
    {page && <Pressable key={index} testID="review-surface" accessibilityLabel={w(`标记第 ${index + 1} 页`, `Mark page ${index + 1}`)}
      disabled={!active || locked} style={{ width: "100%", aspectRatio: aspect[index] ?? 16 / 9, backgroundColor: ink.wash }}
      onLayout={e => setBounds(e.nativeEvent.layout)} onPress={({ nativeEvent: e }) => {
        if (!bounds.width || !bounds.height) return;
        // RN Web dispatches the browser click, native sends local touch coordinates.
        const click = e as typeof e & { offsetX: number; offsetY: number };
        const x = (e.locationX ?? click.offsetX) / bounds.width, y = (e.locationY ?? click.offsetY) / bounds.height;
        if (x >= 0 && x <= 1 && y >= 0 && y <= 1) add({ page: index + 1, x, y, width: 0, height: 0, quote: "" });
      }}>
      <Image pointerEvents="none" resizeMode="stretch" style={{ width: "100%", height: "100%" }} source={{ uri: `data:image/jpeg;base64,${page.image}` }}
        onLoad={e => { const im = e.nativeEvent.source; if (im?.width && im.height) setAspect(old => ({ ...old, [index]: im.width / im.height })); }} />
      {notes.map((n, i) => n.page === index + 1 && <View key={i} pointerEvents="none" style={{ position: "absolute", left: `${n.x * 100}%`, top: `${n.y * 100}%`,
        marginLeft: -11, marginTop: -11, borderRadius: 11, minWidth: 22, height: 22, alignItems: "center", backgroundColor: ink.accent }}><Text style={s.onPrimary}>{i + 1}</Text></View>)}
    </Pressable>}
    {active && <>
      {page && <Action label={w("批注整页", "Note on whole page")} disabled={locked || notes.length >= 12} onPress={() => add({ page: index + 1, x: 0, y: 0, width: 1, height: 1, quote: "" })} />}
      {notes.map((n, i) => <View key={i} style={s.inset}>
        <View style={s.row}><Pressable style={s.fill} onPress={() => setIndex(n.page - 1)}><Text numberOfLines={2} style={s.accent}>{i + 1} · {n.quote || w(`第 ${n.page} 页`, `Page ${n.page}`)}</Text></Pressable>
          <Action compact label={w("移除", "Remove")} disabled={locked} onPress={() => update(notes.filter((_, j) => j !== i))} /></View>
        <TextInput multiline style={s.field} placeholderTextColor={ink.muted} accessibilityLabel={w(`批注 ${i + 1}`, `Note ${i + 1}`)} placeholder={w("问题或修改意见", "Question or requested change")}
          value={n.comment} maxLength={600} editable={!locked} onChangeText={comment => update(notes.map((a, j) => j === i ? { ...a, comment } : a))} />
      </View>)}
      {notes.length >= 12 && <Text style={s.hint}>{w("一次最多发送 12 条。", "Up to 12 notes per message.")}</Text>}
      {!!notes.length && <>
        <Text style={s.hint}>{canRevise ? w(`合并 ${notes.length} 条发给主会话。请求修改会启动工作，可能消耗积分。`, `Send ${notes.length} together. Revisions start work and may use credits.`) : w("历史版本只能提问，请在最新版上修改。", "Ask about this version. Revise on the latest one.")}</Text>
        <View style={s.wrap}><Action label={w("只提问", "Ask only")} disabled={!complete || locked} onPress={() => void submit("ask")} />
          {canRevise && <Action primary label={w("请求修改", "Request revision")} disabled={!complete || locked} onPress={() => void submit("revise")} />}</View>
      </>}
      {failed && <Text style={s.warn}>{w("未确认发送，请先核对对话与版本。", "Send not confirmed. Check chat and version first.")}</Text>}
    </>}
  </View>;
}
