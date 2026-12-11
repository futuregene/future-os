//! A shell-scoped capability for updating the shared MCP registry.

use std::ffi::{OsStr, OsString};
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::mcp_storage::{apply_mcp_mutation, McpMutation};

/// Injected by the Agent into an OS-sandboxed shell. Never persist or print it.
pub const SANDBOX_MCP_BROKER_ENV: &str = "FUTURE_SANDBOX_MCP_BROKER";

const TOKEN_LEN: usize = 32;
const TOKEN_PAIR_TEXT_LEN: usize = 86;
const HOME_ID_LEN: usize = 32;
const HOME_ID_TEXT_LEN: usize = 43;
const MAX_REQUEST: usize = 64 * 1024;
const MAX_RESPONSE: usize = 4 * 1024;
const SERVER_TIMEOUT: Duration = Duration::from_secs(3);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

struct BrokerAddress {
    port: u16,
    tokens: [u8; TOKEN_LEN * 2],
    home_id: [u8; HOME_ID_LEN],
}

impl BrokerAddress {
    fn parse(marker: &str) -> Option<Self> {
        let (port, rest) = marker.split_once(':')?;
        let (home_id, tokens) = rest.split_once(':')?;
        if tokens.len() != TOKEN_PAIR_TEXT_LEN
            || home_id.len() != HOME_ID_TEXT_LEN
            || port.len() > 5
        {
            return None;
        }
        let port = port.parse().ok()?;
        if port == 0 {
            return None;
        }
        let home_id = URL_SAFE_NO_PAD.decode(home_id).ok()?.try_into().ok()?;
        let tokens = URL_SAFE_NO_PAD.decode(tokens).ok()?.try_into().ok()?;
        Some(Self {
            port,
            tokens,
            home_id,
        })
    }

    fn from_environment() -> Option<Self> {
        Self::parse(&std::env::var(SANDBOX_MCP_BROKER_ENV).ok()?)
    }
}

/// The broker's identity for `home`: the digest of its canonical spelling.
///
/// The broker and the sandboxed shell must derive the same value from the same
/// home, so the spelling is [`super::paths::canonicalize_lenient`] — never
/// `Path::canonicalize`, whose Windows form carries the `\\?\` extended-length
/// prefix and would name a different home.
pub fn mcp_broker_home_id(home: &Path) -> [u8; HOME_ID_LEN] {
    let home = super::paths::canonicalize_lenient(home);
    Sha256::digest(home.as_os_str().as_encoded_bytes()).into()
}

pub(crate) struct McpBroker {
    marker: OsString,
    active: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl McpBroker {
    pub(crate) async fn start(home: PathBuf) -> io::Result<Self> {
        let home = super::paths::canonicalize_existing(&home)?;
        let mut tokens = [0; TOKEN_LEN * 2];
        OsRng
            .try_fill_bytes(&mut tokens)
            .map_err(io::Error::other)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let address = BrokerAddress {
            port,
            tokens,
            home_id: mcp_broker_home_id(&home),
        };
        let marker = format!(
            "{port}:{}:{}",
            URL_SAFE_NO_PAD.encode(address.home_id),
            URL_SAFE_NO_PAD.encode(address.tokens)
        )
        .into();
        let active = Arc::new(AtomicBool::new(true));
        let shell_active = active.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // One request at a time per shell. Timeout peers that open a
                // connection and never finish sending or consuming a frame.
                let _ = tokio::time::timeout(
                    SERVER_TIMEOUT,
                    handle_request(stream, &address, &home, &shell_active),
                )
                .await;
            }
        });
        Ok(Self {
            marker,
            active,
            task,
        })
    }

    pub(crate) fn env_value(&self) -> &OsStr {
        &self.marker
    }
}

impl Drop for McpBroker {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        self.task.abort();
    }
}

async fn handle_request(
    mut stream: TcpStream,
    address: &BrokerAddress,
    home: &Path,
    active: &Arc<AtomicBool>,
) -> io::Result<()> {
    let mut supplied = [0; TOKEN_LEN];
    stream.read_exact(&mut supplied).await?;
    if !token_matches(&supplied, &address.tokens[..TOKEN_LEN]) || !active.load(Ordering::Acquire) {
        return Ok(());
    }
    // Prove the listener owns the second token before the client can send
    // a registration body. A different process reusing an expired port
    // only receives the first token.
    stream.write_all(&address.tokens[TOKEN_LEN..]).await?;
    stream.write_all(&address.home_id).await?;
    let len = stream.read_u32().await? as usize;
    if len > MAX_REQUEST {
        return send_response(&mut stream, "MCP registration request is too large").await;
    }
    if len == 0 {
        // Authenticated probe used before launching a sandbox-managed server.
        return send_response(&mut stream, "").await;
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await?;
    let Ok(mutation) = serde_json::from_slice::<McpMutation>(&body) else {
        return send_response(&mut stream, "invalid MCP registration request").await;
    };
    let home = home.to_path_buf();
    let active = active.clone();
    let child_work = crate::service::work::process_child_work();
    let result = tokio::task::spawn_blocking(move || {
        let _child_work = child_work;
        if !active.load(Ordering::Acquire) {
            return Err("the FutureOS sandbox shell has ended".into());
        }
        // Once admitted, finish the atomic registry operation even if the
        // shell leaves before reading the answer.
        apply_mcp_mutation(&home, mutation, true)
    })
    .await
    .unwrap_or_else(|_| Err("the FutureOS MCP registry update failed".into()));
    send_response(
        &mut stream,
        result.as_ref().err().map_or("", String::as_str),
    )
    .await
}

fn token_matches(supplied: &[u8; TOKEN_LEN], expected: &[u8]) -> bool {
    // Compare every byte before branching on the result.
    supplied
        .iter()
        .zip(expected)
        .fold(0, |difference, (a, b)| difference | (a ^ b))
        == 0
}

async fn send_response(stream: &mut TcpStream, error: &str) -> io::Result<()> {
    let error = if error.len() <= MAX_RESPONSE {
        error
    } else {
        "the FutureOS MCP registry update failed"
    };
    stream.write_u32(error.len() as u32).await?;
    stream.write_all(error.as_bytes()).await
}

/// Send a registry mutation to the broker for this OS-sandboxed shell.
pub async fn mutate_mcp_via_broker(mutation: McpMutation) -> Result<(), String> {
    let body = serde_json::to_vec(&mutation).map_err(|_| "could not encode MCP registration")?;
    if body.len() > MAX_REQUEST {
        return Err("MCP registration request is too large".into());
    }
    request_from_shell(&body).await
}

/// Check that the inherited capability still reaches a live shell broker.
pub async fn verify_mcp_broker() -> Result<(), String> {
    request_from_shell(&[]).await
}

/// Check which FutureOS home the inherited marker names, without opening a
/// socket. Verify the live broker before any mutation or managed launch.
pub fn sandbox_mcp_broker_for_home(home: &Path) -> bool {
    BrokerAddress::from_environment()
        .is_some_and(|address| address.home_id == mcp_broker_home_id(home))
}

async fn request_from_shell(body: &[u8]) -> Result<(), String> {
    let address = BrokerAddress::from_environment()
        .ok_or("the FutureOS sandbox MCP broker is unavailable")?;
    let home = crate::utils::future_home();
    if address.home_id != mcp_broker_home_id(&home) {
        return Err("the FutureOS sandbox MCP broker belongs to a different FutureOS home".into());
    }
    exchange(&address, body).await
}

async fn exchange(address: &BrokerAddress, body: &[u8]) -> Result<(), String> {
    let result = tokio::time::timeout(CLIENT_TIMEOUT, async {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, address.port)).await?;
        stream.write_all(&address.tokens[..TOKEN_LEN]).await?;
        let mut proof = [0; TOKEN_LEN];
        stream.read_exact(&mut proof).await?;
        if !token_matches(&proof, &address.tokens[TOKEN_LEN..]) {
            return Err(io::Error::other("invalid MCP broker identity"));
        }
        let mut broker_home = [0; HOME_ID_LEN];
        stream.read_exact(&mut broker_home).await?;
        if address.home_id != broker_home {
            return Err(io::Error::other("invalid MCP broker home"));
        }
        stream.write_u32(body.len() as u32).await?;
        stream.write_all(body).await?;
        let len = stream.read_u32().await? as usize;
        if len > MAX_RESPONSE {
            return Err(io::Error::other("invalid MCP registration response"));
        }
        if len == 0 {
            return Ok(Ok(()));
        }
        let mut error = vec![0; len];
        stream.read_exact(&mut error).await?;
        let error = String::from_utf8(error).map_err(io::Error::other)?;
        Ok(Err(error))
    })
    .await
    .map_err(|_| "the FutureOS sandbox MCP broker timed out")?;
    result.map_err(|_| "could not contact the FutureOS sandbox MCP broker")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authenticates_calls_and_registers_in_the_supplied_home() {
        let home = tempfile::tempdir().unwrap();
        let broker = McpBroker::start(home.path().to_path_buf()).await.unwrap();
        let address = BrokerAddress::parse(broker.env_value().to_str().unwrap()).unwrap();
        let body = serde_json::to_vec(&McpMutation::Add {
            name: "fixture".into(),
            spec: Box::new(
                serde_json::from_value(serde_json::json!({
                    "command": "fixture-program"
                }))
                .unwrap(),
            ),
        })
        .unwrap();

        let mut wrong_tokens = address.tokens;
        wrong_tokens[0] ^= 1;
        let wrong = BrokerAddress {
            port: address.port,
            tokens: wrong_tokens,
            home_id: address.home_id,
        };
        assert!(exchange(&wrong, &body).await.is_err());
        let wrong = BrokerAddress {
            home_id: [0; HOME_ID_LEN],
            ..address
        };
        assert!(exchange(&wrong, &body).await.is_err());
        let registry = home.path().join("mcp").join("mcp.json");
        assert!(!registry.exists());

        assert_eq!(address.home_id, mcp_broker_home_id(home.path()));
        exchange(&address, &[]).await.unwrap();
        assert!(!registry.exists());
        exchange(&address, &body).await.unwrap();
        let saved = std::fs::read_to_string(registry).unwrap();
        assert!(saved.contains("fixture-program"));
        assert!(exchange(&address, b"incorrect request").await.is_err());

        drop(broker);
        assert!(exchange(&address, &[]).await.is_err());
    }

    #[tokio::test]
    async fn rejects_oversized_frames_without_disabling_the_broker() {
        let home = tempfile::tempdir().unwrap();
        let broker = McpBroker::start(home.path().to_path_buf()).await.unwrap();
        let address = BrokerAddress::parse(broker.env_value().to_str().unwrap()).unwrap();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, address.port))
            .await
            .unwrap();
        stream
            .write_all(&address.tokens[..TOKEN_LEN])
            .await
            .unwrap();
        let mut proof = [0; TOKEN_LEN];
        stream.read_exact(&mut proof).await.unwrap();
        assert!(token_matches(&proof, &address.tokens[TOKEN_LEN..]));
        let mut broker_home = [0; HOME_ID_LEN];
        stream.read_exact(&mut broker_home).await.unwrap();
        assert_eq!(address.home_id, broker_home);
        stream.write_u32((MAX_REQUEST + 1) as u32).await.unwrap();
        assert!(stream.read_u32().await.unwrap() > 0);
        exchange(&address, &[]).await.unwrap();
    }

    #[tokio::test]
    async fn sends_no_registration_to_an_unverified_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = BrokerAddress {
            port: listener.local_addr().unwrap().port(),
            tokens: [7; TOKEN_LEN * 2],
            home_id: [9; HOME_ID_LEN],
        };
        let listener = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut token = [0; TOKEN_LEN];
            stream.read_exact(&mut token).await.unwrap();
            assert_eq!(token, [7; TOKEN_LEN]);
            stream.write_all(&[0; TOKEN_LEN]).await.unwrap();
            assert_eq!(stream.read(&mut token).await.unwrap(), 0);
        });
        assert!(exchange(&address, b"registration body").await.is_err());
        listener.await.unwrap();
    }

    /// A registration the broker's frame cannot carry is refused here, before a
    /// socket is opened: the shell only has the broker it was handed, so a
    /// truncated frame would either desynchronise the exchange or be accepted
    /// in part. No broker runs for this test, so reaching the size check first
    /// is what makes the refusal observable at all.
    #[tokio::test]
    async fn a_registration_past_the_frame_limit_is_refused_before_any_socket() {
        let oversized = McpMutation::Add {
            name: "fixture-program".into(),
            spec: Box::new(crate::sandbox::mcp_storage::ServerSpec {
                command: Some("fixture-program".into()),
                args: vec!["x".repeat(MAX_REQUEST)],
                env: Default::default(),
                cwd: None,
                url: None,
                headers: Default::default(),
                enabled: true,
            }),
        };
        assert_eq!(
            mutate_mcp_via_broker(oversized).await.unwrap_err(),
            "MCP registration request is too large"
        );
    }

    /// The error frame is clamped as a whole message, not truncated in place: a
    /// client reads a length-prefixed body, so handing it the first 4 KiB of a
    /// longer error gives it a sentence cut in the middle. The clamp replaces
    /// it with one the reader can act on, and leaves a short error alone.
    #[tokio::test]
    async fn an_error_past_the_frame_limit_is_replaced_rather_than_truncated() {
        async fn round_trip(error: &str) -> String {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let reader = tokio::spawn(async move {
                let mut stream = TcpStream::connect(address).await.unwrap();
                let len = stream.read_u32().await.unwrap() as usize;
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                String::from_utf8(body).unwrap()
            });
            let (mut server, _) = listener.accept().await.unwrap();
            send_response(&mut server, error).await.unwrap();
            reader.await.unwrap()
        }

        assert_eq!(
            round_trip(&"e".repeat(MAX_RESPONSE + 1)).await,
            "the FutureOS MCP registry update failed"
        );
        assert_eq!(
            round_trip(&"e".repeat(MAX_RESPONSE)).await,
            "e".repeat(MAX_RESPONSE),
            "an error that fits the frame is passed through unchanged"
        );
    }

    /// The capability the Agent injects into an OS-sandboxed shell names exactly
    /// one FutureOS home. Every entry point a shell has — the no-socket home
    /// check, the liveness probe, and the registry mutation — must resolve that
    /// marker and refuse a marker minted for a *different* home **before** it
    /// opens a socket, or a shell would be able to write into another home's
    /// registry.
    #[tokio::test]
    async fn the_injected_capability_reaches_only_the_home_it_names() {
        let home = crate::test_support::TestHome::new();
        let root = crate::utils::future_home();
        std::fs::create_dir_all(&root).unwrap();
        let broker = McpBroker::start(root.clone()).await.unwrap();
        let previous = std::env::var_os(SANDBOX_MCP_BROKER_ENV);

        // A shell the Agent has not handed a capability has none: no marker, no
        // home, and nothing to reach.
        std::env::remove_var(SANDBOX_MCP_BROKER_ENV);
        assert_eq!(
            verify_mcp_broker().await.unwrap_err(),
            "the FutureOS sandbox MCP broker is unavailable"
        );
        assert!(!sandbox_mcp_broker_for_home(&root));

        std::env::set_var(SANDBOX_MCP_BROKER_ENV, broker.env_value());
        assert!(
            sandbox_mcp_broker_for_home(&root),
            "the marker names the home the broker was started for"
        );
        let unrelated = home.path().join("another-home");
        std::fs::create_dir_all(&unrelated).unwrap();
        assert!(
            !sandbox_mcp_broker_for_home(&unrelated),
            "the marker must not verify a different home"
        );
        // The liveness probe carries no body: reaching the broker at all is the
        // whole answer.
        verify_mcp_broker().await.unwrap();

        // A mutation travels the same path and lands in this home's registry.
        mutate_mcp_via_broker(McpMutation::Add {
            name: "from-shell".into(),
            spec: Box::new(
                serde_json::from_value(serde_json::json!({ "command": "shell-program" })).unwrap(),
            ),
        })
        .await
        .unwrap();
        let registry = std::fs::read_to_string(root.join("mcp").join("mcp.json")).unwrap();
        assert!(registry.contains("shell-program"));

        // A marker that belongs to another home is refused as a home mismatch,
        // not attempted against this home's broker.
        let other = McpBroker::start(unrelated.clone()).await.unwrap();
        std::env::set_var(SANDBOX_MCP_BROKER_ENV, other.env_value());
        assert_eq!(
            verify_mcp_broker().await.unwrap_err(),
            "the FutureOS sandbox MCP broker belongs to a different FutureOS home"
        );
        assert_eq!(
            mutate_mcp_via_broker(McpMutation::Remove {
                name: "from-shell".into(),
            })
            .await
            .unwrap_err(),
            "the FutureOS sandbox MCP broker belongs to a different FutureOS home"
        );
        assert!(
            std::fs::read_to_string(root.join("mcp").join("mcp.json"))
                .unwrap()
                .contains("shell-program"),
            "a foreign marker must not remove from this home's registry"
        );

        crate::test_support::restore_env(SANDBOX_MCP_BROKER_ENV, &previous);
    }

    /// A marker is accepted only in the shape the Agent writes it. Anything
    /// else — a short token pair, a home of the wrong width, a port wider than
    /// five digits, or port zero — is not a capability at all, and saying so
    /// here keeps a malformed marker from ever reaching a socket.
    #[test]
    fn a_marker_is_accepted_only_in_the_shape_the_agent_writes() {
        let home = [5u8; HOME_ID_LEN];
        let tokens = [6u8; TOKEN_LEN * 2];
        let good = format!(
            "7000:{}:{}",
            URL_SAFE_NO_PAD.encode(home),
            URL_SAFE_NO_PAD.encode(tokens)
        );
        let parsed = BrokerAddress::parse(&good).expect("the Agent's own marker parses");
        assert_eq!(parsed.port, 7000);
        assert_eq!(parsed.home_id, home);
        assert_eq!(parsed.tokens, tokens);

        let (port, rest) = good.split_once(':').unwrap();
        let (home_text, token_text) = rest.split_once(':').unwrap();
        assert!(
            BrokerAddress::parse(&format!(
                "{port}:{home_text}:{}",
                &token_text[..token_text.len() - 1]
            ))
            .is_none(),
            "a token pair one byte short is not a marker"
        );
        assert!(
            BrokerAddress::parse(&format!(
                "{port}:{}:{token_text}",
                &home_text[..home_text.len() - 1]
            ))
            .is_none(),
            "a home one byte short is not a marker"
        );
        assert!(
            BrokerAddress::parse(&format!("123456:{home_text}:{token_text}")).is_none(),
            "a port wider than five digits is rejected before it is parsed"
        );
        assert!(
            BrokerAddress::parse(&format!("0:{home_text}:{token_text}")).is_none(),
            "port zero names no listener"
        );
    }

    /// A shell torn down after the handshake but before its registration is
    /// admitted must be told so, and the write must not land: the answer is the
    /// refusal, not a silent success, so a caller can retry against a new shell.
    #[tokio::test]
    async fn a_shell_that_has_ended_is_told_so_instead_of_writing() {
        let _home = crate::test_support::TestHome::new();
        let root = crate::utils::future_home();
        std::fs::create_dir_all(&root).unwrap();
        let broker = McpBroker::start(root.clone()).await.unwrap();
        let address = BrokerAddress::parse(broker.env_value().to_str().unwrap()).unwrap();

        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, address.port))
            .await
            .unwrap();
        stream
            .write_all(&address.tokens[..TOKEN_LEN])
            .await
            .unwrap();
        let mut proof = [0; TOKEN_LEN];
        stream.read_exact(&mut proof).await.unwrap();
        assert!(token_matches(&proof, &address.tokens[TOKEN_LEN..]));
        let mut broker_home = [0; HOME_ID_LEN];
        stream.read_exact(&mut broker_home).await.unwrap();
        assert_eq!(broker_home, address.home_id);

        // The shell ends inside the window between the handshake and admission.
        broker.active.store(false, Ordering::Release);
        let body = serde_json::to_vec(&McpMutation::Remove {
            name: "late".into(),
        })
        .unwrap();
        stream.write_u32(body.len() as u32).await.unwrap();
        stream.write_all(&body).await.unwrap();
        let len = stream.read_u32().await.unwrap() as usize;
        let mut error = vec![0; len];
        stream.read_exact(&mut error).await.unwrap();
        assert_eq!(
            String::from_utf8(error).unwrap(),
            "the FutureOS sandbox shell has ended"
        );
        assert!(
            !root.join("mcp").join("mcp.json").exists(),
            "the late registration was refused, not applied"
        );
    }

    /// The answer frame is capped before it is read: a listener that announces
    /// more than the protocol allows is a failed exchange, not a body the client
    /// should try to consume.
    #[tokio::test]
    async fn an_answer_frame_past_the_limit_fails_the_exchange() {
        let _home = crate::test_support::TestHome::new();
        let root = crate::utils::future_home();
        let home_id = mcp_broker_home_id(&root);
        let tokens = [3u8; TOKEN_LEN * 2];
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut supplied = [0; TOKEN_LEN];
            stream.read_exact(&mut supplied).await.unwrap();
            assert_eq!(&supplied[..], &tokens[..TOKEN_LEN]);
            stream.write_all(&tokens[TOKEN_LEN..]).await.unwrap();
            stream.write_all(&home_id).await.unwrap();
            stream.write_u32((MAX_RESPONSE + 1) as u32).await.unwrap();
        });

        let previous = std::env::var_os(SANDBOX_MCP_BROKER_ENV);
        std::env::set_var(
            SANDBOX_MCP_BROKER_ENV,
            format!(
                "{port}:{}:{}",
                URL_SAFE_NO_PAD.encode(home_id),
                URL_SAFE_NO_PAD.encode(tokens)
            ),
        );
        assert_eq!(
            verify_mcp_broker().await.unwrap_err(),
            "could not contact the FutureOS sandbox MCP broker"
        );
        server.await.unwrap();
        crate::test_support::restore_env(SANDBOX_MCP_BROKER_ENV, &previous);
    }
}
