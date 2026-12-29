//! Controls are narrower than the project grant. A receipt confirms a local
//! change, never that the Agent stopped or that a subsequent turn completed.
use super::*;
use rusqlite::{params, OptionalExtension};
mod notes;
mod timeline;
pub(super) use notes::{authorize, link, tick};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))
        .map_err(storage)?;
    timeline::init(db)
}

pub(super) fn register(tx: &Transaction<'_>, work: &str, req: &Value) -> Result<()> {
    let mode = match req.get("involvement") {
        None => "delegate",
        Some(v) => v
            .as_str()
            .filter(|s| matches!(*s, "delegate" | "decisions" | "lead"))
            .ok_or(INVALID)?,
    };
    tx.execute(
        "INSERT INTO council_controls(work,mode) VALUES(?,?)",
        [work, mode],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn inherit(tx: &Transaction<'_>, work: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO council_controls(work,mode,paused)
        SELECT e.id, coalesce(c.mode,'delegate'),coalesce(c.paused,0) FROM council_entries e
        LEFT JOIN council_controls c ON c.work=e.source_id WHERE e.id=?",
        [work],
    )
    .map_err(storage)?;
    Ok(())
}

/// None blocks even assessment; true never substitutes for enrollment.
pub(super) fn permit(db: &Connection, work: &str) -> Result<Option<bool>> {
    db.query_row("SELECT CASE WHEN c.paused OR c.mode='lead' OR n.work IS NOT NULL THEN NULL ELSE c.mode='delegate' END
        FROM council_controls c LEFT JOIN council_notes n USING(work) WHERE c.work=?",[work],|row|row.get(0)).optional().map_err(storage).map(|v|v.unwrap_or(Some(true)))
}

fn event(db: &Connection, work: &str, kind: &str) -> Result<()> {
    db.execute(
        "INSERT INTO council_control_events(work,kind,at_ms) VALUES(?,?,?)",
        params![work, kind, now()],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn project(db: &Connection, view: &mut Value) -> Result<()> {
    let mut stmt=db.prepare_cached("SELECT coalesce(c.version,1), coalesce(c.mode,'delegate'), coalesce(c.paused,0),
        h.phase,t.read_only,c.stop,x.done IS 1,n.kind,n.body,n.at_ms,n.state
        FROM council_bound_runs b JOIN council_handoffs h USING(work) JOIN council_turn_limits t ON t.request=b.request
        LEFT JOIN council_controls c ON c.work=b.work LEFT JOIN council_notes n ON n.work=b.work
        LEFT JOIN council_run_checks x ON x.work=b.work AND x.run=b.run
        WHERE b.work=? AND b.session=? AND b.run=? AND b.project IS ?").map_err(storage)?;
    let active = items(view, "sessions")?
        .iter()
        .filter(|s| matches!(s["status"].as_str(), Some("running" | "approval")))
        .filter_map(|s| {
            Some((
                s["id"].as_str()?.to_owned(),
                s["runId"].as_str()?.to_owned(),
            ))
        })
        .collect::<std::collections::HashMap<_, _>>();
    view["workControl"] = true.into();
    for e in view["entries"].as_array_mut().ok_or(STORAGE)? {
        if e["kind"] != "work" {
            continue;
        }
        let (Some(id), Some(s), Some(run)) = (
            e["id"].as_str(),
            e["sessionId"].as_str(),
            e["runId"].as_str(),
        ) else {
            continue;
        };
        let data=stmt.query_row(params![id,s,run,e["projectId"].as_str()],|r|{
            let ended=r.get::<_,bool>(6)?;
            let mut out=json!({"version":r.get::<_,i64>(0)?,"mode":r.get::<_,String>(1)?,"paused":r.get::<_,bool>(2)?,"phase":r.get::<_,String>(3)?,"readOnly":r.get::<_,bool>(4)?,"active":!ended && active.get(s).is_some_and(|v| v==run)});
            if let Some(stop)=r.get::<_,Option<String>>(5)? {out["stop"]=if ended {json!("ended")}else{json!(stop)};}
            if let Some(kind)=r.get::<_,Option<String>>(7)? {out["pending"]=json!({"kind":kind,"text":r.get::<_,String>(8)?,"atMs":r.get::<_,i64>(9)?,"state":r.get::<_,String>(10)?});}
            Ok(out)
        }).optional().map_err(storage)?;
        if let Some(mut value) = data {
            value["events"] = Value::Array(timeline::events(db, id)?);
            e["control"] = value;
        }
    }
    Ok(())
}

fn check(tx: &Transaction<'_>, req: &Value) -> Result<()> {
    require_enabled(tx)?;
    let id = field(req, "id")?;
    let project = req
        .get("projectId")
        .map(|_| field(req, "projectId"))
        .transpose()?;
    let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM council_bound_runs b JOIN council_turn_limits t ON t.request=b.request
        LEFT JOIN council_controls c ON c.work=b.work
        WHERE b.work=? AND b.revision=? AND b.project IS ? AND b.session=? AND b.run=? AND coalesce(c.version,1)=?)",
        params![id,req["revision"].as_i64(),project,field(req,"sessionId")?,field(req,"runId")?,req["version"].as_i64()],|r|r.get(0)).map_err(storage)?;
    if !valid {
        return Err(CONFLICT.into());
    }
    Ok(())
}

fn apply(tx: &Transaction<'_>, req: &Value, env: Option<&str>) -> Result<(Value, bool)> {
    if let Some(existing) = ledger::reserve(tx, req)? {
        return Ok((existing, false));
    }
    check(tx, req)?;
    let work = field(req, "id")?;
    let action = field(req, "action")?;
    tx.execute(
        "INSERT OR IGNORE INTO council_controls(work) VALUES(?)",
        [work],
    )
    .map_err(storage)?;
    let (paused,stop,pending,committed)=tx.query_row("SELECT paused,stop IS NOT NULL,n.state,
        EXISTS(SELECT 1 FROM council_reviews r WHERE r.work=c.work AND r.state IN ('unknown','sent','answered'))
        OR EXISTS(SELECT 1 FROM council_entries e JOIN council_receipts a ON a.request_id=e.request_id WHERE e.source_id=c.work AND e.kind='work' AND a.status<>'rejected')
        FROM council_controls c LEFT JOIN council_notes n USING(work) WHERE c.work=?",[work],|r|Ok((r.get::<_,bool>(0)?,r.get::<_,bool>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,bool>(3)?))).map_err(storage)?;
    if (committed && action != "cancelPending")
        || matches!(pending.as_deref(), Some("sending" | "unknown"))
    {
        return Err(CONFLICT.into());
    }
    let kind = match action {
        "pause" | "resume" | "stop" => {
            if (action == "resume") != paused && action != "stop"
                || (action == "stop" && (stop || env.is_none()))
            {
                return Err(CONFLICT.into());
            }
            tx.execute("UPDATE council_controls SET paused=?1, stop=CASE WHEN ?2='stop' THEN 'requested' ELSE stop END WHERE work=?3",params![action!="resume",action,work]).map_err(storage)?;
            match action {
                "pause" => "paused",
                "resume" => "resumed",
                _ => "stop",
            }
        }
        "supplement" | "redirect" => {
            if paused || pending.is_some() || stop {
                return Err(CONFLICT.into());
            }
            notes::queue(tx, req, env.ok_or(CONFLICT)?)?;
            if action == "redirect" {
                tx.execute(
                    "UPDATE council_controls SET stop='requested' WHERE work=?",
                    [work],
                )
                .map_err(storage)?;
            }
            action
        }
        "cancelPending" => {
            if tx
                .execute(
                    "DELETE FROM council_notes WHERE work=? AND state IN ('blocked','waiting')",
                    [work],
                )
                .map_err(storage)?
                != 1
            {
                return Err(CONFLICT.into());
            }
            action
        }
        "decisions" | "lead" | "delegate" => {
            tx.execute(
                "UPDATE council_controls SET mode=? WHERE work=?",
                [action, work],
            )
            .map_err(storage)?;
            action
        }
        _ => return Err(INVALID.into()),
    };
    if pending.is_some() {
        notes::block(tx, work)?;
    }
    // Final automatic admission and this revocation serialize on the writer.
    // A revoked ticket cannot be resurrected by a subsequent hand-back.
    if permit(tx, work)? != Some(true) {
        tx.execute("UPDATE council_reviews SET state='stopped',updated=? WHERE work=? AND state IN ('checking','queued','sending','draft')",params![now(),work]).map_err(storage)?;
    }
    tx.execute(
        "UPDATE council_controls SET version=version+1 WHERE work=?",
        [work],
    )
    .map_err(storage)?;
    event(tx, work, kind)?;
    Ok((
        ledger::lookup(tx, field(req, "requestId")?)?.ok_or(STORAGE)?,
        matches!(action, "stop" | "redirect"),
    ))
}

/// Only a live Council turn may attach a user message. Its control receipt
/// acknowledges queueing; the note owns a different, future submit key.
pub(super) fn supplement(
    tx: &Transaction<'_>,
    req: &Value,
    environment: &str,
    message: &str,
) -> Result<()> {
    if req["op"] != "controlWork"
        || req["action"] != "supplement"
        || environment.is_empty()
        || ledger::lookup(tx, field(req, "requestId")?)?.is_some()
    {
        return Err(CONFLICT.into());
    }
    apply(tx, req, Some(environment))?;
    if tx.execute(
        "INSERT INTO council_chat_supplements(message,work,request)
         SELECT ?,work,request FROM council_notes WHERE work=? AND state='waiting' AND kind='supplement'",
        params![message, field(req, "id")?],
    ).map_err(storage)? != 1 {
        return Err(CONFLICT.into());
    }
    Ok(())
}

pub(super) async fn execute(who: &Account, req: Value) -> Result<Value> {
    let session = field(&req, "sessionId")?.to_owned();
    let run = field(&req, "runId")?.to_owned();
    let env = if matches!(field(&req, "action")?, "stop" | "redirect" | "supplement") {
        let input = req.clone();
        database(who, move |db| mutate(db, |tx| check(tx, &input))).await?;
        let probe = gateway::work_probe(&session, &run).await?;
        if !probe.active {
            return Err(CONFLICT.into());
        }
        Some(probe.environment)
    } else {
        None
    };
    let work = field(&req, "id")?.to_owned();
    let environment = env.clone();
    let (receipt, stop) = database(who, move |db| {
        mutate(db, |tx| apply(tx, &req, environment.as_deref()))
    })
    .await?;
    if stop {
        let result = async {
            who.check()?;
            gateway::stop_work(&session, &run, env.as_deref().ok_or(CONFLICT)?).await
        }
        .await;
        database(who, move |db| {
            mutate(db, |tx| acknowledge(tx, &work, result.is_ok()))
        })
        .await
        .map_err(|_| "COUNCIL_UNKNOWN")?;
    }
    watch::terminal_event();
    Ok(receipt)
}

fn acknowledge(tx: &Transaction<'_>, work: &str, confirmed: bool) -> Result<()> {
    if confirmed {
        tx.execute("UPDATE council_notes SET acknowledged=1 WHERE work=? AND kind='redirect' AND state='waiting'",[work]).map_err(storage)?;
    } else {
        tx.execute(
            "UPDATE council_controls SET stop='unknown',version=version+1 WHERE work=?",
            [work],
        )
        .map_err(storage)?;
        notes::block(tx, work)?;
    }
    Ok(())
}
