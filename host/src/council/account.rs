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
    Ok(future_app_settings::app_dir()
        .map_err(|_| "COUNCIL_STORAGE")?
        .parent()
        .ok_or("COUNCIL_STORAGE")?
        .join("council"))
}

impl Account {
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
    let account = Account {
        scope: cache
            .as_ref()
            .filter(|old| old.path == path)
            .map(|old| old.scope.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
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
    fn account_and_platform_are_distinct_and_paths_are_opaque() {
        let dir = Path::new("council");
        let a = path_for(dir, "prod", "id:../../phone");
        assert_eq!(a.parent(), Some(dir));
        assert!(!a.to_string_lossy().contains("phone"));
        assert_ne!(a, path_for(dir, "prod", "id:b"));
        assert_ne!(a, path_for(dir, "test", "id:../../phone"));
    }
}
