//! Small, registered workspaces are useful evidence for a *review*, never
//! for automatic creation or filing. No path is stored or sent to a model.
use super::*;
use std::collections::BTreeMap;

pub(super) fn active() -> HashSet<String> {
    crate::store::list_workspaces()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.kind == "user" && w.deleted_at.is_none())
        .map(|w| w.path)
        .collect()
}

pub(super) fn candidate(row: &history::Read, active: &HashSet<String>) -> Option<String> {
    if !active.contains(&row.cwd) || row.assign.is_none() || row.turns.is_empty() {
        return None;
    }
    let label = cluster::workspace(&row.cwd)?;
    (history::clean_label(&label) == label
        && cluster::review_label(&label)
        && !global::private(&label))
    .then_some(label)
}

// Keep accepted-sized groups and existing destinations intact. Reconsider
// only IDs otherwise left out, including undersized fragments and catch-alls.
// Never turn a paused, ambiguous or existing project into a new candidate.
pub(super) fn recover(
    groups: &mut Vec<cluster::Group>,
    projects: &[Value],
    labels: HashMap<String, String>,
    versions: &HashMap<String, String>,
    min: usize,
) -> HashSet<String> {
    let mut reserved: HashSet<_> = projects
        .iter()
        .filter_map(|p| p["name"].as_str().map(cluster::product_key))
        .collect();
    let mut claimed = HashSet::new();
    let mut blocked = HashSet::new();
    groups.retain(|g| {
        let key = cluster::product_key(&g.name);
        let append = destination(projects, &g.name).is_some();
        if !append && reserved.contains(&key) {
            blocked.extend(g.ids.iter().cloned());
            return false;
        }
        append || (g.ids.len() >= min && cluster::review_label(&g.name))
    });
    for group in groups.iter() {
        reserved.insert(cluster::product_key(&group.name));
        claimed.extend(group.ids.iter().cloned());
    }
    let mut pending = BTreeMap::<String, cluster::Group>::new();
    for (id, label) in labels {
        let key = cluster::product_key(&label);
        if !versions.contains_key(&id)
            || claimed.contains(&id)
            || blocked.contains(&id)
            || reserved.contains(&key)
        {
            continue;
        }
        // Alias spellings share a key. Pick a stable display label rather
        // than whichever registered directory the HashMap visits first.
        pending
            .entry(key)
            .and_modify(|group| {
                if label < group.name {
                    group.name.clone_from(&label);
                }
            })
            .or_insert_with(|| cluster::Group {
                name: label,
                ids: vec![],
            })
            .ids
            .push(id);
    }
    let mut small = HashSet::new();
    for mut group in pending.into_values() {
        group.ids.sort();
        if group.ids.len() < min {
            small.extend(group.ids.iter().cloned());
        }
        groups.push(group);
    }
    small
}
