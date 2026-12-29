//! Prospective holdout only. Alternating slots are reserved before dispatch;
//! neither the outcome nor the availability of a bill selects the arm. This
//! is a safety screen, not causal attribution or authority to roll out.
use super::{
    signals, storage, Connection, Result, Sample, Transaction, MAX_EXPOSURES, MAX_OPEN, MONTH,
};
use rusqlite::params;
use serde_json::{json, Value};

const MAX_SAFE: i64 = 9_007_199_254_740_991;

pub(super) fn monitor(tx: &Transaction<'_>, at: i64) -> Result<()> {
    // The final send can be pending at the cap. Close admissions immediately,
    // but replay recent closed comparisons for late bills, corrections and
    // receipts within the original window. Never reopen or change a refusal.
    let mut stmt = tx
        .prepare(
            "SELECT i.id,i.adopted_ms FROM council_learning_changes i
         JOIN council_projects p ON p.id=i.project WHERE p.paused=0 AND
         (i.state='active' OR i.id IN (SELECT id FROM council_learning_changes
             WHERE result IN ('healthy','inconclusive') AND adopted_ms>=?1
             ORDER BY adopted_ms DESC,rowid DESC LIMIT ?2))",
        )
        .map_err(storage)?;
    let trials = stmt
        .query_map(params![at - MONTH, MAX_OPEN], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for (id, adopted) in trials {
        if at < adopted {
            continue;
        }
        let samples = signals(tx, at.min(adopted.saturating_add(MONTH)), Some(&id))?;
        let count = record(tx, &id, &samples)?;
        let result = if samples
            .iter()
            .any(|s| !s.control && matches!(s.signal.as_str(), "failed" | "rework"))
        {
            "failed"
        } else if samples.iter().any(|s| s.signal != "ended") {
            // A cancelled task or an adverse control stops the experiment,
            // but is not evidence that the intervention caused a failure.
            "inconclusive"
        } else if count == MAX_EXPOSURES {
            compare(tx, &id, &samples)?
        } else if adopted <= at - MONTH {
            "inconclusive"
        } else {
            continue;
        };
        tx.execute(
            "UPDATE council_learning_changes SET state='withdrawn',result=?1,revision=revision+1
            WHERE id=?2 AND result IS NOT ?1",
            params![result, id],
        )
        .map_err(storage)?;
    }
    Ok(())
}

fn record(tx: &Transaction<'_>, id: &str, samples: &[Sample]) -> Result<i64> {
    let mut stmt = tx
        .prepare_cached("SELECT root FROM council_learning_cases WHERE change_id=? AND trial=1")
        .map_err(storage)?;
    let roots = stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    // Clear stale credit if a continuation, ambiguous receipt or missing
    // observation has invalidated the previous endpoint. Keep the slot.
    for root in &roots {
        let s = samples.iter().find(|s| s.root == *root);
        tx.execute(
            "UPDATE council_learning_cases SET work=?1,signal=?2,observed_ms=?3,verified=?4,cost=?5
              WHERE root=?6 AND change_id=?7 AND trial=1 AND (work IS NOT ?1 OR signal IS NOT ?2
                 OR observed_ms IS NOT ?3 OR verified<>?4 OR cost IS NOT ?5)",
            params![
                s.map(|x| &x.work),
                s.map(|x| &x.signal),
                s.map(|x| x.observed),
                s.is_some_and(|x| x.verified),
                s.and_then(|x| x.cost),
                root,
                id
            ],
        )
        .map_err(storage)?;
    }
    Ok(roots.len() as i64)
}

fn compare(db: &Connection, id: &str, samples: &[Sample]) -> Result<&'static str> {
    // Require a complete, balanced holdout; never drop a missing, expensive
    // or incomparable assignment. Compare the same executor and predicate,
    // not a mix of byte checks, human approvals and model-routing probes.
    if samples.len() != MAX_EXPOSURES as usize
        || samples.iter().filter(|s| s.control).count() * 2 != samples.len()
        || samples.iter().any(|s| {
            !s.verified
                || s.model.is_none()
                || s.model != samples[0].model
                || s.inline != samples[0].inline
                || s.cost.is_none()
        })
    {
        return Ok("inconclusive");
    }
    // Compare contracts in SQLite. No text, digest or model id is copied
    // into the experiment history or returned to a client.
    let comparable:bool = db.query_row("SELECT count(DISTINCT e.acceptance)=1 AND min(length(trim(e.acceptance)))>0
          AND (?2=0 OR count(DISTINCT e.build_id)=1)
          AND count(t.request)=count(*) AND count(DISTINCT t.read_only)=1
          AND NOT EXISTS(SELECT 1 FROM council_learning_cases l JOIN council_entries w ON w.id=l.root
              JOIN council_policy_assignments a ON a.root IN (w.request_id,w.id)
              WHERE l.change_id=?1 AND l.trial=1)
          FROM council_learning_cases c JOIN council_entries e ON e.id=c.root
          JOIN council_learning_changes i ON i.id=c.change_id
          LEFT JOIN council_turn_limits t ON t.request=e.request_id AND t.phase=i.phase
          WHERE c.change_id=?1 AND c.trial=1", params![id,samples[0].inline], |r|r.get(0)).map_err(storage)?;
    let total = |control| {
        samples
            .iter()
            .filter(|s| s.control == control)
            .filter_map(|s| s.cost)
            .sum::<i64>()
    };
    let (candidate, control) = (total(false), total(true));
    Ok(if !comparable || candidate.max(control) > MAX_SAFE {
        "inconclusive"
    } else if candidate > control {
        "failed"
    } else {
        "healthy"
    })
}

pub(super) fn summary(db: &Connection, item: &mut Value) -> Result<()> {
    let mut stmt = db.prepare_cached("SELECT control,count(*),sum(verified),coalesce(sum(signal IN ('failed','rework','interrupted')),0),
          CASE WHEN count(cost)=count(*) AND sum(cost)<=?2 THEN sum(cost) END
          FROM council_learning_cases WHERE change_id=?1 AND trial=1 GROUP BY control").map_err(storage)?;
    let mut rows = stmt
        .query(params![item["id"].as_str(), MAX_SAFE])
        .map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let arm = if row.get::<_, bool>(0).map_err(storage)? {
            "control"
        } else {
            "candidate"
        };
        item[arm] = json!({"count":row.get::<_,i64>(1).map_err(storage)?,
            "verified":row.get::<_,i64>(2).map_err(storage)?,"problems":row.get::<_,i64>(3).map_err(storage)?,
            "costMicros":row.get::<_,Option<i64>>(4).map_err(storage)?});
    }
    Ok(())
}
