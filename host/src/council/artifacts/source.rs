//! Only committed host records. A file path (even one in a real artifact row)
//! is neither a grant to open a file nor evidence of the bytes a run produced.
mod files;

use super::{hash_fields, raster, Artifact, Work, MAX_ANSWER, MAX_BYTES, MAX_REPORT};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::Value;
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
            terminal(agent, work)
                .filter(|run| run.status == "completed")
                .is_some_and(|run| {
                    !run.non_question
                        || answer(agent, work, &run)
                            .is_some_and(|reply| crate::council::requires_answer(&reply.text))
                })
        })
    }

    // Reading a completed, non-question response is mandatory even for a
    // manual decision or an inline document. Whether that response can itself
    // be displayed as safe plain text is a separate decision.
    pub(super) fn output(&self, work: &Work) -> Option<Output<'_>> {
        self.collect(work, None)
    }

    // A board refresh needs only descriptors. Verify seals, framing and bounds
    // there, but reserve pixel allocation for an explicit preview or verdict.
    pub(super) fn projection(&self, work: &Work, row: &mut Value) -> Option<Output<'_>> {
        self.collect(work, Some(row))
    }

    fn collect(&self, work: &Work, projection: Option<&mut Value>) -> Option<Output<'_>> {
        if !work.current {
            return None;
        }
        let agent = self.agent.as_ref()?;
        let app = self.app.as_ref()?;
        let run = terminal(agent, work)?;
        if (work.failed && run.status == "completed") || !visible(app, work, &run).ok()? {
            return None;
        }
        // A successful write can precede a question, an unsafe reply or no
        // excerpt at all. It never participates in preview or build binding.
        let decode = projection.is_none();
        if let Some(row) = projection {
            row["runStatus"] = run.status.into();
            if work.can_write && run.status == "completed" {
                if let Some(items) = files::manifest(agent, app, work, &run) {
                    row["files"] = Value::Array(items);
                }
            }
        }
        if run.status != "completed" || !run.non_question {
            return None;
        }
        let Answer {
            mut entry,
            position,
            text,
            images,
        } = answer(agent, work, &run)?;
        let report = html_report(&text);
        if entry.is_empty()
            || (text.trim().is_empty() && images.is_empty())
            || images.len() > 2
            || crate::council::requires_answer(&text)
        {
            return None;
        }
        let mut pictures = Vec::new();
        if !images.is_empty() {
            // Don't transfer a judgement to a changed caption or a different
            // pair of versions, even if one of the two images stayed the same.
            entry = hash_fields(&["illustrated-v1", &entry, &text]);
            for ordinal in images {
                let image = picture(agent, &run, position, ordinal, decode)?;
                entry = hash_fields(&[&entry, &ordinal.to_string(), image.mime, &image.digest]);
                pictures.push(image);
            }
        }
        let document =
            if pictures.is_empty() && report.is_none() && text.contains("```futureos-document") {
                // A damaged or unavailable document must not become a plain-text
                // delivery consisting of the publication receipt itself.
                Some(super::document::candidate(
                    work,
                    &entry,
                    &text,
                    run.cwd.as_deref(),
                    decode,
                )?)
            } else {
                None
            };
        Some(Output {
            app,
            document,
            entry,
            text,
            report,
            pictures,
        })
    }
}

pub(super) struct Output<'a> {
    app: &'a Connection,
    document: Option<Artifact>,
    entry: String,
    text: String,
    report: Option<String>,
    pictures: Vec<raster::Picture>,
}

// The deliverable the user reads is one fenced ```html page in the final reply.
// When present it is the only candidate: the report is the result, not one of
// several files to compare.
pub(in crate::council) fn html_report(text: &str) -> Option<String> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(language) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        if !language.trim().eq_ignore_ascii_case("html") {
            continue;
        }
        let mut body = String::new();
        let mut closed = false;
        for inner in lines.by_ref() {
            if inner.trim() == "```" {
                closed = true;
                break;
            }
            body.push_str(inner);
            body.push('\n');
        }
        let body = body.trim();
        if closed && !body.is_empty() && body.len() <= MAX_REPORT {
            return Some(body.to_owned());
        }
    }
    None
}

impl Output<'_> {
    pub(super) fn candidates(self, work: &Work) -> Vec<Artifact> {
        if let Some(document) = self.document {
            return vec![document];
        }
        if let Some(report) = self.report {
            if let Some(mut page) = Artifact::html(
                work,
                "report",
                &self.entry,
                "成果报告 / Report".into(),
                report,
            ) {
                // Display metadata only: preserve the identity of already bound reports.
                if let Some(title) = page.content.split_once("<title>")
                    .and_then(|(_, tail)| tail.split_once("</title>"))
                    .map(|(title, _)| title.trim())
                    .filter(|t| !t.is_empty() && t.len() <= 256 && !t.chars().any(|c| c.is_control() || matches!(c, '<'|'>'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))) {
                    page.title = title.into();
                }
                return vec![page];
            }
        }
        let mut items = inline(self.app, work).unwrap_or_default();
        if let Some(answer) = Artifact::new(
            work,
            "answer",
            &self.entry,
            if self.pictures.is_empty() {
                "最终答复 / Final reply"
            } else {
                "配文 / Caption"
            }
            .into(),
            self.text,
        ) {
            items.push(answer);
        }
        for (index, image) in self.pictures.into_iter().enumerate() {
            items.push(image.artifact(work, &self.entry, index + 1));
        }
        items
    }
}

struct Run {
    session: rusqlite::types::Value,
    cwd: Option<String>,
    status: &'static str,
    terminal: i64,
    non_question: bool,
    database: String,
    generation: String,
}

// Match gateway::run_key, including the Agent database identity. Session and
// run alone are insufficient after an Agent data-root switch.
fn terminal(db: &Connection, work: &Work) -> Option<Run> {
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
    let (session, cwd): (rusqlite::types::Value, Option<String>) = db
        .query_one(
            "SELECT id,CASE WHEN length(CAST(cwd AS BLOB)) BETWEEN 1 AND 8192 THEN cwd END
             FROM sessions WHERE id IN (?1,?2) AND revision>=0
               AND NOT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id IN (?1,?2))
               AND NOT EXISTS(SELECT 1 FROM legacy_imports WHERE session_id IN (?1,?2) AND status!='imported')",
            params![
                work.session,
                native.as_ref().map(|v| v.as_bytes().as_slice())
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let (terminal, non_question, status, state): (_, _, String, String) = db.query_row(
        "SELECT e.position,coalesce(json_type(e.content_json,'$.offers_choice'),'false')='false',
                r.status,json_extract(e.content_json,'$.state')
         FROM runs r JOIN entries e ON e.session_id=r.session_id AND e.run_id=r.run_id
         WHERE r.session_id=?1 AND r.run_id=?2
           AND e.entry_type='run_terminal' AND json_extract(e.content_json,'$.run_id')=?2
           AND (r.status!='completed' OR (coalesce(r.error,'')=''
                AND json_extract(e.content_json,'$.error') IS NULL
                AND json_extract(e.content_json,'$.truncation') IS NULL
                AND json_extract(e.content_json,'$.interruption_cause') IS NULL))
           AND e.position=(SELECT max(position) FROM entries WHERE session_id=?1 AND run_id=?2 AND entry_type IN ('run_started','run_terminal','run_stop_requested'))",
        params![session,work.run], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).ok()?;
    // Agent sqlite_store::transcript normalizes marker states in the runs
    // index. Require both facts, not a session badge or a human verdict.
    let status = match (status.as_str(), state.as_str()) {
        ("completed", "completed") => "completed",
        ("failed", "error" | "failed") => "failed",
        ("interrupted", "incomplete" | "interrupted" | "interrupted_by_restart") => "interrupted",
        ("cancelled", "cancelled") | ("withdrawn", "cancelled_before_start" | "withdrawn") => {
            "cancelled"
        }
        _ => return None,
    };
    Some(Run {
        session,
        cwd,
        status,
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
            AND NOT EXISTS(SELECT 1 FROM workspaces WHERE path=?6 AND (deleted_at IS NOT NULL OR archived_at IS NOT NULL))
            AND NOT EXISTS(SELECT 1 FROM runs r LEFT JOIN threads t ON t.id=r.thread_id
              WHERE r.id=?4 AND (t.id IS NULL OR coalesce(nullif(t.agent_session_id,''),t.id)!=?1
                     OR r.archived_at IS NOT NULL OR (r.status!=?5 AND NOT
                        (?5='interrupted' AND r.status IN ('failed','cancelled')))))
            AND NOT EXISTS(SELECT 1 FROM threads t
              LEFT JOIN workspaces w ON w.id=t.workspace_id
              LEFT JOIN thread_sources s ON s.thread_id=t.id
              WHERE coalesce(nullif(trim(t.agent_session_id),''),t.id)=?1
              AND (t.status!='active' OR t.readonly!=0 OR t.deleted_at IS NOT NULL OR t.archived_at IS NOT NULL
                   OR w.id IS NULL OR w.deleted_at IS NOT NULL OR w.archived_at IS NOT NULL
                   OR (s.thread_id IS NOT NULL AND (s.session_id!=?1 OR s.database_id!=?2 OR s.restore_generation!=?3))))"
    )?.query_row(params![work.session,run.database,run.generation,work.run,run.status,run.cwd],|r|r.get(0))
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

struct Answer {
    entry: String,
    position: i64,
    text: String,
    images: Vec<i64>,
}

// The last assistant output of this run, not the latest message in the session
// or an excerpt in the Council ledger. Do not fall back past a tool call.
fn answer(db: &Connection, work: &Work, run: &Run) -> Option<Answer> {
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
    // A reply may carry a 256 KiB report page plus surrounding prose; any
    // other reply keeps the 64 KiB answer budget. Plain text artifacts keep
    // their own 64 KiB bound in Artifact::new.
    let limit = MAX_ANSWER;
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
        .query(params![run.session, position, limit as i64])
        .ok()?;
    let mut text = String::new();
    let mut images = Vec::new();
    let mut next = 0;
    while let Some(row) = rows.next().ok()? {
        if next >= 32 || row.get::<_, i64>(0).ok()? != next {
            return None;
        }
        next += 1;
        match row.get::<_, String>(1).ok()?.as_str() {
            "reasoning" => continue,
            "image_url" | "image" => {
                images.push(next - 1);
                continue;
            }
            "text" => (),
            _ => return None,
        }
        let part = match referenced(db, row, limit - text.len())? {
            Some((encoding, body)) if encoding == "text" => body,
            Some(_) => return None,
            None => row.get::<_, String>(2).ok()?,
        };
        if part.len() > limit - text.len() {
            return None;
        }
        text.push_str(&part);
    }
    if text.len() > MAX_BYTES && (text.len() > limit || html_report(&text).is_none()) {
        return None;
    }
    Some(Answer {
        entry,
        position,
        text,
        images,
    })
}

// Agent stores image_url as an object (or an older string), image.data
// as a string. Above 4 KiB these exact fields are independently sealed.
// Never hydrate other extension fields, attachments, or provider metadata.
fn picture(
    db: &Connection,
    run: &Run,
    position: i64,
    ordinal: i64,
    decode: bool,
) -> Option<raster::Picture> {
    let mut stmt = db.prepare_cached(
        "SELECT b.ordinal,b.kind,b.metadata_json,
            c.content_id,c.encoding,c.byte_offset,c.byte_length,o.byte_length,o.sha256,o.sealed
         FROM message_blocks b JOIN entries e ON e.session_id=b.session_id AND e.position=b.entry_position
         LEFT JOIN content_references c ON c.session_id=e.session_id AND c.owner_kind='entry'
            AND c.owner_id=e.entry_id AND c.field='/content/'||b.ordinal||
                CASE b.kind WHEN 'image_url' THEN '/image_url' ELSE '/data' END
         LEFT JOIN content_objects o ON o.id=c.content_id
         WHERE b.session_id=?1 AND b.entry_position=?2 AND b.ordinal=?3
           AND b.text IS NULL AND length(CAST(b.metadata_json AS BLOB))<=8192").ok()?;
    let mut rows = stmt.query(params![run.session, position, ordinal]).ok()?;
    let row = rows.next().ok()??;
    let image = raster::parse(
        row.get_ref(1).ok()?.as_str().ok()?,
        row.get_ref(2).ok()?.as_str().ok()?,
        referenced(db, row, raster::MAX_FIELD)?,
        decode,
    )?;
    rows.next().ok()?.is_none().then_some(image)
}

// Both queries above select the same reference columns. Malformed references
// must fail closed, never fall back to an inline placeholder.
fn referenced(
    db: &Connection,
    row: &rusqlite::Row<'_>,
    limit: usize,
) -> Option<Option<(String, String)>> {
    let Some(id) = row.get::<_, Option<i64>>(3).ok()? else {
        return Some(None);
    };
    let len = usize::try_from(row.get::<_, i64>(6).ok()?).ok()?;
    if row.get::<_, i64>(5).ok()? != 0
        || len as i64 != row.get::<_, i64>(7).ok()?
        || len > limit
        || !row.get::<_, bool>(9).ok()?
    {
        return None;
    }
    Some(Some((
        row.get(4).ok()?,
        sealed_text(db, id, len, &row.get::<_, String>(8).ok()?)?,
    )))
}

fn sealed_text(db: &Connection, id: i64, len: usize, digest: &str) -> Option<String> {
    let mut stmt = db
        .prepare_cached(
            "SELECT s.byte_offset,CASE WHEN length(CAST(s.body AS BLOB))<=65536 THEN CAST(s.body AS BLOB) END,coalesce(c.encoding,'text')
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

#[test]
fn a_sealed_caption_with_non_text_encoding_cannot_use_legacy_fallback() {
    use crate::test_support::agent::TestHome;
    use future_agent::{Manager, Session, SessionEntry};
    use serde_json::json;

    let _home = TestHome::new("proof-caption-codec");
    let manager = Manager::new(crate::future_home_root().join("agent/sessions"));
    manager.initialize().unwrap();
    let db = Connection::open(manager.database_path()).unwrap();
    let database: String = db
        .query_row(
            "SELECT value FROM storage_meta WHERE key='database_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut session = Session::new(".", "synthetic");
    let work = Work {
        id: "layout".into(),
        session: session.id.clone(),
        run: format!(
            "council_{}",
            hash_fields(&[&database, &session.id, "print"])
        ),
        request: "print".into(),
        current: true,
        failed: false,
        can_write: false,
        build: None,
        binding: None,
    };
    let mut reply =
        SessionEntry::new_assistant(json!([{"type":"text","text":"Print layout"}]), vec![]);
    reply.meta = Some(json!({"run_id":work.run}));
    session.entries.extend([
        SessionEntry::session_info(
            json!({"cwd":".","model":"synthetic"}),
            String::new(),
            String::new(),
        ),
        SessionEntry::run_started(&work.run, 1),
        reply,
        SessionEntry::run_terminal(&work.run, "completed", 1, 1, None),
    ]);
    manager.save(&session).unwrap();
    let run = terminal(&db, &work).unwrap();
    assert_eq!(answer(&db, &work, &run).unwrap().text, "Print layout");
    // Leave both the original body and its seal intact. Only the codec is
    // wrong; even a nonempty legacy column must not override the reference.
    assert_eq!(
        db.execute(
            "UPDATE message_blocks SET text='fallback' WHERE kind='text'",
            []
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.execute(
            "UPDATE content_references SET encoding='json' WHERE field='/content/0/text'",
            []
        )
        .unwrap(),
        1
    );
    assert!(answer(&db, &work, &run).is_none());
    db.execute(
        "UPDATE content_references SET encoding='text' WHERE field='/content/0/text'",
        [],
    )
    .unwrap();
    assert_eq!(answer(&db, &work, &run).unwrap().text, "Print layout");
}
