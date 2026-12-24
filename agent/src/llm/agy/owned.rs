//! A cleanup lease is issued only for an exact, newly created UUID from this
//! child's private startup log. No scanning, prefix matching or native resume.
use super::{bounded, command};
use anyhow::{ensure, Context, Result};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};
use tokio::{process::Child, time::timeout};

fn created(log: &str, id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.get_version_num() == 4 && v.to_string() == id)
        && log.lines().any(|line| {
            line.trim_end()
                .ends_with("Creating new cascade trajectory (agentScript=true)")
        })
        && log
            .lines()
            .filter_map(|line| {
                line.split_once("] Created conversation ")?
                    .1
                    .split_whitespace()
                    .next()
            })
            .eq([id])
        && !log.contains("agentScript=false")
        && !log.contains("not found, falling back to default")
}

pub(super) struct Owned {
    child: Option<Child>,
    pub(super) pipe: Option<super::acp::Pipe>,
    pub(super) supports_close: bool,
    exe: PathBuf,
    modified: SystemTime,
    id: String,
    home: PathBuf,
}
impl Owned {
    pub fn new(child: Child, exe: &Path, log: &[u8], id: &str) -> Result<Self> {
        ensure!(
            created(&String::from_utf8_lossy(log), id),
            "agy could not confirm ownership of the new isolated conversation"
        );
        Ok(Self {
            child: Some(child),
            pipe: None,
            supports_close: false,
            exe: exe.to_owned(),
            modified: std::fs::metadata(exe)?.modified()?,
            id: id.to_owned(),
            home: crate::utils::home_dir(),
        })
    }
    pub fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
}

async fn clean(exe: &Path, id: &str, home: &Path, modified: SystemTime) -> Result<()> {
    ensure!(
        crate::utils::home_dir() == home && std::fs::metadata(exe)?.modified()? == modified,
        "agy installation changed"
    );
    let mut probe = command(exe, home)
        .args(["conversations", "clean", "--dry-run", id])
        .spawn()?;
    let data = bounded(probe.stdout.take().context("cleanup probe")?, 65536).await?;
    let report = std::str::from_utf8(&data)?;
    ensure!(
        probe.wait().await?.success()
            && report.starts_with("Matched 1 conversation(s) to delete ")
            && report
                .lines()
                .any(|l| l.split_whitespace().next() == Some(id)),
        "agy cleanup not confirmed"
    );
    let status = command(exe, home)
        .args(["conversations", "clean", "--yes", id])
        .stdout(Stdio::null())
        .status()
        .await?;
    ensure!(status.success(), "agy cleanup failed");
    Ok(())
}
impl Drop for Owned {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let pipe = self.pipe.take().filter(|_| self.supports_close);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let id = std::mem::take(&mut self.id);
        let exe = std::mem::take(&mut self.exe);
        let home = std::mem::take(&mut self.home);
        let modified = self.modified;
        let work = crate::service::work::process_child_work();
        runtime.spawn(async move {
            let _work = work;
            let finish = async {
                // Closing an ACP session releases its locks but does not remove its database.
                // Bound the entire handshake including child exit. kill_on_drop is still armed.
                let graceful = async {
                    let Some(pipe) = pipe else {
                        return false;
                    };
                    if pipe.close().await.is_err() {
                        return false;
                    }
                    child.wait().await.is_ok()
                };
                if matches!(
                    timeout(Duration::from_millis(1500), graceful).await,
                    Ok(true)
                ) {
                    tracing::debug!("Antigravity acknowledged session/close and exited");
                } else {
                    let _ = child.start_kill();
                    child.wait().await?;
                }
                // agy may briefly report an active conversation after the process exits.
                if clean(&exe, &id, &home, modified).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    clean(&exe, &id, &home, modified).await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            if !matches!(timeout(Duration::from_secs(6), finish).await, Ok(Ok(()))) {
                tracing::warn!("Antigravity could not confirm cleanup of a temporary conversation");
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_exact_new_private_conversation_can_be_cleaned() {
        let id = uuid::Uuid::new_v4().to_string();
        let line=format!("server] Creating new cascade trajectory (agentScript=true)\nserver] Created conversation {id} (backend=local)\n");
        assert!(created(&line, &id));
        for bad in ["", "--yes", &id[..8], &uuid::Uuid::new_v4().to_string()] {
            assert!(!created(&line, bad));
        }
        assert!(!created(&line.repeat(2), &id));
        assert!(!created(&line.replace("true", "false"), &id));
        assert!(!created(&line.replace("Created", "Loaded"), &id));
    }
}
