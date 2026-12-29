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

// A directory alone isn't a boundary. Require every member to support its
// workspace and corroborate each product with a title or independent spelling.
fn independent_product(g: &Group, docs: &Evidence<'_>) -> bool {
    let key = product_key(&g.name);
    let mut backed = false;
    let first = &docs[g.ids[0].as_str()].cwd;
    for id in &g.ids {
        let doc = &docs[id.as_str()];
        if product_key(&doc.cwd) != key
            || cluster::review_workspace(&doc.cwd, &doc.user, &doc.title).is_none()
        {
            return false;
        }
        backed |= product_key(&doc.title) == key || doc.cwd != *first;
    }
    backed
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
    parts.iter().all(|part| {
        independent_product(part, docs)
            && (product_key(&part.name) == product_key(proposed)
                || part.ids.iter().all(|id| {
                    let d = &docs[id.as_str()];
                    !cluster::mentions(&d.user.to_ascii_lowercase(), &name)
                        && !cluster::mentions(&d.title.to_ascii_lowercase(), &name)
                }))
    })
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
    for (index, mut group) in std::mem::take(groups).into_iter().enumerate() {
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
