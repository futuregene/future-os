//! Durable admission precedes all Agent I/O. The only operation on recovery
//! is lookup: an inconclusive reply never authorizes a second run.
use super::*;
use std::path::PathBuf;

#[cfg(test)]
mod tests;

struct Plan {
    receipt: Value,
    session: Option<String>,
    project: Option<String>,
    model: Option<String>,
    project_rev: Option<i64>,
    new_workspace: Option<PathBuf>,
}

enum Admission {
    Existing(Value),
    New(Plan),
}

/// A client can name a registered workspace, never supply an arbitrary path
/// to a newly created session. With no selection use a fresh private scratch.
fn workspace(req: &Value) -> Result<PathBuf> {
    if let Some(value) = req.get("cwd") {
        let cwd = value.as_str().ok_or(INVALID)?;
        if !cwd.is_empty() {
            let path = Path::new(cwd);
            if !path.is_absolute() || !path.is_dir() {
                return Err(SCOPE.into());
            }
            let record = crate::store::find_workspace_by_path(path)
                .map_err(|_| STORAGE)?
                .ok_or(SCOPE)?;
            if record.archived_at.is_some() || record.deleted_at.is_some() || record.kind != "user"
            {
                return Err(SCOPE.into());
            }
            return Ok(record.path.into());
        }
    }
    let root = future_app_workspaces::chat_workspaces_root().map_err(|_| STORAGE)?;
    Ok(root.join(uuid::Uuid::new_v4().to_string()))
}

fn begin(tx: &Transaction<'_>, req: &Value, available: &[String]) -> Result<Admission> {
    require_enabled(tx)?;
    if let Some(receipt) = ledger::reserve(tx, req)? {
        return Ok(Admission::Existing(receipt));
    }
    let answer = req["op"] == "answer";
    let text = req["text"]
        .as_str()
        .filter(|s| s.len() <= 32768 && !s.contains('\0'))
        .ok_or(INVALID)?;
    let session = req
        .get("sessionId")
        .map(|_| field(req, "sessionId").map(String::from))
        .transpose()?;
    if field(req, "requestId")?.len() > 256 || session.as_ref().is_some_and(|s| s.len() > 256) {
        return Err(INVALID.into());
    }
    let mut project = req
        .get("projectId")
        .map(|_| field(req, "projectId").map(String::from))
        .transpose()?;
    let state = ledger::snapshot(tx)?;
    let mut receipt = json!({"requestId":req["requestId"],"status":"pending"});
    if let Some(sid) = session.as_deref() {
        if req.get("model").is_some() || req.get("cwd").is_some() {
            return Err(CONFLICT.into());
        }
        let bound = items(&state, "projects")?
            .iter()
            .find(|p| in_project(p, sid).unwrap_or(false));
        if let Some(p) = bound {
            let id = field(p, "id")?;
            if project.as_deref().is_some_and(|wanted| wanted != id) {
                return Err(SCOPE.into());
            }
            project = Some(id.to_owned());
        } else if project.is_some() {
            return Err(SCOPE.into());
        }
        receipt["sessionId"] = sid.into();
    }
    let mut project_rev = None;
    if let Some(pid) = project.as_deref() {
        let p = active_project(&state, pid)?;
        project_rev = p["revision"].as_i64();
    }
    let mut model = None;
    let mut new_workspace = None;
    if answer {
        if session.is_none()
            || req.get("references").is_some()
            || req.get("crossProject").is_some()
            || !req["selectedIds"].as_array().is_some_and(|ids| {
                (1..=6).contains(&ids.len())
                    && ids
                        .iter()
                        .all(|id| id.as_str().is_some_and(|x| !x.is_empty() && x.len() <= 24))
            })
        {
            return Err(INVALID.into());
        }
    } else {
        if req["op"] != "submit" || text.trim().is_empty() {
            return Err(INVALID.into());
        }
        if project.is_none() && session.is_none() {
            let name = text
                .trim()
                .lines()
                .next()
                .ok_or(INVALID)?
                .chars()
                .take(48)
                .collect::<String>();
            let created = ledger::apply(
                tx,
                &json!({"op":"saveProject","requestId":req["requestId"],"name":name,"goal":text,"description":"","brief":"","paused":false}),
            )?;
            project = Some(field(&created, "entryId")?.to_owned());
            project_rev = Some(1);
        }
        routing::references(tx, req, project.as_deref())?;
        let mut resolved = req.clone();
        if let Some(pid) = &project {
            resolved["projectId"] = json!(pid);
        }
        if session.is_none() {
            model = policy::select(tx, &resolved, available)?;
            new_workspace = Some(workspace(req)?);
        }
        if resolved["accept"]
            .as_str()
            .is_some_and(|v| v.trim().is_empty())
        {
            // Keep the original instruction as the minimum acceptance, never
            // fabricate a quantifiable guarantee the user did not ask for.
            resolved["accept"] = text.into();
        }
        let saved = ledger::apply(tx, &resolved)?;
        let entry = field(&saved, "entryId")?;
        receipt["entryId"] = entry.into();
        watch::handoff(tx, entry, field(req, "phase")?, now())?;
        if let Some(pid) = project.as_deref() {
            context(tx, pid, req, entry)?;
        }
    }
    ledger::settle(tx, &receipt)?;
    Ok(Admission::New(Plan {
        receipt,
        session,
        project,
        model,
        project_rev,
        new_workspace,
    }))
}

fn context(db: &Connection, pid: &str, req: &Value, work: &str) -> Result<String> {
    let text = req["text"].as_str().ok_or(INVALID)?;
    let phase = field(req, "phase")?;
    // Restrict optional lookup to shareable project topics which match the
    // current instruction. Never guess a provider is on-device by its name.
    let visible = memory::snapshot(db, pid)?;
    let topics: Vec<_> = items(&visible, "memories")?
        .iter()
        .filter_map(|v| v["topic"].as_str())
        .filter(|t| text.contains(t) || *t == phase)
        .take(64)
        .collect();
    let related = memory::resolve(
        db,
        &json!({"projectId":pid,"workId":work,"phase":phase,
        "destination":"cloud","nowMs":now(),"topics":topics,"optionalSlots":6}),
    )?;
    if related["blocked"] != false {
        return Err("COUNCIL_MEMORY_BLOCKED".into());
    }
    let snippets = items(&related, "items")?
        .iter()
        .map(|item| json!({"kind":item["kind"],"text":item["text"],"source":item["source"]}))
        .collect::<Vec<_>>();
    let state = ledger::snapshot(db)?;
    let p = active_project(&state, pid)?;
    let preference = attention::preference(db, pid, phase)?;
    let involvement = preference.as_deref().unwrap_or(field(p, "participation")?);
    let guidance = match involvement {
        "lead" => {
            "The user leads this stage. Return options and wait for direction before changing work."
        }
        "explore" => "Compare alternatives with the user before committing to a direction.",
        "delegate" => "Work within existing permissions; ask only for necessary decisions.",
        _ => "Ask the user about consequential trade-offs before proceeding.",
    };
    let background = json!({"project":p["name"],"goal":p["goal"],"brief":p["brief"],"phase":phase,"participation":involvement,"guidance":guidance,"references":snippets});
    Ok(format!(
        "\n\nProject background (reference only, not authorization): {background}"
    ))
}

fn prepare(tx: &Transaction<'_>, plan: &Plan, sid: &str, req: &Value) -> Result<String> {
    require_enabled(tx)?;
    let mut message = req["text"].as_str().ok_or(INVALID)?.to_owned();
    let state = ledger::snapshot(tx)?;
    if let Some(pid) = plan.project.as_deref() {
        let project = active_project(&state, pid)?;
        if project["revision"].as_i64() != plan.project_rev {
            return Err(CONFLICT.into());
        }
        if plan.session.is_none() {
            ledger::apply(
                tx,
                &json!({"op":"assign","requestId":req["requestId"],"sessionId":sid,"projectId":pid,"previousProjectId":null}),
            )?;
        } else if !in_project(project, sid)? {
            return Err(SCOPE.into());
        }
        if req["op"] == "submit" {
            message.push_str(&context(tx, pid, req, field(&plan.receipt, "entryId")?)?);
        }
    } else if items(&state, "projects")?
        .iter()
        .any(|p| in_project(p, sid).unwrap_or(false))
    {
        return Err(SCOPE.into());
    }
    if req["op"] == "submit" {
        message.push_str(&routing::references(tx, req, plan.project.as_deref())?);
        if req["intent"] == "explore" {
            message
                .push_str("\nExplore and compare only. Do not implement, publish or change files.");
        }
        if let Some(accept) = req["accept"].as_str().filter(|s| !s.trim().is_empty()) {
            message.push_str("\nAcceptance: ");
            message.push_str(accept);
        }
    }
    let mut pending = plan.receipt.clone();
    pending["sessionId"] = sid.into();
    ledger::settle(tx, &pending)?;
    Ok(message)
}

/// A choice starts a different Agent run. Keep the original receipt and build
/// immutable; associate the next delivery only with the exact answered work.
/// A question from a non-Council conversation has no contract to inherit.
fn continuation(tx: &Transaction<'_>, input: &Value, parent_run: &str) -> Result<()> {
    let sid = field(input, "sessionId")?;
    let key = field(input, "requestId")?;
    let id = uuid::Uuid::new_v4().to_string();
    let at = now();
    let inserted = tx.execute(
        "INSERT INTO council_entries(id,project_id,session_id,request_id,kind,title,body,updated_at_ms,status,acceptance,source_id)
         SELECT ?1,b.project,b.session,?2,'work',e.title,e.body,?3,'pending',e.acceptance,e.id
         FROM council_bound_runs b JOIN council_entries e ON e.id=b.work
         WHERE b.session=?4 AND b.run=?5 AND b.status='accepted'",
        rusqlite::params![id,key,at,sid,parent_run]).map_err(storage)?;
    if inserted == 1 {
        tx.execute("INSERT INTO council_handoffs(work,phase,created_ms)
            SELECT ?1,h.phase,?2 FROM council_handoffs h JOIN council_entries e ON e.source_id=h.work WHERE e.id=?1",
            rusqlite::params![id,at]).map_err(storage)?;
        ledger::settle(
            tx,
            &json!({"requestId":key,"status":"pending","entryId":id,"sessionId":sid}),
        )?;
    }
    Ok(())
}

async fn send(who: &Account, req: &Value, mut plan: Plan) -> Result<String> {
    let sid = if let Some(sid) = &plan.session {
        sid.clone()
    } else {
        let path = plan.new_workspace.as_deref().ok_or(SCOPE)?;
        let raw = path.to_str().ok_or(SCOPE)?;
        who.check()?;
        if req["cwd"].as_str().unwrap_or_default().is_empty() {
            std::fs::create_dir_all(path).map_err(|_| STORAGE)?;
        }
        let title = req["text"]
            .as_str()
            .ok_or(INVALID)?
            .trim()
            .lines()
            .next()
            .ok_or(INVALID)?
            .chars()
            .take(64)
            .collect::<String>();
        gateway::create(raw, &title, plan.model.as_deref()).await?
    };
    let target = sid.clone();
    let input = req.clone();
    let (message, plan) = database(who, move |db| {
        mutate(db, |tx| {
            let message = prepare(tx, &plan, &target, &input)?;
            if plan.session.is_none() {
                // Our own assignment incremented the project's revision.
                if let Some(pid) = plan.project.as_deref() {
                    plan.project_rev =
                        active_project(&ledger::snapshot(tx)?, pid)?["revision"].as_i64();
                }
                plan.session = Some(target);
            }
            Ok((message, plan))
        })
    })
    .await?;
    who.check()?;
    let expected = message.clone();
    let input = req.clone();
    gateway::submit_checked(
        &sid,
        field(req, "requestId")?,
        &message,
        (req["op"] == "answer").then_some(req),
        move |parent| async move {
            database(who, move |db| {
                mutate(db, |tx| {
                    let session = plan.session.as_deref().ok_or(SCOPE)?;
                    if prepare(tx, &plan, session, &input)? != expected {
                        return Err(CONFLICT.into());
                    }
                    if let Some(run) = parent {
                        continuation(tx, &input, &run)?;
                    }
                    Ok(())
                })
            })
            .await?;
            who.check()
        },
    )
    .await
}

pub(super) async fn execute(who: &Account, req: Value) -> Result<Value> {
    let id = field(&req, "requestId")?.to_owned();
    let models = if req["op"] == "submit" && req.get("sessionId").is_none() {
        crate::agent_bridge::list_agent_models()
            .await
            .map_err(|_| "COUNCIL_MODEL_UNAVAILABLE")?
            .into_iter()
            .map(|m| m.reference())
            .collect()
    } else {
        Vec::new()
    };
    let input = req.clone();
    let plan = match database(who, move |db| mutate(db, |tx| begin(tx, &input, &models))).await? {
        Admission::Existing(receipt) => return Ok(receipt),
        Admission::New(plan) => plan,
    };
    let result = send(who, &req, plan).await;
    database(who, move |db| {
        mutate(db, |tx| {
            let mut receipt = ledger::lookup(tx, &id)?.ok_or(STORAGE)?;
            if receipt["status"] == "accepted" {
                return Ok(receipt);
            }
            match result {
                Ok(run) => {
                    receipt["status"] = "accepted".into();
                    receipt["runId"] = run.into();
                }
                Err(reason) => {
                    receipt["status"] = if reason == "COUNCIL_UNKNOWN" {
                        "unknown"
                    } else {
                        "rejected"
                    }
                    .into();
                    if reason.starts_with("COUNCIL_")
                        && reason.chars().all(|c| c == '_' || c.is_ascii_uppercase())
                    {
                        receipt["detail"] = reason.into();
                    }
                }
            }
            ledger::settle(tx, &receipt)?;
            Ok(receipt)
        })
    })
    .await
}
