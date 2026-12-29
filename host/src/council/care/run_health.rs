//! Watch the executing host's already-reconciled Council runs, not session
//! activity, prompts or human delivery decisions. No Agent or network I/O.
use super::*;

pub(super) const CHECK: &str = "council:run-health:v1";
pub(super) const TARGET: &str = "run-health";
const BATCH: usize = 8;

pub(super) fn init(tx: &Transaction<'_>) -> Result<(), String> {
    // Additive for existing v1 stores. Never auto-enrol old free-text duties.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_care_patrol(
            duty_id TEXT PRIMARY KEY REFERENCES council_care_duties(id) ON DELETE CASCADE,
            generation INTEGER NOT NULL, epoch INTEGER NOT NULL,
            visited_ms INTEGER NOT NULL DEFAULT -1, latest_ms INTEGER NOT NULL DEFAULT -1);
         CREATE INDEX IF NOT EXISTS council_care_rotation ON council_care_patrol(visited_ms,duty_id);",
    ).map_err(storage)
}

fn epoch(tx: &Transaction<'_>, d: &Definition) -> Result<Option<i64>, String> {
    tx.query_row(
        "SELECT coalesce(e.epoch,0) FROM council_memberships m
         JOIN council_projects p ON p.id=m.project_id AND p.paused=0
         LEFT JOIN council_binding_epochs e ON e.session=m.session_id
         WHERE m.session_id=?1 AND m.project_id=?2
           AND EXISTS(SELECT 1 FROM council_settings WHERE singleton=1 AND enabled=1)",
        params![d.source_id, d.project_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(storage)
}

pub(super) fn transition(tx: &Transaction<'_>, duty: &Duty) -> Result<(), String> {
    tx.execute(
        "DELETE FROM council_care_patrol WHERE duty_id=?",
        [&duty.id],
    )
    .map_err(storage)?;
    let d = &duty.definition;
    if duty.state == State::Active && d.check == CHECK && d.target == TARGET {
        let epoch = epoch(tx, d)?.ok_or(CONFLICT)?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS council_care_source_work
            ON council_entries(session_id) WHERE kind='work';",
        )
        .map_err(storage)?;
        tx.execute(
            "INSERT INTO council_care_patrol(duty_id,generation,epoch) VALUES(?,?,?)",
            params![duty.id, duty.revision, epoch],
        )
        .map_err(storage)?;
    }
    Ok(())
}

// results::record commits done=1 and the execution status together, only
// after polling that exact Agent database, session and run. A later human
// resolution overwrites the status, so exclude those works entirely. The
// poll timestamp, not this tick or the editable entry time, bounds freshness.
fn inspect(
    tx: &Transaction<'_>,
    record: &mut Record,
    mut latest: i64,
    now: i64,
) -> Result<(), String> {
    let d = &record.duty.definition;
    // CROSS JOIN keeps the 32-row materialization outside the view lookups;
    // otherwise SQLite may scan the entire session before matching recent.
    let mut query = tx
        .prepare_cached(
            "WITH recent AS MATERIALIZED (
            SELECT id,build_id FROM council_entries WHERE session_id=?1 AND kind='work'
            ORDER BY rowid DESC LIMIT 32)
         SELECT b.run,b.created_ms,c.checked_ms,b.status='failed'
         FROM recent s CROSS JOIN council_bound_runs b ON b.work=s.id
         JOIN council_run_checks c ON c.work=b.work AND c.run=b.run AND c.done=1
         WHERE s.build_id IS NULL AND b.session=?1 AND b.project=?2 AND b.created_ms>?3
           AND c.checked_ms BETWEEN max(b.created_ms,?4) AND ?5
           AND c.checked_ms>?6 AND b.status IN ('accepted','failed')
           AND NOT EXISTS(SELECT 1 FROM council_outcomes o WHERE o.work_id=b.work)
           AND NOT EXISTS(SELECT 1 FROM council_receipts r WHERE r.run_id=b.run
               AND r.status='accepted' AND r.request_id<>b.request)
         ORDER BY c.checked_ms, b.status='failed' DESC, b.created_ms DESC, b.work",
        )
        .map_err(storage)?;
    let mut rows = query
        .query(params![
            d.source_id,
            d.project_id,
            record.since_ms,
            now - d.freshness_ms,
            now,
            record.observation_cursor()
        ])
        .map_err(storage)?;
    let mut changed = false;
    while let Some(row) = rows.next().map_err(storage)? {
        let created: i64 = row.get(1).map_err(storage)?;
        let measured: i64 = row.get(2).map_err(storage)?;
        // Never let late reconciliation of older work restore a newer failure.
        // In a tied observation window a failure wins and only one vote counts.
        if created <= latest || measured <= record.observation_cursor() {
            continue;
        }
        let run: String = row.get(0).map_err(storage)?;
        if record.measure_run(tx, &run, measured, now, row.get(3).map_err(storage)?)? {
            latest = created;
            changed = true;
        }
    }
    let deferred = record.pending_run_cursor_ms.take().is_some();
    if changed || deferred {
        record.persist(tx)?;
    }
    if changed {
        tx.execute(
            "UPDATE council_care_patrol SET latest_ms=? WHERE duty_id=?",
            params![latest, record.duty.id],
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(super) fn patrol(tx: &Transaction<'_>, now: i64) -> Result<Vec<String>, String> {
    let batch = tx
        .prepare(
            "SELECT duty_id,generation,epoch,latest_ms FROM council_care_patrol
         WHERE visited_ms<?1 ORDER BY visited_ms,duty_id LIMIT ?2",
        )
        .map_err(storage)?
        .query_map(params![now, (BATCH + 1) as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let rotate = batch.len() > BATCH;
    let mut inspected = Vec::new();
    for (id, generation, enrolled, latest) in batch.into_iter().take(BATCH) {
        let mut record = Record::load(tx, &id)?;
        let d = &record.duty.definition;
        if record.duty.state != State::Active
            || record.duty.revision != generation
            || d.check != CHECK
            || d.target != TARGET
        {
            // A different host version may have revoked the mandate.
            tx.execute("DELETE FROM council_care_patrol WHERE duty_id=?", [&id])
                .map_err(storage)?;
            continue;
        }
        if rotate {
            tx.execute(
                "UPDATE council_care_patrol SET visited_ms=? WHERE duty_id=?",
                params![now, id],
            )
            .map_err(storage)?;
        }
        if now < record.watermark_ms || now >= d.expires_at_ms {
            continue;
        }
        if epoch(tx, d)? != Some(enrolled) {
            record.account_for_silence(tx, now)?;
            record.transition(tx, State::Paused, now)?;
            continue;
        }
        inspect(tx, &mut record, latest, now)?;
        inspected.push(id);
    }
    Ok(inspected)
}
