//! Migrated controller retry/timeout/watch policy tests, without application state.
use super::{is_request_timeout, should_renew_on_refusal, should_retry_connect, visibility_change};

/// A refused credential is answered by **one renewal**, and a fresh grant that
/// is refused too is believed.
///
/// This is the decision the 2026-12-14 log needed and did not get: the relay
/// refused the lapsed grant (`authorization violation`, then `max reconnection
/// attempts reached (attempts=2, max_reconnects=1)`), and the client treated the
/// verdict as final — no mint, no reconnect. The mint is the only thing that can
/// turn a lapsed grant back into a usable one, so it is tried before the refusal
/// is read as a property of the pairing; and it is tried *once*, because a
/// second refusal of a credential the platform just issued is not about age —
/// which is `connect_attempt`'s shape (one mint, then one connect), not
/// something this predicate decides.
#[test]
fn a_refused_credential_is_renewed_once_before_it_is_believed() {
    let refused = crate::Error::RemoteAuthorization(
        "Failed to connect to NATS: authorization violation".into(),
    );
    let transport = crate::Error::RemoteTransport("Failed to connect to NATS: timed out".into());
    let other = crate::Error::Message("remote_secure_channel_invalid (invitation)".into());

    assert!(
        should_renew_on_refusal(&refused),
        "a refused grant is the credential's age until a fresh one says otherwise"
    );
    assert!(!should_renew_on_refusal(&transport));
    assert!(!should_renew_on_refusal(&other));
}

/// The refusal ladder is a rung-by-rung backoff that stops rising, so a
/// permanently refused pairing costs a handful of mints per hour instead of a
/// hot loop — and it never ends in silence: the warning is said at
/// `REFUSALS_BEFORE_WARNING`, one rung before the cap, while retrying continues.
#[test]
fn the_refusal_ladder_rises_then_holds_a_ceiling() {
    use super::{refusal_rung_secs, REFUSALS_BEFORE_WARNING};

    let rungs: Vec<u64> = (1..=8).map(refusal_rung_secs).collect();
    assert_eq!(rungs, vec![5, 15, 60, 300, 600, 600, 600, 600]);
    assert!(
        rungs.windows(2).all(|pair| pair[1] >= pair[0]),
        "a ladder that ever shortens would hammer a relay that is already refusing"
    );
    assert_eq!(
        refusal_rung_secs(REFUSALS_BEFORE_WARNING),
        *rungs.last().expect("the ladder has rungs"),
        "the warning is said on the capped rung, where the loop settles"
    );
}

/// The line that has to exist before a refused link can look abandoned: the
/// reason, the pace it will keep going at, and the one action that ends it.
///
/// The 2026-12-14 log had none of these — a `return` with no line at all — so a
/// client that had given up was indistinguishable from one that was still
/// reconnecting.
#[test]
fn the_warning_before_a_stuck_refusal_says_the_reason_and_the_way_out() {
    use super::{refusal_rung_secs, refusal_warning, REFUSALS_BEFORE_WARNING};

    let refused = crate::Error::RemoteAuthorization(
        "authorization violation; renewing it failed: HTTP 404".into(),
    );
    let line = refusal_warning("desktop_x", REFUSALS_BEFORE_WARNING, &refused);
    assert!(line.contains("desktop_x"), "name the host: {line}");
    assert!(
        line.contains("renewing it failed: HTTP 404"),
        "name what actually failed, not just that something did: {line}"
    );
    assert!(
        line.contains(&format!(
            "every {}s",
            refusal_rung_secs(REFUSALS_BEFORE_WARNING)
        )),
        "say how often it will keep trying: {line}"
    );
    assert!(
        line.contains("re-pair this device"),
        "say what the reader can do about it: {line}"
    );
}

/// The decision itself, every combination — the three conditions are each
/// load-bearing, and a fixture cannot produce a rejected credential or a
/// user-stopped host on demand.
#[test]
fn connect_retry_policy_is_transient_and_not_stopped_and_not_already_retrying() {
    let transient = crate::Error::RemoteTransport("Failed to connect to NATS: x".into());
    let permanent = crate::Error::RemoteAuthorization("Failed to connect to NATS: x".into());
    let other_fault = crate::Error::Message("no such host".into());

    // The one case that retries.
    assert!(should_retry_connect(&transient, false, false));
    // A refused credential never does: the pairing, not the network, is wrong.
    assert!(!should_retry_connect(&permanent, false, false));
    // Anything that is not a transport fault is not the network either.
    assert!(!should_retry_connect(&other_fault, false, false));
    // A host the user disconnected stays disconnected.
    assert!(!should_retry_connect(&transient, true, false));
    // The loop's own `resume` comes through here; it must not spawn a second loop.
    assert!(!should_retry_connect(&transient, false, true));
}

/// The Noise handshake leg's two failures land on opposite sides of the retry
/// decision, and that is the whole point of `classify_connect_error` existing
/// for the socket leg: a handshake that **timed out** is the network, a
/// handshake the host **refused** is the pairing.
///
/// Pinned rather than inferred (the todo for this section asked for exactly
/// that). The three messages are the ones the code really produces
/// (`session::handshake`'s `exchange`): the outer budget's own timeout, the
/// `async-nats` inner one, and the refusal that carries the host's `detail`.
#[test]
fn handshake_failures_are_retried_only_when_they_are_timeouts() {
    let outer_timeout = crate::Error::RemoteTransport("Remote handshake timed out".into());
    let inner_timeout = crate::Error::RemoteTransport(
        "Remote handshake failed: request timed out: deadline has elapsed".into(),
    );
    let refused = crate::Error::Message("remote_secure_channel_invalid (invitation)".into());

    // A handshake that timed out is transient: the host may have been busy.
    assert!(
        should_retry_connect(&outer_timeout, false, false),
        "an expired handshake budget is the network, not the pairing"
    );
    assert!(
        should_retry_connect(&inner_timeout, false, false),
        "the library's inner timeout is the same kind of failure"
    );
    // A handshake the host refused is not: the invitation, the pin or the
    // credential is wrong, and retrying would repeat a refusal forever while
    // hiding the re-pair the user has to do.
    assert!(
        !should_retry_connect(&refused, false, false),
        "a refused handshake must not be retried"
    );
    // And neither is retried once the user has stopped the host.
    assert!(!should_retry_connect(&outer_timeout, true, false));
}

/// `is_request_timeout` answers for *request* legs only, which is what its
/// callers rely on.
///
/// The handshake rows are the reason this test exists: the Noise leg's inner
/// timeout contains the request phrase verbatim, so a bare substring match said
/// "yes" for a handshake. Nothing calls it with one today (handshake errors come
/// out of `connect_with_emitter`, not from a live connection's request path), and
/// this pins that a future caller cannot get the wrong answer either.
#[test]
fn request_timeouts_are_request_legs_only() {
    let transport = |message: &str| crate::Error::RemoteTransport(message.to_string());

    // The two request-leg shapes: yes.
    assert!(is_request_timeout(&transport("Remote request timed out")));
    assert!(is_request_timeout(&transport(
        "Remote request failed: request timed out: deadline has elapsed"
    )));
    // The handshake leg's inner timeout carries the same phrase: no.
    assert!(!is_request_timeout(&transport(
        "Remote handshake failed: request timed out: deadline has elapsed"
    )));
    // The socket-connect leg: no (there is no session to probe).
    assert!(!is_request_timeout(&transport(
        "Failed to connect to NATS: timed out"
    )));
    // Anything that is not a transport fault: no.
    assert!(!is_request_timeout(&crate::Error::Message(
        "request timed out".into()
    )));
}

/// Once every visibility sender is gone the lane can never move again, so the
/// future must **park** rather than return a lane or spin. That is the state a
/// test reset leaves behind (it replaces the runtime map holding the senders),
/// and a loop that kept re-polling there would burn a core for nothing.
#[tokio::test(start_paused = true)]
async fn a_closed_visibility_watch_parks_instead_of_yielding_a_lane() {
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<String>);
    drop(sender);

    let outcome = tokio::time::timeout(
        std::time::Duration::from_millis(150),
        visibility_change(&mut receiver),
    )
    .await;

    assert!(
        outcome.is_err(),
        "a closed watch must park forever, not hand back a lane: {outcome:?}"
    );
}
