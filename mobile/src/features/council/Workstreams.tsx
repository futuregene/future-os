import type { CouncilProject } from "@future-os/remote-protocol";
import { useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import type { Controller } from "./useCouncil";
import { Action, Card, Disclosure, Field, confirmAction, useStyles, useWords } from "./ui";

// Membership is authoritative. A moved conversation must not survive in a
// filter just because the snapshot still mentions it in a workstream.
export function workstreamView(project: CouncilProject, selected?: string) {
  const members = new Set(project.sessionIds);
  const streams = project.workstreamRevision === undefined ? [] : (project.workstreams ?? []).map(stream => ({
    ...stream, members: new Set(stream.sessionIds.filter(id => members.has(id))),
  }));
  const active = streams.find(stream => stream.id === selected);
  const visible = (id?: string) => !active || (id !== undefined && active.members.has(id));
  return { streams, active, visible, members };
}

export function WorkstreamFilters({ view, select }: {
  view: ReturnType<typeof workstreamView>; select(id?: string): void;
}) {
  const s = useStyles(); const w = useWords();
  function filter(name: string, count: number, id?: string) {
    const selected = id === view.active?.id;
    return <Pressable key={id} testID={`council-workstream-${id ?? "all"}`} accessibilityRole="button" accessibilityLabel={`${name} ${count}`}
      accessibilityState={{ selected }} onPress={() => select(id)} style={[s.action, { flexShrink: 0 }, selected && s.picked]}>
      <Text numberOfLines={1} style={[s.actionText, { maxWidth: 200 }]}>{name}</Text><Text style={s.hint}>{count}</Text>
    </Pressable>;
  }
  return <ScrollView horizontal testID="council-workstreams" showsHorizontalScrollIndicator={false} contentContainerStyle={s.row}>
    {filter(w("全部", "All"), view.members.size)}
    {view.streams.map(x => filter(x.name, x.members.size, x.id))}
  </ScrollView>;
}

type Props = { c: Controller; project: CouncilProject; revision: number };
function Changed() {
  const w = useWords(); const s = useStyles();
  return <Text style={s.warn}>{w("工作方向已变更。请取消本次编辑，核对后再改。", "Workstreams changed. Cancel this edit and review the latest list.")}</Text>;
}

export function ManageWorkstreams({ c, project, revision }: Props) {
  const w = useWords(); const s = useStyles();
  const [edit, setEdit] = useState<{ id?: string; name: string; revision: number }>();
  const stale = edit && edit.revision !== revision;
  const streams = project.workstreams ?? [];
  const name = edit?.name.trim();
  const duplicate = streams.some(x => x.id !== edit?.id && x.name.trim().toLowerCase() === name?.toLowerCase());
  const unchanged = streams.some(x => x.id === edit?.id && x.name === name);
  const blocked = c.blocked("workstream");
  const base = { op: "workstream" as const, projectId: project.id, revision };
  async function save() {
    if (!edit || !name || unchanged || duplicate || stale || blocked) return;
    const receipt = await c.send(edit.id === undefined ? { ...base, action: "create", name } : { ...base, action: "rename", id: edit.id, name });
    if (receipt) setEdit(undefined);
  }
  return <Disclosure label={w("管理工作方向", "Manage workstreams")} summary={stale && <Changed />}>
    {edit ? <Card>
      <Field label={w("方向名称", "Workstream name")} value={edit.name} editable={!c.busy} onChangeText={name => setEdit({ ...edit, name })} />
      {stale && <Changed />}
      {duplicate && <Text style={s.hint}>{w("已有同名方向，请换个名称。", "That name is already in use.")}</Text>}
      <View style={s.wrap}>
        <Action primary label={w("保存名称", "Save name")} disabled={!name || unchanged || duplicate || stale || blocked} onPress={() => void save()} />
        <Action label={w("取消", "Cancel")} disabled={c.busy} onPress={() => setEdit(undefined)} />
      </View>
    </Card> : <>
      <Text style={s.hint}>{w("方向只用于筛选。打开一段会话，可以给它选择多个方向。", "Workstreams are filters. Open a conversation to choose one or more.")}</Text>
      {streams.map(x => <View key={x.id} style={s.row}>
        <Text style={[s.text, s.fill]}>{x.name}</Text>
        <Action label={w("改名", "Rename")} onPress={() => setEdit({ id: x.id, name: x.name, revision })} />
        <Action danger label={w("移除", "Remove")} disabled={blocked} onPress={() => confirmAction(w,
          w("移除这个方向？会话仍保留在项目中。", "Remove this workstream? Conversations stay in the project."), `${c.host} · ${project.name} · ${x.name}`,
          () => void c.send({ ...base, action: "remove", id: x.id }))} />
      </View>)}
      <Action label={w("添加方向", "Add workstream")} onPress={() => setEdit({ name: "", revision })} />
    </>}
  </Disclosure>;
}

export function SessionWorkstreams({ c, project, sessionId, revision }: Props & { sessionId: string }) {
  const s = useStyles(); const w = useWords();
  const [draft, setDraft] = useState<{ revision: number; ids: string[] }>();
  const manual = project.manualWorkstreams?.includes(sessionId);
  const streams = project.workstreams ?? [];
  const ids = draft?.ids ?? streams.filter(x => x.sessionIds.includes(sessionId)).map(x => x.id);
  const stale = draft && draft.revision !== revision;
  const blocked = stale || c.blocked("workstream");
  const base = { op: "workstream" as const, projectId: project.id, revision, sessionId };
  async function save(reset: boolean) {
    if (blocked) return;
    const receipt = await c.send(reset ? { ...base, action: "reset" } : { ...base, action: "set", ids });
    if (receipt) setDraft(undefined);
  }
  return <Disclosure label={w("工作方向", "Workstreams")} summary={<>
    <Text style={s.hint}>{[draft ? w("待保存", "Unsaved") : manual ? w("手动", "Manual") : w("自动", "Automatic"), ...streams.filter(x => ids.includes(x.id)).map(x => x.name)].join(" · ")}</Text>
    {stale && <Changed />}
  </>}>
    <Text style={s.hint}>{w("可多选，也可留空。保存后，自动整理不会改动你的选择。", "Choose any number, including none. Automatic sorting won’t change your saved selection.")}</Text>
    <View style={s.wrap}>{streams.map(x => {
      const selected = ids.includes(x.id);
      return <Action key={x.id} label={x.name} selected={selected} disabled={stale || c.busy}
        onPress={() => setDraft({ revision, ids: selected ? ids.filter(id => id !== x.id) : [...ids, x.id] })} />;
    })}</View>
    {stale && <Changed />}
    <View style={s.wrap}>
      <Action primary label={w("保存选择", "Save selection")} disabled={blocked} onPress={() => void save(false)} />
      {draft && <Action label={w("取消", "Cancel")} disabled={c.busy} onPress={() => setDraft(undefined)} />}
      {manual && <Action label={w("恢复自动整理", "Use automatic sorting")} disabled={blocked} onPress={() => void save(true)} />}
    </View>
  </Disclosure>;
}
