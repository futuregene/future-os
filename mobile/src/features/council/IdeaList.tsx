import { councilCreateProject, councilSessionStamp, type CouncilDiscovery } from "@future-os/remote-protocol";
import { ChevronDown, Trash2 } from "lucide-react-native";
import { useMemo, useState, type ReactNode } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { useCouncilConfirm } from "./Decider";
import type { Controller } from "./useCouncil";
import { Action, Card, Field, useInk, useStyles, useWords } from "./ui";

type Suggestion = CouncilDiscovery["groups"][number];
type Edit = { name: string; excluded: string[] };
type Review = { open?: string; edits: Record<string, Edit> };
type Props = Pick<CouncilDiscovery, "groups" | "minNewSessions"> & {
  c: Controller; generation?: string; stale?: number; toolbar?: ReactNode;
};

function distinct(group: Suggestion) {
  const byId = new Map<string, Suggestion["sessions"][number]>();
  for (const session of group.sessions) {
    const previous = byId.get(session.id);
    if (!previous) byId.set(session.id, session);
    // A conflicting stamp cannot authorize either version.
    else if (councilSessionStamp(previous) !== councilSessionStamp(session)) byId.set(session.id, { ...previous, submitStamp: undefined, assignStamp: undefined });
  }
  const sessions = [...byId.values()];
  const key = JSON.stringify([group.generation, group.projectId, group.projectRevision, group.name, group.workstreams,
    sessions.map(x => [x.id, councilSessionStamp(x)])]);
  return { ...group, sessions, key };
}

// Keep each edit when another row opens, but never apply it to different stamps.
export function IdeaList({ c, groups, generation, minNewSessions, stale, toolbar }: Props) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [review, setReview] = useState<Review>({ edits: {} });
  const suggestions = useMemo(() => groups.map(distinct), [groups]);
  const locked = !c.data.agentAvailable || c.aging || c.blocked("createFromSessions");
  const reviewed = useMemo(() => ({ groups, review }), [groups, review]);
  const ask = useCouncilConfirm(c, locked, reviewed);
  const rows = suggestions.map(group => {
    const { projectId, projectRevision, sessions, key } = group;
    const edit = review.edits[key] ?? { name: group.name, excluded: [] };
    const adding = projectId !== undefined;
    const target = c.data.projects.find(p => p.id === projectId);
    const changed = adding && (!target || target.revision !== projectRevision || target.paused);
    const title = target?.name ?? edit.name;
    const name = title.trim();
    const duplicate = !adding && c.data.projects.some(p => p.name.trim().toLowerCase() === name.toLowerCase());
    const excluded = new Set(edit.excluded);
    const selected = sessions.filter(x => councilSessionStamp(x) && !excluded.has(x.id));
    const versioned = !!generation && group.generation === generation && c.data.addSuggestedProjects === true;
    const large = sessions.length > 32 && versioned;
    const unsupported = !versioned && selected.length > 32;
    const minimum = adding ? 1 : Math.max(1, minNewSessions ?? 1);
    const invalid = changed || duplicate || !name || selected.length < minimum || (group.generation !== undefined && group.generation !== generation);
    const input = { name, ...(adding && { projectId, projectRevision }), sessions: councilCreateProject(name, selected).sessions };
    return { group, edit, title, adding, changed, duplicate, minimum, selected, versioned, large, unsupported, invalid, input };
  });
  const bulk = rows.length > 0 && rows.every(row => row.versioned);
  const names = new Set(rows.map(row => row.input.name.toLowerCase()));
  const collision = names.size !== rows.length;
  const disabled = locked || !!stale || collision || rows.some(row => row.invalid);
  const addAll = w("全部添加", "Add all");
  function submit(chosen: typeof rows) {
    if (!generation || Date.now() - c.synced >= 60_000) return;
    // Share the durable reservation with single adds: a lost reply must block both paths.
    void c.send({ op: "addSuggestedProjects", generation, groups: chosen.map(row => row.input) }, "createFromSessions");
  }
  function confirmAll() {
    if (!bulk || disabled) return;
    const n = rows.length;
    const count = rows.reduce((sum, row) => sum + row.selected.length, 0);
    const detail = w(`${n} 个项目，共 ${count} 段会话`, `${n} ${n === 1 ? "project" : "projects"} · ${count} ${count === 1 ? "chat" : "chats"}`);
    ask(addAll, detail, () => submit(rows), addAll);
  }
  return <View>
    {toolbar && <View style={s.wrap}>
      {toolbar}
      {bulk && <Action testID="council-add-all" primary label={addAll} disabled={disabled} onPress={confirmAll} />}
    </View>}
    {bulk && collision && <Text style={s.warn}>{w("项目名称重复，请改名。", "Choose different project names.")}</Text>}
    {rows.map((row, index) => {
      const { group, edit, title, adding, changed, duplicate, minimum, selected, large, unsupported, invalid, input } = row;
      const { key, sessions, workstreams } = group;
      const open = review.open === key;
      const label = adding ? w(`加入「${title}」`, `Add to ${title}`) : w(`新建 · ${input.name || group.name}`, `New · ${input.name || group.name}`);
      const size = row.versioned || edit.excluded.length ? selected.length : sessions.length;
      const count = w(`${size} 段会话`, size === 1 ? "1 chat" : `${size} chats`);
      const blocked = locked || invalid || unsupported;
      const canDismiss = c.data.canDismissSuggestions === true && !!generation && generation === group.generation;
      const remove = w("移除建议", "Remove suggestion");
      const dismissBlocked = locked || !!stale || changed;
      function dismiss() {
        if (!canDismiss || dismissBlocked) return;
        ask(w("移除这条建议？", "Remove this suggestion?"), w(
          `将移除「${group.name}」的整条建议（${sessions.length} 段会话），不会删除已有项目或原会话。`,
          `Remove the entire suggestion for ${group.name} (${sessions.length} ${sessions.length === 1 ? "chat" : "chats"}). Existing projects and conversations will be kept.`), () => {
          // Reserve the same slot as Add all, including after a lost reply.
          if (Date.now() - c.synced < 60_000) void c.send({ op: "dismissSuggestion", generation, name: group.name }, "createFromSessions");
        }, remove);
      }
      function update(patch: Partial<Edit>) {
        setReview(prev => ({ ...prev, edits: { ...prev.edits, [key]: { ...edit, ...patch } } }));
      }
      function create() {
        if (blocked) return;
        const preview = large ? `${input.name} · ${count}` : [input.name, ...selected.map(x => `• ${x.title}`)].join("\n");
        const question = adding ? w(`将所选会话加入「${title}」？`, `Add these conversations to ${title}?`) : w("创建项目并归入这些会话？", "Create project with these conversations?");
        ask(question, preview, () => {
          if (large) submit([row]);
          else if (Date.now() - c.synced < 60_000) void c.send({
            op: "createFromSessions", ...input, ...(group.generation && { generation: group.generation }),
          });
        });
      }
      return <View key={key}>
        <View style={s.row}>
          <Pressable testID={`council-suggestion-${index}`} accessibilityRole="button" accessibilityLabel={`${label} · ${count}`}
            accessibilityState={{ expanded: open }} onPress={() => setReview({ ...review, open: open ? undefined : key })} style={[s.row, s.control, s.fill]}>
            <Text style={[s.actionText, s.fill]} numberOfLines={2}>{adding ? label : input.name || group.name}</Text>
            <Text style={s.hint}>{count}</Text>
            <ChevronDown color={ink.accent} size={18} style={{ transform: [{ rotate: open ? "180deg" : "0deg" }] }} />
          </Pressable>
          {canDismiss && <Pressable testID={`council-dismiss-suggestion-${index}`} accessibilityRole="button"
            accessibilityLabel={w(`移除「${input.name || group.name}」的建议`, `Remove suggestion: ${input.name || group.name}`)}
            disabled={dismissBlocked} accessibilityState={{ disabled: dismissBlocked }} onPress={dismiss}
            style={({ pressed }) => [s.touch, dismissBlocked && s.disabled, pressed && s.pressed]}>
            <Trash2 color={ink.muted} size={18} />
          </Pressable>}
        </View>
        {open && <Card>
          {!adding && <Field label={w("项目名称", "Project name")} value={title} onChangeText={name => update({ name })} maxLength={120} />}
          {changed && <Text style={s.warn}>{w("项目已变更或暂停，请先核对。", "Project changed or paused. Refresh before adding conversations.")}</Text>}
          {!!workstreams?.length && <Text style={s.hint}>{w("建议方向", "Suggested workstreams")} · {workstreams.join(" · ")}</Text>}
          {duplicate && <Text style={s.warn}>{w("已有同名项目，请换个名称。", "That project name is already in use.")}</Text>}
          {minimum > 1 && selected.length < minimum && <Text style={s.warn}>{w(`请至少选择 ${minimum} 段会话。`, `Select at least ${minimum} chats.`)}</Text>}
          {unsupported && <Text style={s.warn}>{w("请先更新工作电脑上的应用。", "Update the app on your computer first.")}</Text>}
          <ScrollView nestedScrollEnabled style={{ maxHeight: 260 }} keyboardShouldPersistTaps="handled">
            {sessions.map(x => {
              if (!councilSessionStamp(x)) return <View key={x.id} style={[s.control, s.row]}>
                <Text style={[s.text, s.fill]}>{x.title}</Text><Text style={s.hint}>{w("只读", "Read only")}</Text>
              </View>;
              const checked = !edit.excluded.includes(x.id);
              return <Pressable key={x.id} accessibilityRole="checkbox" accessibilityState={{ checked }} accessibilityLabel={x.title}
                style={[s.control, s.row]} onPress={() => update({ excluded: checked ? [...edit.excluded, x.id] : edit.excluded.filter(id => id !== x.id) })}>
                <Text style={s.actionText}>{checked ? "☑" : "☐"}</Text><Text style={[s.text, s.fill]}>{x.title}</Text>
              </Pressable>;
            })}
          </ScrollView>
          {c.aging && <Text style={s.warn}>{w("请先点「核对」更新会话。", "Tap Check to refresh conversations first.")}</Text>}
          <View style={s.wrap}>
            <Action primary label={adding ? w(`加入「${title}」`, `Add to ${title}`) : w("创建项目", "Create project")} disabled={blocked} onPress={create} />
          </View>
        </Card>}
      </View>;
    })}
  </View>;
}
