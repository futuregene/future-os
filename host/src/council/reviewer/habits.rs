//! The caller verifies human provenance and consent. Keep only the choice IDs
//! recognized by the boundary, never question text, answer text or model votes.
use super::boundary::preference;
use crate::council::{now, storage, Result};
use rusqlite::{params, Connection, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const TTL_MS: i64 = 90 * 24 * 60 * 60 * 1000;
const PER_CATEGORY: i64 = 64;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_review_habits (
            project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
            session TEXT NOT NULL REFERENCES council_memberships(session_id) ON DELETE CASCADE,
            question BLOB NOT NULL, category TEXT NOT NULL, selected TEXT NOT NULL,
            observed_ms INTEGER NOT NULL, PRIMARY KEY(project,question));
         CREATE INDEX IF NOT EXISTS council_review_habits_recent
            ON council_review_habits(project,category,observed_ms);
         CREATE INDEX IF NOT EXISTS council_review_habits_expiry ON council_review_habits(observed_ms);
         CREATE INDEX IF NOT EXISTS council_review_habits_session ON council_review_habits(session);
         CREATE TRIGGER IF NOT EXISTS council_review_habits_move AFTER UPDATE ON council_memberships
         WHEN OLD.project_id<>NEW.project_id OR OLD.session_id<>NEW.session_id BEGIN
            DELETE FROM council_review_habits WHERE session=OLD.session_id;
         END;",
    )
    .map_err(storage)?;
    expire(db, now())
}

fn expire(db: &Connection, at: i64) -> Result<()> {
    db.execute(
        "DELETE FROM council_review_habits WHERE observed_ms<=?",
        [at.saturating_sub(TTL_MS)],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn record(
    tx: &Transaction<'_>,
    project: &str,
    session: &str,
    question: &str,
    category: &str,
    selected: &str,
    at: i64,
) -> Result<()> {
    if question.is_empty() || preference(category, selected).is_none() {
        return Ok(());
    }
    // A retry cannot change the vote, renew its lifetime, or attach it to a
    // different session. A late receipt after a move cannot recreate history.
    tx.execute(
        "INSERT INTO council_review_habits(project,session,question,category,selected,observed_ms)
         SELECT project_id,session_id,?3,?4,?5,?6 FROM council_memberships
         WHERE project_id=?1 AND session_id=?2 ON CONFLICT(project,question) DO NOTHING",
        params![
            project,
            session,
            Sha256::digest(question).as_slice(),
            category,
            selected,
            at
        ],
    )
    .map_err(storage)?;
    expire(tx, at)?;
    tx.execute(
        "DELETE FROM council_review_habits WHERE rowid IN (
            SELECT rowid FROM council_review_habits WHERE project=? AND category=?
            ORDER BY observed_ms DESC,rowid DESC LIMIT -1 OFFSET ?)",
        params![project, category, PER_CATEGORY],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn forget(tx: &Transaction<'_>, project: &str, question: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM council_review_habits WHERE project=? AND question=?",
        params![project, Sha256::digest(question).as_slice()],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn clear(tx: &Transaction<'_>) -> Result<()> {
    tx.execute("DELETE FROM council_review_habits", [])
        .map_err(storage)?;
    Ok(())
}

fn recent(
    db: &Connection,
    project: Option<&str>,
    category: Option<&str>,
    at: i64,
) -> Result<BTreeMap<&'static str, usize>> {
    let mut stmt = db
        .prepare(
            "SELECT category,selected,count(*) FROM council_review_habits
             WHERE (?1 IS NULL OR project=?1) AND (?2 IS NULL OR category=?2) AND observed_ms>?3 AND observed_ms<=?4
             GROUP BY category,selected",
        )
        .map_err(storage)?;
    let mut rows = stmt
        .query(params![project, category, at.saturating_sub(TTL_MS), at])
        .map_err(storage)?;
    let mut totals = BTreeMap::new();
    while let Some(row) = rows.next().map_err(storage)? {
        let category: String = row.get(0).map_err(storage)?;
        let selected: String = row.get(1).map_err(storage)?;
        // Revalidate even persisted IDs. Only static labels can leave the host.
        if let Some(label) = preference(&category, &selected) {
            *totals.entry(label).or_default() += row.get::<_, i64>(2).map_err(storage)? as usize;
        }
    }
    Ok(totals)
}

pub(super) fn counts(db: &Connection, project: &str, category: &str, at: i64) -> Result<Value> {
    Ok(json!(recent(db, Some(project), Some(category), at)?))
}

pub(super) fn examples(db: &Connection, project: &str, at: i64) -> Result<usize> {
    Ok(recent(db, Some(project), None, at)?.values().sum())
}

// Only the total is shown in global settings. Model inputs always go through
// counts(), where both a concrete project and category are mandatory.
pub(super) fn all_examples(db: &Connection, at: i64) -> Result<usize> {
    Ok(recent(db, None, None, at)?.values().sum())
}
