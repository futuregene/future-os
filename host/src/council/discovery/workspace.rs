//! Small, independently supported projects can qualify for *review*, never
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
    if !active.contains(&row.cwd)
        || row.assign.is_none()
        || row
            .turns
            .iter()
            .take(2)
            .all(|turn| cluster::chat_prompt(turn))
    {
        return None;
    }
    let label = cluster::workspace(&row.cwd)?;
    (history::clean_label(&label) == label && cluster::review_label(&label)).then_some(label)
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
    evidence: &rank::Evidence,
) -> HashSet<String> {
    use std::cmp::Reverse;
    let mut ranked = Vec::new();
    let mut small = HashSet::new();
    let mut reserved: HashSet<_> = projects
        .iter()
        .filter_map(|p| p["name"].as_str().map(cluster::product_key))
        .collect();
    let mut claimed = HashSet::new();
    let mut blocked = HashSet::new();
    for group in groups.drain(..).filter(|g| !g.ids.is_empty()) {
        let key = cluster::product_key(&group.name);
        let append = destination(projects, &group.name).is_some();
        if !append && reserved.contains(&key) {
            blocked.extend(group.ids);
            continue;
        }
        if !append && !cluster::review_label(&group.name) {
            continue;
        }
        let confidence = evidence.confidence(&group, &labels);
        if !append && group.ids.len() < min {
            // Let the workspace pass collect all unclaimed aliases together,
            // not just a subset that happened to get a vote.
            if confidence != rank::Confidence::Clear
                || group.ids.iter().all(|id| {
                    labels
                        .get(id)
                        .is_some_and(|label| cluster::product_key(label) == key)
                })
            {
                continue;
            }
            small.extend(group.ids.iter().cloned());
        }
        claimed.extend(group.ids.iter().cloned());
        ranked.push((confidence, group));
    }
    reserved.extend(ranked.iter().map(|(_, g)| cluster::product_key(&g.name)));
    let mut pending = BTreeMap::<String, cluster::Group>::new();
    for (id, label) in labels.into_iter().filter(|_| min > 1) {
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
    for mut group in pending.into_values() {
        group.ids.sort();
        if group.ids.len() < min {
            small.extend(group.ids.iter().cloned());
        }
        ranked.push((rank::Confidence::Clear, group));
    }
    ranked.sort_by_cached_key(|(confidence, g)| {
        (
            Reverse(*confidence),
            Reverse(g.ids.len()),
            g.name.to_lowercase(),
        )
    });
    groups.extend(ranked.into_iter().map(|(_, group)| group));
    small
}
