//! One explicit confirmation, one reservation. Agent rows come from the host
//! probe, never the request; project bindings are read under the write lock.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod bulk;
mod probe;
pub(super) use probe::probe;

// Discovery pages and manual creation retain their existing wire batch size.
// A reviewed selection may span batches within the normal request byte limit.
pub(super) const MAX_MEMBERS: usize = future_rpc::session_deletion::MAX_DELETE_SESSIONS;

#[derive(Debug)]
pub(super) struct Selection<'a> {
    generation: Option<&'a str>,
    groups: Vec<Group<'a>>,
}

#[derive(Debug)]
struct Group<'a> {
    name: &'a str,
    project: Option<(&'a str, i64)>,
    members: Vec<(&'a str, &'a str)>,
}

impl<'a> Selection<'a> {
    pub(super) fn members(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.groups.iter().flat_map(|g| g.members.iter().copied())
    }
}

fn only(value: &Value, keys: &[&str]) -> Result<()> {
    let fields = value.as_object().ok_or(INVALID)?;
    if fields.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn selection(req: &Value) -> Result<Selection<'_>> {
    let bulk = req["op"] == "addSuggestedProjects";
    let generation = (bulk || req.get("generation").is_some())
        .then(|| field(req, "generation"))
        .transpose()?;
    let inputs = if bulk {
        only(
            req,
            &[
                "op",
                "scopeId",
                "requestId",
                "nowMs",
                "generation",
                "groups",
            ],
        )?;
        req["groups"]
            .as_array()
            .filter(|g| !g.is_empty())
            .ok_or(INVALID)?
            .as_slice()
    } else {
        std::slice::from_ref(req)
    };
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut groups = Vec::with_capacity(inputs.len());
    for input in inputs {
        if bulk {
            only(input, &["name", "projectId", "projectRevision", "sessions"])?;
        }
        let name = field(input, "name")?.trim();
        if !names.insert(name.to_lowercase()) {
            return Err(CONFLICT.into());
        }
        let project = match (input.get("projectId"), input.get("projectRevision")) {
            (None, None) => None,
            (Some(_), Some(revision)) if generation.is_some() => Some((
                field(input, "projectId")?,
                revision.as_i64().ok_or(CONFLICT)?,
            )),
            _ => return Err(CONFLICT.into()),
        };
        let rows = input["sessions"]
            .as_array()
            .filter(|rows| !rows.is_empty() && (bulk || rows.len() <= MAX_MEMBERS))
            .ok_or(INVALID)?;
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            if bulk {
                only(row, &["id", "stamp"])?;
            }
            let id = field(row, "id")?;
            if !gateway::key_ok(id) || !seen.insert(id) {
                return Err(INVALID.into());
            }
            members.push((id, field(row, "stamp")?));
        }
        groups.push(Group {
            name,
            project,
            members,
        });
    }
    Ok(Selection { generation, groups })
}

// A displayed name is editable. Derive the original subject independently:
// every selected ID must occur exactly once under one stored name, regardless
// of the page it came from. Never let two renames split that subject in a request.
fn original(tx: &Transaction<'_>, group: &Group<'_>) -> Result<(String, bool)> {
    let ids = group.members.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    tx.query_row(
        "SELECT g.name, count(w.session)=count(*) FROM council_suggestion_members s
         JOIN council_suggestions g ON g.position=s.position
         LEFT JOIN council_small_workspace w ON w.session=s.session
         WHERE s.session IN (SELECT value FROM json_each(?1))
         GROUP BY g.name HAVING count(*)=?2",
        rusqlite::params![json!(ids).to_string(), ids.len() as i64],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| "COUNCIL_STALE".into())
}

fn destination(
    tx: &Transaction<'_>,
    group: &Group<'_>,
    projects: &[Value],
    request: &str,
) -> Result<String> {
    let name = group.name;
    let key = name.to_lowercase();
    let mut matching = projects.iter().filter(|p| {
        p["name"]
            .as_str()
            .is_some_and(|s| s.trim().to_lowercase() == key)
    });
    if let Some((id, revision)) = group.project {
        let project = matching.next().ok_or(CONFLICT)?;
        if matching.next().is_some()
            || project["id"] != id
            || project["revision"] != revision
            || project["paused"] != false
        {
            return Err(CONFLICT.into());
        }
        Ok(id.to_owned())
    } else {
        if matching.next().is_some() {
            return Err(CONFLICT.into());
        }
        // The ledger allocates a fresh UUID on each insert. The request ID
        // identifies the outer reservation, not any individual project.
        let saved = ledger::apply(
            tx,
            &json!({"op":"saveProject","requestId":request,"name":name,"description":"","goal":"","brief":"","paused":false}),
        )?;
        Ok(field(&saved, "entryId")?.to_owned())
    }
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value, probed: &[Value]) -> Result<Value> {
    let Selection { generation, groups } = selection(req)?;
    let bulk = req["op"] == "addSuggestedProjects";
    let request = field(req, "requestId")?;
    let duties = care::snapshot(tx)?;
    let projects = ledger::membership(tx)?;
    let projects = items(&projects, "projects")?;
    let target = discovery::matching::target(tx)?;
    let mut subjects = HashSet::new();
    // Use the policy of the reviewed generation for both single and bulk adds.
    let minimum = generation
        .map(|g| discovery::minimum(tx, g))
        .transpose()?
        .unwrap_or(1);
    let rows: HashMap<_, _> = probed
        .iter()
        .filter_map(|row| Some((row["id"].as_str()?, row)))
        .collect();
    let mut receipt = json!({"status":"saved","requestId":request});
    for group in groups {
        let append = group.project.is_some();
        if generation.is_some() {
            if target
                .as_deref()
                .is_some_and(|id| group.project.map(|p| p.0) != Some(id))
            {
                return Err(CONFLICT.into());
            }
            let (source, small_workspace) = original(tx, &group)?;
            if !append
                && (discovery::catch_all(group.name)
                    || discovery::catch_all(&source)
                    || (!small_workspace && group.members.len() < minimum))
            {
                return Err(INVALID.into());
            }
            if !subjects.insert(source.trim().to_lowercase()) {
                return Err(CONFLICT.into());
            }
        }
        let project = destination(tx, &group, projects, request)?;
        if !bulk {
            receipt["entryId"] = json!(project);
        }
        for (id, stamp) in group.members {
            let mut row = (*rows.get(id).ok_or("COUNCIL_NOT_FOUND")?).clone();
            if !matches!(
                row["status"].as_str(),
                Some("idle" | "completed" | "failed" | "running" | "waiting" | "approval")
            ) || !row["question"].is_null()
                || !row["_orbitParent"].is_null()
            {
                return Err("COUNCIL_STALE".into());
            }
            // Recompute the exact snapshot stamp, including the membership epoch.
            // A move away and back must invalidate even an otherwise idle session.
            binding::project(tx, std::slice::from_mut(&mut row))?;
            if row["submitStamp"] != stamp && row["assignStamp"] != stamp {
                return Err("COUNCIL_STALE".into());
            }
            check_duty(&duties, id)?;
            dispatch::check_confirmed(tx, id, request)?;
            ledger::apply(
                tx,
                &json!({"op":"assign","requestId":request,"sessionId":id,
                "projectId":project,"previousProjectId":null}),
            )?;
            if let Some(generation) = generation {
                discovery::check_suggestion(tx, generation, id, append.then_some(group.name))?;
            }
        }
    }
    Ok(receipt)
}
