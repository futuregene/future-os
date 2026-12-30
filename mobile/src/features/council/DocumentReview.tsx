import { useContext, useEffect, useMemo, useRef, useState, type ComponentRef } from "react";
import { Image, Keyboard, Pressable, Text, TextInput, View } from "react-native";
import { WebView } from "react-native-webview";
import { councilAnchor, councilDocument, councilEntirePage, councilGeneralNote, councilReviewBatch, councilReviewHtml, councilVersionEntry,
  type CouncilAnchor, type CouncilEntry, type CouncilNote, type CouncilPreview, type CouncilVersion } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { checkedPreview } from "./Preview";
import type { Controller } from "./useCouncil";
import { Action, Disclosure, RevealEditor, useInk, useStyles, useWords } from "./ui";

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

type Selection = { anchor: CouncilAnchor; index?: number; comment: string };

function NoteEditor({ pick, n, onSave, onCancel }: {
  pick: Selection; n: number; onSave(text: string): void; onCancel(): void;
}) {
  const s = useStyles(); const ink = useInk(); const w = useWords();
  const [text, setText] = useState(pick.comment);
  const a = pick.anchor;
  return <View style={[s.panel, { gap: 6, paddingVertical: 8, borderColor: ink.accent, elevation: 6,
    shadowColor: "#000", shadowOpacity: 0.18, shadowRadius: 10, shadowOffset: { width: 0, height: 4 } }]}>
    <Text numberOfLines={1} style={s.accent}>{n} · {a.quote || w(`第 ${a.page} 页`, `Page ${a.page}`)}</Text>
    <TextInput multiline autoFocus style={s.field} maxLength={600} value={text} onChangeText={setText}
      placeholderTextColor={ink.muted} accessibilityLabel={w(`批注 ${n}`, `Note ${n}`)} placeholder={w("问题或修改意见", "Question or requested change")}
      onKeyPress={({ nativeEvent }) => { if (nativeEvent.key === "Escape") onCancel(); }} />
    <View style={[s.wrap, { justifyContent: "flex-end" }]}>
      <Action label={w("取消", "Cancel")} onPress={onCancel} />
      <Action primary testID="review-save" label={pick.index === undefined ? w("添加批注", "Add note") : w("保存", "Save")}
        disabled={!text.trim()} onPress={() => onSave(text.trim())} />
    </View>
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
  const [pick, setPick] = useState<Selection>();
  const [boxHeight, setBoxHeight] = useState(160);
  const editorRef = useRef<ComponentRef<typeof View>>(null);
  const reveal = useContext(RevealEditor);
  useEffect(() => {
    if (!pick || !reveal) return;
    const show = () => { if (editorRef.current) reveal(editorRef.current); };
    const subscription = Keyboard.addListener("keyboardDidShow", show);
    const frame = requestAnimationFrame(show);
    return () => { cancelAnimationFrame(frame); subscription.remove(); };
  }, [pick, reveal, bounds.height, boxHeight]);
  const key = slot("review", entry.id, entry.runId, entry.revision, preview.id, preview.digest);
  const draft = c.journal.drafts[key];
  const notes = draft?.reviewNotes ?? [];
  const general = draft?.text ?? "";
  const count = notes.length || (general.trim() ? 1 : 0);
  const chat = c.data.chat;
  const enabled = chat?.annotations === true && chat.routing === true && chat.automatic === true;
  const active = enabled && editing;
  const pages = useMemo(() => preview.mime === "application/vnd.futureos.pages+json" ? councilDocument(preview.content) : undefined, [preview]);
  const page = pages?.pages[index];
  const locked = c.blocked(key) || sending;
  const busy = locked || !!pick;
  const canRevise = !entry.series || entry.series.number === entry.series.latest;
  const complete = count > 0 && count <= 12 && notes.every(n => !!n.comment.trim());
  // Keep comments outside the frame. Rebuild only after saving a location.
  const positions = JSON.stringify(notes.map(n => ({ page: n.page, x: n.x, y: n.y, width: n.width, height: n.height, quote: "", selector: n.selector })));
  const source = useMemo(() => {
    if (preview.mime !== "text/html") return;
    return { html: active ? councilReviewHtml(preview.content, JSON.parse(positions)) : preview.content };
  }, [active, positions, preview]);
  function update(next: CouncilNote[], text = general) {
    if (!active || locked) return;
    c.edit(key, next.length || text ? { reviewNotes: next, text } : null);
  }
  function select(anchor: CouncilAnchor) {
    if (!busy && active && notes.length < 12) setPick({ anchor, comment: "" });
  }
  function save(comment: string) {
    if (!pick || locked || !comment) return;
    const note = { ...pick.anchor, comment };
    update(pick.index === undefined ? [...notes, note] : notes.map((n, i) => i === pick.index ? note : n));
    setPick(undefined);
  }
  async function submit(mode: "ask" | "revise") {
    if (!active || !complete || busy || !chat || !c.live() || (mode === "revise" && !canRevise)) return;
    setSending(true); setFailed(false);
    const batch = councilReviewBatch(notes, general, index + 1, mode, w("zh", "en") === "zh", preview.title, entry.series?.number ?? 1);
    const receipt = await c.send({ op: "chat", revision: chat.revision, automatic: true, routing: true, projectId: entry.projectId,
      text: batch.text,
      review: { mode, workId: entry.id, revision: entry.revision, runId: preview.runId, artifactId: preview.id, digest: preview.digest, notes: batch.notes } }, key);
    setSending(false);
    if (receipt?.status === "saved") { setEditing(false); resumeChat?.(); }
    else setFailed(true);
  }
  // Anchor to the actual image / WebView, not the outer card or screen.
  // Reserve overflow space on short slides so the popup stays tappable.
  const anchor = pick?.anchor;
  const whole = anchor && councilEntirePage(anchor);
  const y = anchor ? anchor.y * bounds.height : 0;
  const x = anchor ? anchor.x * bounds.width : 0;
  const below = anchor ? y + anchor.height * bounds.height + 9 : 0;
  const top = whole ? 0 : below + boxHeight > bounds.height && y >= boxHeight + 9 ? y - boxHeight - 9 : below;
  const width = Math.min(bounds.width || 310, 310);
  const left = Math.max(0, Math.min(x - 20, bounds.width - width));
  return <View style={s.group}>
    <View style={s.row}>
      {pages && <>
        <Action compact label={w("上页", "Prev")} disabled={!!pick || !index} onPress={() => setIndex(index - 1)} />
        <Text style={s.accent}>{index + 1} / {pages.pages.length}</Text>
        <Action compact label={w("下页", "Next")} disabled={!!pick || index + 1 >= pages.pages.length} onPress={() => setIndex(index + 1)} />
      </>}
      <View style={s.fill} />
      {enabled && <Action testID="review-start" compact selected={active} disabled={busy} onPress={() => setEditing(!active)}
        label={active ? w("收起批注", "Close notes") : notes.length ? w(`批注 ${notes.length}`, `Notes ${notes.length}`) : w("批注", "Annotate")} />}
    </View>
    {active && <Text style={s.hint}>{page ? w("点选位置添加批注，可跨页合并。", "Tap a point to add a note, even across pages.") : w("轻点要提问或修改的元素。", "Tap the element to discuss or change.")}</Text>}
    <View style={{ paddingBottom: pick ? Math.max(0, top + boxHeight - bounds.height) : 0 }}>
      <View onLayout={e => setBounds(e.nativeEvent.layout)}>
        {source && <WebView key={active ? "review" : "read"} testID="review-web" originWhitelist={["*"]} source={source} allowFileAccess={false}
          onShouldStartLoadWithRequest={request => request.url === "about:blank" || request.url.startsWith("data:text/html")}
          style={{ width: "100%", height, backgroundColor: "transparent" }} scrollEnabled={!active}
          onMessage={e => {
            if (!active || e.nativeEvent.data.length > 4096) return;
            try {
              const data = JSON.parse(e.nativeEvent.data);
              if (data?.type === "futureos-report-height" && Number.isFinite(data.height)) setHeight(Math.min(20000, Math.max(300, data.height)));
              const a = councilAnchor(data);
              if (a) select(a);
            } catch { /* untrusted report content */ }
          }} />}
        {page && <Pressable key={index} testID="review-surface" accessibilityLabel={w(`标记第 ${index + 1} 页`, `Mark page ${index + 1}`)}
          disabled={!active || busy} style={{ width: "100%", aspectRatio: aspect[index] ?? 16 / 9, backgroundColor: ink.wash }}
          onPress={({ nativeEvent: e }) => {
            if (!bounds.width || !bounds.height) return;
            const click = e as typeof e & { offsetX: number; offsetY: number };
            const nx = (e.locationX ?? click.offsetX) / bounds.width, ny = (e.locationY ?? click.offsetY) / bounds.height;
            if (nx >= 0 && nx <= 1 && ny >= 0 && ny <= 1) select({ page: index + 1, x: nx, y: ny, width: 0, height: 0, quote: "" });
          }}>
          <Image pointerEvents="none" resizeMode="stretch" style={{ width: "100%", height: "100%" }} source={{ uri: `data:image/jpeg;base64,${page.image}` }}
            onLoad={e => { const im = e.nativeEvent.source; if (im?.width && im.height) setAspect(old => ({ ...old, [index]: im.width / im.height })); }} />
          {notes.map((n, i) => n.page === index + 1 && !councilEntirePage(n) && <View key={i} pointerEvents="none" style={{ position: "absolute", left: `${n.x * 100}%`, top: `${n.y * 100}%` }}>
            <View style={{ position: "absolute", left: -2, top: -2, width: 5, height: 5, borderRadius: 3, backgroundColor: ink.accent }} />
            <View style={{ position: "absolute", left: n.x * bounds.width < 23 ? 2 : -23, top: n.y * bounds.height < 24 ? 2 : -24,
              borderRadius: 11, minWidth: 22, height: 22, alignItems: "center", backgroundColor: ink.accent }}><Text style={s.onPrimary}>{i + 1}</Text></View>
          </View>)}
        </Pressable>}
      </View>
      {pick && active && <>
        {!whole && <View pointerEvents="none" style={{ position: "absolute", left: x - 4, top: y - 4, width: 9 + pick.anchor.width * bounds.width,
          height: 9 + pick.anchor.height * bounds.height, borderWidth: 2, borderColor: ink.accent, borderRadius: 6, backgroundColor: page ? ink.accent : "transparent" }} />}
        <View ref={editorRef} testID="review-popover" onLayout={e => setBoxHeight(e.nativeEvent.layout.height)} style={{ position: "absolute", top, left, width, maxWidth: "100%" }}>
          <NoteEditor pick={pick} n={(pick.index ?? notes.length) + 1} onSave={save} onCancel={() => setPick(undefined)} />
        </View>
      </>}
    </View>
    {active && <>
      {!!notes.length && <View testID="review-notes" style={s.inset}>
        {notes.map((n, i) => <View key={i} style={s.row}>
          <Pressable accessibilityRole="button" accessibilityLabel={w(`编辑批注 ${i + 1}`, `Edit note ${i + 1}`)} style={[s.fill, { minHeight: 42, justifyContent: "center" }]} disabled={busy}
            onPress={() => { setIndex(n.page - 1); setPick({ index: i, anchor: n, comment: n.comment }); }}>
            <Text numberOfLines={1} style={s.text}><Text style={s.accent}>{i + 1} · {n.quote ? [...n.quote].slice(0, 10).join("") : w(`第 ${n.page} 页`, `Page ${n.page}`)}　</Text>{n.comment}</Text>
          </Pressable>
          <Action compact label={w("移除", "Remove")} disabled={busy} onPress={() => update(notes.filter((_, j) => j !== i))} />
        </View>)}
      </View>}
      <View style={s.row}>
        <TextInput testID="review-general" multiline style={[s.field, s.fill, { maxHeight: 112 }]} editable={!busy} maxLength={600}
          value={general} onChangeText={text => update(notes, text)} placeholderTextColor={ink.muted} accessibilityLabel={w("通用备注", "General note")}
          placeholder={w("补充整体要求…", "Add an overall comment…")} />
        <Action compact disabled={busy || !general.trim() || notes.length >= 12} label={w("添加", "Add")} onPress={() => update([...notes, councilGeneralNote(index + 1, general)], "")} />
      </View>
      {notes.length >= 12 && <Text style={s.hint}>{w("一次最多发送 12 条。", "Up to 12 notes per message.")}</Text>}
      <Text style={s.hint}>{!canRevise ? w("历史版本只能提问，请在最新版上修改。", "Ask about this version. Revise on the latest one.")
        : count ? w(`合并 ${count} 条发给主会话。请求修改可能消耗积分。`, `Send ${count} together. Revisions may use credits.`)
          : w("可合并发送多条批注。", "Send multiple notes together.")}</Text>
      <View style={[s.wrap, { justifyContent: "flex-end" }]}><Action label={w("只提问", "Ask only")} disabled={!complete || busy} onPress={() => void submit("ask")} />
        {canRevise && <Action primary label={w("请求修改", "Request revision")} disabled={!complete || busy} onPress={() => void submit("revise")} />}</View>
      {failed && <Text style={s.warn}>{w("未确认发送，请先核对对话与版本。", "Send not confirmed. Check chat and version first.")}</Text>}
    </>}
  </View>;
}
