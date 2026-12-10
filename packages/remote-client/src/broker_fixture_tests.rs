//! A real desktop on a real (in-process) broker, for this crate's tests.
//!
//! The file name follows the lane's convention for test-only code (`*_tests.rs`,
//! which the coverage report excludes): none of it ships, and counting it toward
//! the shipping lines would penalise the harness the lane needs. The module is
//! still `broker_fixture` at every call site.
//!
//! The phone half of Remote only runs against a host that answers: the handshake,
//! the sealed command lane, the pushed lanes and the transfer pulls are all
//! protocol the desktop drives. `FutureOS`'s own host end
//! (`future_remote_server::secure::Transport`) is that host, so this fixture
//! reuses it rather than mocking the wire — what a client test asserts is what
//! the shipping desktop protocol does.
//!
//! Three things the per-test fixtures used to repeat are here once:
//!
//! * a [`Fixture`] — broker, invitation, one answering desktop, and the phone
//!   credentials that redeem it;
//! * [`Desktop::push`] — a *sealed* push on any lane, which is how the event
//!   stream, presence ticks, catalogue updates and transfer chunks are delivered
//!   in production;
//! * [`BrokerHost`] — the application services a [`crate::Client`] needs, backed
//!   by a book and pointed at that broker, so the runtime's own connect path runs
//!   instead of a stub of it.
use crate::credentials::{PeerBook, PeerCreds, PeerIdentity, PeerRecord};
use crate::host::{Claimed, ClientHost, Refreshed};
use crate::runtime::{Client, Emitter, PeerEvent};
use crate::session::ConnectionOptions;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use future_remote_server::fake_broker::FakeBroker;
use future_remote_server::secure::{HandshakeHost, PairingIdentity, Transport};
use future_remote_server::PairingCreds;
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex as StdMutex,
};
use std::time::Duration;

pub(crate) const PAIR: &str = "pair_1";
pub(crate) const DESKTOP: &str = "desktop_fixture";
pub(crate) const DEVICE: &str = "device_1";

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// What the host side of a handshake needs: somewhere to record the binding and
/// the presence it seals into the confirmation.
struct FixtureHost;
impl HandshakeHost for FixtureHost {
    fn save_binding(&self, _creds: &PairingCreds) -> Result<(), future_remote_server::Error> {
        Ok(())
    }
    fn presence(&self, pair_id: &str, bridge: &str) -> Value {
        json!({
            "pairId": pair_id,
            "bridgeInstanceId": bridge,
            "online": true,
            "control": "active",
            "agentAvailable": true,
            "devices": [{ "pairId": pair_id, "online": true, "control": "active" }],
        })
    }
}

/// One command's answer, as the label a test records it under.
type Labelled = (String, Option<String>, Option<String>);

/// The host's own side of the link: what a test publishes *to* the phone.
pub(crate) struct Desktop {
    pub nats: async_nats::Client,
    pub transport: Arc<Transport>,
    pub pair_id: String,
    /// Every sealed command the desktop was handed, in arrival order, so a test
    /// can assert what the client actually sent.
    pub commands: StdMutex<Vec<(String, Value)>>,
    /// The bytes this host will serve for `(transfer, index)`, and what a phone
    /// uploaded under the same key. Two maps rather than one so an upload and a
    /// download of the same id cannot overwrite each other's evidence.
    pub served: StdMutex<HashMap<(String, u64), Vec<u8>>>,
    pub uploaded: StdMutex<HashMap<(String, u64), Vec<u8>>>,
    /// When set, a pull is answered with a refusal instead of bytes: the host
    /// declining to serve, which is what a transfer's release path exists for.
    pub pull_refusal: StdMutex<Option<String>>,
    /// When set, an *upload* chunk is answered with a refusal instead of being
    /// stored: the host declining the write (a full disk, a transfer it already
    /// released). The bytes are dropped rather than kept, so a test that asserts
    /// on what arrived cannot be fooled by a chunk the host refused.
    pub chunk_refusal: StdMutex<Option<String>>,
    /// An upload chunk index the host accepts and then never answers.
    ///
    /// A host that is busy (or a relay that is dying) is not a host that
    /// refused: the chunk reached *something* and no answer is coming back, so
    /// the caller waits out its budget. That is the state a transport failure —
    /// and the failure bookkeeping behind it — exists for.
    pub stall_chunk: StdMutex<Option<u64>>,
    /// Command types this host accepts and then never answers.
    ///
    /// A host that is busy is not a host that is gone: the command is served by
    /// the *connection*, and only the answer is missing. That is the state a
    /// request deadline exists for, and the one a fixture that always replies
    /// cannot produce.
    pub silent: StdMutex<Vec<String>>,
    /// Answers carried as a negotiated binary frame instead of a JSON document.
    ///
    /// This client declares `read_binary_v1` on every connection it opens
    /// (`session::declared_features`), so a host with a page to send puts the
    /// chunk's bytes *behind* the reply's header rather than base64 inside it.
    /// The rest of this fixture answers JSON, which is the legacy carrier; a
    /// hook here is what makes the negotiated one exist in a test at all.
    pub frames: StdMutex<Option<FrameAnswer>>,
}

/// A command answered as `(header, body)`, or `None` to fall through to JSON.
pub(crate) type FrameAnswer = Box<dyn Fn(&Value) -> Option<(Value, Vec<u8>)> + Send + Sync>;

impl Desktop {
    /// Answer commands with a binary frame rather than a JSON document.
    ///
    /// The frame is built exactly the way the host builds one
    /// (`commands::encode_page_frame` is the shipping shape): a complete reply
    /// envelope as the header, the carried bytes after it.
    pub fn serve_frames(
        &self,
        answer: impl Fn(&Value) -> Option<(Value, Vec<u8>)> + Send + Sync + 'static,
    ) {
        *self.frames.lock().unwrap() = Some(Box::new(answer));
    }

    /// Publish `payload` on `subject`, sealed for this pairing.
    ///
    /// This is the production push path (`Transport::seal` is what the bridge's
    /// publisher calls), so a client that reads it is reading what a phone reads.
    pub async fn push(&self, subject: &str, payload: &Value) {
        let bytes = serde_json::to_vec(payload).expect("a pushed payload encodes");
        self.push_bytes(subject, &bytes).await;
    }

    pub async fn push_bytes(&self, subject: &str, bytes: &[u8]) {
        let sealed = self
            .transport
            .seal(subject, bytes)
            .expect("the channel seals a push")
            .expect("an activated transport has a key to seal with");
        let _ = self.nats.publish(subject.to_string(), sealed.into()).await;
    }

    /// One `xfer.down` chunk, the way the host serves a file: published *before*
    /// the pull's acknowledgement, so a client that joins them by inbox gets it.
    pub async fn chunk(&self, transfer_id: &str, index: u64, bytes: &[u8]) {
        let subject = format!("p.{}.xfer.down.{transfer_id}.chunk.{index}", self.pair_id);
        self.push_bytes(&subject, bytes).await;
    }

    /// The bytes this host will answer a pull for.
    pub fn serve_chunk(&self, transfer_id: &str, index: u64, bytes: &[u8]) {
        self.served
            .lock()
            .unwrap()
            .insert((transfer_id.to_string(), index), bytes.to_vec());
    }

    pub fn served_chunk(&self, transfer_id: &str, index: u64) -> Vec<u8> {
        self.served
            .lock()
            .unwrap()
            .get(&(transfer_id.to_string(), index))
            .cloned()
            .unwrap_or_default()
    }

    /// What the phone wrote to this host, per `(transfer, index)`.
    pub fn sent_chunk(&self, transfer_id: &str, index: u64) -> Option<Vec<u8>> {
        self.uploaded
            .lock()
            .unwrap()
            .get(&(transfer_id.to_string(), index))
            .cloned()
    }

    /// The command subjects this desktop answered, for asserting on the wire.
    pub fn commands(&self) -> Vec<(String, Value)> {
        self.commands.lock().unwrap().clone()
    }
}

pub(crate) struct Fixture {
    pub broker: FakeBroker,
    pub desktop: Arc<Desktop>,
    /// The phone's stored pairing: what a `Client` loads to connect.
    pub phone: PeerCreds,
    /// The host's pinned key for this phone, so a reconnect proves it.
    pub pairing: PairingCreds,
}

impl Fixture {
    /// A desktop that acknowledges every command with `{"served": true}`.
    pub(crate) async fn start() -> Self {
        Self::with_handler(|_, _, _| None).await
    }

    /// A desktop whose answers a test decides.
    pub(crate) async fn with_handler<F>(handler: F) -> Self
    where
        F: Fn(&Desktop, &str, &Value) -> Option<Value> + Send + Sync + 'static,
    {
        let broker = FakeBroker::start().await;
        let desktop_identity = PairingIdentity::new(now_secs() + 600).expect("an invitation");
        let server = PairingCreds {
            handshake_version: 2,
            secure: Some(desktop_identity.clone()),
            pair_id: PAIR.to_string(),
            desktop_id: DESKTOP.to_string(),
            nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
            user_jwt: "fixture.jwt".to_string(),
            nats_url: broker.url().to_string(),
            nats_ws_url: "ws://127.0.0.1:1".to_string(),
            jwt_expires_at: now_secs() + 3600,
            control_url: None,
        };
        let transport = Arc::new(Transport::new(&server, Arc::new(FixtureHost)));
        let nats = async_nats::connect(broker.url())
            .await
            .expect("the desktop connects to the fixture broker");
        let desktop = Arc::new(Desktop {
            nats: nats.clone(),
            transport: transport.clone(),
            pair_id: PAIR.to_string(),
            commands: StdMutex::new(Vec::new()),
            served: StdMutex::new(HashMap::new()),
            uploaded: StdMutex::new(HashMap::new()),
            pull_refusal: StdMutex::new(None),
            chunk_refusal: StdMutex::new(None),
            stall_chunk: StdMutex::new(None),
            silent: StdMutex::new(Vec::new()),
            frames: StdMutex::new(None),
        });

        let mut lane = nats
            .subscribe(format!("p.{PAIR}.cmd.>"))
            .await
            .expect("the lane subscribes");
        // The transfer pulls and upload chunks are a lane of their own: the host
        // routes them by transfer id, not through the session-keyed command lane.
        let mut transfers = nats
            .subscribe(format!("p.{PAIR}.xfer.up.>"))
            .await
            .expect("the transfer lane subscribes");
        broker
            .wait_for_sub(&format!("p.{PAIR}.cmd.>"), Duration::from_secs(5))
            .await;
        broker
            .wait_for_sub(&format!("p.{PAIR}.xfer.up.>"), Duration::from_secs(5))
            .await;

        let answering = transport.clone();
        let host = Arc::new(handler);
        let recorded = desktop.clone();
        // The file lanes, served the way the host serves them: a pull publishes
        // the chunk on `xfer.down` and *then* acknowledges, and an upload chunk is
        // stored by index.
        {
            let sealing = transport.clone();
            let file = desktop.clone();
            let socket = nats.clone();
            tokio::spawn(async move {
                while let Some(message) = transfers.next().await {
                    let subject = message.subject.to_string();
                    let Ok((plain, reply)) = sealing.open(&subject, &message.payload) else {
                        continue;
                    };
                    let parts: Vec<&str> = subject.split('.').collect();
                    let (Some(direction), Some(transfer), Some(index)) =
                        (parts.get(5), parts.get(4), parts.get(6))
                    else {
                        continue;
                    };
                    let Ok(index) = index.parse::<u64>() else {
                        continue;
                    };
                    let mut failure = None;
                    if *direction == "pull" {
                        if let Some(reason) = file.pull_refusal.lock().unwrap().clone() {
                            failure = Some(reason);
                        }
                    }
                    if failure.is_none() && *direction == "chunk" {
                        if let Some(reason) = file.chunk_refusal.lock().unwrap().clone() {
                            failure = Some(reason);
                        }
                    }
                    if failure.is_none() && *direction == "pull" {
                        // The host publishes the chunk *before* it acknowledges the
                        // pull — and publishes nothing at all when it has no such
                        // chunk, which is the state a pull timeout exists for.
                        if file
                            .served
                            .lock()
                            .unwrap()
                            .contains_key(&((*transfer).to_string(), index))
                        {
                            file.chunk(transfer, index, &file.served_chunk(transfer, index))
                                .await;
                        }
                    } else if failure.is_none() && *direction == "chunk" {
                        file.uploaded
                            .lock()
                            .unwrap()
                            .insert(((*transfer).to_string(), index), plain);
                    }
                    file.commands
                        .lock()
                        .unwrap()
                        .push((subject.clone(), json!({ "lane": "transfer" })));
                    // A chunk this host is told to hold: it is recorded (the test
                    // waits on that) and then nothing leaves, which is a caller
                    // that must wait out its budget.
                    if *direction == "chunk"
                        && file.stall_chunk.lock().unwrap().as_ref() == Some(&index)
                    {
                        continue;
                    }
                    let body = match failure {
                        Some(reason) => json!({ "success": false, "error": reason }),
                        None => json!({ "success": true, "data": {} }),
                    };
                    let _ = index;
                    if let Some(reply_to) = message.reply.clone() {
                        if let Ok(sealed) = reply.seal(&serde_json::to_vec(&body).expect("encodes"))
                        {
                            let _ = socket.publish(reply_to, sealed.into()).await;
                        }
                    }
                }
            });
        }
        tokio::spawn(async move {
            while let Some(message) = lane.next().await {
                let payload = message.payload.to_vec();
                let subject = message.subject.to_string();
                let reply_to = message.reply.clone();
                if payload.first().copied() == Some(b'{') {
                    let body = match answering.handshake(&payload, "bridge_fixture") {
                        Ok(data) => json!({ "success": true, "data": data }),
                        Err(error) => json!({ "success": false, "error": error.to_string() }),
                    };
                    if let Some(reply_to) = reply_to {
                        let bytes = serde_json::to_vec(&body).expect("the handshake reply encodes");
                        let _ = nats.publish(reply_to, bytes.into()).await;
                    }
                    continue;
                }
                let Ok((plain, reply)) = answering.open(&subject, &payload) else {
                    continue;
                };
                let command: Value = serde_json::from_slice(&plain).unwrap_or(Value::Null);
                recorded
                    .commands
                    .lock()
                    .unwrap()
                    .push((subject.clone(), command.clone()));
                // `secure_ready` is what commits the candidate channel on the host
                // side; until it arrives the sealed lane is not live for anything
                // else, which is why it is answered with a plain acknowledgement.
                if command["type"] == "secure_ready" {
                    let _ = answering.activate(&reply);
                }
                // A host this fixture was told to leave unanswered: the command
                // reached it (it is recorded above) and no reply leaves.
                if recorded
                    .silent
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|silent| command["type"].as_str() == Some(silent.as_str()))
                {
                    continue;
                }
                // A page this host sends on the carrier the client negotiated:
                // the reply's header is JSON, the chunk's bytes follow it
                // outside the document. Built the way `commands::encode_page_frame`
                // builds one, so the reader is handed what production hands it.
                let frame = recorded
                    .frames
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|answer| answer(&command));
                if let Some((header, body)) = frame {
                    let document = json!({
                        "type": "response",
                        "success": true,
                        "data": header,
                        "error": Value::Null,
                    });
                    let encoded = serde_json::to_vec(&document).expect("the header encodes");
                    let frame = future_remote_protocol::json::encode_binary_frame(&encoded, &body)
                        .expect("the frame fits the reply bound");
                    let payload =
                        future_remote_server::reply::encode_binary_reply_payload_with_gzip(
                            frame, false,
                        );
                    if let Some(reply_to) = reply_to {
                        if let Ok(sealed) = reply.seal(&payload) {
                            let _ = nats.publish(reply_to, sealed.into()).await;
                        }
                    }
                    continue;
                }
                let served = host(&recorded, &subject, &command)
                    .unwrap_or_else(|| json!({ "served": true }));
                let body = json!({ "success": true, "data": served });
                if let Some(reply_to) = reply_to {
                    if let Ok(sealed) = reply.seal(&serde_json::to_vec(&body).expect("encodes")) {
                        let _ = nats.publish(reply_to, sealed.into()).await;
                    }
                }
            }
        });

        let (private, public) =
            future_remote_crypto::generate_identity().expect("a device identity");
        let phone = PeerCreds {
            pair_id: PAIR.to_string(),
            desktop_id: DESKTOP.to_string(),
            device_id: DEVICE.to_string(),
            nkey_seed: nkeys::KeyPair::new_user().seed().expect("a user seed"),
            user_jwt: "fixture.jwt".to_string(),
            refresh_token: "fixture.refresh".to_string(),
            nats_url: broker.url().to_string(),
            nats_ws_url: "ws://127.0.0.1:1".to_string(),
            jwt_expires_at: now_secs() + 3600,
            token_url: "http://127.0.0.1:1/client/v1/remote/auth/token".to_string(),
            secure: Some(PeerIdentity {
                private_key: URL_SAFE_NO_PAD.encode(private),
                public_key: URL_SAFE_NO_PAD.encode(public),
                peer_public_key: Some(desktop_identity.public_key.clone()),
                secret: desktop_identity.secret.clone(),
            }),
        };
        Self {
            broker,
            desktop,
            phone,
            pairing: server,
        }
    }

    /// A client whose book already holds this pairing, so `connect` runs the
    /// production path instead of a claim.
    pub(crate) fn client(&self) -> (Client, Arc<BrokerHost>) {
        let host = BrokerHost::new(self.phone.clone());
        (Client::new(host.clone()), host)
    }

    pub(crate) fn options() -> ConnectionOptions {
        ConnectionOptions::new("Fixture Phone", "computer").for_loopback_fixture()
    }
}

/// The application services a [`Client`] needs, backed by one pairing.
pub(crate) struct BrokerHost {
    pub book: StdMutex<PeerBook>,
    pub updates: AtomicUsize,
    pub clears: AtomicUsize,
    pub removes: AtomicUsize,
    pub revokes: AtomicUsize,
    pub refreshes: AtomicUsize,
    pub labels: StdMutex<Vec<Labelled>>,
    /// The grant a refresh answers with, so a renewal test can watch it land.
    pub refreshed: StdMutex<Option<Refreshed>>,
    /// A refresh answer a test chose instead of the ordinary renewal — a grant
    /// that arrives already lapsed, say. Persisted rather than taken, because
    /// "the platform keeps answering the same way" is what such a test is about.
    pub refreshed_answer: StdMutex<Option<Refreshed>>,
    /// What a claim answers, and how many upserts reached the store.
    pub claimed: StdMutex<Option<Claimed>>,
    pub upserted: AtomicUsize,
    /// A store that refuses the rotated grant: the retry rung's subject.
    pub refuse_updates: std::sync::atomic::AtomicBool,
    /// A store that cannot write the rotated grant at all. Separate from
    /// [`Self::refuse_updates`] because the two are different answers: `false`
    /// is "another writer got there first" (the ordinary `Ok(_)` arm), and an
    /// `Err` is a disk that could not be written — the arm that has to defer and
    /// keep serving the old grant.
    pub fail_updates: std::sync::atomic::AtomicBool,
    /// A platform that cannot answer a mint. `None` is a platform that works,
    /// which is every test that is not about the failure arm.
    pub refresh_error: StdMutex<Option<String>>,
    /// Where a refresh says the relay is. The book's own address is not used:
    /// a fresh pairing refreshes *before* anything is stored.
    pub nats_url: StdMutex<String>,
    /// A store that cannot be read at all, and how many reads were asked for.
    ///
    /// A locked or half-written credential file answers `Err` from `load`, and
    /// the offline renewal pass is the one caller whose whole input is that
    /// read: it has no grant to renew and nothing to compute from. The counter
    /// is what tells "it looked and could not read" from "it never looked".
    pub fail_load: std::sync::atomic::AtomicBool,
    pub load_attempts: AtomicUsize,
}

impl BrokerHost {
    pub(crate) fn new(creds: PeerCreds) -> Arc<Self> {
        let creds_url = creds.nats_url.clone();
        Arc::new(Self {
            book: StdMutex::new(PeerBook {
                peers: vec![PeerRecord {
                    creds,
                    label: Default::default(),
                }],
            }),
            updates: AtomicUsize::new(0),
            clears: AtomicUsize::new(0),
            removes: AtomicUsize::new(0),
            revokes: AtomicUsize::new(0),
            refreshes: AtomicUsize::new(0),
            labels: StdMutex::new(Vec::new()),
            refreshed: StdMutex::new(None),
            refreshed_answer: StdMutex::new(None),
            claimed: StdMutex::new(None),
            upserted: AtomicUsize::new(0),
            refuse_updates: std::sync::atomic::AtomicBool::new(false),
            fail_updates: std::sync::atomic::AtomicBool::new(false),
            refresh_error: StdMutex::new(None),
            nats_url: StdMutex::new(creds_url),
            fail_load: std::sync::atomic::AtomicBool::new(false),
            load_attempts: AtomicUsize::new(0),
        })
    }

    /// One host's stored credential, wherever it sits in the book.
    pub(crate) fn creds_of(&self, desktop_id: &str) -> Option<PeerCreds> {
        self.book
            .lock()
            .unwrap()
            .peers
            .iter()
            .find(|record| record.creds.desktop_id == desktop_id)
            .map(|record| record.creds.clone())
    }
}

impl ClientHost for BrokerHost {
    fn device_id(&self) -> Result<String, crate::Error> {
        Ok(DEVICE.into())
    }
    fn connection_options(&self) -> ConnectionOptions {
        Fixture::options()
    }
    fn command_id(&self) -> String {
        "cmd_fixture".into()
    }
    fn load(&self) -> Result<PeerBook, crate::Error> {
        self.load_attempts.fetch_add(1, Ordering::SeqCst);
        if self.fail_load.load(Ordering::SeqCst) {
            return Err(crate::Error::Message(
                "the fixture store cannot be read".into(),
            ));
        }
        Ok(self.book.lock().unwrap().clone())
    }
    fn upsert(&self, creds: PeerCreds) -> Result<(), crate::Error> {
        self.upserted.fetch_add(1, Ordering::SeqCst);
        self.book.lock().unwrap().peers.push(PeerRecord {
            creds,
            label: Default::default(),
        });
        Ok(())
    }
    fn update_credentials(
        &self,
        expected: &PeerCreds,
        fresh: &Refreshed,
    ) -> Result<bool, crate::Error> {
        self.updates.fetch_add(1, Ordering::SeqCst);
        *self.refreshed.lock().unwrap() = Some(fresh.clone());
        if self.fail_updates.load(Ordering::SeqCst) {
            return Err(crate::Error::Message(
                "the fixture store cannot be written".into(),
            ));
        }
        if self.refuse_updates.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let mut book = self.book.lock().unwrap();
        let Some(record) = book
            .peers
            .iter_mut()
            .find(|record| record.creds.pair_id == expected.pair_id)
        else {
            return Ok(false);
        };
        record.creds.user_jwt = fresh.user_jwt.clone();
        record.creds.jwt_expires_at = fresh.jwt_expires_at;
        Ok(true)
    }
    fn clear_secret(&self, expected: &PeerCreds) -> Result<bool, crate::Error> {
        self.clears.fetch_add(1, Ordering::SeqCst);
        let mut book = self.book.lock().unwrap();
        let Some(record) = book
            .peers
            .iter_mut()
            .find(|record| record.creds.pair_id == expected.pair_id)
        else {
            return Ok(false);
        };
        Ok(record
            .creds
            .secure
            .as_mut()
            .map(|secure| secure.secret.take())
            .is_some())
    }
    fn remove(&self, expected: &PeerCreds) -> Result<bool, crate::Error> {
        self.removes.fetch_add(1, Ordering::SeqCst);
        let mut book = self.book.lock().unwrap();
        let before = book.peers.len();
        book.peers.retain(|r| r.creds.pair_id != expected.pair_id);
        Ok(book.peers.len() != before)
    }
    fn set_label(
        &self,
        desktop_id: &str,
        name: Option<&str>,
        icon: Option<&str>,
    ) -> Result<(), crate::Error> {
        self.labels.lock().unwrap().push((
            desktop_id.to_string(),
            name.map(str::to_string),
            icon.map(str::to_string),
        ));
        let mut book = self.book.lock().unwrap();
        if let Some(record) = book
            .peers
            .iter_mut()
            .find(|r| r.creds.desktop_id == desktop_id)
        {
            record.label.name = name.map(str::to_string);
            record.label.icon = icon.map(str::to_string);
        }
        Ok(())
    }
    fn claim<'a>(
        &'a self,
        _: &'a future_remote_protocol::invitation::Invitation,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Claimed, crate::Error>> {
        async move {
            self.claimed
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| crate::Error::Message("the fixture host is already paired".into()))
        }
        .boxed()
    }
    fn refresh<'a>(&'a self, _: &'a PeerCreds) -> BoxFuture<'a, Result<Refreshed, crate::Error>> {
        async move {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            if let Some(error) = self.refresh_error.lock().unwrap().clone() {
                return Err(crate::Error::RemoteTransport(error));
            }
            if let Some(answer) = self.refreshed_answer.lock().unwrap().clone() {
                return Ok(answer);
            }
            Ok(Refreshed {
                user_jwt: "renewed-token-fixture".into(),
                nats_url: self.nats_url.lock().unwrap().clone(),
                nats_ws_url: "ws://127.0.0.1:1".into(),
                jwt_expires_at: now_secs() + 3600,
            })
        }
        .boxed()
    }
    fn revoke<'a>(&'a self, _: &'a PeerCreds) -> BoxFuture<'a, Result<(), crate::Error>> {
        async move {
            self.revokes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        .boxed()
    }
    fn spawn(&self, future: BoxFuture<'static, ()>) {
        tokio::spawn(future);
    }
}

/// An emitter that keeps what it is given, for asserting on delivered pushes.
pub(crate) fn recorder() -> (Emitter, Arc<StdMutex<Vec<PeerEvent>>>) {
    let seen: Arc<StdMutex<Vec<PeerEvent>>> = Arc::new(StdMutex::new(Vec::new()));
    let sink = seen.clone();
    let emitter: Emitter = Arc::new(move |event: PeerEvent| {
        sink.lock().unwrap().push(event);
    });
    (emitter, seen)
}

/// Wait for a recorded event matching `want`, or fail with what did arrive.
pub(crate) async fn wait_for(
    seen: &Arc<StdMutex<Vec<PeerEvent>>>,
    want: impl Fn(&PeerEvent) -> bool,
    budget: Duration,
) -> PeerEvent {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if let Some(event) = seen
            .lock()
            .unwrap()
            .iter()
            .find(|event| want(event))
            .cloned()
        {
            return event;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no matching event within {budget:?}; saw {:?}",
            seen.lock()
                .unwrap()
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A connected client with a recording emitter: the shape most runtime tests
/// start from.
pub(crate) async fn connected(fixture: &Fixture) -> Connect {
    let (client, host) = fixture.client();
    let (emitter, seen) = recorder();
    let summary = tokio::time::timeout(
        Duration::from_secs(20),
        client.connect_with_emitter(DESKTOP, Some(emitter)),
    )
    .await
    .expect("the connect answers rather than hanging")
    .expect("the fixture host serves the phone");
    // The stream is installed before `connect` returns, but the subscription is
    // the host's to see: a push published in the same tick would otherwise race
    // the SUB and be lost, which would make every assertion below flaky.
    fixture
        .broker
        .wait_for_sub(&format!("p.{PAIR}.evt.>"), Duration::from_secs(5))
        .await;
    fixture
        .broker
        .wait_for_sub(&format!("p.{PAIR}.state.>"), Duration::from_secs(5))
        .await;
    Connect {
        client,
        host,
        seen,
        summary,
    }
}

pub(crate) struct Connect {
    pub client: Client,
    pub host: Arc<BrokerHost>,
    pub seen: Arc<StdMutex<Vec<PeerEvent>>>,
    pub summary: crate::PeerSummary,
}

/// A self-hosted relay whose pairing token URL is plaintext connects over
/// plaintext; a platform pairing (https) still demands TLS, and says so.
#[tokio::test]
async fn a_plaintext_token_url_connects_without_tls_and_an_https_one_requires_it() {
    let fixture = Fixture::start().await;
    let plain = crate::session::connect(
        &fixture.phone,
        &ConnectionOptions::new("Fixture Phone", "computer"),
    )
    .await
    .map(|_| ());
    assert!(
        plain.is_ok(),
        "a plaintext pairing's token URL is what permits an unencrypted relay: {plain:?}"
    );

    let mut tls = fixture.phone.clone();
    tls.token_url = "https://127.0.0.1:1/client/v1/remote/auth/token".to_string();
    let refused =
        crate::session::connect(&tls, &ConnectionOptions::new("Fixture Phone", "computer"))
            .await
            .map(|_| ());
    assert!(
        refused.is_err(),
        "the same plaintext relay is refused once the pairing demands TLS"
    );

    fixture.broker.shutdown();
}
