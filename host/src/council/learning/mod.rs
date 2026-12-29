//! Local, opt-in workflow hypotheses. No generated instructions, grading,
//! provider calls, model selection or implicit expansion of a successful trial.
use super::{enabled, field, mutate, now, storage, Result, CONFLICT, INVALID, STORAGE};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use std::collections::BTreeMap;

mod comparison;
#[cfg(test)]
mod tests;

const MONTH: i64 = 30 * 86_400_000;
const MAX_EXPOSURES: i64 = 6;
const MAX_OPEN: i64 = 64;
const BLOCKED: &str = "COUNCIL_TRIAL_BLOCKED";

pub(super) fn init(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_learning_meta (
        id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);",
    )
    .map_err(storage)?;
    let version = tx
        .query_row(
            "SELECT version FROM council_learning_meta WHERE id=1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(storage)?;
    match version {
        Some(1) => tx
            .execute_batch(include_str!("migrate-v1.sql"))
            .map_err(storage)?,
        None | Some(2) => (),
        _ => return Err(STORAGE.into()),
    }
    tx.execute_batch(include_str!("schema.sql"))
        .map_err(storage)?;
    if version == Some(1) {
        tx.execute_batch(include_str!("restore-v1.sql"))
            .map_err(storage)?;
    }
    tx.commit().map_err(storage)
}

fn allowed(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM council_policy_config WHERE id=1 AND schema_version=1
        AND json_extract(payload,'$.learning') IN ('propose','managed')
        AND json_extract(payload,'$.frozen')=0)",
        [],
        |r| r.get(0),
    )
    .map_err(storage)
}

struct Sample {
    root: String,
    work: String,
    project: String,
    phase: String,
    signal: String,
    observed: i64,
    depth: i64,
    control: bool,
    verified: bool,
    model: Option<String>,
    cost: Option<i64>,
    inline: bool,
}

fn signals(db: &Connection, at: i64, trial: Option<&str>) -> Result<Vec<Sample>> {
    let mut stmt = db
        .prepare_cached(include_str!("signals.sql"))
        .map_err(storage)?;
    let rows = stmt
        .query_map(params![at, trial, at - MONTH], |row| {
            Ok(Sample {
                root: row.get(0)?,
                work: row.get(1)?,
                project: row.get(2)?,
                phase: row.get(3)?,
                signal: row.get(4)?,
                observed: row.get(5)?,
                depth: row.get(6)?,
                control: row.get(7)?,
                verified: row.get(8)?,
                model: row.get(9)?,
                cost: row.get(10)?,
                inline: row.get(11)?,
            })
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

fn discover(tx: &Transaction<'_>, at: i64) -> Result<()> {
    let mut slots = MAX_OPEN
        - tx.query_row(
            "SELECT count(*) FROM council_learning_changes WHERE state<>'withdrawn'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map_err(storage)?;
    if slots <= 0 {
        return Ok(());
    }
    let mut groups = BTreeMap::new();
    for sample in signals(tx, at, None)? {
        // Run checks do not distinguish cancellation from interruption. Do
        // not diagnose a process defect from either. A completed run is an
        // observed attempt, not an independent technical pass.
        if sample.signal == "interrupted" {
            continue;
        }
        let key = (sample.project.clone(), sample.phase.clone());
        let group = groups.entry(key).or_insert_with(Vec::new);
        if group.len() < 8 {
            group.push(sample);
        }
    }
    for ((project, phase), group) in groups {
        if slots <= 0 {
            break;
        }
        let count = |signal: &str| group.iter().filter(|s| s.signal == signal).count();
        // Replay the decision history, not prompts. A new version number is
        // not permission to retry a declined or harmful intervention. A
        // repeated multi-turn handoff can instead suggest *removing* a step.
        let options = [
            ("verification", count("rework") >= 2),
            ("handoff", count("failed") >= 2),
            (
                "simplify",
                group.iter().filter(|s| s.depth > 1).count() >= 2,
            ),
        ];
        let mut choice = None;
        for (kind, supported) in options {
            if supported && !tx.query_row("SELECT EXISTS(SELECT 1 FROM council_learning_changes
                WHERE project=? AND phase=? AND kind=? AND result IN ('withdrawn','failed','invalidated'))",
                params![project, phase, kind], |r| r.get::<_,bool>(0)).map_err(storage)? {
                choice = Some(kind);
                break;
            }
        }
        let Some(kind) = choice else { continue };
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO council_learning_changes(id,project,phase,kind,proposed_ms,version)
             SELECT ?1,?2,?3,?4,?5,coalesce(max(version),0)+1 FROM council_learning_changes WHERE project=?2 AND phase=?3",
            params![id, project, phase, kind, at],
        ).map_err(storage)?;
        slots -= 1;
        for sample in group {
            tx.execute(
                "INSERT INTO council_learning_cases(root,change_id,trial,work,signal,observed_ms)
                VALUES(?,?,0,?,?,?)",
                params![sample.root, id, sample.work, sample.signal, sample.observed],
            )
            .map_err(storage)?;
        }
    }
    Ok(())
}

// Never count an admission or a late outcome of a baseline run as a trial.
// Stop on the first adverse signal, even if a later build was accepted.
fn monitor(tx: &Transaction<'_>, at: i64) -> Result<()> {
    tx.execute(
        "UPDATE council_learning_changes SET state='withdrawn',result='expired',revision=revision+1
         WHERE state='suggested' AND proposed_ms<? AND project IN (SELECT id FROM council_projects WHERE paused=0)",
        [at - MONTH],
    ).map_err(storage)?;
    comparison::monitor(tx, at)
}

pub(super) fn refresh(db: &mut Connection, at: i64) -> Result<()> {
    if at < 0 {
        return Err(INVALID.into());
    }
    mutate(db, |tx| {
        if enabled(tx)? && allowed(tx)? {
            monitor(tx, at)?;
            discover(tx, at)?;
        }
        Ok(())
    })
}

pub(super) fn snapshot(db: &Connection) -> Result<Value> {
    // Trial cases never inflate the frozen discovery cohort. Limit the
    // projection before joining cases so history cannot crowd out live work.
    let mut stmt = db
        .prepare(
            "WITH recent AS (SELECT rowid AS seq,* FROM council_learning_changes
        ORDER BY state='withdrawn',proposed_ms DESC,rowid DESC LIMIT ?)
        SELECT i.id,i.project,i.phase,i.kind,i.revision,i.state,i.version,i.result,
        count(c.root),coalesce(sum(c.signal IN ('failed','rework')),0)
        FROM recent i LEFT JOIN council_learning_cases c ON c.change_id=i.id AND c.trial=0
        GROUP BY i.id ORDER BY i.state='withdrawn',i.proposed_ms DESC,i.seq DESC",
        )
        .map_err(storage)?;
    let rows = stmt.query_map([MAX_OPEN], |r| {
        let mut item = json!({
            "id":r.get::<_,String>(0)?,"projectId":r.get::<_,String>(1)?,"phase":r.get::<_,String>(2)?,
            "kind":r.get::<_,String>(3)?,"revision":r.get::<_,i64>(4)?,"state":r.get::<_,String>(5)?,
            "version":r.get::<_,i64>(6)?,"sampleCount":r.get::<_,i64>(8)?,"problemCount":r.get::<_,i64>(9)?
        });
        if let Some(result) = r.get::<_,Option<String>>(7)? { item["result"] = result.into(); }
        Ok(item)
    }).map_err(storage)?;
    let mut improvements = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for item in &mut improvements {
        if item["state"] != "suggested" {
            comparison::summary(db, item)?;
        }
    }
    Ok(json!({"improvements":improvements}))
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let request = field(req, "requestId")?;
    if field(req, "op")? == "removeProject" {
        let project = field(req, "projectId")?;
        tx.execute(
            "DELETE FROM council_learning_changes WHERE project=?",
            [project],
        )
        .map_err(storage)?;
        return Ok(json!({"requestId":request,"status":"saved"}));
    }
    if req["op"] != "improvement"
        || req.as_object().ok_or(INVALID)?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "op" | "requestId" | "scopeId" | "nowMs" | "id" | "action" | "revision"
            )
        })
    {
        return Err(INVALID.into());
    }
    let id = field(req, "id")?;
    let revision = req["revision"].as_i64().filter(|v| *v > 0).ok_or(INVALID)?;
    let at = req["nowMs"].as_i64().filter(|v| *v >= 0).ok_or(INVALID)?;
    let changed = match field(req, "action")? {
        "adopt" => {
            if !enabled(tx)? || !allowed(tx)? {
                return Err(BLOCKED.into());
            }
            tx.execute(
                "UPDATE council_learning_changes SET state='active',adopted_ms=?1,revision=revision+1
                 WHERE id=?2 AND revision=?3 AND state='suggested' AND proposed_ms BETWEEN ?4 AND ?1
                   AND project IN (SELECT id FROM council_projects WHERE paused=0)",
                params![at, id, revision, at - MONTH],
            )
        }
        "withdraw" => tx.execute(
            "UPDATE council_learning_changes SET state='withdrawn',result='withdrawn',revision=revision+1
             WHERE id=? AND revision=? AND state<>'withdrawn'",
            params![id, revision],
        ),
        _ => return Err(INVALID.into()),
    }
    .map_err(storage)?;
    if changed != 1 {
        return Err(CONFLICT.into());
    }
    Ok(json!({"requestId":request,"entryId":id,"status":"saved"}))
}

struct Slot {
    id: String,
    kind: String,
    control: bool,
}

fn active(db: &Connection, project: &str, phase: &str) -> Result<Option<Slot>> {
    if !enabled(db)? || !allowed(db)? {
        return Ok(None);
    }
    let at = now();
    let change = db
        .query_row(
            "SELECT i.id,i.kind,i.protocol=2 AND count(c.root)%2=1 FROM council_learning_changes i
         JOIN council_projects p ON p.id=i.project
         LEFT JOIN council_learning_cases c ON c.change_id=i.id AND c.trial=1
         WHERE i.project=?1 AND i.phase=?2 AND i.state='active' AND p.paused=0
           AND i.adopted_ms>?3 AND i.adopted_ms<=?4 GROUP BY i.id HAVING count(c.root)<?5",
            params![project, phase, at - MONTH, at, MAX_EXPOSURES],
            |row| {
                Ok(Slot {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    control: row.get(2)?,
                })
            },
        )
        .optional()
        .map_err(storage)?;
    // A new failure may have landed after the last maintenance pass.
    if let Some(slot) = &change {
        if signals(db, at, Some(&slot.id))?
            .iter()
            .any(|s| s.signal != "ended")
        {
            return Ok(None);
        }
    }
    Ok(change)
}

pub(super) fn guidance(db: &Connection, project: &str, phase: &str) -> Result<String> {
    let Some(Slot {
        kind,
        control: false,
        ..
    }) = active(db, project, phase)?
    else {
        return Ok(String::new());
    };
    instruction(&kind).map(String::from)
}

fn instruction(kind: &str) -> Result<&'static str> {
    Ok(match kind {
        "handoff" => "\nFor this task only, start with a short handoff checklist: goal, constraints, available inputs and acceptance criteria. Flag gaps; do not expand scope.",
        "verification" => "\nFor this task only, before reporting a result, match each original acceptance criterion to evidence for this version. State what remains unverified.",
        "simplify" => "\nFor this task only, if an existing agreed plan still fits clear requirements, omit redundant re-planning. Keep every approval, safety check, constraint and acceptance criterion; ask about gaps or changes.",
        _ => return Err(STORAGE.into()),
    })
}

/// Called only in the final submit transaction, after the host has re-rendered
/// and compared the exact prompt. An unconfirmed send consumes exposure but
/// cannot become evidence without an accepted receipt for this same work.
pub(super) fn link(tx: &Transaction<'_>, work: &str, project: &str, phase: &str) -> Result<()> {
    let Some(slot) = active(tx, project, phase)? else {
        return Ok(());
    };
    let changed = tx.execute(
        "INSERT INTO council_learning_cases(root,change_id,trial,control)
        SELECT e.id,i.id,1,?3 FROM council_entries e JOIN council_handoffs h ON h.work=e.id
        JOIN council_learning_roots l ON l.root=e.id JOIN council_learning_changes i ON i.project=e.project_id AND i.phase=h.phase
        JOIN council_receipts r ON r.request_id=e.request_id AND r.entry_id=e.id AND r.session_id=e.session_id
        JOIN council_memberships m ON m.session_id=e.session_id AND m.project_id=e.project_id
        WHERE e.id=?1 AND i.id=?2 AND r.operation='submit' AND r.status='pending' AND e.status='pending'
          AND e.source_id IS NULL AND h.created_ms>=i.adopted_ms AND l.generation=-i.version
          ON CONFLICT(root) DO NOTHING",
        params![work, slot.id, slot.control],
    ).map_err(storage)?;
    if changed != 1 {
        return Err(CONFLICT.into());
    }
    Ok(())
}
