//! Only committed host records. A file path (even one in a real artifact row)
//! is neither a grant to open a file nor evidence of the bytes a run produced.
use super::{Artifact, Work, MAX_BYTES};
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{io::Read, time::Duration};

pub(super) struct Sources {
    agent: Option<Connection>,
    app: Option<Connection>,
}

fn reader(dir: &str, name: &str) -> Option<Connection> {
    let root = crate::future_home_root();
    if root.is_symlink() {
        return None;
    }
    // Resolve only the trusted home prefix (e.g. macOS /var). No wire value
    // participates in a filename, SQLite URI, or database selection.
    let dir = root.canonicalize().ok()?.join(dir);
    let path = dir.join(name);
    if dir.is_symlink()
        || path.is_symlink()
        || !path.is_file()
        || ["-wal", "-shm", "-journal"]
            .iter()
            .any(|suffix| dir.join(format!("{name}{suffix}")).is_symlink())
    {
        return None;
    }
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    db.execute_batch("PRAGMA trusted_schema=OFF; BEGIN DEFERRED")
        .ok()?;
    Some(db)
}

impl Sources {
    pub(super) fn open() -> Self {
        Self {
            agent: reader("agent", "agent.db"),
            app: reader("app", "app.db"),
        }
    }

    // A request for a decision is not a defective delivery. Prefer the
    // committed marker, also inspect replies written without that marker.
    pub(super) fn is_question(&self, work: &Work) -> bool {
        self.agent.as_ref().is_some_and(|agent| {
            completed(agent, work).is_some_and(|run| {
                !run.non_question
                    || answer(agent, work, &run)
                        .is_some_and(|(_, text)| future_agent::prompt::reply_offers_choice(&text))
            })
        })
    }

    // Reading a completed, non-question response is mandatory even for a
    // manual decision or an inline document. Whether that response can itself
    // be displayed as safe plain text is a separate decision.
    pub(super) fn output(&self, work: &Work) -> Option<Output<'_>> {
        if !work.current {
            return None;
        }
        let agent = self.agent.as_ref()?;
        let app = self.app.as_ref()?;
        let run = completed(agent, work)?;
        if !run.non_question || !visible(app, work, &run).ok()? {
            return None;
        }
        let (entry, text) = answer(agent, work, &run)?;
        if text.trim().is_empty() || future_agent::prompt::reply_offers_choice(&text) {
            return None;
        }
        Some(Output { app, entry, text })
    }
}

pub(super) struct Output<'a> {
    app: &'a Connection,
    entry: String,
    text: String,
}

impl Output<'_> {
    pub(super) fn candidates(self, work: &Work) -> Vec<Artifact> {
        let mut items = inline(self.app, work).unwrap_or_default();
        if let Some(answer) = Artifact::new(
            work,
            "answer",
            &self.entry,
            "最终答复 / Final reply".into(),
            self.text,
        ) {
            items.push(answer);
        }
        items
    }
}

struct Run {
    session: rusqlite::types::Value,
    terminal: i64,
    non_question: bool,
    database: String,
    generation: String,
}

// Match gateway::run_key, including the Agent database identity. Session and
// run alone are insufficient after an Agent data-root switch.
fn completed(db: &Connection, work: &Work) -> Option<Run> {
    let (database, generation): (String, String) = db
        .query_row(
            "SELECT value,(SELECT value FROM storage_meta WHERE key='restore_generation')
             FROM storage_meta WHERE key='database_id'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    if database.is_empty()
        || work.run
            != format!(
                "council_{}",
                super::hash_fields(&[&database, &work.session, &work.request])
            )
    {
        return None;
    }
    let native = uuid::Uuid::parse_str(&work.session)
        .ok()
        .filter(|v| v.to_string() == work.session);
    // Native session ids are BLOBs, historical ones opaque TEXT. Fail on an
    // ambiguous identity, a deleted session, or a missing terminal marker.
    let session: rusqlite::types::Value = db
        .query_one(
            "SELECT id FROM sessions WHERE id IN (?1,?2) AND revision>=0
               AND NOT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id IN (?1,?2))
               AND NOT EXISTS(SELECT 1 FROM legacy_imports WHERE session_id IN (?1,?2) AND status!='imported')",
            params![
                work.session,
                native.as_ref().map(|v| v.as_bytes().as_slice())
            ],
            |r| r.get(0),
        )
        .ok()?;
    let (terminal, non_question) = db.query_row(
        "SELECT e.position,coalesce(json_type(e.content_json,'$.offers_choice'),'false')='false' FROM runs r JOIN entries e ON e.session_id=r.session_id AND e.run_id=r.run_id
         WHERE r.session_id=?1 AND r.run_id=?2 AND r.status='completed' AND coalesce(r.error,'')=''
           AND e.entry_type='run_terminal' AND json_extract(e.content_json,'$.run_id')=?2
           AND json_extract(e.content_json,'$.state')='completed'
           AND json_extract(e.content_json,'$.error') IS NULL
           AND json_extract(e.content_json,'$.truncation') IS NULL
           AND json_extract(e.content_json,'$.interruption_cause') IS NULL
           AND e.position=(SELECT max(position) FROM entries WHERE session_id=?1 AND run_id=?2 AND entry_type IN ('run_started','run_terminal','run_stop_requested'))",
        params![session,work.run], |r| Ok((r.get(0)?,r.get(1)?))).ok()?;
    Some(Run {
        session,
        terminal,
        non_question,
        database,
        generation,
    })
}

// Like gateway::visible, permit a session with no GUI mirror, but never
// bypass a pending deletion, archived mirror, or foreign database binding
// by switching from the inline store to the Agent's answer.
fn visible(db: &Connection, work: &Work, run: &Run) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT NOT EXISTS(SELECT 1 FROM agent_delete_outbox WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM runs r LEFT JOIN threads t ON t.id=r.thread_id
              WHERE r.id=?4 AND (t.id IS NULL OR coalesce(nullif(t.agent_session_id,''),t.id)!=?1
                     OR r.archived_at IS NOT NULL OR r.status!='completed'))
            AND NOT EXISTS(SELECT 1 FROM threads t
              LEFT JOIN workspaces w ON w.id=t.workspace_id
              LEFT JOIN thread_sources s ON s.thread_id=t.id
              WHERE (t.agent_session_id=?1 OR (t.id=?1 AND coalesce(t.agent_session_id,'')=''))
              AND (t.status!='active' OR t.readonly!=0 OR t.deleted_at IS NOT NULL OR t.archived_at IS NOT NULL
                   OR w.id IS NULL OR w.deleted_at IS NOT NULL OR w.archived_at IS NOT NULL
                   OR (s.thread_id IS NOT NULL AND (s.session_id!=?1 OR s.database_id!=?2 OR s.restore_generation!=?3))))"
    )?.query_row(params![work.session,run.database,run.generation,work.run],|r|r.get(0))
}

// store::list_artifacts in workspace mode loads every thread's full bodies.
// Apply the ownership and byte limits *before* materializing any body instead.
fn inline(db: &Connection, work: &Work) -> rusqlite::Result<Vec<Artifact>> {
    let mut stmt = db.prepare_cached(
        "SELECT a.id,a.title,a.content FROM artifacts a
         JOIN runs r ON r.id=a.run_id AND r.thread_id=a.thread_id
         JOIN threads t ON t.id=r.thread_id AND t.workspace_id=a.workspace_id
         WHERE a.run_id=?1 AND coalesce(nullif(t.agent_session_id,''),t.id)=?2
           AND r.archived_at IS NULL AND r.status='completed'
           AND a.deleted_at IS NULL AND a.path IS NULL AND a.content_storage='inline'
           AND a.artifact_type IN ('text','text/plain','document','markdown')
           AND length(CAST(a.content AS BLOB)) BETWEEN 1 AND ?3
           AND length(CAST(a.title AS BLOB)) BETWEEN 1 AND 256
           AND length(CAST(a.id AS BLOB)) BETWEEN 1 AND 128
         ORDER BY a.updated_at DESC,a.id LIMIT 4",
    )?;
    let rows = stmt.query_map(params![work.run, work.session, MAX_BYTES as i64], |r| {
        let id: String = r.get(0)?;
        Ok(Artifact::new(work, "inline", &id, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

// The last assistant output of this run, not the latest message in the session
// or an excerpt in the Council ledger. Do not fall back past a tool call.
fn answer(db: &Connection, work: &Work, run: &Run) -> Option<(String, String)> {
    let (position, entry): (i64, String) = db
        .query_row(
            "SELECT position,hex(entry_id) FROM entries WHERE session_id=?1 AND run_id=?2
           AND entry_type='assistant' AND role='assistant' AND position=(
             SELECT max(position) FROM entries WHERE session_id=?1 AND run_id=?2
                 AND entry_type IN ('user','assistant','tool')) AND position<?3
           AND position>(SELECT max(position) FROM entries WHERE session_id=?1 AND run_id=?2 AND entry_type='run_started')",
            params![run.session, work.run, run.terminal],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let mut stmt = db.prepare_cached(
        "SELECT b.ordinal,b.kind,
            CASE WHEN b.kind='text' AND length(CAST(b.text AS BLOB))<=?3 THEN b.text END,
            c.content_id,c.encoding,c.byte_offset,c.byte_length,o.byte_length,o.sha256,o.sealed
         FROM message_blocks b JOIN entries e ON e.session_id=b.session_id AND e.position=b.entry_position
         LEFT JOIN content_references c ON b.kind='text' AND c.session_id=e.session_id AND c.owner_kind='entry'
            AND c.owner_id=e.entry_id AND c.field='/content/'||b.ordinal||'/text'
         LEFT JOIN content_objects o ON o.id=c.content_id
         WHERE b.session_id=?1 AND b.entry_position=?2 ORDER BY b.ordinal LIMIT 33").ok()?;
    let mut rows = stmt
        .query(params![run.session, position, MAX_BYTES as i64])
        .ok()?;
    let mut text = String::new();
    let mut next = 0;
    while let Some(row) = rows.next().ok()? {
        if next >= 32 || row.get::<_, i64>(0).ok()? != next {
            return None;
        }
        next += 1;
        match row.get::<_, String>(1).ok()?.as_str() {
            "reasoning" => continue,
            "text" => (),
            _ => return None,
        }
        let part = if let Some(id) = row.get::<_, Option<i64>>(3).ok()? {
            let len = usize::try_from(row.get::<_, i64>(6).ok()?).ok()?;
            if row.get::<_, String>(4).ok()? != "text"
                || row.get::<_, i64>(5).ok()? != 0
                || len as i64 != row.get::<_, i64>(7).ok()?
                || len > MAX_BYTES - text.len()
                || !row.get::<_, bool>(9).ok()?
            {
                return None;
            }
            sealed_text(db, id, len, &row.get::<_, String>(8).ok()?)?
        } else {
            row.get::<_, String>(2).ok()?
        };
        if part.len() > MAX_BYTES - text.len() {
            return None;
        }
        text.push_str(&part);
    }
    Some((entry, text))
}

fn sealed_text(db: &Connection, id: i64, len: usize, digest: &str) -> Option<String> {
    let mut stmt = db
        .prepare_cached(
            "SELECT s.byte_offset,CAST(s.body AS BLOB),coalesce(c.encoding,'text')
         FROM content_segments s LEFT JOIN content_compressed c ON c.content_id=s.content_id
         WHERE s.content_id=? ORDER BY s.byte_offset LIMIT 1025",
        )
        .ok()?;
    let mut rows = stmt.query([id]).ok()?;
    let mut text = String::with_capacity(len);
    while let Some(row) = rows.next().ok()? {
        let offset = text.len();
        if row.get::<_, i64>(0).ok()? != offset as i64 {
            return None;
        }
        let raw = row.get_ref(1).ok()?.as_blob().ok()?;
        match row.get_ref(2).ok()?.as_str().ok()? {
            "text" => text.push_str(std::str::from_utf8(raw).ok()?),
            // An Agent maintenance sweep can compress a sealed object. Cap
            // output independently of its header and verify the original seal.
            "gzip" => {
                flate2::read::MultiGzDecoder::new(raw)
                    .take((len - offset + 1) as u64)
                    .read_to_string(&mut text)
                    .ok()?;
            }
            _ => return None,
        }
        if text.len() <= offset || text.len() > len {
            return None;
        }
    }
    (text.len() == len && format!("{:x}", Sha256::digest(text.as_bytes())) == digest)
        .then_some(text)
}
