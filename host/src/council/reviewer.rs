//! Review is a scoped delegation, never an approval policy. Only
//! questions from enrolled submit runs can enter it. No client may supply a
//! verdict, an automatic answer, or a learned example directly.
use super::*;
use rusqlite::{params, OptionalExtension};

mod boundary;
mod critic;
pub(super) use critic::{allowed_model, completion_text, post_chat};
mod habits;
mod insights;
#[cfg(test)]
mod tests;
mod worker;

pub(super) use worker::{authorize, tick};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Reply {
    Display,
    Execute,
}
const DAY: i64 = 86_400_000;
const STALE: &str = "COUNCIL_STALE";

pub(super) fn init(db: &Connection) -> Result<()> {
    habits::init(db)?;
    db.execute_batch(include_str!("reviewer/schema.sql"))
        .map_err(storage)
}

pub(super) fn snapshot(db: &Connection, at: i64) -> Result<Value> {
    let mut policy=db.query_row("SELECT revision,iif(mode='auto' AND revision IN (SELECT revision FROM council_review_execute),'execute',mode),
        project,model,daily_limit,learn,iif(day=?1,spent,0),
        mode<>'off' AND project='' AND revision IN (SELECT revision FROM council_review_global),
        mode<>'off' AND revision IN (SELECT revision FROM council_review_semantic)
        FROM council_review_policy",[at/DAY],|r|Ok(json!({
        "revision":r.get::<_,i64>(0)?,"mode":r.get::<_,String>(1)?,"projectId":r.get::<_,String>(2)?,
        "model":r.get::<_,String>(3)?,"dailyLimit":r.get::<_,i64>(4)?,"learn":r.get::<_,bool>(5)?,"today":r.get::<_,i64>(6)?,
        "supportsGlobal":true,"global":r.get::<_,bool>(7)?,"semantic":r.get::<_,bool>(8)?
    }))).map_err(storage)?;
    if policy["mode"] == "execute" && managed(db)? {
        policy["managed"] = true.into();
    }
    policy["examples"] = if policy["learn"] != true {
        0.into()
    } else if policy["global"] == true {
        habits::all_examples(db, at)?.into()
    } else {
        habits::examples(db, field(&policy, "projectId")?, at)?.into()
    };
    policy["shadow"] = db
        .query_row(
            "SELECT count(*),coalesce(sum(s.agreed),0) FROM council_review_shadow s
         JOIN council_reviews r ON r.id=s.review WHERE r.state='answered' AND NOT r.automatic",
            [],
            |r| Ok(json!({"compared":r.get::<_,i64>(0)?, "agreed":r.get::<_,i64>(1)?})),
        )
        .map_err(storage)?;
    policy["insights"] = insights::summary(db)?;
    let reviews = insights::recent(db)?;
    let mut view = json!({"reviewPolicy":policy,"briefReviews":reviews});
    if policy["managed"] == true {
        view["reviewFollowsMain"] = true.into();
    }
    Ok(view)
}

fn managed(db: &Connection) -> Result<bool> {
    let (revision, marked): (i64, bool) = db
        .query_row(
            "SELECT revision, revision IN (SELECT revision FROM council_review_managed)
         FROM council_review_policy",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    Ok(marked || (revision == 2 && ledger::initial_automation(db)?))
}

// An empty setting means the Agent default, not the first usable sibling.
// The actual native/CLI target is resolved again before spending a slot.
pub(super) fn select<'a>(models: &'a [String], configured: &str, default: &str) -> Option<&'a str> {
    let name = if configured.is_empty() {
        default
    } else {
        configured
    };
    if !gateway::key_ok(name)
        || !name
            .split_once('/')
            .is_some_and(|(p, id)| !p.is_empty() && !id.is_empty())
    {
        return None;
    }
    if name.starts_with("future/")
        && (!critic::allowed_model(name)
            || name
                .to_ascii_lowercase()
                .split(['/', '-', '.', '_'])
                .any(|p| {
                    matches!(
                        p,
                        "image"
                            | "embed"
                            | "embedding"
                            | "voice"
                            | "audio"
                            | "tts"
                            | "rerank"
                            | "video"
                    )
                }))
    {
        return None;
    }
    models.iter().find(|m| *m == name).map(String::as_str)
}

pub(super) async fn catalogue() -> Option<(Vec<String>, String)> {
    let (models, default) = tokio::time::timeout(
        Duration::from_secs(6),
        crate::agent_bridge::models::models_with_default(),
    )
    .await
    .ok()?
    .ok()?;
    Some((models.into_iter().map(|m| m.reference()).collect(), default))
}

// Old clients only offered a Future reviewer on first start. Never infer
// consent to use a different service from a legacy activation request.
pub(super) async fn pick_default() -> Option<String> {
    let (models, default) = catalogue().await?;
    select(&models, "", &default)
        .filter(|m| m.starts_with("future/"))
        .map(str::to_owned)
}

pub(super) fn stop_managed(tx: &Transaction<'_>) -> Result<()> {
    if managed(tx)? {
        tx.execute("UPDATE council_reviews SET state='stopped' WHERE state IN ('checking','queued','draft','sending')",[]).map_err(storage)?;
    }
    Ok(())
}

pub(super) fn activate(tx: &Transaction<'_>, model: &str) -> Result<()> {
    let revision: i64 = tx
        .query_row("SELECT revision FROM council_review_policy", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    configure(
        tx,
        &json!({"revision":revision,"mode":"execute","model":model,"dailyLimit":5,
        "global":true,"projectId":"","learn":false}),
        true,
    )?;
    tx.execute(
        "INSERT INTO council_review_managed VALUES(?)",
        [revision + 1],
    )
    .map_err(storage)?;
    Ok(())
}

fn configure(tx: &Transaction<'_>, req: &Value, automatic: bool) -> Result<()> {
    let revision = req["revision"].as_i64().ok_or(INVALID)?;
    let mode = field(req, "mode")?;
    let limit = req["dailyLimit"]
        .as_i64()
        .filter(|n| (1..=30).contains(n))
        .ok_or(INVALID)?;
    let learn = mode != "off" && req["learn"].as_bool().ok_or(INVALID)?;
    let semantic = match req.get("semantic") {
        None => false,
        Some(v) => v.as_bool().ok_or(INVALID)? && mode != "off",
    };
    let global = match req.get("global") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) if req["projectId"] == "" => true,
        _ => return Err(INVALID.into()),
    };
    let (project, model) = match mode {
        "off" => ("", ""),
        "draft" | "auto" | "execute" => {
            let pid = if global {
                ""
            } else {
                let pid = field(req, "projectId")?;
                active_project(&ledger::membership(tx)?, pid)?;
                pid
            };
            // An offline activation may enroll work, but cannot request a
            // review until the worker resolves a real, eligible model.
            let model = req["model"].as_str().ok_or(INVALID)?;
            if !(critic::allowed_model(model) || (automatic && model.is_empty())) {
                return Err(INVALID.into());
            }
            (pid, model)
        }
        _ => return Err(INVALID.into()),
    };
    let execute = mode == "execute";
    let mode = if execute { "auto" } else { mode };
    if tx.execute("UPDATE council_review_policy SET revision=revision+1,mode=?1,project=?2,model=?3,daily_limit=?4,learn=?5 WHERE revision=?6",params![mode,project,model,limit,learn,revision]).map_err(storage)?!=1 {return Err(CONFLICT.into());}
    if global && mode != "off" {
        tx.execute(
            "INSERT INTO council_review_global VALUES(?)",
            [revision + 1],
        )
        .map_err(storage)?;
    }
    if execute {
        tx.execute(
            "INSERT INTO council_review_execute VALUES(?)",
            [revision + 1],
        )
        .map_err(storage)?;
    }
    if semantic {
        tx.execute(
            "INSERT INTO council_review_semantic VALUES(?)",
            [revision + 1],
        )
        .map_err(storage)?;
    }
    if !learn {
        habits::clear(tx)?;
    }
    Ok(())
}

fn feedback(tx: &Transaction<'_>, req: &Value, at: i64) -> Result<()> {
    let id = field(req, "id")?;
    let vote = field(req, "feedback")?;
    if !matches!(vote, "good" | "bad") {
        return Err(INVALID.into());
    }
    let (project,session,question,category,selected,state,can_learn):(String,String,String,Option<String>,Option<String>,String,bool)=tx.query_row(
        "SELECT e.project,e.session,r.question,r.category,r.selected,r.state,
                EXISTS(SELECT 1 FROM council_review_scope p WHERE p.project=e.project AND p.revision=e.revision AND p.learn)
         FROM council_reviews r JOIN council_review_enrolled e USING(work)
         WHERE r.id=? AND r.state IN ('sent','answered') AND r.feedback IS NULL",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional().map_err(storage)?.ok_or(CONFLICT)?;
    tx.execute(
        "UPDATE council_reviews SET feedback=?,updated=? WHERE id=?",
        params![vote, at, id],
    )
    .map_err(storage)?;
    // Disagreeing with the model never deletes the user's own answer. A new
    // authorization is needed to resume delegation after a negative verdict.
    match (vote, state.as_str(), category, selected) {
        ("bad", _, _, _) => {
            if state == "sent" {
                habits::forget(tx, &project, &question)?;
            }
            // Revoke every queued answer under the same policy, not just
            // this project. Carry over only the scope, never execution.
            let changed = tx.query_row(
                "UPDATE council_review_policy SET mode='draft', revision=revision+1
                 WHERE mode='auto' AND (project=? OR (project='' AND revision IN (SELECT revision FROM council_review_global)))
                 RETURNING project='',revision", [project], |r| Ok((r.get::<_,bool>(0)?,r.get::<_,i64>(1)?)),
            ).optional().map_err(storage)?;
            if let Some((true, revision)) = changed {
                tx.execute("INSERT INTO council_review_global VALUES(?)", [revision])
                    .map_err(storage)?;
            }
        }
        ("good", "sent", Some(kind), Some(choice)) if can_learn => {
            habits::record(tx, &project, &session, &question, &kind, &choice, at)?;
        }
        _ => (),
    }
    Ok(())
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let at = req["nowMs"].as_i64().ok_or(INVALID)?;
    match field(req,"op")? {
        "setReviewPolicy"=>configure(tx,req,false)?,
        "reviewFeedback"=>feedback(tx,req,at)?,
        "reviewPreference"=>insights::preference(tx,req,at)?,
        "stopReview"=>{
            if tx.execute("UPDATE council_reviews SET state='stopped',updated=? WHERE id=? AND state IN ('checking','draft','queued')",params![at,field(req,"id")?]).map_err(storage)?!=1 {return Err(CONFLICT.into());}
        },
        _=>return Err(INVALID.into()),
    }
    Ok(json!({"requestId":req["requestId"],"status":"saved"}))
}

fn scope(db: &Connection, pid: &str) -> Result<Option<(bool, bool)>> {
    db.query_row(
        "SELECT is_global,execution FROM council_review_scope WHERE project=?",
        [pid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(storage)
}

// The initial instruction is enrolled in the same transaction that checks
// dispatch authority. A later opt-in can never reach back to an old thread.
pub(super) fn enroll(
    tx: &Transaction<'_>,
    work: &str,
    pid: &str,
    sid: &str,
    req: &Value,
    environment: Option<&str>,
) -> Result<()> {
    let Some((global, execution)) = scope(tx, pid)? else {
        return Ok(());
    };
    let state = ledger::membership(tx)?;
    let p = active_project(&state, pid)?;
    let phase = field(req, "phase")?;
    let pref = attention::preference(tx, pid, phase)?;
    let participation = pref.as_deref().unwrap_or(field(p, "participation")?);
    if req["involvement"] == "lead"
        || (global && (matches!(participation, "lead" | "explore") || req["intent"] == "explore"))
    {
        return Ok(());
    }
    let delegated = req["intent"] == "delegate" && participation == "delegate";
    let grant = environment.filter(|_| {
        execution && delegated && req["accept"].as_str().is_some_and(|s| !s.trim().is_empty())
    });
    if execution && grant.is_none() {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO council_review_enrolled(work,project,session,revision,delegated)
       SELECT ?1,project,?2,revision,?3 FROM council_review_scope WHERE project=?4",
        params![work, sid, delegated, pid],
    )
    .map_err(storage)?;
    if let Some(proof) = grant {
        tx.execute(
            "INSERT INTO council_review_grants VALUES(?,?)",
            params![work, proof],
        )
        .map_err(storage)?;
    }
    Ok(())
}

/// Carry explicit ask-first limits into the original handoff, before a model
/// could silently choose a default. Only emit fixed labels, never vote counts,
/// previous answers, raw categories, or inferred preferences. This is guidance;
/// the final dispatch veto in worker::authorize remains mandatory.
pub(super) fn reserved_decisions(db: &Connection, pid: &str, message: &mut String) -> Result<()> {
    let mut stmt = db
        .prepare_cached("SELECT category FROM council_review_ask WHERE project=? ORDER BY category")
        .map_err(storage)?;
    let mut rows = stmt.query([pid]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let category = row.get::<_, String>(0).map_err(storage)?;
        let subject = match category.as_str() {
            "format" => "local draft format",
            "layout" => "report layout",
            "length" => "report length",
            "order" => "test versus implementation order",
            "prototype" => "local prototype layout",
            _ => return Err(STORAGE.into()),
        };
        message.push_str("\nAsk the user before deciding on ");
        message.push_str(subject);
        message.push_str(" if relevant and not already specified.");
    }
    Ok(())
}

pub(super) fn guidance(db: &Connection, pid: &str) -> Result<String> {
    let Some((_, execute)) = scope(db, pid)? else {
        return Ok(String::new());
    };
    let mut text = boundary::guidance().to_owned();
    if execute {
        text.push_str(boundary::execution_guidance());
    }
    Ok(text)
}

pub(super) fn template(raw: &str) -> Option<&'static str> {
    boundary::template(raw)
}

// Store only a candidate vote, from the exact Agent-validated raw question.
// Promote it only when the matching receipt is definitively accepted.
pub(super) fn manual(
    tx: &Transaction<'_>,
    req: &Value,
    run: &str,
    kind: Option<&str>,
) -> Result<()> {
    let session = field(req, "sessionId")?;
    let question = field(req, "questionId")?;
    let request = field(req, "requestId")?;
    let choice = req["selectedIds"]
        .as_array()
        .filter(|ids| ids.len() == 1 && req["text"] == "")
        .and_then(|ids| ids[0].as_str());
    if let Some(choice) = choice {
        // Capture order in the same transaction as manual takeover. A late
        // recommendation cannot score itself against a choice already made.
        tx.execute("INSERT INTO council_review_shadow(review,agreed)
            SELECT r.id,r.selected=?1 FROM council_reviews r JOIN council_review_enrolled e USING(work)
            JOIN council_review_scope p ON p.project=e.project AND p.revision=e.revision
            JOIN council_bound_runs b ON b.work=e.work AND b.project=e.project AND b.session=e.session
            WHERE r.question=?2 AND b.run=?3 AND b.session=?4 AND b.status='accepted'
              AND r.state IN ('draft','queued') AND r.selected IS NOT NULL AND NOT r.automatic",
            params![choice,question,run,session]).map_err(storage)?;
        if let Some(kind) = kind {
            tx.execute("INSERT INTO council_review_votes SELECT ?1,b.work,?2,?3,?4
                FROM council_bound_runs b JOIN council_review_enrolled e USING(work)
                JOIN council_review_scope p ON p.project=e.project AND p.revision=e.revision AND p.learn
                WHERE b.run=?5 AND b.session=?6",params![request,question,kind,choice,run,session]).map_err(storage)?;
        }
    }
    tx.execute("UPDATE council_reviews SET request=?,state='unknown',updated=? WHERE question=? AND state IN ('checking','draft','queued','manual')",params![request,now(),question]).map_err(storage)?;
    Ok(())
}

pub(super) fn settle(tx: &Transaction<'_>, receipt: &Value) -> Result<()> {
    let status = field(receipt, "status")?;
    if !matches!(status, "accepted" | "rejected") {
        return Ok(());
    }
    let key = field(receipt, "requestId")?;
    tx.execute("UPDATE council_reviews SET state=CASE WHEN ?1='rejected' THEN 'failed'
        WHEN automatic=1 THEN 'sent' ELSE 'answered' END,updated=?3 WHERE request=?2 AND state='unknown'",params![status,key,now()]).map_err(storage)?;
    if status == "accepted" {
        let vote=tx.query_row("SELECT e.project,e.session,v.question,v.category,v.selected FROM council_review_votes v
            JOIN council_review_enrolled e USING(work) JOIN council_review_scope p ON p.revision=e.revision AND p.learn AND p.project=e.project
            WHERE v.request=?",[key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?))).optional().map_err(storage)?;
        if let Some((p, s, q, k, c)) = vote {
            habits::record(tx, &p, &s, &q, &k, &c, now())?;
        }
    } else {
        tx.execute(
            "DELETE FROM council_review_shadow WHERE review IN
            (SELECT id FROM council_reviews WHERE request=? AND state='failed')",
            [key],
        )
        .map_err(storage)?;
    }
    tx.execute("DELETE FROM council_review_votes WHERE request=?", [key])
        .map_err(storage)?;
    Ok(())
}

async fn guard(who: &Account, ticket: &str) -> Result<()> {
    let id = ticket.to_owned();
    let lead = discovery::database(who, move |db| {
        if !managed(db)? {
            return Ok(None);
        }
        let selected: String = db
            .query_row(
                "SELECT model FROM council_reviews WHERE id=? AND state='checking'",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
            .ok_or(STALE)?;
        Ok(Some((selected, chat::settings(db)?.0)))
    })
    .await?;
    if let Some((selected, configured)) = lead {
        if configured.is_empty() {
            if gateway::default_model().await? != selected {
                return Err(STALE.into());
            }
        } else if selected != configured {
            return Err(STALE.into());
        } else {
            gateway::review_model(&selected).await?;
        }
    }
    // Keep the authority check last: a local change (including A -> B -> A)
    // can stop this ticket while we are waiting on the Agent catalogue.
    let id = ticket.to_owned();
    let scope = who.scope.clone();
    discovery::database(who, move |db| {
        worker::valid(db, &id, "checking", &scope).map(|_| ())
    })
    .await
}
