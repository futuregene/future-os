//! Which trust store this process's TLS clients verify certificates against.
//!
//! Reqwest 0.13 with `rustls-no-provider` and no roots feature verifies through
//! `rustls-platform-verifier` by default. On Android that backend is only
//! usable after the embedding application hands it a JNI `Env` and `Context`
//! (`rustls_platform_verifier::android::init_with_env` / `init_with_runtime`).
//! A native CLI or agent process never receives one, and the crate does not
//! report the omission — it panics on the first certificate verification
//! (`Expect rustls-platform-verifier to be initialized`, `android.rs`), which in
//! a release build aborts the process from inside the TLS handshake with a
//! stripped stack and nothing loggable.
//!
//! So the trust source is decided *before* any client is built. Android, which
//! cannot initialize the platform verifier, verifies against the Mozilla root
//! program compiled into the binary; every other target keeps the OS store
//! through the platform verifier. Asking for the platform verifier where it
//! cannot work is [`TlsError::PlatformUnavailable`], never a panic.

use std::sync::Arc;

/// Where TLS clients take their trust anchors from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustSource {
    /// The operating system's trust store, through `rustls-platform-verifier`.
    Platform,
    /// The Mozilla root program bundled at build time (`webpki-roots`).
    BundledRoots,
}

/// Why a client TLS configuration could not be built.
///
/// Present so that a target without a usable platform verifier gets an error a
/// caller can log, instead of the platform verifier's own panic.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("the platform certificate verifier is unavailable in this process: {0}")]
    PlatformUnavailable(&'static str),
    #[error("the platform certificate verifier could not be built: {0}")]
    Platform(#[from] rustls::Error),
}

/// Why Android cannot use the platform verifier from this process. Kept next to
/// the error so the message says what the embedding application would have had
/// to do.
const ANDROID_PLATFORM_VERIFIER: &str = "Android's verifier needs a JNI Env and Context from the \
embedding application (rustls_platform_verifier::android::init_with_env); a CLI or agent process \
is never given one, and the verifier panics on its first use when it is uninitialized";

/// Whether the OS trust store can be used from this process.
///
/// Android is the one target where it cannot: see the module documentation.
pub fn platform_verifier_available() -> bool {
    platform_verifier_usable(cfg!(target_os = "android"))
}

/// The availability rule with the target injected, so both answers are tested
/// on any host instead of only in an Android build.
fn platform_verifier_usable(on_android: bool) -> bool {
    !on_android
}

/// The trust source this process uses.
pub fn trust_source() -> TrustSource {
    trust_source_for(platform_verifier_available())
}

/// The policy with availability injected: the platform store when it is usable,
/// otherwise the bundled root program.
fn trust_source_for(platform_available: bool) -> TrustSource {
    if platform_available {
        TrustSource::Platform
    } else {
        TrustSource::BundledRoots
    }
}

/// A client configuration that verifies against the OS trust store.
///
/// On a target where the platform verifier cannot be initialized this returns
/// [`TlsError::PlatformUnavailable`] without touching the verifier — the call
/// that would panic.
pub fn platform_verifier_config() -> Result<rustls::ClientConfig, TlsError> {
    platform_verifier_config_with(platform_verifier_available)
}

fn platform_verifier_config_with(
    available: impl FnOnce() -> bool,
) -> Result<rustls::ClientConfig, TlsError> {
    if !available() {
        return Err(TlsError::PlatformUnavailable(ANDROID_PLATFORM_VERIFIER));
    }
    crate::install_tls_provider();
    use rustls_platform_verifier::BuilderVerifierExt;
    Ok(rustls::ClientConfig::builder()
        .with_platform_verifier()?
        .with_no_client_auth())
}

/// The bundled root program, as a rustls store.
pub fn bundled_roots() -> rustls::RootCertStore {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}

/// A client configuration that verifies against the bundled Mozilla roots.
pub fn bundled_roots_config() -> rustls::ClientConfig {
    crate::install_tls_provider();
    rustls::ClientConfig::builder()
        .with_root_certificates(bundled_roots())
        .with_no_client_auth()
}

/// The client configuration this process should use: the OS store where it
/// works, the bundled roots where it cannot, and a warning if the platform
/// verifier was expected to work but failed to build.
pub fn client_tls_config() -> rustls::ClientConfig {
    tls_config_with(platform_verifier_available).0
}

fn tls_config_with(available: impl FnOnce() -> bool) -> (rustls::ClientConfig, TrustSource) {
    let source = trust_source_for(available());
    match source {
        TrustSource::Platform => match platform_verifier_config_with(|| true) {
            Ok(config) => (config, TrustSource::Platform),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "TLS: the platform certificate verifier failed; \
                     verifying against the bundled Mozilla roots instead"
                );
                (bundled_roots_config(), TrustSource::BundledRoots)
            }
        },
        TrustSource::BundledRoots => {
            tracing::debug!(
                "TLS: verifying against the bundled Mozilla roots; \
                 this target has no usable platform trust store"
            );
            (bundled_roots_config(), TrustSource::BundledRoots)
        }
    }
}

/// An `Arc`-shared client configuration, for connectors that want one.
pub fn client_tls_config_shared() -> Arc<rustls::ClientConfig> {
    Arc::new(client_tls_config())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The availability rule is compiled into the target. This assertion holds
    /// on an Android build — the one that used to panic — and on every host.
    #[test]
    fn android_is_the_only_target_without_a_platform_trust_store() {
        assert_eq!(
            platform_verifier_available(),
            !cfg!(target_os = "android"),
            "the platform verifier is only usable off Android"
        );
        assert_eq!(
            trust_source(),
            if cfg!(target_os = "android") {
                TrustSource::BundledRoots
            } else {
                TrustSource::Platform
            }
        );
        assert!(!platform_verifier_usable(true), "Android has no OS store");
        assert!(
            platform_verifier_usable(false),
            "every other target has one"
        );
    }

    /// The uninitialized-platform path returns a recordable error. The old
    /// behaviour was a panic raised inside the crate on first verification.
    #[test]
    fn an_uninitialized_platform_verifier_is_an_error_not_a_panic() {
        let error = platform_verifier_config_with(|| false)
            .expect_err("an unavailable platform verifier is an error");
        let text = error.to_string();
        assert!(
            text.contains("platform certificate verifier is unavailable"),
            "{text}"
        );
        assert!(
            text.contains("JNI"),
            "the message must say what is missing: {text}"
        );
        assert!(text.contains("Android"), "{text}");
    }

    /// Where the platform store is unusable, the policy picks the bundled roots
    /// and never reaches the verifier call.
    #[test]
    fn an_unusable_platform_verifier_falls_back_to_the_bundled_roots() {
        assert_eq!(trust_source_for(false), TrustSource::BundledRoots);
        assert_eq!(trust_source_for(true), TrustSource::Platform);

        let (config, source) = tls_config_with(|| false);
        assert_eq!(source, TrustSource::BundledRoots);
        // The configuration is real: it carries a crypto provider and no ALPN
        // preference of its own (the caller's client adds what it speaks).
        assert!(config.alpn_protocols.is_empty());
        assert!(!config.crypto_provider().kx_groups.is_empty());
    }

    /// The bundled-root configuration verifies against the Mozilla root
    /// program, so a public name still verifies on the fallback path.
    #[test]
    fn the_bundled_roots_configuration_carries_the_root_program() {
        assert!(
            !bundled_roots().is_empty(),
            "the bundled root store must hold anchors"
        );
        let config = bundled_roots_config();
        assert!(config.alpn_protocols.is_empty());
        assert!(!config.crypto_provider().kx_groups.is_empty());
    }
}
