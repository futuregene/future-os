//! Cooperative canonical transcript reads. SQL jobs return bounded raw pages;
//! JSON assembly and derived representations run outside the read workers.
use super::{stream::Encoding, ContentRange, READ_BYTES};
use crate::session::{identity::BoundIdentity, sqlite_store::SqliteStore};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[derive(Clone)]
pub(crate) struct Snapshot {
    session: BoundIdentity,
    identity: future_rpc::content_range::StorageIdentity,
    generation: i64,
    until: i64,
    read_snapshot: Option<crate::session::database::ReadSnapshot>,
    /// Whether this lease has already passed the scope guard. See [`Self::check`].
    checked: Arc<AtomicBool>,
    /// Where one page's database round trips are counted. See [`ReadTally`].
    tally: Arc<ReadTally>,
}

/// What one page read spent on database round trips.
///
/// `total` is the caller's side of every [`Snapshot::read`]: the wait for a
/// pooled connection, the handoff into the blocking pool, the job, and the trip
/// back. `job` is the part inside the closure, which is what
/// `readerJob`/`readerQueue` already measure process-wide. The difference is the
/// handoff — invisible to every existing metric, and the thing a page that opens
/// one closure per field, block and body pays thousands of times.
#[derive(Default)]
pub(crate) struct ReadTally {
    closures: AtomicU64,
    total_micros: AtomicU64,
    job_micros: AtomicU64,
}

/// One page's round-trip cost, in the units the log prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReadCost {
    pub closures: u64,
    pub total_micros: u64,
    pub job_micros: u64,
}

impl ReadCost {
    /// Everything that is not the job: pool wait, handoff, wake-up.
    pub(crate) fn handoff_micros(&self) -> u64 {
        self.total_micros.saturating_sub(self.job_micros)
    }
}

impl ReadTally {
    fn record(&self, total: std::time::Duration, job: std::time::Duration) {
        self.closures.fetch_add(1, Ordering::Relaxed);
        self.total_micros
            .fetch_add(total.as_micros() as u64, Ordering::Relaxed);
        self.job_micros
            .fetch_add(job.as_micros() as u64, Ordering::Relaxed);
    }

    pub(crate) fn cost(&self) -> ReadCost {
        ReadCost {
            closures: self.closures.load(Ordering::Relaxed),
            total_micros: self.total_micros.load(Ordering::Relaxed),
            job_micros: self.job_micros.load(Ordering::Relaxed),
        }
    }
}
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub position: i64,
    pub id: BoundIdentity,
}
struct Header {
    kind: String,
    role: Option<String>,
    run: Option<BoundIdentity>,
    metadata_generation: i64,
}
#[derive(Clone)]
struct Reference {
    field: String,
    range: ContentRange,
    encoding: Encoding,
}
#[derive(Clone, Copy)]
enum Column {
    Metadata,
    Content,
    SessionMetadata,
    BlockMetadata(i64),
    BlockText(i64),
    BlockArguments(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hydration {
    Full,
    Header,
    Display,
}

impl Snapshot {
    pub(crate) fn session_id(&self) -> &str {
        &self.session
    }
    pub(crate) fn session_key(&self) -> &BoundIdentity {
        &self.session
    }
    pub(crate) fn end_position(&self) -> i64 {
        self.until
    }
    pub(crate) fn capture(store: &SqliteStore, session: &str) -> Result<Self> {
        let session = session.to_owned();
        store.db.read(move |db| {
            let tx = db.transaction()?;
            let scope = Self::capture_from(&tx, &session)?;
            tx.commit()?;
            Ok(scope)
        })
    }

    /// Capture the page's identity in the same read transaction as its index
    /// rows. A history rewrite between two independently captured snapshots
    /// must never combine old ordinals with new entry bodies.
    pub(crate) fn capture_from(db: &Connection, session: &str) -> Result<Self> {
        let session = BoundIdentity::session(db, session)?;
        ensure!(
            super::format_bound(db, &session)? == super::FORMAT_VERSION,
            "wrong transcript reader format"
        );
        let live:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND revision>=0) AND NOT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id=?1)",[&session],|row|row.get(0))?;
        ensure!(live, "session is missing or not published");
        Ok(Self {
            session: session.clone(),
            read_snapshot: None,
            identity: super::transport::storage_identity(db)?,
            generation: generation(db, &session)?,
            checked: Arc::new(AtomicBool::new(false)),
            tally: Arc::new(ReadTally::default()),
            until: db
                .prepare_cached(
                    "SELECT coalesce(max(position),-1) FROM entries WHERE session_id=?1",
                )?
                .query_row([&session], |row| row.get(0))?,
        })
    }

    pub(crate) fn use_read_snapshot(&mut self, snapshot: crate::session::database::ReadSnapshot) {
        // Rollback-journal readers release their transaction before returning
        // to application code. The existing unpinned reader validates storage
        // identity and history generation on every range and before delivery.
        if snapshot.pins_transaction() {
            self.read_snapshot = Some(snapshot);
        }
    }

    /// Count this page's round trips into `tally`.
    pub(crate) fn share_tally(&mut self, tally: Arc<ReadTally>) {
        self.tally = tally;
    }

    #[track_caller]
    fn read<T: Send + 'static>(
        &self,
        store: &SqliteStore,
        read: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // Time both halves of one round trip: the caller's wait (pool, handoff,
        // wake-up) and the closure's own execution on the database thread. The
        // second number is what the process-wide metrics see; the first is what a
        // page pays per closure and nobody measured before.
        let started = std::time::Instant::now();
        let job_micros = Arc::new(AtomicU64::new(0));
        let observed = Arc::clone(&job_micros);
        let timed = move |db: &mut Connection| {
            let job = std::time::Instant::now();
            let result = read(db);
            observed.store(job.elapsed().as_micros() as u64, Ordering::Relaxed);
            result
        };
        let result = if let Some(snapshot) = &self.read_snapshot {
            snapshot.read(timed)
        } else {
            store.db.read(timed)
        };
        self.tally.record(
            started.elapsed(),
            std::time::Duration::from_micros(job_micros.load(Ordering::Relaxed)),
        );
        result
    }

    pub(crate) fn verify(&self, store: &SqliteStore) -> Result<()> {
        if let Some(snapshot) = &self.read_snapshot {
            snapshot.read(|_| Ok(()))?;
        }
        // The final authorization uses current data, not the leased old view:
        // deletion/reset/restore must still invalidate the response. It is
        // deliberately `check_now`: the lease-wide memo below belongs to the
        // snapshot this read was served from, and would answer for it.
        let scope = self.clone();
        store.db.fence(move |db| scope.check_now(db))
    }

    /// Immutable entry identity plus the page's current derived annotations.
    /// Appending another run leaves old bodies reusable; reset/restore/delete
    /// still require the normal scope verification before serving cached bytes.
    pub(crate) fn render_key(&self, entry: &Entry, overlay: &str) -> String {
        use sha2::{Digest, Sha256};
        let key = json!([
            self.identity.database_id,
            self.identity.restore_generation,
            self.session,
            self.generation,
            entry.position,
            entry.id,
            overlay
        ]);
        format!("{:x}", Sha256::digest(key.to_string().as_bytes()))
    }

    pub(crate) fn check(&self, db: &Connection) -> Result<()> {
        // Every closure of one page reuses the same leased WAL read transaction
        // (`use_read_snapshot`), and these three answers cannot change inside
        // one transaction. A page materializes one closure per field, block and
        // body — measured at ~40 per entry — so asking again on each of them
        // costs more than the read it guards: the two identity rows, the
        // generation and the liveness row were 55% of a 371-entry page's CPU,
        // almost all of it re-parsing the four statements. Ask once per lease;
        // `verify` still re-reads current data before the response is served.
        if self.read_snapshot.is_some() && self.checked.load(Ordering::Acquire) {
            return Ok(());
        }
        self.check_now(db)?;
        if self.read_snapshot.is_some() {
            self.checked.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// The guard itself, against whatever connection is handed in.
    pub(crate) fn check_now(&self, db: &Connection) -> Result<()> {
        ensure!(
            super::transport::storage_identity(db)? == self.identity,
            "transcript database generation changed"
        );
        ensure!(
            generation(db, &self.session)? == self.generation,
            "transcript changed during paged read"
        );
        let live: bool = db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND revision>=0) AND NOT EXISTS(SELECT 1 FROM session_tombstones WHERE session_id=?1)",
            )?
            .query_row([&self.session], |row| row.get(0))?;
        ensure!(live, "session was deleted during paged read");
        Ok(())
    }

    pub(crate) fn page(&self, store: &SqliteStore, after: i64) -> Result<Vec<Entry>> {
        let scope = self.clone();
        self.read(store, move |db| {
            let tx=db.savepoint()?;scope.check(&tx)?;
            let mut query=tx.prepare_cached("SELECT position,entry_id FROM entries WHERE session_id=?1 AND position>?2 AND position<=?3 ORDER BY position LIMIT 64")?;
            let rows=query.query_map(params![scope.session,after,scope.until],|row|Ok(Entry {position:row.get(0)?,id:row.get(1)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(rows.iter().map(|entry|entry.id.len()+16).sum::<usize>()<=READ_BYTES,"entry identity page exceeds budget");
            drop(query);tx.commit()?;Ok(rows)
        })
    }

    pub(crate) fn entry(&self, store: &SqliteStore, entry: &Entry) -> Result<Value> {
        self.entry_impl(store, entry, Hydration::Full)
    }

    /// Hydrate one identity page in one scoped read job. Ordinary transcript
    /// loading does not need a separate job for every header, column, block and
    /// reference; the same lossless assembly runs here against one savepoint.
    pub(crate) fn entries_page(&self, store: &SqliteStore, page: &[Entry]) -> Result<Vec<Value>> {
        self.page_impl(store, page, Hydration::Full)
    }

    /// The same page read, hydrated the way the display page is: fields the
    /// display projection does not consume are not fetched at all.
    ///
    /// This is the path a history page takes. One entry costs ~40 round trips
    /// when materialised on its own (`display`), and a page of 109 entries cost
    /// 1,426 of them — 26 ms of database work on the desktop process. The page
    /// read below asks the same questions as four statements and assembles the
    /// same values, so the JSON a client receives is byte-identical either way;
    /// what changes is how many times the reader talks to the database.
    pub(crate) fn display_page(&self, store: &SqliteStore, page: &[Entry]) -> Result<Vec<Value>> {
        self.page_impl(store, page, Hydration::Display)
    }

    /// The batched form of [`Self::header`]. A fork resolves its fork point and
    /// copies the parent through these headers, and on a long conversation the
    /// per-entry path costs several round trips per entry — thousands of them
    /// for one fork. This runs the same assembly as [`Self::header`] against one
    /// scoped read job per page.
    pub(crate) fn headers_page(&self, store: &SqliteStore, page: &[Entry]) -> Result<Vec<Value>> {
        self.page_impl(store, page, Hydration::Header)
    }

    fn page_impl(
        &self,
        store: &SqliteStore,
        page: &[Entry],
        hydration: Hydration,
    ) -> Result<Vec<Value>> {
        if page.is_empty() {
            return Ok(Vec::new());
        }
        let scope = self.clone();
        let entries = page.to_vec();
        let (values, metadata_generation) = self.read(store, move |db| {
            let tx = db.savepoint()?;
            scope.check(&tx)?;
            let first = entries.iter().map(|entry| entry.position).min().unwrap_or(-1);
            let last = entries.iter().map(|entry| entry.position).max().unwrap_or(-1);
            let wanted = entries
                .iter()
                .map(|entry| (entry.position, entry.id.clone()))
                .collect::<std::collections::HashMap<_, _>>();

            let mut rows = std::collections::HashMap::new();
            {
                let mut query = tx.prepare_cached(
                    "SELECT e.position,e.entry_id,e.entry_type,e.role,e.run_id,\n                     coalesce((SELECT future_gunzip(x.body) FROM entry_bodies x WHERE x.session_id=e.session_id AND x.position=e.position AND x.field='metadata'),e.metadata_json) AS metadata_json,\n                     e.content_json,coalesce(v.metadata_generation,0),s.current_metadata_json FROM entries e JOIN sessions s ON s.id=e.session_id LEFT JOIN content_history_versions v ON v.session_id=e.session_id WHERE e.session_id=?1 AND e.position>=?2 AND e.position<=?3 ORDER BY e.position",
                )?;
                let mapped = query.query_map(params![scope.session, first, last], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, BoundIdentity>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<BoundIdentity>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, Option<String>>(8)?,
                    ))
                })?;
                for row in mapped {
                    let (position, id, kind, role, run, metadata, content, generation, current) =
                        row?;
                    if wanted.get(&position) != Some(&id) {
                        continue;
                    }
                    rows.insert(
                        position,
                        (id, kind, role, run, metadata, content, generation, current),
                    );
                }
            }
            ensure!(
                rows.len() == entries.len(),
                "entry page changed during metadata read"
            );

            let mut blocks = std::collections::HashMap::<i64, Vec<Value>>::new();
            {
                let mut query = tx.prepare_cached(
                    "SELECT entry_position,ordinal,kind,\n                     coalesce(text,(SELECT future_gunzip(x.body) FROM message_block_bodies x\n                       WHERE x.session_id=message_blocks.session_id\n                         AND x.entry_position=message_blocks.entry_position\n                         AND x.ordinal=message_blocks.ordinal AND x.field='text')) AS text,\n                     tool_call_id,tool_name,\n                     coalesce(arguments_json,(SELECT future_gunzip(x.body) FROM message_block_bodies x\n                       WHERE x.session_id=message_blocks.session_id\n                         AND x.entry_position=message_blocks.entry_position\n                         AND x.ordinal=message_blocks.ordinal AND x.field='args')) AS arguments_json,\n                     is_error,metadata_json\n                     FROM message_blocks WHERE session_id=?1 AND entry_position>=?2 AND entry_position<=?3 ORDER BY entry_position,ordinal",
                )?;
                let mapped = query.query_map(params![scope.session, first, last], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<BoundIdentity>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<bool>>(7)?,
                        row.get::<_, String>(8)?,
                    ))
                })?;
                for row in mapped {
                    let (
                        position,
                        ordinal,
                        kind,
                        text,
                        tool_call_id,
                        name,
                        arguments,
                        is_error,
                        metadata,
                    ) = row?;
                    if !wanted.contains_key(&position) {
                        continue;
                    }
                    let list = blocks.entry(position).or_default();
                    ensure!(
                        ordinal == i64::try_from(list.len())?,
                        "message block order has a gap"
                    );
                    let mut block: Value = serde_json::from_str(&metadata)?;
                    if let Some(kind) = &kind {
                        block["type"] = json!(kind);
                    }
                    if let Some(text) = text {
                        block[if kind.as_deref() == Some("tool_result") {
                            "content"
                        } else {
                            "text"
                        }] = json!(text);
                    }
                    if let Some(id) = tool_call_id {
                        block[if kind.as_deref() == Some("tool_result") {
                            "tool_call_id"
                        } else {
                            "id"
                        }] = json!(id);
                    }
                    if let Some(name) = name {
                        block["name"] = json!(name);
                    }
                    if let Some(arguments) = arguments {
                        block["args"] = serde_json::from_str(&arguments)?;
                    }
                    if let Some(error) = is_error {
                        block["is_error"] = json!(error);
                    }
                    list.push(block);
                }
            }

            let mut references = std::collections::HashMap::<i64, Vec<(String, ContentRange, Encoding)>>::new();
            {
                let mut query = tx.prepare_cached(
                    "SELECT e.position,r.field,r.content_id,r.byte_offset,r.byte_length,r.encoding FROM content_references r JOIN entries e ON e.session_id=r.session_id AND e.entry_id=r.owner_id WHERE r.session_id=?1 AND e.position>=?2 AND e.position<=?3 AND r.owner_kind='entry' ORDER BY e.position,r.field",
                )?;
                let mapped = query.query_map(params![scope.session, first, last], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?;
                for row in mapped {
                    let (position, field, id, offset, length, encoding) = row?;
                    if !wanted.contains_key(&position) {
                        continue;
                    }
                    references.entry(position).or_default().push((
                        field,
                        ContentRange { id, offset, length },
                        Encoding::parse(&encoding)?,
                    ));
                }
            }

            let mut values = Vec::with_capacity(entries.len());
            let mut metadata_generation = None;
            for entry in &entries {
                let (id, kind, role, run, metadata, content, generation, current) =
                    rows.remove(&entry.position)
                        .context("entry disappeared during page read")?;
                ensure!(
                    id == entry.id,
                    "entry identity changed during page read"
                );
                let mut value: Value = serde_json::from_str(&metadata)?;
                ensure!(value.is_object(), "entry metadata is not an object");
                value["id"] = json!(entry.id);
                value["type"] = json!(kind);
                if let Some(role) = role {
                    value["role"] = json!(role);
                }
                if let Some(run) = run.filter(|_| {
                    !matches!(kind.as_str(), "run_started" | "run_terminal")
                }) {
                    ensure!(
                        value["meta"].is_null() || value["meta"].is_object(),
                        "canonical entry has invalid run metadata; refusing to overwrite it"
                    );
                    if !value["meta"].is_object() {
                        value["meta"] = json!({});
                    }
                    value["meta"]["run_id"] = json!(run);
                }
                if kind == "session_info" {
                    if let Some(expected) = metadata_generation {
                        ensure!(
                            expected == generation,
                            "session metadata generation changed within an entry page"
                        );
                    } else {
                        metadata_generation = Some(generation);
                    }
                    value["content"] = current
                        .map(|content| serde_json::from_str(&content))
                        .transpose()?
                        .unwrap_or(Value::Null);
                } else if let Some(content) = content {
                    if content == "[]" {
                        value["content"] = Value::Array(
                            blocks.remove(&entry.position).unwrap_or_default(),
                        );
                    } else {
                        value["content"] = serde_json::from_str(&content)?;
                    }
                }
                if let Some(entry_references) = references.remove(&entry.position) {
                    for (field, range, encoding) in entry_references {
                        // Header hydration keeps the stored shape but never reads a
                        // referenced body: a field the entry does not carry is
                        // recorded as its empty placeholder, exactly as the
                        // per-entry path does. A fork uses those placeholders to
                        // decide the field is unchanged and pin the parent's bytes.
                        if hydration == Hydration::Header {
                            if value.pointer(&field).is_none() {
                                let empty = if encoding == Encoding::Json {
                                    Value::Null
                                } else {
                                    json!("")
                                };
                                set_field(&mut value, &field, empty)?;
                            }
                            continue;
                        }
                        // Display hydration drops a field the projection never reads
                        // before its body is fetched, exactly as the per-entry path
                        // does — otherwise the batched read would ship bytes no
                        // client consumes.
                        if hydration == Hydration::Display && !display_field(&value, &field) {
                            continue;
                        }
                        let mut offset = range.offset;
                        let end = range
                            .offset
                            .checked_add(range.length)
                            .context("content range overflow")?;
                        let mut raw = String::new();
                        while offset < end {
                            let budget = usize::try_from(end - offset)?.min(READ_BYTES);
                            let page = super::read(&tx, range.id, offset, budget)?;
                            ensure!(
                                !page.text.is_empty(),
                                "canonical range is incomplete"
                            );
                            offset = page.next_offset;
                            raw.push_str(&page.text);
                        }
                        set_field(&mut value, &field, decode(encoding, raw)?)?;
                    }
                }
                values.push(value);
            }
            tx.commit()?;
            Ok((values, metadata_generation))
        })?;
        self.verify(store)?;
        if let Some(expected) = metadata_generation {
            let scope = self.clone();
            self.read(store, move |db| {
                let tx = db.savepoint()?;
                scope.check(&tx)?;
                ensure!(
                    super::metadata::generation(&tx, &scope.session)? == expected,
                    "session metadata changed during paged read"
                );
                tx.commit()?;
                Ok(())
            })?;
        }
        Ok(values)
    }

    pub(crate) fn header(&self, store: &SqliteStore, entry: &Entry) -> Result<Value> {
        self.entry_impl(store, entry, Hydration::Header)
    }

    /// Hydrate exactly the fields consumed by the existing public projection.
    /// Unknown blocks and public metadata stay lossless; discarded root/known-
    /// block extensions remain available through full/context/export reads.
    ///
    /// The page read no longer goes through this: `display_page` asks the same
    /// questions as four statements instead of one per field. It is kept as the
    /// reference the batched path is checked against.
    #[cfg(test)]
    pub(crate) fn display(&self, store: &SqliteStore, entry: &Entry) -> Result<Value> {
        self.entry_impl(store, entry, Hydration::Display)
    }

    fn entry_impl(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        hydration: Hydration,
    ) -> Result<Value> {
        ensure!(
            entry.position <= self.until,
            "entry is beyond the captured transcript"
        );
        let (scope, locator) = (self.clone(), entry.clone());
        let header=self.read(store, move |db| {
            let tx=db.savepoint()?;scope.check(&tx)?;
            let mut statement=tx.prepare_cached("SELECT e.entry_type,e.role,e.run_id,coalesce(v.metadata_generation,0) FROM entries e LEFT JOIN content_history_versions v ON v.session_id=e.session_id WHERE e.session_id=?1 AND e.position=?2 AND e.entry_id=?3")?;
            let header=statement.query_row(params![scope.session,locator.position,locator.id],|row|Ok(Header {kind:row.get(0)?,role:row.get(1)?,run:row.get(2)?,metadata_generation:row.get(3)?}))?;
            drop(statement);
            tx.commit()?;Ok(header)
        })?;
        let metadata = self
            .column(store, entry, Column::Metadata, None)?
            .context("entry metadata is missing")?;
        let mut value: Value = serde_json::from_slice(&metadata)?;
        ensure!(value.is_object(), "entry metadata is not an object");
        value["id"] = json!(entry.id);
        value["type"] = json!(header.kind);
        if let Some(role) = header.role {
            value["role"] = json!(role);
        }
        if let Some(run) = header
            .run
            .filter(|_| !matches!(header.kind.as_str(), "run_started" | "run_terminal"))
        {
            ensure!(
                value["meta"].is_null() || value["meta"].is_object(),
                "canonical entry has invalid run metadata; refusing to overwrite it"
            );
            if !value["meta"].is_object() {
                value["meta"] = json!({});
            }
            value["meta"]["run_id"] = json!(run);
        }
        if header.kind == "session_info" {
            if let Some(content) = self.column(
                store,
                entry,
                Column::SessionMetadata,
                Some(header.metadata_generation),
            )? {
                value["content"] = serde_json::from_slice(&content)?;
            } else {
                value["content"] = Value::Null;
            }
        } else if let Some(content) = self.column(store, entry, Column::Content, None)? {
            if content == b"[]" {
                value["content"] = Value::Array(self.blocks(store, entry)?);
            } else {
                value["content"] = serde_json::from_slice(&content)?;
            }
        }
        let mut after = String::new();
        loop {
            let references = self.references(store, entry, &after)?;
            if references.is_empty() {
                break;
            }
            for reference in references {
                after = reference.field.clone();
                if hydration == Hydration::Header {
                    if value.pointer(&reference.field).is_none() {
                        let empty = if reference.encoding == Encoding::Json {
                            Value::Null
                        } else {
                            json!("")
                        };
                        set_field(&mut value, &reference.field, empty)?;
                    }
                    continue;
                }
                if hydration == Hydration::Display && !display_field(&value, &reference.field) {
                    continue;
                }
                let raw = self.body(store, entry, &reference)?;
                let field = decode(reference.encoding, raw)?;
                set_field(&mut value, &reference.field, field)?;
            }
        }
        self.verify(store)?;
        if header.kind == "session_info" {
            let (scope, expected) = (self.clone(), header.metadata_generation);
            self.read(store, move |db| {
                let tx = db.savepoint()?;
                scope.check(&tx)?;
                ensure!(
                    super::metadata::generation(&tx, &scope.session)? == expected,
                    "session metadata changed during paged read"
                );
                tx.commit()?;
                Ok(())
            })?;
        }
        Ok(value)
    }

    /// Targeted tool/detail fields: do not load the other blocks or invisible
    /// protocol extensions in the same assistant entry just to read one call.
    pub(crate) fn field(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        pointer: &str,
    ) -> Result<Option<Value>> {
        ensure!(
            entry.position <= self.until,
            "entry is beyond the captured transcript"
        );
        let (scope, locator, field) = (self.clone(), entry.clone(), pointer.to_owned());
        let reference=self.read(store, move |db| {
            let tx=db.savepoint()?;scope.check(&tx)?;
            let reference=tx.query_row("SELECT r.content_id,r.byte_offset,r.byte_length,r.encoding FROM content_references r JOIN entries e ON e.session_id=r.session_id AND e.entry_id=r.owner_id WHERE e.session_id=?1 AND e.position=?2 AND e.entry_id=?3 AND r.owner_kind='entry' AND r.field=?4",
                params![scope.session,locator.position,locator.id,field],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get::<_,String>(3)?))).optional()?;
            tx.commit()?;Ok(reference)
        })?;
        let value = if let Some((id, offset, length, encoding)) = reference {
            let reference = Reference {
                field: pointer.into(),
                range: ContentRange { id, offset, length },
                encoding: Encoding::parse(&encoding)?,
            };
            Some(decode(
                reference.encoding,
                self.body(store, entry, &reference)?,
            )?)
        } else if pointer == "/meta/shell_result" {
            let metadata = self
                .column(store, entry, Column::Metadata, None)?
                .context("entry metadata is missing")?;
            serde_json::from_slice::<Value>(&metadata)?
                .pointer(pointer)
                .cloned()
        } else if let Some(field) = pointer
            .strip_prefix("/content/")
            .filter(|field| !field.contains('/'))
        {
            self.column(store, entry, Column::Content, None)?
                .map(|raw| -> Result<Option<Value>> {
                    Ok(serde_json::from_slice::<Value>(&raw)?
                        .pointer(&format!("/{field}"))
                        .cloned())
                })
                .transpose()?
                .flatten()
        } else {
            let components = pointer.split('/').collect::<Vec<_>>();
            ensure!(
                components.len() == 4 && components[0].is_empty() && components[1] == "content",
                "unsupported targeted content field"
            );
            let ordinal: i64 = components[2].parse()?;
            ensure!(ordinal >= 0, "invalid block ordinal");
            let column = match components[3] {
                "args" => Column::BlockArguments(ordinal),
                "text" | "content" => Column::BlockText(ordinal),
                _ => anyhow::bail!("unsupported targeted block field"),
            };
            self.column(store, entry, column, None)?
                .map(|raw| -> Result<Value> {
                    if components[3] == "args" {
                        Ok(serde_json::from_slice(&raw)?)
                    } else {
                        Ok(json!(String::from_utf8(raw)?))
                    }
                })
                .transpose()?
        };
        self.verify(store)?;
        Ok(value)
    }

    fn column(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        column: Column,
        metadata_generation: Option<i64>,
    ) -> Result<Option<Vec<u8>>> {
        let mut bytes = Vec::new();
        let mut expected = None;
        loop {
            let (scope, entry, offset) = (self.clone(), entry.clone(), i64::try_from(bytes.len())?);
            let (length,piece)=self.read(store, move |db| {
                let tx=db.savepoint()?;scope.check(&tx)?;
                let (expression,join,ordinal)=match column {
                    Column::Metadata=>("coalesce((SELECT future_gunzip(x.body) FROM entry_bodies x WHERE x.session_id=e.session_id AND x.position=e.position AND x.field='metadata'),e.metadata_json)","",None),
                    Column::Content=>("e.content_json","",None),
                    Column::SessionMetadata=>("s.current_metadata_json","JOIN sessions s ON s.id=e.session_id",None),
                    Column::BlockMetadata(ordinal)=>("b.metadata_json","JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position AND b.ordinal=?6",Some(ordinal)),
                    Column::BlockText(ordinal)=>("coalesce(b.text,(SELECT future_gunzip(x.body) FROM message_block_bodies x WHERE x.session_id=b.session_id AND x.entry_position=b.entry_position AND x.ordinal=b.ordinal AND x.field='text'))","JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position AND b.ordinal=?6",Some(ordinal)),
                    Column::BlockArguments(ordinal)=>("coalesce(b.arguments_json,(SELECT future_gunzip(x.body) FROM message_block_bodies x WHERE x.session_id=b.session_id AND x.entry_position=b.entry_position AND x.ordinal=b.ordinal AND x.field='args'))","JOIN message_blocks b ON b.session_id=e.session_id AND b.entry_position=e.position AND b.ordinal=?6",Some(ordinal)),
                };
                if let Some(expected)=metadata_generation {
                    ensure!(super::metadata::generation(&tx,&scope.session)?==expected,"session metadata changed during paged read");
                }
                let extra=if ordinal.is_some() {""} else {" AND ?6 IS NULL"};
                let sql=format!("SELECT length(CAST({expression} AS BLOB)),substr(CAST({expression} AS BLOB),?4+1,?5) FROM entries e {join} WHERE e.session_id=?1 AND e.position=?2 AND e.entry_id=?3 {extra}");
                let mut statement=tx.prepare_cached(&sql)?;
                let result:Option<(Option<i64>,Option<Vec<u8>>)>=statement.query_row(params![scope.session,entry.position,entry.id,offset,READ_BYTES as i64,ordinal],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
                drop(statement);
                let result=result.context("entry changed during metadata read")?;
                tx.commit()?;Ok(result)
            })?;
            let Some(length) = length else {
                ensure!(bytes.is_empty(), "metadata became null during read");
                return Ok(None);
            };
            ensure!(
                expected.is_none_or(|expected| expected == length),
                "metadata length changed during read"
            );
            expected = Some(length);
            if length == 0 {
                ensure!(bytes.is_empty(), "metadata became empty during read");
                return Ok(Some(bytes));
            }
            let piece = piece.context("metadata page is missing")?;
            ensure!(piece.len() <= READ_BYTES, "metadata page exceeds budget");
            if offset < length {
                ensure!(!piece.is_empty(), "metadata read made no progress");
            }
            bytes.try_reserve(piece.len())?;
            bytes.extend(piece);
            if i64::try_from(bytes.len())? == length {
                return Ok(Some(bytes));
            }
            ensure!(
                i64::try_from(bytes.len())? < length,
                "metadata page crossed its boundary"
            );
        }
    }

    fn blocks(&self, store: &SqliteStore, entry: &Entry) -> Result<Vec<Value>> {
        let mut after = -1;
        let mut blocks = Vec::new();
        loop {
            let (scope, locator) = (self.clone(), entry.clone());
            let rows=self.read(store, move |db| {
                let tx=db.savepoint()?;scope.check(&tx)?;
                let mut query=tx.prepare_cached("SELECT b.ordinal,b.kind,b.tool_call_id,b.tool_name,b.is_error FROM message_blocks b JOIN entries e ON e.session_id=b.session_id AND e.position=b.entry_position WHERE e.session_id=?1 AND e.entry_id=?2 AND e.position=?3 AND b.ordinal>?4 ORDER BY b.ordinal LIMIT 64")?;
                let rows=query.query_map(params![scope.session,locator.id,locator.position,after],|row|Ok((row.get::<_,i64>(0)?,row.get::<_,Option<String>>(1)?,row.get::<_,Option<String>>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,Option<bool>>(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
                ensure!(rows.iter().map(|(_,kind,id,name,_)|kind.as_ref().map_or(0,String::len)+id.as_ref().map_or(0,String::len)+name.as_ref().map_or(0,String::len)+40).sum::<usize>()<=READ_BYTES,"block identity page exceeds budget");
                drop(query);tx.commit()?;Ok(rows)
            })?;
            if rows.is_empty() {
                break;
            }
            for (ordinal, kind, id, name, error) in rows {
                ensure!(
                    ordinal == i64::try_from(blocks.len())?,
                    "message block order has a gap"
                );
                let raw = self
                    .column(store, entry, Column::BlockMetadata(ordinal), None)?
                    .context("block metadata is missing")?;
                let mut block: Value = serde_json::from_slice(&raw)?;
                if let Some(kind) = &kind {
                    block["type"] = json!(kind);
                }
                if let Some(text) = self.column(store, entry, Column::BlockText(ordinal), None)? {
                    block[if kind.as_deref() == Some("tool_result") {
                        "content"
                    } else {
                        "text"
                    }] = json!(String::from_utf8(text)?);
                }
                if let Some(id) = id {
                    block[if kind.as_deref() == Some("tool_result") {
                        "tool_call_id"
                    } else {
                        "id"
                    }] = json!(id);
                }
                if let Some(name) = name {
                    block["name"] = json!(name);
                }
                if let Some(args) =
                    self.column(store, entry, Column::BlockArguments(ordinal), None)?
                {
                    block["args"] = serde_json::from_slice(&args)?;
                }
                if let Some(error) = error {
                    block["is_error"] = json!(error);
                }
                blocks.push(block);
                after = ordinal;
            }
        }
        Ok(blocks)
    }

    fn references(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        after: &str,
    ) -> Result<Vec<Reference>> {
        let (scope, entry, after) = (self.clone(), entry.clone(), after.to_owned());
        self.read(store, move |db| {
            let tx=db.savepoint()?;scope.check(&tx)?;
            let mut query=tx.prepare_cached("SELECT r.field,r.content_id,r.byte_offset,r.byte_length,r.encoding FROM content_references r JOIN entries e ON e.session_id=r.session_id AND e.entry_id=r.owner_id WHERE r.session_id=?1 AND e.position=?2 AND e.entry_id=?3 AND r.owner_kind='entry' AND r.field>?4 ORDER BY r.field LIMIT 64")?;
            let mut cursor=query.query(params![scope.session,entry.position,entry.id,after])?;
            let mut rows=Vec::new();let mut bytes=0usize;
            while let Some(row)=cursor.next()? {
                let field:String=row.get(0)?;let size=field.len()+96;
                if !rows.is_empty() && bytes+size>READ_BYTES {break;}
                ensure!(size<=READ_BYTES,"content field identity exceeds page budget");
                let encoding:String=row.get(4)?;
                rows.push(Reference {field,range:ContentRange{id:row.get(1)?,offset:row.get(2)?,length:row.get(3)?},encoding:Encoding::parse(&encoding)?});bytes+=size;
            }
            drop(cursor);drop(query);tx.commit()?;Ok(rows)
        })
    }

    fn body(&self, store: &SqliteStore, entry: &Entry, reference: &Reference) -> Result<String> {
        let mut offset = reference.range.offset;
        let end = offset
            .checked_add(reference.range.length)
            .context("content range overflow")?;
        let mut body = String::new();
        loop {
            let piece = self.reference_page(
                store,
                entry,
                reference,
                offset,
                (end - offset).min(READ_BYTES as i64) as usize,
            )?;
            if offset == end {
                ensure!(
                    piece.text.is_empty() && piece.next_offset == offset,
                    "invalid empty content range"
                );
                break;
            }
            ensure!(
                piece.next_offset > offset && piece.next_offset <= end,
                "content read made invalid progress"
            );
            offset = piece.next_offset;
            body.try_reserve(piece.text.len())?;
            body.push_str(&piece.text);
            if offset == end {
                break;
            }
        }
        Ok(body)
    }
    fn reference_page(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        reference: &Reference,
        offset: i64,
        limit: usize,
    ) -> Result<super::ContentPage> {
        let end = reference
            .range
            .offset
            .checked_add(reference.range.length)
            .context("content range overflow")?;
        ensure!(
            offset >= reference.range.offset
                && offset <= end
                && limit <= READ_BYTES
                && i64::try_from(limit)? <= end - offset,
            "content read exceeds its field range"
        );
        let (scope, entry, reference) = (self.clone(), entry.clone(), reference.clone());
        self.read(store, move |db| {
            let tx = db.savepoint()?;
            scope.check_reference(&tx, &entry, &reference)?;
            let piece = super::read(&tx, reference.range.id, offset, limit)?;
            tx.commit()?;
            Ok(piece)
        })
    }

    fn check_reference(&self, db: &Connection, entry: &Entry, reference: &Reference) -> Result<()> {
        self.check(db)?;
        let mut statement=db.prepare_cached("SELECT r.content_id,r.byte_offset,r.byte_length,r.encoding FROM content_references r JOIN entries e ON e.session_id=r.session_id AND e.entry_id=r.owner_id WHERE r.session_id=?1 AND e.position=?2 AND e.entry_id=?3 AND r.owner_kind='entry' AND r.field=?4")?;
        let current: Option<(i64, i64, i64, String)> = statement
            .query_row(
                params![self.session, entry.position, entry.id, reference.field],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        drop(statement);
        ensure!(
            current
                == Some((
                    reference.range.id,
                    reference.range.offset,
                    reference.range.length,
                    reference.encoding.name().into()
                )),
            "entry content reference changed during read"
        );
        Ok(())
    }

    fn verify_reference(
        &self,
        store: &SqliteStore,
        entry: &Entry,
        reference: &Reference,
    ) -> Result<()> {
        let (scope, entry, reference) = (self.clone(), entry.clone(), reference.clone());
        self.read(store, move |db| {
            let tx = db.savepoint()?;
            scope.check_reference(&tx, &entry, &reference)?;
            tx.commit()?;
            Ok(())
        })
    }
}

fn display_field(value: &Value, pointer: &str) -> bool {
    if pointer == "/meta" || pointer.starts_with("/meta/") {
        return true;
    }
    if pointer == "/content" {
        return true;
    }
    let Some(path) = pointer.strip_prefix("/content/") else {
        return false;
    };
    if !value["content"].is_array() {
        return true;
    }
    let Some((ordinal, field)) = path.split_once('/') else {
        return true;
    };
    let Some(block) = ordinal
        .parse::<usize>()
        .ok()
        .and_then(|ordinal| value["content"].get(ordinal))
    else {
        return true;
    };
    match block["type"].as_str() {
        Some("text" | "reasoning") => matches!(field, "text" | "provider_metadata"),
        Some("tool_call") => matches!(field, "args" | "provider_metadata"),
        Some("tool_result") => matches!(field, "content" | "provider_metadata"),
        // An unrecognized/invalid image shape is itself the public data field.
        // Unknown future blocks also retain their complete opaque contents.
        _ => true,
    }
}

fn decode(encoding: Encoding, raw: String) -> Result<Value> {
    Ok(match encoding {
        Encoding::Text => json!(raw),
        Encoding::Json => serde_json::from_str(&raw)?,
        Encoding::ShellSummary => json!(future_rpc::shell_result::model_summary(
            &serde_json::from_str(&raw)?
        )),
        Encoding::ToolArgumentsStringV1 => {
            let mut value = json!(raw);
            future_rpc::tool_arguments::repair_string_v1(&mut value);
            value
        }
    })
}

fn generation(db: &Connection, session: &BoundIdentity) -> Result<i64> {
    Ok(db
        .prepare_cached(
            "SELECT coalesce((SELECT generation FROM content_history_versions WHERE session_id=?1),0)",
        )?
        .query_row([session], |row| row.get(0))?)
}

fn set_field(entry: &mut Value, pointer: &str, value: Value) -> Result<()> {
    if let Some(slot) = entry.pointer_mut(pointer) {
        *slot = value;
        return Ok(());
    }
    let (parent, leaf) = pointer
        .rsplit_once('/')
        .context("invalid entry field pointer")?;
    let object = entry
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .context("entry field has no owning object")?;
    object.insert(leaf.replace("~1", "/").replace("~0", "~"), value);
    Ok(())
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;

#[path = "reader_recall.rs"]
mod recall;

#[path = "reader_summary.rs"]
mod summary;

pub(crate) use summary::SessionDirectoryRow;
#[cfg(test)]
pub(crate) use summary::BATCH_SUMMARY_SQL;

#[path = "reader_intent.rs"]
mod intent;

#[path = "reader_derived.rs"]
mod derived;
