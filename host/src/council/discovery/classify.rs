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
const PROJECT: &str = "Choose the one existing project whose product or deliverable the user is clearly working on. Consider its name, goal, description and workstreams. A shared workspace, generic topic or passing mention alone is insufficient. Abstain if unrelated, ambiguous or uncertain.";
const PRIMARY: &str = "Choose the existing workstream of this project that best describes the user's actual work. Abstain if none is clearly supported; project membership alone is insufficient.";
const SECONDARY: &str = "Choose one additional existing workstream only for a separate, substantial aspect of the user's work not covered by the primary workstream. Normally abstain. Never choose a mere synonym or passing mention.";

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
        let mut streams = HashMap::new();
        for label in &target.workstreams {
            *streams.entry(label.trim().to_lowercase()).or_insert(0) += 1;
        }
        let workstreams = target
            .workstreams
            .iter()
            .filter_map(|raw| {
                let label = history::clean_label(raw);
                (!label.is_empty() && label == *raw && streams[&label.to_lowercase()] == 1)
                    .then_some(label)
            })
            .collect();
        safe.push(planner::Target {
            name,
            goal: history::clean_label(&target.goal),
            description: history::clean_label(&target.description),
            workstreams,
        });
    }
    safe
}

struct Session<'a> {
    id: &'a str,
    evidence: Value,
    project: Option<usize>,
    streams: Vec<usize>,
}

fn session<'a>(doc: &'a planner::Input, targets: &[planner::Target]) -> Option<Session<'a>> {
    let project = match &doc.fixed {
        Some(name) => Some(targets.iter().position(|p| p.name == *name)?),
        None => None,
    };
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
    Some(Session {
        id: &doc.id,
        evidence: json!({"workspace":workspace, "title":history::clean_label(&doc.title),
                         "userInputs":first, "latestInput":latest}),
        project,
        streams: Vec::new(),
    })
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

// Each round can have a different subset of sessions and options. Retain
// the exact positional mapping, especially when excluding a primary stream.
#[derive(Default)]
struct Round {
    sessions: Vec<Value>,
    questions: Vec<Question>,
    slots: Vec<(usize, Vec<usize>)>,
}

impl Round {
    fn add(&mut self, row: usize, mut evidence: Value, task: &str, list: &str, slots: Vec<usize>) {
        if slots.is_empty() {
            return;
        }
        let number = self.sessions.len() + 1;
        evidence["session"] = json!(number);
        self.sessions.push(evidence);
        self.questions.push(Question {
            instruction: format!(
                "For session {number} only. {task} Match the option key in {list}."
            ),
            options: slots.iter().map(|&i| handle(i)).collect(),
        });
        self.slots.push((row, slots));
    }

    async fn resolve(
        self,
        who: &Account,
        revision: i64,
        projects: &[planner::Target],
    ) -> Result<Vec<(usize, usize)>> {
        if self.questions.is_empty() {
            return Ok(vec![]);
        }
        let state = json!({"projects":numbered(projects),"sessions":self.sessions});
        let answers = decider::ask(who, revision, state, &self.questions).await?;
        let mut picks = Vec::new();
        for ((row, slots), answer) in self.slots.into_iter().zip(answers) {
            if let Some(i) = answer {
                picks.push((row, *slots.get(i).ok_or(INVALID)?));
            }
        }
        Ok(picks)
    }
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
    if docs.len() > planner::BATCH
        || targets.len() > MAX_OPTIONS
        || targets.iter().any(|p| p.workstreams.len() > MAX_OPTIONS)
    {
        return Err(INVALID.into());
    }
    let mut sessions = Vec::new();
    let mut projects = Round::default();
    for doc in docs {
        // A repeated ID could otherwise bypass a fixed membership on another row.
        if doc.id.is_empty() || docs.iter().filter(|d| d.id == doc.id).count() != 1 {
            continue;
        }
        if let Some(s) = session(doc, &targets) {
            if s.project.is_none() {
                projects.add(
                    sessions.len(),
                    s.evidence.clone(),
                    PROJECT,
                    "projects",
                    (0..targets.len()).collect(),
                );
            }
            sessions.push(s);
        }
    }
    for (row, project) in projects.resolve(who, revision, &targets).await? {
        sessions[row].project = Some(project);
    }
    for (pass, task) in [PRIMARY, SECONDARY].into_iter().enumerate() {
        let mut round = Round::default();
        for (row, s) in sessions.iter().enumerate() {
            let Some(project) = s.project else { continue };
            if s.streams.len() != pass {
                continue;
            }
            let target = &targets[project];
            let streams = &target.workstreams;
            let mut evidence = s.evidence.clone();
            evidence["project"] = json!(target.name);
            evidence["workstreams"] = numbered(streams);
            evidence["primary"] = json!(s.streams.first().map(|&i| &streams[i]));
            let slots = (0..streams.len())
                .filter(|i| !s.streams.contains(i))
                .collect();
            round.add(row, evidence, task, "this session's workstreams", slots);
        }
        for (row, stream) in round.resolve(who, revision, &[]).await? {
            sessions[row].streams.push(stream);
        }
    }
    let mut plan = planner::Plan::default();
    let mut groups = BTreeMap::<usize, Vec<String>>::new();
    for s in sessions {
        let Some(project) = s.project else { continue };
        groups.entry(project).or_default().push(s.id.to_owned());
        if !s.streams.is_empty() {
            let labels = s
                .streams
                .into_iter()
                .map(|i| targets[project].workstreams[i].clone())
                .collect();
            plan.streams.insert(s.id.to_owned(), labels);
        }
    }
    for (project, ids) in groups {
        plan.groups.push(cluster::Group {
            name: targets[project].name.clone(),
            ids,
        });
    }
    Ok(plan)
}
