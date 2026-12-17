//! TLS config helpers that use the platform's native certificate verifier
//! (macOS Security framework, Windows Schannel, etc.) instead of only the
//! Mozilla root store bundled with webpki-roots.  Feishu and DingTalk use
//! Chinese CA certificates that may not be in the Mozilla trust store.
//!
//! Which trust store is usable is decided in [`future_http::tls`], because the
//! same decision governs the Agent's and the CLI's own clients and must not be
//! made twice: on Android the platform verifier cannot be initialized from a
//! native process and panics inside the handshake, so that target verifies
//! against the bundled roots instead.

use std::sync::Arc;

/// Default trust configuration, with Ring initialized before Reqwest 0.13.
///
/// The trust source is pinned here too: a bare `reqwest::Client::builder()`
/// inherits `rustls-platform-verifier`, which panics inside the handshake on a
/// target that never initialized it (see [`future_http::tls`]).
pub(crate) fn default_client_builder() -> reqwest::ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    future_http::pin_trust(reqwest::Client::builder())
}

#[cfg(test)]
pub(crate) fn default_client() -> reqwest::Client {
    default_client_builder()
        .build()
        .expect("initialize HTTP client")
}

#[cfg(test)]
pub(crate) async fn default_get(url: impl reqwest::IntoUrl) -> reqwest::Result<reqwest::Response> {
    default_client().get(url).send().await
}

/// Build a `reqwest::Client` that trusts the platform certificate store.
pub fn http_client() -> reqwest::Client {
    http_client_builder()
        .build()
        .expect("build reqwest client with platform verifier")
}

/// Return a pre-configured `reqwest::ClientBuilder` with the platform
/// certificate verifier.  Callers can add timeouts, proxies, etc. before
/// calling `.build()`.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    default_client_builder()
}

/// Build a `tokio_tungstenite::Connector` that trusts the platform
/// certificate store.  Pass to `connect_async_tls_with_config`.
pub fn ws_connector() -> tokio_tungstenite::Connector {
    tokio_tungstenite::Connector::Rustls(Arc::new(future_http::tls::client_tls_config()))
}

/// Create a `rustls::ClientConfig` that verifies certificates using the
/// platform's native trust store (macOS Security framework, Windows
/// Schannel, Android cert store, etc.) — or the bundled Mozilla roots on a
/// target where that store cannot be initialized.
///
/// Never panics and never returns a configuration that panics on first
/// verification: [`future_http::tls::platform_verifier_config`] is the fallible
/// form, and this is the policy that avoids it where it cannot work.
fn platform_tls_config() -> rustls::ClientConfig {
    future_http::tls::client_tls_config()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Install the process-level rustls provider (production does this in
    /// `run()`); idempotent — a second install returns Err we ignore.
    fn ensure_provider() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    #[test]
    fn http_client_builds() {
        ensure_provider();
        let client = http_client();
        // A built client is usable for requests (no panic, correct type).
        let req = client.get("http://127.0.0.1/").build();
        assert!(req.is_ok());
    }

    #[test]
    fn http_client_builder_builds() {
        ensure_provider();
        let builder = http_client_builder();
        let client = builder.build().expect("build client");
        let req = client.post("http://127.0.0.1/").build();
        assert!(req.is_ok());
    }

    #[test]
    fn ws_connector_is_rustls() {
        ensure_provider();
        let connector = ws_connector();
        assert!(matches!(connector, tokio_tungstenite::Connector::Rustls(_)));
    }

    #[test]
    fn platform_tls_config_builds() {
        ensure_provider();
        // Directly exercises the trust decision this crate hands to its clients.
        let _config = platform_tls_config();
    }

    /// The channel clients take the trust decision from `future-http` instead of
    /// asking for the platform verifier themselves: on Android that request is
    /// an error (`TlsError::PlatformUnavailable`), and the old code turned it
    /// into a panic inside the first handshake.
    #[test]
    fn the_trust_decision_comes_from_the_shared_policy() {
        ensure_provider();
        let expected = if cfg!(target_os = "android") {
            "BundledRoots"
        } else {
            "Platform"
        };
        assert_eq!(format!("{:?}", future_http::tls::trust_source()), expected);
    }
}
