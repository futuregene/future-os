//! HTTP clients with the process TLS provider initialized before construction.
//!
//! Reqwest 0.13's `rustls-no-provider` requires explicit initialization, even
//! when Ring is the only compiled provider. Keep this at client construction
//! so library consumers and standalone tests do not depend on entry-point order.
//!
//! This lives in its own crate because the provider choice has to be made once
//! for the whole tree: the Agent needs it, the application host needs it, and
//! the TUI's update check needs it without linking either of them. A caller
//! that installed the provider by hand would be re-deciding Ring versus another
//! backend, and the two decisions would drift apart silently.
//!
//! The same reasoning applies to name resolution: [`dns`] decides once per
//! process whether hostnames go through the system resolver or a configured
//! nameserver, and every builder below attaches that decision. A component that
//! built its own client would silently resolve the other way.
//!
//! Trust follows the same rule, through [`tls`]: Reqwest's own default is
//! `rustls-platform-verifier`, which panics inside the handshake on a target
//! that never initialized it (Android, from a native process). Builders here
//! therefore pin the trust source instead of inheriting that default.

/// Install Ring unless an entry point already selected a process provider.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Start an HTTP client builder. Callers retain their own trust, proxy,
/// authentication and timeout settings.
pub fn client_builder() -> reqwest::ClientBuilder {
    install_tls_provider();
    pin_trust(dns::attach(reqwest::Client::builder()))
}

/// Pin the trust source Reqwest's default would otherwise pick, when that
/// default is unusable.
///
/// Where the platform store is available this is a no-op: Reqwest already
/// verifies through it and grows it with `add_root_certificate`, which a
/// preconfigured config would replace wholesale (the relay CA is added that
/// way). Where it is not — Android from a native process — the default is the
/// platform verifier, which panics on first use, so the configuration is fixed
/// here instead. Decided at run time from [`tls::trust_source`] rather than by
/// `cfg`, so the same code is type-checked and tested on every target.
///
/// Public because a crate that builds its own `reqwest` client outside this
/// module (the channel bridge does, for its own timeouts and user agent) would
/// otherwise inherit the default and hit the same panic.
pub fn pin_trust(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match tls::trust_source() {
        tls::TrustSource::Platform => builder,
        tls::TrustSource::BundledRoots => builder.use_preconfigured_tls(tls::client_tls_config()),
    }
}

/// Construct a client with Reqwest's default settings.
pub fn client() -> reqwest::Client {
    client_builder().build().expect("initialize HTTP client")
}

/// Send a one-off GET with the same TLS initialization as a reusable client.
pub async fn get(url: impl reqwest::IntoUrl) -> reqwest::Result<reqwest::Response> {
    client().get(url).send().await
}

pub mod blocking {
    /// Start a blocking HTTP client builder with the process provider ready.
    pub fn client_builder() -> reqwest::blocking::ClientBuilder {
        super::install_tls_provider();
        pin_trust(super::dns::attach_blocking(
            reqwest::blocking::Client::builder(),
        ))
    }

    /// Pin the trust source, exactly as the async builder does. Public for the
    /// same reason: a blocking client built elsewhere in the tree must not
    /// inherit Reqwest's default verifier.
    pub fn pin_trust(
        builder: reqwest::blocking::ClientBuilder,
    ) -> reqwest::blocking::ClientBuilder {
        match super::tls::trust_source() {
            super::tls::TrustSource::Platform => builder,
            super::tls::TrustSource::BundledRoots => {
                builder.use_preconfigured_tls(super::tls::client_tls_config())
            }
        }
    }

    /// Construct a blocking client with Reqwest's default settings.
    pub fn client() -> reqwest::blocking::Client {
        client_builder()
            .build()
            .expect("initialize blocking HTTP client")
    }
}

pub mod dns;
pub mod tls;
