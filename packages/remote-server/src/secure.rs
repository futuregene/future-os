//! Remote v2 endpoint state. Broker ACLs are not an authentication boundary.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use future_remote_crypto::{Channel, Handshake, Pattern};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingIdentity {
    pub private_key: String,
    pub public_key: String,
    pub peer_public_key: Option<String>,
    pub secret: Option<String>,
    pub expires_at: i64,
}
impl std::fmt::Debug for PairingIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingIdentity")
            .field("paired", &self.peer_public_key.is_some())
            .finish_non_exhaustive()
    }
}
impl PairingIdentity {
    pub fn new(expires_at: i64) -> Result<Self, crate::Error> {
        let (private, public) = future_remote_crypto::generate_identity().map_err(error)?;
        let mut secret = [0; 32];
        rand::rngs::OsRng.fill_bytes(&mut secret);
        Ok(Self {
            private_key: URL_SAFE_NO_PAD.encode(private.as_slice()),
            public_key: URL_SAFE_NO_PAD.encode(public),
            peer_public_key: None,
            secret: Some(URL_SAFE_NO_PAD.encode(secret)),
            expires_at,
        })
    }
}
fn error(_: impl std::fmt::Display) -> crate::Error {
    crate::Error::Message("remote_secure_channel_invalid".into())
}

/// Wire error for a refused handshake, kept byte-stable for clients: every one
/// of them branches on `success: false`, not on this string.
pub use future_remote_protocol::handshake::REFUSED;

/// A refusal that carries *why*. The reply still says `success: false` with
/// [`REFUSED`] as its prefix, and the reason rides along after it for the
/// desktop's log and the phone's console. Without it a QR the bridge can no
/// longer authenticate (`invitation`, `peer`, a PSK mismatch) is
/// indistinguishable from a network fault, which is exactly how a pairing that
/// could never succeed used to present: no code, no log, on either side.
fn refused(reason: &str) -> crate::Error {
    crate::Error::Message(format!("{REFUSED} ({reason})"))
}

/// The stage name a confirmation refused for size reports itself under.
///
/// A stage refusal (`open_undecryptable`, `peer_mismatch`) can only say *which*
/// stage failed — the cause is a property of the exchange. A confirmation
/// refused for size is different: the cause is a property of this machine's
/// data, and the stage name hides the one fact an operator needs. Measured
/// 2026-11-02: a directory that outgrew the client's inflate ceiling failed as
/// `refused (confirmation)` on both ends, naming neither the payload nor its
/// size, while the machine that produced it could not be connected to at all.
const PRESENCE_TOO_LARGE: &str = "handshake_presence_too_large";

/// Turn a failed confirmation into the error the reply carries.
///
/// Everything else keeps the byte-stable `refused (confirmation)` form; only the
/// size refusal passes through with its own words.
fn confirmation_refusal(error: crate::Error) -> crate::Error {
    match error {
        crate::Error::Message(message) if message.starts_with(PRESENCE_TOO_LARGE) => {
            crate::Error::Message(message)
        }
        _ => refused("confirmation"),
    }
}
fn decode(value: &str) -> Result<Vec<u8>, crate::Error> {
    if value.len() > 12_000 {
        return Err(error("length"));
    }
    URL_SAFE_NO_PAD.decode(value).map_err(error)
}
fn key(value: &str) -> Result<[u8; 32], crate::Error> {
    decode(value)?.try_into().map_err(|_| error("key"))
}

type SharedChannel = Arc<Mutex<Channel>>;
struct Pending {
    noise: Handshake,
    created: Instant,
}
struct Candidate {
    channel: SharedChannel,
    created: Instant,
}
struct Server {
    candidates: Vec<Candidate>,
    creds: crate::PairingCreds,
    pending: HashMap<String, Pending>,
    current: Option<SharedChannel>,
    host: Arc<dyn HandshakeHost>,
}
#[derive(Clone, Default)]
pub struct Transport {
    server: Option<Arc<Mutex<Server>>>,
    /// When this transport's channel last became the serving one (`activate`).
    ///
    /// Read by the catalogue first-packet measurement: a push cannot be read by
    /// the client before this moment, so "how long until the phone could have
    /// the directory" is measured from here, not from when the payload was
    /// built. Reset by [`Transport::clear`] together with the key it describes,
    /// because the next key's first packet is a different wait.
    activated_at: Arc<Mutex<Option<Instant>>>,
    #[cfg(any(test, feature = "test-support"))]
    legacy_fixture: bool,
}
impl Transport {
    pub fn new(creds: &crate::PairingCreds, host: Arc<dyn HandshakeHost>) -> Self {
        Self {
            server: (creds.handshake_version == 2 && creds.secure.is_some()).then(|| {
                Arc::new(Mutex::new(Server {
                    creds: creds.clone(),
                    pending: HashMap::new(),
                    candidates: Vec::new(),
                    current: None,
                    host,
                }))
            }),
            activated_at: Arc::new(Mutex::new(None)),
            #[cfg(any(test, feature = "test-support"))]
            legacy_fixture: creds.handshake_version == 1,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn legacy_fixture() -> Self {
        Self {
            server: None,
            activated_at: Arc::new(Mutex::new(Some(Instant::now()))),
            legacy_fixture: true,
        }
    }
    /// When this channel became the serving one, if it ever was.
    ///
    /// The moment a client can first read anything this bridge pushes. `None`
    /// while the channel is still unbuilt or has been cleared, which is exactly
    /// the state in which a push is dropped instead of delivered.
    pub fn activated_at(&self) -> Option<Instant> {
        *self.activated_at.lock().unwrap()
    }
    pub fn enabled(&self) -> bool {
        self.server.is_some()
    }
    /// The invitation this bridge is still waiting for, if it is still waiting.
    ///
    /// `None` once a peer has pinned its key (the code is spent) and for a
    /// transport that serves no invitation at all. The server keeps the creds it
    /// was built from, so this is the invitation's own identity — the one the QR
    /// code on screen can prove — not the upgraded identity a completed pairing
    /// leaves behind.
    ///
    /// It exists for recovery: a rebuild that re-reads the pairing book would
    /// otherwise bring back the *paired* identity and leave the pending one served
    /// by nobody, so a code the desktop handed out would stop pairing the moment an
    /// automatic reconnect ran.
    pub fn pending_invitation(&self) -> Option<crate::PairingCreds> {
        let server = self.server.as_ref()?;
        let server = server.lock().unwrap();
        let identity = server.creds.secure.as_ref()?;
        identity
            .peer_public_key
            .is_none()
            .then(|| server.creds.clone())
    }
    pub fn clear(&self) {
        if let Some(server) = &self.server {
            let mut server = server.lock().unwrap();
            server.current = None;
            server.pending.clear();
            server.candidates.clear();
        }
        *self.activated_at.lock().unwrap() = None;
    }
    pub fn seal(&self, context: &str, bytes: &[u8]) -> Result<Option<Vec<u8>>, crate::Error> {
        #[cfg(any(test, feature = "test-support"))]
        if self.legacy_fixture {
            return Ok(Some(bytes.to_vec()));
        }
        let Some(server) = &self.server else {
            return Ok(None);
        };
        let channel = server.lock().unwrap().current.clone();
        channel
            .map(|c| c.lock().unwrap().seal(context, bytes).map_err(error))
            .transpose()
    }
    pub fn open(&self, subject: &str, bytes: &[u8]) -> Result<(Vec<u8>, Reply), crate::Error> {
        #[cfg(any(test, feature = "test-support"))]
        if self.legacy_fixture {
            return Ok((
                bytes.to_vec(),
                Reply {
                    channel: None,
                    context: String::new(),
                },
            ));
        }
        let server = self.server.as_ref().ok_or_else(|| error("disabled"))?;
        let channels = {
            let mut server = server.lock().unwrap();
            server
                .candidates
                .retain(|c| c.created.elapsed() < Duration::from_secs(30));
            server
                .current
                .iter()
                .cloned()
                .chain(server.candidates.iter().map(|c| c.channel.clone()))
                .collect::<Vec<_>>()
        };
        for channel in channels {
            let opened = channel.lock().unwrap().open(subject, bytes);
            if let Ok(plaintext) = opened {
                let context = future_remote_crypto::reply_context(subject, bytes).map_err(error)?;
                return Ok((
                    plaintext,
                    Reply {
                        channel: Some(channel),
                        context,
                    },
                ));
            }
        }
        Err(error("unauthenticated"))
    }
    pub fn is_active(&self, reply: &Reply) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.legacy_fixture {
            return true;
        }
        let Some(server) = &self.server else {
            return false;
        };
        let server = server.lock().unwrap();
        server
            .current
            .as_ref()
            .zip(reply.channel.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }
    /// Commit only after the phone has subscribed and flushed its replacement
    /// socket. Failed readiness must leave the previous channel serving.
    pub fn activate(&self, reply: &Reply) -> Result<(), crate::Error> {
        let channel = reply.channel.as_ref().ok_or_else(|| error("channel"))?;
        let mut server = self
            .server
            .as_ref()
            .ok_or_else(|| error("server"))?
            .lock()
            .unwrap();
        if server
            .current
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, channel))
        {
            return Ok(());
        }
        let index = server
            .candidates
            .iter()
            .position(|c| {
                Arc::ptr_eq(&c.channel, channel) && c.created.elapsed() < Duration::from_secs(30)
            })
            .ok_or_else(|| error("candidate"))?;
        let candidate = server.candidates.remove(index);
        server.current = Some(candidate.channel);
        drop(server);
        *self.activated_at.lock().unwrap() = Some(Instant::now());
        Ok(())
    }
    /// Raw handshake messages are bounded and cannot invoke any business API.
    /// An untrusted candidate never replaces the current authenticated channel.
    pub fn handshake(&self, payload: &[u8], bridge: &str) -> Result<Value, crate::Error> {
        if payload.len() > 16_384 {
            return Err(refused("oversized"));
        }
        let request: HandshakeRequest =
            serde_json::from_slice(payload).map_err(|_| refused("malformed"))?;
        let mut server = self
            .server
            .as_ref()
            .ok_or_else(|| refused("disabled"))?
            .lock()
            .unwrap();
        server
            .pending
            .retain(|_, p| p.created.elapsed() < Duration::from_secs(30));
        server
            .candidates
            .retain(|c| c.created.elapsed() < Duration::from_secs(30));
        let identity = server
            .creds
            .secure
            .as_ref()
            .ok_or_else(|| refused("identity"))?
            .clone();
        let prologue =
            future_remote_crypto::prologue(&server.creds.pair_id, &server.creds.desktop_id)
                .map_err(|_| refused("prologue"))?;
        let input = decode(&request.message).map_err(|_| refused("message"))?;
        match request.kind.as_str() {
            "secure_open" => {
                if server.pending.len() + server.candidates.len() >= 16 {
                    return Err(refused("busy"));
                }
                let pairing = request.pairing;
                let psk = if pairing {
                    if identity.peer_public_key.is_some() {
                        // The phone is re-offering a `pairing=true` opening for a
                        // pair that already pinned a key. Only a fresh invitation
                        // can pair again.
                        return Err(refused("invitation_already_used"));
                    }
                    if unix_timestamp() >= identity.expires_at.max(0) as u64 {
                        return Err(refused("invitation_expired"));
                    }
                    Some(
                        key(identity
                            .secret
                            .as_deref()
                            .ok_or_else(|| refused("secret"))?)
                        .map_err(|_| refused("secret"))?,
                    )
                } else {
                    None
                };
                if !pairing && identity.peer_public_key.is_none() {
                    return Err(refused("peer_unknown"));
                }
                let mut noise = Handshake::new(
                    if pairing {
                        Pattern::Pair
                    } else {
                        Pattern::Reconnect
                    },
                    false,
                    &key(&identity.private_key).map_err(|_| refused("private_key"))?,
                    None,
                    psk.as_ref(),
                    &prologue,
                )
                .map_err(|_| refused("pattern"))?;
                if !noise
                    .read(&input)
                    .map_err(|_| refused("open_undecryptable"))?
                    .is_empty()
                {
                    return Err(refused("open_payload"));
                }
                if !pairing
                    && noise.remote_public_key().map_err(|_| refused("peer"))?
                        != key(identity
                            .peer_public_key
                            .as_deref()
                            .ok_or_else(|| refused("peer_unknown"))?)
                        .map_err(|_| refused("peer"))?
                {
                    // The peer proved a key other than the one this pair pinned.
                    return Err(refused("peer_mismatch"));
                }
                let response = noise.write(b"").map_err(|_| refused("open_response"))?;
                if pairing {
                    let mut token = [0; 16];
                    rand::rngs::OsRng.fill_bytes(&mut token);
                    let id = URL_SAFE_NO_PAD.encode(token);
                    server.pending.insert(
                        id.clone(),
                        Pending {
                            noise,
                            created: Instant::now(),
                        },
                    );
                    Ok(json!({ "message": URL_SAFE_NO_PAD.encode(response), "id": id }))
                } else {
                    let channel = Arc::new(Mutex::new(
                        noise.finish().map_err(|_| refused("open_finish"))?,
                    ));
                    let confirmation = confirmation(
                        &server.creds.pair_id,
                        bridge,
                        &channel,
                        server.host.as_ref(),
                    )
                    .map_err(confirmation_refusal)?;
                    server.candidates.push(Candidate {
                        channel,
                        created: Instant::now(),
                    });
                    Ok(
                        json!({ "message": URL_SAFE_NO_PAD.encode(response), "confirmation": confirmation }),
                    )
                }
            }
            "secure_finish" => {
                let mut pending = server
                    .pending
                    .remove(&request.id)
                    .ok_or_else(|| refused("challenge_expired"))?;
                if identity.peer_public_key.is_some() {
                    return Err(refused("invitation_already_used"));
                }
                if unix_timestamp() >= identity.expires_at.max(0) as u64 {
                    return Err(refused("invitation_expired"));
                }
                if !pending
                    .noise
                    .read(&input)
                    .map_err(|_| refused("finish_undecryptable"))?
                    .is_empty()
                {
                    return Err(refused("finish_payload"));
                }
                let peer = URL_SAFE_NO_PAD.encode(
                    pending
                        .noise
                        .remote_public_key()
                        .map_err(|_| refused("peer"))?,
                );
                let channel = Arc::new(Mutex::new(
                    pending.noise.finish().map_err(|_| refused("finish"))?,
                ));
                let mut creds = server.creds.clone();
                let identity = creds.secure.as_mut().ok_or_else(|| refused("identity"))?;
                identity.peer_public_key = Some(peer);
                identity.secret = None;
                // Persist binding before accepting any command. A lost response
                // can recover through IK using the phone's already stored key.
                server
                    .host
                    .save_binding(&creds)
                    .map_err(|_| refused("save_creds"))?;
                let confirmation =
                    confirmation(&creds.pair_id, bridge, &channel, server.host.as_ref())
                        .map_err(confirmation_refusal)?;
                server.creds = creds;
                server.pending.clear();
                server.candidates.push(Candidate {
                    channel,
                    created: Instant::now(),
                });
                Ok(json!({ "confirmation": confirmation }))
            }
            other => Err(refused(if other.is_empty() {
                "missing_type"
            } else {
                "unknown_type"
            })),
        }
    }
}
use future_remote_protocol::handshake::HandshakeRequest;
fn confirmation(
    pair_id: &str,
    bridge: &str,
    channel: &SharedChannel,
    host: &dyn HandshakeHost,
) -> Result<String, crate::Error> {
    let presence = host.presence(pair_id, bridge);
    let counts = (
        presence
            .get("sessions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        presence
            .get("workspaces")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
    );
    // The endpoint that owns the host services names what this process serves;
    // the protocol crate only seals the envelope. Reading it here (rather than
    // from a constant) is what lets `terminal_v1` be advertised by the hosts that
    // actually installed the terminal registry.
    let features = crate::commands::advertised_features(crate::services::terminal_available());
    let body =
        future_remote_protocol::handshake::confirmation(pair_id, bridge, &features, presence);
    let payload = serde_json::to_vec(&body).map_err(error)?;
    let payload = within_client_ceiling(payload, counts)?;
    Ok(URL_SAFE_NO_PAD.encode(
        channel
            .lock()
            .unwrap()
            .seal("handshake-confirm", &payload)
            .map_err(error)?,
    ))
}

/// Refuse a presence larger than either end will inflate, and say so.
///
/// The confirmation travels as one sealed record, and both ends bound an
/// inflated JSON body at [`future_remote_crypto::MAX_PLAINTEXT`] (the clients
/// reject a gzip footer claiming more, `remote_json_gzip_too_large`). So a
/// machine whose directory grows past that ceiling can never complete a
/// handshake — the failure has to be raised here, naming the payload and its
/// size, instead of surfacing as an anonymous "confirmation" refusal while the
/// phone only shows "the desktop refused the handshake".
fn within_client_ceiling(
    payload: Vec<u8>,
    (sessions, workspaces): (usize, usize),
) -> Result<Vec<u8>, crate::Error> {
    let ceiling = future_remote_crypto::MAX_PLAINTEXT;
    if payload.len() <= ceiling {
        return Ok(payload);
    }
    Err(crate::Error::Message(format!(
        "{PRESENCE_TOO_LARGE}: the presence payload is {} bytes ({sessions} sessions, \
         {workspaces} workspaces), past the {ceiling}-byte ceiling a client will inflate; \
         the directory must stop travelling inside the handshake reply",
        payload.len()
    )))
}

#[derive(Clone)]
pub struct Reply {
    channel: Option<SharedChannel>,
    context: String,
}
impl Reply {
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, crate::Error> {
        #[cfg(any(test, feature = "test-support"))]
        if self.channel.is_none() {
            return Ok(plaintext.to_vec());
        }
        self.channel
            .as_ref()
            .ok_or_else(|| error("channel"))?
            .lock()
            .unwrap()
            .seal(&self.context, plaintext)
            .map_err(error)
    }
}
tokio::task_local! { pub static REPLY: Reply; }

/// What one pushed JSON payload cost, in the three sizes a reader cares about.
///
/// They are separate because they answer different questions: `plain_bytes` is
/// what the host built, `compressed_bytes` is what gzip made of it, and
/// `wire_bytes` is what the relay actually carried (the sealed record — the
/// compressed body plus the AEAD header and tag). Reporting only one of them is
/// how "the catalogue costs 600 KB" and "the catalogue costs 120 KB" both end up
/// in a report about the same packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pushed {
    /// Whether the endpoint took it. `false` is the pre-handshake drop that a
    /// change-driven publisher retries on its next tick.
    pub delivered: bool,
    pub plain_bytes: usize,
    pub compressed_bytes: usize,
    pub wire_bytes: usize,
}

/// Publish a JSON push, compressed when compression actually shrinks it.
///
/// Every reader of a push already decodes through a decoder that sniffs the
/// gzip magic (the Rust client's `codec::decode_reply`, the phone's
/// `decodeRemoteJson`), so a compressed packet needs no negotiation and no
/// declared capability. That matters most for the catalogue lanes: a machine
/// with a few hundred conversations publishes a few hundred kilobytes of JSON
/// whenever its directory changes structure, and gzip takes that to about a
/// tenth of it.
///
/// Binary transfer chunks deliberately stay on [`publish`]: already-compressed
/// file bytes would only cost CPU.
///
/// The returned sizes are measured here rather than by the caller, because the
/// compression happens here: a caller that compressed first would report the
/// same number twice.
pub async fn publish_json(
    client: &async_nats::Client,
    transport: &Transport,
    subject: String,
    bytes: Vec<u8>,
) -> Result<Pushed, crate::Error> {
    let sealed = seal_json(transport, &subject, bytes)?;
    publish_sealed(client, subject, sealed).await
}

/// A JSON push that has been compressed and sealed, waiting for the endpoint.
///
/// [`publish_json`] is the two halves back to back. They are separable because
/// sealing is the moment a packet becomes something a connection can decrypt —
/// and the only moment at which a change-driven publisher can still decide not
/// to send it. The catalogue lane uses that to drop a packet whose rows were
/// read under a declaration the connection has since replaced.
pub struct SealedJson {
    /// `None` is the pre-handshake drop [`Pushed::delivered`] reports: the
    /// secure channel had no key, so there is nothing to hand to the endpoint —
    /// now or later.
    wire: Option<Vec<u8>>,
    plain_bytes: usize,
    compressed_bytes: usize,
}

/// Compress and seal one JSON push. [`publish_sealed`] hands it to the endpoint.
pub fn seal_json(
    transport: &Transport,
    subject: &str,
    bytes: Vec<u8>,
) -> Result<SealedJson, crate::Error> {
    let plain_bytes = bytes.len();
    let compressed = crate::reply::compress_json_from(bytes, crate::reply::PUSH_FLOOR_BYTES);
    let compressed_bytes = compressed.len();
    let wire = transport.seal(subject, &compressed)?;
    Ok(SealedJson {
        wire,
        plain_bytes,
        compressed_bytes,
    })
}

/// Publish what [`seal_json`] sealed, reporting the sizes a reader cares about.
pub async fn publish_sealed(
    client: &async_nats::Client,
    subject: String,
    sealed: SealedJson,
) -> Result<Pushed, crate::Error> {
    let Some(wire) = sealed.wire else {
        return Ok(Pushed {
            delivered: false,
            plain_bytes: sealed.plain_bytes,
            compressed_bytes: sealed.compressed_bytes,
            wire_bytes: 0,
        });
    };
    let wire_bytes = wire.len();
    client
        .publish(subject, wire.into())
        .await
        .map_err(|e| crate::Error::RemoteTransport(e.to_string()))?;
    Ok(Pushed {
        delivered: true,
        plain_bytes: sealed.plain_bytes,
        compressed_bytes: sealed.compressed_bytes,
        wire_bytes,
    })
}

pub async fn publish(
    client: &async_nats::Client,
    transport: &Transport,
    subject: String,
    bytes: Vec<u8>,
) -> Result<bool, crate::Error> {
    Ok(deliver(client, transport, subject, bytes).await?.is_some())
}

/// The one publish path: seal, hand to the endpoint, report the wire size.
///
/// `None` means the payload never left — the secure channel had no key yet, so
/// it was dropped on the floor. [`publish`] and [`publish_json`] differ only in
/// what they do with that answer and with the size.
async fn deliver(
    client: &async_nats::Client,
    transport: &Transport,
    subject: String,
    bytes: Vec<u8>,
) -> Result<Option<usize>, crate::Error> {
    // `seal` yields `None` while the channel has no established key yet: before
    // the client's handshake completes, and again after a credential refresh
    // cleared it. The payload is dropped on the floor. Reporting that instead of
    // a silent `Ok(())` is what lets a *change-driven* publisher retry — a
    // periodic one would never notice, which is exactly how the old catalog
    // self-heal timer hid this.
    let Some(wire) = transport.seal(&subject, &bytes)? else {
        return Ok(None);
    };
    let wire_bytes = wire.len();
    client
        .publish(subject, wire.into())
        .await
        .map_err(|e| crate::Error::RemoteTransport(e.to_string()))?;
    Ok(Some(wire_bytes))
}

/// Services required by an endpoint handshake, supplied by its owning runtime.
/// A binding must be durable before the endpoint accepts any command.
pub trait HandshakeHost: Send + Sync {
    fn save_binding(&self, creds: &crate::PairingCreds) -> Result<(), crate::Error>;
    fn presence(&self, pair_id: &str, bridge_instance_id: &str) -> Value;
}
fn unix_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {

    use super::*;
    fn now_secs() -> i64 {
        unix_timestamp() as i64
    }
    #[derive(Default)]
    struct MemoryHost {
        saved: Mutex<Option<crate::PairingCreds>>,
        fail_save: std::sync::atomic::AtomicBool,
    }
    impl HandshakeHost for MemoryHost {
        fn save_binding(&self, creds: &crate::PairingCreds) -> Result<(), crate::Error> {
            if self.fail_save.load(std::sync::atomic::Ordering::Acquire) {
                return Err(crate::Error::Message("fixture storage unavailable".into()));
            }
            *self.saved.lock().unwrap() = Some(creds.clone());
            Ok(())
        }
        fn presence(&self, pair: &str, bridge: &str) -> Value {
            json!({ "pairId": pair, "bridgeInstanceId": bridge, "online": true })
        }
    }
    fn make_transport(creds: &crate::PairingCreds) -> Transport {
        Transport::new(creds, Arc::new(MemoryHost::default()))
    }
    fn creds() -> crate::PairingCreds {
        crate::PairingCreds {
            handshake_version: 2,
            secure: Some(PairingIdentity::new(now_secs() + 300).unwrap()),
            pair_id: "pair_secure".into(),
            desktop_id: "desktop_secure".into(),
            nkey_seed: "unused".into(),
            user_jwt: "unused".into(),
            nats_url: "unused".into(),
            nats_ws_url: "unused".into(),
            jwt_expires_at: now_secs() + 300,
            control_url: None,
        }
    }
    fn prepare_connection(
        transport: &Transport,
        creds: &crate::PairingCreds,
        private: &[u8],
        pairing: bool,
    ) -> Result<(Channel, Reply), crate::Error> {
        let identity = creds.secure.as_ref().unwrap();
        let public = key(&identity.public_key)?;
        let psk = if pairing {
            Some(key(identity.secret.as_deref().unwrap())?)
        } else {
            None
        };
        let prologue = future_remote_crypto::prologue(&creds.pair_id, &creds.desktop_id).unwrap();
        let mut noise = Handshake::new(
            if pairing {
                Pattern::Pair
            } else {
                Pattern::Reconnect
            },
            true,
            private,
            (!pairing).then_some(public.as_slice()),
            psk.as_ref(),
            &prologue,
        )
        .map_err(error)?;
        let open = json!({ "type": "secure_open", "pairing": pairing, "message": URL_SAFE_NO_PAD.encode(noise.write(b"").map_err(error)?) });
        let mut response =
            transport.handshake(&serde_json::to_vec(&open).unwrap(), "bridge_secure")?;
        noise
            .read(&decode(response["message"].as_str().unwrap())?)
            .map_err(error)?;
        assert_eq!(noise.remote_public_key().unwrap(), public);
        if pairing {
            let finish = json!({ "type": "secure_finish", "id": response["id"], "message": URL_SAFE_NO_PAD.encode(noise.write(b"").map_err(error)?) });
            response =
                transport.handshake(&serde_json::to_vec(&finish).unwrap(), "bridge_secure")?;
        }
        let mut channel = noise.finish().map_err(error)?;
        // Read the confirmation with a plain base64 decode, not the module's
        // `decode()`: that one carries the key guard (12 000 bytes) and it is
        // the confirmation that grows with a machine's catalogue, so reusing it
        // here silently bounded every fixture at 12 KB — no test could stand in
        // for a real directory, which is why the size ceiling went unnoticed.
        let confirmation = URL_SAFE_NO_PAD
            .decode(response["confirmation"].as_str().unwrap())
            .map_err(error)?;
        let confirm: Value = serde_json::from_slice(
            &channel
                .open("handshake-confirm", &confirmation)
                .map_err(error)?,
        )
        .unwrap();
        assert_eq!(confirm["confirmed"], true);
        // The sealed confirmation must advertise exactly what this process
        // serves — not a literal of its own. Two copies of that list is how
        // `terminal_v1` stayed invisible to every paired desktop while the
        // legacy reply kept advertising it.
        let expected = crate::commands::advertised_features(crate::services::terminal_available());
        assert_eq!(
            confirm["features"],
            serde_json::to_value(&expected).unwrap(),
            "the secure handshake must advertise the process's own feature list"
        );
        assert!(confirm["features"]
            .as_array()
            .unwrap()
            .contains(&json!("skills_v1")));
        let wire = channel.seal("ready", b"ready").unwrap();
        let (_, reply) = transport.open("ready", &wire).unwrap();
        Ok((channel, reply))
    }
    fn connect(
        transport: &Transport,
        creds: &crate::PairingCreds,
        private: &[u8],
        pairing: bool,
    ) -> Result<Channel, crate::Error> {
        let (channel, reply) = prepare_connection(transport, creds, private, pairing)?;
        transport.activate(&reply)?;
        Ok(channel)
    }
    /// A refusal must say *why*, and must keep the byte-stable prefix clients
    /// branch on. Distinguishing `invitation_expired` from a PSK mismatch turned
    /// an undiagnosable "pairing just fails" into a log line.
    #[test]
    fn a_refused_handshake_names_the_reason() {
        let creds = creds();
        let transport = make_transport(&creds);
        let refusal = |payload: &str| {
            transport
                .handshake(payload.as_bytes(), "bridge_secure")
                .unwrap_err()
                .to_string()
        };
        // A QR whose PSK is not this identity's: the phone and the desktop hold
        // different invitations.
        assert_eq!(
            refusal(r#"{"type":"secure_open","pairing":true,"message":"AAAA"}"#),
            format!("{REFUSED} (open_undecryptable)")
        );
        assert_eq!(
            refusal(r#"{"type":"nonsense","message":"AAAA"}"#),
            format!("{REFUSED} (unknown_type)")
        );
        assert_eq!(refusal("not json"), format!("{REFUSED} (malformed)"));
        assert_eq!(
            refusal(r#"{"type":"secure_finish","id":"missing","message":"AAAA"}"#),
            format!("{REFUSED} (challenge_expired)")
        );
        // An expired invitation is reported as expired, not as a bad signature.
        let mut expired = creds.clone();
        expired.secure.as_mut().unwrap().expires_at = now_secs() - 1;
        let transport = make_transport(&expired);
        assert_eq!(
            transport
                .handshake(
                    br#"{"type":"secure_open","pairing":true,"message":"AAAA"}"#,
                    "bridge_secure"
                )
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (invitation_expired)")
        );
    }

    /// A transport backed by a `Server` the test built by hand. The refusal
    /// arms below depend on server state (a missing secret, an unreadable
    /// private key, a pinned peer) that `Transport::new` cannot produce, but
    /// which a real persisted credential can carry after an upgrade or a
    /// partial write — so each arm must name its own refusal.
    fn server_with(creds: crate::PairingCreds) -> Transport {
        Transport {
            server: Some(Arc::new(Mutex::new(Server {
                creds,
                pending: HashMap::new(),
                candidates: Vec::new(),
                current: None,
                host: Arc::new(MemoryHost::default()),
            }))),
            legacy_fixture: false,
            activated_at: Arc::new(Mutex::new(None)),
        }
    }

    fn refusal(transport: &Transport, payload: &str) -> String {
        transport
            .handshake(payload.as_bytes(), "bridge_secure")
            .unwrap_err()
            .to_string()
    }

    /// Perform only the `secure_open` leg of a pairing, leaving one pending
    /// challenge on the server so the `secure_finish` arms are reachable.
    fn open_pairing(transport: &Transport, creds: &crate::PairingCreds, private: &[u8]) -> Value {
        let identity = creds.secure.as_ref().unwrap();
        let prologue = future_remote_crypto::prologue(&creds.pair_id, &creds.desktop_id).unwrap();
        let mut noise = Handshake::new(
            Pattern::Pair,
            true,
            private,
            None,
            Some(&key(identity.secret.as_deref().unwrap()).unwrap()),
            &prologue,
        )
        .unwrap();
        let open = json!({
            "type": "secure_open",
            "pairing": true,
            "message": URL_SAFE_NO_PAD.encode(noise.write(b"").unwrap()),
        });
        transport
            .handshake(&serde_json::to_vec(&open).unwrap(), "bridge_secure")
            .expect("a fresh invitation opens")
    }

    fn finish_payload(id: &str, message: &str) -> String {
        json!({ "type": "secure_finish", "id": id, "message": message }).to_string()
    }

    /// Every refusal the handshake can produce was named only after a real
    /// pairing failure had to be diagnosed by reading raw bytes. These are the
    /// arms the happy-path tests never take: a malformed field, a credential an
    /// upgrade left incomplete, a prologue the platform will not accept, and a
    /// challenge that was consumed, reused or has expired.
    #[test]
    fn malformed_and_incomplete_credentials_are_refused_by_name() {
        // A field past the 12 000-byte bound is refused before base64 decoding,
        // and a decodable field that is not a 32-byte key is refused after it.
        assert!(decode(&"A".repeat(12_001)).is_err());
        assert!(decode(&"A".repeat(12_000)).is_ok());
        assert!(key("AAAA").is_err());

        // `secure_open` on an invitation whose PSK was never minted (an upgrade
        // that kept the identity but lost the secret).
        let mut no_secret = creds();
        no_secret.secure.as_mut().unwrap().secret = None;
        assert_eq!(
            refusal(
                &server_with(no_secret),
                r#"{"type":"secure_open","pairing":true,"message":"AAAA"}"#
            ),
            format!("{REFUSED} (secret)")
        );

        // An unreadable desktop private key.
        let mut bad_key = creds();
        bad_key.secure.as_mut().unwrap().private_key = "AAAA".into();
        assert_eq!(
            refusal(
                &server_with(bad_key),
                r#"{"type":"secure_open","pairing":true,"message":"AAAA"}"#
            ),
            format!("{REFUSED} (private_key)")
        );

        // Identifiers the prologue builder rejects: an empty pair id binds
        // nothing, so no key may be derived from it.
        let mut no_prologue = creds();
        no_prologue.pair_id = String::new();
        assert_eq!(
            refusal(
                &server_with(no_prologue),
                r#"{"type":"secure_open","pairing":true,"message":"AAAA"}"#
            ),
            format!("{REFUSED} (prologue)")
        );

        // A message that is not base64 at all.
        assert_eq!(
            refusal(
                &server_with(creds()),
                r#"{"type":"secure_open","pairing":true,"message":"not base64!"}"#
            ),
            format!("{REFUSED} (message)")
        );

        // No secure identity at all: the transport cannot prove anything, and
        // must say so rather than fall through to a plaintext lane.
        let mut no_identity = creds();
        no_identity.secure = None;
        assert_eq!(
            refusal(
                &server_with(no_identity),
                r#"{"type":"secure_open","pairing":false,"message":"AAAA"}"#
            ),
            format!("{REFUSED} (identity)")
        );

        // An empty `type` is distinguished from an unknown one.
        assert_eq!(
            refusal(&server_with(creds()), r#"{"type":"","message":"AAAA"}"#),
            format!("{REFUSED} (missing_type)")
        );
    }

    /// The `secure_finish` leg re-checks everything the `secure_open` leg did,
    /// because the two arrive as separate messages: a client may reconnect
    /// between them, an invitation may expire while the phone is scanning, and
    /// a peer may replay a challenge the pair already consumed. Each of those
    /// has to be a named refusal, not a silent fallback.
    #[test]
    fn a_consumed_expired_or_undecryptable_challenge_is_refused_by_name() {
        let creds = creds();
        let (private, _) = future_remote_crypto::generate_identity().unwrap();

        // A challenge that decodes but does not open: the pending entry is
        // consumed by the attempt, so the refusal is about the bytes.
        let transport = server_with(creds.clone());
        let opened = open_pairing(&transport, &creds, &private);
        let id = opened["id"].as_str().unwrap().to_string();
        assert_eq!(
            refusal(&transport, &finish_payload(&id, "AAAA")),
            format!("{REFUSED} (finish_undecryptable)")
        );

        // A second attempt finds no pending entry: the challenge was consumed
        // by the attempt above, so this is `challenge_expired`, not a replay.
        assert_eq!(
            refusal(&transport, &finish_payload(&id, "AAAA")),
            format!("{REFUSED} (challenge_expired)")
        );

        // The pair pinned a peer key between the two legs (another invitation
        // completed): this challenge must not bind a second one.
        let transport = server_with(creds.clone());
        let opened = open_pairing(&transport, &creds, &private);
        let id = opened["id"].as_str().unwrap().to_string();
        transport
            .server
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .creds
            .secure
            .as_mut()
            .unwrap()
            .peer_public_key = Some("pinned by another pairing".into());
        assert_eq!(
            refusal(&transport, &finish_payload(&id, "AAAA")),
            format!("{REFUSED} (invitation_already_used)")
        );

        // The invitation expired while the phone was scanning it.
        let transport = server_with(creds.clone());
        let opened = open_pairing(&transport, &creds, &private);
        let id = opened["id"].as_str().unwrap().to_string();
        transport
            .server
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .creds
            .secure
            .as_mut()
            .unwrap()
            .expires_at = now_secs() - 1;
        assert_eq!(
            refusal(&transport, &finish_payload(&id, "AAAA")),
            format!("{REFUSED} (invitation_expired)")
        );
    }

    /// A credential row that is not a v2 secure pairing has no server, so the
    /// transport is inert in both directions: it must not seal (which would
    /// publish plaintext on a lane the client believes is encrypted) and it
    /// must not open (which would accept unauthenticated bytes as commands).
    #[test]
    fn a_transport_without_a_server_refuses_to_open_or_seal() {
        let mut row = creds();
        row.handshake_version = 2;
        row.secure = None;
        let transport = make_transport(&row);
        assert!(!transport.enabled());
        assert!(transport.seal("presence", b"private").unwrap().is_none());
        match transport.open("command", b"plaintext") {
            Ok(_) => panic!("an inert transport must not open"),
            // `open` has no reason to name: unlike a handshake refusal it never
            // reaches a peer, so the byte-stable prefix is the whole message.
            Err(error) => assert_eq!(error.to_string(), "remote_secure_channel_invalid"),
        }
    }

    #[test]
    fn readiness_is_an_authenticated_commit_and_stop_invalidates_candidates() {
        let creds = creds();
        let host = Arc::new(MemoryHost::default());
        let transport = Transport::new(&creds, host.clone());
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let mut old = connect(&transport, &creds, &private, true).unwrap();
        let stored = host
            .saved
            .lock()
            .unwrap()
            .clone()
            .expect("binding persisted");
        let (mut candidate, ready) =
            prepare_connection(&transport, &stored, &private, false).unwrap();
        let (_, old_reply) = transport
            .open(
                "command",
                &old.seal("command", b"old still serving").unwrap(),
            )
            .unwrap();
        assert!(transport.is_active(&old_reply));
        let (_, premature) = transport
            .open("command", &candidate.seal("command", b"not ready").unwrap())
            .unwrap();
        assert!(!transport.is_active(&premature));
        transport.activate(&ready).unwrap();
        assert!(!transport.is_active(&old_reply));
        assert!(transport.is_active(&ready));
        let (_, pending) = prepare_connection(&transport, &stored, &private, false).unwrap();
        transport.clear();
        assert!(transport.activate(&pending).is_err());
    }

    /// The identity is a private key. Its `Debug` must exist (it is derived by
    /// anything that logs the enclosing struct) and must report only whether the
    /// pair is established, never the key material.
    #[test]
    fn a_pairing_identity_never_debugs_its_key_material() {
        let identity = PairingIdentity::new(now_secs() + 60).unwrap();
        let rendered = format!("{identity:?}");
        assert!(rendered.contains("PairingIdentity"));
        assert!(
            rendered.contains("paired: false"),
            "unpaired is the state before the handshake: {rendered}"
        );
        assert!(!rendered.contains(&identity.private_key));
        assert!(!rendered.contains(identity.secret.as_deref().unwrap()));
        let mut pinned = identity.clone();
        pinned.peer_public_key = Some("Upeer".into());
        assert!(format!("{pinned:?}").contains("paired: true"));
    }

    /// Handshake fields are attacker-controlled. `decode` bounds the base64
    /// before it is ever parsed, and a value that is not base64 at all is a
    /// channel error rather than a panic.
    #[test]
    fn handshake_fields_are_bounded_before_decoding() {
        assert!(decode("AAAA").is_ok());
        assert_eq!(
            decode(&"A".repeat(12_001)).unwrap_err().to_string(),
            "remote_secure_channel_invalid"
        );
        assert!(decode("not base64!").is_err());
        assert!(key("AAAA").is_err(), "a short key is rejected, not padded");
    }

    /// A transport that was never handed v2 credentials is inert rather than
    /// panicking: a legacy row can be loaded and the bridge must not treat it as
    /// an authenticated channel.
    #[test]
    fn a_transport_without_a_server_seals_nothing_and_is_never_active() {
        let legacy = make_transport(&crate::PairingCreds {
            handshake_version: 1,
            secure: None,
            ..creds()
        });
        assert!(!legacy.enabled(), "a v1 row has no secure channel to offer");
        assert_eq!(
            legacy.seal("presence", b"legacy lane").unwrap().as_deref(),
            Some(&b"legacy lane"[..]),
            "the v1 lane is plaintext by contract"
        );

        let unpaired = make_transport(&crate::PairingCreds {
            handshake_version: 2,
            secure: None,
            ..creds()
        });
        assert!(!unpaired.enabled());
        assert!(unpaired.seal("presence", b"secret").unwrap().is_none());
        assert!(Transport::default()
            .seal("presence", b"secret")
            .unwrap()
            .is_none());
        let detached = Reply {
            channel: None,
            context: String::new(),
        };
        assert!(!unpaired.is_active(&detached));
        // A well-formed handshake reaches the missing-server guard (the malformed
        // ones are refused earlier, which `a_refused_handshake_names_the_reason`
        // pins), so an unconfigured transport is *inert* rather than panicking.
        assert_eq!(
            unpaired
                .handshake(br#"{"type":"secure_open","message":"AAAA"}"#, "bridge")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (disabled)")
        );
    }

    /// Re-activating the channel that is already current is a no-op, not an
    /// error: a phone that resends its readiness (after a lost reply) must not
    /// be told its own active channel is unknown.
    #[test]
    fn activating_the_current_channel_twice_is_idempotent() {
        let creds = creds();
        let transport = make_transport(&creds);
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let (_channel, reply) = prepare_connection(&transport, &creds, &private, true).unwrap();
        transport.activate(&reply).unwrap();
        transport.activate(&reply).unwrap();
        assert!(transport.is_active(&reply));
        // A reply that never opened a channel cannot be activated.
        assert_eq!(
            transport
                .activate(&Reply {
                    channel: None,
                    context: String::new()
                })
                .unwrap_err()
                .to_string(),
            "remote_secure_channel_invalid"
        );
    }

    /// The raw opening body is bounded before it is parsed: a payload past the
    /// 16 KiB cap is refused by size, and one byte under the cap is parsed and
    /// refused for its contents — the two reasons stay distinguishable.
    #[test]
    fn an_oversized_opening_is_refused_before_parsing() {
        let transport = make_transport(&creds());
        let oversized = vec![b' '; 16_385];
        assert_eq!(
            transport
                .handshake(&oversized, "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (oversized)")
        );
        // One byte under the cap is parsed: its refusal is about the contents,
        // not the size, so the two reasons stay distinguishable.
        let under = vec![b' '; 16_384];
        assert_eq!(
            transport
                .handshake(&under, "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (malformed)")
        );
    }

    /// An opening that names no `type` — or a type this transport does not
    /// implement — is refused with the two distinct reasons the phone's console
    /// prints. A client whose body was cut mid-write sends the empty one.
    #[test]
    fn an_opening_without_a_known_type_is_refused_by_name() {
        let transport = make_transport(&creds());
        let reason = |payload: &str| {
            transport
                .handshake(payload.as_bytes(), "bridge_secure")
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            reason(r#"{"type":"","message":"AAAA"}"#),
            format!("{REFUSED} (missing_type)")
        );
        // A reconnect by a phone this desktop has never paired with has no
        // pinned key to check the noise proof against.
        assert_eq!(
            reason(r#"{"type":"secure_open","pairing":false,"message":"AAAA"}"#),
            format!("{REFUSED} (peer_unknown)")
        );
    }

    /// The challenge table is bounded: a relay that opens connections forever
    /// must not grow the desktop's memory, and the refusal has to be a named
    /// error the phone can show rather than a silent drop.
    #[test]
    fn an_opening_flood_is_refused_once_the_challenge_table_is_full() {
        let creds = creds();
        let transport = make_transport(&creds);
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let open = {
            let identity = creds.secure.as_ref().unwrap();
            let prologue =
                future_remote_crypto::prologue(&creds.pair_id, &creds.desktop_id).unwrap();
            let psk = key(identity.secret.as_deref().unwrap()).unwrap();
            let mut noise =
                Handshake::new(Pattern::Pair, true, &private, None, Some(&psk), &prologue).unwrap();
            json!({ "type": "secure_open", "pairing": true, "message": URL_SAFE_NO_PAD.encode(noise.write(b"").unwrap()) })
        };
        let open = serde_json::to_vec(&open).unwrap();
        for attempt in 0..16 {
            assert!(
                transport.handshake(&open, "bridge_secure").is_ok(),
                "challenge {attempt} is admitted"
            );
        }
        assert_eq!(
            transport
                .handshake(&open, "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (busy)")
        );
    }

    /// The two payload guards on a handshake: the opening message must carry no
    /// application bytes, and the finish must carry none either. A client that
    /// smuggles data alongside the noise proof is refused rather than having it
    /// silently ignored.
    #[test]
    fn a_handshake_that_carries_application_bytes_is_refused() {
        let creds = creds();
        let transport = make_transport(&creds);
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let identity = creds.secure.as_ref().unwrap();
        let psk = key(identity.secret.as_deref().unwrap()).unwrap();
        let prologue = future_remote_crypto::prologue(&creds.pair_id, &creds.desktop_id).unwrap();
        let mut noise =
            Handshake::new(Pattern::Pair, true, &private, None, Some(&psk), &prologue).unwrap();
        let open = json!({
            "type": "secure_open",
            "pairing": true,
            "message": URL_SAFE_NO_PAD.encode(noise.write(b"smuggled").unwrap()),
        });
        assert_eq!(
            transport
                .handshake(&serde_json::to_vec(&open).unwrap(), "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (open_payload)")
        );

        // A clean opening is admitted, and then the *finish* carries the bytes.
        let mut noise =
            Handshake::new(Pattern::Pair, true, &private, None, Some(&psk), &prologue).unwrap();
        let open = json!({
            "type": "secure_open",
            "pairing": true,
            "message": URL_SAFE_NO_PAD.encode(noise.write(b"").unwrap()),
        });
        let response = transport
            .handshake(&serde_json::to_vec(&open).unwrap(), "bridge_secure")
            .unwrap();
        noise
            .read(&decode(response["message"].as_str().unwrap()).unwrap())
            .unwrap();
        let finish = json!({
            "type": "secure_finish",
            "id": response["id"],
            "message": URL_SAFE_NO_PAD.encode(noise.write(b"smuggled").unwrap()),
        });
        assert_eq!(
            transport
                .handshake(&serde_json::to_vec(&finish).unwrap(), "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (finish_payload)")
        );
    }

    /// A challenge that is answered after a *different* socket already pinned
    /// this pair — and one that is answered after the invitation's own expiry —
    /// must not silently rebind the desktop to a second key.
    #[test]
    fn a_stale_challenge_cannot_bind_a_second_key() {
        let creds = creds();
        let transport = make_transport(&creds);
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let identity = creds.secure.as_ref().unwrap();
        let psk = key(identity.secret.as_deref().unwrap()).unwrap();
        let prologue = future_remote_crypto::prologue(&creds.pair_id, &creds.desktop_id).unwrap();
        let challenge = |transport: &Transport| {
            let mut noise =
                Handshake::new(Pattern::Pair, true, &private, None, Some(&psk), &prologue).unwrap();
            let open = json!({
                "type": "secure_open",
                "pairing": true,
                "message": URL_SAFE_NO_PAD.encode(noise.write(b"").unwrap()),
            });
            let response = transport
                .handshake(&serde_json::to_vec(&open).unwrap(), "bridge_secure")
                .unwrap();
            noise
                .read(&decode(response["message"].as_str().unwrap()).unwrap())
                .unwrap();
            (noise, response["id"].clone())
        };
        let message_for = |noise: &mut Handshake, id: &Value| {
            json!({
                "type": "secure_finish",
                "id": id,
                "message": URL_SAFE_NO_PAD.encode(noise.write(b"").unwrap()),
            })
        };

        // Another socket pinned the key while this challenge was outstanding.
        let (mut noise, id) = challenge(&transport);
        let finish = message_for(&mut noise, &id);
        transport
            .server
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .creds
            .secure
            .as_mut()
            .unwrap()
            .peer_public_key = Some("Uanother".into());
        assert_eq!(
            transport
                .handshake(&serde_json::to_vec(&finish).unwrap(), "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (invitation_already_used)")
        );

        // The invitation expired while the phone was scanning.
        let expired = make_transport(&creds);
        let (mut noise, id) = challenge(&expired);
        let finish = message_for(&mut noise, &id);
        expired
            .server
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .creds
            .secure
            .as_mut()
            .unwrap()
            .expires_at = now_secs() - 1;
        assert_eq!(
            expired
                .handshake(&serde_json::to_vec(&finish).unwrap(), "bridge_secure")
                .unwrap_err()
                .to_string(),
            format!("{REFUSED} (invitation_expired)")
        );
    }
    #[test]
    fn failed_binding_never_installs_a_candidate_or_confirmation() {
        let creds = creds();
        let host = Arc::new(MemoryHost::default());
        host.fail_save
            .store(true, std::sync::atomic::Ordering::Release);
        let transport = Transport::new(&creds, host.clone());
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let error = connect(&transport, &creds, &private, true)
            .err()
            .expect("binding fails");
        assert_eq!(error.to_string(), format!("{REFUSED} (save_creds)"));
        assert!(host.saved.lock().unwrap().is_none());
        let state = transport.server.as_ref().unwrap().lock().unwrap();
        assert!(state.current.is_none());
        assert!(state.candidates.is_empty());
        assert!(state.creds.secure.as_ref().unwrap().secret.is_some());
    }

    #[test]
    fn endpoints_keep_pairing_binding_and_active_channels_isolated() {
        let first_creds = creds();
        let mut second_creds = creds();
        second_creds.pair_id = "pair_second".into();
        let first_host = Arc::new(MemoryHost::default());
        let second_host = Arc::new(MemoryHost::default());
        let first = Transport::new(&first_creds, first_host.clone());
        let second = Transport::new(&second_creds, second_host.clone());
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let mut channel = connect(&first, &first_creds, &private, true).unwrap();
        assert!(first_host.saved.lock().unwrap().is_some());
        assert!(second_host.saved.lock().unwrap().is_none());
        let wire = channel.seal("command", b"isolated request").unwrap();
        assert!(second.open("command", &wire).is_err());
        let (_, reply) = first.open("command", &wire).unwrap();
        assert!(first.is_active(&reply));
        assert!(!second.is_active(&reply));
        second.clear();
        assert!(first.is_active(&reply));
    }

    /// A host whose presence is whatever the case under test needs it to be.
    struct PresenceHost(Value);
    impl HandshakeHost for PresenceHost {
        fn save_binding(&self, _: &crate::PairingCreds) -> Result<(), crate::Error> {
            Ok(())
        }
        fn presence(&self, _: &str, _: &str) -> Value {
            self.0.clone()
        }
    }

    /// A presence shaped like a real machine's catalogue: the same fourteen
    /// fields the desktop puts on every row, with a title of realistic length.
    fn presence_with_sessions(rows: usize) -> Value {
        let sessions: Vec<Value> = (0..rows)
            .map(|i| {
                json!({
                    "sessionId": format!("{i:08x}-1111-2222-3333-{i:012x}"),
                    "threadId": format!("{i:08x}-4444-5555-6666-{i:012x}"),
                    "title": "解释一下这个握手为什么带整份会话目录",
                    "mode": "chat",
                    "workspaceId": "0b6a1c2e-7777-8888-9999-000011112222",
                    "workspaceName": "FutureOS 远程控制",
                    "workspacePinned": false,
                    "workspaceOrderedAt": 1_762_000_000_000i64,
                    "parentSessionId": Value::Null,
                    "pinned": false,
                    "streaming": false,
                    "status": "completed",
                    "lastMessageAt": 1_762_000_000_000i64,
                    "createdAt": 1_762_000_000_000i64,
                })
            })
            .collect();
        json!({
            "online": true,
            "agentAvailable": true,
            "pairId": "pair_secure",
            "bridgeInstanceId": "bridge_secure",
            "sessions": sessions,
            "workspaces": [],
        })
    }

    /// The ceiling itself: one byte under seals, one byte over is refused by
    /// name. This is the boundary the guard exists for, tested without crypto.
    #[test]
    fn the_client_ceiling_is_a_hard_boundary_that_names_the_payload() {
        let ceiling = future_remote_crypto::MAX_PLAINTEXT;
        assert!(within_client_ceiling(vec![0; ceiling], (604, 52)).is_ok());
        let error = within_client_ceiling(vec![0; ceiling + 1], (2417, 52)).unwrap_err();
        let text = error.to_string();
        assert!(
            text.starts_with(PRESENCE_TOO_LARGE),
            "the refusal must name its payload: {text}"
        );
        assert!(
            text.contains(&format!("{} bytes", ceiling + 1))
                && text.contains(&format!("{ceiling}-byte ceiling")),
            "size and ceiling must both be readable: {text}"
        );
        assert!(
            text.contains("(2417 sessions, 52 workspaces)"),
            "the catalogue shape says how far past the ceiling the machine is: {text}"
        );
        assert!(
            !text.contains(REFUSED),
            "not an anonymous stage refusal: {text}"
        );
    }

    /// The size refusal must reach the peer. Until 2026-11-02 both call sites
    /// replaced it with `refused (confirmation)`, so a machine that had outgrown
    /// the ceiling reported "the desktop refused the handshake" and nothing else
    /// — neither side named the payload, its size, or the limit it broke.
    #[test]
    fn a_presence_over_the_ceiling_reaches_the_peer_with_its_own_reason() {
        let creds = creds();
        let rows = 3_000;
        let transport =
            Transport::new(&creds, Arc::new(PresenceHost(presence_with_sessions(rows))));
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        let error = connect(&transport, &creds, &private, true)
            .err()
            .expect("the confirmation cannot be sealed");
        let text = error.to_string();
        assert!(text.starts_with(PRESENCE_TOO_LARGE), "{text}");
        assert!(text.contains(&format!("{rows} sessions")), "{text}");
        assert!(
            text.contains(&format!(
                "{}-byte ceiling",
                future_remote_crypto::MAX_PLAINTEXT
            )),
            "{text}"
        );
        assert!(
            !text.contains(REFUSED),
            "the stage name must not hide this: {text}"
        );
    }

    /// A catalogue of today's actual size still completes the handshake, so the
    /// guard has not been set so tight that a normal machine is refused.
    #[test]
    fn a_catalogue_of_todays_size_still_completes_the_handshake() {
        let creds = creds();
        let transport = Transport::new(&creds, Arc::new(PresenceHost(presence_with_sessions(604))));
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        connect(&transport, &creds, &private, true).expect("604 sessions is under the ceiling");
    }

    /// A standby device still completes a handshake.
    ///
    /// The confirmation answers a device that is not driving the machine with
    /// liveness only, no directory at all (see the supervisor's
    /// `Context::presence`). That body still has to be something this machine
    /// can seal and a client can accept, or the gate would lock a paired device
    /// out of the machine it is allowed to take over.
    #[test]
    fn a_liveness_only_presence_still_completes_the_handshake() {
        let creds = creds();
        let transport = Transport::new(
            &creds,
            Arc::new(PresenceHost(json!({
                "online": true,
                "agentAvailable": true,
                "pairId": "pair_secure",
                "bridgeInstanceId": "bridge_secure",
                "control": "standby",
                "holder": { "pairId": "pair_other", "name": "书房电视", "kind": "desktop" },
                "lastHeartbeatTs": 1_762_000_000u64,
            }))),
        );
        let (private, _) = future_remote_crypto::generate_identity().unwrap();
        connect(&transport, &creds, &private, true).expect("a standby device is not locked out");
    }
}
