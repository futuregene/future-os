//! Project-local filters. Membership stays authoritative; even an explicit empty
//! selection belongs to this particular stay in a project, not to the session.
use super::{field, storage, Result, CONFLICT, INVALID, SCOPE, STORAGE};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const NOT_FOUND: &str = "COUNCIL_NOT_FOUND";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_workstream_revisions(
            project TEXT PRIMARY KEY NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL CHECK(typeof(revision)='integer'));
         CREATE TABLE IF NOT EXISTS council_workstreams(
            id TEXT PRIMARY KEY NOT NULL,
            project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
            name TEXT NOT NULL, key TEXT NOT NULL, pinned INTEGER NOT NULL,
            UNIQUE(project,key));
         -- A renamed label still matches its former spelling. Deletion turns
         -- all of its spellings into vetoes, never a new automatic label.
         CREATE TABLE IF NOT EXISTS council_workstream_aliases(
            project TEXT NOT NULL REFERENCES council_projects(id) ON DELETE CASCADE,
            key TEXT NOT NULL, stream TEXT REFERENCES council_workstreams(id) ON DELETE SET NULL,
            PRIMARY KEY(project,key));
         CREATE INDEX IF NOT EXISTS council_workstream_target ON council_workstream_aliases(stream);
         CREATE TABLE IF NOT EXISTS council_workstream_manual(
            session TEXT PRIMARY KEY NOT NULL REFERENCES council_memberships(session_id) ON DELETE CASCADE);
         CREATE TABLE IF NOT EXISTS council_workstream_links(
            session TEXT NOT NULL REFERENCES council_memberships(session_id) ON DELETE CASCADE,
            stream TEXT NOT NULL REFERENCES council_workstreams(id) ON DELETE CASCADE,
            PRIMARY KEY(session,stream));
         CREATE INDEX IF NOT EXISTS council_workstream_members ON council_workstream_links(stream,session);
         CREATE TRIGGER IF NOT EXISTS council_workstream_prune AFTER DELETE ON council_workstream_links BEGIN
            DELETE FROM council_workstreams WHERE id=OLD.stream AND pinned=0
                AND NOT EXISTS(SELECT 1 FROM council_workstream_links WHERE stream=OLD.stream);
         END;
         -- Invalidate stale editors even after an unlabelled session leaves
         -- and comes back. An UPDATE, unlike a DELETE, does not cascade.
         CREATE TRIGGER IF NOT EXISTS council_workstream_move AFTER UPDATE ON council_memberships
            WHEN OLD.project_id<>NEW.project_id OR OLD.session_id<>NEW.session_id BEGIN
            DELETE FROM council_workstream_manual WHERE session=OLD.session_id;
            DELETE FROM council_workstream_links WHERE session=OLD.session_id;
            INSERT INTO council_workstream_revisions VALUES(OLD.project_id,2)
                ON CONFLICT(project) DO UPDATE SET revision=revision+1;
         END;
         CREATE TRIGGER IF NOT EXISTS council_workstream_leave AFTER DELETE ON council_memberships BEGIN
            INSERT INTO council_workstream_revisions VALUES(OLD.project_id,2)
                ON CONFLICT(project) DO UPDATE SET revision=revision+1;
         END;",
    ).map_err(storage)
}

pub(super) fn revision(db: &Connection, project: &str) -> Result<i64> {
    db.prepare_cached(
        "SELECT coalesce(w.revision,1) FROM council_projects p
         LEFT JOIN council_workstream_revisions w ON w.project=p.id WHERE p.id=?",
    )
    .map_err(storage)?
    .query_row([project], |r| r.get(0))
    .optional()
    .map_err(storage)?
    .ok_or_else(|| NOT_FOUND.into())
}

fn bump(tx: &Transaction<'_>, project: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO council_workstream_revisions VALUES(?,2)
         ON CONFLICT(project) DO UPDATE SET revision=revision+1",
        [project],
    )
    .map_err(storage)?;
    Ok(())
}

fn strings(db: &Connection, sql: &str, key: &str) -> Result<Vec<String>> {
    let mut stmt = db.prepare_cached(sql).map_err(storage)?;
    let rows = stmt.query_map([key], |r| r.get(0)).map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

pub(super) fn names(db: &Connection, project: &str) -> Result<Vec<String>> {
    strings(
        db,
        "SELECT name FROM council_workstreams WHERE project=? ORDER BY rowid",
        project,
    )
}

pub(super) fn enrich(db: &Connection, view: &mut Value) -> Result<()> {
    let mut stmt = db
        .prepare(
            "SELECT w.id,w.name,l.session FROM council_workstreams w
         LEFT JOIN council_workstream_links l ON l.stream=w.id
         WHERE w.project=? ORDER BY w.rowid,l.session",
        )
        .map_err(storage)?;
    for project in view["projects"].as_array_mut().ok_or(STORAGE)? {
        let id = field(project, "id")?;
        let version = revision(db, id)?;
        let manual = strings(
            db,
            "SELECT session FROM council_memberships
             JOIN council_workstream_manual ON session=session_id
             WHERE project_id=? ORDER BY session",
            id,
        )?;
        let mut streams: Vec<Value> = Vec::new();
        let mut rows = stmt.query([id]).map_err(storage)?;
        while let Some(r) = rows.next().map_err(storage)? {
            let stream: String = r.get(0).map_err(storage)?;
            if streams.last().is_none_or(|w| w["id"] != stream) {
                let name: String = r.get(1).map_err(storage)?;
                streams.push(json!({"id":stream,"name":name,"sessionIds":[]}));
            }
            if let Some(session) = r.get::<_, Option<String>>(2).map_err(storage)? {
                streams.last_mut().ok_or(STORAGE)?["sessionIds"]
                    .as_array_mut()
                    .ok_or(STORAGE)?
                    .push(session.into());
            }
        }
        project["workstreams"] = Value::Array(streams);
        project["workstreamRevision"] = version.into();
        project["manualWorkstreams"] = json!(manual);
    }
    Ok(())
}

/// Missing membership is not equivalent to an unlocked selection.
fn manual(db: &Connection, project: &str, session: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM council_workstream_manual WHERE session=session_id)
         FROM council_memberships WHERE project_id=? AND session_id=?",
        [project, session],
        |r| r.get(0),
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| SCOPE.into())
}

fn create(tx: &Transaction<'_>, project: &str, name: &str, pinned: bool) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    if tx
        .execute(
            "INSERT INTO council_workstreams(id,project,name,key,pinned) VALUES(?,?,?,?,?)
         ON CONFLICT(project,key) DO NOTHING",
            params![id, project, name, name.to_lowercase(), pinned],
        )
        .map_err(storage)?
        == 0
    {
        return Err(CONFLICT.into());
    }
    Ok(id)
}

fn require_stream(db: &Connection, project: &str, id: &str) -> Result<()> {
    db.query_row(
        "SELECT 1 FROM council_workstreams WHERE project=? AND id=?",
        [project, id],
        |_| Ok(()),
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| NOT_FOUND.into())
}

// Only touch the difference: dropping the last link also prunes an unpinned
// automatic label, so delete-and-reinsert would break stable identities.
fn replace(tx: &Transaction<'_>, session: &str, next: BTreeSet<String>) -> Result<bool> {
    let old: BTreeSet<_> = strings(
        tx,
        "SELECT stream FROM council_workstream_links WHERE session=?",
        session,
    )?
    .into_iter()
    .collect();
    for id in old.difference(&next) {
        tx.execute(
            "DELETE FROM council_workstream_links WHERE session=? AND stream=?",
            [session, id],
        )
        .map_err(storage)?;
    }
    for id in next.difference(&old) {
        tx.execute(
            "INSERT INTO council_workstream_links(session,stream) VALUES(?,?)",
            [session, id],
        )
        .map_err(storage)?;
    }
    Ok(old != next)
}

pub(super) fn apply(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let mut receipt = json!({"requestId":field(req,"requestId")?,"status":"saved"});
    let project = field(req, "projectId")?;
    let expected = req["revision"].as_i64().filter(|&n| n > 0).ok_or(INVALID)?;
    if revision(tx, project)? != expected {
        return Err(CONFLICT.into());
    }
    match field(req, "action")? {
        "create" => {
            receipt["entryId"] = create(tx, project, field(req, "name")?.trim(), true)?.into();
        }
        action @ ("rename" | "remove") => {
            let id = field(req, "id")?;
            require_stream(tx, project, id)?;
            tx.execute(
                "INSERT OR REPLACE INTO council_workstream_aliases(project,key,stream)
                 SELECT project,key,id FROM council_workstreams WHERE id=?",
                [id],
            )
            .map_err(storage)?;
            if action == "rename" {
                let name = field(req, "name")?.trim();
                if tx
                    .execute(
                        "UPDATE OR IGNORE council_workstreams SET name=?,key=?,pinned=1 WHERE id=?",
                        [name, &name.to_lowercase(), id],
                    )
                    .map_err(storage)?
                    == 0
                {
                    return Err(CONFLICT.into());
                }
            } else {
                tx.execute("DELETE FROM council_workstreams WHERE id=?", [id])
                    .map_err(storage)?;
            }
            receipt["entryId"] = id.into();
        }
        action @ ("set" | "reset") => {
            let session = field(req, "sessionId")?;
            manual(tx, project, session)?;
            if action == "set" {
                let mut selected = BTreeSet::new();
                for value in req["ids"].as_array().ok_or(INVALID)? {
                    let id = value.as_str().filter(|id| !id.is_empty()).ok_or(INVALID)?;
                    if !selected.insert(id.to_owned()) {
                        return Err(INVALID.into());
                    }
                    require_stream(tx, project, id)?;
                }
                replace(tx, session, selected)?;
                tx.execute(
                    "INSERT OR IGNORE INTO council_workstream_manual VALUES(?)",
                    [session],
                )
                .map_err(storage)?;
            } else {
                tx.execute(
                    "DELETE FROM council_workstream_manual WHERE session=?",
                    [session],
                )
                .map_err(storage)?;
            }
            receipt["sessionId"] = session.into();
        }
        _ => return Err(INVALID.into()),
    }
    bump(tx, project)?;
    Ok(receipt)
}

/// The caller compares the catalogue revision before applying its batch in
/// this transaction. Never allow model input to unlock or rename anything.
pub(super) fn suggest(
    tx: &Transaction<'_>,
    project: &str,
    session: &str,
    names: &[String],
) -> Result<()> {
    if manual(tx, project, session)? {
        return Ok(());
    }
    let mut next = BTreeSet::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() || raw.len() > 512 || raw.chars().any(char::is_control) {
            return Err(INVALID.into());
        }
        // Live names win when the user deliberately reuses an old spelling.
        let found: Option<Option<String>> = tx
            .query_row(
                "SELECT id,0 AS priority FROM council_workstreams WHERE project=?1 AND key=?2
             UNION ALL
             SELECT stream,1 FROM council_workstream_aliases WHERE project=?1 AND key=?2
             ORDER BY priority LIMIT 1",
                params![project, name.to_lowercase()],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        match found {
            Some(Some(id)) => {
                next.insert(id);
            }
            Some(None) => {}
            None => {
                next.insert(create(tx, project, name, false)?);
            }
        }
    }
    if replace(tx, session, next)? {
        bump(tx, project)?;
    }
    Ok(())
}
