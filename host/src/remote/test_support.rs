//! Shared in-process test doubles for the remote bridge and provider tests:
//!
//! - [`ensure_mock_agent`]: a scripted gRPC `FutureAgent` server (tonic),
//!   started once per test process on an ephemeral port. `FUTURE_AGENT_GRPC_ADDR`
//!   is pointed at it before the first `connect_agent` — the agent channel is a
//!   process-global `OnceCell`, so every test that may reach the agent must call
//!   this first.
//! - [`FakeNats`]: a minimal core-NATS line-protocol server good enough for
//!   `async_nats` connect / (queue_)subscribe / publish / request-reply.
//! - [`MockPlatform`]: a scripted HTTP/1.1 server for the pairing control plane
//!   (`/client/v1/remote/...`).
//!
//! Scripting discipline (the mock agent is process-global): per-session
//! behavior is keyed by the UNIQUE session ids each test generates, so parallel
//! tests never steal each other's scripts. Session-less commands (`set_auth`,
//! `upsert_provider`, ...) are only scripted by tests that hold the
//! `TEST_HOME_LOCK` (via `HomeGuard`), which serializes them.

use future_remote_server::supervisor::SingleSlotMap;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

pub use crate::auth_store::test_support::HomeGuard;

/// Unique-per-process id fragment so parallel tests never share session ids,
/// pair ids, or transfer subjects.
pub fn unique(tag: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Initialize the GUI store (SQLite schema + dirs) under the current
/// (HomeGuard-redirected) HOME.
///
/// Through the shared retrying initializer rather than
/// `store::initialize_app_store` directly: this fixture publishes a HOME and
/// leaves the store to the test body, so the same writer that makes
/// `TestHome`'s initialization flaky (`SQLITE_BUSY`, "database is locked") can
/// answer this one, and a bounded retry there must not turn into a suite-wide
/// failure here.
pub fn init_store() {
    crate::test_support::agent::initialize_store_retrying_busy()
        .expect("store init under test HOME");
}

/// A string compression cannot shrink.
///
/// Base64 characters carry six bits each, so gzip buys almost nothing: a fixture
/// that needs a payload past the broker's cap still gets one now that the
/// catalogue lanes are compressed before they are published. (`"n".repeat(9 MB)`
/// used to be that fixture and now compresses to a few kilobytes, which is how
/// these two checks found the change.)
pub fn incompressible(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(ALPHABET[(state & 0x3f) as usize] as char);
    }
    out
}

/// Name an event in the access-epoch journal (`future_remote_server::lifecycle`).
///
/// The supervisor is `pub(in crate::remote)`, so a fixture outside this module
/// records through here. A start that answers `Stopped` is always a reaction to
/// somebody else's write, and the journal is how that somebody is named instead
/// of guessed.
pub fn note_access(what: &'static str) {
    crate::remote::SUPERVISOR.access.note(what);
}

/// Which fixture holds the process globals right now.
///
/// The journal names the thread that moved the epoch; this names the fixture
/// that was running at the time. Together they say whether a `Stopped` answer
/// came from a test thread or from a task that outlived one.
static CURRENT_FIXTURE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn set_current_fixture(label: &str) {
    *CURRENT_FIXTURE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(label.to_string());
}

pub fn current_fixture() -> String {
    CURRENT_FIXTURE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
        .unwrap_or_else(|| "<none>".to_string())
}

/// The supervisor state a `Stopped` answer has to be read against:
/// `(epoch, suspended, start_requested)`.
pub fn access_diagnostics() -> (u64, bool, bool) {
    use std::sync::atomic::Ordering::Acquire;
    let supervisor = &crate::remote::SUPERVISOR;
    (
        supervisor.access.current(),
        supervisor.suspended.load(Acquire),
        supervisor.start_requested.load(Acquire),
    )
}

/// The thread that owns the active fixture scope, if any.
///
/// `HomeGuard` is serialized on [`crate::TEST_HOME_LOCK`], so there is at most
/// one — and it is the whole contract a *test body* has to respect: the
/// supervisor below is one process-global machine, so a test that reaches it
/// must be the test that owns the machine. This exists because one did not
/// (`F7`: a `Root`-based dispatch test with no guard drove `add_device` with an
/// empty pairing book, which was then `re_pair` → `unpair` → a machine-wide
/// `stop_with`: epoch bumped and `start_requested` cleared *under another
/// test's in-flight `start`*, whose answer was then the empty `Stopped` status.
/// Re-pairing an empty book no longer stops anything — see
/// `Supervisor::re_pair` — but the dispatch still writes these globals.)
///
/// The owner is a thread id, not a count: a rogue dispatch that happens to run
/// while *some other* fixture is active is exactly the failure being prevented,
/// so "a fixture is active" is not the property to test for.
static FIXTURE_OWNER: std::sync::Mutex<Option<std::thread::ThreadId>> = std::sync::Mutex::new(None);

/// Publish "the fixture that owns the machine is this thread".
///
/// Idempotent on purpose, because a fixture asserts it twice: once when it takes
/// `TEST_HOME_LOCK` and again before it drains on the way out. The drain is the
/// same machine-wide teardown, so it must be attributed to the same fixture —
/// that is what the second call is for, and it is also what makes the two
/// `auth_store` tests that build a `HomeGuard` by struct literal (to observe the
/// absent-`HOME` arm without racing the lock) behave like every other fixture.
/// Without it their `cleanup_host` was the *first* unsupervised machine-wide
/// stop and panicked inside `Drop`, which is an abort of the whole suite rather
/// than a red test (measured: 6 of 6 acceptance runs, `after-run-*.log`).
pub fn enter_fixture_scope() {
    *FIXTURE_OWNER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(std::thread::current().id());
}

/// Withdraw the scope — but only if this thread is the one that published it.
///
/// A leaked task must not be able to clear the scope of a fixture that is still
/// running, and a thread that never owned it has nothing to withdraw.
pub fn leave_fixture_scope() {
    let mut owner = FIXTURE_OWNER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if *owner == Some(std::thread::current().id()) {
        *owner = None;
    }
}

/// Refuse a supervisor dispatch made outside the fixture that owns it.
///
/// Called from the test-only entry points a request takes into the process
/// globals. Failing loudly here is the point: the same call against a live
/// fixture is invisible — it stops a machine another test is starting, whose
/// only symptom is a `Stopped` status in an unrelated test name.
///
/// Two clauses, and both are load-bearing:
///
/// 1. **Some fixture has to own the machine.** A machine-wide teardown while no
///    fixture is active can only be a test body that never took one.
/// 2. **A test body has to be *that* fixture.** The libtest harness names each
///    test's thread after its test path (`module::nested::the_test`), while a
///    thread the code under test spawned carries a worker name
///    (`desktop-stop`, `tokio-rt-worker`) or none. Clause 2 is therefore about
///    the caller's *role*, not its identity: the shutdown sequence's own
///    cleanup worker is allowed to stop the machine it belongs to — that is the
///    production path — and the dispatch test that ran beside it is not. Keying
///    on identity alone refused the worker too and reddened seven
///    `shutdown::services::` tests plus a `TestHome` drop (measured, one full
///    run: `after-run-1.log`), which is why the role test is explicit here.
///
/// What this does **not** cover, and must not be read as covered: the entry
/// points below are the host's own (`remote stop`, `unpair`, `stop_gracefully`,
/// `handle_system_suspend`). A control dispatch reaches the same teardown
/// *inside* `future-remote-server` instead — `pair_new_device` is `re_pair` →
/// `Supervisor::unpair` → `stop_with` whenever the book or the served slots
/// still hold something to replace, none of which passes through here.
/// F7's prevention is therefore the **fixture**, which serializes that test
/// against every other fixture on `TEST_HOME_LOCK`; this check is the tripwire
/// for the direct-call shape of the same mistake.
#[cfg(test)]
pub fn assert_fixture_scope(what: &str) {
    // Never escalate while a test is already unwinding: a panic on the way out
    // of a `Drop` is not a red test, it is `panic in a destructor` followed by
    // SIGABRT of the whole suite, and the rogue call it would report is already
    // a second finding in a run that has one.
    if std::thread::panicking() {
        note_access("refused: unsupervised teardown while unwinding");
        return;
    }
    if let Some(clause) = fixture_scope_clause() {
        panic!(
            "{what} reached the process-global remote supervisor outside the fixture that \
             owns it ({clause}). Every writer of that state is serialized on \
             TEST_HOME_LOCK, so a dispatch without a HomeGuard can stop a machine another \
             test is starting (measured: `pair_new_device` on an empty book is `re_pair` → \
             `unpair` → `stop_with`). Take a `HomeGuard` for the test body."
        );
    }
}

/// Which clause of the scope contract the caller violates, or `None`.
///
/// Split out from [`assert_fixture_scope`] so both clauses can be asserted in a
/// test body instead of only by provoking a panic (`a_teardown_from_another…`
/// below). Returning the clause rather than a bool keeps the panic message and
/// the assertion the same fact.
#[cfg(test)]
fn fixture_scope_clause() -> Option<&'static str> {
    let owner = *FIXTURE_OWNER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let caller = std::thread::current();
    match owner {
        None => Some("no fixture owns the process-global remote supervisor"),
        Some(owner) if owner != caller.id() && is_a_test_body(caller.name()) => {
            Some("the calling test body is not the one that owns the supervisor")
        }
        Some(_) => None,
    }
}

/// Is this thread a libtest test body rather than a thread the code spawned?
///
/// The harness names a test's thread after the test path, and a path always
/// contains `::`; a spawned worker is named by the code that spawns it
/// (`desktop-stop`, `tokio-rt-worker`, `future-rt`) or left unnamed. Only used
/// by [`assert_fixture_scope`], which is `cfg(test)`.
#[cfg(test)]
fn is_a_test_body(name: Option<&str>) -> bool {
    name.is_some_and(|name| name.contains("::"))
}

/// Credentials for a pairing that exists only inside the test process.
///
/// The per-pairing capability slots are keyed by `pair_id`, so this is what
/// makes a `secure_ready` declaration land where the publisher reads it.
pub fn pairing_creds(pair_id: &str) -> future_remote_server::PairingCreds {
    let expires_at = now_secs() + 3600;
    future_remote_server::PairingCreds {
        handshake_version: 2,
        secure: Some(
            crate::remote::secure::PairingIdentity::new(now_secs() + 600)
                .expect("pairing identity"),
        ),
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{}", unique("creds")),
        nkey_seed: nkeys::KeyPair::new_user()
            .seed()
            .expect("user seed")
            .to_string(),
        user_jwt: jwt(expires_at),
        nats_url: "nats://127.0.0.1:1".to_string(),
        nats_ws_url: "ws://127.0.0.1:1".to_string(),
        jwt_expires_at: expires_at,
        control_url: None,
    }
}

/// Persist the pairing book entry behind an installed fixture runtime.
///
/// A real running bridge always has its credential in the book — `start` reads
/// the slots from there and a handshake saves one. A runtime the book does not
/// list is a removal another process just performed, and the status projection
/// deliberately stops presenting it as a device (`Supervisor::project_status`).
/// A fixture that skipped this step therefore described a machine no Desktop can
/// actually be in: a bridge serving a device it does not have.
pub(in crate::remote) fn save_fixture_slot(pair_id: &str, nats_url: &str) {
    let mut creds = pairing_creds(pair_id);
    creds.nats_url = nats_url.to_string();
    creds.nats_ws_url = nats_url.replace("nats://", "ws://");
    super::pairing::save_creds(&creds).expect("the fixture pairing book must be writable");
}

/// Declare a capability set the way a client's `secure_ready` does.
///
/// Through the production applier rather than by writing the flag directly: the
/// flags live in a per-pairing slot that answers an unknown pairing with a
/// fresh, disabled one, so a harness that skipped this step would measure the
/// *undeclared* lane while asserting about the declared one. Caller must have
/// installed the pairing's runtime (`supervisor::shared_runtime`, as
/// `supervisor::start` does before `build_transport`).
/// Declare (or withdraw) the lean feed for one pairing's connection.
///
/// The declaration is per connection now that a machine serves several clients,
/// so a fixture that wants a lean host must say so on *that* host's pairing.
pub fn set_pair_lean(pair_id: &str, enabled: bool) {
    crate::remote::SUPERVISOR
        .lean_events(pair_id)
        .store(enabled, std::sync::atomic::Ordering::Release);
}

pub fn declare_features(
    creds: &future_remote_server::PairingCreds,
    pair_id: &str,
    features: &[&str],
) {
    let handshake = crate::remote::SUPERVISOR.new_handshake_state(
        creds.clone(),
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
        unique("bridge"),
    );
    let declared: Vec<String> = features
        .iter()
        .map(|feature| (*feature).to_string())
        .collect();
    future_remote_server::commands::apply_declared_features(&handshake, pair_id, &declared);
}

/// Seed the Desktop projection a client's `list_sessions` would have shown: a
/// chat thread bound to that agent session.
///
/// A remote prompt names a conversation the client *listed*, so a fixture that
/// invents a session id has to give it a thread too. The host refuses an id no
/// thread here owns rather than answering it by creating a conversation of its
/// own (which would silently re-home the message); a bare `unique("sess")`
/// therefore describes something no client can send.
pub fn thread_for_session(session: &str) -> String {
    crate::store::create_thread(crate::store::CreateThreadInput {
        mode: "chat".to_string(),
        title: Some("fixture".to_string()),
        workspace_id: None,
        workspace_path: Some("/tmp/fixture".to_string()),
        workspace_name: Some("fixture".to_string()),
        agent_session_id: Some(session.to_string()),
    })
    .expect("fixture thread")
    .id
}

/// A direct connection to the GUI store's database, for fixtures the store's
/// own write path cannot express: a row left behind by an out-of-band delete
/// (a `runs` row whose thread is gone) or one whose column holds a value the
/// record decoder refuses. Foreign keys are off so such a row can be written,
/// and the caller must already hold the HOME guard that serializes the pool.
pub fn raw_store_connection() -> rusqlite::Connection {
    let path = crate::store::app_data_path()
        .expect("store path under the test HOME")
        .db_path;
    let conn = rusqlite::Connection::open(path).expect("open the store database");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("fixture rows may describe a dangling parent");
    conn
}

/// Sign the test HOME in to FutureGene against `platform_url` (a MockPlatform),
/// writing the `future` auth entry the platform-URL resolver reads.
pub fn sign_in(platform_url: &str) {
    crate::auth_store::set_future_login("test-key", &format!("{platform_url}/api"))
        .expect("write test auth.json");
}

/// A syntactically valid JWT whose payload carries `exp` (unix seconds).
pub fn jwt(expires_at: i64) -> String {
    let payload = URL_SAFE_NO_PAD.encode(json!({ "exp": expires_at }).to_string());
    format!("hdr.{payload}.sig")
}

/// A v2 pairing code embedding `exp` (unix seconds), as the platform issues.
pub fn pairing_code(expires_at: i64) -> String {
    URL_SAFE_NO_PAD.encode(json!({ "exp": expires_at }).to_string())
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

/// Complete the real v2 handshake over the fake broker, using the same
/// invitation a phone scans. Used by runtime and malicious-relay tests.
pub async fn secure_pair(
    client: &async_nats::Client,
    invitation: &str,
    pair_id: &str,
) -> future_remote_crypto::Channel {
    let mut channel = open_secure_channel(client, invitation, pair_id).await;
    let subject = format!("p.{pair_id}.cmd.handshake");
    let wire = channel
        .seal(
            &subject,
            &serde_json::to_vec(&json!({"type":"secure_ready"})).unwrap(),
        )
        .unwrap();
    let context = future_remote_crypto::reply_context(&subject, &wire).unwrap();
    let response = client.request(subject, wire.into()).await.unwrap();
    let ready: Value =
        serde_json::from_slice(&channel.open(&context, &response.payload).unwrap()).unwrap();
    assert_eq!(ready["success"], true);
    channel
}

/// The two *proving* legs of that handshake, stopped before the phone declares
/// readiness: the desktop holds a candidate channel it has not activated yet.
/// A test that needs "paired but not ready" (or that wants to drive
/// `secure_ready` itself) starts here.
pub async fn open_secure_channel(
    client: &async_nats::Client,
    invitation: &str,
    pair_id: &str,
) -> future_remote_crypto::Channel {
    open_secure_channel_keeping_identity(client, invitation, pair_id)
        .await
        .0
}

/// [`open_secure_channel`], also handing back the client's static private key.
///
/// A reconnect is a *different* Noise pattern (IK) that proves the same
/// identity instead of redeeming the invitation again — and the invitation is
/// one-shot, so the key is the only way back. A test that wants to reconnect as
/// the same device needs it.
pub async fn open_secure_channel_keeping_identity(
    client: &async_nats::Client,
    invitation: &str,
    pair_id: &str,
) -> (future_remote_crypto::Channel, [u8; 32]) {
    let url = reqwest::Url::parse(invitation).unwrap();
    let fields: HashMap<_, _> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let secret: [u8; 32] = URL_SAFE_NO_PAD
        .decode(&fields["secret"])
        .unwrap()
        .try_into()
        .unwrap();
    let desktop_key = URL_SAFE_NO_PAD.decode(&fields["secureKey"]).unwrap();
    let (private, _) = future_remote_crypto::generate_identity().unwrap();
    let prologue = future_remote_crypto::prologue(pair_id, &fields["desktopId"]).unwrap();
    let mut handshake = future_remote_crypto::Handshake::new(
        future_remote_crypto::Pattern::Pair,
        true,
        &private,
        None,
        Some(&secret),
        &prologue,
    )
    .unwrap();
    let subject = format!("p.{pair_id}.cmd.handshake");
    let first = json!({ "type": "secure_open", "pairing": true, "message": URL_SAFE_NO_PAD.encode(handshake.write(b"").unwrap()) });
    let response = client
        .request(subject.clone(), serde_json::to_vec(&first).unwrap().into())
        .await
        .unwrap();
    let response: Value = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(response["success"], true, "{response}");
    handshake
        .read(
            &URL_SAFE_NO_PAD
                .decode(response["data"]["message"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(handshake.remote_public_key().unwrap(), desktop_key);
    let last = json!({ "type": "secure_finish", "id": response["data"]["id"], "message": URL_SAFE_NO_PAD.encode(handshake.write(b"").unwrap()) });
    let response = client
        .request(subject, serde_json::to_vec(&last).unwrap().into())
        .await
        .unwrap();
    let response: Value = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(response["success"], true, "{response}");
    let mut channel = handshake.finish().unwrap();
    let encrypted = URL_SAFE_NO_PAD
        .decode(response["data"]["confirmation"].as_str().unwrap())
        .unwrap();
    let confirmed: Value =
        serde_json::from_slice(&channel.open("handshake-confirm", &encrypted).unwrap()).unwrap();
    assert_eq!(confirmed["pairId"], pair_id);
    assert_eq!(confirmed["confirmed"], true);
    let private: [u8; 32] = private.as_slice().try_into().expect("32-byte identity key");
    (channel, private)
}

/// Reconnect to a desktop this device has already paired with.
///
/// The invitation is one-shot, so coming back is the *reconnect* pattern (IK):
/// the client proves the static key the desktop pinned during pairing, and the
/// desktop proves its own. `desktop_public` is that pinned key — read from the
/// pairing's `secure` identity, exactly as the real client stores it.
pub async fn reconnect_secure_channel(
    client: &async_nats::Client,
    pair_id: &str,
    desktop_id: &str,
    desktop_public: &str,
    private: &[u8; 32],
) -> future_remote_crypto::Channel {
    let prologue = future_remote_crypto::prologue(pair_id, desktop_id).unwrap();
    let desktop_key = URL_SAFE_NO_PAD.decode(desktop_public.as_bytes()).unwrap();
    let mut handshake = future_remote_crypto::Handshake::new(
        future_remote_crypto::Pattern::Reconnect,
        true,
        private,
        Some(&desktop_key),
        None,
        &prologue,
    )
    .expect("reconnect handshake");
    let subject = format!("p.{pair_id}.cmd.handshake");
    let first = json!({
        "type": "secure_open",
        "pairing": false,
        "message": URL_SAFE_NO_PAD.encode(handshake.write(b"").unwrap()),
    });
    let response = client
        .request(subject.clone(), serde_json::to_vec(&first).unwrap().into())
        .await
        .unwrap();
    let response: Value = serde_json::from_slice(&response.payload).unwrap();
    assert_eq!(response["success"], true, "reconnect refused: {response}");
    handshake
        .read(
            &URL_SAFE_NO_PAD
                .decode(response["data"]["message"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
    let mut channel = handshake.finish().unwrap();
    let encrypted = URL_SAFE_NO_PAD
        .decode(response["data"]["confirmation"].as_str().unwrap())
        .unwrap();
    let confirmed: Value =
        serde_json::from_slice(&channel.open("handshake-confirm", &encrypted).unwrap()).unwrap();
    assert_eq!(confirmed["pairId"], pair_id);
    channel
}

// ── Reply sink ──────────────────────────────────────────────────────────────

/// Records every reply a command handler pushed, in order.
///
/// Handler-level tests drive `remote_host::business::execute` and
/// `PagedReply` directly instead of through NATS, so they need the handler's
/// *decision* (success flag, payload, error text) rather than a wire frame.
/// Keeping the replies in a list makes a multi-reply handler observable: a
/// handler that answers twice, or answers after `return`ing, cannot hide.
#[derive(Default)]
pub struct RecordingSink {
    replies: Mutex<Vec<(bool, Value, Option<String>)>>,
}

impl RecordingSink {
    pub fn is_empty(&self) -> bool {
        self.replies.lock().unwrap().is_empty()
    }
    pub fn len(&self) -> usize {
        self.replies.lock().unwrap().len()
    }

    /// The single reply this handler sent. Panics on zero or many so a test
    /// cannot silently pass on the wrong shape.
    pub fn only(&self) -> (bool, Value, Option<String>) {
        let replies = self.replies.lock().unwrap();
        assert_eq!(replies.len(), 1, "expected exactly one reply: {replies:?}");
        replies[0].clone()
    }

    /// The last reply, whatever came before it.
    pub fn last(&self) -> (bool, Value, Option<String>) {
        self.replies
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a reply")
    }

    // The `Result`-returning handlers are asserted through these two views, so
    // a test reads the same way whether the handler replied once or twice.
    pub fn ok_data(&self) -> Value {
        let (success, data, error) = self.last();
        assert!(success, "handler failed: {error:?}");
        data
    }

    pub fn error_text(&self) -> String {
        let (success, _, error) = self.last();
        assert!(!success, "handler unexpectedly succeeded");
        error.expect("a failed reply carries the reason")
    }
}

impl future_remote_server::services::ReplySink for RecordingSink {
    fn send<'a>(
        &'a self,
        success: bool,
        data: Value,
        error: Option<String>,
    ) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            self.replies.lock().unwrap().push((success, data, error));
        })
    }
}

// ── Mock gRPC FutureAgent ───────────────────────────────────────────────────

/// Serialize every test (across families) that scripts or drives the
/// process-global mock agent. The mock's one-shot script queue and the
/// persistent facade maps are process-global, so tests that mutate them must
/// never interleave — a remote test's leftover one-shot response would
/// otherwise be consumed by a concurrently running `commands` test (and vice
/// versa). The `commands::agent_mock` facade re-exports this same lock, so both
/// families agree on a single serialization point.
static MOCK_SER: Mutex<()> = Mutex::new(());

/// The one way to take [`MOCK_SER`] — and it must be taken **before** any
/// `HomeGuard` (`auth_store::test_support`) in the same test.
///
/// Both locks are process-global, and a test that takes them the other way round
/// deadlocks the whole binary against a test that takes them this way. Measured
/// 2026-10-17: `cargo test --lib -- remote_host::business::settings::tests
/// remote::commands::bridge_tests` hung for the full 300 s budget with every
/// thread at 0 % CPU: HOME held on one side waiting for MOCK, MOCK held on the
/// other side waiting for HOME (`settings.rs` was the inverted site).
/// `tests::no_body_takes_the_home_guard_before_the_mock_lock` enforces the order.
pub fn mock_agent_lock() -> MutexGuard<'static, ()> {
    MOCK_SER.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[derive(Clone)]
struct ScriptedResponse {
    success: bool,
    data: String,
    error: String,
    typed: bool,
}

/// What one attempt of a role reports: the accepted run's status and the text
/// its session returns. `error` makes the attempt fail outright, which is how a
/// phase that never produces a report is expressed — an unscripted reply is not
/// the same thing (another test's queue can answer it).
#[derive(Clone, Debug)]
struct PhaseAnswer {
    status: String,
    text: String,
    error: Option<String>,
}

#[derive(Default)]
struct MockAgentState {
    /// (command, session_id) request log, for assertions.
    requests: Vec<(String, String)>,
    /// Last few full requests, so a test can assert the fields a forwarded
    /// read carried (run id, tool-call id) — the (command, session) log above
    /// answers "was this served", not "with what".
    full_requests: Vec<future_rpc::proto::RpcCommand>,
    /// One-shot scripted responses keyed by `command` or `command:session_id`.
    scripts: HashMap<String, VecDeque<ScriptedResponse>>,
    /// Per-command hold: the handler sleeps this long *before* it answers, so a
    /// test can act while a request is in flight (a row cancelled mid-preflight).
    /// Cleared by [`MockAgent::clear_scripts`], like the scripts themselves.
    delays: HashMap<String, std::time::Duration>,
    /// Prompt-specific holds, selected by a stable phrase in the message.
    prompt_delays: std::collections::BTreeMap<String, std::time::Duration>,
    /// Prompts currently held inside a [`MockAgent::delay_prompt_containing`]
    /// sleep, keyed by the matching needle. A test releases a held panel budget
    /// once every participant's prompt is in flight, whatever the runner's speed.
    delayed_prompts: std::collections::BTreeMap<String, usize>,
    /// `get_session_entries` payloads keyed by session id.
    session_entries: HashMap<String, Value>,
    /// Session id → cwd recorded at `new_session` (so `get_state` answers
    /// consistently and the caller doesn't recreate the session).
    session_cwds: HashMap<String, String>,
    session_counter: u64,
    /// Role scripts for a run that mints its own session ids: a `prompt` whose
    /// message contains the needle binds that session to that role, and each
    /// further `prompt` on the same session advances to the role's next answer
    /// (a retry) — the last answer repeats.
    phases: std::collections::BTreeMap<String, std::collections::VecDeque<PhaseAnswer>>,
    session_phases: std::collections::BTreeMap<String, (String, usize)>,
    /// Accepted child run by session. `get_runtime_metrics` has no run-id field
    /// on its request, so its journal answer must use the binding from `prompt`.
    session_runs: HashMap<String, String>,
    /// Persistent per-command canned answers installed wholesale by the
    /// `commands::agent_mock` facade (success payload / error message).
    /// Checked after one-shot scripts, before `default_answer`.
    persistent_data: HashMap<String, String>,
    persistent_errors: HashMap<String, String>,
    /// When true, every command except the connect-time health check
    /// (`list_streaming_sessions`) fails with `Code::Unavailable`.
    down: bool,
    /// Commands that fail with `Code::Unavailable` regardless of `down` —
    /// includes the health check itself, for RPC-error-arm tests.
    persistent_transport_fail: HashSet<String>,
    /// Complete the next run-scoped stream with `agent_end`. Session observers
    /// use an empty run id and do not consume this one-shot seam.
    complete_next_run_stream: bool,
}

/// Handle to the process-global mock agent.
#[derive(Clone)]
pub struct MockAgent {
    state: Arc<Mutex<MockAgentState>>,
}

impl MockAgent {
    pub fn complete_next_run_stream(&self) {
        self.state.lock().unwrap().complete_next_run_stream = true;
    }

    /// Enqueue a one-shot response for `command` (any session).
    pub fn script(&self, command: &str, success: bool, data: Value, error: &str) {
        self.script_for(command, "", success, data, error);
    }

    /// Enqueue a typed-only response addressed to one session.
    /// Answer a Fusion phase by what its prompt says instead of by when it is
    /// sent — the only race-free seam for a run that mints its own session ids
    /// and starts its readiness probe alongside the panel.
    ///
    /// The first `prompt` whose message contains `needle` binds that session to
    /// `text`; from then on every read on that session answers from the binding
    /// (`get_state` reports the accepted run completed, `get_runtime_metrics`
    /// reports live progress, `get_last_assistant_text` returns `text`),
    /// repeatably — a retry re-prompts the same session with the same needle,
    /// so it keeps the same role.
    pub fn script_phase(&self, needle: &str, text: &str) {
        self.script_phase_turns(needle, &[("completed", text)]);
    }

    /// The same seam with one answer per attempt: the first `prompt` gets the
    /// first answer, a retry the next, and the last answer repeats.
    pub fn script_phase_turns(&self, needle: &str, answers: &[(&str, &str)]) {
        let mut state = self.state.lock().unwrap();
        let queue = state.phases.entry(needle.to_string()).or_default();
        queue.clear();
        for (status, text) in answers {
            queue.push_back(PhaseAnswer {
                status: (*status).to_string(),
                text: (*text).to_string(),
                error: None,
            });
        }
    }

    /// Bind a prompt to a phase that **fails** instead of answering it. The
    /// phase's own `prompt` request returns `success = false` with this message,
    /// so the step cannot be rescued by any reply still queued for other
    /// prompts — the failure mode that made an unscripted phase intermittently
    /// succeed when another test ran before it.
    pub fn script_phase_reject(&self, needle: &str, error: &str) {
        self.script_phase_reject_with_status(needle, "failed", error);
    }

    /// The same, with the child's reported run status left **non-terminal**. The
    /// prompt still fails, so the step must fence the child it started: this is
    /// the shape that reaches the "never submit a second paid attempt while the
    /// previous one may still run" path.
    pub fn script_phase_reject_while_running(&self, needle: &str, error: &str) {
        self.script_phase_reject_with_status(needle, "running", error);
    }

    fn script_phase_reject_with_status(&self, needle: &str, status: &str, error: &str) {
        let mut state = self.state.lock().unwrap();
        let queue = state.phases.entry(needle.to_string()).or_default();
        queue.clear();
        queue.push_back(PhaseAnswer {
            status: status.to_string(),
            text: String::new(),
            error: Some(error.to_string()),
        });
    }

    pub fn script_typed_for(&self, command: &str, session_id: &str, data: Value) {
        let key = format!("{command}:{session_id}");
        self.state
            .lock()
            .unwrap()
            .scripts
            .entry(key)
            .or_default()
            .push_back(ScriptedResponse {
                success: true,
                data: data.to_string(),
                error: String::new(),
                typed: true,
            });
    }

    /// Enqueue a one-shot response for `command` addressed to `session_id`.
    pub fn script_for(
        &self,
        command: &str,
        session_id: &str,
        success: bool,
        data: Value,
        error: &str,
    ) {
        let key = format!("{command}:{session_id}");
        self.state
            .lock()
            .unwrap()
            .scripts
            .entry(key)
            .or_default()
            .push_back(ScriptedResponse {
                success,
                data: data.to_string(),
                error: error.to_string(),
                typed: false,
            });
    }

    /// Set the `get_session_entries` payload for one session.
    pub fn set_session_entries(&self, session_id: &str, mut entries: Value) {
        // Keep convenient attachment-focused fixtures wire-valid now that the
        // desktop consumes the typed SessionEntry contract.
        for (index, entry) in entries
            .get_mut("entries")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(object) = entry.as_object_mut() else {
                continue;
            };
            object
                .entry("id")
                .or_insert_with(|| Value::String(format!("mock-entry-{index}")));
            object
                .entry("role")
                .or_insert_with(|| Value::String("user".to_string()));
            let kind = object
                .get("role")
                .cloned()
                .unwrap_or_else(|| Value::String("user".to_string()));
            object.entry("kind").or_insert(kind);
            object
                .entry("createdAtMs")
                .or_insert_with(|| Value::Number(1_777_257_600_000_i64.into()));
            object
                .entry("blocks")
                .or_insert_with(|| Value::Array(Vec::new()));
        }
        self.state
            .lock()
            .unwrap()
            .session_entries
            .insert(session_id.to_string(), entries);
    }

    /// Snapshot of (command, session_id) pairs the mock has served.
    pub fn requests(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().requests.clone()
    }

    /// Install the persistent script used by the `commands::agent_mock`
    /// facade: canned per-command success payloads / error messages plus a
    /// `down` flag that makes readiness and business commands fail with
    /// `Code::Unavailable`, except the legacy `list_streaming_sessions` probe.
    /// Replaces the previous persistent script.
    pub fn set_persistent_script(
        &self,
        data: HashMap<String, String>,
        errors: HashMap<String, String>,
        down: bool,
        transport_fail: std::collections::HashSet<String>,
    ) {
        let mut state = self.state.lock().unwrap();
        state.persistent_data = data;
        state.persistent_errors = errors;
        state.down = down;
        state.persistent_transport_fail = transport_fail;
    }

    /// Drop every queued one-shot script. Callers holding [`mock_agent_lock`]
    /// clear stale scripts before scripting their own responses so a previous
    /// test family's leftovers can never leak in.
    pub fn clear_scripts(&self) {
        let mut state = self.state.lock().unwrap();
        state.scripts.clear();
        state.delays.clear();
        state.prompt_delays.clear();
        state.delayed_prompts.clear();
    }

    /// Hold `command`'s answer for `delay`, so a test can act while the request
    /// is in flight.
    ///
    /// This is the seam for a race the product models deliberately: `execute`
    /// sends `get_fusion_status` and only then asks whether its budget is still
    /// there, so a run cancelled *during* that round trip must be reported as
    /// stopped rather than started. Nothing in the mock could previously keep a
    /// reply in flight — `script_phase_reject*` answers immediately — which is
    /// why those arms stayed unmeasured.
    pub fn delay_command(&self, command: &str, delay: std::time::Duration) {
        self.state
            .lock()
            .unwrap()
            .delays
            .insert(command.to_string(), delay);
    }

    /// Hold only the prompt whose message contains `needle`. A phase-specific
    /// delay leaves unrelated prompts immediate, unlike [`Self::delay_command`].
    pub fn delay_prompt_containing(&self, needle: &str, delay: std::time::Duration) {
        self.state
            .lock()
            .unwrap()
            .prompt_delays
            .insert(needle.to_string(), delay);
    }

    /// How many prompts matching `needle` are currently held inside their
    /// [`Self::delay_prompt_containing`] sleep. This is the seam for a held
    /// panel budget: the deadline is released only once the participants it is
    /// meant to interrupt have their prompts in flight.
    pub fn delayed_prompts_containing(&self, needle: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .delayed_prompts
            .get(needle)
            .copied()
            .unwrap_or(0)
    }

    /// Forget the prompt-keyed phase bindings — the answers a role-bound session
    /// gets, and the map that remembers which role a session id was bound to.
    ///
    /// Kept apart from [`Self::clear_scripts`] on purpose: a fixture that scripts
    /// roles clears its own bindings here, while fixtures that use the plain
    /// keyed FIFO keep calling only `clear_scripts`. Child session ids are
    /// deterministic (`sess-analysis-1`), so a binding left behind answers the
    /// *next* test's participant with the previous test's text.
    pub fn clear_phases(&self) {
        let mut state = self.state.lock().unwrap();
        state.phases.clear();
        state.session_phases.clear();
    }

    /// True when the mock served at least one `command` for `session_id`.
    pub fn served(&self, command: &str, session_id: &str) -> bool {
        self.requests()
            .iter()
            .any(|(c, s)| c == command && s == session_id)
    }

    /// Forget the request log, so a test can assert what the code under test
    /// asks for *from here on*. The log is process-global and the mock is
    /// shared, so a "was this command served" assertion needs a fresh start.
    pub fn clear_requests(&self) {
        let mut state = self.state.lock().unwrap();
        state.requests.clear();
        state.full_requests.clear();
    }

    /// The most recent full request for `command`, for assertions about the
    /// fields it carried (see [`MockAgentState::full_requests`]).
    pub fn last_full_request(&self, command: &str) -> Option<future_rpc::proto::RpcCommand> {
        self.state
            .lock()
            .unwrap()
            .full_requests
            .iter()
            .rev()
            .find(|request| request.r#type == command)
            .cloned()
    }
}

/// Decrements the in-flight counter when a delayed prompt finishes or the
/// handler is dropped, so a cancelled request cannot leave the count stuck.
struct DelayedPromptGuard {
    state: Arc<Mutex<MockAgentState>>,
    needle: String,
}

impl Drop for DelayedPromptGuard {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(count) = state.delayed_prompts.get_mut(&self.needle) {
            *count = count.saturating_sub(1);
        }
    }
}

struct AgentService {
    state: Arc<Mutex<MockAgentState>>,
}

impl AgentService {
    fn answer(&self, cmd: future_rpc::proto::RpcCommand) -> future_rpc::proto::RpcResponse {
        let (success, data, error, typed) = {
            let mut state = self.state.lock().unwrap();
            state
                .requests
                .push((cmd.r#type.clone(), cmd.session_id.clone()));
            state.full_requests.push(cmd.clone());
            if state.full_requests.len() > 256 {
                state.full_requests.remove(0);
            }
            // A phase-bound session answers by role, whatever id it was given.
            if cmd.r#type == "prompt" {
                let needle = state
                    .phases
                    .keys()
                    .find(|needle| cmd.message.contains(needle.as_str()))
                    .cloned();
                if let Some(needle) = needle {
                    // The request id ends with the step's attempt, so a retry
                    // (`…-analyzing-P1-1-generation-0`) is answerable without
                    // depending on which session the retry happens to open.
                    let attempt = cmd
                        .client_request_id
                        .split("-generation-")
                        .next()
                        .and_then(|step| step.rsplit('-').next())
                        .and_then(|attempt| attempt.parse::<usize>().ok())
                        .unwrap_or(0);
                    state
                        .session_phases
                        .insert(cmd.session_id.clone(), (needle, attempt));
                    state
                        .session_runs
                        .insert(cmd.session_id.clone(), cmd.requested_run_id.clone());
                }
            }
            let role = state
                .session_phases
                .get(&cmd.session_id)
                .and_then(|(needle, attempt)| {
                    state
                        .phases
                        .get(needle)
                        .and_then(|queue| queue.get(*attempt).or_else(|| queue.back()))
                })
                .cloned();
            if let Some(answer) = role {
                let running = answer.status == "running";
                // A phase scripted to fail answers its own `prompt` with a
                // rejection; the state queries below stay available so a caller
                // inspecting a rejected attempt still sees what it reported.
                if cmd.r#type == "prompt" {
                    if let Some(error) = &answer.error {
                        return future_rpc::proto::RpcResponse {
                            id: cmd.id.clone(),
                            r#type: "response".to_string(),
                            command: cmd.r#type.clone(),
                            success: false,
                            error: error.clone(),
                            ..Default::default()
                        };
                    }
                }
                let data = match cmd.r#type.as_str() {
                    "get_state" => Some(json!({
                        "requestedRun": {"status": answer.status},
                        "activeRun": running.then(|| json!({
                            "runId": cmd.run_id.clone(),
                            "state": "running",
                        })),
                        "usage": {"inputTokens": 10, "outputTokens": 5},
                    })),
                    "get_runtime_metrics" => {
                        let run_id = if running {
                            state
                                .session_runs
                                .get(&cmd.session_id)
                                .cloned()
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        Some(json!({
                            "eventJournalError": null,
                            "eventJournal": {"modelOutputProgress": {
                                "runId": run_id,
                                "bytes": if running { 1 } else { 0 },
                            }},
                        }))
                    }
                    "get_last_assistant_text" => Some(json!({"text": answer.text})),
                    _ => None,
                };
                if let Some(data) = data {
                    return future_rpc::proto::RpcResponse {
                        id: cmd.id.clone(),
                        r#type: "response".to_string(),
                        command: cmd.r#type.clone(),
                        success: true,
                        data: data.to_string(),
                        ..Default::default()
                    };
                }
            }
            let key = format!("{}:{}", cmd.r#type, cmd.session_id);
            let scripted = state
                .scripts
                .get_mut(&key)
                .and_then(VecDeque::pop_front)
                .or_else(|| {
                    state
                        .scripts
                        .get_mut(cmd.r#type.as_str())
                        .and_then(VecDeque::pop_front)
                });
            match scripted {
                Some(response) => (
                    response.success,
                    response.data,
                    response.error,
                    response.typed,
                ),
                // The persistent facade (commands tests) — one-shot scripts
                // take precedence over it.
                None => {
                    if let Some(error) = state.persistent_errors.get(cmd.r#type.as_str()) {
                        (false, String::new(), error.clone(), false)
                    } else if let Some(data) = state.persistent_data.get(cmd.r#type.as_str()) {
                        (true, data.clone(), String::new(), false)
                    } else {
                        let (success, data, error) = default_answer(&cmd, &mut state);
                        (success, data, error, false)
                    }
                }
            }
        };
        let (data, payload) = if typed {
            let value = serde_json::from_str(&data).expect("scripted typed response JSON");
            let payload = future_rpc::encode::response_payload(&cmd.r#type, &value)
                .expect("scripted typed payload must match its command");
            (String::new(), Some(payload))
        } else {
            (data, None)
        };
        future_rpc::proto::RpcResponse {
            id: cmd.id.clone(),
            r#type: "response".to_string(),
            command: cmd.r#type.clone(),
            success,
            data,
            error,
            payload,
            ..Default::default()
        }
    }
}

fn ok(value: Value) -> (bool, String, String) {
    (true, value.to_string(), String::new())
}

/// Mirror the Agent's backward paging over a stored session.
///
/// A measurement that ignores `before`/`limit` hands the bridge a whole session,
/// and the bridge's 512 KiB budget then keeps *as many newest exchanges as fit* —
/// which is not the page the phone asks for. The phone sends `before` (its
/// backward cursor) plus `limit` user exchanges, so the page has to be selected
/// here the way `agent::session::history::paging::read_display_page` selects it: the newest
/// `limit` user entries ending at the cursor. Without this the harness overstates
/// a lean page several-fold (it fills the budget instead of stopping at the
/// requested exchanges).
fn paginate_backward(entries: Value, before: Option<i64>, limit: Option<i64>) -> Value {
    let mut stored = entries
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(before) = before else {
        return json!({ "entries": stored });
    };
    let total = stored.len() as i64;
    let end = before.clamp(0, total) as usize;
    let count = limit.unwrap_or(10).clamp(1, 100) as usize;
    let user_positions: Vec<usize> = stored
        .iter()
        .enumerate()
        .take(end)
        .filter(|(_, entry)| entry.get("role").and_then(Value::as_str) == Some("user"))
        .map(|(index, _)| index)
        .collect();
    let start = if user_positions.len() >= count {
        user_positions[user_positions.len() - count]
    } else {
        0
    };
    let page: Vec<Value> = stored.drain(start..end).collect();
    json!({
        "entries": page,
        "hasMore": start > 0,
        "nextOffset": start,
    })
}

fn default_answer(
    cmd: &future_rpc::proto::RpcCommand,
    state: &mut MockAgentState,
) -> (bool, String, String) {
    match cmd.r#type.as_str() {
        // These fixtures model released legacy sessions unless a test scripts
        // the explicit canonical capability preflight itself.
        "get_session_storage_format" => {
            ok(json!({"exists":true,"format":1,"new_session_format":2}))
        }
        "get_session_presence" => ok(
            json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation",
            "sessions":cmd.session_ids.iter().map(|id|json!({"sessionId":id,"status":"present"})).collect::<Vec<_>>()}),
        ),
        "delete_sessions" => ok(json!({"results": cmd.session_ids.iter().map(|session_id| {
            json!({"sessionId": session_id, "deleted": true,
                "error": "", "errorCode": "", "errorData": null})
        }).collect::<Vec<_>>()})),
        // A healthy mock Agent must satisfy the same readiness handshake as a
        // real Agent. Login commands now require this before requesting or
        // persisting a one-time credential.
        "get_agent_info" => ok(json!({
            "version": crate::build_info::VERSION,
            "agentInstanceId": "mock-agent",
            "skillsCount": 0,
        })),
        "get_agent_readiness" => ok(json!({
            "version": crate::build_info::VERSION,
            "agentInstanceId": "mock-agent",
            "protocolVersion": future_rpc::connection::AGENT_PROTOCOL_VERSION,
            "dataRootId": "0".repeat(64),
            "storageSchemaVersion": future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
        })),
        "list_streaming_sessions" => ok(json!({ "sessions": [] })),
        "probe_sandbox" => ok(json!({
            "available": cfg!(target_os = "macos"),
            "code": if cfg!(target_os = "macos") {
                "available"
            } else {
                "unsupported_platform"
            },
            "backend": if cfg!(target_os = "macos") {
                "macos_seatbelt"
            } else {
                "none"
            },
            "path": null,
            "version": null,
            "capabilities": null,
        })),
        "list_models" => ok(crate::test_support::provider_responses::models()),
        "list_providers" => ok(crate::test_support::provider_responses::providers()),
        // The custom-provider editor's level detection: report the level the
        // caller asked about as accepted, so a round-trip test can assert both
        // the payload the GUI sent and the verdict it renders.
        "probe_thinking_level" => {
            let level = cmd
                .thinking_probe
                .as_ref()
                .map(|probe| probe.level.clone())
                .unwrap_or_default();
            ok(json!({
                "level": if level.trim().is_empty() { "default".to_string() } else { level.trim().to_string() },
                "ok": true,
            }))
        }
        "get_messages" => ok(json!({
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "hello" },
            ],
        })),
        "get_session_entries" => {
            let entries = state
                .session_entries
                .get(&cmd.session_id)
                .cloned()
                .unwrap_or_else(|| json!({ "entries": [] }));
            ok(paginate_backward(entries, cmd.before, cmd.limit))
        }
        // The lean phone's way back to a shell call's dropped `arguments`.
        // Answered from the same recorded entries `get_session_entries` serves,
        // and scoped by run as well as id, so a mock cannot answer an identity
        // the real agent would refuse.
        "get_tool_call_args" => {
            let requested = cmd.tool_call_id.clone().unwrap_or_default();
            let found = state
                .session_entries
                .get(&cmd.session_id)
                .and_then(|entries| entries.get("entries"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|entry| entry.get("runId").and_then(Value::as_str) == Some(&cmd.run_id))
                .flat_map(|entry| entry["blocks"].as_array().into_iter().flatten())
                .find(|block| block.get("toolCallId").and_then(Value::as_str) == Some(&requested))
                .map(|block| (block.get("name"), block.get("arguments")));
            let (name, arguments) = match found {
                Some((name, arguments)) => (name.cloned(), arguments.cloned()),
                None => (None, None),
            };
            ok(json!({
                "toolCallId": requested,
                "name": name.unwrap_or(Value::Null),
                "arguments": arguments.unwrap_or(Value::Null),
            }))
        }
        // The reasoning sibling of the shell-args fetch: answered from the same
        // recorded entries, in the order a reply renders them (entry position,
        // then block order), so a mocked page can prove the read end to end.
        "get_reasoning" => {
            let index = cmd.offset.unwrap_or(0);
            let text = if index < 0 {
                None
            } else {
                state
                    .session_entries
                    .get(&cmd.session_id)
                    .and_then(|entries| entries.get("entries"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry.get("runId").and_then(Value::as_str) == Some(&cmd.run_id))
                    .flat_map(|entry| entry["blocks"].as_array().into_iter().flatten())
                    .filter(|block| block.get("kind").and_then(Value::as_str) == Some("reasoning"))
                    .nth(usize::try_from(index).unwrap_or(usize::MAX))
                    .and_then(|block| block.get("text").and_then(Value::as_str).map(str::to_owned))
            };
            ok(json!({
                "runId": cmd.run_id,
                "index": index,
                "text": text,
            }))
        }
        "get_events_since" => ok(json!({ "events": [], "hasMore": false })),
        "get_state" => ok(json!({
            "sessionId": cmd.session_id,
            "cwd": state.session_cwds.get(&cmd.session_id).cloned().unwrap_or_default(),
            "isStreaming": false,
        })),
        "new_session" => {
            state.session_counter += 1;
            let session_id = format!("mock-session-{}", state.session_counter);
            state
                .session_cwds
                .insert(session_id.clone(), cmd.cwd.clone());
            ok(json!({ "sessionId": session_id }))
        }
        "prompt" => ok(json!({
            "run_id": cmd.requested_run_id,
            "accepted_state": "running",
        })),
        _ => ok(json!({})),
    }
}

#[tonic::async_trait]
impl future_rpc::proto::future_agent_server::FutureAgent for AgentService {
    async fn execute_command(
        &self,
        request: tonic::Request<future_rpc::proto::RpcCommand>,
    ) -> Result<tonic::Response<future_rpc::proto::RpcResponse>, tonic::Status> {
        let cmd = request.into_inner();
        // Down mode rejects readiness, so it cannot produce a verified client.
        // Preserve the legacy streaming-list probe for existing fixtures;
        // `persistent_transport_fail` may reject that command as well.
        let (down, transport_fail) = {
            let state = self.state.lock().unwrap();
            (
                state.down,
                state.persistent_transport_fail.contains(&cmd.r#type),
            )
        };
        if (down && cmd.r#type != "list_streaming_sessions") || transport_fail {
            return Err(tonic::Status::new(
                tonic::Code::Unavailable,
                "mock agent is down",
            ));
        }
        // Held *before* the request is served and logged, so the caller is
        // suspended inside the round trip exactly as it would be on a slow
        // Agent — the window a cancellation has to be seen in.
        let (delay, _in_flight) = {
            let mut state = self.state.lock().unwrap();
            let matched_prompt = if cmd.r#type == "prompt" {
                state
                    .prompt_delays
                    .iter()
                    .find(|(needle, _)| cmd.message.contains(needle.as_str()))
                    .map(|(needle, delay)| (needle.clone(), *delay))
            } else {
                None
            };
            let in_flight = matched_prompt.as_ref().map(|(needle, _)| {
                *state.delayed_prompts.entry(needle.clone()).or_default() += 1;
                DelayedPromptGuard {
                    state: self.state.clone(),
                    needle: needle.clone(),
                }
            });
            let delay = matched_prompt
                .map(|(_, delay)| delay)
                .or_else(|| state.delays.get(&cmd.r#type).copied());
            (delay, in_flight)
        };
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        Ok(tonic::Response::new(self.answer(cmd)))
    }

    type StreamEventsStream = std::pin::Pin<
        Box<
            dyn futures::Stream<Item = Result<future_rpc::proto::StreamEvent, tonic::Status>>
                + Send,
        >,
    >;

    async fn stream_events(
        &self,
        request: tonic::Request<future_rpc::proto::StreamRequest>,
    ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
        let request = request.into_inner();
        let complete = if request.run_id.is_empty() {
            false
        } else {
            let mut state = self.state.lock().unwrap();
            std::mem::take(&mut state.complete_next_run_stream)
        };
        if complete {
            let event = future_rpc::proto::StreamEvent {
                r#type: "agent_end".to_string(),
                data: r#"{"reason":"complete"}"#.to_string(),
                run_id: request.run_id,
                idx: 0,
                ..Default::default()
            };
            return Ok(tonic::Response::new(Box::pin(futures::stream::iter([Ok(
                event,
            )]))));
        }
        // An immediately-ending stream: prompt drivers observe the
        // stream-interrupted path (no agent_end), which is all the remote
        // tests need.
        Ok(tonic::Response::new(Box::pin(futures::stream::empty())))
    }
}

/// Accepted-connection stream for `serve_with_incoming` (avoids depending on
/// tokio-stream feature flags).
struct Incoming {
    listener: tokio::net::TcpListener,
}

impl futures::Stream for Incoming {
    type Item = Result<tokio::net::TcpStream, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.listener.poll_accept(cx).map(|result| {
            Some(result.and_then(|(stream, _)| {
                // Custom incoming streams bypass Tonic's TCP_NODELAY default.
                stream.set_nodelay(true)?;
                Ok(stream)
            }))
        })
    }
}

/// Start (once per process) the mock agent and point the GUI at it.
pub fn ensure_mock_agent() -> MockAgent {
    // The harness owns the channel driver just as the real entry does. Shared
    // services deliberately have no implicit runtime fallback, so an isolated
    // IPC test must not rely on an earlier test having installed the driver.
    crate::test_support::agent::install_channel_runtime();
    crate::runtime::install_test_runtime();
    static MOCK: OnceLock<MockAgent> = OnceLock::new();
    static MOCK_ADDR: OnceLock<String> = OnceLock::new();
    let agent = MOCK
        .get_or_init(|| {
            let state = Arc::new(Mutex::new(MockAgentState::default()));
            let (port_tx, port_rx) = std::sync::mpsc::channel();
            let service_state = state.clone();
            std::thread::Builder::new()
                .name("mock-agent".to_string())
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()
                        .expect("mock agent runtime");
                    runtime.spawn(async move {
                        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                            .await
                            .expect("bind mock agent");
                        port_tx
                            .send(listener.local_addr().expect("mock agent addr").port())
                            .expect("report mock agent port");
                        let server = tonic::transport::Server::builder()
                            .add_service(
                                future_rpc::proto::future_agent_server::FutureAgentServer::new(
                                    AgentService {
                                        state: service_state,
                                    },
                                ),
                            )
                            .serve_with_incoming(Incoming { listener });
                        // Serves until the test process exits; the outcome never
                        // materializes. `map` discards it without a block whose
                        // closing brace would count as an unreached line. Spawn on
                        // the ambient runtime so the outer `runtime` stays borrowable
                        // below (parking it keeps the server task alive).
                        tokio::spawn(futures::FutureExt::map(server, |_| ()));
                    });
                    // Park forever: dropping the runtime would kill the server task.
                    runtime.block_on(std::future::pending::<()>());
                })
                .expect("spawn mock agent thread");
            let port = port_rx.recv().expect("mock agent port");
            let addr = format!("127.0.0.1:{port}");
            let _ = MOCK_ADDR.set(addr);
            MockAgent { state }
        })
        .clone();
    // Re-assert the env var on every call so a test that briefly redirected
    // it (e.g. `commands::agent_mock::with_broken_endpoint`) is restored to
    // the live mock.
    if let Some(addr) = MOCK_ADDR.get() {
        std::env::set_var("FUTURE_AGENT_GRPC_ADDR", addr);
    }
    agent
}

// ── Fake NATS (core line protocol) ──────────────────────────────────────────

/// One published message observed by the fake server.
#[derive(Clone, Debug)]
pub struct Published {
    pub subject: String,
    #[allow(dead_code)] // populated for completeness; tests assert on `subject`
    pub reply: Option<String>,
    pub payload: Vec<u8>,
}

impl Published {
    /// The document a subscriber would decode from this push.
    ///
    /// A catalogue packet arrives compressed once it is worth compressing (256
    /// B and up), and every real reader inflates by sniffing the magic — so this
    /// fixture does too, rather than asserting about bytes no client ever parses
    /// in the gzipped form.
    pub fn json(&self) -> Value {
        let plain = future_remote_protocol::json::plain_json_bytes(&self.payload)
            .expect("published payload inflates");
        serde_json::from_slice(&plain).expect("published payload is JSON")
    }
}

#[derive(Clone)]
struct NatsSub {
    pattern: String,
    queue: Option<String>,
    sid: String,
}

enum Out {
    Line(String),
    Msg {
        subject: String,
        sid: String,
        reply: Option<String>,
        payload: Vec<u8>,
    },
}

struct ConnHandle {
    subs: Vec<NatsSub>,
    tx: tokio::sync::mpsc::UnboundedSender<Out>,
    /// The JWT this connection presented in its `CONNECT`, when it sent one.
    jwt: Option<String>,
}

#[derive(Default)]
struct NatsState {
    conns: HashMap<u64, ConnHandle>,
    next_id: u64,
    /// Every JWT presented, in arrival order. The credential a client reconnects
    /// with is what says whether a generation was really replaced.
    presented: Vec<String>,
    /// JWTs the relay refuses from now on, as an expired or revoked grant is.
    revoked: std::collections::HashSet<String>,
}

/// A minimal in-process NATS server: INFO handshake, PING/PONG, SUB/UNSUB,
/// PUB with wildcard subject matching and queue-group single delivery.
pub struct FakeNats {
    url: String,
    state: Arc<Mutex<NatsState>>,
    publishes: PublishLog,
    accept_task: tokio::task::JoinHandle<()>,
}

/// What the server records about the messages it accepted.
///
/// [`FakeNats::tap`] is the streaming view: a 256-slot broadcast ring, so a
/// reader that is not scheduled for a moment loses its oldest packets. That is
/// the right shape for "what arrived while I was watching" and the wrong shape
/// for an assertion, because the catalog publisher is *change-driven* — a lost
/// `state.sessions` is never sent again, and the test then waits out its whole
/// budget for a packet the server did receive.
///
/// Measured on this fixture: an observer that stops reading for 3 s (an ordinary
/// descheduling in the 1955-test `future-host` binary) loses the one-shot
/// `state.sessions` packet 5 times out of 5, with the publisher alive, in
/// control, and still publishing presence 100 times a second.
///
/// `entries` is that record and `seq` is the wake-up: a watch value cannot be
/// missed by a reader that was busy, only coalesced.
#[derive(Clone)]
pub(crate) struct PublishLog {
    tap: tokio::sync::broadcast::Sender<Published>,
    entries: Arc<Mutex<std::collections::VecDeque<Published>>>,
    seq: tokio::sync::watch::Sender<u64>,
}

/// How many accepted publishes the record keeps (the oldest go first). At the
/// fixture's fastest cadence — a 10 ms presence tick — that is twenty seconds of
/// one publisher, against observation windows measured in single seconds.
const RECORDED_PUBLISHES: usize = 2_048;

impl PublishLog {
    fn record(&self, published: Published) {
        let _ = self.tap.send(published.clone());
        {
            let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            if entries.len() == RECORDED_PUBLISHES {
                entries.pop_front();
            }
            entries.push_back(published);
        }
        // Bumped after the entry is visible, so a waiter woken by this bump
        // always finds the packet that woke it.
        self.seq.send_modify(|tick| *tick = tick.wrapping_add(1));
    }

    fn find(&self, mut matches: impl FnMut(&Published) -> bool) -> Option<Published> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|published| matches(published))
            .cloned()
    }

    /// The newest packet recorded on `subject`, for the failure message: a wait
    /// that timed out reads very differently when the subject was publishing
    /// something the caller did not ask for.
    fn last_on(&self, subject: &str) -> Option<Published> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .rev()
            .find(|published| published.subject == subject)
            .cloned()
    }
}

/// A recorded payload as a one-line description, bounded so a timeout message
/// stays readable even for a packet that is the whole catalogue.
fn describe(published: &Published) -> String {
    const LIMIT: usize = 240;
    let plain = future_remote_protocol::json::plain_json_bytes(&published.payload)
        .unwrap_or(std::borrow::Cow::Borrowed(published.payload.as_slice()));
    let text = String::from_utf8_lossy(&plain);
    let mut chars = text.chars();
    let mut described: String = chars.by_ref().take(LIMIT).collect();
    if chars.next().is_some() {
        described.push('…');
    }
    described
}

impl FakeNats {
    #[cfg(test)]
    pub(crate) fn subscription_count(&self, pattern: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .conns
            .values()
            .flat_map(|connection| &connection.subs)
            .filter(|subscription| subscription.pattern == pattern)
            .count()
    }

    #[cfg(test)]
    pub(crate) fn retirement_receipt_subject(&self) -> Option<String> {
        self.publishes
            .find(|message| message.subject.contains("._retired.") && message.payload.is_empty())
            .map(|message| message.subject)
    }

    pub async fn start() -> Self {
        // A broker is an independent service. Running its accept/read/write
        // loops on the caller's current-thread runtime makes a busy GUI test
        // starve both ends of a connection and manufacture network timeouts.
        static BROKER_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
            std::sync::LazyLock::new(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("fake-nats")
                    .enable_all()
                    .build()
                    .expect("fake nats runtime")
            });
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind fake nats");
        socket.set_nonblocking(true).expect("nonblocking fake nats");
        let listener = {
            // Register the socket with the broker's reactor, not the caller's.
            let _entered = BROKER_RUNTIME.enter();
            tokio::net::TcpListener::from_std(socket).expect("fake nats listener")
        };
        let port = listener.local_addr().expect("fake nats addr").port();
        let state = Arc::new(Mutex::new(NatsState::default()));
        let (tap, _) = tokio::sync::broadcast::channel(256);
        let publishes = PublishLog {
            tap,
            entries: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            seq: tokio::sync::watch::channel(0_u64).0,
        };
        let accept_state = state.clone();
        let accept_publishes = publishes.clone();
        let accept_task = BROKER_RUNTIME.spawn(async move {
            loop {
                if let Ok((stream, _)) = listener.accept().await {
                    // Small request/reply frames must leave immediately, as on
                    // a real NATS server. Nagle plus delayed ACKs otherwise adds
                    // transport waits to every handshake and command in a fixture.
                    stream.set_nodelay(true).expect("fake nats TCP_NODELAY");
                    let conn_id = {
                        let mut state = accept_state.lock().unwrap();
                        state.next_id += 1;
                        state.next_id
                    };
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    accept_state.lock().unwrap().conns.insert(
                        conn_id,
                        ConnHandle {
                            subs: Vec::new(),
                            tx,
                            jwt: None,
                        },
                    );
                    tokio::spawn(serve_conn(
                        conn_id,
                        stream,
                        rx,
                        accept_state.clone(),
                        accept_publishes.clone(),
                    ));
                }
            }
        });
        FakeNats {
            url: format!("nats://127.0.0.1:{port}"),
            state,
            publishes,
            accept_task,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Observe every message published through the server (client or injected).
    pub fn tap(&self) -> tokio::sync::broadcast::Receiver<Published> {
        self.publishes.tap.subscribe()
    }

    /// Wait for the first publish on `subject` this server *accepted*, ending on
    /// one of the two signals that actually answer the question — the record, or
    /// the producer finishing — instead of on the clock.
    ///
    /// Use this instead of the free `await_publish` wait against the tap whenever
    /// the producer is **change-driven** (it publishes when something moved, not
    /// on a timer): a packet the tap's 256-slot ring dropped is not going to be
    /// published again, so a wall-clock wait over a lossy view fails for a reason
    /// that has nothing to do with the product — measured at 5/5 with a 3 s
    /// observer stall, publisher alive throughout. A repeated packet (a presence
    /// heartbeat) can still be observed through the tap.
    ///
    /// `producer_finished` answers whether the task that should publish it has
    /// finished (`TaskHandle::is_finished`, wrapped by the caller): when it has,
    /// the packet is never coming and the failure names that instead of waiting
    /// out a budget. `hang_guard` is not a budget for the work — it only stops a
    /// wedged fixture from hanging the whole suite, and it fires only when
    /// neither the record nor the producer has moved.
    ///
    /// `accepts` is what makes this a *condition* wait rather than "the next
    /// packet": the lane publishes one packet per change, so the packet that
    /// arrives next is not necessarily one describing the change the caller asks
    /// about — a repeated packet (a second publisher generation, a restarted
    /// loop's resync, the same change detected twice) sits on the same subject
    /// and says something else. Match on the body, not on the subject.
    pub async fn await_publish<F, G>(
        &self,
        subject: &str,
        mut accepts: F,
        producer_finished: G,
        hang_guard: std::time::Duration,
    ) -> Published
    where
        F: FnMut(&Published) -> bool,
        G: Fn() -> bool,
    {
        let deadline = std::time::Instant::now() + hang_guard;
        // Subscribed before the first scan: a publish that lands between the two
        // leaves the sequence newer than this receiver, which `changed` reports
        // as ready rather than swallowing.
        let mut changes = self.publishes.seq.subscribe();
        loop {
            if let Some(found) = self
                .publishes
                .find(|published| published.subject == subject && accepts(published))
            {
                return found;
            }
            assert!(
                !producer_finished(),
                "the publisher exited before publishing {subject}"
            );
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "no publish on {subject} matched within the {hang_guard:?} hang guard, and the producer is still running; {}",
                match self.publishes.last_on(subject) {
                    Some(published) => format!(
                        "the newest packet on that subject was {}",
                        describe(&published)
                    ),
                    None => "no packet on that subject was recorded at all".to_string(),
                }
            );
            // Woken by the record; the short cap is only how often the
            // producer's own completion is re-read, never how long the work has.
            let poll = remaining.min(std::time::Duration::from_millis(5));
            let _ = tokio::time::timeout(poll, changes.changed()).await;
        }
    }

    /// Every JWT presented in a `CONNECT`, in arrival order.
    ///
    /// The credential a client reconnects with is the observable a rotation test
    /// needs: a replaced generation must present the renewed grant, and a refused
    /// one must stop being presented at all.
    #[cfg(test)]
    pub(crate) fn presented_jwts(&self) -> Vec<String> {
        self.state.lock().unwrap().presented.clone()
    }

    /// How many `CONNECT`s carried exactly `jwt`.
    #[cfg(test)]
    pub(crate) fn jwt_attempts(&self, jwt: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .presented
            .iter()
            .filter(|presented| presented.as_str() == jwt)
            .count()
    }

    /// Refuse `jwt` from now on, as the relay does for an expired grant: the
    /// handshake gets `-ERR 'Authorization Violation'` and the socket closes.
    #[cfg(test)]
    pub(crate) fn revoke_jwt(&self, jwt: &str) {
        self.state.lock().unwrap().revoked.insert(jwt.to_string());
    }

    /// End every live connection that presented `jwt`, as the relay does when a
    /// grant expires under it (`User Authentication Expired`, then the socket
    /// closes). The client's own reconnect then decides what to present.
    #[cfg(test)]
    pub(crate) fn expire_jwt(&self, jwt: &str) {
        let mut state = self.state.lock().unwrap();
        let mut expired = Vec::new();
        for (id, conn) in state.conns.iter() {
            if conn.jwt.as_deref() == Some(jwt) {
                let _ = conn.tx.send(Out::Line(
                    "-ERR 'User Authentication Expired'\r\n".to_string(),
                ));
                expired.push(*id);
            }
        }
        // Dropping the sender closes the write half, which is what the relay's
        // close looks like from the client.
        for id in expired {
            state.conns.remove(&id);
        }
    }

    /// Deliver a message as if published by a client (no sender needed).
    pub fn inject(&self, subject: &str, reply: Option<&str>, payload: Vec<u8>) {
        deliver(
            &self.state,
            &self.publishes,
            subject,
            reply.map(str::to_string),
            payload,
        );
    }

    /// The highest connection id the broker has assigned so far.
    ///
    /// A subscription belongs to a *connection*, and a subscription's presence is
    /// not the same as the connection under test having installed it: after a
    /// client reconnects, the dropped connection's rows stay in this table until
    /// the broker's reader has reaped the closed socket. Take an epoch before a
    /// reconnect and hand it to [`Self::wait_for_sub_on_connection_after`] to
    /// wait on the connection the client now holds.
    pub fn connection_epoch(&self) -> u64 {
        self.state.lock().unwrap().next_id
    }

    /// Block until some connection subscribes to `pattern` (or panic).
    ///
    /// "Some connection" is only a question worth asking when nothing older can
    /// answer it — a first connect against a fresh broker. After a reconnect use
    /// [`Self::wait_for_sub_on_connection_after`].
    pub async fn wait_for_sub(&self, pattern: &str, timeout: std::time::Duration) {
        self.wait_for_sub_on_connection_after(pattern, 0, timeout)
            .await;
    }

    /// Block until a connection *newer than* `newer_than` subscribes to `pattern`
    /// (or panic).
    ///
    /// `newer_than` is a [`Self::connection_epoch`] taken before the connection
    /// was expected, which is what scopes the wait to it instead of to any row
    /// still in the table.
    pub async fn wait_for_sub_on_connection_after(
        &self,
        pattern: &str,
        newer_than: u64,
        timeout: std::time::Duration,
    ) {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.sub_on_connection_after(pattern, newer_than).is_some() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for a subscription to {pattern} on a connection \
                 newer than {newer_than}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// The id of a connection newer than `newer_than` subscribed to `pattern`.
    ///
    /// [`Self::wait_for_sub_on_connection_after`] is this question asked until it
    /// has an answer, and the two are separate so a test can assert the *absence*
    /// of an answer without waiting out a deadline.
    pub fn sub_on_connection_after(&self, pattern: &str, newer_than: u64) -> Option<u64> {
        let state = self.state.lock().unwrap();
        state.conns.iter().find_map(|(id, conn)| {
            (*id > newer_than && conn.subs.iter().any(|sub| sub.pattern == pattern)).then_some(*id)
        })
    }

    /// Sever every connection and stop accepting (drives client-side
    /// subscribe/stream failure paths).
    pub fn kill(self) {
        self.accept_task.abort();
        self.state.lock().unwrap().conns.clear();
    }
}

impl Drop for FakeNats {
    fn drop(&mut self) {
        self.accept_task.abort();
        // The connection readers also own state. Drop the queued senders so
        // their writers close, instead of retaining sockets after the fixture.
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .conns
            .clear();
    }
}

/// Wait for a tapped publish on `subject`; panic after `timeout`.
pub async fn await_publish(
    rx: &mut tokio::sync::broadcast::Receiver<Published>,
    subject: &str,
    timeout: std::time::Duration,
) -> Published {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let outcome = tokio::time::timeout(remaining, rx.recv()).await;
        let published = outcome
            .ok()
            .and_then(Result::ok)
            .filter(|published| published.subject == subject);
        match published {
            Some(published) => return published,
            None if remaining.is_zero() => panic!("timed out waiting for a publish on {subject}"),
            None => continue,
        }
    }
}

/// Wait for a tapped publish on `subject` that also satisfies `matches`; panic
/// after `timeout`.
///
/// Use this when one subject carries several kinds of message: the presence
/// heartbeat keeps publishing `online: true` on the same subject that `stop()`
/// publishes `online: false` to, so matching on the subject alone can return the
/// heartbeat and race the assertion.
pub async fn await_publish_matching(
    rx: &mut tokio::sync::broadcast::Receiver<Published>,
    subject: &str,
    timeout: std::time::Duration,
    mut matches: impl FnMut(&Published) -> bool,
) -> Published {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let published = tokio::time::timeout(remaining, rx.recv())
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|published| published.subject == subject && matches(published));
        match published {
            Some(published) => return published,
            None if remaining.is_zero() => {
                panic!("timed out waiting for a matching publish on {subject}")
            }
            None => continue,
        }
    }
}

/// Poll `done` until it returns true, panicking with `message` after `timeout`.
///
/// Prefer this over a fixed `sleep` + assert: an aborted read/write surfaces
/// much later on Windows than Linux's immediate refusal, so a fixed window
/// races the scheduler and fails intermittently on slower hosts.
pub async fn wait_until(
    message: &str,
    timeout: std::time::Duration,
    mut done: impl FnMut() -> bool,
) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if done() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("{message}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Assert that no publish on `subject` is tapped within `window`.
pub async fn assert_no_publish(
    rx: &mut tokio::sync::broadcast::Receiver<Published>,
    subject: &str,
    window: std::time::Duration,
) {
    let deadline = std::time::Instant::now() + window;
    while let Ok(Ok(published)) = tokio::time::timeout(
        deadline.saturating_duration_since(std::time::Instant::now()),
        rx.recv(),
    )
    .await
    {
        assert_ne!(
            published.subject, subject,
            "unexpected publish on {subject}"
        );
    }
}

fn subject_matches(pattern: &str, subject: &str) -> bool {
    let pattern_tokens = pattern.split('.');
    let mut subject_tokens = subject.split('.');
    for pattern_token in pattern_tokens {
        if pattern_token == ">" {
            return true;
        }
        match subject_tokens.next() {
            Some(token) if pattern_token == "*" || pattern_token == token => {}
            _ => return false,
        }
    }
    subject_tokens.next().is_none()
}

fn deliver(
    state: &Arc<Mutex<NatsState>>,
    publishes: &PublishLog,
    subject: &str,
    reply: Option<String>,
    payload: Vec<u8>,
) {
    publishes.record(Published {
        subject: subject.to_string(),
        reply: reply.clone(),
        payload: payload.clone(),
    });
    let state = state.lock().unwrap();
    // Non-queue subscribers each receive a copy; queue groups receive exactly
    // one copy (first live member), keyed by (pattern, queue).
    let mut served_groups: Vec<(String, String)> = Vec::new();
    for conn in state.conns.values() {
        for sub in &conn.subs {
            if !subject_matches(&sub.pattern, subject) {
                continue;
            }
            if let Some(queue) = &sub.queue {
                let group = (sub.pattern.clone(), queue.clone());
                if served_groups.contains(&group) {
                    continue;
                }
                served_groups.push(group);
            }
            let _ = conn.tx.send(Out::Msg {
                subject: subject.to_string(),
                sid: sub.sid.clone(),
                reply: reply.clone(),
                payload: payload.clone(),
            });
        }
    }
}

/// Serialize one outbound frame; the caller treats any error as fatal.
async fn write_out(
    write_half: &mut tokio::net::tcp::OwnedWriteHalf,
    out: Out,
) -> Result<(), std::io::Error> {
    match out {
        Out::Line(line) => write_half.write_all(line.as_bytes()).await,
        Out::Msg {
            subject,
            sid,
            reply,
            payload,
        } => {
            let header = match &reply {
                Some(reply) => format!("MSG {subject} {sid} {reply} {}\r\n", payload.len()),
                None => format!("MSG {subject} {sid} {}\r\n", payload.len()),
            };
            let mut frame = header.into_bytes();
            frame.extend_from_slice(&payload);
            frame.extend_from_slice(b"\r\n");
            write_half.write_all(&frame).await
        }
    }
}

async fn serve_conn(
    conn_id: u64,
    stream: tokio::net::TcpStream,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Out>,
    state: Arc<Mutex<NatsState>>,
    publishes: PublishLog,
) {
    let (read_half, mut write_half) = stream.into_split();
    let writer = tokio::spawn(async move {
        let mut alive = true;
        while alive {
            match rx.recv().await {
                Some(out) => alive = write_out(&mut write_half, out).await.is_ok(),
                None => alive = false,
            }
        }
    });

    let info = concat!(
        "INFO {\"server_id\":\"FAKE\",\"server_name\":\"fake-nats\",\"version\":\"2.10.2\",",
        "\"host\":\"127.0.0.1\",\"port\":0,\"max_payload\":8388608,\"client_id\":1,",
        "\"proto\":1,\"headers\":true,\"auth_required\":false,\"nonce\":\"dGVzdA==\"}\r\n"
    );
    let info_sent = state
        .lock()
        .unwrap()
        .conns
        .get(&conn_id)
        .is_some_and(|connection| connection.tx.send(Out::Line(info.to_string())).is_ok());
    if !info_sent {
        // Fixture teardown may close a connection before its read loop starts.
        writer.abort();
        return;
    }

    let mut reader = tokio::io::BufReader::new(read_half);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).await;
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let tokens: Vec<&str> = text.split_whitespace().collect();
        match tokens.first().copied() {
            Some("PING") => {
                // The connection entry may be gone: `expire_jwt` removes it to
                // close the socket, and the client can still send a PING before
                // it notices. A missing entry is simply a closed connection.
                let tx = state
                    .lock()
                    .unwrap()
                    .conns
                    .get(&conn_id)
                    .map(|conn| conn.tx.clone());
                if let Some(tx) = tx {
                    let _ = tx.send(Out::Line("PONG\r\n".to_string()));
                }
            }
            Some("CONNECT") => {
                // `CONNECT {json}`. The JWT is what identifies the credential a
                // connection was authorized with; the fake only has to see it,
                // except for grants the test has revoked.
                let payload = text
                    .trim_start()
                    .strip_prefix("CONNECT ")
                    .unwrap_or_default()
                    .trim();
                let jwt = serde_json::from_str::<Value>(payload)
                    .ok()
                    .and_then(|value| value.get("jwt").and_then(Value::as_str).map(str::to_string));
                let refused = {
                    let mut state = state.lock().unwrap();
                    let refused = jwt.as_ref().is_some_and(|jwt| state.revoked.contains(jwt));
                    if let Some(jwt) = &jwt {
                        state.presented.push(jwt.clone());
                    }
                    if let Some(conn) = state.conns.get_mut(&conn_id) {
                        conn.jwt = jwt;
                    }
                    refused
                };
                if refused {
                    // The relay's refusal of the handshake, verbatim.
                    let tx = state
                        .lock()
                        .unwrap()
                        .conns
                        .get(&conn_id)
                        .map(|conn| conn.tx.clone());
                    if let Some(tx) = tx {
                        let _ =
                            tx.send(Out::Line("-ERR 'Authorization Violation'\r\n".to_string()));
                    }
                    break;
                }
            }
            Some("PONG") => {}
            Some("SUB") => {
                // SUB <subject> [queue] <sid>
                let sub = match tokens.as_slice() {
                    [_, subject, sid] => NatsSub {
                        pattern: subject.to_string(),
                        queue: None,
                        sid: sid.to_string(),
                    },
                    [_, subject, queue, sid] => NatsSub {
                        pattern: subject.to_string(),
                        queue: Some(queue.to_string()),
                        sid: sid.to_string(),
                    },
                    _ => continue,
                };
                state
                    .lock()
                    .unwrap()
                    .conns
                    .entry(conn_id)
                    .and_modify(|conn| conn.subs.push(sub));
            }
            Some("UNSUB") => {
                if let Some(sid) = tokens.get(1) {
                    state
                        .lock()
                        .unwrap()
                        .conns
                        .entry(conn_id)
                        .and_modify(|conn| conn.subs.retain(|sub| sub.sid != *sid));
                }
            }
            Some("PUB") => {
                // PUB <subject> [reply] <size>
                let (subject, reply, size) = match tokens.as_slice() {
                    [_, subject, size] => (*subject, None, size.parse::<usize>().unwrap_or(0)),
                    [_, subject, reply, size] => {
                        (*subject, Some(reply.to_string()), size.parse().unwrap_or(0))
                    }
                    _ => continue,
                };
                let mut payload = vec![0_u8; size];
                if reader.read_exact(&mut payload).await.is_err() {
                    break;
                }
                let mut crlf = [0_u8; 2];
                if reader.read_exact(&mut crlf).await.is_err() {
                    break;
                }
                deliver(&state, &publishes, subject, reply, payload);
            }
            _ => {}
        }
    }
    state.lock().unwrap().conns.remove(&conn_id);
    // Removing the entry dropped its sender, so the writer flushes whatever is
    // already queued — a refusal's `-ERR`, a final PONG — and then closes the
    // socket. Aborting it here would drop those bytes instead.
    drop(writer);
}

/// Connect an async-nats client to the fake server (no auth).
pub async fn nats_connect(nats: &FakeNats) -> async_nats::Client {
    async_nats::connect(nats.url())
        .await
        .expect("connect to fake nats")
}

/// Connect with reconnects disabled: when the server dies the connection
/// closes for good, so subscription streams end and publishes fail — the
/// shape the bridge's self-heal loops are built around. Note async-nats maps
/// `max_reconnects(0)` to `None` ("no limit"), so one allowed reconnect is
/// the least that still gives up: the first reconnect attempt trips the
/// MaxReconnects check and the client closes instead of buffering forever.
pub async fn nats_connect_once(nats: &FakeNats) -> async_nats::Client {
    async_nats::ConnectOptions::new()
        .max_reconnects(1)
        .connect(nats.url())
        .await
        .expect("connect to fake nats")
}

// ── Mock HTTP platform ──────────────────────────────────────────────────────

#[derive(Default)]
struct PlatformState {
    /// Scripted (status, body) responses keyed by path, served in order.
    scripts: HashMap<String, VecDeque<(u16, String)>>,
    /// (method, path, body) request log.
    requests: Vec<(String, String, String)>,
}

/// A scripted HTTP/1.1 server for the pairing control plane. Unscripted paths
/// answer 404 `{"error":"not_found"}`.
pub struct MockPlatform {
    url: String,
    state: Arc<Mutex<PlatformState>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockPlatform {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock platform");
        let port = listener.local_addr().expect("mock platform addr").port();
        let state = Arc::new(Mutex::new(PlatformState::default()));
        let accept_state = state.clone();
        let task = tokio::spawn(async move {
            loop {
                if let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve_http(stream, accept_state.clone()));
                }
            }
        });
        MockPlatform {
            url: format!("http://127.0.0.1:{port}"),
            state,
            task,
        }
    }

    /// Platform root URL (no `/api`) for auth.json.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Enqueue a one-shot response for `path`.
    pub fn push(&self, path: &str, status: u16, body: Value) {
        self.state
            .lock()
            .unwrap()
            .scripts
            .entry(path.to_string())
            .or_default()
            .push_back((status, body.to_string()));
    }

    #[cfg(test)]
    pub(crate) fn push_chat_stream(&self, chunks: &[Value]) {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str(&format!("data: {chunk}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        self.state
            .lock()
            .unwrap()
            .scripts
            .entry("/api/v1/chat/completions".into())
            .or_default()
            .push_back((200, body));
    }

    /// Snapshot of (method, path, body) requests served so far.
    pub fn requests(&self) -> Vec<(String, String, String)> {
        self.state.lock().unwrap().requests.clone()
    }

    /// Script a successful pair-code issuance pointing at `nats_url`.
    pub fn respond_pair_code(&self, nats_url: &str) -> String {
        self.respond_pair_code_for(&format!("pair_{}", unique("mock")), nats_url)
    }

    /// Script a pair-code issuance that reuses an existing `pair_id`, as the
    /// platform does when a desktop that is already known asks for another
    /// invitation (the previous one expired or was never scanned).
    pub fn respond_pair_code_for(&self, pair_id: &str, nats_url: &str) -> String {
        let code = pairing_code(now_secs() + 600);
        self.push(
            "/client/v1/remote/pair/code",
            200,
            json!({
                "pair_id": pair_id,
                "pairing_code": code,
                "user_jwt": jwt(now_secs() + 3600),
                "nats_url": nats_url,
                "nats_ws_url": nats_url.replace("nats://", "ws://"),
            }),
        );
        code
    }

    /// Script a successful bridge-JWT refresh pointing at `nats_url`.
    pub fn respond_refresh(&self, nats_url: &str) {
        self.push(
            "/client/v1/remote/auth/token",
            200,
            json!({
                "user_jwt": jwt(now_secs() + 3600),
                "nats_url": nats_url,
                "nats_ws_url": nats_url.replace("nats://", "ws://"),
            }),
        );
    }

    /// Script a revoked-credential refresh failure.
    pub fn respond_refresh_revoked(&self) {
        self.push(
            "/client/v1/remote/auth/token",
            401,
            json!({
                "error": "invalid_remote_credential",
                "message": "Remote credential is invalid or revoked.",
            }),
        );
    }
}

impl Drop for MockPlatform {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_http(mut stream: tokio::net::TcpStream, state: Arc<Mutex<PlatformState>>) {
    let (read_half, mut write_half) = stream.split();
    let mut reader = tokio::io::BufReader::new(read_half);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await.is_err() {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    let (method, path) = match parts.as_slice() {
        [method, path, ..] => (method.to_string(), path.to_string()),
        _ => return,
    };
    let mut content_length = 0_usize;
    let mut header = String::new();
    loop {
        header.clear();
        match reader.read_line(&mut header).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let trimmed = header.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed
            .to_ascii_lowercase()
            .strip_prefix("content-length:")
            .and_then(|value| value.trim().parse::<usize>().ok())
        {
            content_length = value;
        }
    }
    let mut body = vec![0_u8; content_length];
    if reader.read_exact(&mut body).await.is_err() {
        return;
    }
    let body_text = String::from_utf8_lossy(&body).to_string();
    let (status, response_body) = {
        let mut state = state.lock().unwrap();
        state
            .requests
            .push((method.clone(), path.clone(), body_text));
        state
            .scripts
            .get_mut(&path)
            .and_then(VecDeque::pop_front)
            .unwrap_or((404, json!({ "error": "not_found" }).to_string()))
    };
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    };
    let mime = if response_body.starts_with("data: ") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    let _ = write_half.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

// ── A fake bridge in the process-global supervisor ──────────────────────────

/// A [`RemoteState`](crate::remote::RemoteState) wired to `nats`, with
/// placeholder tasks (pending forever) for the loops a test does not drive.
///
/// Kept here rather than in `tests::runtime_tests` because it is shared: the
/// in-module suite installs it directly, and [`install_fake_state`] installs it
/// for tests **outside** `src/remote/**` (the Tauri shell's remote-dependent
/// rows). One implementation, so the two fixtures cannot drift.
pub(in crate::remote) async fn fake_state(
    nats: &FakeNats,
    pair_id: &str,
) -> future_remote_server::supervisor::RemoteState {
    use super::diagnostics::EVENT_QUEUE_CAPACITY;
    use future_remote_server::{
        diagnostics::DropCounters, health::NatsHealth, secure::Transport, supervisor::RemoteState,
    };

    let client = nats_connect(nats).await;
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(EVENT_QUEUE_CAPACITY);
    let event_task =
        super::SUPERVISOR.spawn_fixture_task(future_remote_server::events::run_event_publisher(
            client.clone(),
            event_rx,
            Transport::legacy_fixture(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ));
    RemoteState {
        security: Transport::legacy_fixture(),
        generation_id: 1,
        client,
        nats_health: Arc::new(NatsHealth::default()),
        nats_url: nats.url().to_string(),
        credential_expires_at: 0,
        pair_id: pair_id.to_string(),
        desktop_id: format!("desktop_{}", unique("rt")),
        desktop_public_key: "UPUBKEY".to_string(),
        bridge_instance_id: format!("bridge_{}", unique("rt")),
        event_tx,
        drop_counters: Arc::new(DropCounters::new()),
        event_task,
        cmd_task: crate::remote::SUPERVISOR.spawn_fixture_task(std::future::pending()),
        command_retire: None,
        transfer_task: crate::remote::SUPERVISOR.spawn_fixture_task(std::future::pending()),
        heartbeat_task: crate::remote::SUPERVISOR.spawn_fixture_task(std::future::pending()),
        refresh_task: crate::remote::SUPERVISOR.spawn_fixture_task(std::future::pending()),
        web_task: None,
        web_url: None,
        web_lan_url: None,
        pairing_code: None,
        pairing_code_expires_at: None,
        pairing_confirmed: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    }
}

/// A fake bridge installed into the process-global supervisor by
/// [`install_fake_state`], which clears it — the state and the broker behind
/// it — when dropped.
///
/// The restore is a `Drop` and not a lock for a measured reason: `FLAKES.md`
/// item 27 / §4c records a leaked process-global failing **27 unrelated tests**,
/// and a mutex that merely serialises global-state tests is not a restore. A
/// test that panics halfway through must still leave `SUPERVISOR.state` empty.
pub struct InstalledFakeState {
    /// The broker the installed bridge is connected to; held so the installer
    /// owns the whole lifetime. `Drop` takes it down with the state.
    broker: Option<FakeNats>,
}

impl Drop for InstalledFakeState {
    fn drop(&mut self) {
        // This runs while a panicking test unwinds, so it must not itself
        // panic: every lock below is poison-tolerant (an `assert!` that panics
        // while holding `SUPERVISOR.state` poisons it), and the teardown is the
        // synchronous task-abort path. In particular this is NOT `remote::stop()`:
        // that locks with `unwrap()` and may publish, either of which aborts the
        // process when a panic is already in flight.
        let installed = super::SUPERVISOR
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(state) = installed {
            future_remote_server::supervisor::abort_generation(state);
        }
        // A test that drove `remote::start` left start intent behind (and, on a
        // successful start, a shared runtime); reset exactly what `stop()`
        // resets so the next test in this process starts from the same
        // baseline instead of inheriting a bridge that is half there.
        // Deliberately not reset: `last_error_code`, which `remote::stop()` also
        // keeps — a test that asserts on it must arrange its own baseline.
        super::SUPERVISOR
            .start_requested
            .store(false, std::sync::atomic::Ordering::Release);
        super::SUPERVISOR
            .invite_when_empty
            .store(true, std::sync::atomic::Ordering::Release);
        super::SUPERVISOR
            .suspended
            .store(false, std::sync::atomic::Ordering::Release);
        super::SUPERVISOR
            .bridge_shared
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        // Control is process-global like the runtime it names: a test that
        // leaves a device in control would make the next one a standby.
        super::SUPERVISOR.restore_active(None);
        if let Some(broker) = self.broker.take() {
            broker.kill();
        }
    }
}

/// Install a complete fake remote bridge — its own in-process NATS broker,
/// a connected client, and the placeholder generation tasks — into the
/// process-global supervisor, for a test that lives **outside**
/// `src/remote/**`.
///
/// Why this exists: the Tauri shell's remote-dependent rows (`lib.rs`'s
/// auto-connect pass, `desktop_shutdown.rs`'s shutdown-deadline arm) need
/// `SUPERVISOR.state` to be `Some`, and both `RemoteState` and `SUPERVISOR` are
/// `pub(in crate::remote)` — a shell test can neither build nor install one.
/// This is the single supported route, so the shell does not replicate the
/// fixture.
///
/// Call it from inside a Tokio runtime context (the state owns spawned tasks
/// and the broker accepts connections on the caller's runtime) and hold the
/// returned guard for as long as the bridge is needed:
///
/// ```ignore
/// let _bridge = remote::test_support::install_fake_state("shell-row").await;
/// ```
///
/// The pair id is [`unique`]`(tag)`, so two tests can never share a subject.
/// Panics if a previous test leaked a bridge — the guard makes that a bug worth
/// failing on, not a state to inherit — and the guard, not the caller, is what
/// removes the bridge again.
pub async fn install_fake_state(tag: &str) -> InstalledFakeState {
    let broker = FakeNats::start().await;
    let state = fake_state(&broker, &unique(tag)).await;
    {
        let mut slots = super::SUPERVISOR
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        assert!(
            slots.is_empty(),
            "a previous test leaked SUPERVISOR.state; fix that test instead of \
             inheriting its bridge"
        );
        let pair_id = state.pair_id.clone();
        slots.insert(pair_id.clone(), state);
        drop(slots);
        // The book entry a real running bridge always has (see
        // `save_fixture_slot`), so the projection keeps listing this device.
        save_fixture_slot(&pair_id, broker.url());
        // One device, so it is the controller — the same rule the runtime
        // applies. Without this the installed bridge would be a standby and
        // publish nothing, which looks exactly like a broken fixture.
        super::SUPERVISOR.restore_active(Some(pair_id));
    }
    InstalledFakeState {
        broker: Some(broker),
    }
}

/// Inspect the same fixture-lock rule in a library or entry source tree.
/// Source parsing and the inversion predicate are shared by both test targets.
pub fn scan_lock_order(root: &std::path::Path) -> (usize, Vec<String>) {
    let mut violations = Vec::new();
    let mut scanned = 0_usize;
    for path in rust_sources(root) {
        let source = std::fs::read_to_string(&path).expect("a crate source file readable");
        scanned += 1;
        for (name, body) in function_bodies(&source) {
            let home = ["HomeGuard::new", "TEST_HOME_LOCK"]
                .iter()
                .filter_map(|token| body.find(token))
                .min();
            let mock = body.find("mock_agent_lock(");
            if let (Some(home), Some(mock)) = (home, mock) {
                if home < mock {
                    violations.push(format!("{}: fn {name}", path.display()));
                }
            }
        }
    }
    (scanned, violations)
}

/// Every `.rs` file under `dir`, depth-first. Sorted so a failure report is
/// stable across runs and filesystems.
fn rust_sources(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).expect("a readable directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Each `fn` name with the text of its body, over a copy of `source` in which
/// comments and string/char literals are blanked - so a doc comment that
/// *names* a lock (this module is full of them) cannot be read as a call site.
fn function_bodies(source: &str) -> Vec<(String, String)> {
    let text = blank_comments_and_literals(source);
    let mut out = Vec::new();
    let mut from = 0_usize;
    while let Some(rel) = text[from..].find("fn ") {
        let at = from + rel;
        from = at + 3;
        let Some(open_rel) = text[at..].find('{') else {
            break;
        };
        let open = at + open_rel;
        // A body-less declaration (`fn f();`) is not a site.
        if text[at..open].contains(';') {
            continue;
        }
        let mut depth = 0_usize;
        let mut close = text.len();
        for (index, ch) in text[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = open + index;
                        break;
                    }
                }
                _ => {}
            }
        }
        let name = text[at + 3..]
            .trim_start()
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .next()
            .unwrap_or_default()
            .to_string();
        out.push((name, text[at..close].to_string()));
    }
    out
}

/// `source` with `//`, `/* */`, `"…"`, `r#"…"#` and `'c'` replaced by spaces
/// (newlines kept, so byte offsets and bodies stay aligned).
fn blank_comments_and_literals(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = source.to_string().into_bytes();
    let blank = |out: &mut Vec<u8>, range: std::ops::Range<usize>| {
        for byte in &mut out[range] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let mut i = 0_usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = source[i..].find('\n').map_or(bytes.len(), |off| i + off);
                blank(&mut out, i..end);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut end = i + 2;
                let mut depth = 1_usize;
                while end < bytes.len() && depth > 0 {
                    if bytes[end..].starts_with(b"/*") {
                        depth += 1;
                        end += 2;
                    } else if bytes[end..].starts_with(b"*/") {
                        depth -= 1;
                        end += 2;
                    } else {
                        end += 1;
                    }
                }
                blank(&mut out, i..end.min(bytes.len()));
                i = end;
            }
            b'r' if matches!(bytes.get(i + 1), Some(b'#') | Some(b'"')) => {
                let mut cursor = i + 1;
                let mut hashes = 0_usize;
                while bytes.get(cursor) == Some(&b'#') {
                    hashes += 1;
                    cursor += 1;
                }
                if bytes.get(cursor) == Some(&b'"') {
                    let close = format!("\"{}", "#".repeat(hashes));
                    let end = source[cursor + 1..]
                        .find(&close)
                        .map_or(bytes.len(), |off| cursor + 1 + off + close.len());
                    blank(&mut out, i..end);
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'"' => {
                let mut end = i + 1;
                while end < bytes.len() {
                    match bytes[end] {
                        b'\\' => end += 2,
                        b'"' => {
                            end += 1;
                            break;
                        }
                        _ => end += 1,
                    }
                }
                blank(&mut out, i..end.min(bytes.len()));
                i = end;
            }
            b'\'' => {
                // A char literal (`'a'`, `'\n'`) is blanked; a lifetime (`'a`)
                // is not a literal and stays as it is.
                let rest = &source[i + 1..];
                let len = rest
                    .char_indices()
                    .take(3)
                    .find(|(_, ch)| *ch == '\'')
                    .map(|(off, _)| off + 1);
                match len {
                    Some(len) if len <= 4 => {
                        blank(&mut out, i..i + 1 + len);
                        i += 1 + len;
                    }
                    _ => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).expect("blanking only replaces bytes with spaces")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_the_broker_closes_its_accepted_connections() {
        let broker = FakeNats::start().await;
        let mut stream =
            tokio::net::TcpStream::connect(broker.url().strip_prefix("nats://").unwrap())
                .await
                .unwrap();
        assert!(read_line(&mut stream).await.starts_with("INFO "));
        drop(broker);
        let mut byte = [0u8; 1];
        let received =
            tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut byte))
                .await
                .expect("the dropped broker must close its writer")
                .unwrap();
        assert_eq!(received, 0, "an accepted connection must receive EOF");
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The two process-global test locks have one legal acquisition order:
    /// `mock_agent_lock()` first, `HomeGuard` second.
    ///
    /// Both locks serialize process-global state (the mock agent's script queue
    /// here, `HOME`/the SQLite pool in `auth_store::test_support`), and a test
    /// that takes them in one order deadlocks against a test that takes them in
    /// the other: each holds what the other is waiting for. It is a *total*
    /// deadlock - every thread at 0 % CPU, no panic, no `test result:` line - and
    /// the harness can only report it as a timeout. Measured 2026-10-17 on this
    /// host: `cargo test --lib -- remote_host::business::settings::tests
    /// remote::commands::bridge_tests` hung for its full 300 s budget, 32 tests
    /// "running for over 60 seconds", and a stack sample showed
    /// `settings.rs` blocked in `mock_agent_lock` while holding the HOME guard and
    /// `commands::bridge_tests::active_bridge` (commands.rs) blocked in
    /// `HomeGuard::new` while holding MOCK.
    ///
    /// So the order is fixture contract, and this test enforces it by reading the
    /// crate's own sources: no function body may mention the HOME guard before its
    /// `mock_agent_lock(` call. Reading the source rather than the runtime state is
    /// deliberate - the failure this prevents cannot be reported from inside the
    /// test that is stuck, and a stack sample is what it costs to diagnose.
    ///
    /// **Scope of the check, stated so it is not mistaken for more:** it sees the
    /// shape within ONE body, which is what both known inversions had
    /// (`settings.rs`). An inversion routed through a *helper* (a body that builds
    /// a `HomeGuard`, called before a `mock_agent_lock` in its caller) is invisible
    /// here. The census that covered those walks the call graph over all 191 files
    /// of `src/`: 89 bodies take both locks, 2 were inverted, both in
    /// `remote_host/business/settings.rs` (recorded with the algorithm in
    /// docs/testing/flaky-tauri.md §1).
    #[test]
    fn no_body_takes_the_home_guard_before_the_mock_lock() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (scanned, violations) = scan_lock_order(&root);
        assert!(
            scanned > 100,
            "the scan must see the crate: {scanned} files"
        );
        assert!(
            violations.is_empty(),
            "these bodies take the HOME guard before the mock lock, which deadlocks \
             this test binary against `commands::bridge_tests` (take `mock_agent_lock()` \
             first; see this test's doc comment):\n  {}",
            violations.join("\n  ")
        );
    }

    /// The scan's own control: it must flag the shape it exists to catch, and it
    /// must not be fooled by a doc comment that names the locks in the wrong
    /// order (which this module contains by construction).
    #[test]
    fn the_lock_order_scan_flags_an_inverted_body() {
        let inverted = "// mock_agent_lock() must come first\n\
             fn bad() {\n\
             let _home = crate::auth_store::test_support::HomeGuard::new(\"x\");\n\
             let _lock = mock_agent_lock();\n\
             }\n";
        let bodies = function_bodies(inverted);
        assert_eq!(bodies.len(), 1, "one body: {bodies:?}");
        let body = &bodies[0].1;
        assert!(
            body.find("HomeGuard::new") < body.find("mock_agent_lock("),
            "the scan must see HOME before MOCK in that body"
        );

        // The right order, and the wrong order *inside a doc comment or a
        // string*, must both stay unflagged.
        let fine = "fn good() {\n\
             let _lock = mock_agent_lock();\n\
             let _home = crate::auth_store::test_support::HomeGuard::new(\"x\");\n\
             }\n\
             fn commented() {\n\
             let _note = \"HomeGuard::new then mock_agent_lock\";\n\
             let _lock = mock_agent_lock();\n\
             }\n";
        for (name, body) in function_bodies(fine) {
            let home = ["HomeGuard::new", "TEST_HOME_LOCK"]
                .iter()
                .filter_map(|token| body.find(token))
                .min();
            let mock = body.find("mock_agent_lock(");
            assert!(
                home.is_none_or(|home| mock.is_none_or(|mock| home > mock)),
                "{name} must not look inverted: {body}"
            );
        }
    }

    /// A `fn` token with no `{` after it is not a call site.
    ///
    /// `function_bodies` finds the name and then the body's opening brace; the
    /// scan has to stop at the end of the text when there is no brace rather
    /// than slicing the rest of the file into one body. That body would then be
    /// attributed the wrong name and could hide (or invent) an inversion, which
    /// is the one failure this whole test exists to prevent. The crate's own
    /// sources contain no such token, so the branch is driven with one here.
    #[test]
    fn a_fn_without_a_body_is_not_a_call_site() {
        assert!(function_bodies("fn f").is_empty());
        assert!(
            function_bodies("fn declaration();").is_empty(),
            "a body-less declaration is not a site either"
        );
    }

    /// A nested block comment is one comment, not the outer two.
    ///
    /// Rust allows `/* /* */ */`, and the scanner has to skip the whole thing:
    /// stopping at the first `*/` would leave the tail of an inner comment
    /// looking like code, where a lock name could be read as a call site. The
    /// depth counter is what prevents that, and no comment in this crate is
    /// nested, so the input is crafted.
    #[test]
    fn a_nested_block_comment_is_blanked_whole() {
        let source = "a /* b /* c */ d */ e";
        let blanked = blank_comments_and_literals(source);

        assert_eq!(
            blanked.len(),
            source.len(),
            "blanking keeps offsets aligned"
        );
        assert!(
            !blanked.contains("/*") && !blanked.contains("*/"),
            "the whole nested comment must be gone, got {blanked:?}"
        );
        assert!(
            blanked.starts_with("a ") && blanked.ends_with(" e"),
            "only the comment may be blanked, got {blanked:?}"
        );
    }

    #[tokio::test]
    async fn the_fake_broker_progresses_while_the_callers_runtime_is_blocked() {
        let broker = FakeNats::start().await;
        let address = broker.url().strip_prefix("nats://").unwrap().to_string();
        let client = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let stream = std::net::TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("INFO "));
            reader.get_mut().write_all(b"PING\r\n").unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "PONG\r\n");
        });
        // Deliberately block this current-thread runtime. A real broker is an
        // independent service; its INFO/PONG must not need this thread to poll.
        client
            .join()
            .expect("the broker runs independently of its caller");
    }

    /// Read one CRLF-terminated line from a raw socket (with a deadline).
    async fn read_line(stream: &mut tokio::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut byte = [0_u8; 1];
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let read = tokio::time::timeout(remaining, stream.read(&mut byte))
                .await
                .expect("read deadline")
                .expect("read");
            if read == 0 || byte[0] == b'\n' {
                break;
            }
            bytes.push(byte[0]);
        }
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// A wait scoped to a reconnect must not be answered by the connection that
    /// was dropped.
    ///
    /// This is the property `remote_peer::runtime_tests` relies on after a
    /// supervisor reconnect: the old connection's `SUB` row outlives the client
    /// that opened it (its socket is reaped asynchronously), so a wait that asked
    /// "is this pattern subscribed anywhere" could return on the dead lane, let
    /// the test's one-shot publish go to a connection nobody reads, and fail
    /// 15 s later as "the event never arrived" (the 2026-12-11 Linux red). The
    /// epoch taken while the old connection is still the newest one is what makes
    /// the newer wait name the recovered connection.
    #[tokio::test]
    async fn a_subscription_on_an_older_connection_never_satisfies_a_newer_wait() {
        let nats = FakeNats::start().await;
        let pattern = "p.epoch.evt.>";

        let first = nats_connect(&nats).await;
        // Bound, not discarded: a dropped `Subscriber` sends `UNSUB`, which would
        // delete the very row this test needs to keep.
        let _first_lane = first.subscribe(pattern.to_string()).await.unwrap();
        // `subscribe` enqueues the `SUB`; the flush is what puts it on the wire,
        // and without it the fixture's table stays empty until some later command
        // happens to flush the buffer.
        first.flush().await.unwrap();
        nats.wait_for_sub(pattern, std::time::Duration::from_secs(5))
            .await;
        let epoch = nats.connection_epoch();

        // The old row is exactly what an unscoped wait answers on, and exactly
        // what a scoped one must ignore until a newer connection registers.
        assert!(
            nats.sub_on_connection_after(pattern, 0).is_some(),
            "the old connection's subscription must still be in the table, or this \
             test is not exercising the window it describes"
        );
        assert_eq!(
            nats.sub_on_connection_after(pattern, epoch),
            None,
            "the dropped connection's subscription answered a wait scoped past it"
        );

        // The recovered connection, and only it, satisfies the scoped wait.
        let second = nats_connect(&nats).await;
        let _second_lane = second.subscribe(pattern.to_string()).await.unwrap();
        second.flush().await.unwrap();
        nats.wait_for_sub_on_connection_after(pattern, epoch, std::time::Duration::from_secs(5))
            .await;
        drop(first);
        drop(second);
    }

    #[tokio::test]
    async fn fake_nats_tolerates_malformed_frames() {
        let nats = FakeNats::start().await;
        let addr = nats.url().trim_start_matches("nats://").to_string();
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        // The INFO handshake arrives first; PING gets a PONG.
        assert!(read_line(&mut raw).await.starts_with("INFO"));
        raw.write_all(b"PING\r\n").await.unwrap();
        assert_eq!(read_line(&mut raw).await, "PONG\r");

        // Malformed control lines are skipped, not fatal.
        raw.write_all(b"SUB\r\n").await.unwrap(); // missing args
        raw.write_all(b"SUB only-subject\r\n").await.unwrap(); // missing sid
        raw.write_all(b"UNSUB\r\n").await.unwrap(); // no sid
        raw.write_all(b"HELLO there\r\n").await.unwrap(); // unknown verb
        raw.write_all(b"PUB\r\n").await.unwrap(); // malformed publish
        raw.write_all(b"PING\r\n").await.unwrap();
        assert_eq!(read_line(&mut raw).await, "PONG\r");
        drop(raw);

        // A payload truncated mid-body drops the connection.
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        assert!(read_line(&mut raw).await.starts_with("INFO"));
        raw.write_all(b"PUB s 5\r\nab").await.unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);
    }

    #[tokio::test]
    async fn fake_nats_drops_a_connection_with_a_truncated_payload() {
        let nats = FakeNats::start().await;
        let addr = nats.url().trim_start_matches("nats://").to_string();
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        assert!(read_line(&mut raw).await.starts_with("INFO"));
        // Declare 5 payload bytes but send only 2, then half-close: the payload
        // read fails and the server must drop the connection.
        raw.write_all(b"PUB s 5\r\nab").await.unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);
        // Wait until the server removes the half-read connection, making the
        // payload-read break under test deterministic.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if nats.state.lock().unwrap().conns.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "truncated-payload connection never dropped"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn fake_nats_drops_a_connection_missing_its_trailing_crlf() {
        let nats = FakeNats::start().await;
        let addr = nats.url().trim_start_matches("nats://").to_string();
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        assert!(read_line(&mut raw).await.starts_with("INFO"));
        // Send a complete payload but omit the trailing CRLF, then half-close:
        // the server must drop the connection instead of hanging.
        raw.write_all(b"PUB s 2\r\nok").await.unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);
        // Wait until the server removes the half-read connection (the trailing
        // CRLF read fails), making the break under test deterministic.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if nats.state.lock().unwrap().conns.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing-CRLF connection never dropped"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn fake_nats_delivers_a_queue_group_to_one_member_only() {
        let nats = FakeNats::start().await;
        let first = nats_connect(&nats).await;
        let second = nats_connect(&nats).await;
        use futures::StreamExt;
        let mut sub_a = first
            .queue_subscribe("q.subject".to_string(), "workers".to_string())
            .await
            .unwrap();
        let mut sub_b = second
            .queue_subscribe("q.subject".to_string(), "workers".to_string())
            .await
            .unwrap();
        // Both subscriptions must be live before the publish, or the dedup
        // branch under test never runs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let members = nats
                .state
                .lock()
                .unwrap()
                .conns
                .values()
                .flat_map(|conn| conn.subs.iter())
                .filter(|sub| sub.pattern == "q.subject")
                .count();
            if members == 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "both queue subscriptions never registered"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Both members share one (pattern, queue) group: each publish lands on
        // exactly one of them, never both.
        for _ in 0..2 {
            nats.inject("q.subject", None, b"x".to_vec());
        }
        let got_a = tokio::time::timeout(std::time::Duration::from_millis(200), sub_a.next())
            .await
            .ok()
            .flatten()
            .is_some();
        let got_b = tokio::time::timeout(std::time::Duration::from_millis(200), sub_b.next())
            .await
            .ok()
            .flatten()
            .is_some();
        assert!(got_a || got_b, "the group must receive the publish");
        assert_ne!(got_a, got_b, "only one group member may receive it");
    }

    #[tokio::test]
    #[should_panic(expected = "timed out waiting for a publish")]
    async fn await_publish_times_out_when_nothing_matches() {
        let nats = FakeNats::start().await;
        let mut tap = nats.tap();
        await_publish(
            &mut tap,
            "never.published",
            std::time::Duration::from_millis(30),
        )
        .await;
    }

    /// The matching variant must fail loudly too. It is the helper that decides
    /// whether a heartbeat or an offline notice was observed, so a typo in its
    /// predicate has to end the test rather than let it time out silently and
    /// pass on a stale value.
    #[tokio::test]
    #[should_panic(expected = "timed out waiting for a matching publish")]
    async fn await_publish_matching_times_out_when_no_publish_matches() {
        let nats = FakeNats::start().await;
        let mut tap = nats.tap();
        nats.inject("presence", None, b"{\"online\":true}".to_vec());
        // The subject matches but the predicate never does: the publish is
        // drained and the wait still has to end.
        await_publish_matching(
            &mut tap,
            "presence",
            std::time::Duration::from_millis(30),
            |published| published.json()["online"] == serde_json::json!(false),
        )
        .await;
    }

    /// The record answers for a packet the tap dropped, which is why the catalog
    /// waits use it: the tap is a 256-slot ring and the catalog publisher is
    /// change-driven, so a reader that stops for a moment never sees the packet
    /// again. Both halves are asserted — the tap really does lose it, and the
    /// record still has it.
    #[tokio::test]
    async fn the_publish_record_keeps_a_packet_the_tap_ring_dropped() {
        let nats = FakeNats::start().await;
        // The reader is attached first and then does not read, which is the
        // shape under test: a publisher that keeps sending to an observer that
        // is not running. The ring overflows behind it.
        let mut tap = nats.tap();
        for index in 0..300 {
            nats.inject("p.x.presence", None, format!("{index}").into_bytes());
        }
        let dropped = tap.recv().await;
        assert!(
            matches!(
                dropped,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
            ),
            "the tap must be the lossy view this helper exists to replace"
        );
        let first = nats
            .await_publish(
                "p.x.presence",
                |published| published.payload == b"0".to_vec(),
                || false,
                std::time::Duration::from_secs(1),
            )
            .await;
        assert_eq!(first.payload, b"0".to_vec());
    }

    /// A wait is answered by the packet that *says* what was asked for, never by
    /// "the next packet on this subject".
    ///
    /// This is the shape that failed the window lane on Windows (run
    /// 43502377622): the catalog lane publishes one packet per change, so a
    /// repeated packet — the same change detected twice, a restarted loop's
    /// resync, a second publisher generation — sits on the subject and describes
    /// the state *before* the change the test is waiting for. The tap-based wait
    /// takes it and reads `removed: []` where a removal was awaited; the wait
    /// below is keyed by the removal and skips it.
    #[tokio::test]
    async fn await_publish_answers_the_waited_state_not_the_next_packet() {
        let nats = FakeNats::start().await;
        let mut tap = nats.tap();
        nats.inject(
            "p.x.state.sessions",
            None,
            br#"{"full":false,"rows":[{"sessionId":"born"}],"removed":[]}"#.to_vec(),
        );
        nats.inject(
            "p.x.state.sessions",
            None,
            br#"{"full":false,"rows":[],"removed":["born"]}"#.to_vec(),
        );

        // The tap-based wait answers with the next packet on the subject,
        // whatever it says: here, the state before the removal.
        let next = await_publish(
            &mut tap,
            "p.x.state.sessions",
            std::time::Duration::from_secs(1),
        )
        .await;
        assert_eq!(
            next.json()["removed"],
            serde_json::json!([]),
            "the tap hands back the next packet, not the answer to the question"
        );

        // Keyed by the answer instead: the removal, with the stale packet
        // skipped rather than taken.
        let removed = nats
            .await_publish(
                "p.x.state.sessions",
                |published| {
                    published.json()["removed"]
                        .as_array()
                        .is_some_and(|removed| removed.iter().any(|id| id == "born"))
                },
                || false,
                std::time::Duration::from_secs(1),
            )
            .await;
        assert_eq!(removed.json()["removed"], serde_json::json!(["born"]));
    }

    /// A wait that never sees its packet names what the subject *did* publish,
    /// so the failure reads as "the lane said something else" instead of a bare
    /// timeout.
    #[tokio::test]
    #[should_panic(expected = "the newest packet on that subject was")]
    async fn await_publish_names_the_packet_that_did_arrive() {
        let nats = FakeNats::start().await;
        nats.inject(
            "p.x.state.sessions",
            None,
            br#"{"full":false,"removed":[]}"#.to_vec(),
        );
        nats.await_publish(
            "p.x.state.sessions",
            |published| published.json()["removed"] == serde_json::json!(["gone"]),
            || false,
            std::time::Duration::from_millis(30),
        )
        .await;
    }

    /// A producer that dies before publishing is named as such, rather than
    /// waited out: this is the arm that keeps the helper from hiding a real
    /// failure behind a budget.
    #[tokio::test]
    #[should_panic(expected = "the publisher exited before publishing")]
    async fn the_publish_record_names_a_producer_that_died_first() {
        let nats = FakeNats::start().await;
        nats.await_publish(
            "p.x.state.sessions",
            |_| true,
            || true,
            std::time::Duration::from_secs(5),
        )
        .await;
    }

    /// `wait_until` is the fixture every "surface appears eventually" assertion
    /// rests on: if the condition never holds it must panic with its message
    /// rather than return and let the following assertion read a half-built
    /// state.
    #[tokio::test]
    #[should_panic(expected = "the surface never appeared")]
    async fn wait_until_panics_when_the_condition_never_holds() {
        wait_until(
            "the surface never appeared",
            std::time::Duration::from_millis(30),
            || false,
        )
        .await;
    }

    /// A non-object session entry is skipped instead of aborting the fixture:
    /// `set_session_entries` exists to make one session's history wire-valid,
    /// and a test that hands it a mixed list still wants the entries it could
    /// shape to be usable.
    #[tokio::test]
    async fn set_session_entries_shape_skips_non_object_entries() {
        let agent = ensure_mock_agent();
        let session = unique("sess-mixed-entries");
        agent.set_session_entries(
            &session,
            serde_json::json!({"entries": [{"role": "user"}, "not an object", 7]}),
        );
        let entries = agent.state.lock().unwrap().session_entries.clone();
        let shaped = entries.get(&session).expect("entry list stored");
        let shaped = shaped["entries"].as_array().expect("entries array");
        assert_eq!(shaped.len(), 3, "the list is kept as given: {shaped:?}");
        assert_eq!(shaped[0]["kind"], serde_json::json!("user"));
        assert_eq!(shaped[1], serde_json::json!("not an object"));
    }

    /// The mock's default answers are a contract, not filler: a healthy mock
    /// Agent has to satisfy the same readiness handshake as a real one, or
    /// every test that reaches the login/readiness path would fail against the
    /// double rather than against the code under test.
    #[test]
    fn the_mock_defaults_satisfy_the_agent_readiness_handshake() {
        let mut state = MockAgentState::default();
        let info = default_answer(
            &future_rpc::proto::RpcCommand {
                r#type: "get_agent_info".to_string(),
                ..Default::default()
            },
            &mut state,
        );
        assert!(info.0, "the readiness probe must succeed: {info:?}");
        let data: serde_json::Value = serde_json::from_str(&info.1).expect("JSON payload");
        assert_eq!(data["version"], crate::build_info::VERSION);
        assert_eq!(data["agentInstanceId"], "mock-agent");
        assert_eq!(data["skillsCount"], 0);

        let sandbox = default_answer(
            &future_rpc::proto::RpcCommand {
                r#type: "probe_sandbox".to_string(),
                ..Default::default()
            },
            &mut state,
        );
        assert!(sandbox.0, "an unsupported sandbox is not a failure");
        let data: serde_json::Value = serde_json::from_str(&sandbox.1).expect("JSON payload");
        // The mock must never claim a sandbox its own host does not have: the
        // desktop's approval tier follows this answer.
        assert_eq!(
            data["available"],
            serde_json::json!(cfg!(target_os = "macos"))
        );
        assert!(
            data["code"].as_str().is_some_and(|code| !code.is_empty()),
            "a probe reports a machine-readable reason: {data}"
        );
    }

    #[tokio::test]
    async fn assert_no_publish_fails_when_one_arrives() {
        let nats = FakeNats::start().await;
        let mut tap = nats.tap();
        nats.inject("some.subject", None, Vec::new());
        let result = tokio::spawn(async move {
            assert_no_publish(&mut tap, "some.subject", std::time::Duration::from_secs(1)).await;
        })
        .await
        .expect_err("a matching publish must fail the assertion");
        assert!(result.is_panic());
    }

    #[tokio::test]
    async fn mock_platform_handles_broken_requests() {
        // Install the crypto provider here rather than inheriting it from
        // whichever test happened to run first: without it, `Client::build`
        // panics and this test would pass or fail on test scheduling alone.
        crate::install_rustls_provider();
        let platform = MockPlatform::start().await;
        let addr = platform.url().trim_start_matches("http://").to_string();

        // Connect and close without sending anything.
        let raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        drop(raw);

        // Invalid UTF-8 in the request line fails the read outright.
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        raw.write_all(b"\xff\xfe\r\n").await.unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);

        // A request line without a path.
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        raw.write_all(b"GARBAGE\r\n\r\n").await.unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);

        // Headers that never terminate.
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        raw.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n")
            .await
            .unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);

        // A body shorter than Content-Length.
        let mut raw = tokio::net::TcpStream::connect(&addr).await.unwrap();
        raw.write_all(b"POST /x HTTP/1.1\r\nContent-Length: 100\r\n\r\nshort")
            .await
            .unwrap();
        raw.shutdown().await.unwrap();
        drop(raw);

        // An unscripted path → 404; an unusual scripted status maps its name.
        platform.push("/redirect", 302, serde_json::json!({}));
        let client = future_agent::http::client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = client
            .get(format!("{}/redirect", platform.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 302);
        let response = client
            .get(format!("{}/nowhere", platform.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 404);
    }

    /// The mock's backward page is selected the way the Agent selects it: the
    /// newest `limit` *user* entries ending at the cursor, with everything after
    /// the oldest of them. A harness that ignored the limit would fill the byte
    /// budget instead and overstate every lean page it measured.
    #[test]
    fn paginate_backward_takes_the_newest_user_exchanges_up_to_the_limit() {
        let entries = json!({ "entries": [
            {"id": "u1", "role": "user", "blocks": []},
            {"id": "a1", "role": "assistant", "blocks": []},
            {"id": "u2", "role": "user", "blocks": []},
            {"id": "a2", "role": "assistant", "blocks": []},
            {"id": "u3", "role": "user", "blocks": []},
            {"id": "a3", "role": "assistant", "blocks": []},
        ] });

        // Two exchanges from the newest page: it starts at the second user row.
        let page = paginate_backward(entries.clone(), Some(6), Some(2));
        assert_eq!(
            page["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["u2", "a2", "u3", "a3"],
            "the page starts at the second newest user row"
        );
        assert_eq!(page["hasMore"], json!(true));
        assert_eq!(page["nextOffset"], json!(2));

        // The whole history in one exchange: nothing more to scroll back to.
        let first = paginate_backward(entries.clone(), Some(6), Some(1));
        assert_eq!(first["nextOffset"], json!(4));
        let start_of_history = paginate_backward(entries, Some(2), Some(5));
        assert_eq!(start_of_history["hasMore"], json!(false));
        assert_eq!(start_of_history["nextOffset"], json!(0));

        // No cursor is the whole list: the first paint asks without `before`.
        let whole = paginate_backward(json!({ "entries": [] }), None, Some(3));
        assert_eq!(whole["entries"], json!([]));
    }

    // ── install_fake_state: the fixture the Tauri shell rows wait on ────────

    /// The install is a *live* bridge, not a stub that merely makes
    /// `state.is_some()` true, and `remote::start` — the call whose result the
    /// auto-connect pass matches on — is driveable from it.
    ///
    /// Outcome driven here: the **deferred** arm (`Ok(status)` with a phase
    /// other than `Ready`). In an isolated HOME there is no persisted pairing
    /// and no sign-in, so `establish` cannot mint an invitation and
    /// `remote::start` reports `Failed`/`account_authorization` instead of
    /// `Err`.
    #[tokio::test]
    async fn install_fake_state_installs_a_live_bridge_and_drives_the_deferred_arm() {
        let _home = HomeGuard::new("remote-install-fake-state");
        init_store();
        assert!(crate::remote::SUPERVISOR.state.lock().unwrap().is_empty());

        let installed = install_fake_state("shell-deferred").await;
        {
            let guard = crate::remote::SUPERVISOR.state.lock().unwrap();
            let state = guard.as_ref().expect("the fake bridge is installed");
            assert!(
                state.pair_id.starts_with("shell-deferred-"),
                "pair id must be unique per install, got {}",
                state.pair_id
            );
        }
        // A connected client, live tasks and no terminal health error: the
        // shell rows sit behind a *running* bridge, so the fixture has to be one.
        assert!(matches!(
            crate::remote::status().phase,
            crate::remote::RemotePhase::Ready
        ));

        let outcome = crate::remote::start(crate::remote::RemoteStartInput {}).await;
        match outcome {
            // The auto-connect pass's deferred arm.
            Ok(status) => {
                assert!(
                    !matches!(status.phase, crate::remote::RemotePhase::Ready),
                    "arm driven was Ready, not deferred: {status:?}"
                );
                assert_eq!(
                    status.reason,
                    Some(crate::remote::RemoteFailureReason::AccountAuthorization),
                    "arm driven was {status:?}"
                );
            }
            Err(error) => panic!("expected the deferred arm, got the failed arm: {error}"),
        }

        drop(installed);
        assert!(
            crate::remote::SUPERVISOR.state.lock().unwrap().is_empty(),
            "the guard must clear the bridge it installed"
        );
        assert!(!crate::remote::SUPERVISOR
            .start_requested
            .load(std::sync::atomic::Ordering::Acquire));
    }

    /// The second arm reachable without starting a real bridge: a persisted
    /// pairing whose stored NKey cannot be read fails *before* any HTTP or NATS
    /// call, and the error carries no category — so `remote::start` returns
    /// `Err`, which is exactly the arm the pass's `Err(error) => eprintln!`
    /// branch matches. (The `Ready` arm is the remaining one; it needs a full
    /// successful start — mock platform, broker and a real web listener — which
    /// is the route this fixture deliberately does not provide.)
    #[tokio::test]
    async fn install_fake_state_drives_the_failed_arm() {
        let _home = HomeGuard::new("remote-install-fake-state-failed");
        init_store();
        let mut creds = pairing_creds("pair_shell_failed");
        creds.nkey_seed = "this-is-not-a-seed".to_string();
        crate::remote::pairing::save_creds(&creds).expect("persist unusable pairing");

        let installed = install_fake_state("shell-failed").await;
        let outcome = crate::remote::start(crate::remote::RemoteStartInput {}).await;
        assert!(
            outcome.is_err(),
            "a local, uncategorized fault must reach the failed arm, got {outcome:?}"
        );
        drop(installed);
        assert!(crate::remote::SUPERVISOR.state.lock().unwrap().is_empty());
    }

    /// The restore must happen while a test unwinds, not only on the happy
    /// path: this is the destructive-leak shape (`FLAKES.md` item 27) the guard
    /// exists to rule out.
    #[test]
    fn install_fake_state_restores_when_the_test_panics() {
        let _home = HomeGuard::new("remote-install-fake-state-panic");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            runtime.block_on(async {
                let _installed = install_fake_state("shell-panic").await;
                assert!(crate::remote::SUPERVISOR.state.lock().unwrap().is_some());
                panic!("intentional: the guard must restore while unwinding");
            })
        }));

        assert!(outcome.is_err(), "the closure above panics by construction");
        assert!(
            crate::remote::SUPERVISOR.state.lock().unwrap().is_empty(),
            "a panicking test leaked the bridge into every later test"
        );
    }

    /// The F7 rule, asserted where it failed: a machine-wide teardown outside a
    /// fixture is **refused**, not performed.
    ///
    /// Measured mechanism (`coverage/flaky/rust/f7-host/probe3-run-4.log`): a
    /// dispatch test with no fixture drove `add_device` on an empty pairing book,
    /// which is `re_pair` → `unpair` → `stop_with`. That bumped the access epoch
    /// and cleared `start_requested` *under `remote::control::tests::serving::
    /// a_client_role_change_runs_against_the_paired_machine`'s in-flight `start`*,
    /// whose answer became the empty `Stopped` status — 4 full-suite runs in 10,
    /// reported against a test that had done nothing wrong.
    ///
    /// Falsification: delete the `assert_supervised` call from `remote::unpair`
    /// and this test stops panicking (it asserts a refusal, and a performed
    /// teardown is not one).
    #[tokio::test]
    #[should_panic(expected = "outside the fixture that owns it")]
    async fn a_machine_wide_teardown_outside_a_fixture_is_refused() {
        crate::remote::unpair().await.ok();
    }

    /// The other half of the rule: a fixture owns the machine, and *another*
    /// test body still may not tear it down.
    ///
    /// This is the F7 shape without the 7-minute suite: `HomeGuard` holds the
    /// machine here, and a thread named the way the libtest harness names a test
    /// (its path) asks whether it may stop it. Asserted through
    /// [`fixture_scope_clause`] rather than by provoking the panic, because the
    /// panic is what `a_machine_wide_teardown_outside_a_fixture_is_refused`
    /// already covers and a second panic would only re-test the wrapper.
    ///
    /// Falsification: make [`is_a_test_body`] return `false` — the dispatch is
    /// then indistinguishable from a worker and this assertion fails.
    #[test]
    fn a_teardown_from_another_test_body_is_refused_even_while_a_fixture_runs() {
        let _home = crate::auth_store::test_support::HomeGuard::new("clause-two");
        assert_eq!(
            fixture_scope_clause(),
            None,
            "the owner may stop its machine"
        );
        let clause = std::thread::Builder::new()
            .name("remote::control::tests::serving::the_other_test".into())
            .spawn(fixture_scope_clause)
            .expect("spawn the other test body")
            .join()
            .expect("the other test body panicked");
        assert_eq!(
            clause,
            Some("the calling test body is not the one that owns the supervisor")
        );
    }

    /// …and a thread the code spawned is not a test body, which is what lets the
    /// shutdown sequence's own cleanup worker stop the machine it belongs to.
    #[test]
    fn a_worker_thread_is_not_a_test_body() {
        assert!(!is_a_test_body(None));
        assert!(!is_a_test_body(Some("desktop-stop")));
        assert!(!is_a_test_body(Some("tokio-rt-worker")));
        assert!(is_a_test_body(Some(
            "remote::control::tests::serving::a_client_role_change"
        )));
    }
}
