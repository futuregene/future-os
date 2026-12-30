//! Read-only second opinion on the host's route. Only the phase, a cleaned
//! draft excerpt and labels leave the host; option positions map back to IDs.
use std::collections::HashSet;

use future_agent::rpc::council::tool_free_model;
use serde_json::{json, Value};

use super::gateway::history::{clean_label, clean_turn};
use super::{active_project, decider, field, Account, Result, STORAGE};

#[cfg(test)]
mod tests;

const MAX_OPTIONS: usize = 254;
const PROJECT: &str = "Which existing project clearly owns this request? Abstain for a new project or an uncertain match.";
const SESSION: &str =
    "Which conversation is the user clearly following up on? Abstain for new work or if unsure.";
const MODEL: &str = "Which model best fits the task and phase for a new conversation? Abstain if there is no clear preference.";

type Candidate<'a> = (&'a str, String);

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn candidate<'a>(row: &'a Value, key: &str) -> Option<Candidate<'a>> {
    let id = field(row, "id").ok()?;
    let label = clean_label(row[key].as_str()?);
    // The Agent may fall back to the session id as the title.
    (!label.is_empty() && label != id).then_some((id, label))
}

async fn pick<'a>(
    until: tokio::time::Instant,
    who: &Account,
    revision: i64,
    req: &Value,
    instruction: &str,
    candidates: Vec<Candidate<'a>>,
) -> Result<Option<&'a str>> {
    // Don't turn a partial list or an indistinguishable pair into a tie-break
    // by catalogue order. Even a single destination needs a positive vote.
    let mut seen = HashSet::new();
    if tokio::time::Instant::now() >= until
        || !(1..=MAX_OPTIONS).contains(&candidates.len())
        || candidates
            .iter()
            .any(|(_, label)| !seen.insert(label.to_lowercase()))
        || !matches!(req["phase"].as_str(), Some("plan" | "implement" | "review"))
    {
        return Ok(None);
    }
    let text: String = clean_turn(req["text"].as_str().unwrap_or_default())
        .chars()
        .take(1024)
        .collect();
    if text.is_empty() {
        return Ok(None);
    }
    let state = json!({"phase":req["phase"],"text":text});
    let (ids, options): (Vec<_>, _) = candidates.into_iter().unzip();
    let question = decider::Question {
        instruction: instruction.to_owned(),
        options,
    };
    let answer = decider::advise(until, who, revision, state, &[question]).await?;
    Ok(answer
        .into_iter()
        .next()
        .flatten()
        .and_then(|index| ids.get(index).copied()))
}

fn projects<'a>(view: &'a Value, suggestion: &Value) -> Vec<Candidate<'a>> {
    let ambiguous = suggestion["reason"] == "ambiguous";
    let alternatives: HashSet<_> = rows(&suggestion["alternatives"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let candidates: Vec<_> = rows(&view["projects"])
        .iter()
        .filter(|p| p["paused"] == false)
        .filter_map(|p| candidate(p, "name"))
        .filter(|(id, _)| !ambiguous || alternatives.contains(id))
        .take(MAX_OPTIONS + 1)
        .collect();
    // A missing, paused or unsafe name in a tie must not silently redirect it.
    if ambiguous && candidates.len() != alternatives.len() {
        return Vec::new();
    }
    candidates
}

fn read_only(req: &Value, view: &Value, project: Option<&Value>) -> bool {
    req["intent"] == "explore"
        || project.is_some_and(|p| {
            let preference = rows(&view["phasePreferences"])
                .iter()
                .find(|r| r["projectId"] == p["id"] && r["phase"] == req["phase"])
                .unwrap_or(p);
            matches!(
                preference["participation"].as_str(),
                Some("lead" | "explore")
            )
        })
}

fn sessions<'a>(view: &'a Value, project: &Value, limited: bool) -> Vec<Candidate<'a>> {
    let members: HashSet<_> = rows(&project["sessionIds"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let unsettled: HashSet<_> = rows(&view["receipts"])
        .iter()
        .filter(|r| matches!(r["status"].as_str(), Some("pending" | "unknown")))
        .filter_map(|r| r["sessionId"].as_str())
        .collect();
    rows(&view["sessions"])
        .iter()
        .filter(|s| {
            // No stamp for unbounded, interrupted or unverified runs, or for
            // choices too large to render. Status alone is not sufficient.
            matches!(s["status"].as_str(), Some("idle" | "completed"))
                && s["question"].is_null()
                && field(s, "submitStamp").is_ok()
                && (!limited || s["model"].as_str().is_some_and(tool_free_model))
        })
        .filter_map(|s| candidate(s, "title"))
        .filter(|(id, _)| members.contains(id) && !unsettled.contains(id))
        .take(MAX_OPTIONS + 1)
        .collect()
}

fn models(req: &Value, view: &Value, limited: bool) -> Vec<String> {
    let policy = &view["policy"];
    if !matches!(policy["mode"].as_str(), Some("suggest" | "auto")) {
        return Vec::new();
    }
    rows(&policy["profiles"])
        .iter()
        // As in policy::select, ordinary admission has no local attestation.
        .filter(|p| {
            p["localOnly"] == false
                && rows(&p["phases"]).contains(&req["phase"])
                && rows(&view["models"]).contains(&p["model"])
        })
        .filter_map(|p| p["model"].as_str())
        .filter(|model| !limited || tool_free_model(model))
        .map(str::to_owned)
        .collect()
}

/// Dispatch supplies its own policy-checked pool and revalidates the selection
/// at admission. Do not send provider aliases, paths or any project context.
pub(super) async fn choose_model(
    who: &Account,
    revision: i64,
    req: &Value,
    options: &[String],
) -> Result<Option<String>> {
    choose_before(decider::deadline(), who, revision, req, options).await
}

async fn choose_before(
    until: tokio::time::Instant,
    who: &Account,
    revision: i64,
    req: &Value,
    options: &[String],
) -> Result<Option<String>> {
    if req.get("sessionId").is_some()
        || req.get("model").is_some()
        || !(2..=MAX_OPTIONS).contains(&options.len())
    {
        return Ok(None);
    }
    let candidates: Vec<_> = options
        .iter()
        .filter_map(|model| {
            let (provider, name) = model.split_once('/')?;
            let label = clean_label(name);
            (!clean_label(provider).is_empty() && !provider.contains(':') && !label.is_empty())
                .then_some((model.as_str(), label))
        })
        .collect();
    if candidates.len() < 2 {
        return Ok(None);
    }
    Ok(pick(until, who, revision, req, MODEL, candidates)
        .await?
        .map(str::to_owned))
}

// One decision per explicit submission. Never let a classifier supply a
// session, a workspace, new instructions, or a grant to use tools.
pub(super) async fn automatic(
    who: &Account,
    req: &Value,
    view: &Value,
    suggestion: &mut Value,
) -> Result<()> {
    if req["automatic"] != true
        || ["references", "sessionId", "cwd", "model", "requestId"]
            .iter()
            .any(|k| req.get(k).is_some())
    {
        return Err(super::INVALID.into());
    }
    let revision = view["decider"]["revision"].as_i64().ok_or(super::SCOPE)?;
    if view["decider"]["enabled"] != true || req["deciderRevision"].as_i64() != Some(revision) {
        return Err(super::SCOPE.into());
    }
    let text = clean_turn(req["text"].as_str().unwrap_or_default());
    // Never act on an arbitrary prefix that could omit a final restriction.
    let contextual = req["intake"] == "decider";
    if text.is_empty() || (!contextual && text.chars().count() > 1024) {
        return Ok(());
    }
    let mut questions = vec![decider::Question {
        instruction: "What does the user want now? Distinguish discussion from implementation. Do not choose execution for planning, advice or a note. Abstain on mixed or unclear requests.".to_string(),
        options: ["Complete a concrete task now, within the existing permissions", "Discuss, compare or plan only; no changes", "Save an idea or note without starting work"].map(str::to_owned).into(),
    }];
    // A name mentioned in the request is evidence, not a destination. Ask
    // about all projects unless the composer is already inside one.
    if contextual && req.get("projectId").is_none() {
        *suggestion = json!({"reason":"none","alternatives":[]});
    }
    let candidates = projects(view, suggestion);
    let mut names = HashSet::new();
    if suggestion.get("projectId").is_none()
        && (1..=MAX_OPTIONS).contains(&candidates.len())
        && candidates
            .iter()
            .all(|(_, label)| names.insert(label.to_lowercase()))
    {
        let mut options: Vec<_> = candidates.iter().map(|(_, label)| label.clone()).collect();
        let instruction = if contextual {
            if options.len() == MAX_OPTIONS {
                return Ok(());
            }
            options.push("New work unrelated to existing projects".into());
            "Which project owns this request? Consider the project names and conversation titles. Choose the new project option only for clearly unrelated work. Abstain when ambiguous."
        } else {
            PROJECT
        };
        questions.push(decider::Question {
            instruction: instruction.to_owned(),
            options,
        });
    } else if contextual
        && req.get("projectId").is_none()
        && rows(&view["projects"]).iter().any(|p| p["paused"] == false)
    {
        return Ok(());
    }
    let mut state = json!({"phase":req["phase"],"text":text});
    if contextual && questions.len() == 2 {
        // Only the disclosed labels go to Decider. No memory, paths, raw
        // transcripts, replies, file names or attachment bytes.
        state["projects"] = candidates
            .iter()
            .map(|(id, name)| {
                let project = rows(&view["projects"]).iter().find(|p| p["id"] == *id);
                let titles: Vec<_> = project
                    .into_iter()
                    .flat_map(|p| rows(&p["sessionIds"]))
                    .filter_map(|sid| rows(&view["sessions"]).iter().find(|s| s["id"] == *sid))
                    .filter_map(|s| candidate(s, "title").map(|(_, label)| label))
                    .take(4)
                    .collect();
                json!({"name":name,"titles":titles})
            })
            .collect::<Vec<_>>()
            .into();
    }
    let Ok(answer) = decider::advise(decider::deadline(), who, revision, state, &questions).await
    else {
        return Ok(());
    };
    let modes = ["delegate", "explore", "idea"];
    let Some(intent) = answer[0].and_then(|index| modes.get(index)) else {
        return Ok(());
    };
    if let Some(index) = answer.get(1).copied().flatten() {
        if let Some((id, _)) = candidates.get(index) {
            suggestion["projectId"] = (*id).into();
            suggestion["alternatives"] = json!([]);
            suggestion["reason"] = "none".into();
        }
    } else if contextual && questions.len() == 2 {
        return Ok(());
    }
    suggestion["intent"] = (*intent).into();
    suggestion["decider"] = true.into();
    Ok(())
}

pub(super) async fn refine(
    who: &Account,
    revision: i64,
    req: &Value,
    view: &Value,
    suggestion: &mut Value,
) -> Result<()> {
    if req.get("sessionId").is_some()
        || suggestion.get("sessionId").is_some()
        || (req.get("projectId").is_some() && req["projectId"] != suggestion["projectId"])
    {
        return Ok(());
    }
    // Project first, then only that project's conversations. Never expose a
    // reference title or infer a destination to resolve conflicting references.
    let no_refs = req
        .get("references")
        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty));
    // A single suggestion can refine project, conversation and model. They
    // share one deadline: never stack three waits or multiple backups.
    let until = decider::deadline();
    let mut next = suggestion.clone();
    if no_refs
        && req.get("projectId").is_none()
        && next.get("projectId").is_none()
        && matches!(next["reason"].as_str(), Some("none" | "ambiguous"))
    {
        if let Some(id) = pick(
            until,
            who,
            revision,
            req,
            PROJECT,
            projects(view, suggestion),
        )
        .await?
        {
            next["projectId"] = id.into();
            next["alternatives"] = json!([]);
        }
    }
    let project = next["projectId"]
        .as_str()
        .map(|id| active_project(view, id))
        .transpose()?;
    // A model-only improvement must not hide an unresolved project conflict.
    if project.is_none() && next["reason"] == "ambiguous" {
        return Ok(());
    }
    let limited = read_only(req, view, project);
    if let Some(p) =
        project.filter(|_| no_refs && req.get("model").is_none() && req.get("cwd").is_none())
    {
        if let Some(id) = pick(
            until,
            who,
            revision,
            req,
            SESSION,
            sessions(view, p, limited),
        )
        .await?
        {
            next["sessionId"] = id.into();
            next.as_object_mut().ok_or(STORAGE)?.remove("model");
        }
    }
    if next.get("sessionId").is_none() {
        if let Some(model) =
            choose_before(until, who, revision, req, &models(req, view, limited)).await?
        {
            next["model"] = model.into();
        }
    }
    // Keep the host's reason enum. Commit only after the last consent check;
    // errors, abstentions and unchanged model choices must not claim a change.
    if next != *suggestion {
        next["decider"] = true.into();
        *suggestion = next;
    }
    Ok(())
}
