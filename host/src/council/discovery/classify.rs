//! Closed-set filing. The caller supplies an eligible catalog and rechecks
//! membership, protection and catalog versions before committing a proposal.
//! The only handles the model sees are request-local positions, never IDs.
use super::super::decider::{self, Question};
use super::{cluster, history, planner, Account, Result, INVALID};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
mod tests;

const MAX_OPTIONS: usize = 254;
const PROJECT: &str = "Choose the one existing project whose product or deliverable the user is clearly working on. Consider its name, goal and description. A shared workspace, generic topic or passing mention alone is insufficient. Abstain if unrelated, ambiguous or uncertain.";

// Do not let filtering resolve a collision in favor of one spelling. Match
// the organizer's product aliases as well as the ledger's case folding.
fn catalog(targets: &[planner::Target]) -> Vec<planner::Target> {
    let key = |s: &str| cluster::product_key(&s.trim().to_lowercase());
    let mut counts = HashMap::new();
    for target in targets {
        *counts.entry(key(&target.name)).or_insert(0) += 1;
    }
    let mut safe = Vec::new();
    for target in targets {
        let name = history::clean_label(&target.name);
        if name.is_empty() || name != target.name || counts[&key(&name)] != 1 {
            continue;
        }
        safe.push(planner::Target {
            name,
            goal: history::clean_label(&target.goal),
            description: history::clean_label(&target.description),
        });
    }
    safe
}

fn evidence(doc: &planner::Input) -> Option<Value> {
    // The history reader already excludes non-user material. Reapply its
    // credential filter before truncating, not on a possibly split secret.
    let excerpt = |s: &String| history::clean_turn(s).chars().take(240).collect::<String>();
    let first: Vec<_> = doc
        .turns
        .iter()
        .take(2)
        .map(excerpt)
        .filter(|s| !s.is_empty())
        .collect();
    let latest = (doc.incremental && doc.turns.len() > 2)
        .then(|| excerpt(doc.turns.last().unwrap()))
        .filter(|s| !s.is_empty());
    if first.is_empty() && latest.is_none() {
        return None;
    }
    let workspace = doc
        .workspace
        .as_deref()
        .map(history::clean_label)
        .filter(|s| !s.is_empty());
    Some(
        json!({"workspace":workspace, "title":history::clean_label(&doc.title),
                         "userInputs":first, "latestInput":latest}),
    )
}

fn handle(slot: usize) -> String {
    format!("#{}", slot + 1)
}

fn numbered(items: &[impl serde::Serialize]) -> Value {
    Value::Object(
        items
            .iter()
            .enumerate()
            .map(|(i, item)| (handle(i), json!(item)))
            .collect(),
    )
}

pub(super) async fn classify(
    who: &Account,
    revision: i64,
    docs: &[planner::Input],
    targets: &[planner::Target],
) -> Result<planner::Plan> {
    if docs.is_empty() || targets.is_empty() {
        return Ok(planner::Plan::default());
    }
    let targets = catalog(targets);
    // Never silently drop the tail and select from a partial catalog.
    if docs.len() > planner::BATCH || targets.len() > MAX_OPTIONS {
        return Err(INVALID.into());
    }
    let mut plan = planner::Plan::default();
    if targets.is_empty() {
        return Ok(plan);
    }
    let mut sessions = Vec::new();
    let mut ids = Vec::new();
    let mut questions = Vec::new();
    for doc in docs {
        // Never map the same ID to multiple answers.
        if doc.id.is_empty() || docs.iter().filter(|d| d.id == doc.id).count() != 1 {
            continue;
        }
        let Some(mut row) = evidence(doc) else {
            continue;
        };
        let number = sessions.len() + 1;
        row["session"] = json!(number);
        sessions.push(row);
        ids.push(&doc.id);
        questions.push(Question {
            instruction: format!(
                "For session {number} only. {PROJECT} Match the option key in projects."
            ),
            options: (0..targets.len()).map(handle).collect(),
        });
    }
    if questions.is_empty() {
        return Ok(plan);
    }
    let state = json!({"projects":numbered(&targets),"sessions":sessions});
    let answers = decider::ask(who, revision, state, &questions).await?;
    let mut groups = BTreeMap::<usize, Vec<String>>::new();
    for (id, answer) in ids.into_iter().zip(answers) {
        if let Some(project) = answer {
            groups.entry(project).or_default().push(id.clone());
        }
    }
    for (project, ids) in groups {
        plan.groups.push(cluster::Group {
            name: targets.get(project).ok_or(INVALID)?.name.clone(),
            ids,
        });
    }
    Ok(plan)
}
