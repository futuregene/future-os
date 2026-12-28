//! Bounded display-page IO and lossless history-entry fragments.
use super::display_projection::project_entries;
use super::fragment_cache::{self, Encoded, FragmentCache};
use crate::session::{content::reader, sqlite_store::SqliteStore};
use crate::session::{projection::hydrate_entry_projections, Manager, SessionEntry};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;

/// The most one page may weigh once it is encoded: the bytes a client has to
/// receive and decode, which is what a switch actually pays for.
///
/// **A single entry is atomic, and that is the ceiling this bound cannot move.**
/// An entry larger than this is *not* cut by it or by the row ceiling: it is
/// transported as UTF-8 fragments the client reassembles
/// ([`ENTRY_FRAGMENT_BYTE_BUDGET`], `HistoryEntryFragment`), so a page can still
/// hold one entry bigger than the budget — measured: a 1.6 MB tool result, i.e.
/// a 1.68 MB page, in a 147-conversation store. That is known and deliberate:
/// splitting an entry would break both the display projection and the fragment
/// checksum that make a paged read lossless. The price is paid once, by the
/// reader who opens that entry — do not try to cap it again.
pub(super) const HISTORY_PAGE_BYTE_BUDGET: usize = 2 * 1024 * 1024;

/// How many rows a conversation's *first* page may carry.
///
/// A page is asked for on every switch and every page-up, and what it costs is
/// what is *in* it: measured on this machine's store, the newest page of a
/// conversation whose history is one huge turn was 541 rows and 1.9 MB, i.e.
/// 250–310 ms before the reader could see anything — and the exchange count
/// could not see it at all, because that conversation has three exchanges in
/// total. A page is therefore bounded by rows or bytes, whichever comes first.
pub(super) const HISTORY_TAIL_ROWS: usize = 150;

/// How many rows a page *above* the first one may carry.
///
/// A reader scrolling up has already settled on the conversation and is reading;
/// what they want from a page-up is the rest of the turn they are looking at, in
/// one page rather than four. Measured both ways on the same store: with the
/// first-page ceiling applied to every page, walking the longest conversation in
/// it took 37 page-ups instead of 12.
pub(super) const HISTORY_PAGE_ROWS: usize = 600;

/// What the read loop may pull off disk before the page is cut: raw payload
/// bytes, before projection and JSON encoding (which can expand them). It sits
/// above the encoded ceiling on purpose — the encoded cut is the one the client
/// feels, and this one only stops a page of one enormous entry from reading
/// unbounded memory.
const HISTORY_PAGE_READ_BUDGET: usize = 2 * 1024 * 1024;

// JSON escaping of a fragment can expand each byte up to six times. A quarter
// of the page ceiling, so one fragment and its envelope always fit a page.
const ENTRY_FRAGMENT_BYTE_BUDGET: usize = 1024 * 1024;

/// How many materialized pages the agent keeps, and how many bytes of them.
///
/// A page is bounded by [`HISTORY_PAGE_BYTE_BUDGET`], so the count alone bounds
/// nothing useful; the byte ceiling is what bounds the memory, and the count
/// keeps a reader stepping back and forth through a long rail from evicting the
/// page they are about to return to.
const PAGE_CACHE_CAPACITY: usize = 8;
const PAGE_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// A page larger than this is not worth a slot: one of them would take half the
/// cache for a conversation the reader is unlikely to re-read at once.
const PAGE_CACHE_MAX_PAGE: usize = PAGE_CACHE_BYTES / 4;

/// What one materialized page is an answer to.
///
/// The session revision is the one thing every write to a conversation moves —
/// an appended run, a rewrite, a rename — so a page read at revision `r` stays
/// `r`'s answer, and the next read of it costs one indexed query instead of
/// re-materializing every body in the page. The coordinates are part of the key
/// because the same conversation is read tail-first and then backwards.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::session) struct PageKey {
    session: String,
    revision: i64,
    before: Option<i64>,
    offset: Option<i64>,
    limit: Option<i64>,
    fragment_offset: Option<i64>,
}

impl PageKey {
    pub(in crate::session) fn new(
        session: &str,
        revision: i64,
        before: Option<i64>,
        offset: Option<i64>,
        limit: Option<i64>,
        fragment_offset: Option<i64>,
    ) -> Self {
        Self {
            session: session.to_string(),
            revision,
            before,
            offset,
            limit,
            fragment_offset,
        }
    }
}

/// Materialized pages, oldest first.
///
/// A switch re-reads the tail page to find out whether the conversation moved on
/// while the reader was away, so the same page is asked for again and again —
/// measured on a 147-conversation store, materializing one cost 40–50 ms and the
/// answer was byte-identical every time.
pub(in crate::session) struct PageCache {
    entries: VecDeque<(PageKey, Arc<Value>, usize)>,
    bytes: usize,
}

impl PageCache {
    pub(in crate::session) fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
        }
    }

    /// The page for `key`, promoted to the newest slot.
    pub(in crate::session) fn get(&mut self, key: &PageKey) -> Option<Arc<Value>> {
        let index = self
            .entries
            .iter()
            .position(|(cached, _, _)| cached == key)?;
        let entry = self.entries.remove(index)?;
        let page = entry.1.clone();
        self.entries.push_back(entry);
        Some(page)
    }

    pub(in crate::session) fn insert(&mut self, key: PageKey, page: Arc<Value>, bytes: usize) {
        // One page per conversation and coordinate set: a newer revision of the
        // same page replaces the old one rather than sitting beside it.
        let mut replaced = 0usize;
        self.entries.retain(|(cached, _, size)| {
            let same_page = cached.session == key.session
                && cached.before == key.before
                && cached.offset == key.offset
                && cached.limit == key.limit
                && cached.fragment_offset == key.fragment_offset;
            if same_page {
                replaced += *size;
            }
            !same_page
        });
        self.bytes = self.bytes.saturating_sub(replaced);
        if bytes > PAGE_CACHE_MAX_PAGE {
            return;
        }
        self.entries.push_back((key, page, bytes));
        self.bytes += bytes;
        while self.entries.len() > PAGE_CACHE_CAPACITY || self.bytes > PAGE_CACHE_BYTES {
            let Some((_, _, size)) = self.entries.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(size);
        }
    }

    /// How many pages are held — the meter the cache's tests read.
    #[cfg(test)]
    pub(in crate::session) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(in crate::session) fn bytes(&self) -> usize {
        self.bytes
    }
}

#[derive(Clone)]
pub(super) struct DisplayPageRow {
    ordinal: i64,
    index_payload: String,
    entry_payload: Option<String>,
    canonical_entry: Option<reader::Entry>,
}

pub(super) struct DisplayHistoryPage {
    pub(super) rows: Vec<DisplayPageRow>,
    has_more: bool,
    next_offset: i64,
    /// How many display rows the session has, which is the denominator an
    /// `offset` reader pages against. It is already read here (the range is
    /// clamped to it), so the reply carries it instead of making a client
    /// re-derive it by walking the session — see `host`'s offset paging, which
    /// used to fetch every page for exactly this number.
    total: i64,
    snapshot: Option<reader::Snapshot>,
}

pub(super) fn read_display_page(
    db: &Connection,
    session: &str,
    before: Option<i64>,
    offset: Option<i64>,
    limit: Option<i64>,
) -> Result<DisplayHistoryPage> {
    let stored_session = crate::session::identity::session_key(db, session)?;
    let canonical =
        crate::session::content::format(db, session)? == crate::session::content::FORMAT_VERSION;
    let snapshot = canonical
        .then(|| reader::Snapshot::capture_from(db, session))
        .transpose()?;
    let total: i64 = db.query_row(
        "SELECT COALESCE(MAX(ordinal)+1,0) FROM history_display WHERE session_id=?1",
        [&stored_session],
        |r| r.get(0),
    )?;
    let (start, end) = if let Some(before) = before {
        let end = before.clamp(0, total);
        let count = limit.unwrap_or(10).clamp(1, 100);
        let start: i64 = db.query_row("SELECT COALESCE((SELECT ordinal FROM history_display WHERE session_id=?1 AND is_user=1 AND ordinal<?2 ORDER BY ordinal DESC LIMIT 1 OFFSET ?3),0)",params![&stored_session,end,count-1],|r|r.get(0))?;
        (start, end)
    } else {
        let start = offset.unwrap_or(0).clamp(0, total);
        (
            start,
            (start + limit.unwrap_or(250).clamp(1, 1000)).min(total),
        )
    };
    let direction = if before.is_some() { "DESC" } else { "ASC" };
    // The canonical branch must never touch the compatibility body views:
    // even asking SQLite for a sliced payload first assembles their full JSON.
    let sql = if canonical {
        // A closed set of terminal states, plus the shape older sessions carry.
        //
        // `cancelled_before_start` is what a withdrawn queue prompt records now.
        // Sessions written before that state existed kept the same situation under
        // plain `cancelled` — with no tokens, no duration, and the queue's own
        // sentence as the error, because nothing ran. Recognising that shape is
        // what stops an already-recorded withdrawal from drawing a "you stopped
        // this response" divider with a 0s footer, so the fix reaches the
        // conversations that already hold one and not only new messages.
        let outcome = display_run_overlay_sql("r");
        let boundary_outcome = display_run_overlay_sql("br");
        let boundary_key = display_boundary_key_sql();
        let boundary_identity =
            crate::session::identity::inspection_expression("boundary.entry_id");
        format!("SELECT d.ordinal,
        CASE WHEN r.run_id IS NOT NULL THEN
          CASE WHEN header.entry_type='assistant' AND header.position=(SELECT max(a.position) FROM entries a WHERE a.session_id=header.session_id AND a.run_id=header.run_id AND a.entry_type='assistant')
          THEN json_set(d.payload,'$.run',{outcome},'$.usage',json((SELECT json_group_object(key,value) FROM json_each(json_object('inputTokens',r.input_tokens,'outputTokens',r.output_tokens,'reasoningTokens',r.reasoning_tokens,'cacheReadTokens',r.cache_read_tokens,'cacheWriteTokens',r.cache_write_tokens)) WHERE type<>'null')))
          ELSE json_set(d.payload,'$.run',{outcome}) END
        WHEN br.run_id IS NOT NULL THEN json_set(d.payload,'$.run',{boundary_outcome})
        ELSE d.payload END,NULL,header.position,header.entry_id
        FROM history_display d
        LEFT JOIN entries header ON header.session_id=d.session_id AND header.position=d.source_position
        LEFT JOIN entries boundary ON d.source_position IS NULL AND header.position IS NULL
          AND boundary.session_id=d.session_id AND {boundary_identity}={boundary_key}
        LEFT JOIN runs r ON r.session_id=header.session_id AND r.run_id=header.run_id
          AND EXISTS(SELECT 1 FROM entries terminal WHERE terminal.session_id=header.session_id AND terminal.run_id=header.run_id AND terminal.entry_type='run_terminal')
        LEFT JOIN runs br ON br.session_id=d.session_id AND br.run_id=boundary.run_id
          AND EXISTS(SELECT 1 FROM entries terminal WHERE terminal.session_id=d.session_id AND terminal.run_id=boundary.run_id AND terminal.entry_type='run_terminal')
        WHERE d.session_id=?1 AND d.ordinal>=?2 AND d.ordinal<?3 ORDER BY d.ordinal {direction}")
    } else {
        format!("SELECT d.ordinal,d.payload,e.payload,NULL,NULL
        FROM history_display d LEFT JOIN entry_records e ON e.session_id=d.session_id AND e.position=d.source_position
        WHERE d.session_id=?1 AND d.ordinal>=?2 AND d.ordinal<?3 ORDER BY d.ordinal {direction}")
    };
    // A backward page is bounded by the *exchange* window its caller named:
    // `start` is the oldest requested user turn, so cutting the range by a row
    // count hands back fewer exchanges than were asked for. One busy run is
    // dozens of rows on its own (an assistant step and a tool entry per call), so
    // a fixed row ceiling made a page that should hold ten exchanges hold nothing
    // but the newest reply — to the reader, the conversation above it was gone.
    //
    // Forward pages keep the ceiling: their `limit` counts rows and the client
    // resumes them through `nextOffset`.
    let sql = if canonical && before.is_none() {
        format!("{sql} LIMIT 64")
    } else {
        sql
    };
    // Canonical rows carry no bodies — the text a row ships is read at
    // `materialize_display_page` — so their payload sizes say nothing about what
    // the page will weigh. With the row ceiling gone for backward reads the page
    // is bounded where the bodies are: that materializer's byte budget, which
    // splits an oversized entry into fragments instead of dropping it.
    let read_budget = HISTORY_PAGE_READ_BUDGET;
    let rows_cap = if before == Some(i64::MAX) {
        HISTORY_TAIL_ROWS
    } else {
        HISTORY_PAGE_ROWS
    };
    let mut stmt = db.prepare_cached(&sql)?;
    let mut cursor = stmt.query(params![&stored_session, start, end])?;
    let mut rows = Vec::new();
    let mut body_bytes = 0usize;
    let mut next = if before.is_some() { end } else { start };
    while let Some(row) = cursor.next()? {
        let ordinal: i64 = row.get(0)?;
        let overlay: String = row.get(1)?;
        let body: Option<String> = row.get(2)?;
        let canonical_entry = if let Some(position) = row.get::<_, Option<i64>>(3)? {
            Some(reader::Entry {
                position,
                id: row.get(4)?,
            })
        } else {
            None
        };
        let size = overlay
            .len()
            .saturating_add(body.as_ref().map_or(0, String::len))
            .saturating_add(
                canonical_entry
                    .as_ref()
                    .map_or(0, |entry| entry.id.len() + 32),
            );
        if !rows.is_empty() && body_bytes.saturating_add(size) > read_budget {
            break;
        }
        anyhow::ensure!(
            !canonical || size <= crate::session::content::READ_BYTES,
            "canonical display header exceeds the read budget"
        );
        body_bytes = body_bytes.saturating_add(size);
        next = if before.is_some() {
            ordinal
        } else {
            ordinal + 1
        };
        rows.push(DisplayPageRow {
            ordinal,
            index_payload: overlay,
            entry_payload: body,
            canonical_entry,
        });
        if body_bytes >= read_budget {
            break;
        }
        // The row ceiling is the page's own bound, and it only means anything
        // for a backward read (a forward page is already row-bounded by its
        // `LIMIT`). The *first* page is the one a switch waits for, so it is the
        // one that has to stay small; a page-up may carry a whole turn, because
        // the reader is already reading and the read no longer holds the screen.
        // `before == i64::MAX` is the protocol's "from the newest row" marker.
        if before.is_some() && rows.len() >= rows_cap {
            break;
        }
    }
    // A page that was cut short may begin in the middle of a tool sequence, and
    // a tool *result* row carries only its call's id — the name and arguments it
    // is read with live on the call row above it. Nudging the cut up to the next
    // call row was tried and reverted: a turn is hundreds of consecutive results,
    // so the nudge ate the whole page and the next request advanced by one row
    // (measured: 392 pages for a 541-row conversation). The page keeps the rows
    // it read; the one at its top renders with its call id until the page above
    // arrives.
    Ok(DisplayHistoryPage {
        rows,
        has_more: if before.is_some() {
            next > 0
        } else {
            next < total
        },
        next_offset: next,
        total,
        snapshot,
    })
}

/// Decode selected bodies outside the database worker. Oversized entries are
/// losslessly transported as UTF-8 JSON fragments, then assembled by clients.
fn materialize_display_page(
    page: DisplayHistoryPage,
    before: Option<i64>,
    fragment_offset: Option<i64>,
    store: Option<&SqliteStore>,
    cache: Option<&parking_lot::Mutex<FragmentCache>>,
) -> Result<(Value, usize)> {
    let mut entries = Vec::new();
    let mut bytes = 64usize; // page envelope and commas
    let total = page.total;
    let mut next = page.next_offset;
    let mut more = page.has_more;
    let row_count = page.rows.len();
    // Every canonical row this page will materialise, in one database read
    // instead of one per entry (see `Snapshot::display_page`). Rows whose body
    // the fragment cache already holds are left out, so a warm page still costs
    // no database round trip at all.
    let mut materialised = std::collections::HashMap::new();
    if let Some(snapshot) = &page.snapshot {
        let mut missing: Vec<reader::Entry> = Vec::new();
        for row in &page.rows {
            let Some(entry) = row.canonical_entry.as_ref() else {
                continue;
            };
            let key = snapshot.render_key(entry, &row.index_payload);
            if cache.is_some_and(|cache| cache.lock().get(&key).is_some()) {
                continue;
            }
            missing.push(entry.clone());
        }
        if !missing.is_empty() {
            let values = snapshot.display_page(
                store.ok_or_else(|| anyhow::anyhow!("canonical page has no reader"))?,
                &missing,
            )?;
            for (entry, value) in missing.iter().zip(values) {
                materialised.insert(entry.position, value);
            }
        }
    }
    for DisplayPageRow {
        ordinal,
        index_payload: overlay,
        entry_payload: raw,
        canonical_entry,
    } in page.rows
    {
        let key = page
            .snapshot
            .as_ref()
            .zip(canonical_entry.as_ref())
            .map(|(scope, entry)| scope.render_key(entry, &overlay));
        let cached = key
            .as_ref()
            .zip(cache)
            .and_then(|(key, cache)| cache.lock().get(key));
        let (payload, encoded) = if let Some(body) = cached {
            (None, Encoded::Large(body))
        } else {
            let overlay: Value = serde_json::from_str(&overlay)?;
            let canonical = canonical_entry.is_some();
            let entry = if let Some(locator) = canonical_entry {
                Some(serde_json::from_value(
                    materialised.remove(&locator.position).ok_or_else(|| {
                        anyhow::anyhow!("page row was not materialised with its page")
                    })?,
                )?)
            } else if overlay["kind"] == "session_info" {
                None
            } else {
                raw.map(|raw| serde_json::from_str::<SessionEntry>(&raw))
                    .transpose()?
            };
            let payload = if let Some(mut entry) = entry {
                if !canonical {
                    hydrate_entry_projections(&mut entry);
                }
                let mut value = project_entries(&[entry]).pop().ok_or_else(|| {
                    anyhow::anyhow!("history index refers to a non-display entry")
                })?;
                for key in ["usage", "run"] {
                    if let Some(annotation) = overlay.get(key) {
                        value[key] = annotation.clone();
                    }
                }
                value
            } else {
                overlay
            };
            let encoded = fragment_cache::encode(&payload, HISTORY_PAGE_BYTE_BUDGET - 65)?;
            if let (Some(key), Some(cache), Encoded::Large(body)) = (key, cache, &encoded) {
                cache.lock().insert(key, body.clone());
            }
            (Some(payload), encoded)
        };
        if encoded.len().saturating_add(bytes + 1) > HISTORY_PAGE_BYTE_BUDGET {
            if !entries.is_empty() {
                next = if before.is_some() {
                    ordinal + 1
                } else {
                    ordinal
                };
                more = true;
                break;
            }
            let Encoded::Large(body) = encoded else {
                anyhow::bail!("oversized entry was not spooled");
            };
            let offset = usize::try_from(fragment_offset.unwrap_or(0))?;
            let fragment = body.read(offset, ENTRY_FRAGMENT_BYTE_BUDGET)?;
            if let Some(scope) = &page.snapshot {
                scope.verify(
                    store.ok_or_else(|| anyhow::anyhow!("canonical page has no reader"))?,
                )?;
            }
            return Ok((
                json!({"entries":[],
                "hasMore":page.has_more || row_count > 1,
                "nextOffset":if before.is_some() {ordinal} else {ordinal + 1},
                "total":total,
                "fragment":{"entryId":body.entry_id,"ordinal":ordinal,"offset":offset,
                    "totalBytes":body.len,"json":fragment,"sha256":body.sha256}}),
                body.len.saturating_add(256),
            ));
        }
        anyhow::ensure!(
            fragment_offset.unwrap_or(0) == 0,
            "history changed during fragmented read"
        );
        bytes += encoded.len() + 1;
        entries
            .push(payload.ok_or_else(|| anyhow::anyhow!("cached entry unexpectedly fits inline"))?);
    }
    if before.is_some() {
        entries.reverse();
    }
    if let Some(scope) = &page.snapshot {
        scope.verify(store.ok_or_else(|| anyhow::anyhow!("canonical page has no reader"))?)?;
    }
    Ok((
        json!({"entries":entries,"hasMore":more,"nextOffset":next,"total":total}),
        bytes,
    ))
}

/// One exchange on a folded first paint: the user prompt plus the assistant's
/// final answer — nothing that produced it travels until the reader opens the
/// process row.
struct FoldedExchangeRows {
    user: DisplayPageRow,
    tail: Option<DisplayPageRow>,
    answer_text: Option<DisplayPageRow>,
    fold: Value,
}

struct FoldedHistorySelection {
    start: i64,
    end: i64,
    total: i64,
    has_more: bool,
    exchanges: Vec<FoldedExchangeRows>,
    snapshot: Option<reader::Snapshot>,
}

fn display_run_overlay_sql(runs: &str) -> String {
    format!(
        "json_patch(json_patch(json_object('status',CASE \
      WHEN {runs}.status='cancelled_before_start' THEN 'withdrawn' \
      WHEN {runs}.status='cancelled' AND COALESCE({runs}.duration_ms,0)=0 AND COALESCE({runs}.output_tokens,0)=0 \
        AND {runs}.error='Queued run cancelled before execution.' THEN 'withdrawn' \
      WHEN {runs}.status='error' THEN 'failed' \
      WHEN {runs}.status='incomplete' THEN 'interrupted' \
      WHEN {runs}.status='interrupted_by_restart' THEN 'interrupted' \
      ELSE {runs}.status END,'error',{runs}.error,'durationMs',{runs}.duration_ms),CASE WHEN {runs}.error IS NULL OR {runs}.error='' THEN '{{\"error\":null}}' ELSE '{{}}' END),CASE WHEN {runs}.duration_ms IS NULL THEN '{{\"durationMs\":null}}' ELSE '{{}}' END)"
    )
}

/// Synthetic display rows have no journal entry of their own. Their run is the
/// run of the assistant entry that issued the unfinished tool call: the
/// boundary id is recorded in metadata, and older placeholders only carry it
/// inside their id (`missing-tool:{owner_entry_id}:{tool_call_id}`).
fn display_boundary_key_sql() -> &'static str {
    "COALESCE(json_extract(d.payload,'$.metadata._future_journal_boundary_entry_id'), \
     CASE WHEN json_extract(d.payload,'$.id') LIKE 'missing-tool:%' \
       THEN substr(json_extract(d.payload,'$.id'),14,instr(substr(json_extract(d.payload,'$.id'),14),':')-1) END)"
}

fn load_display_entry_row(
    db: &Connection,
    stored_session: &crate::session::identity::StoredIdentity,
    ordinal: i64,
) -> Result<Option<DisplayPageRow>> {
    let outcome = display_run_overlay_sql("r");
    let sql = format!(
        "SELECT CASE WHEN r.run_id IS NOT NULL THEN \
         CASE WHEN e.entry_type='assistant' AND e.position=(SELECT max(a.position) FROM entries a WHERE a.session_id=e.session_id AND a.run_id=e.run_id AND a.entry_type='assistant') \
         THEN json_set(d.payload,'$.run',{outcome},'$.usage',json((SELECT json_group_object(key,value) FROM json_each(json_object('inputTokens',r.input_tokens,'outputTokens',r.output_tokens,'reasoningTokens',r.reasoning_tokens,'cacheReadTokens',r.cache_read_tokens,'cacheWriteTokens',r.cache_write_tokens)) WHERE type<>'null'))) \
         ELSE json_set(d.payload,'$.run',{outcome}) END \
         ELSE d.payload END, e.position, e.entry_id \
         FROM history_display d JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position \
         LEFT JOIN runs r ON r.session_id=e.session_id AND r.run_id=e.run_id \
           AND EXISTS(SELECT 1 FROM entries terminal WHERE terminal.session_id=e.session_id AND terminal.run_id=e.run_id AND terminal.entry_type='run_terminal') \
         WHERE d.session_id=?1 AND d.ordinal=?2"
    );
    db.query_row(&sql, params![stored_session, ordinal], |row| {
        Ok(DisplayPageRow {
            ordinal,
            index_payload: row.get(0)?,
            entry_payload: None,
            canonical_entry: Some(reader::Entry {
                position: row.get(1)?,
                id: row.get(2)?,
            }),
        })
    })
    .optional()
    .map_err(Into::into)
}

fn read_folded_history_page(
    db: &Connection,
    session: &str,
    before: Option<i64>,
    limit: Option<i64>,
) -> Result<FoldedHistorySelection> {
    let stored_session = crate::session::identity::session_key(db, session)?;
    let canonical =
        crate::session::content::format(db, session)? == crate::session::content::FORMAT_VERSION;
    anyhow::ensure!(canonical, "history_folding_unsupported");
    let snapshot = reader::Snapshot::capture_from(db, session)?;
    let total: i64 = db.query_row(
        "SELECT COALESCE(MAX(ordinal)+1,0) FROM history_display WHERE session_id=?1",
        [&stored_session],
        |r| r.get(0),
    )?;
    let end = before.unwrap_or(i64::MAX).clamp(0, total);
    let count = limit.unwrap_or(3).clamp(1, 100);
    let mut stmt = db.prepare_cached(
        "SELECT ordinal FROM history_display WHERE session_id=?1 AND is_user=1 AND ordinal<?2 ORDER BY ordinal DESC LIMIT ?3",
    )?;
    let mut user_ordinals: Vec<i64> = stmt
        .query_map(params![&stored_session, end, count], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    user_ordinals.reverse();
    if user_ordinals.is_empty() {
        return Ok(FoldedHistorySelection {
            start: 0,
            end,
            total,
            has_more: false,
            exchanges: Vec::new(),
            snapshot: Some(snapshot),
        });
    }
    let start = user_ordinals[0];
    // Questions posted outside a run form their own display rows. Split only
    // the selected page, without counting these rows against the prompt limit.
    let mut questions = db.prepare_cached(
        "SELECT d.ordinal FROM history_display d \
         JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position \
         WHERE d.session_id=?1 AND d.ordinal>=?2 AND d.ordinal<?3 AND e.entry_type='assistant' \
         AND json_extract(e.metadata_json,'$.meta.persistentClarification')=1",
    )?;
    let mut boundaries = user_ordinals;
    for row in questions.query_map(params![&stored_session, start, end], |row| {
        row.get::<_, i64>(0)
    })? {
        boundaries.push(row?);
    }
    boundaries.sort_unstable();
    let mut exchanges = Vec::new();
    for (index, &user_ordinal) in boundaries.iter().enumerate() {
        let exchange_end = boundaries.get(index + 1).copied().unwrap_or(end).min(total);
        let user = load_display_entry_row(db, &stored_session, user_ordinal)?
            .ok_or_else(|| anyhow::anyhow!("folded history prompt row is missing"))?;
        let tail_row: Option<i64> = db
            .query_row(
                "SELECT d.ordinal FROM history_display d \
                 JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position \
                 WHERE d.session_id=?1 AND d.ordinal>?2 AND d.ordinal<?3 AND e.entry_type='assistant' \
                 ORDER BY d.ordinal DESC LIMIT 1",
                params![&stored_session, user_ordinal, exchange_end],
                |row| row.get(0),
            )
            .optional()?;
        let text_row: Option<i64> = db
            .query_row(
                "SELECT d.ordinal FROM history_display d \
                 JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position \
                 JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position \
                 WHERE d.session_id=?1 AND d.ordinal>?2 AND d.ordinal<?3 AND e.entry_type='assistant' AND b.kind='text' \
                   AND (length(COALESCE(b.text,''))>0 OR EXISTS(SELECT 1 FROM content_references r \
                     WHERE r.session_id=e.session_id AND r.owner_kind='entry' AND r.owner_id=e.entry_id \
                       AND r.field='/content/'||b.ordinal||'/text' AND r.byte_length>0)) \
                 ORDER BY d.ordinal DESC, b.ordinal DESC LIMIT 1",
                params![&stored_session, user_ordinal, exchange_end],
                |row| row.get(0),
            )
            .optional()?;
        let (tool_calls, thinking, failed): (i64, i64, i64) = db.query_row(
            "SELECT COALESCE(SUM(CASE WHEN b.kind='tool_call' THEN 1 ELSE 0 END),0), \
                    COALESCE(SUM(CASE WHEN b.kind='reasoning' THEN 1 ELSE 0 END),0), \
                    COALESCE(SUM(CASE WHEN b.kind='tool_result' AND b.is_error=1 THEN 1 ELSE 0 END),0) \
             FROM history_display d \
             JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position \
             JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position \
             WHERE d.session_id=?1 AND d.ordinal>=?2 AND d.ordinal<?3 AND e.entry_type IN ('assistant','tool')",
            params![&stored_session, user_ordinal, exchange_end],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let tail = match tail_row {
            Some(ordinal) => load_display_entry_row(db, &stored_session, ordinal)?,
            None => None,
        };
        let answer_text = match text_row {
            Some(ordinal) if Some(ordinal) != tail.as_ref().map(|row| row.ordinal) => {
                load_display_entry_row(db, &stored_session, ordinal)?
            }
            Some(_) => tail.clone(),
            None => None,
        };
        let has_process = tool_calls > 0 || thinking > 0 || (exchange_end - user_ordinal) > 2;
        exchanges.push(FoldedExchangeRows {
            user,
            tail,
            answer_text,
            fold: json!({
                "startOrdinal": user_ordinal,
                "endOrdinal": exchange_end,
                "toolCalls": tool_calls,
                "thinking": thinking,
                "failed": failed > 0,
                "hasProcess": has_process,
            }),
        });
    }
    Ok(FoldedHistorySelection {
        start,
        end,
        total,
        has_more: start > 0,
        exchanges,
        snapshot: Some(snapshot),
    })
}

fn project_materialized_entry(entry: &SessionEntry, overlay: &str) -> Result<Value> {
    let mut value = project_entries(std::slice::from_ref(entry))
        .pop()
        .ok_or_else(|| anyhow::anyhow!("folded row is not a display entry"))?;
    let overlay: Value = serde_json::from_str(overlay)?;
    for key in ["usage", "run"] {
        if let Some(annotation) = overlay.get(key) {
            value[key] = annotation.clone();
        }
    }
    Ok(value)
}

fn materialize_folded_page(
    selection: FoldedHistorySelection,
    store: Option<&SqliteStore>,
) -> Result<Value> {
    let mut selected: Vec<reader::Entry> = Vec::new();
    for exchange in &selection.exchanges {
        for row in [
            Some(&exchange.user),
            exchange.tail.as_ref(),
            exchange.answer_text.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(entry) = &row.canonical_entry {
                if !selected
                    .iter()
                    .any(|existing| existing.position == entry.position)
                {
                    selected.push(entry.clone());
                }
            }
        }
    }
    let mut materialised = std::collections::HashMap::new();
    if !selected.is_empty() {
        let snapshot = selection
            .snapshot
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("folded page has no reader"))?;
        let values = snapshot.display_page(
            store.ok_or_else(|| anyhow::anyhow!("folded page has no reader"))?,
            &selected,
        )?;
        for (entry, value) in selected.iter().zip(values) {
            let projected: SessionEntry = serde_json::from_value(value)?;
            materialised.insert(entry.position, projected);
        }
    }
    let mut entries = Vec::new();
    for exchange in selection.exchanges {
        let user_entry = exchange
            .user
            .canonical_entry
            .as_ref()
            .and_then(|entry| materialised.get(&entry.position))
            .ok_or_else(|| anyhow::anyhow!("folded prompt was not materialised"))?;
        let user_value = project_materialized_entry(user_entry, &exchange.user.index_payload)?;
        entries.push(user_value);
        let Some(tail_row) = exchange.tail.as_ref() else {
            continue;
        };
        let tail_entry = tail_row
            .canonical_entry
            .as_ref()
            .and_then(|entry| materialised.get(&entry.position))
            .ok_or_else(|| anyhow::anyhow!("folded answer was not materialised"))?;
        let mut answer = project_materialized_entry(tail_entry, &tail_row.index_payload)?;
        let final_block = exchange.answer_text.as_ref().and_then(|text_row| {
            let entry = text_row
                .canonical_entry
                .as_ref()
                .and_then(|entry| materialised.get(&entry.position))?;
            let value = project_materialized_entry(entry, &text_row.index_payload).ok()?;
            value["blocks"].as_array()?.iter().rev().find_map(|block| {
                (block["kind"].as_str() == Some("text")
                    && block["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty()))
                .then(|| block.clone())
            })
        });
        let blocks = match final_block {
            Some(block) => vec![block],
            None => Vec::new(),
        };
        if let Some(object) = answer.as_object_mut() {
            object.insert("blocks".to_owned(), json!(blocks));
            let metadata = object.entry("metadata").or_insert_with(|| json!({}));
            if !metadata.is_object() {
                *metadata = json!({});
            }
            if let Some(meta) = metadata.as_object_mut() {
                meta.insert("historyFold".to_owned(), exchange.fold.clone());
            }
        }
        entries.push(answer);
    }
    let start = selection.start;
    let end = selection.end;
    let has_more = selection.has_more;
    let total = selection.total;
    if let Some(scope) = &selection.snapshot {
        scope.verify(store.ok_or_else(|| anyhow::anyhow!("folded page has no reader"))?)?;
    }
    Ok(json!({
        "entries": entries,
        "hasMore": has_more,
        "nextOffset": start,
        "endOffset": end,
        "total": total,
        "folded": true,
    }))
}

fn read_display_range_page(
    db: &Connection,
    session: &str,
    start: i64,
    end: i64,
    limit: i64,
) -> Result<DisplayHistoryPage> {
    let stored_session = crate::session::identity::session_key(db, session)?;
    let canonical =
        crate::session::content::format(db, session)? == crate::session::content::FORMAT_VERSION;
    anyhow::ensure!(canonical, "history_folding_unsupported");
    let snapshot = Some(reader::Snapshot::capture_from(db, session)?);
    let total: i64 = db.query_row(
        "SELECT COALESCE(MAX(ordinal)+1,0) FROM history_display WHERE session_id=?1",
        [&stored_session],
        |r| r.get(0),
    )?;
    let start = start.clamp(0, total);
    let end = end.clamp(start, total);
    let limit = limit.clamp(1, 300);
    let outcome = display_run_overlay_sql("r");
    let sql = format!(
        "SELECT d.ordinal,
        CASE WHEN r.run_id IS NOT NULL THEN
          CASE WHEN e.entry_type='assistant' AND e.position=(SELECT max(a.position) FROM entries a WHERE a.session_id=e.session_id AND a.run_id=e.run_id AND a.entry_type='assistant')
          THEN json_set(d.payload,'$.run',{outcome},'$.usage',json((SELECT json_group_object(key,value) FROM json_each(json_object('inputTokens',r.input_tokens,'outputTokens',r.output_tokens,'reasoningTokens',r.reasoning_tokens,'cacheReadTokens',r.cache_read_tokens,'cacheWriteTokens',r.cache_write_tokens)) WHERE type<>'null')))
          ELSE json_set(d.payload,'$.run',{outcome}) END
        ELSE d.payload END,NULL,e.position,e.entry_id
        FROM history_display d
        JOIN entries e ON e.session_id=d.session_id AND e.position=d.source_position
        LEFT JOIN runs r ON r.session_id=e.session_id AND r.run_id=e.run_id
          AND EXISTS(SELECT 1 FROM entries terminal WHERE terminal.session_id=e.session_id AND terminal.run_id=e.run_id AND terminal.entry_type='run_terminal')
        WHERE d.session_id=?1 AND d.ordinal>=?2 AND d.ordinal<?3 ORDER BY d.ordinal ASC LIMIT ?4"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    let mut cursor = stmt.query(params![&stored_session, start, end, limit])?;
    let mut rows = Vec::new();
    let mut next = start;
    let mut body_bytes = 0usize;
    let mut cut_by_budget = false;
    let read_budget = HISTORY_PAGE_READ_BUDGET;
    while let Some(row) = cursor.next()? {
        let ordinal: i64 = row.get(0)?;
        let overlay: String = row.get(1)?;
        let body: Option<String> = row.get(2)?;
        let position: Option<i64> = row.get(3)?;
        let canonical_entry = if let Some(position) = position {
            Some(reader::Entry {
                position,
                id: row.get(4)?,
            })
        } else {
            None
        };
        let size = overlay
            .len()
            .saturating_add(body.as_ref().map_or(0, String::len))
            .saturating_add(
                canonical_entry
                    .as_ref()
                    .map_or(0, |entry| entry.id.len() + 32),
            );
        if !rows.is_empty() && body_bytes.saturating_add(size) > read_budget {
            cut_by_budget = true;
            break;
        }
        body_bytes = body_bytes.saturating_add(size);
        next = ordinal + 1;
        rows.push(DisplayPageRow {
            ordinal,
            index_payload: overlay,
            entry_payload: body,
            canonical_entry,
        });
        if body_bytes >= read_budget {
            cut_by_budget = true;
            break;
        }
    }
    let has_more = (cut_by_budget || rows.len() as i64 >= limit) && next < end;
    Ok(DisplayHistoryPage {
        rows,
        has_more,
        next_offset: next,
        total: end,
        snapshot,
    })
}

impl Manager {
    #[cfg(test)]
    pub(crate) fn history_page(
        &self,
        id: &str,
        before: Option<i64>,
        offset: Option<i64>,
        limit: Option<i64>,
    ) -> Result<serde_json::Value> {
        self.read_history_page(id, before, offset, limit, None)
    }

    pub(crate) fn read_history_page(
        &self,
        id: &str,
        before: Option<i64>,
        offset: Option<i64>,
        limit: Option<i64>,
        fragment_offset: Option<i64>,
    ) -> Result<serde_json::Value> {
        self.prepare_session(id)?;
        let started = std::time::Instant::now();
        let mut cache_hit = false;
        let mut index_rebuilt = false;
        // One page's round trips, counted so "this read is slow" can be split into
        // "the database work was slow" and "we spent the time handing work to it".
        let tally = std::sync::Arc::new(crate::session::content::reader::ReadTally::default());
        tracing::debug!(
            event = "history_page_read_started",
            session_id = id,
            ?before,
            ?offset,
            ?limit,
            ?fragment_offset
        );
        let result: Result<serde_json::Value> = (|| {
            let store = self.storage()?;
            // The page a conversation's revision names is the page this read would
            // rebuild: every write to it moves the revision, so the cache can be
            // asked before any body is read. A conversation whose derived index is
            // being repaired is not cacheable — that repair is what the caller is
            // owed, and it runs below.
            let owned = id.to_owned();
            let (revision, ready) = store.db.fence(move |db| {
                // The stored key is not always the wire id (native sessions are a
                // binary identity), so it is resolved the way every other reader
                // resolves it.
                let stored = crate::session::identity::session_key(db, &owned)?;
                let revision = db
                    .query_row(
                        "SELECT revision FROM sessions WHERE id=?1 AND revision>=0",
                        [&stored],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?;
                let ready = super::recovery::history_index_ready(db, &owned)?;
                Ok((revision, ready))
            })?;
            let revision =
                revision.ok_or_else(|| anyhow::anyhow!("session is missing or not published"))?;
            let key = PageKey::new(id, revision, before, offset, limit, fragment_offset);
            if ready {
                if let Some(page) = self.history_pages.lock().get(&key) {
                    cache_hit = true;
                    return Ok(page.as_ref().clone());
                }
            }
            // Lease a warm query-only connection for this response. Its WAL read
            // transaction spans the page locators and bounded body reads, so a
            // startup configuration update cannot replace a locator underneath us.
            let snapshot = store.db.read_snapshot()?;
            let ready = snapshot.read(|db| super::recovery::history_index_ready(db, id))?;
            let snapshot = if ready {
                snapshot
            } else {
                index_rebuilt = true;
                tracing::debug!(
                    event = "history_projection_rebuild_started",
                    session_id = id
                );
                // Rebuild disposable projections before capturing the page. No
                // page or body has been read yet, and this is not a failed-read retry.
                drop(snapshot);
                self.rebuild_history_index(id)?;
                tracing::debug!(
                    event = "history_projection_rebuild_completed",
                    session_id = id
                );
                store.db.read_snapshot()?
            };
            let mut page = snapshot.read(|db| {
            let tx = db.savepoint()?;
            let skipped: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_imports WHERE session_id=?1 AND status='skipped')",
                [id], |row| row.get(0),
            )?;
            anyhow::ensure!(!skipped, "session migration was skipped");
            let page = read_display_page(&tx, id, before, offset, limit)?;
            tx.commit()?;
            Ok(page)
        })?;
            if let Some(scope) = &mut page.snapshot {
                scope.use_read_snapshot(snapshot);
                scope.share_tally(tally.clone());
            }
            let (value, bytes) = materialize_display_page(
                page,
                before,
                fragment_offset,
                Some(store),
                Some(&self.history_fragments),
            )?;
            // Only a page still at the revision read above is worth keeping: a write
            // that landed while this one was being materialized already has its own
            // revision, and caching this page under the newer one would be a lie.
            if store.revision(id)? == Some(revision) {
                self.history_pages
                    .lock()
                    .insert(key, Arc::new(value.clone()), bytes);
            }
            Ok(value)
        })();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let cost = tally.cost();
        match &result {
            Ok(value) => {
                let entries = value
                    .get("entries")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len);
                // `db_reads` is how many round trips the page made to the database
                // and `db_handoff_ms` is the part of them that was not database
                // work (pool wait, handoff into the blocking pool, wake-up).
                // `db_job_ms` is the work itself; the two together are the whole
                // cost of talking to the database for this page.
                tracing::debug!(
                    event = "history_page_read_completed",
                    session_id = id,
                    elapsed_ms,
                    entries,
                    cache_hit,
                    index_rebuilt,
                    db_reads = cost.closures,
                    db_job_ms = cost.job_micros / 1000,
                    db_handoff_ms = cost.handoff_micros() / 1000
                );
                if elapsed_ms >= 1000 {
                    tracing::warn!(
                        event = "history_page_read_slow",
                        session_id = id,
                        elapsed_ms,
                        entries,
                        cache_hit,
                        index_rebuilt,
                        db_reads = cost.closures,
                        db_job_ms = cost.job_micros / 1000,
                        db_handoff_ms = cost.handoff_micros() / 1000
                    );
                }
            }
            Err(error) => {
                tracing::warn!(event = "history_page_read_failed", session_id = id, elapsed_ms, ?before, ?offset, ?fragment_offset, %error)
            }
        }
        result
    }

    /// First-paint folded history: only the user prompt and the final answer of
    /// each requested exchange, with process counts for the lazy expand row.
    pub(crate) fn read_folded_history_page(
        &self,
        id: &str,
        before: Option<i64>,
        limit: Option<i64>,
    ) -> Result<serde_json::Value> {
        self.prepare_session(id)?;
        let store = self.storage()?;
        let snapshot = store.db.read_snapshot()?;
        let selection = snapshot.read(|db| {
            let skipped: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_imports WHERE session_id=?1 AND status='skipped')",
                [id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(!skipped, "session migration was skipped");
            read_folded_history_page(db, id, before, limit)
        })?;
        materialize_folded_page(selection, Some(store))
    }

    /// Contiguous display rows inside one exchange's ordinal range — the lazy
    /// expansion behind a folded first paint.
    pub(crate) fn read_exchange_entries_page(
        &self,
        id: &str,
        start: i64,
        end: i64,
        limit: Option<i64>,
        fragment_offset: Option<i64>,
    ) -> Result<serde_json::Value> {
        self.prepare_session(id)?;
        let store = self.storage()?;
        let snapshot = store.db.read_snapshot()?;
        let mut page = snapshot
            .read(|db| read_display_range_page(db, id, start, end, limit.unwrap_or(200)))?;
        if let Some(scope) = &mut page.snapshot {
            scope.use_read_snapshot(snapshot);
        }
        let (mut value, _) = materialize_display_page(
            page,
            None,
            fragment_offset,
            Some(store),
            Some(&self.history_fragments),
        )?;
        if let Some(object) = value.as_object_mut() {
            object.insert("endOffset".to_owned(), json!(end));
        }
        Ok(value)
    }
}

#[cfg(test)]
#[path = "paging_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "page_cache_tests.rs"]
mod page_cache_tests;
