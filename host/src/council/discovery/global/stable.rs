//! Stabilize fresh model suggestions using only the evidence seen by the model.
//! Never look up an earlier suggestion or promote an abstention.
use super::*;
use cluster::{product_key, Document, Group};
use std::collections::{BTreeMap, BTreeSet};

type Evidence<'a> = BTreeMap<&'a str, Document>;

fn shared_label(group: &Group, label: &str, docs: &Evidence<'_>) -> bool {
    let key = product_key(label);
    let proposed = product_key(&group.name);
    let members = || group.ids.iter().map(|id| &docs[id.as_str()]);
    // Keep a semantic name in a shared folder unless the model itself
    // identifies that workspace as the product (possibly with a task suffix).
    let identifies_product = proposed
        .strip_prefix(&key)
        .is_some_and(|suffix| !suffix.starts_with(|ch: char| ch.is_ascii_alphanumeric()));
    if members().all(|doc| product_key(&doc.cwd) == key) {
        return identifies_product;
    }
    // When the model translates or paraphrases a phrase, prefer its original
    // spelling only if the users actually used it throughout the whole group.
    let lower = label.to_ascii_lowercase();
    if !members().all(|doc| cluster::mentions(&doc.user.to_ascii_lowercase(), &lower)) {
        return false;
    }
    if members().any(|doc| doc.title.eq_ignore_ascii_case(label)) {
        return true;
    }
    if identifies_product || proposed == format!("project{key}") {
        return true;
    }
    // A recurring multiword subject can survive translation even without a
    // useful title. Require variation on both sides: neither a fixed request
    // prefix nor a repeated sign-off establishes a project name.
    if !label.contains(' ') {
        return false;
    }
    let mut contexts = members().filter_map(|doc| {
        let text = doc.user.to_ascii_lowercase();
        let (left, right) = text.split_once(&lower)?;
        Some((left.trim().to_owned(), right.trim().to_owned()))
    });
    let Some((first, last)) = contexts.next() else {
        return false;
    };
    let (mut before, mut after) = (false, false);
    for (left, right) in contexts {
        before |= left != first;
        after |= right != last;
    }
    before && after
}

// None vetoes the split; Some(false) means the workspace is consistent
// throughout but lacks an independent title or spelling of the product.
fn workspace_support(g: &Group, docs: &Evidence<'_>) -> Option<bool> {
    let key = product_key(&g.name);
    let mut backed = false;
    let first = &docs[g.ids[0].as_str()].cwd;
    for id in &g.ids {
        let doc = &docs[id.as_str()];
        if product_key(&doc.cwd) != key {
            return None;
        }
        cluster::review_workspace(&doc.cwd, &doc.user, &doc.title)?;
        backed |= product_key(&doc.title) == key || doc.cwd != *first;
    }
    Some(backed)
}

// If the *same* distinct tasks are requested separately for two products,
// those tasks cannot distinguish them. Never infer this from a shared prefix,
// a repeated template or a single similar request.
fn parallel_tasks(a: &Group, b: &Group, docs: &Evidence<'_>) -> bool {
    if a.ids.len() != b.ids.len() {
        return false;
    }
    let (left, right) = (product_key(&a.name), product_key(&b.name));
    for id in a.ids.iter().chain(&b.ids) {
        let label = &docs[id.as_str()].cwd;
        let stem = product_key(label.split([' ', '-', '_']).next().unwrap_or_default());
        if left.starts_with(&stem) && right.starts_with(&stem) {
            return false;
        }
    }
    let tasks = |g: &Group| {
        g.ids
            .iter()
            .map(|id| cluster::single_task(&docs[id.as_str()].user))
            .collect::<Option<HashSet<_>>>()
    };
    let Some(first) = tasks(a) else {
        return false;
    };
    first.len() == a.ids.len() && tasks(b).as_ref() == Some(&first)
}

// A common product name in the workspaces or in the requests is positive
// evidence for the model's cross-folder grouping, not a reason to split it.
fn separate(parts: &[&Group], proposed: &str, docs: &Evidence<'_>) -> bool {
    let root = product_key(proposed.split_whitespace().next().unwrap_or_default());
    let name = proposed.to_ascii_lowercase();
    if parts
        .iter()
        .all(|g| product_key(&g.name).starts_with(&root))
    {
        return false;
    }
    let mut backed = 0;
    let key = product_key(proposed);
    for part in parts {
        if product_key(&part.name) != key
            && part.ids.iter().any(|id| {
                let d = &docs[id.as_str()];
                cluster::mentions(&d.user.to_ascii_lowercase(), &name)
                    || cluster::mentions(&d.title.to_ascii_lowercase(), &name)
            })
        {
            return false;
        }
        let Some(support) = workspace_support(part, docs) else {
            return false;
        };
        backed += usize::from(support);
    }
    backed == parts.len() || matches!(parts, [a, b] if backed == 1 && parallel_tasks(a, b, docs))
}

// The model sometimes separates a task from its product. At publication
// such a fragment would vanish. Reunite it only when a complete user-backed
// subject covers exactly one viable new suggestion plus undersized votes.
fn recover_fragments(
    votes: &mut [Group],
    local: &[Group],
    docs: &Evidence<'_>,
    reserved: &HashSet<String>,
    occupied: &HashSet<String>,
) {
    if !votes.iter().any(|g| g.ids.len() < INITIAL_MINIMUM) {
        return;
    }
    let sources: HashMap<_, _> = votes
        .iter()
        .enumerate()
        .filter(|(_, g)| !reserved.contains(&product_key(&g.name)))
        .flat_map(|(i, g)| g.ids.iter().map(move |id| (id.clone(), i)))
        .collect();
    for g in local.iter().filter(|g| g.ids.len() > INITIAL_MINIMUM) {
        let Some(parts) = g
            .ids
            .iter()
            .map(|id| sources.get(id).copied())
            .collect::<Option<BTreeSet<_>>>()
        else {
            continue;
        };
        if parts.len() < 2
            || parts.iter().map(|&i| votes[i].ids.len()).sum::<usize>() != g.ids.len()
        {
            continue;
        }
        let mut viable = parts
            .iter()
            .copied()
            .filter(|&i| votes[i].ids.len() >= INITIAL_MINIMUM);
        let (Some(target), None) = (viable.next(), viable.next()) else {
            continue;
        };
        let key = product_key(&g.name);
        let titled = g
            .ids
            .iter()
            .any(|id| docs[id.as_str()].title.eq_ignore_ascii_case(&g.name));
        if reserved.contains(&key)
            || private(&g.name)
            || history::clean_label(&g.name) != g.name
            || (occupied.contains(&key) && product_key(&votes[target].name) != key)
            || !g
                .ids
                .iter()
                .all(|id| cluster::supports_subject(&docs[id.as_str()], &g.name, titled))
        {
            continue;
        }
        for i in parts {
            votes[i].ids.clear();
        }
        votes[target].ids.clone_from(&g.ids);
        votes[target].name.clone_from(&g.name);
    }
}

pub(super) fn apply(
    groups: &mut Vec<Group>,
    voted: usize,
    selected: &[&planner::Input],
    review: &Review,
) {
    if !groups[..voted]
        .iter()
        .any(|g| g.ids.len() >= INITIAL_MINIMUM)
    {
        return;
    }
    let docs: Evidence<'_> = selected
        .iter()
        .map(|d| {
            (
                d.id.as_str(),
                Document {
                    id: d.id.clone(),
                    title: heading(d),
                    cwd: workspace_label(d),
                    user: openings(d).join("\n"),
                },
            )
        })
        .collect();
    let local = local_plan(docs.values().cloned().collect(), &review.reserved);
    let mut owner = HashMap::new();
    let mut reserved = review.reserved.clone();
    reserved.extend(review.existing.iter().map(|p| product_key(&p.name)));
    let occupied: HashSet<_> = groups.iter().map(|g| product_key(&g.name)).collect();
    let mut seen = HashSet::new();
    for (i, g) in local.groups.iter().enumerate() {
        let key = product_key(&g.name);
        if !seen.insert(key.clone()) {
            reserved.insert(key);
        }
        for id in &g.ids {
            owner.insert(id.as_str(), i);
        }
    }
    // Supplemented workspace suggestions reserve their names too, but
    // are already local decisions. Only revise actual model groups.
    recover_fragments(
        &mut groups[..voted],
        &local.groups,
        &docs,
        &reserved,
        &occupied,
    );
    for (index, mut group) in std::mem::take(groups).into_iter().enumerate() {
        if group.ids.is_empty() {
            continue;
        }
        let original = product_key(&group.name);
        if index >= voted || group.ids.len() < INITIAL_MINIMUM || reserved.contains(&original) {
            groups.push(group);
            continue;
        }
        // The local sets are disjoint. Require complete coverage in both
        // directions: no additions, removals, transfers or partial splits.
        let matched: Option<BTreeSet<_>> = group
            .ids
            .iter()
            .map(|id| owner.get(id.as_str()).copied())
            .collect();
        let Some(matched) = matched else {
            groups.push(group);
            continue;
        };
        let parts: Vec<_> = matched.into_iter().map(|i| &local.groups[i]).collect();
        let available = |g: &&Group| {
            let key = product_key(&g.name);
            g.ids.len() >= INITIAL_MINIMUM
                && !reserved.contains(&key)
                && (key == original || !occupied.contains(&key))
                && !private(&g.name)
                && history::clean_label(&g.name) == g.name
        };
        if parts.iter().map(|g| g.ids.len()).sum::<usize>() == group.ids.len()
            && parts.iter().all(available)
        {
            if let [part] = parts.as_slice() {
                if shared_label(&group, &part.name, &docs) {
                    group.name.clone_from(&part.name);
                }
            } else if separate(&parts, &group.name, &docs) {
                groups.extend(parts.into_iter().map(|g| Group {
                    name: g.name.clone(),
                    ids: g.ids.clone(),
                }));
                continue;
            }
        }
        groups.push(group);
    }
}
