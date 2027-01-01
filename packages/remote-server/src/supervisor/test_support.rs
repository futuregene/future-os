//! In-memory host for package-owned supervisor checks.
use super::*;
use crate::services::*;
use serde_json::Value;

type InvitePause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<Invitation>,
);
#[derive(Default)]
pub(super) struct MemoryHost {
    pub slots: Mutex<Vec<PairingCreds>>,
    pub invitation: Mutex<Option<InvitePause>>,
    /// How many invitations were asked for. A retry that reaches the platform
    /// again instead of retrying what it already minted shows up here.
    pub invites: std::sync::atomic::AtomicU64,
    /// How many business commands reached the host. Single-flight deduplication
    /// is only observable here: a cached reply means the host was never asked.
    pub business_calls: std::sync::atomic::AtomicU64,
    pub active: Mutex<Option<String>>,
    /// Pair ids whose invitation was queued for deletion, in order. An
    /// invitation nobody claimed has no credential, so this is the only record
    /// that "cancelling" reached the platform at all.
    pub revoked_invitations: Mutex<Vec<String>>,
    pub catalog_reads: Mutex<Vec<String>>,
    /// How many times the machine re-minted this device's grant. A rebuild goes
    /// through `recovery_plan` -> `host.refresh`; a restart that skipped it would
    /// present the same grant again, which is what the bug this guards did.
    pub refreshes: std::sync::atomic::AtomicU64,
    /// Answers the next `refresh` calls hand back, oldest first.
    pub refresh_answers: Mutex<std::collections::VecDeque<Result<PairingCreds, crate::Error>>>,
    /// Whether the host's catalogue has changed since the last read. A fixture
    /// that never raises this describes a machine whose list never moves.
    pub dirty: std::sync::atomic::AtomicBool,
    /// What `catalog_generation` answers. `None` is the default so fixtures
    /// that mutate `directory` directly still get read on every tick; a fixture
    /// exercising the publisher's skip path sets `Some(n)` and advances it.
    pub generation: Mutex<Option<u64>>,
    /// What this host reports as its catalogue, when a check is about what
    /// travels in a presence rather than about the read path. `None` is the
    /// default (a machine that reports nothing) and keeps every other fixture
    /// behaving exactly as before.
    pub directory: Mutex<Option<(Value, Value)>>,
    /// What a *windowed* catalogue read answers, when a check is about the window
    /// rather than about paging: the rows the newest page holds, where that page
    /// ends, and how many roots there are in total. `None` pages the whole list,
    /// which is what a host that keeps no cursor does.
    pub window_page: Mutex<Option<(Value, Option<String>, i64)>>,
    /// Conversations this host still has. The delta lane asks only about rows
    /// that left a windowed packet, and the answer decides between "the reader
    /// still has it" and "it is gone, say so".
    pub still_exists: Mutex<Vec<String>>,
    pub catalog_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            std::sync::mpsc::Receiver<()>,
        )>,
    >,
    /// The files this host can serve, keyed by transfer id. `None` is the
    /// default and keeps every other fixture's "unused fixture file" refusal:
    /// a check about the transfer lane asks for a host that has a file, and
    /// nothing else in the suite should suddenly start succeeding a download.
    /// Uploads are recorded in `uploads` and never overwrite these: one side of
    /// the lane writing is not the other side's catalogue changing.
    pub files: Mutex<Option<std::collections::HashMap<String, Vec<u8>>>>,
    /// Every chunk this host was asked to store, in arrival order.
    pub uploads: Mutex<Vec<(String, u64, Vec<u8>)>>,
    /// How long a download read takes.
    ///
    /// A fixture that answers instantly can never fill the transfer lane's
    /// four-slot window: the read is finished before the next pull is decoded.
    /// `None` is the ordinary host and keeps every other check's timing as it
    /// was.
    pub download_delay: Mutex<Option<std::time::Duration>>,
    /// Where a mint is held, and what releases it. A renewal is a platform round
    /// trip, so a check that has to move this machine's state *while* the mint is
    /// in flight (a takeover, an unpair) needs the wait to be something it can
    /// hold on purpose rather than race against.
    pub refresh_pause: Mutex<
        Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
    /// Whether this host's credential store refuses a write, and how many writes
    /// it was asked for. The renewal lane installs a minted grant only once the
    /// store has it, so a store that cannot write is the state that leaves the
    /// previous generation serving — and the counter is what tells a retry from
    /// a lane that gave up.
    pub save_fails: std::sync::atomic::AtomicBool,
    pub saves: std::sync::atomic::AtomicU64,
}

/// How many bytes one fixture chunk answers with.
///
/// The real host chooses this; the lane under test only has to carry what it is
/// given, so a size small enough to make several chunks out of a short file is
/// the one that shows an index actually selecting a range.
pub(super) const FIXTURE_CHUNK: usize = 4;
impl BusinessHost for MemoryHost {
    fn execute<'a>(
        &'a self,
        cmd: future_remote_protocol::IncomingCmd,
        reply: &'a dyn ReplySink,
    ) -> BoxFuture<'a, ()> {
        self.business_calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move {
            // A read page is the one business answer with a second carrier: a
            // fixture that can only `send` could never exercise `send_binary`,
            // which is the arm the declared `read_binary_v1` selects.
            if cmd.cmd_type == "get_read_chunk" {
                reply
                    .send_binary(
                        serde_json::json!({ "readChunk": {
                            "id": cmd.id,
                            "offset": 0,
                            "nextOffset": 5,
                            "totalBytes": 9,
                        }}),
                        b"hello".to_vec(),
                    )
                    .await;
                return;
            }
            reply
                .send(false, Value::Null, Some("unused fixture business".into()))
                .await;
        })
    }
}
impl PairingHost for MemoryHost {
    fn load(&self) -> Option<PairingCreds> {
        self.slots.lock().unwrap().first().cloned()
    }
    fn load_slots(&self) -> Vec<PairingCreds> {
        self.slots.lock().unwrap().clone()
    }
    fn active_slot(&self) -> Option<String> {
        self.active.lock().unwrap().clone()
    }
    fn set_active(&self, pair: &str) -> Result<(), crate::Error> {
        *self.active.lock().unwrap() = Some(pair.into());
        Ok(())
    }
    fn remove_slot(&self, pair: &str) -> Result<(), crate::Error> {
        self.slots.lock().unwrap().retain(|c| c.pair_id != pair);
        Ok(())
    }
    fn save(&self, creds: &PairingCreds) -> Result<(), crate::Error> {
        self.saves.fetch_add(1, Ordering::AcqRel);
        if self.save_fails.load(Ordering::Acquire) {
            return Err(crate::Error::Message(
                "the fixture credential store is read-only".into(),
            ));
        }
        let mut slots = self.slots.lock().unwrap();
        slots.retain(|c| c.pair_id != creds.pair_id);
        slots.push(creds.clone());
        Ok(())
    }
    fn clear(&self) -> Result<(), crate::Error> {
        self.slots.lock().unwrap().clear();
        Ok(())
    }
    fn invite(&self, _: bool, _: &[String]) -> BoxFuture<'_, Result<Invitation, crate::Error>> {
        self.invites.fetch_add(1, Ordering::AcqRel);
        let pause = self.invitation.lock().unwrap().take();
        Box::pin(async move {
            let Some((entered, result)) = pause else {
                return Err(crate::Error::Message("unused fixture invitation".into()));
            };
            let _ = entered.send(());
            result
                .await
                .map_err(|_| crate::Error::Message("fixture invitation cancelled".into()))
        })
    }
    fn refresh(&self, creds: PairingCreds) -> BoxFuture<'_, Result<PairingCreds, crate::Error>> {
        self.refreshes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // A queued answer is how a test drives the renewal policy: a mint that
        // comes back renewed, one that comes back expired, one the platform
        // refuses. An empty queue is the ordinary host, which hands back what it
        // was given.
        let queued = self.refresh_answers.lock().unwrap().pop_front();
        let pause = self.refresh_pause.lock().unwrap().take();
        Box::pin(async move {
            if let Some((entered, release)) = pause {
                let _ = entered.send(());
                let _ = release.await;
            }
            match queued {
                Some(answer) => answer,
                None => Ok(creds),
            }
        })
    }
    fn queue_revoke(&self, _: &PairingCreds) -> Result<(), crate::Error> {
        Ok(())
    }
    fn queue_revoke_invitation(&self, pair_id: &str) -> Result<(), crate::Error> {
        self.revoked_invitations
            .lock()
            .unwrap()
            .push(pair_id.to_string());
        Ok(())
    }
    fn retry_revokes(&self) -> BoxFuture<'_, Result<(), crate::Error>> {
        Box::pin(async { Ok(()) })
    }
}
impl StateHost for MemoryHost {
    fn catalog_epoch(&self) -> String {
        "fixture_epoch".into()
    }
    fn sessions(&self, _: &str) -> Option<(Value, String)> {
        let directory = self.directory.lock().unwrap();
        let (sessions, _) = directory.as_ref()?;
        Some((sessions.clone(), sessions.to_string()))
    }
    fn sessions_catalog(&self, pair: &str) -> Option<SessionsCatalog> {
        self.catalog_reads.lock().unwrap().push(pair.into());
        if let Some((entered, release)) = self.catalog_pause.lock().unwrap().take() {
            let _ = entered.send(());
            let _ = release.recv();
        }
        // The publisher reads this, not `sessions`: a host that answers `None`
        // here describes a machine with no catalogue to publish.
        let directory = self.directory.lock().unwrap();
        let (sessions, _) = directory.as_ref()?;
        Some(catalog_of(sessions))
    }
    fn sessions_catalog_page(
        &self,
        pair: &str,
        _cursor: Option<&str>,
        limit: i64,
    ) -> Option<SessionsCatalog> {
        if limit <= 0 {
            return self.sessions_catalog(pair);
        }
        let page = self.window_page.lock().unwrap().clone();
        let (rows, next, total) = match page {
            Some(page) => page,
            None => {
                let whole = self.sessions_catalog(pair)?;
                let rows = whole
                    .payload
                    .get("sessions")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                let total = rows.as_array().map(Vec::len).unwrap_or_default() as i64;
                (rows, None, total)
            }
        };
        let mut payload = serde_json::json!({
            "pairId": pair,
            "sessions": rows,
            "version": "v1",
            "windowed": true,
            "totalRoots": total,
        });
        if let Some(cursor) = next {
            payload["nextCursor"] = Value::String(cursor);
        }
        Some(catalog_of(&payload))
    }
    fn session_still_exists(&self, session_id: &str) -> bool {
        self.still_exists
            .lock()
            .unwrap()
            .iter()
            .any(|known| known == session_id)
    }
    fn workspaces(&self) -> Option<(Value, String)> {
        let directory = self.directory.lock().unwrap();
        let (_, workspaces) = directory.as_ref()?;
        Some((workspaces.clone(), workspaces.to_string()))
    }
    fn catalog_revisions(&self) -> (String, u64, u64) {
        ("fixture_epoch".into(), 0, 0)
    }
    fn catalog_dirty(&self) -> bool {
        self.dirty.load(std::sync::atomic::Ordering::Acquire)
    }
    fn catalog_generation(&self) -> Option<u64> {
        *self.generation.lock().unwrap()
    }
    fn agent_available(&self) -> bool {
        false
    }
    fn monitor_agent(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
}
impl FileHost for MemoryHost {
    fn upload_chunk(&self, transfer: &str, index: u64, bytes: &[u8]) -> Result<Value, String> {
        let files = self.files.lock().unwrap();
        if files.is_none() {
            return Err("unused fixture file".into());
        }
        self.uploads
            .lock()
            .unwrap()
            .push((transfer.to_string(), index, bytes.to_vec()));
        Ok(serde_json::json!({ "index": index }))
    }
    fn download_chunk(&self, transfer: &str, index: u64) -> Result<Vec<u8>, crate::Error> {
        // Applied before the file lock: the point of the delay is a read that is
        // still in flight, and holding the catalogue while it sleeps would make
        // the fixture's other readers wait on it too.
        if let Some(delay) = *self.download_delay.lock().unwrap() {
            std::thread::sleep(delay);
        }
        let files = self.files.lock().unwrap();
        let Some(files) = files.as_ref() else {
            return Err(crate::Error::Message("unused fixture file".into()));
        };
        let Some(bytes) = files.get(transfer) else {
            return Err(crate::Error::Message(format!(
                "no such transfer: {transfer}"
            )));
        };
        let start = (index as usize) * FIXTURE_CHUNK;
        if start >= bytes.len() {
            return Err(crate::Error::Message(format!(
                "chunk {index} is past the end of {transfer}"
            )));
        }
        Ok(bytes[start..(start + FIXTURE_CHUNK).min(bytes.len())].to_vec())
    }
    fn prune_transfers(&self) {}
    fn clear_transfers(&self) {}
    fn clear_preview_cache(&self) {}
}
/// One catalogue, derived from the rows a fixture reports.
///
/// `payload` is what a client receives whole; `structural` is the same rows with
/// their recency removed, so a change here is content a recency packet cannot
/// patch; `activity` is every row's absolute recency, which the publisher filters
/// against what it already told this connection.
fn catalog_of(sessions: &Value) -> SessionsCatalog {
    let rows = sessions
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let stripped: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut row = row.clone();
            if let Some(object) = row.as_object_mut() {
                object.remove("lastMessageAt");
            }
            row
        })
        .collect();
    let activity = rows
        .iter()
        .filter_map(|row| {
            Some((
                row.get("sessionId")?.as_str()?.to_string(),
                row.get("lastMessageAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            ))
        })
        .collect();
    SessionsCatalog {
        payload: sessions.clone(),
        structural: serde_json::to_string(&stripped).unwrap_or_default(),
        signature: serde_json::to_string(&rows).unwrap_or_default(),
        activity,
    }
}

/// An executor whose cadence wakes the renewal lane in a test's lifetime.
pub(super) struct RenewingExecutor;
impl TaskExecutor for RenewingExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
    fn options(&self) -> RuntimeOptions {
        RuntimeOptions {
            publisher: PublisherTiming::new(
                std::time::Duration::from_millis(50),
                std::time::Duration::from_millis(50),
            )
            .expect("a nonzero fixture cadence"),
            refresh_tick: std::time::Duration::from_millis(20),
            expired_retry: std::time::Duration::from_millis(20),
            transfer_cleanup: std::time::Duration::from_secs(30),
            reply_ttl: std::time::Duration::from_secs(30),
            automatic_recovery: false,
            revoke_cleanup: false,
        }
    }
    fn connection_options(&self) -> crate::connection::ConnectionOptions {
        crate::connection::ConnectionOptions::default().for_loopback_fixture()
    }
}

pub(super) struct TokioExecutor;
impl TaskExecutor for TokioExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
}
pub(super) fn isolated() -> Arc<Supervisor> {
    Supervisor::new(Arc::new(MemoryHost::default()), Arc::new(TokioExecutor))
}

/// An executor whose cadence is fast enough for a test to watch, and whose
/// automatic recovery is off so nothing rebuilds a generation behind the test's
/// back. The publisher's intervals are the only clock a bridge has here.
pub(super) struct BridgeExecutor;
impl TaskExecutor for BridgeExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
    fn options(&self) -> RuntimeOptions {
        RuntimeOptions {
            publisher: PublisherTiming::new(
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(20),
            )
            .expect("a nonzero fixture cadence"),
            refresh_tick: std::time::Duration::from_secs(30),
            expired_retry: std::time::Duration::from_secs(30),
            transfer_cleanup: std::time::Duration::from_secs(30),
            reply_ttl: std::time::Duration::from_secs(30),
            automatic_recovery: false,
            revoke_cleanup: false,
        }
    }
    /// The broker fixture listens in plaintext on loopback, which production
    /// refuses: a pairing's endpoint must be TLS unless the relay declared
    /// plaintext for a self-hosted control plane.
    fn connection_options(&self) -> crate::connection::ConnectionOptions {
        crate::connection::ConnectionOptions::default().for_loopback_fixture()
    }
}

/// [`BridgeExecutor`] with automatic recovery on, and the same fast cadence.
///
/// Every other fixture runs with recovery off (`automatic_recovery: false`), so
/// the paths that rebuild a generation after it dies — `watch_generation`,
/// `spawn_runtime_reconnect`, `restart_slot` and the retirement fence a
/// replacement has to close before it publishes — never execute, and a test that
/// wanted them had to reach for a seam. This is that switch, not a new runtime:
/// the executor is the production one with the one option turned on.
pub(super) struct RecoveringExecutor;
impl TaskExecutor for RecoveringExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
    fn options(&self) -> RuntimeOptions {
        RuntimeOptions {
            publisher: PublisherTiming::new(
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(20),
            )
            .expect("a nonzero fixture cadence"),
            refresh_tick: std::time::Duration::from_secs(30),
            expired_retry: std::time::Duration::from_secs(30),
            transfer_cleanup: std::time::Duration::from_secs(30),
            reply_ttl: std::time::Duration::from_secs(30),
            automatic_recovery: true,
            revoke_cleanup: false,
        }
    }
    fn connection_options(&self) -> crate::connection::ConnectionOptions {
        crate::connection::ConnectionOptions::default().for_loopback_fixture()
    }
}

/// A supervisor that owns one saved pairing pointing at `nats_url`.
pub(super) fn paired_host(creds: PairingCreds) -> (Arc<MemoryHost>, Arc<Supervisor>) {
    let host = Arc::new(MemoryHost::default());
    host.slots.lock().unwrap().push(creds);
    let server = Supervisor::new(host.clone(), Arc::new(BridgeExecutor));
    (host, server)
}

/// [`BridgeExecutor`] whose command-reply TTL is short enough to watch expire.
///
/// The TTL is read once per connection from these options (`context.rs`), and
/// production's value is ten minutes — a cadence no test can wait out without
/// faking the clock. Everything else keeps `BridgeExecutor`'s timing, so the
/// only thing this fixture changes is how long a cached reply is kept.
pub(super) struct QuickReplyExecutor(pub(super) std::time::Duration);
impl TaskExecutor for QuickReplyExecutor {
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
    fn spawn_native(&self, job: Box<dyn FnOnce() + Send + 'static>) {
        std::thread::spawn(job);
    }
    fn options(&self) -> RuntimeOptions {
        RuntimeOptions {
            publisher: PublisherTiming::new(
                std::time::Duration::from_millis(20),
                std::time::Duration::from_millis(20),
            )
            .expect("a nonzero fixture cadence"),
            refresh_tick: std::time::Duration::from_secs(30),
            expired_retry: std::time::Duration::from_secs(30),
            transfer_cleanup: std::time::Duration::from_secs(30),
            reply_ttl: self.0,
            automatic_recovery: false,
            revoke_cleanup: false,
        }
    }
    fn connection_options(&self) -> crate::connection::ConnectionOptions {
        crate::connection::ConnectionOptions::default().for_loopback_fixture()
    }
}
