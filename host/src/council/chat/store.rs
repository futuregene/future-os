//! One chronological index over native turns and the existing Council ledger.
//! A cursor is a sequence number, not an offset or a millisecond timestamp:
//! ties, later replies, and deletion of the boundary row must all be harmless.
mod cards;
mod refs;
mod remove;
pub(in crate::council) use remove::remove;
#[cfg(test)]
mod tests;

use super::super::{field, require_enabled, storage, Result, INVALID, SCOPE, STORAGE};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};

const SIZE: usize = 40;
const STALE: &str = "COUNCIL_STALE";

// Install the triggers and import existing records once, under the same lock.
// On deletion the empty (time, sequence) key survives, not the ID or body.
const SCHEMA: &str = "
    CREATE TABLE council_chat_timeline(
        seq INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL,
        entry_id TEXT UNIQUE REFERENCES council_entries(id) ON DELETE SET NULL,
        chat_id TEXT UNIQUE REFERENCES council_chat_messages(id) ON DELETE SET NULL);
    CREATE INDEX council_chat_time ON council_chat_timeline(at_ms,seq)
        WHERE entry_id IS NOT NULL OR chat_id IS NOT NULL;
    CREATE TABLE council_chat_work_quotes(
        entry TEXT PRIMARY KEY REFERENCES council_entries(id) ON DELETE CASCADE,
        refs TEXT NOT NULL);
    INSERT INTO council_chat_timeline(at_ms,entry_id)
        SELECT coalesce(h.created_ms,e.updated_at_ms), e.id
        FROM council_entries e LEFT JOIN council_handoffs h ON h.work=e.id ORDER BY e.rowid;
    INSERT INTO council_chat_timeline(at_ms,chat_id)
        SELECT created_ms,id FROM council_chat_messages ORDER BY seq;
    CREATE TRIGGER council_chat_entry AFTER INSERT ON council_entries BEGIN
        INSERT INTO council_chat_timeline(at_ms,entry_id) VALUES(NEW.updated_at_ms,NEW.id);
    END;
    CREATE TRIGGER council_chat_handoff AFTER INSERT ON council_handoffs BEGIN
        UPDATE council_chat_timeline SET at_ms=NEW.created_ms WHERE entry_id=NEW.work;
    END;
    CREATE TRIGGER council_chat_turn AFTER INSERT ON council_chat_messages BEGIN
        INSERT INTO council_chat_timeline(at_ms,chat_id) VALUES(NEW.created_ms,NEW.id);
    END;

    -- Reads, search, jump and quote validation share the same live boundary.
    -- In particular a moved conversation cannot carry an old reply across projects.
    CREATE VIEW council_chat_visible AS
        SELECT t.seq,t.at_ms,t.chat_id,t.entry_id,coalesce(c.id,'entry:'||e.id) AS id,
               coalesce(c.revision,e.revision) AS revision,
               coalesce(c.role,CASE e.kind WHEN 'result' THEN 'assistant' ELSE 'user' END) AS role,
               coalesce(c.body,e.body) AS body,coalesce(c.project_id,e.project_id) AS project_id,
               coalesce(p.paused,0) AS paused,
               coalesce(c.reply_to,CASE WHEN e.kind='result' THEN coalesce(original.message,'entry:'||e.source_id) END) AS reply_to,
               coalesce(c.quotes,q.refs,'[]') AS refs,coalesce(c.cards,'[]') AS cards,
               coalesce(c.state,CASE WHEN e.status IN ('pending','failed','unknown') THEN e.status ELSE 'sent' END) AS state,
               e.kind,e.source_id,e.build_id,e.session_id,e.run_id,delegation.message AS original_message
        FROM council_chat_timeline t
        LEFT JOIN council_chat_messages c ON c.id=t.chat_id
        LEFT JOIN council_entries e ON e.id=t.entry_id
        LEFT JOIN council_chat_work_quotes q ON q.entry=e.id
        LEFT JOIN council_projects p ON p.id=coalesce(c.project_id,e.project_id)
        LEFT JOIN council_memberships m ON m.session_id=e.session_id
        LEFT JOIN council_entries parent ON parent.id=e.source_id
        LEFT JOIN council_chat_delegations original ON original.request=parent.request_id
        LEFT JOIN council_chat_delegations delegation ON delegation.request=e.request_id
        WHERE (t.entry_id IS NOT NULL OR t.chat_id IS NOT NULL)
          AND (c.id IS NOT NULL OR e.id IS NOT NULL)
          AND (coalesce(c.project_id,e.project_id) IS NULL OR p.id IS NOT NULL)
          AND (e.session_id IS NULL OR m.project_id IS e.project_id)
          AND (e.source_id IS NULL AND (e.kind IS NULL OR e.kind NOT IN ('result','feedback'))
               OR parent.kind='work' AND parent.project_id IS e.project_id
                  AND parent.session_id IS e.session_id AND (e.kind='work' OR parent.run_id IS e.run_id));";

pub(super) fn init(db: &Connection) -> Result<()> {
    let guard = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()
        .map_err(storage)?;
    let installed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='council_chat_timeline' AND type='table')",
        [], |row| row.get(0),
    ).map_err(storage)?;
    if !installed {
        db.execute_batch(SCHEMA).map_err(storage)?;
    }
    // A terminal observation can land after the user cleared the timeline.
    // Keep the work ledger intact without resurrecting a detached reply or
    // an answer to the removed work as a new chat message.
    db.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS council_chat_skip_detached AFTER INSERT ON council_chat_timeline
         WHEN NEW.entry_id IS NOT NULL AND EXISTS(
             SELECT 1 FROM council_entries e WHERE e.id=NEW.entry_id
             AND e.kind IN ('work','result') AND e.source_id IS NOT NULL
             AND NOT EXISTS(SELECT 1 FROM council_chat_timeline WHERE entry_id=e.source_id))
         BEGIN UPDATE council_chat_timeline SET entry_id=NULL WHERE seq=NEW.seq; END;",
    ).map_err(storage)?;
    if let Some(tx) = guard {
        tx.commit().map_err(storage)?;
    }
    Ok(())
}

struct Message {
    key: (i64, i64),
    id: String,
    revision: i64,
    role: String,
    text: String,
    project: Option<String>,
    paused: bool,
    reply: Option<String>,
    state: String,
    refs: String,
    cards: String,
    kind: Option<String>,
    source: Option<String>,
    build: Option<String>,
    session: Option<String>,
    run: Option<String>,
}

impl Message {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            key: (row.get("at_ms")?, row.get("seq")?),
            id: row.get("id")?,
            revision: row.get("revision")?,
            role: row.get("role")?,
            text: row.get("body")?,
            project: row.get("project_id")?,
            paused: row.get("paused")?,
            reply: row.get("reply_to")?,
            state: row.get("state")?,
            refs: row.get("refs")?,
            cards: row.get("cards")?,
            kind: row.get("kind")?,
            source: row.get("source_id")?,
            build: row.get("build_id")?,
            session: row.get("session_id")?,
            run: row.get("run_id")?,
        })
    }

    fn project(&self, db: &Connection, view: &Value) -> Result<Value> {
        let mut value = json!({"id":self.id,"revision":self.revision,"role":self.role,
            "text":self.text,"atMs":self.key.0,"state":self.state});
        if let Some(id) = &self.project {
            value["projectId"] = json!(id);
        }
        if let Some(id) = &self.reply {
            let original = if self.kind.as_deref() == Some("result") && id.starts_with("entry:") {
                super::returns::root(db, self.source.as_deref().ok_or(STORAGE)?)?
            } else {
                None
            };
            let target = original.as_deref().unwrap_or(id);
            if lookup(db, target)?.is_some() {
                value["replyTo"] = json!(target);
            }
        }
        let quotes = refs::visible(db, self)?;
        if !quotes.is_empty() {
            value["quotes"] = Value::Array(quotes);
        }
        let cards = cards::project(db, view, self)?;
        if !cards.is_empty() {
            value["cards"] = Value::Array(cards);
        }
        Ok(value)
    }
}

fn lookup(db: &Connection, id: &str) -> Result<Option<Message>> {
    let (sql, key) = match id.strip_prefix("entry:") {
        Some(entry) => ("SELECT * FROM council_chat_visible WHERE entry_id=?", entry),
        None => ("SELECT * FROM council_chat_visible WHERE chat_id=?", id),
    };
    db.prepare_cached(sql)
        .map_err(storage)?
        .query_row([key], Message::read)
        .optional()
        .map_err(storage)
}

pub(super) fn quotes(db: &Connection, quotes: &Value, project: Option<&str>) -> Result<Vec<Value>> {
    let (scope, items) = refs::validate(db, quotes)?;
    if !items.is_empty() && scope.as_deref() != project {
        return Err(SCOPE.into());
    }
    Ok(items)
}

pub(super) fn quote_project(db: &Connection, quotes: &Value) -> Result<Option<String>> {
    refs::validate(db, quotes).map(|(project, _)| project)
}

pub(super) fn remember_work(tx: &Transaction<'_>, entry: &str, quotes: &Value) -> Result<()> {
    if quotes.is_null() || quotes.as_array().is_some_and(Vec::is_empty) {
        return Ok(());
    }
    let work = lookup(tx, &format!("entry:{entry}"))?.ok_or(STALE)?;
    if work.kind.as_deref() != Some("work") {
        return Err(INVALID.into());
    }
    // Dispatch already authorized the destination. The one non-equal scope
    // it allows is an unassigned conversation starting a new private job.
    if quote_project(tx, quotes)?.is_some_and(|p| Some(p) != work.project) {
        return Err(SCOPE.into());
    }
    tx.execute(
        "INSERT INTO council_chat_work_quotes(entry,refs) VALUES(?,?)",
        params![entry, quotes.to_string()],
    )
    .map_err(storage)?;
    Ok(())
}

#[derive(Default)]
struct Filter<'a> {
    project: Option<&'a str>,
    query: Option<&'a str>,
    day: Option<&'a str>,
    around: Option<&'a str>,
    before: Option<i64>,
}

impl<'a> Filter<'a> {
    fn parse(req: &'a Value) -> Result<Self> {
        // A board may focus one project, but its chat is always the whole thread.
        if req["op"] != "chatHistory" {
            return Ok(Self::default());
        }
        let optional = |key| req.get(key).map(|_| field(req, key)).transpose();
        let before = req
            .get("before")
            .map(|v| {
                v.as_i64()
                    .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                    .ok_or(INVALID)
            })
            .transpose()?;
        let around = optional("around")?;
        let day = optional("day")?;
        if (before.is_some() && around.is_some())
            || day.is_some_and(|s| {
                s.len() != 10 || chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err()
            })
        {
            return Err(INVALID.into());
        }
        let query = req
            .get("query")
            .map(|v| {
                v.as_str()
                    .filter(|s| s.len() <= 32768 && !s.contains('\0'))
                    .ok_or(INVALID)
            })
            .transpose()?
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Ok(Self {
            project: optional("projectId")?,
            query,
            day,
            around,
            before,
        })
    }

    fn slice(&self, db: &Connection, key: (i64, i64), newer: bool) -> Result<Vec<Message>> {
        let (comparison, order) = if newer { (">=", "ASC") } else { ("<", "DESC") };
        // Literal substring matching, including '%' and '_'. Only the explicit
        // history operation can ask SQLite to examine text or convert local days.
        let sql = format!(
            "SELECT * FROM council_chat_visible
            WHERE (at_ms,seq) {comparison} (?1,?2)
              AND (?3 IS NULL OR project_id=?3)
              AND (original_message IS NULL OR ?3 IS NOT NULL OR ?7=id)
              AND (kind IS NOT 'work' OR source_id IS NULL OR ?7=id OR NOT EXISTS (
                SELECT 1 FROM council_entries e JOIN council_receipts r ON r.request_id=e.request_id
                WHERE e.id=council_chat_visible.entry_id AND r.entry_id=e.id AND r.operation='answer'))
              AND (?4 IS NULL OR instr(lower(body),lower(?4))>0)
              AND (?5 IS NULL OR date(at_ms/1000.0,'unixepoch','localtime')=?5)
            ORDER BY at_ms {order},seq {order} LIMIT ?6"
        );
        let mut stmt = db.prepare_cached(&sql).map_err(storage)?;
        let rows = stmt
            .query_map(
                params![
                    key.0,
                    key.1,
                    self.project,
                    self.query,
                    self.day,
                    (SIZE + 1) as i64,
                    self.around
                ],
                Message::read,
            )
            .map_err(storage)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage)
    }

    fn window(&self, db: &Connection) -> Result<(Vec<Message>, bool)> {
        if let Some(id) = self.around {
            let key = lookup(db, id)?.ok_or(STALE)?.key;
            // Include the target in the filtered query too. Never substitute
            // its nearest neighbor if the target is outside the selected scope.
            let mut newer = self.slice(db, key, true)?;
            if newer.first().is_none_or(|row| row.id != id) {
                return Err(STALE.into());
            }
            let mut older = self.slice(db, key, false)?;
            let left = older
                .len()
                .min((SIZE / 2).max(SIZE.saturating_sub(newer.len())));
            let more = older.len() > left;
            older.truncate(left);
            older.reverse();
            newer.truncate(SIZE - older.len());
            older.extend(newer);
            return Ok((older, more));
        }
        let boundary = match self.before {
            None => (i64::MAX, i64::MAX),
            Some(seq) => db
                .query_row(
                    "SELECT at_ms,seq FROM council_chat_timeline WHERE seq=?",
                    [seq],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(storage)?
                .ok_or(STALE)?,
        };
        let mut rows = self.slice(db, boundary, false)?;
        let more = rows.len() > SIZE;
        rows.truncate(SIZE);
        rows.reverse();
        Ok((rows, more))
    }
}

pub(super) fn page(db: &Connection, req: &Value, view: &Value) -> Result<Value> {
    require_enabled(db)?;
    let (model, revision) = super::settings(db)?;
    let (rows, more) = Filter::parse(req)?.window(db)?;
    let mut chat =
        json!({"model":model,"revision":revision,"more":more,"through":remove::head(db)?});
    if more {
        chat["before"] = rows.first().ok_or(STORAGE)?.key.1.into();
    }
    chat["messages"] = Value::Array(
        rows.iter()
            .map(|m| m.project(db, view))
            .collect::<Result<_>>()?,
    );
    Ok(chat)
}
