//! Never accept an account, database path, platform or clock from either client.
//! The public scope is a random, per-login handle, not a credential digest.
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::Result;
use crate::future_platform::{checked_platform_url, future_api_key};

const CACHE_AGE: Duration = Duration::from_secs(60);
static VERIFIED: LazyLock<Mutex<Option<Account>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone)]
pub(super) struct Account {
    pub(super) inbox: super::gateway::badge::Inbox,
    pub path: PathBuf,
    pub scope: String,
    stamp: [u8; 32],
    checked: Instant,
}

fn identity() -> Result<Option<(String, [u8; 32])>> {
    let key = match future_api_key() {
        Err(crate::Error::NotSignedIn) => return Ok(None),
        Err(_) => return Err("COUNCIL_AUTH_UNAVAILABLE".into()),
        Ok(key) => key,
    };
    let platform = checked_platform_url().map_err(|_| "COUNCIL_AUTH_UNAVAILABLE")?;
    let stamp = Sha256::new()
        .chain_update(platform.as_bytes())
        .chain_update([0])
        .chain_update(key.as_bytes())
        .finalize();
    Ok(Some((platform, stamp.into())))
}

fn path_for(root: &Path, platform: &str, user: &str) -> PathBuf {
    let digest = Sha256::new()
        .chain_update(platform.as_bytes())
        .chain_update([0])
        .chain_update(user.as_bytes())
        .finalize();
    root.join(format!("{digest:x}.db"))
}

fn root() -> Result<PathBuf> {
    if let Some(dir) = future_rpc::home::future_home_override() {
        return Ok(dir.join("council"));
    }
    Ok(future_app_settings::app_dir()
        .map_err(|_| "COUNCIL_STORAGE")?
        .parent()
        .ok_or("COUNCIL_STORAGE")?
        .join("council"))
}

impl Account {
    // Bind the exact URL and key sent over the wire, not a later reread.
    pub(super) fn platform_auth(&self) -> Result<(String, String)> {
        let platform = checked_platform_url().map_err(|_| super::SCOPE)?;
        let key = future_api_key().map_err(|_| super::SCOPE)?;
        let stamp: [u8; 32] = Sha256::new()
            .chain_update(platform.as_bytes())
            .chain_update([0])
            .chain_update(key.as_bytes())
            .finalize()
            .into();
        if self.stamp != stamp || self.path.parent() != Some(&root()?) {
            return Err(super::SCOPE.into());
        }
        Ok((platform, key))
    }

    pub(super) fn check(&self) -> Result<()> {
        match identity()? {
            Some((_, current)) if current == self.stamp && self.path.parent() == Some(&root()?) => {
                Ok(())
            }
            _ => Err("COUNCIL_SCOPE".into()),
        }
    }

    pub(super) fn prepare_directory(&self) -> Result<()> {
        let path = self.path.parent().ok_or("COUNCIL_STORAGE")?;
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(path)
            .map_err(|_| "COUNCIL_STORAGE")?;
        if path.is_symlink() || self.path.is_symlink() {
            return Err("COUNCIL_STORAGE".into());
        }
        Ok(())
    }
}

// The public handle survives a host restart for local drafts, but never reuses
// an old login after credential rotation. Only a salted, host-private binding
// is stored; the handle itself is random and grants no authority.
fn binding(scope: &str, stamp: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"council-login-v1")
        .chain_update(scope.as_bytes())
        .chain_update(stamp)
        .finalize()
        .into()
}

pub(super) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_login(
        id INTEGER PRIMARY KEY CHECK(id=1), scope TEXT NOT NULL, binding BLOB NOT NULL);",
    )
    .map_err(super::storage)
}

pub(super) fn remember(tx: &rusqlite::Transaction<'_>, account: &Account) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO council_login(id,scope,binding) VALUES(1,?,?)",
        rusqlite::params![
            account.scope,
            binding(&account.scope, &account.stamp).as_slice()
        ],
    )
    .map_err(super::storage)?;
    Ok(())
}

fn recover(path: &Path, stamp: &[u8; 32]) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    if !path.is_file() {
        return Ok(None);
    }
    if path.is_symlink() || path.parent().is_none_or(Path::is_symlink) {
        return Err(super::STORAGE.into());
    }
    let db = super::ledger::open(path)?;
    init(&db)?;
    if !super::enabled(&db)? {
        return Ok(None);
    }
    let old = db
        .query_row(
            "SELECT scope,binding FROM council_login WHERE id=1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()
        .map_err(super::storage)?;
    if let Some((scope, value)) = old {
        if Uuid::parse_str(&scope).is_ok() && binding(&scope, stamp).as_slice() == value {
            return Ok(Some(scope));
        }
    }
    drop(db);
    super::disable_on_logout(path)?;
    Ok(None)
}

/// Refresh once across simultaneous phone and desktop reads. No DB transaction
/// is held across the profile request. A stored key alone never proves login.
pub(super) async fn verified() -> Result<Option<Account>> {
    let mut cache = VERIFIED.lock().await;
    let Some((platform, stamp)) = identity()? else {
        if let Some(old) = cache.take() {
            super::disable_on_logout(&old.path)?;
        }
        return Ok(None);
    };
    let dir = root()?;
    if let Some(old) = cache.as_ref() {
        if old.stamp != stamp || old.path.parent() != Some(&dir) {
            super::disable_on_logout(&old.path)?;
            *cache = None;
        } else if old.checked.elapsed() < CACHE_AGE {
            return Ok(Some(old.clone()));
        }
    }
    let profile = match crate::future_login::fetch_profile().await {
        Ok(p) => p,
        Err(error) if crate::future_login::is_auth_rejection(&error) => {
            if let Some(old) = cache.take() {
                super::disable_on_logout(&old.path)?;
            }
            return Ok(None);
        }
        Err(_) => return Err("COUNCIL_AUTH_UNAVAILABLE".into()),
    };
    let user = if profile.user_id.trim().is_empty() {
        if !profile.email_verified || profile.email.trim().is_empty() {
            return Err("COUNCIL_AUTH_UNAVAILABLE".into());
        }
        format!("email:{}", profile.email.trim().to_lowercase())
    } else {
        format!("id:{}", profile.user_id)
    };
    let path = path_for(&dir, &platform, &user);
    let scope = if let Some(old) = cache.as_ref().filter(|old| old.path == path) {
        old.scope.clone()
    } else {
        let location = path.clone();
        crate::runtime::run_blocking(move || recover(&location, &stamp))
            .await
            .map_err(|_| super::STORAGE)??
            .unwrap_or_else(|| Uuid::new_v4().to_string())
    };
    let account = Account {
        inbox: cache
            .as_ref()
            .filter(|old| old.scope == scope && old.path == path)
            .map(|old| old.inbox.clone())
            .unwrap_or_default(),
        scope,
        path,
        stamp,
        checked: Instant::now(),
    };
    account.check()?;
    *cache = Some(account.clone());
    Ok(Some(account))
}

pub(crate) async fn sign_out() {
    if let Some(old) = VERIFIED.lock().await.take() {
        if super::disable_on_logout(&old.path).is_err() {
            tracing::warn!(event = "council", "Council disable on sign-out failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_preserves_draft_scope_but_changed_credentials_disarm_the_host() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db");
        let who = Account {
            inbox: Default::default(),
            path: path.clone(),
            scope: Uuid::new_v4().to_string(),
            stamp: [1; 32],
            checked: Instant::now(),
        };
        let mut db = super::super::open(&path).unwrap();
        let tx = db.transaction().unwrap();
        remember(&tx, &who).unwrap();
        tx.execute("UPDATE council_settings SET enabled=1", [])
            .unwrap();
        tx.commit().unwrap();
        assert_eq!(recover(&path, &who.stamp).unwrap(), Some(who.scope));
        assert!(recover(&path, &[2; 32]).unwrap().is_none());
        assert!(!super::super::enabled(&db).unwrap());
        assert!(recover(&path, &who.stamp).unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_login_preserves_the_same_scope_only_until_rejection() {
        use crate::{
            auth_store,
            remote::test_support::MockPlatform,
            test_support::{agent::TestHome, EnvGuard},
        };
        let home = TestHome::new("council-expiry");
        let custom = home.path().join("alternate");
        let _root = EnvGuard::set("FUTURE_HOME", custom.as_os_str());
        let server = MockPlatform::start().await;
        auth_store::set_future_login("expiring", &format!("{}/api", server.url())).unwrap();
        let profile = "/client/v1/account/profile";
        for _ in 0..2 {
            server.push(
                profile,
                200,
                serde_json::json!({"user_id":"same","email":""}),
            );
        }
        let first = verified().await.unwrap().unwrap();
        assert!(first.path.starts_with(custom.join("council")));
        first.prepare_directory().unwrap();
        let db = super::super::open(&first.path).unwrap();
        db.execute("UPDATE council_settings SET enabled=1", [])
            .unwrap();
        VERIFIED.lock().await.as_mut().unwrap().checked -= CACHE_AGE;
        assert_eq!(verified().await.unwrap().unwrap().scope, first.scope);
        assert!(super::super::enabled(&db).unwrap());
        VERIFIED.lock().await.as_mut().unwrap().checked -= CACHE_AGE;
        server.push(profile, 401, serde_json::json!({}));
        assert!(verified().await.unwrap().is_none());
        assert!(!super::super::enabled(&db).unwrap());
        assert!(VERIFIED.lock().await.is_none());
    }

    #[test]
    fn account_and_platform_are_distinct_and_paths_are_opaque() {
        let dir = Path::new("council");
        let a = path_for(dir, "prod", "id:../../phone");
        assert_eq!(a.parent(), Some(dir));
        assert!(!a.to_string_lossy().contains("phone"));
        assert_ne!(a, path_for(dir, "prod", "id:b"));
        assert_ne!(a, path_for(dir, "test", "id:../../phone"));
    }
}
