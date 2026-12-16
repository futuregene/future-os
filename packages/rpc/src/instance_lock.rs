//! Shared instance-lock conflict diagnostics.
//!
//! The Agent publishes `agent-instance.json` next to its lock while it runs.
//! Both the Agent itself (on a failed `acquire`) and any client about to start
//! a local Agent (the preflight in [`crate::connection::check_instance_lock`])
//! must explain *who* holds the lock — crucial on shared-home setups (HPC login
//! and compute nodes share one FutureOS home over NFS), where the conflicting
//! process is on another machine and `kill` cannot reach it.

use std::path::Path;

/// The host name of the machine running this process, for instance metadata
/// and lock-conflict diagnostics. Empty/unavailable resolves to `None`; the
/// diagnostics degrade gracefully without it.
pub fn host_name() -> Option<String> {
    host_name_from_parts(hostname_raw(), std::env::var("COMPUTERNAME").ok())
}

#[cfg(unix)]
fn hostname_raw() -> Option<String> {
    let mut buffer = [0u8; 256];
    let length = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if length != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..end]).trim().to_string())
}

#[cfg(windows)]
fn hostname_raw() -> Option<String> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::System::WindowsProgramming::GetComputerNameW;
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    let ok: BOOL = unsafe { GetComputerNameW(buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return None;
    }
    Some(
        String::from_utf16_lossy(&buffer[..size as usize])
            .trim()
            .to_string(),
    )
}

/// Combine the OS host name and (on Windows) `COMPUTERNAME` into one
/// diagnostic value, dropping whitespace-only results. Split from
/// [`host_name`] so the composition is testable without touching the
/// environment or the OS.
fn host_name_from_parts(os_name: Option<String>, env_name: Option<String>) -> Option<String> {
    let os_name = os_name
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let env_name = env_name
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    os_name.or(env_name)
}

/// Owner identity published beside the instance lock by a running Agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceOwner {
    pub pid: Option<u32>,
    pub host: Option<String>,
    pub executable: Option<String>,
    pub version: Option<String>,
    pub grpc_addr: Option<String>,
}

/// Path of the advisory owner metadata published next to the lock.
pub fn instance_metadata_path(future_home: &Path) -> std::path::PathBuf {
    future_home.join("agent").join("agent-instance.json")
}

/// Read the owner metadata, returning `None` when it is absent or unreadable.
/// The file is advisory: callers must still treat the lock as authoritative.
pub fn read_instance_owner(future_home: &Path) -> Option<InstanceOwner> {
    let bytes = std::fs::read(instance_metadata_path(future_home)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    Some(owner_from_value(&value))
}

fn owner_from_value(value: &serde_json::Value) -> InstanceOwner {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    InstanceOwner {
        pid: value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid != 0),
        host: text("host"),
        executable: text("executable"),
        version: text("version"),
        grpc_addr: text("grpcAddr"),
    }
}

/// Whether this Agent executable is one a client may stop and replace.
///
/// The desktop app (`futureos` / FutureOS.app) owns the Agent inside its own
/// process: stopping it is not a restart the CLI can perform, so those owners
/// are refused with a quit-and-reopen instruction instead. Standalone Agent
/// hosts (`future`, `future-agent`, the retired `futureos-headless`) are safe
/// to replace because the next `future host` re-creates them.
fn executable_basename(executable: &str) -> String {
    let name = executable
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(executable)
        .to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
    name
}

pub fn owner_executable_is_restartable(executable: &str) -> bool {
    matches!(
        executable_basename(executable).as_str(),
        "future" | "future-agent" | "futureos-headless"
    )
}

/// Whether the executable belongs to the desktop app (owned GUI process).
pub fn owner_executable_is_desktop(executable: &str) -> bool {
    matches!(
        executable_basename(executable).as_str(),
        "futureos" | "futureos-desktop" | "future-desktop"
    )
}

/// Whether another process currently holds the Agent instance lock.
pub fn instance_lock_held(future_home: &Path) -> Result<bool, String> {
    let path = future_home.join("agent").join("agent-instance.lock");
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(format!(
                "cannot inspect the Agent instance lock {}: {error}",
                path.display()
            ))
        }
    };
    let mut lock = fd_lock::RwLock::new(file);
    let result = match lock.try_write() {
        Ok(_guard) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(true),
        Err(error) => Err(format!(
            "cannot inspect the Agent instance lock {}: {error}",
            path.display()
        )),
    };
    result
}

/// Whether `pid` names a live process owned by this user.
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
        unsafe { CloseHandle(handle) };
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

/// Stop a local process, first politely (SIGTERM) and then forcibly.
pub fn terminate_process(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("refusing to stop pid 0".to_string());
    }
    #[cfg(unix)]
    {
        if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == 0 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                if !process_alive(pid) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        } else if !process_alive(pid) {
            return Ok(());
        }
        if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if !process_alive(pid) {
                return Ok(());
            }
            return Err(format!("could not stop process {pid}: {error}"));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if !process_alive(pid) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // SIGKILL was delivered; the process may briefly remain as an unreaped
        // zombie reported alive by kill(pid, 0). The instance lock released on
        // exit is what proves it stopped, so `stop_local_owner` waits on that.
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        };
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            if !process_alive(pid) {
                return Ok(());
            }
            return Err(format!(
                "could not open process {pid} to stop it: {}",
                std::io::Error::last_os_error()
            ));
        }
        let terminated = unsafe { TerminateProcess(handle, 1) };
        let waited = unsafe { WaitForSingleObject(handle, 5_000) };
        unsafe { CloseHandle(handle) };
        if terminated == 0 && process_alive(pid) {
            return Err(format!(
                "could not stop process {pid}: {}",
                std::io::Error::last_os_error()
            ));
        }
        if waited != 0 && process_alive(pid) {
            return Err(format!("process {pid} did not exit after termination"));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        Err("stopping a local process is unsupported on this platform".to_string())
    }
}

/// Stop the local Agent that currently holds `future_home`'s instance lock,
/// leaving the lock free for a replacement Agent to start.
///
/// Returns `Ok(None)` when no process holds the lock (nothing to replace).
/// Refuses cross-host owners, this process, metadata-less holders and the
/// desktop app: each refusal names the executable action instead of killing
/// something that is not ours to replace.
pub fn stop_local_owner(future_home: &Path) -> Result<Option<InstanceOwner>, String> {
    if !instance_lock_held(future_home)? {
        return Ok(None);
    }
    let Some(owner) = read_instance_owner(future_home) else {
        return Err(format!(
            "a local Agent holds {} but published no owner metadata; stop that process manually \
             (restart `future host` / the FutureOS app) and retry",
            instance_metadata_path(future_home).display()
        ));
    };
    let pid = owner
        .pid
        .ok_or_else(|| "the local Agent metadata has no pid; stop it manually".to_string())?;
    if pid == std::process::id() {
        return Err("refusing to stop the Agent owned by this process".to_string());
    }
    let this_host = host_name();
    if let (Some(owner_host), Some(this_host)) = (owner.host.as_deref(), this_host.as_deref()) {
        if owner_host != this_host {
            return Err(format!(
                "the running Agent is on host {owner_host}, not this host ({this_host}); \
                 restart it on that machine"
            ));
        }
    }
    let Some(executable) = owner.executable.as_deref() else {
        return Err(format!(
            "the running Agent (pid {pid}) published no executable path; stop it manually \
             or restart `future host`"
        ));
    };
    if owner_executable_is_desktop(executable) {
        return Err(format!(
            "the running Agent belongs to the FutureOS desktop app ({executable}); \
             quit and reopen the FutureOS app so it loads the new version"
        ));
    }
    if !owner_executable_is_restartable(executable) {
        return Err(format!(
            "the running Agent (pid {pid}) is {executable}, which is not a standalone FutureOS Agent; \
             stop it manually and start `future host`"
        ));
    }
    if !process_alive(pid) {
        return Err(format!(
            "the instance lock is held but pid {pid} is not running; stop the process holding \
             the lock manually and retry"
        ));
    }
    terminate_process(pid)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        // The lock is released by the kernel when the owner exits (including a
        // not-yet-reaped zombie), so lock release is the authoritative signal.
        if !instance_lock_held(future_home)? {
            return Ok(Some(owner));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(format!(
        "stopped pid {pid} but the Agent instance lock is still held; retry or restart the machine's Future host"
    ))
}

/// Build the error shown when the instance lock is already held. The
/// metadata file published by the running owner (best-effort) identifies
/// *where* the Agent runs — crucial on shared-home setups (HPC login and
/// compute nodes share one FutureOS home over NFS), where the conflicting
/// process is on another machine and `kill` cannot reach it: the only local
/// fixes are waiting for that node's job to end or using a different home.
pub fn lock_conflict_message(lock_path: &Path, future_home: &Path) -> String {
    let owner = std::fs::read(lock_path.with_file_name("agent-instance.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    lock_conflict_message_from(
        lock_path,
        future_home,
        owner.as_ref(),
        host_name().as_deref(),
    )
}

/// [`lock_conflict_message`] with every input injected so both the same-host
/// and cross-host arms are testable without spawning processes or depending
/// on where the test runs.
fn lock_conflict_message_from(
    lock_path: &Path,
    future_home: &Path,
    owner: Option<&serde_json::Value>,
    this_host: Option<&str>,
) -> String {
    let mut message = format!(
        "Future Agent is already running for this FutureOS home (lock: {})",
        lock_path.display()
    );
    let Some(owner) = owner else {
        return message;
    };
    let pid = owner.get("pid").and_then(serde_json::Value::as_u64);
    let host = owner
        .get("host")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let executable = owner
        .get("executable")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let where_ = match (&host, pid) {
        (Some(host), Some(pid)) => format!("pid {pid} on host {host}"),
        (Some(host), None) => format!("host {host}"),
        (None, Some(pid)) => format!("pid {pid}"),
        (None, None) => String::new(),
    };
    if !where_.is_empty() {
        message.push_str(&format!("\n  held by: {where_}"));
    }
    if let Some(executable) = executable {
        message.push_str(&format!("\n  executable: {executable}"));
    }
    // A lock held on another host cannot be killed locally; only a
    // different FutureOS home (or waiting for that process to exit) helps.
    let cross_host = host
        .as_deref()
        .zip(this_host)
        .is_some_and(|(owner_host, this_host)| owner_host != this_host);
    if cross_host {
        let owner_host = host.as_deref().unwrap_or_default();
        message.push_str(&format!(
            "\n  the lock is held on a different host ({owner_host}); this machine \
             cannot stop that process — wait for it to exit, or run this Agent \
             with its own FutureOS home, e.g.:"
        ));
    } else {
        message.push_str(&format!(
            "\n  to stop it: kill {} (or close the owning app), or run this Agent \
             with its own FutureOS home, e.g.:",
            pid.map(|p| p.to_string())
                .unwrap_or_else(|| "<pid>".to_string())
        ));
    }
    message.push_str(&env_home_example(future_home));
    message.push_str(&format!(
        "\n  metadata (advisory, may be stale after a crash): {}",
        lock_path.with_file_name("agent-instance.json").display()
    ));
    message
}

/// The suggested `FUTURE_HOME` example derives a per-host sibling of the
/// current FutureOS home (`/nfs/home/.future` → `/nfs/home/.future-$(hostname)`),
/// so machines sharing one filesystem each get their own lock and state.
fn env_home_example(future_home: &Path) -> String {
    let token = host_token_example();
    let sibling = match (future_home.parent(), future_home.file_name()) {
        (Some(parent), Some(name)) => parent
            .join(format!("{}-{token}", name.to_string_lossy()))
            .to_string_lossy()
            .into_owned(),
        // No parent or file name to build a sibling from — unreachable via a
        // validated home, but the diagnostic must never fail to render.
        _ => format!("{}-{token}", future_home.display()),
    };
    if cfg!(windows) {
        // cmd cannot set a variable inline; two statements is the honest form.
        format!("\n    set FUTURE_HOME={sibling}\n    future agent")
    } else {
        format!("\n    FUTURE_HOME={sibling} future agent")
    }
}

/// Host placeholder used in the suggested `FUTURE_HOME` example. `$(hostname)`
/// is shell syntax, `%COMPUTERNAME%` is the cmd equivalent.
fn host_token_example() -> &'static str {
    if cfg!(windows) {
        "%COMPUTERNAME%"
    } else {
        "$(hostname)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_name_prefers_the_os_and_ignores_blanks() {
        assert_eq!(
            host_name_from_parts(Some("intel080".into()), None),
            Some("intel080".to_string())
        );
        assert_eq!(
            host_name_from_parts(Some("  ".into()), Some("WIN-PC".into())),
            Some("WIN-PC".to_string())
        );
        assert_eq!(host_name_from_parts(None, Some("".into())), None);
        assert_eq!(host_name_from_parts(None, None), None);
    }

    #[test]
    fn cross_host_conflict_explains_the_lock_is_out_of_reach() {
        let lock = std::path::Path::new("/nfs/home/.future/agent/agent-instance.lock");
        let home = std::path::Path::new("/nfs/home/.future");
        let owner = serde_json::json!({
            "pid": 4242,
            "host": "intel080",
            "executable": "/nfs/home/bin/future-agent",
        });
        let message = lock_conflict_message_from(lock, home, Some(&owner), Some("login01"));
        assert!(message.contains("pid 4242 on host intel080"));
        assert!(message.contains("different host"));
        assert!(message.contains("FUTURE_HOME"));
        assert!(
            !message.contains("kill 4242"),
            "must not suggest killing a remote process"
        );
    }

    #[test]
    fn same_host_conflict_suggests_killing_the_owner() {
        let lock = std::path::Path::new("/home/u/.future/agent/agent-instance.lock");
        let home = std::path::Path::new("/home/u/.future");
        let owner = serde_json::json!({"pid": 4242, "host": "intel080"});
        let message = lock_conflict_message_from(lock, home, Some(&owner), Some("intel080"));
        assert!(message.contains("held by: pid 4242 on host intel080"));
        assert!(message.contains("kill 4242"));
        assert!(message.contains("FUTURE_HOME"));
    }

    /// The suggested `FUTURE_HOME` must point at a *sibling* of the current
    /// FutureOS home (`.future-$(hostname)` next to `.future`), not the home
    /// itself with a suffix appended — `FUTURE_HOME=/h/.future.future-…` would
    /// nest the per-host home inside the shared one.
    #[test]
    fn suggested_home_is_a_per_host_sibling_of_the_current_home() {
        let home = if cfg!(windows) {
            Path::new(r"C:\nfs\home\.future")
        } else {
            Path::new("/nfs/home/.future")
        };
        let lock = home.join("agent").join("agent-instance.lock");
        let owner = serde_json::json!({"pid": 4242, "host": "intel080"});
        let message = lock_conflict_message_from(&lock, home, Some(&owner), Some("login01"));
        if cfg!(windows) {
            assert!(
                message.contains(r"set FUTURE_HOME=C:\nfs\home\.future-%COMPUTERNAME%"),
                "{message}"
            );
        } else {
            assert!(
                message.contains("FUTURE_HOME=/nfs/home/.future-$(hostname) future agent"),
                "{message}"
            );
        }
        assert!(
            !message.contains(".future.future"),
            "the suggestion must not extend the current home's name: {message}"
        );
        assert!(
            !message.contains("--home"),
            "the flag is gone; the environment variable is the only switch: {message}"
        );
    }

    #[test]
    fn owner_description_covers_host_only_pid_only_and_neither() {
        let lock = std::path::Path::new("/h/.future/agent/agent-instance.lock");
        let home = std::path::Path::new("/h/.future");

        // Host without a pid, on another host: the owner is named by host alone
        // and the cross-host wording follows (no pid is needed to explain it).
        let only_host = lock_conflict_message_from(
            lock,
            home,
            Some(&serde_json::json!({"host": "intel080"})),
            Some("login01"),
        );
        assert!(only_host.contains("held by: host intel080"), "{only_host}");
        assert!(only_host.contains("different host"), "{only_host}");

        // Pid without a host, same host as ours: the owner is named by pid, and
        // the local advice uses the pid we have.
        let only_pid = lock_conflict_message_from(
            lock,
            home,
            Some(&serde_json::json!({"pid": 7})),
            host_name().as_deref(),
        );
        assert!(only_pid.contains("held by: pid 7"), "{only_pid}");
        assert!(only_pid.contains("kill 7"), "{only_pid}");

        // Neither: there is no owner to name, so the message must not invent a
        // "held by" line — the location advice stays, with a placeholder pid.
        let neither = lock_conflict_message_from(
            lock,
            home,
            Some(&serde_json::json!({"pid": null, "host": null})),
            Some("login01"),
        );
        assert!(!neither.contains("held by:"), "{neither}");
        assert!(neither.contains("kill <pid>"), "{neither}");
    }

    #[test]
    fn missing_or_unreadable_metadata_degrades_to_the_plain_message() {
        let lock = std::path::Path::new("/h/.future/agent/agent-instance.lock");
        let home = std::path::Path::new("/h/.future");
        let message = lock_conflict_message_from(lock, home, None, Some("intel080"));
        assert_eq!(
            message,
            "Future Agent is already running for this FutureOS home (lock: /h/.future/agent/agent-instance.lock)"
        );
    }

    /// The full (non-injected) entry point reads whatever metadata sits next
    /// to the lock: a readable, owner-publishing file must be reflected in the
    /// message, and an unreadable one must degrade to the plain message.
    #[test]
    fn lock_conflict_message_reads_the_owner_metadata_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("agent-instance.lock");
        let metadata = dir.path().join("agent-instance.json");
        std::fs::write(
            &metadata,
            serde_json::json!({"pid": 4242, "host": "some-other-host"}).to_string(),
        )
        .unwrap();
        let message = lock_conflict_message(&lock, dir.path());
        assert!(
            message.contains("held by: pid 4242 on host some-other-host"),
            "{message}"
        );

        std::fs::write(&metadata, b"not json").unwrap();
        let degraded = lock_conflict_message(&lock, dir.path());
        assert!(
            degraded.starts_with("Future Agent is already running"),
            "{degraded}"
        );
        assert!(!degraded.contains("held by"), "{degraded}");
    }

    #[test]
    fn owner_metadata_and_executable_safety_rules() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_instance_owner(dir.path()).is_none());
        std::fs::create_dir_all(dir.path().join("agent")).unwrap();
        std::fs::write(
            instance_metadata_path(dir.path()),
            serde_json::json!({
                "pid": 4242,
                "host": "intel080",
                "executable": "/usr/local/bin/future",
                "version": "2.1.2",
                "grpcAddr": "127.0.0.1:50051",
            })
            .to_string(),
        )
        .unwrap();
        let owner = read_instance_owner(dir.path()).unwrap();
        assert_eq!(owner.pid, Some(4242));
        assert_eq!(owner.version.as_deref(), Some("2.1.2"));
        assert_eq!(owner.grpc_addr.as_deref(), Some("127.0.0.1:50051"));

        for restartable in [
            "/usr/local/bin/future",
            r"C:\FutureOS\future.exe",
            "/opt/futureos/future-agent",
        ] {
            assert!(
                owner_executable_is_restartable(restartable),
                "{restartable}"
            );
        }
        for desktop in [
            "/Applications/FutureOS.app/Contents/MacOS/futureos",
            r"C:\Program Files\FutureOS\futureos.exe",
        ] {
            assert!(owner_executable_is_desktop(desktop), "{desktop}");
            assert!(!owner_executable_is_restartable(desktop), "{desktop}");
        }
        assert!(!owner_executable_is_restartable("/usr/bin/python3"));
    }

    #[test]
    fn stop_local_owner_without_a_held_lock_is_a_noop() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stop_local_owner(dir.path()).unwrap(), None);
    }

    /// Child half of [`stop_local_owner_terminates_a_stale_local_agent_process`]:
    /// re-exec the test binary with the fixture home, hold the instance lock
    /// with this process's pid published as a standalone `future` Agent.
    #[cfg(unix)]
    #[test]
    fn stop_local_owner_child_holder() {
        let Ok(home) = std::env::var("FUTURE_INSTANCE_LOCK_CHILD_HOME") else {
            return;
        };
        let home = std::path::PathBuf::from(home);
        std::fs::create_dir_all(home.join("agent")).unwrap();
        let lock_path = home.join("agent").join("agent-instance.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        let mut lock = fd_lock::RwLock::new(file);
        let _guard = lock.try_write().unwrap();
        std::fs::write(
            home.join("agent").join("agent-instance.json"),
            serde_json::json!({
                "pid": std::process::id(),
                "executable": "/usr/local/bin/future",
                "version": "2.1.2",
            })
            .to_string(),
        )
        .unwrap();
        println!("INSTANCE-LOCK-READY");
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[cfg(unix)]
    #[test]
    fn stop_local_owner_terminates_a_stale_local_agent_process() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".future");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "instance_lock::tests::stop_local_owner_child_holder",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("FUTURE_INSTANCE_LOCK_CHILD_HOME", &home)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if read_instance_owner(&home).is_some() && instance_lock_held(&home).unwrap() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child never published the stale Agent metadata"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let stopped = stop_local_owner(&home)
            .unwrap()
            .expect("stale owner stopped");
        assert_eq!(stopped.pid, Some(child.id()));
        assert!(!instance_lock_held(&home).unwrap());
        let status = child.wait().unwrap();
        assert!(!status.success(), "the stale process must not exit cleanly");
    }

    #[test]
    fn stop_local_owner_refuses_desktop_cross_host_self_and_unknown_owners() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agent")).unwrap();
        let lock_path = dir.path().join("agent").join("agent-instance.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        let mut lock = fd_lock::RwLock::new(file);
        let _guard = lock.try_write().unwrap();

        let metadata = instance_metadata_path(dir.path());
        std::fs::write(
            &metadata,
            serde_json::json!({
                "pid": 4242,
                "executable": "/Applications/FutureOS.app/Contents/MacOS/futureos",
            })
            .to_string(),
        )
        .unwrap();
        let error = stop_local_owner(dir.path()).unwrap_err();
        assert!(error.contains("FutureOS desktop app"), "{error}");
        assert!(error.contains("quit and reopen"), "{error}");

        std::fs::write(
            &metadata,
            serde_json::json!({
                "pid": 4242,
                "host": "some-other-host",
                "executable": "/usr/local/bin/future",
            })
            .to_string(),
        )
        .unwrap();
        let error = stop_local_owner(dir.path()).unwrap_err();
        assert!(error.contains("some-other-host"), "{error}");
        assert!(error.contains("restart it on that machine"), "{error}");

        std::fs::write(
            &metadata,
            serde_json::json!({
                "pid": std::process::id(),
                "executable": "/usr/local/bin/future",
            })
            .to_string(),
        )
        .unwrap();
        let error = stop_local_owner(dir.path()).unwrap_err();
        assert!(error.contains("this process"), "{error}");

        std::fs::write(
            &metadata,
            serde_json::json!({
                "pid": 4242,
                "executable": "/usr/bin/python3",
            })
            .to_string(),
        )
        .unwrap();
        let error = stop_local_owner(dir.path()).unwrap_err();
        assert!(error.contains("not a standalone FutureOS Agent"), "{error}");
    }
}
