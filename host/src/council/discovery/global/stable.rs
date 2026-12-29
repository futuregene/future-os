//! Stabilize fresh model suggestions using only the evidence seen by the model.
//! Never look up an earlier suggestion or promote an abstention.
use super::*;
use cluster::{product_key, Document, Group};
use std::collections::BTreeMap;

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

pub(super) fn apply(
    groups: &mut [Group],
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
    let mut occupied = review.reserved.clone();
    occupied.extend(review.existing.iter().map(|p| product_key(&p.name)));
    let reserved = occupied.clone();
    occupied.extend(groups.iter().map(|g| product_key(&g.name)));
    let mut seen = HashSet::new();
    for (i, g) in local.groups.iter().enumerate() {
        let key = product_key(&g.name);
        if !seen.insert(key.clone()) {
            occupied.insert(key);
        }
        for id in &g.ids {
            owner.insert(id.as_str(), i);
        }
    }
    // Supplemented workspace suggestions reserve their names too, but
    // are already local decisions. Only revise actual model groups.
    for group in &mut groups[..voted] {
        let original = product_key(&group.name);
        if group.ids.len() < INITIAL_MINIMUM || reserved.contains(&original) {
            continue;
        }
        // Exact agreement on the full member set, not just the first page.
        let Some(&i) = owner.get(group.ids[0].as_str()) else {
            continue;
        };
        let candidate = &local.groups[i];
        let label = &candidate.name;
        let key = product_key(label);
        if group.ids.len() == candidate.ids.len()
            && group
                .ids
                .iter()
                .all(|id| owner.get(id.as_str()) == Some(&i))
            && (key == original || !occupied.contains(&key))
            && !private(label)
            && history::clean_label(label) == *label
            && shared_label(group, label, &docs)
        {
            group.name.clone_from(label);
        }
    }
}
