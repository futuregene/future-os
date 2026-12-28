//! A direction is a recurring area of work in one project, not a bag of
//! keywords collected independently from each session or each transport page.
use super::*;
use std::collections::BTreeMap;

const LIMIT: usize = 5;

fn valid(name: &str) -> bool {
    let n = name.chars().count();
    (3..=36).contains(&n)
        && !name.chars().any(char::is_control)
        && history::clean_label(name) == name
        && cluster::review_label(name)
        && !global::private(name)
        && !name.starts_with(['我', '你', '他', '有', '什', '否', '先'])
        && ![
            "总管转达",
            "尾部原文",
            "读凭据",
            "发评论",
            "收起",
            "有没有",
            "请检查",
        ]
        .iter()
        .any(|part| name.contains(part))
}

// Only an existing subject can be inferred locally from a single new chat.
// Do not create unbounded new keywords on the first organizer tick after a scan.
pub(super) fn known(doc: &cluster::Document, project: &str, names: &[String]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let candidates = cluster::local_streams(doc, project);
    names
        .iter()
        .filter(|name| {
            candidates
                .iter()
                .any(|t| cluster::product_key(t) == cluster::product_key(name))
        })
        .cloned()
        .collect()
}

// Lexical candidates and old keywords have no semantic explanation. A lone
// token such as a tool name or branch is not enough to describe an activity.
pub(super) fn compact(plan: &mut planner::Plan) {
    for labels in plan.streams.values_mut() {
        labels.retain(|name| !name.is_ascii() || name.contains([' ', '-']));
    }
    rank(plan);
}

fn rank(plan: &mut planner::Plan) {
    for group in &plan.groups {
        let project = cluster::product_key(&group.name);
        let mut support = BTreeMap::<String, (String, HashSet<&String>)>::new();
        for id in &group.ids {
            for label in plan.streams.remove(id).unwrap_or_default() {
                let key = cluster::product_key(&label);
                if key.is_empty()
                    || project.contains(&key)
                    || key.contains(&project)
                    || !valid(&label)
                {
                    continue;
                }
                let (name, ids) = support
                    .entry(key)
                    .or_insert_with(|| (label.clone(), HashSet::new()));
                if label < *name {
                    *name = label;
                }
                ids.insert(id);
            }
        }
        let mut ranked = support
            .into_values()
            .filter(|(_, ids)| ids.len() >= 2)
            .collect::<Vec<_>>();
        ranked.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
        for (label, ids) in ranked.into_iter().take(LIMIT) {
            for id in ids {
                plan.streams
                    .entry(id.clone())
                    .or_default()
                    .push(label.clone());
            }
        }
    }
}

// Invalid optional directions never destroy a valid assignment. In particular
// the label cannot borrow evidence from a deferred chat or a different product.
pub(super) fn attach(
    plan: &mut planner::Plan,
    raw: Value,
    assignments: &HashMap<usize, usize>,
    docs: &[&planner::Input],
) {
    for value in raw.as_array().into_iter().flatten() {
        let Ok((label, members)) = serde_json::from_value::<(String, Vec<usize>)>(value.clone())
        else {
            continue;
        };
        if !valid(&label) {
            continue;
        }
        let Some(&owner) = members.first().and_then(|n| assignments.get(n)) else {
            continue;
        };
        if owner == 0 || !members.iter().all(|n| assignments.get(n) == Some(&owner)) {
            continue;
        }
        for n in members {
            plan.streams
                .entry(docs[n - 1].id.clone())
                .or_default()
                .push(label.clone());
        }
    }
    rank(plan);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_summary_across_pages_not_a_union_of_session_keywords() {
        let ids: Vec<_> = (0..71).map(|i| i.to_string()).collect();
        let mut plan = planner::Plan {
            groups: vec![cluster::Group {
                name: "FutureOS".into(),
                ids: ids.clone(),
            }],
            streams: HashMap::new(),
        };
        for id in &ids {
            let mut tags = vec![
                "dev",
                "Codex",
                "收起",
                "时候",
                "有无",
                "发评论",
                "读凭据",
                "什么没有办法",
                "你实施",
                "总管转达",
                "Future OS",
                "移动端体验",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
            tags.push(format!("孤立主题{id}"));
            if id == "0" {
                tags.push("Remote UI".into());
            }
            if id == "70" {
                tags.push("remote-ui".into());
            }
            plan.streams.insert(id.clone(), tags);
        }
        compact(&mut plan);
        assert_eq!(plan.streams["13"], ["移动端体验"]);
        assert_eq!(plan.streams["0"], ["移动端体验", "Remote UI"]);
        assert_eq!(plan.streams["70"], plan.streams["0"]);
    }
}
