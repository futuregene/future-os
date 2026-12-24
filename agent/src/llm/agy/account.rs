//! Bind inference to discovery, not to the last caller of the session pool.
//! No auth files, environment keys, persistent identifiers or status diagnostics.
use super::{bounded, command, quota};
use anyhow::{ensure, Result};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::{path::Path, process::Stdio, sync::LazyLock, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Identity {
    // The CLI can confirm this route, not the identity of a particular key.
    Api,
    Login([u8; 32]),
    // Some CLI builds confirm authentication without exposing a stable ID.
    // Never reuse a worker for such an account.
    Unidentified,
}

// Only compare a stable account field. Ignore plan, expiry, display name and
// diagnostics; never use a generic "logged in" banner as an identity.
fn login_id(out: &[u8], err: &[u8]) -> Option<Identity> {
    static SALT: LazyLock<uuid::Uuid> = LazyLock::new(uuid::Uuid::new_v4);
    let mut account_id = None;
    let mut address = None;
    for line in std::str::from_utf8(out)
        .ok()?
        .lines()
        .chain(std::str::from_utf8(err).ok()?.lines())
    {
        let lower = line
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '✓' | '✔' | '●' | '*'))
            .to_ascii_lowercase();
        let Some(field) = [
            "logged in as ",
            "logged in as:",
            "logged in:",
            "signed in as ",
            "signed in as:",
            "authenticated as ",
            "authenticated as:",
            "logged in to antigravity as ",
            "account:",
            "email:",
            "user:",
            "account id:",
            "user id:",
        ]
        .into_iter()
        .find_map(|label| lower.strip_prefix(label)) else {
            continue;
        };
        let numeric = lower.starts_with("account id:") || lower.starts_with("user id:");
        for token in field.split_ascii_whitespace() {
            let token = token.trim_matches(['<', '>', '(', ')', ',', '.']);
            let email = token.split_once('@').is_some_and(|(user, domain)| {
                !user.is_empty() && domain.contains('.') && !domain.contains('@')
            });
            if token.len() > 320
                || !(email
                    || numeric && !token.is_empty() && token.bytes().all(|c| c.is_ascii_digit()))
            {
                continue;
            }
            let digest = Sha256::new()
                .chain_update(SALT.as_bytes())
                .chain_update(token)
                .finalize();
            let found = Identity::Login(digest.into());
            let slot = if email { &mut address } else { &mut account_id };
            if slot.is_some_and(|prior| prior != found) {
                return None;
            }
            *slot = Some(found);
        }
    }
    account_id.or(address)
}

// Subscription status may refresh over the network. Keep it cancellable,
// but do not assume it will finish in the time of a local file read.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(12);
async fn login(path: &Path, cwd: &Path) -> Result<Option<Identity>> {
    let read = async {
        let mut child = command(path, cwd)
            .args(["login", "--status"])
            .stderr(Stdio::piped())
            .spawn()?;
        let (out, err) = tokio::try_join!(
            bounded(child.stdout.take().expect("piped stdout"), 16384),
            bounded(child.stderr.take().expect("piped stderr"), 16384)
        )?;
        match child.wait().await?.code() {
            Some(0) => Ok(Some(login_id(&out, &err).unwrap_or(Identity::Unidentified))),
            Some(1) => Ok(None),
            _ => anyhow::bail!("login check failed; retry"),
        }
    };
    // An inconclusive probe must prevent this send, not invalidate a healthy
    // binding or tell the user to log in again. The next send checks afresh.
    tokio::time::timeout(LOGIN_TIMEOUT, read)
        .await
        .map_err(|_| anyhow::anyhow!("login check timed out; retry"))?
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Binding {
    generation: u64,
    identity: Identity,
}

#[derive(Default)]
struct State {
    generation: u64,
    bound: Option<Binding>,
}
impl State {
    fn begin(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
    fn install(&mut self, generation: u64, identity: Identity) -> bool {
        if self.generation != generation {
            return false;
        }
        self.bound = Some(Binding {
            generation,
            identity,
        });
        true
    }
    fn check(&mut self, expected: Binding, current: Option<Identity>) -> bool {
        if self.bound != Some(expected) {
            return false;
        }
        if current != Some(expected.identity) {
            self.bound = None;
            return false;
        }
        true
    }
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
const RECHECK: &str =
    "agy account changed or could not be verified; check agy login and recheck the provider";

pub(super) fn begin() -> u64 {
    STATE.lock().begin()
}

/// Install the binding from a login probe already started alongside model and
/// usage discovery. Each CLI call may hit the network; probing serially could
/// exceed the discovery budget. `api` is only known after the usage probe.
pub(super) fn bind_probed(
    generation: u64,
    probed: Result<Option<Identity>>,
    api: bool,
) -> Result<bool> {
    let identity = if api {
        Identity::Api
    } else if let Some(id) = probed? {
        id
    } else {
        return Ok(false);
    };
    Ok(STATE.lock().install(generation, identity))
}

pub(super) async fn probe(path: &Path, cwd: &Path) -> Result<Option<Identity>> {
    login(path, cwd).await
}

impl Binding {
    pub(super) fn current() -> Result<Self> {
        STATE.lock().bound.ok_or_else(|| anyhow::anyhow!(RECHECK))
    }
    pub(super) fn reusable(self) -> bool {
        self.identity != Identity::Unidentified
    }
    pub(super) fn generation(self) -> u64 {
        self.generation
    }
    pub(super) async fn verify(self, path: &Path) -> Result<()> {
        let cwd = tempfile::tempdir()?;
        let observed = match self.identity {
            Identity::Api => quota::probe(path, cwd.path(), Duration::from_secs(3))
                .await
                .api()
                .then_some(Identity::Api),
            Identity::Login(_) | Identity::Unidentified => login(path, cwd.path()).await?,
        };
        let valid = STATE.lock().check(self, observed);
        if !valid {
            super::session::reset();
        }
        ensure!(valid, RECHECK);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_stable_unambiguous_status_fields() {
        let a = login_id(b"Logged in as Example <TEST@example.org>\nPlan: Pro", b"").unwrap();
        assert!(Some(a) == login_id(b"", b"Email: test@example.org\nExpires: tomorrow"));
        assert!(Some(a) != login_id(b"Account: next@example.org", b""));
        assert!(login_id(b"Logged in\ncontact support@example.org", b"").is_none());
        assert!(login_id(b"Account: a@example.org", b"Email: b@example.org").is_none());
        let id = login_id(b"User ID: 12345", b"").unwrap();
        assert!(Some(id) == login_id(b"Account ID: 12345\nEmail: a@example.org", b""));
        assert!(Some(a) == login_id("✓ Logged in as: test@example.org".as_bytes(), b""));
    }
    #[test]
    fn successful_authentication_without_an_identifier_does_not_share_workers() {
        let mut state = State::default();
        let gen = state.begin();
        assert!(state.install(gen, Identity::Unidentified));
        let b = state.bound.unwrap();
        assert!(!b.reusable());
        assert!(state.check(b, Some(Identity::Unidentified)));
        assert!(!state.check(b, Some(Identity::Api)));
    }
    #[test]
    fn probed_binding_uses_the_parallel_login_result_and_keeps_api_route() {
        let gen = begin();
        assert!(!bind_probed(gen, Ok(None), false).unwrap());
        assert!(STATE.lock().bound.is_none());

        let gen = begin();
        assert!(bind_probed(gen, Ok(Some(Identity::Login([7; 32]))), false).unwrap());
        assert!(STATE.lock().bound.unwrap().identity == Identity::Login([7; 32]));

        // The API-key route wins over whatever the login probe returned.
        let gen = begin();
        assert!(bind_probed(gen, Ok(None), true).unwrap());
        assert!(STATE.lock().bound.unwrap().identity == Identity::Api);

        // A failed probe surfaces its error instead of looking like sign-out.
        let gen = begin();
        assert!(bind_probed(gen, Err(anyhow::anyhow!("retry")), false).is_err());
    }
    #[test]
    fn change_is_sticky_until_new_discovery_and_old_checks_cannot_replace_it() {
        let mut state = State::default();
        let a = Identity::Login([1; 32]);
        let first = state.begin();
        assert!(state.install(first, a));
        let old = state.bound.unwrap();
        assert!(state.check(old, Some(a)));
        assert!(!state.check(old, Some(Identity::Login([2; 32]))));
        assert!(!state.check(old, Some(a)));
        let next = state.begin();
        assert!(state.install(next, Identity::Api));
        assert!(!state.install(first, a));
        assert!(!state.check(old, Some(a)));
        let api = state.bound.unwrap();
        assert!(state.check(api, Some(Identity::Api)));
        assert!(!state.check(api, None));
        assert!(state.bound.is_none());
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn failing_probe_is_distinct_from_an_explicit_sign_out() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for exit in [0, 1, 2] {
        let exe = dir.path().join(format!("agy-{exit}"));
        std::fs::write(&exe, format!("#!/bin/sh\necho private >&2\nexit {exit}\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = login(&exe, dir.path()).await;
        match exit {
            0 => assert!(matches!(result, Ok(Some(Identity::Unidentified)))),
            1 => assert!(matches!(result, Ok(None))),
            _ => assert!(!result.err().unwrap().to_string().contains("private")),
        }
    }
}
