//! Reconcile accepted Council dispatches, not the latest activity of a session.
//! A run ending can open a review; only resolveWork can attest a build.
mod billing;
mod observe;
#[cfg(test)]
mod tests;

use super::{database, enabled, mutate, now, storage, Account, Result};
use futures::{stream, StreamExt};
use rusqlite::{params, Connection, Transaction};
use std::time::Duration;
use tokio::time::timeout;

const BATCH: usize = 8;
const POLL_MS: i64 = 10_000;
// A poll that returned no observation proves nothing about the run. Retry it
// soon instead of hiding the terminal state for another full polling interval.
const RETRY_MS: i64 = 1_000;
const STALE_MS: i64 = 5 * 60_000;
const MISSING: &str = "未能确认这次运行的终态，请查看原会话。 / Run outcome not confirmed. Check the original conversation.";
const REVIEW: &str = "本轮已结束，未登记交付。 / Run ended. No delivery recorded.";
const FAILED: &str = "运行失败或中断，请查看原会话。未自动重试。 / Run failed or was interrupted. Check the original conversation. No automatic retry.";
const CANCELLED: &str =
    "运行已取消或撤回。未自动重试。 / Run cancelled or withdrawn. No automatic retry.";

pub(super) fn init(db: &Connection) -> Result<()> {
    // The completion marker belongs to the work, not the excerpt. Forgetting
    // a result must not make it eligible for import on the next startup.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_run_checks(
            work TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
            run TEXT NOT NULL UNIQUE, checked_ms INTEGER NOT NULL,
            before_ordinal INTEGER, done INTEGER NOT NULL DEFAULT 0);
         CREATE VIEW IF NOT EXISTS council_bound_runs AS
            SELECT e.id AS work, e.revision, e.status, e.session_id AS session,
                   e.run_id AS run, e.request_id AS request, h.created_ms,
                   e.project_id AS project, p.revision AS project_revision
            FROM council_handoffs h JOIN council_entries e ON e.id=h.work
            JOIN council_receipts r ON r.request_id=e.request_id AND r.entry_id=e.id
                AND r.session_id=e.session_id AND r.run_id=e.run_id
            LEFT JOIN council_memberships m ON m.session_id=e.session_id
            LEFT JOIN council_projects p ON p.id=e.project_id
            WHERE e.kind='work' AND r.operation IN ('submit','answer') AND r.status='accepted'
              AND m.project_id IS e.project_id AND (e.project_id IS NULL OR p.paused=0);",
    )
    .map_err(storage)
}

#[derive(Clone, Debug)]
struct Work {
    id: String,
    revision: i64,
    project_revision: Option<i64>,
    request: String,
    session: String,
    run: String,
    created_ms: i64,
    before: Option<i64>,
}

/// Reserve a short polling interval, not a permanent lease. Competing readers
/// share the rotation and a crashed reader loses only one interval.
fn claim(tx: &Transaction<'_>, at: i64) -> Result<Vec<Work>> {
    if !enabled(tx)? {
        return Ok(Vec::new());
    }
    let mut stmt = tx.prepare(
        "SELECT b.work,b.revision,b.project_revision,b.session,b.run,b.created_ms,c.before_ordinal,b.request
         FROM council_bound_runs b LEFT JOIN council_run_checks c ON c.work=b.work
         WHERE b.status='accepted' AND (c.work IS NULL OR
            (c.done=0 AND c.run=b.run AND c.checked_ms<=?1))
         ORDER BY coalesce(c.checked_ms,b.created_ms), b.work LIMIT ?2",
    ).map_err(storage)?;
    let work = stmt
        .query_map(params![at - POLL_MS, BATCH as i64], |row| {
            Ok(Work {
                id: row.get(0)?,
                revision: row.get(1)?,
                project_revision: row.get(2)?,
                session: row.get(3)?,
                run: row.get(4)?,
                created_ms: row.get(5)?,
                before: row.get(6)?,
                request: row.get(7)?,
            })
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for item in &work {
        tx.execute(
            "INSERT INTO council_run_checks(work,run,checked_ms) VALUES (?,?,?)
             ON CONFLICT(work) DO UPDATE SET checked_ms=excluded.checked_ms",
            params![item.id, item.run, at],
        )
        .map_err(storage)?;
    }
    Ok(work)
}

enum Observation {
    Live,
    Missing,
    Older(i64),
    Failure(&'static str),
    Ended(Option<String>),
}

fn record(
    tx: &Transaction<'_>,
    work: &Work,
    observed: Observation,
    claim_ms: i64,
    at: i64,
) -> Result<()> {
    let (done, before, status, note) = match observed {
        Observation::Live => (false, None, "accepted", None),
        Observation::Missing if at.saturating_sub(work.created_ms) < STALE_MS => return Ok(()),
        Observation::Missing => (false, work.before, "accepted", Some(MISSING)),
        Observation::Older(before) => (false, Some(before), "accepted", None),
        Observation::Failure(reason) => (true, None, "failed", Some(reason)),
        Observation::Ended(_) => (true, None, "accepted", Some(REVIEW)),
    };
    // Recheck scope, pause, dispatch, both revisions and the exact claim
    // together after I/O. A late observation cannot overwrite a human verdict.
    if tx.execute(
        "UPDATE council_run_checks SET done=?1,before_ordinal=?2
         WHERE work=?3 AND run=?4 AND checked_ms=?5 AND done=0
           AND EXISTS(SELECT 1 FROM council_settings WHERE singleton=1 AND enabled=1)
           AND EXISTS(SELECT 1 FROM council_bound_runs WHERE work=?3 AND run=?4
             AND session=?6 AND revision=?7 AND project_revision IS ?8 AND request=?9 AND status='accepted')",
        params![done,before,work.id,work.run,claim_ms,work.session,work.revision,work.project_revision,work.request],
    ).map_err(storage)? == 0 {
        return Ok(());
    }
    // A live run is likely to finish before the next chat refresh. Release
    // its exact lease early so an observer wake or an active chat reader can
    // collect the committed answer without waiting another ten seconds.
    if matches!(observed, Observation::Live | Observation::Older(_)) {
        release(tx, &[work], claim_ms, at)?;
    }
    if matches!(observed, Observation::Older(_)) {
        return Ok(());
    }
    tx.execute(
        "UPDATE council_entries SET status=?1,evidence=?2,seen=0,
             updated_at_ms=max(updated_at_ms,?3),revision=revision+1
         WHERE id=?4 AND (status<>?1 OR evidence IS NOT ?2)
           AND (?2 IS NOT NULL OR evidence=?5)",
        params![status, note, at, work.id, MISSING],
    )
    .map_err(storage)?;
    if let Observation::Ended(Some(text)) = observed {
        tx.execute(
            "INSERT INTO council_entries(id,project_id,session_id,run_id,kind,title,body,updated_at_ms,
                 status,source_id,evidence)
             SELECT ?1,project_id,session_id,run_id,'result',title,?2,?3,
                 'saved',id,?4 FROM council_entries WHERE id=?5",
            params![uuid::Uuid::new_v4().to_string(), text, at,
                "助手回复摘录，不是已验收的成果。 / Reply excerpt, not a verified delivery.",work.id],
        ).map_err(storage)?;
    }
    Ok(())
}

fn release(tx: &Transaction<'_>, work: &[&Work], claim_ms: i64, at: i64) -> Result<()> {
    for item in work {
        tx.execute(
            "UPDATE council_run_checks SET checked_ms=?1
             WHERE work=?2 AND run=?3 AND checked_ms=?4 AND done=0",
            params![at - POLL_MS + RETRY_MS, item.id, item.run, claim_ms],
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(super) async fn refresh(who: &Account) -> Result<()> {
    let at = now();
    let work = database(who, move |db| {
        mutate(db, |tx| {
            if enabled(tx)? {
                super::editions::reconcile(tx, at)?;
            }
            claim(tx, at)
        })
    })
    .await?;
    if work.is_empty() {
        return Ok(());
    }
    who.check()?;
    let observations = timeout(Duration::from_secs(6), poll(work.clone()))
        .await
        .unwrap_or_default();
    let observed: std::collections::HashSet<String> = observations
        .iter()
        .map(|(item, _)| item.id.clone())
        .collect();
    let awaiting_update =
        database(who, move |db| {
            mutate(db, |tx| {
                let checked = now();
                let mut waiting = false;
                for (item, observation) in observations {
                    let ended =
                        matches!(observation, Observation::Ended(_) | Observation::Failure(_));
                    record(tx, &item, observation, at, checked)?;
                    if ended {
                        // A reader can observe a terminal before the GUI observer,
                        // or just after a live probe deferred this note. Wake the
                        // existing monitor only for this newly committed terminal.
                        waiting |= tx.execute(
                        "UPDATE council_notes SET checked=0 WHERE work=?1 AND state='waiting'
                           AND EXISTS(SELECT 1 FROM council_run_checks
                               WHERE work=?1 AND run=?2 AND checked_ms=?3 AND done=1)",
                        params![item.id,item.run,at],
                    ).map_err(storage)?==1;
                    }
                }
                let missed: Vec<_> = work
                    .iter()
                    .filter(|item| !observed.contains(&item.id))
                    .collect();
                release(tx, &missed, at, checked)?;
                if enabled(tx)? {
                    super::editions::reconcile(tx, checked)?;
                }
                Ok(waiting)
            })
        })
        .await?;
    if awaiting_update {
        super::watch::terminal_event();
    }
    Ok(())
}

async fn poll(work: Vec<Work>) -> Vec<(Work, Observation)> {
    let Ok(mut agent) = crate::agent_client::connect_agent().await else {
        return Vec::new();
    };
    let mut ids: Vec<_> = work.iter().map(|w| w.session.clone()).collect();
    ids.sort_unstable();
    ids.dedup();
    let Ok(source) = crate::agent_bridge::session_presence_with_client(&mut agent, ids).await
    else {
        return Vec::new();
    };
    let bound = work
        .into_iter()
        .filter(|w| billing::identity(&source.database_id, &w.session, &w.request) == w.run);
    stream::iter(bound)
        .map(|work| {
            let agent = agent.clone();
            let present = source
                .sessions
                .iter()
                .any(|s| s.session_id == work.session && s.status == "present");
            async move {
                if !present {
                    return Some((work, Observation::Missing));
                }
                let observed = timeout(Duration::from_secs(2), observe::probe(agent, &work))
                    .await
                    .ok()??;
                Some((work, observed))
            }
        })
        .buffer_unordered(4)
        .filter_map(std::future::ready)
        .collect()
        .await
}

pub(super) fn telemetry(db: &Connection, run: &str) -> Result<Option<(String, Option<i64>)>> {
    billing::lookup(db, run)
}
