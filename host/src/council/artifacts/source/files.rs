//! Historical write receipts, not readable files. Derive the version from the
//! committed tool argument, never from a mutable path or the last app artifact.
use super::{referenced, Connection, Digest, Run, Sha256, Value, Work};
use rusqlite::params;
use serde_json::json;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

const MAX_FILES: usize = 8;
const MAX_ARGS: usize = 128 * 1024;
const MAX_RESULT: usize = 8192;

pub(super) fn manifest(
    agent: &Connection,
    app: &Connection,
    work: &Work,
    run: &Run,
) -> Option<Vec<Value>> {
    let cwd = Path::new(run.cwd.as_deref()?);
    if !cwd.is_absolute() {
        return None;
    }
    // Do not pair by call ID alone, or accept tool-shaped user blocks. Count
    // *all* calls/results before filtering by tool name or success; an ID reused
    // even for a different tool in this run is ambiguous. Refuse a partial scan.
    let mut stmt = agent.prepare_cached(
        "WITH blocks AS MATERIALIZED (
            SELECT e.position,b.ordinal,b.tool_call_id,b.kind,b.tool_name='write' AS writing,
                   b.tool_name IN ('write','edit') AS file_tool,b.is_error
            FROM entries e JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position
            WHERE e.session_id=?1 AND e.run_id=?2 AND e.position<?3 AND e.position>(
                SELECT max(position) FROM entries WHERE session_id=?1 AND run_id=?2 AND entry_type='run_started')
              AND ((e.entry_type='assistant' AND e.role='assistant' AND b.kind='tool_call')
                OR (e.entry_type='tool' AND e.role='tool' AND b.kind='tool_result'))
              AND length(CAST(b.tool_call_id AS BLOB)) BETWEEN 1 AND 1024 LIMIT 257)
         SELECT c.position,c.ordinal,c.writing,r.position,r.ordinal
         FROM blocks c JOIN blocks r USING(tool_call_id)
         WHERE (SELECT count(*) FROM blocks)<=256 AND c.kind='tool_call' AND c.file_tool
           AND r.kind='tool_result' AND r.position>c.position AND coalesce(r.is_error,0)=0
           AND (SELECT count(*) FROM blocks b WHERE b.tool_call_id=c.tool_call_id)=2
         ORDER BY r.position DESC,r.ordinal DESC LIMIT 16").ok()?;
    let mut rows = stmt
        .query(params![run.session, work.run, run.terminal])
        .ok()?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    while let Some(row) = rows.next().ok()? {
        let write: bool = row.get(2).ok()?;
        // Agent omits is_error=false. Also require the built-in handler's
        // actual success receipt (not a lost-result placeholder or an error).
        let Some(Body::Text(result)) =
            body(agent, run, row.get(3).ok()?, row.get(4).ok()?, MAX_RESULT)
        else {
            continue;
        };
        let prefix = if write { "Written to " } else { "Edited " };
        let Some(path) = result.strip_prefix(prefix).and_then(|s| target(cwd, s)) else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        let name = path.file_name()?.to_str()?;
        if !safe_name(name) || deleted(app, work, name).ok()? {
            continue;
        }
        let mut item = json!({"name":name});
        // edit writes the transformed file, not the replacement argument.
        // Large arguments need no hydration to display the successful receipt.
        match body(agent, run, row.get(0).ok()?, row.get(1).ok()?, MAX_ARGS) {
            Some(Body::Large) => (),
            Some(Body::Args(args)) if target(cwd, &args.path).as_ref() == Some(&path) => {
                if write {
                    let Some(content) = args.content else {
                        continue;
                    };
                    item["bytes"] = content.len().into();
                    item["digest"] = format!("{:x}", Sha256::digest(content)).into();
                }
            }
            _ => continue,
        }
        items.push(item);
        if items.len() == MAX_FILES {
            break;
        }
    }
    items.reverse();
    (!items.is_empty()).then_some(items)
}

enum Body {
    Text(String),
    Args(Arguments),
    Large,
}

#[derive(serde::Deserialize)]
struct Arguments {
    path: String,
    content: Option<String>,
}

fn body(db: &Connection, run: &Run, position: i64, ordinal: i64, limit: usize) -> Option<Body> {
    let mut stmt = db.prepare_cached(
        "SELECT b.ordinal,b.kind,CASE
            WHEN b.kind='tool_call' AND length(CAST(b.arguments_json AS BLOB))<=?4 THEN b.arguments_json
            WHEN b.kind='tool_result' AND length(CAST(b.text AS BLOB))<=?4 THEN b.text END,
            c.content_id,c.encoding,c.byte_offset,c.byte_length,o.byte_length,o.sha256,o.sealed
         FROM message_blocks b JOIN entries e ON e.session_id=b.session_id AND e.position=b.entry_position
         LEFT JOIN content_references c ON c.session_id=e.session_id AND c.owner_kind='entry'
           AND c.owner_id=e.entry_id AND c.field='/content/'||b.ordinal||
               CASE b.kind WHEN 'tool_call' THEN '/args' ELSE '/content' END
         LEFT JOIN content_objects o ON o.id=c.content_id
         WHERE b.session_id=?1 AND b.entry_position=?2 AND b.ordinal=?3").ok()?;
    let mut rows = stmt
        .query(params![run.session, position, ordinal, limit as i64])
        .ok()?;
    let row = rows.next().ok()??;
    let call = row.get_ref(1).ok()?.as_str().ok()? == "tool_call";
    if call
        && row
            .get::<_, Option<i64>>(6)
            .ok()?
            .is_some_and(|len| len > limit as i64)
    {
        return (row.get::<_, bool>(9).ok()?
            && row.get::<_, i64>(5).ok()? == 0
            && row.get::<_, i64>(6).ok()? == row.get::<_, i64>(7).ok()?
            && matches!(
                row.get_ref(4).ok()?.as_str().ok()?,
                "json" | "tool_args_string_v1"
            ))
        .then_some(Body::Large);
    }
    let (codec, raw) = match referenced(db, row, limit)? {
        Some(sealed) => sealed,
        None => (if call { "json" } else { "text" }.into(), row.get(2).ok()?),
    };
    match codec.as_str() {
        "text" => Some(Body::Text(raw)),
        "json" if raw.trim_start().starts_with('"') => {
            serde_json::from_str(&serde_json::from_str::<String>(&raw).ok()?)
                .ok()
                .map(Body::Args)
        }
        "json" | "tool_args_string_v1" => serde_json::from_str(&raw).ok().map(Body::Args),
        _ => None,
    }
}

// Pure lexical checks only. No stat, canonicalization, link following, or
// interpretation of URLs, home-relative escapes or hidden configuration.
fn target(cwd: &Path, raw: &str) -> Option<PathBuf> {
    if raw.contains(char::is_control) || raw.starts_with('~') || raw.ends_with(['/', '\\']) {
        return None;
    }
    let path = Path::new(raw);
    let relative = if path.is_absolute() {
        path.strip_prefix(cwd).ok()?
    } else {
        path
    };
    let mut key = PathBuf::new();
    for part in relative.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(s)
                if !s.to_str()?.starts_with('.') && !s.to_str()?.contains([':', '\\']) =>
            {
                key.push(s)
            }
            _ => return None,
        }
    }
    key.file_name()?;
    Some(key)
}

fn safe_name(name: &str) -> bool {
    name.len() <= 255
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_. ()（）".contains(c))
        && !matches!(
            name.to_ascii_lowercase().rsplit('.').next(),
            Some("env" | "key" | "pem" | "p12" | "pfx" | "id_rsa" | "id_ed25519")
        )
        && !["私钥", "保密", "机密"].iter().any(|s| name.contains(s))
        && crate::council::gateway::history::clean_label(name) == name
}

// The GUI folds writes by thread/path, so a later deletion may now be
// attributed to a different run. A tombstone can only suppress a label.
fn deleted(db: &Connection, work: &Work, name: &str) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM artifacts a JOIN threads t ON t.id=a.thread_id
         WHERE coalesce(nullif(trim(t.agent_session_id),''),t.id)=?1 AND a.deleted_at IS NOT NULL
           AND a.path IS NOT NULL AND (a.path=?2 COLLATE NOCASE OR
               substr(replace(a.path,char(92),'/'),-length(?2)-1)='/'||?2 COLLATE NOCASE))",
    )?
    .query_row(params![work.session, name], |r| r.get(0))
}
