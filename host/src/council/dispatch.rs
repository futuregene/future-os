//! Durable admission precedes all Agent I/O. The only operation on recovery
//! is lookup: an inconclusive reply never authorizes a second run.
use super::*;
use rusqlite::OptionalExtension;
use std::path::PathBuf;

mod publisher;
#[cfg(test)]
mod tests;

struct Plan {
    receipt: Value,
    session: Option<String>,
    project: Option<String>,
    model: Option<String>,
    policy_revision: i64,
    automatic: Option<reviewer::Reply>,
    read_only: bool,
    project_rev: Option<i64>,
    new_workspace: Option<PathBuf>,
    forwarded_from: Option<String>,
    handoff: Option<Box<chat::Handoff>>,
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

#[cfg(test)]
fn begin(tx: &Transaction<'_>, req: &Value, available: &[String]) -> Result<Admission> {
    admit_request(tx, req, available, None, false)
}

pub(super) fn check_confirmed(db: &Connection, session: &str, request: &str) -> Result<()> {
    let unconfirmed: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_receipts
             WHERE session_id=? AND request_id<>? AND operation IN ('submit','answer')
             AND status IN ('pending','unknown'))",
            [session, request],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if unconfirmed {
        return Err(CONFLICT.into());
    }
    Ok(())
}

fn read_only(db: &Connection, req: &Value, project: Option<&str>, state: &Value) -> Result<bool> {
    if req["op"] == "answer" {
        // The Agent may have already produced a card while the original host
        // acknowledgement is still missing. Never infer that this is a plain
        // chat turn. Refuse without consuming a claim, including on recheck.
        check_confirmed(db, field(req, "sessionId")?, field(req, "requestId")?)?;
    }
    if req["intent"] == "explore" || (req["op"] == "submit" && req["involvement"] == "lead") {
        return Ok(true);
    }
    let prior = if req["op"] == "answer" {
        // A choice carries no client-supplied phase. A reply is not implicit
        // permission to turn an exploratory conversation into implementation.
        db.query_row(
            "SELECT t.phase,t.read_only FROM council_turn_limits t
             JOIN council_receipts r ON r.request_id=t.request
             WHERE r.session_id=? AND r.status='accepted' ORDER BY t.rowid DESC LIMIT 1",
            [field(req, "sessionId")?],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(storage)?
    } else {
        None
    };
    if prior.as_ref().is_some_and(|(_, limited)| *limited) {
        return Ok(true);
    }
    let Some(pid) = project else { return Ok(false) };
    let p = active_project(state, pid)?;
    let phase = if req["op"] == "answer" {
        prior.as_ref().map(|(phase, _)| phase.as_str())
    } else {
        req["phase"].as_str()
    };
    let preference = phase
        .map(|s| attention::preference(db, pid, s))
        .transpose()?
        .flatten();
    Ok(matches!(
        preference.as_deref().unwrap_or(field(p, "participation")?),
        "lead" | "explore"
    ))
}

fn admit_request(
    tx: &Transaction<'_>,
    req: &Value,
    available: &[String],
    default: Option<&str>,
    standalone: bool,
) -> Result<Admission> {
    require_enabled(tx)?;
    if let Some(receipt) = ledger::reserve(tx, req)? {
        return Ok(Admission::Existing(receipt));
    }
    binding::check(tx, req)?;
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
    if let Some(source) = chat::quote_project(tx, req)? {
        if project.as_deref().is_some_and(|pid| pid != source) {
            return Err(SCOPE.into());
        }
        project = Some(source);
    }
    let state = ledger::membership(tx)?;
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
        let from_global = !standalone && project.is_none() && session.is_none();
        if from_global {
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
        chat::references(tx, req, project.as_deref())?;
        let mut resolved = req.clone();
        if let Some(pid) = &project {
            resolved["projectId"] = json!(pid);
        }
        if session.is_none() {
            model = policy::select(tx, &resolved, available)?;
            if model.is_none() {
                // The implicit default must pass exactly the same constraints
                // as an explicit choice, before any workspace/session I/O.
                resolved["model"] = default.ok_or("COUNCIL_MODEL_UNAVAILABLE")?.into();
                model = policy::select(tx, &resolved, available)?;
            }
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
        chat::remember(tx, req, entry)?;
        if from_global {
            tx.execute(
                "INSERT INTO council_chat_global_work(work) VALUES(?)",
                [entry],
            )
            .map_err(storage)?;
        }
        watch::handoff(tx, entry, field(req, "phase")?, now())?;
        control::register(tx, entry, req)?;
        if let Some(pid) = project.as_deref() {
            context(tx, pid, req, entry)?;
        }
    }
    let read_only = read_only(tx, req, project.as_deref(), &ledger::membership(tx)?)?;
    let policy_revision = policy::revision(tx)?;
    ledger::settle(tx, &receipt)?;
    Ok(Admission::New(Plan {
        policy_revision,
        automatic: None,
        read_only,
        receipt,
        session,
        project,
        model,
        project_rev,
        new_workspace,
        forwarded_from: None,
        handoff: None,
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
    let state = ledger::membership(db)?;
    let p = active_project(&state, pid)?;
    let preference = attention::preference(db, pid, phase)?;
    let original = preference.as_deref().unwrap_or(field(p, "participation")?);
    let involvement = match req["involvement"].as_str() {
        Some("lead") => "lead",
        Some("decisions") if original == "delegate" => "decisions",
        _ => original,
    };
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

// An outcome brief is part of the original dispatch, not another planning,
// reviewing or grading call. Keep it independent of the optional paid reviewer.
const OUTCOME: &str = "\nLead with the result the user can use, not a process log. Make the first line consistent with the actual deliverable; check key figures against it. If incomplete, put the blocker and needed input first. Give the actual output or where to find it, meaningful evidence and any unresolved limitation. For a blocking choice, use a final futureos-choice fence with 2–6 option rows and unique [a-z0-9-] IDs of 1–24 characters, never underscores. Do not turn a permission request into a choice. Never claim a check, delivery or acceptance that did not happen. No new authority is granted.";
const AUTONOMY: &str = "\nResolve routine, reversible details within the user's goal, existing permissions and budget. Use available evidence or a safe check to settle uncertainty; fix and recheck in scope when useful. Do not seek sign-off for implementation details or settled choices. Respect decisions the user reserved. Ask only for a genuinely blocking choice, a consequential change or required authorization; explain the trade-off and recommend a path. Never infer consent from silence.";
const REPORT: &str = "\nFor a report without a requested file format, put the whole deliverable in one fenced ```html block at the end of your final reply: a single self-contained HTML page with a descriptive <title>, inline styles and no external files or network requests. Keep the prose before it to one short line. A plain conversational answer needs no block. Honor the requested format instead of substituting HTML.";

fn prepare(tx: &Transaction<'_>, plan: &Plan, sid: &str, req: &Value) -> Result<String> {
    require_enabled(tx)?;
    if let Some(origin) = &plan.handoff {
        origin.recheck(tx, req)?;
    }
    let mut message = req["text"].as_str().ok_or(INVALID)?.to_owned();
    let state = ledger::membership(tx)?;
    if policy::revision(tx)? != plan.policy_revision
        || read_only(tx, req, plan.project.as_deref(), &state)? != plan.read_only
    {
        return Err(CONFLICT.into());
    }
    binding::check(tx, req)?;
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
            message.push_str(&learning::guidance(tx, pid, field(req, "phase")?)?);
            message.push_str(&reviewer::guidance(tx, pid)?);
        }
    } else if items(&state, "projects")?
        .iter()
        .any(|p| in_project(p, sid).unwrap_or(false))
    {
        return Err(SCOPE.into());
    }
    if req["op"] == "submit" {
        message.push_str(&routing::references(tx, req, plan.project.as_deref())?);
        message.push_str(&chat::references(tx, req, plan.project.as_deref())?);
        if let Some(origin) = &plan.handoff {
            origin.append_review(&mut message);
        }
        if !plan.read_only {
            message.push_str(AUTONOMY);
            if let Some(pid) = plan.project.as_deref() {
                reviewer::reserved_decisions(tx, pid, &mut message)?;
            }
        }
        message.push_str(OUTCOME);
        if req["intent"] != "explore" {
            if plan.project.is_none() && req.get("sessionId").is_none() {
                message.push_str("\nOne-time delivery. Finish the requested outcome in this run, not a project or ongoing service. For research or a digest, include sources, relevant dates, coverage and limitations in the page. Check the result against the original request. Put a descriptive title in <title>. Start with one short plain sentence without links, paths, markup or identifiers; keep details inside the page. Do not produce a success report on failure.");
            }
            message.push_str(REPORT);
            if !plan.read_only {
                publisher::guide(tx, &mut message);
            }
        }
        if req["phase"] == "plan" || req["intent"] == "explore" {
            message.push_str("\nFor a single-choice comparison with known fixed and per-unit amounts only, you may place a fenced futureos-estimate JSON block directly before the final futureos-choice. Use {\"version\":1,\"source\":\"quote reference\",\"quantity\":\"copies\",\"unit\":\"cents\",\"levels\":[10,50],\"rows\":[{\"id\":\"a\",\"fixed\":100,\"each\":5},{\"id\":\"b\",\"fixed\":200,\"each\":2}]}. Use actual data, never the example; one row per option, integers only. Keep the choice self-contained without the calculator.");
        }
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
    if inserted != 1 && parent_run.starts_with("council_") {
        // A plain conversation can have multiple answered questions without
        // acquiring a work contract. Only that exact recorded case may skip it.
        let standalone:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM council_receipts WHERE session_id=? AND run_id=? AND status='accepted' AND operation='answer' AND entry_id IS NULL)",[sid,parent_run],|row|row.get(0)).map_err(storage)?;
        if !standalone {
            return Err(CONFLICT.into());
        }
    }
    if inserted == 1 {
        tx.execute("INSERT INTO council_handoffs(work,phase,created_ms)
            SELECT ?1,h.phase,?2 FROM council_handoffs h JOIN council_entries e ON e.source_id=h.work WHERE e.id=?1",
            rusqlite::params![id,at]).map_err(storage)?;
        control::inherit(tx, &id)?;
        editions::inherit(tx, &id)?;
        ledger::settle(
            tx,
            &json!({"requestId":key,"status":"pending","entryId":id,"sessionId":sid}),
        )?;
    }
    Ok(())
}

async fn send(
    who: &Account,
    req: &Value,
    mut plan: Plan,
    files: attachments::Batch,
) -> Result<String> {
    let sid = if let Some(sid) = &plan.session {
        sid.clone()
    } else {
        let path = plan.new_workspace.as_deref().ok_or(SCOPE)?;
        let raw = path.to_str().ok_or(SCOPE)?;
        who.check()?;
        if req["cwd"].as_str().unwrap_or_default().is_empty() {
            std::fs::create_dir_all(path).map_err(|_| STORAGE)?;
        } else if plan.handoff.is_some() && workspace(req)? != path {
            // Selection can await an adviser after admission. Never create
            // a session in a workspace removed or redirected meanwhile.
            return Err(SCOPE.into());
        }
        let title = if let Some(proposed) = plan.handoff.as_ref().and_then(|h| h.title()) {
            // Presentation only: never include the coordinator's title in the
            // instruction, acceptance criteria, or model selection input.
            proposed.to_owned()
        } else {
            req["text"]
                .as_str()
                .ok_or(INVALID)?
                .trim()
                .lines()
                .next()
                .ok_or(INVALID)?
                .chars()
                .take(64)
                .collect::<String>()
        };
        gateway::create(raw, &title, plan.model.as_deref(), plan.read_only).await?
    };
    let target = sid.clone();
    let input = req.clone();
    let (message, plan, decoded, stamp) = database(who, move |db| {
        mutate(db, |tx| {
            let message = prepare(tx, &plan, &target, &input)?;
            if plan.session.is_none() {
                // Only assigning a project increments its revision.
                if let Some(pid) = plan.project.as_deref() {
                    plan.project_rev =
                        active_project(&ledger::membership(tx)?, pid)?["revision"].as_i64();
                }
                plan.session = Some(target);
            }
            Ok((
                message,
                plan,
                binding::check(tx, &input)?,
                binding::submit_stamp(tx, &input)?,
            ))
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
        (req["op"] == "answer").then_some(&decoded),
        stamp.as_deref(),
        plan.read_only || plan.automatic==Some(reviewer::Reply::Display),
        move |(parent,template,environment,choice)| async move {
            database(who, move |db| {
                mutate(db, |tx| {
                    let session = plan.session.as_deref().ok_or(SCOPE)?;
                    if prepare(tx, &plan, session, &input)? != expected {
                        return Err(CONFLICT.into());
                    }
                    binding::submit_stamp(tx, &input)?;
                    binding::history(tx, session, plan.project.as_deref())?;
                    if let Some(work)=plan.forwarded_from.as_deref(){
                        control::authorize(tx,work,field(&input,"requestId")?)?;
                    } else if input["op"] == "submit" {
                        if let Some(project) = &plan.project {
                            let work=field(&plan.receipt,"entryId")?;
                            learning::link(tx, work, project, field(&input, "phase")?)?;
                            reviewer::enroll(tx,work,project,session,&input,environment.as_deref())?;
                        }
                    }
                    let key = field(&input,"requestId")?;
                    if let Some(run) = parent {
                        if let Some(reply)=plan.automatic {
                            reviewer::authorize(tx,&input,&run,template,reply,environment.as_deref())?;
                        } else {
                            reviewer::manual(tx,&input,&run,template)?;
                        }
                        let no_tools=plan.read_only || plan.automatic==Some(reviewer::Reply::Display);
                        let previous=tx.query_row("SELECT t.phase,t.read_only FROM council_receipts r JOIN council_turn_limits t ON r.request_id=t.request WHERE r.session_id=? AND r.run_id=? AND r.status='accepted'",rusqlite::params![session,run],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional().map_err(storage)?;
                        if let Some((phase,limited))=previous {
                            let preference = plan.project.as_deref().map(|pid|attention::preference(tx,pid,&phase)).transpose()?.flatten();
                            if !plan.read_only && (limited || matches!(preference.as_deref(),Some("lead"|"explore"))) {return Err(CONFLICT.into());}
                            tx.execute("INSERT INTO council_turn_limits(request,phase,read_only) VALUES(?,?,?)",rusqlite::params![key,phase,no_tools]).map_err(storage)?;
                        } else if run.starts_with("council_") {
                            return Err(CONFLICT.into());
                        } else {
                            tx.execute("INSERT INTO council_turn_limits(request,phase,read_only) VALUES(?,'review',?)",rusqlite::params![key,no_tools]).map_err(storage)?;
                        }
                        continuation(tx, &input, &run)?;
                        if plan.automatic.is_none() {
                            chat::record_choice(tx, key, choice.as_ref().ok_or(INVALID)?)?;
                        }
                    } else {
                        tx.execute("INSERT INTO council_turn_limits(request,phase,read_only) VALUES(?,?,?)",rusqlite::params![key,field(&input,"phase")?,plan.read_only]).map_err(storage)?;
                    }
                    Ok(())
                })
            })
            .await?;
            who.check()?;
            Ok(files)
        },
    )
    .await
}

pub(super) async fn execute(who: &Account, req: Value) -> Result<Value> {
    execute_inner(who, req, None, None, None).await
}

pub(super) async fn from_chat(who: &Account, handoff: chat::Handoff) -> Result<Value> {
    execute_inner(who, handoff.request()?, None, None, Some(handoff)).await
}

// Only the monitor can request an automatic answer. A wire field,
// even one carrying the same name, must never change the provenance.
pub(super) async fn automatic(who: &Account, req: Value, reply: reviewer::Reply) -> Result<Value> {
    execute_inner(who, req, Some(reply), None, None).await
}

pub(super) async fn forward(who: &Account, req: Value, work: String) -> Result<Value> {
    execute_inner(who, req, None, Some(work), None).await
}

async fn execute_inner(
    who: &Account,
    req: Value,
    automatic: Option<reviewer::Reply>,
    forwarded_from: Option<String>,
    handoff: Option<chat::Handoff>,
) -> Result<Value> {
    let id = field(&req, "requestId")?.to_owned();
    if req.get("attachments").is_some()
        && (req["op"] != "submit" || automatic.is_some() || forwarded_from.is_some())
    {
        return Err(INVALID.into());
    }
    let files = attachments::prepare(who, &req).await?;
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
    let default =
        if req["op"] == "submit" && req.get("sessionId").is_none() && req.get("model").is_none() {
            gateway::default_model().await.ok()
        } else {
            None
        };
    let pool = models.clone();
    let (admission, mut req) = database(who, move |db| {
        mutate(db, |tx| {
            let mut input = req;
            if let Some(origin) = &handoff {
                origin.resolve(tx, &mut input)?;
            }
            binding::submit_stamp(tx, &input)?;
            let mut admission = admit_request(
                tx,
                &input,
                &models,
                default.as_deref(),
                handoff.as_ref().is_some_and(chat::Handoff::standalone),
            )?;
            if let Some(origin) = handoff {
                let Admission::New(plan) = &mut admission else {
                    return Err(CONFLICT.into());
                };
                origin.link(tx, field(&input, "requestId")?)?;
                plan.handoff = Some(Box::new(origin));
            }
            if let Admission::New(plan) = &mut admission {
                if let Some(work) = forwarded_from {
                    control::link(tx, &work, field(&input, "requestId")?)?;
                    plan.forwarded_from = Some(work);
                }
            }
            Ok((admission, input))
        })
    })
    .await?;
    let mut plan = match admission {
        Admission::Existing(receipt) => return Ok(receipt),
        Admission::New(plan) => plan,
    };
    // The ledger fingerprint includes the original selection, but the route
    // adviser and prompt text builder have no need for names or paths.
    req.as_object_mut().ok_or(INVALID)?.remove("attachments");
    plan.automatic = automatic;
    // The reservation above deduplicates simultaneous submissions before any
    // paid selection. Never reroute an explicit model, a reply or a continuation.
    let result = async {
        if plan.session.is_none() && req.get("model").is_none() {
            select_for_new_session(who, &req, &mut plan, pool).await?;
        }
        send(who, &req, plan, files).await
    }
    .await;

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
            reviewer::settle(tx, &receipt)?;
            Ok(receipt)
        })
    })
    .await
}

// An unavailable adviser falls back to the user's configured automatic order.
// A stale policy or revoked consent, however, invalidates the pending choice.
async fn select_for_new_session(
    who: &Account,
    req: &Value,
    plan: &mut Plan,
    pool: Vec<String>,
) -> Result<()> {
    let phase = field(req, "phase")?.to_owned();
    let read_only = plan.read_only;
    let expected = plan.policy_revision;
    let Some((revision, options)) = database(who, move |db| {
        let Some(revision) = consent(db)? else {
            return Ok(None);
        };
        if policy::revision(db)? != expected {
            return Err(CONFLICT.into());
        }
        let options = policy::automatic(db, &phase, &pool, read_only)?;
        Ok((options.len() > 1).then_some((revision, options)))
    })
    .await?
    else {
        return Ok(());
    };
    let choice = advisor::choose_model(who, revision, req, &options)
        .await
        .ok()
        .flatten();
    database(who, move |db| recheck_choice(db, revision, expected)).await?;
    if let Some(choice) = choice.filter(|m| options.contains(m)) {
        plan.model = Some(choice);
    }
    Ok(())
}

fn recheck_choice(db: &Connection, revision: i64, expected: i64) -> Result<()> {
    if consent(db)? != Some(revision) || policy::revision(db)? != expected {
        return Err(CONFLICT.into());
    }
    Ok(())
}
