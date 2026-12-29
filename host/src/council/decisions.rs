//! The account-level opt-in is independent of skills, agent approvals and the
//! local planner. Every request, including subsequent direction lookups, must
//! have a fresh reservation. Nothing in a prompt can change these limits.
use super::*;
use rusqlite::params;

#[cfg(test)]
mod tests;

const MAX_QUESTIONS: i64 = 6000;
const MAX_CALLS: i64 = 384;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_decider(
            id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL,
            revision INTEGER NOT NULL, day INTEGER NOT NULL,
            calls INTEGER NOT NULL, questions INTEGER NOT NULL);
        INSERT OR IGNORE INTO council_decider VALUES(1,0,1,0,0,0);
        CREATE TRIGGER IF NOT EXISTS council_decider_off AFTER UPDATE OF enabled ON council_settings
            WHEN NEW.enabled=0 BEGIN
              UPDATE council_decider SET enabled=0, revision=revision+1;
            END;
        CREATE TRIGGER IF NOT EXISTS council_decider_fence AFTER UPDATE OF revision ON council_decider
            BEGIN
              UPDATE council_organizer SET token='';
              UPDATE council_discovery SET state='error' WHERE state='running';
            END;
        CREATE TRIGGER IF NOT EXISTS council_reconsider_new AFTER INSERT ON council_projects
            BEGIN UPDATE council_organizer_seen SET version='' WHERE version<>''; END;
        CREATE TRIGGER IF NOT EXISTS council_reconsider_edit AFTER UPDATE OF name,goal,description,paused ON council_projects
            BEGIN UPDATE council_organizer_seen SET version='' WHERE version<>''; END;",
    ).map_err(storage)
}

fn settings(db: &Connection) -> Result<(bool, i64)> {
    db.query_row(
        "SELECT enabled, revision FROM council_decider WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .map_err(storage)
}

pub(super) fn snapshot(db: &Connection) -> Result<Value> {
    let (enabled, revision) = settings(db)?;
    Ok(json!({"enabled":enabled,"revision":revision}))
}

pub(super) fn consent(db: &Connection) -> Result<Option<i64>> {
    require_enabled(db)?;
    let (on, rev) = settings(db)?;
    Ok(on.then_some(rev))
}

pub(super) fn configure(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let on = req["enabled"].as_bool().ok_or(INVALID)?;
    let revision = req["revision"].as_i64().ok_or(INVALID)?;
    if tx
        .execute(
            "UPDATE council_decider SET enabled=?, revision=revision+1 WHERE revision=?",
            params![on, revision],
        )
        .map_err(storage)?
        != 1
    {
        return Err(CONFLICT.into());
    }
    Ok(json!({"status":"saved","requestId":req["requestId"]}))
}

// An optional narrower authority accompanies a classification for its whole
// lifetime. Cancelling a scan/claim stops even a second request within a batch.
#[derive(Clone)]
pub(super) enum Job {
    Discovery(String),
    Organize(String),
}
tokio::task_local! {pub(super) static JOB: Job;}
impl Job {
    fn check(&self, db: &Connection) -> Result<()> {
        let (query,token)=match self {
            Self::Discovery(token)=>("SELECT EXISTS(SELECT 1 FROM council_discovery WHERE generation=? AND state='running')",token),
            Self::Organize(token)=>("SELECT EXISTS(SELECT 1 FROM council_organizer WHERE enabled=1 AND token=?)",token),
        };
        if !db
            .query_row(query, [token], |r| r.get::<_, bool>(0))
            .map_err(storage)?
        {
            return Err(CONFLICT.into());
        }
        Ok(())
    }
}

fn reserve(
    tx: &Transaction<'_>,
    scope: &str,
    revision: i64,
    questions: i64,
    at: i64,
) -> Result<()> {
    let day = at.div_euclid(86_400_000);
    // UTC day. Reserve up front, even if the response is lost. A toggle or
    // clock rollback cannot be used to reset the daily limit.
    if tx
        .execute(
            "UPDATE council_decider SET
       calls=iif(day=?1,calls,0)+1, questions=iif(day=?1,questions,0)+?2, day=?1
       WHERE enabled=1 AND revision=?3 AND day<=?1 AND ?2 BETWEEN 1 AND 32
         AND (day<?1 OR (calls<?4 AND questions+?2<=?5))
         AND EXISTS(SELECT 1 FROM council_login WHERE scope=?6)
         AND EXISTS(SELECT 1 FROM council_settings WHERE enabled=1)",
            params![day, questions, revision, MAX_CALLS, MAX_QUESTIONS, scope],
        )
        .map_err(storage)?
        != 1
    {
        return Err("COUNCIL_DECIDER_UNAVAILABLE".into());
    }
    Ok(())
}

pub(super) async fn reserve_decision(who: &Account, revision: i64, count: usize) -> Result<()> {
    let job = JOB.try_with(Clone::clone).ok();
    let scope = who.scope.clone();
    discovery::database(who, move |db| {
        mutate(db, |tx| {
            if let Some(job) = job {
                job.check(tx)?;
            }
            reserve(tx, &scope, revision, count as i64, now())
        })
    })
    .await
}
