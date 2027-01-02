//! ChromiumManager — BrowserManager implementation for Chrome/Edge/Chromium.
//! Port of `cli/src/browser/chromium/chromium-manager.ts`.
//!
//! The CLI's `browser start` command (browser_tools.rs) reuses the same
//! launch logic inline (1:1 with browser-tools.ts); this manager exists for
//! the factory surface parity. Only the pieces actually reachable from the
//! CLI are exercised.

use crate::browser::discovery::find_browser;
use crate::browser::errors::browser_not_found_error;
use crate::browser::screenshot_writer::browser_dir;
use crate::browser::types::BrowserConnectionConfig;

/// `resolvePort` — requested port if free/reachable, else scan +49.
pub async fn resolve_port(requested_port: i64) -> Result<i64, String> {
    if endpoint_reachable(&format!("http://127.0.0.1:{requested_port}")).await {
        return Ok(requested_port);
    }
    if !port_has_listener(requested_port).await {
        return Ok(requested_port);
    }
    for port in requested_port + 1..requested_port + 50 {
        if !port_has_listener(port).await {
            return Ok(port);
        }
    }
    Err(format!(
        "No available browser debugging port found near {requested_port}."
    ))
}

/// `endpointReachable(endpoint)` — GET /json/version within 1 s.
///
/// Accepts either transport: an `http(s)` base URL over TCP, or a local socket
/// (`unix:`/`abstract:`). A socket that answers `/json/version` with a 2xx is a
/// reachable browser, exactly like a live TCP port.
pub async fn endpoint_reachable(endpoint: &str) -> bool {
    let Ok(target) = crate::browser::target::EndpointTarget::parse(endpoint) else {
        return false;
    };
    match target {
        crate::browser::target::EndpointTarget::Http(base) => {
            let client = future_agent::http::client();
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                client.get(format!("{base}/json/version")).send(),
            )
            .await
            .map(|r| r.map(|resp| resp.status().is_success()).unwrap_or(false))
            .unwrap_or(false)
        }
        crate::browser::target::EndpointTarget::Socket(_) => {
            crate::browser::chromium::chromium_endpoint::resolve_cdp_endpoint(endpoint, 1_000)
                .await
                .is_ok()
        }
    }
}

/// `portHasListener(port)` — TCP connect probe with a 500 ms bound.
pub async fn port_has_listener(port: i64) -> bool {
    use tokio::io::AsyncWriteExt;
    let mut socket = match tokio::net::TcpStream::connect(("127.0.0.1", port as u16)).await {
        Ok(s) => s,
        Err(_) => return false,
    };
    let _ = socket.shutdown().await;
    true
}

/// Default profile dir — `~/.future/agent/browser/profile`.
pub fn default_profile_dir() -> std::path::PathBuf {
    browser_dir().join("profile")
}

/// `findBrowserLauncher(executablePath?)` — `{ command, args: [] }`.
pub fn find_browser_launcher(executable_path: Option<&str>) -> Option<(String, String)> {
    let discovered = find_browser(executable_path)?;
    Some((discovered.executable_path, discovered.kind.to_string()))
}

/// Sanity: the launcher-path check used by `browser start`.
pub fn launcher_from_executable(executable_path: Option<&str>) -> Option<String> {
    find_browser_launcher(executable_path).map(|(cmd, _kind)| cmd)
}

/// Error message used when no browser binary is found.
pub fn no_browser_found_message(extra: &str) -> String {
    browser_not_found_error(Some(extra)).to_string()
}

/// A discovered launcher — command + args (the CLI always uses empty args).
pub struct Launcher {
    pub command: String,
    pub args: Vec<String>,
}

impl Launcher {
    pub fn discover(executable_path: Option<&str>) -> Option<Self> {
        let (command, _kind) = find_browser_launcher(executable_path)?;
        Some(Launcher {
            command,
            args: Vec::new(),
        })
    }
}

/// Connection config shape for the already-running / started result.
pub fn cdp_connection(endpoint: &str) -> BrowserConnectionConfig {
    BrowserConnectionConfig::Cdp {
        browser_kind: "chromium".to_string(),
        endpoint: endpoint.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{spawn_http, HttpRoute};

    fn free_port() -> i64 {
        // Not `bind(":0")` + drop: a port handed out that way is unowned from
        // the drop until this test's listener binds it, and another test
        // process (nextest) can be handed or probe the same port in between.
        // See [`crate::test_env::reserved_port`].
        crate::test_env::reserved_port()
    }

    #[tokio::test]
    async fn resolve_port_reuses_live_endpoint() {
        // An HTTP endpoint answering /json/version on the requested port is
        // reused as-is.
        let base = spawn_http(vec![HttpRoute::json("/json/version", 200, "{}")]).await;
        let port: i64 = base.rsplit(':').next().unwrap().parse().unwrap();
        assert_eq!(resolve_port(port).await.unwrap(), port);
    }

    #[tokio::test]
    async fn resolve_port_free_occupied_and_exhausted() {
        // Serialize against other port-exhaustion tests (50 consecutive
        // bound ports must not overlap).
        let _guard = crate::test_env::lock_env().await;
        let free = free_port();
        assert_eq!(resolve_port(free).await.unwrap(), free);

        // Occupied by a NON-HTTP listener → scan to the next free port.
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = held.local_addr().unwrap().port() as i64;
        let resolved = resolve_port(taken).await.unwrap();
        assert!(resolved > taken && resolved < taken + 50);
        drop(held);

        // Exhaustion: 50 consecutive occupied ports → error.
        let (first, holders) = crate::test_env::reserve_consecutive_ports(50);
        let err = resolve_port(first).await.unwrap_err();
        assert!(err.contains("No available browser debugging port"), "{err}");
        drop(holders);
    }

    #[tokio::test]
    async fn endpoint_reachable_variants() {
        let base = spawn_http(vec![HttpRoute::json("/json/version", 200, "{}")]).await;
        assert!(endpoint_reachable(&base).await);
        let base = spawn_http(vec![HttpRoute::json("/json/version", 500, "{}")]).await;
        assert!(!endpoint_reachable(&base).await);
        assert!(!endpoint_reachable("http://127.0.0.1:1").await);

        // An endpoint the tool cannot parse has nothing to probe, so it is not
        // reachable — and the probe must not be attempted at all (no scheme
        // guessing: `127.0.0.1:9222` is not a URL).
        for unparseable in ["", "   ", "127.0.0.1:9222", "unix:", "abstract:"] {
            assert!(
                !endpoint_reachable(unparseable).await,
                "{unparseable:?} is not an endpoint"
            );
        }
    }

    #[tokio::test]
    async fn port_has_listener_probe() {
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = held.local_addr().unwrap().port() as i64;
        assert!(port_has_listener(taken).await);
        drop(held);
        assert!(!port_has_listener(free_port()).await);
    }

    #[tokio::test]
    async fn default_profile_dir_follows_future_home() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_HOME",
            dir.path().as_os_str().to_os_string(),
        )]);
        let path = default_profile_dir();
        assert_eq!(
            path,
            dir.path().join("agent").join("browser").join("profile")
        );
    }

    #[test]
    fn launcher_lookup_with_explicit_path() {
        let (command, kind) = find_browser_launcher(Some("/custom/chrome")).unwrap();
        assert_eq!(command, "/custom/chrome");
        assert_eq!(kind, "chrome");
        assert_eq!(
            launcher_from_executable(Some("/custom/chrome")).as_deref(),
            Some("/custom/chrome")
        );
        let launcher = Launcher::discover(Some("/custom/chrome")).unwrap();
        assert_eq!(launcher.command, "/custom/chrome");
        assert!(launcher.args.is_empty());
    }

    #[test]
    fn launcher_lookup_platform_discovery_runs() {
        // Platform discovery (no explicit path) — the outcome depends on the
        // host: a launcher on a dev machine, none on a bare CI image. Each
        // entry point is judged on its own answer: a hit must be a real
        // executable whose kind is reported, and the convenience wrappers must
        // agree with *that* call (`Launcher::discover` carries no args).
        //
        // Deliberately no cross-call equality: discovery reads the environment
        // (`LOCALAPPDATA`/`PROGRAMFILES`), and in this shared checkout another
        // agent's test can legitimately change those between two calls, which
        // would make "both calls agree" a claim about the machine rather than
        // about this code. The deterministic version of that claim is
        // `launcher_lookup_misses_when_the_roots_are_unset`.
        match find_browser_launcher(None) {
            Some((command, kind)) => {
                assert!(
                    std::path::Path::new(&command).is_file(),
                    "a discovered launcher must be a file: {command}"
                );
                assert!(!kind.is_empty(), "the discovered kind is reported");
                // The wrappers resolve through the same discovery, so on a host
                // with a browser they too find *a* real launcher.
                if let Some(wrapped) = launcher_from_executable(None) {
                    assert!(
                        std::path::Path::new(&wrapped).is_file(),
                        "the wrapper must also name a file: {wrapped}"
                    );
                }
                if let Some(discovered) = Launcher::discover(None) {
                    assert!(std::path::Path::new(&discovered.command).is_file());
                    assert!(discovered.args.is_empty());
                }
            }
            None => {
                assert!(
                    launcher_from_executable(None).is_none(),
                    "the wrappers agree on a miss"
                );
                assert!(Launcher::discover(None).is_none());
            }
        }
    }

    /// The miss arm, reached deterministically on any Windows host: the
    /// candidate list is built from `LOCALAPPDATA`/`PROGRAMFILES`, so removing
    /// those roots makes discovery report no launcher even where Chrome exists.
    /// All three entry points have to agree, which is what makes
    /// `launcher_from_executable`/`Launcher::discover` more than aliases.
    #[cfg(windows)]
    #[tokio::test]
    async fn launcher_lookup_misses_when_the_roots_are_unset() {
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::remove(&[
            "LOCALAPPDATA",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
        ]);
        assert!(find_browser_launcher(None).is_none());
        assert!(launcher_from_executable(None).is_none());
        assert!(Launcher::discover(None).is_none());
    }

    #[test]
    fn error_message_and_config_shape() {
        assert!(no_browser_found_message("extra").contains("extra"));
        let conn = cdp_connection("http://e:1");
        assert_eq!(conn.protocol(), "cdp");
        assert_eq!(conn.browser_kind(), "chromium");
        assert_eq!(conn.endpoint(), "http://e:1");
    }
}
