//! Exactly one pending note per handoff. A fresh proof of the original run's
//! terminal tail is required before turning it into a normal Council submit.
//! After the final claim only receipt reconciliation is allowed, never retry.
use super::*;
#[cfg(test)]
mod tests;
const LIFETIME: i64 = 24 * 60 * 60 * 1000;
fn stamp(db: &Connection, session: &str, raw: &str) -> Result<String> {
    let mut rows = [json!({"id":session,"submitStamp":raw})];
    binding::project(db, &mut rows)?;
    Ok(field(&rows[0], "submitStamp")?.to_owned())
}

pub(super) fn queue(tx: &Transaction<'_>, req: &Value, env: &str) -> Result<()> {
    let text = req["text"]
        .as_str()
        .filter(|t| !t.trim().is_empty() && !t.contains('\0') && t.len() <= 8192)
        .ok_or(INVALID)?;
    let session = field(req, "sessionId")?;
    let work = field(req, "id")?;
    binding::history(tx, session, req["projectId"].as_str())?;
    dispatch::check_confirmed(tx, session, field(req, "requestId")?)?;
    if tx.execute("INSERT INTO council_notes(work,request,kind,body,at_ms,state,environment,binding,project_rev,policy_rev)
        SELECT work,?1,?2,?3,?4,'waiting',?5,?6,project_revision,?7 FROM council_bound_runs
        WHERE work=?8 AND status='accepted' AND NOT EXISTS(SELECT 1 FROM council_run_checks WHERE work=?8 AND done=1)",
        params![uuid::Uuid::new_v4().to_string(),field(req,"action")?,text,now(),env,stamp(tx,session,"scope")?,policy::revision(tx)?,work]).map_err(storage)?!=1{return Err(CONFLICT.into());}
    Ok(())
}

pub(super) fn block(tx: &Transaction<'_>, work: &str) -> Result<()> {
    if tx
        .execute(
            "UPDATE council_notes SET state='blocked' WHERE work=? AND state='waiting'",
            [work],
        )
        .map_err(storage)?
        == 1
    {
        event(tx, work, "blocked")?;
    }
    Ok(())
}

fn validate(db: &Connection, work: &str, key: &str) -> Result<()> {
    require_enabled(db)?;
    let (scope,session)=db.query_row("SELECT n.binding,b.session FROM council_notes n JOIN council_bound_runs b USING(work)
        JOIN council_controls c USING(work) WHERE n.work=?1 AND n.request=?2 AND n.state='waiting' AND NOT c.paused AND (n.kind='supplement' OR n.acknowledged=1)
        AND n.at_ms BETWEEN ?3 AND ?4 AND n.project_rev IS b.project_revision AND n.policy_rev=?5
        AND b.status IN ('accepted','failed') AND b.run<>'' AND NOT EXISTS(SELECT 1 FROM council_outcomes o WHERE o.work_id=n.work)",
        params![work,key,now()-LIFETIME,now(),policy::revision(db)?],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional().map_err(storage)?.ok_or(CONFLICT)?;
    if scope != stamp(db, &session, "scope")? {
        return Err(SCOPE.into());
    }
    dispatch::check_confirmed(db, &session, key)
}

/// Link in the same transaction that creates the forwarded work. A manual
/// note or a forgotten chat has no surviving pointer; never recreate it.
pub(in crate::council) fn link(tx: &Transaction<'_>, work: &str, key: &str) -> Result<()> {
    validate(tx, work, key)?;
    tx.execute(
        "INSERT INTO council_chat_delegations(message,request)
         SELECT message,request FROM council_chat_supplements WHERE work=? AND request=?",
        params![work, key],
    )
    .map_err(storage)?;
    Ok(())
}

/// Only the internal dispatch plan carries this origin. No wire field can
/// claim a note, bypass the ordinary ledger, or opt the next run into review.
pub(in crate::council) fn authorize(tx: &Transaction<'_>, work: &str, key: &str) -> Result<()> {
    validate(tx, work, key)?;
    tx.execute(
        "UPDATE council_notes SET state='sending',checked=? WHERE work=?",
        params![now(), work],
    )
    .map_err(storage)?;
    Ok(())
}

fn reconcile(tx: &Transaction<'_>, work: &str, key: &str, at: i64) -> Result<()> {
    let state = tx
        .query_row(
            "SELECT state,checked FROM council_notes WHERE work=? AND request=?",
            [work, key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    let Some((state, checked)) = state else {
        return Ok(());
    };
    let receipt = ledger::lookup(tx, key)?.unwrap_or_default();
    match receipt["status"].as_str() {
        Some("accepted") => {
            tx.execute("DELETE FROM council_notes WHERE work=?", [work])
                .map_err(storage)?;
            tx.execute(
                "UPDATE council_controls SET version=version+1 WHERE work=?",
                [work],
            )
            .map_err(storage)?;
            event(tx, work, "forwarded")
        }
        Some("rejected") => {
            tx.execute(
                "UPDATE council_notes SET state='blocked' WHERE work=?",
                [work],
            )
            .map_err(storage)?;
            event(tx, work, "blocked")
        }
        _ if state == "sending" && (receipt["status"] == "unknown" || checked < at - 120_000) => {
            tx.execute(
                "UPDATE council_notes SET state='unknown' WHERE work=?",
                [work],
            )
            .map_err(storage)?;
            event(tx, work, "unknown")
        }
        _ => Ok(()),
    }
}

struct Job {
    work: String,
    key: String,
    session: String,
    run: String,
}
fn due(tx: &Transaction<'_>, at: i64) -> Result<Vec<Job>> {
    require_enabled(tx)?;
    let mut stmt=tx.prepare_cached("SELECT n.work,n.request,e.session_id,e.run_id,n.state FROM council_notes n JOIN council_entries e ON e.id=n.work
        WHERE n.state IN ('waiting','sending','unknown') AND n.checked<=?1 AND (n.kind<>'redirect' OR n.acknowledged OR n.at_ms<?1-120000) ORDER BY n.checked,n.at_ms LIMIT 8").map_err(storage)?;
    let rows = stmt
        .query_map([at - 5000], |r| {
            Ok((
                Job {
                    work: r.get(0)?,
                    key: r.get(1)?,
                    session: r.get(2)?,
                    run: r.get(3)?,
                },
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let mut jobs = Vec::new();
    for (job, state) in rows {
        let Job { work, key, .. } = &job;
        if state != "waiting" || ledger::lookup(tx, key)?.is_some() {
            reconcile(tx, work, key, at)?;
        } else if validate(tx, work, key).is_err() {
            block(tx, work)?;
        } else {
            jobs.push(job);
            continue;
        }
        tx.execute(
            "UPDATE council_notes SET checked=? WHERE request=? AND state<>'sending'",
            params![at, key],
        )
        .map_err(storage)?;
    }
    for j in &jobs {
        tx.execute(
            "UPDATE council_notes SET checked=? WHERE request=?",
            params![at, j.key],
        )
        .map_err(storage)?;
    }
    Ok(jobs)
}

fn prepare(tx: &Transaction<'_>, job: &Job, probe: &gateway::WorkProbe) -> Result<Option<Value>> {
    let Job {
        session,
        run,
        key,
        work,
    } = job;
    if ledger::lookup(tx, key)?.is_some() {
        return Ok(None);
    }
    let row=tx.query_row("SELECT n.body,b.project,t.phase,t.read_only,e.acceptance,c.mode,n.environment
        FROM council_notes n JOIN council_bound_runs b USING(work) JOIN council_turn_limits t ON t.request=b.request
        JOIN council_entries e ON e.id=b.work JOIN council_controls c ON c.work=b.work
        WHERE n.work=? AND n.request=? AND b.session=? AND b.run=? AND n.state='waiting'",params![work,key,session,run],|r|{
        let project=r.get::<_,Option<String>>(1)?;
        let mode=r.get::<_,String>(5)?;
        let mut req=json!({"op":"submit","requestId":key,"nowMs":now(),"text":r.get::<_,String>(0)?,"sessionId":session,
            "phase":r.get::<_,String>(2)?,"intent":if r.get::<_,bool>(3)? {"explore"}else{"delegate"},"accept":r.get::<_,String>(4)?,"involvement":mode});
        if let Some(pid)=project {req["projectId"]=pid.into();}
        Ok((req,r.get::<_,String>(6)?))
    }).optional().map_err(storage)?;
    let Some((mut req, environment)) = row else {
        return Ok(None);
    };
    if probe.environment != environment
        || validate(tx, work, key).is_err()
        || (!probe.active && (!probe.ended || probe.stamp.is_none()))
    {
        block(tx, work)?;
        return Ok(None);
    }
    if probe.active {
        return Ok(None);
    }
    req["sessionStamp"] = stamp(tx, session, probe.stamp.as_deref().ok_or(CONFLICT)?)?.into();
    Ok(Some(req))
}

fn unavailable(tx: &Transaction<'_>, work: &str, key: &str) -> Result<()> {
    // A late failure cannot invalidate a second note after cancellation.
    let pending:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM council_notes WHERE work=? AND request=? AND state='waiting')",[work,key],|r|r.get(0)).map_err(storage)?;
    if pending && ledger::lookup(tx, key)?.is_none() {
        block(tx, work)?;
    }
    Ok(())
}

async fn deliver(who: &Account, job: Job) -> Result<()> {
    let probe = match gateway::work_probe(&job.session, &job.run).await {
        Ok(probe) => probe,
        Err(reason) if matches!(reason.as_str(), "COUNCIL_NOT_FOUND" | "COUNCIL_STALE") => {
            return database(who, move |db| {
                mutate(db, |tx| unavailable(tx, &job.work, &job.key))
            })
            .await;
        }
        Err(reason) => return Err(reason),
    };
    let work = job.work.clone();
    let key = job.key.clone();
    let req = database(who, move |db| mutate(db, |tx| prepare(tx, &job, &probe))).await?;
    if let Some(req) = req {
        let result = Box::pin(dispatch::forward(who, req, work.clone())).await;
        database(who, move |db| {
            mutate(db, |tx| {
                unavailable(tx, &work, &key)?;
                reconcile(tx, &work, &key, now())
            })
        })
        .await?;
        result?;
    }
    Ok(())
}

pub(in crate::council) async fn tick(who: &Account) -> Result<()> {
    use futures::{stream, StreamExt};
    let jobs = database(who, |db| mutate(db, |tx| due(tx, now()))).await?;
    stream::iter(jobs)
        .for_each_concurrent(4, |job| async move {
            if deliver(who, job).await.is_err() {
                tracing::warn!(event = "council", "Work update needs reconciliation");
            }
        })
        .await;
    Ok(())
}
