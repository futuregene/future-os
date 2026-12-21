use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const REQUIRED_BWRAP_OPTIONS: &[&str] = &[
    "--args",
    "--new-session",
    "--die-with-parent",
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--cap-drop",
    "--ro-bind",
    "--bind",
    "--chdir",
    "--dev",
    "--proc",
];

// Compatibility is established by required options and runtime probes, not a
// version floor: distribution packages may backport individual features.
pub const READ_PROTECTION_OPTIONS: &[&str] = &["--perms", "--tmpfs"];

pub const BASELINE_BWRAP_ARGS: &[&str] = &[
    "--new-session",
    "--die-with-parent",
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--cap-drop",
    "ALL",
    "--ro-bind",
    "/",
    "/",
    "--bind",
    "/tmp",
    "/tmp",
    "--chdir",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--",
    "/bin/sh",
    "-c",
    concat!(
        "d=$(mktemp -d /tmp/future-bwrap-probe.XXXXXXXX) || exit 1; ",
        "trap 'rm -rf \"$d\"' EXIT; touch \"$d/write\" || exit 1; ",
        "found=0; while read -r id parent device root point options rest; do ",
        "if [ \"$point\" = / ]; then case ,$options, in *,ro,*) found=1;; esac; fi; ",
        "done < /proc/self/mountinfo; [ \"$found\" = 1 ] || exit 1; ",
        "while read -r key value rest; do case $key in CapEff:|CapPrm:) ",
        "[ \"$value\" = 0000000000000000 ] || exit 1;; esac; done < /proc/self/status",
    ),
];

/// Check the mode-000 directory mask used by production read protection.
/// Failure only disables read protection; the write baseline remains required.
const READ_PROTECTION_BWRAP_ARGS: &[&str] = &[
    "--new-session",
    "--die-with-parent",
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--cap-drop",
    "ALL",
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--perms",
    "000",
    "--tmpfs",
    "/tmp",
    "--chdir",
    "/",
    "--",
    "/bin/sh",
    "-c",
    "test ! -r /tmp && test ! -x /tmp && test ! -w /tmp",
];

const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxSandboxProbeCode {
    Available,
    AvailableWriteOnly,
    PlatformNotLinux,
    BinaryMissing,
    PathRejected,
    BinaryInvalid,
    VersionUnreadable,
    VersionTooOld,
    RequiredFeatureMissing,
    UserNamespaceDisabled,
    ProcMountRestricted,
    ProbeTimeout,
    ProbeFailed,
    BinaryIdentityChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BwrapIdentity {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub modified_nanos: u128,
}

impl BwrapIdentity {
    fn from_metadata(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(unix)]
        let (device, inode) = (metadata.dev(), metadata.ino());
        #[cfg(not(unix))]
        let (device, inode) = (0, 0);
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos());
        Self {
            device,
            inode,
            size: metadata.len(),
            modified_nanos,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxSandboxCapabilities {
    pub write_protection: bool,
    pub read_protection: bool,
    pub user_namespace: bool,
    pub pid_namespace: bool,
    pub ipc_namespace: bool,
    pub read_only_root: bool,
    pub fresh_proc: bool,
    pub minimal_dev: bool,
    pub capability_drop: bool,
    pub network_isolation: bool,
    pub dynamic_glob_protection: bool,
}

impl LinuxSandboxCapabilities {
    pub(crate) fn baseline(read_protection: bool) -> Self {
        Self {
            write_protection: true,
            read_protection,
            user_namespace: true,
            pid_namespace: true,
            ipc_namespace: true,
            read_only_root: true,
            fresh_proc: true,
            minimal_dev: true,
            capability_drop: true,
            network_isolation: false,
            dynamic_glob_protection: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxSandboxProbe {
    pub available: bool,
    pub code: LinuxSandboxProbeCode,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub identity: Option<BwrapIdentity>,
    pub capabilities: Option<LinuxSandboxCapabilities>,
    pub expires_at_unix_ms: Option<u128>,
    #[serde(skip)]
    pub(crate) diagnostic: Option<String>,
}

impl LinuxSandboxProbe {
    fn unavailable(code: LinuxSandboxProbeCode, diagnostic: impl Into<String>) -> Self {
        Self {
            available: false,
            code,
            path: None,
            version: None,
            identity: None,
            capabilities: None,
            expires_at_unix_ms: None,
            diagnostic: Some(diagnostic.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProbeCommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

pub trait ProbeHost {
    fn metadata(&self, path: &Path) -> std::io::Result<Metadata>;
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> ProbeCommandOutput;
    fn now(&self) -> SystemTime;
    fn is_root_owned(&self, path: &Path) -> bool;
}

#[cfg(target_os = "linux")]
struct SystemProbeHost;

#[cfg(target_os = "linux")]
impl ProbeHost for SystemProbeHost {
    fn metadata(&self, path: &Path) -> std::io::Result<Metadata> {
        std::fs::metadata(path)
    }

    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn run(&self, program: &Path, args: &[&str], timeout: Duration) -> ProbeCommandOutput {
        run_bounded(program, args, timeout)
    }

    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn is_root_owned(&self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(path).is_ok_and(|metadata| metadata.uid() == 0)
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            false
        }
    }
}

#[derive(Debug)]
struct FailedProbe {
    probe: LinuxSandboxProbe,
    expires: SystemTime,
    path: Option<OsString>,
    workspace: PathBuf,
    cwd: PathBuf,
}

#[derive(Debug, Default)]
pub struct LinuxProbeCache {
    success: Option<(LinuxSandboxProbe, SystemTime)>,
    failure: Option<FailedProbe>,
}

impl LinuxProbeCache {
    pub fn get_or_probe(
        &mut self,
        host: &dyn ProbeHost,
        path: Option<OsString>,
        workspace: &Path,
        cwd: &Path,
    ) -> LinuxSandboxProbe {
        if let Some(failed) = &self.failure {
            if host.now() < failed.expires
                && path == failed.path
                && workspace == failed.workspace
                && cwd == failed.cwd
            {
                return failed.probe.clone();
            }
            self.failure = None;
        }
        if let Some((cached, expires_at)) = &self.success {
            if host.now() < *expires_at {
                if let (Some(path), Some(expected)) = (&cached.path, &cached.identity) {
                    if executable_identity(host, path).as_ref() == Some(expected) {
                        return cached.clone();
                    }
                }
                self.success = None;
            } else {
                self.success = None;
            }
        }

        let result = probe_with_host(host, path.clone(), workspace, cwd);
        if result.available {
            let expires_at = host.now() + CACHE_TTL;
            self.success = Some((result.clone(), expires_at));
        } else {
            // Avoid repeatedly blocking request workers on a broken probe, but
            // retry quickly after transient host changes. PATH/cwd changes bypass
            // the negative cache immediately; no failure becomes permanent.
            self.failure = Some(FailedProbe {
                probe: result.clone(),
                expires: host.now() + Duration::from_secs(5),
                path,
                workspace: workspace.to_path_buf(),
                cwd: cwd.to_path_buf(),
            });
        }
        result
    }
}

pub fn probe_linux_sandbox_host() -> LinuxSandboxProbe {
    #[cfg(not(target_os = "linux"))]
    {
        LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::PlatformNotLinux,
            "bubblewrap is supported only on native Linux",
        )
    }
    #[cfg(target_os = "linux")]
    {
        static CACHE: std::sync::OnceLock<parking_lot::Mutex<LinuxProbeCache>> =
            std::sync::OnceLock::new();
        let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let cwd = workspace.clone();
        CACHE
            .get_or_init(|| parking_lot::Mutex::new(LinuxProbeCache::default()))
            .lock()
            .get_or_probe(&SystemProbeHost, std::env::var_os("PATH"), &workspace, &cwd)
    }
}

pub fn probe_with_host(
    host: &dyn ProbeHost,
    path: Option<OsString>,
    workspace: &Path,
    cwd: &Path,
) -> LinuxSandboxProbe {
    let (binary, identity) = match discover_bwrap(host, path, workspace, cwd) {
        Ok(found) => found,
        Err((code, message)) => return LinuxSandboxProbe::unavailable(code, message),
    };

    let version_output = host.run(&binary, &["--version"], PROBE_TIMEOUT);
    if version_output.timed_out {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::ProbeTimeout,
            "bwrap --version timed out",
        );
    }
    let version_text = format!("{}\n{}", version_output.stdout, version_output.stderr);
    let Some(version) = parse_bwrap_version(&version_text) else {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::VersionUnreadable,
            "bwrap version output was not recognized",
        );
    };
    if !version_output.success {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::VersionUnreadable,
            "bwrap --version failed",
        );
    }
    let help = host.run(&binary, &["--help"], PROBE_TIMEOUT);
    if help.timed_out {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::ProbeTimeout,
            "bwrap --help timed out",
        );
    }
    let help_text = format!("{}\n{}", help.stdout, help.stderr);
    if !help.success
        || REQUIRED_BWRAP_OPTIONS
            .iter()
            .any(|option| !help_text.split_whitespace().any(|word| word == *option))
    {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::RequiredFeatureMissing,
            "bwrap help does not advertise every required option",
        );
    }

    let baseline = host.run(&binary, BASELINE_BWRAP_ARGS, PROBE_TIMEOUT);
    if baseline.timed_out {
        return LinuxSandboxProbe::unavailable(
            LinuxSandboxProbeCode::ProbeTimeout,
            "bubblewrap baseline probe timed out",
        );
    }
    if !baseline.success {
        let diagnostic = format!("{}\n{}", baseline.stdout, baseline.stderr).to_lowercase();
        // Ubuntu's default AppArmor restriction on unprivileged user
        // namespaces (24.04+: `kernel.apparmor_restrict_unprivileged_userns=1`
        // with no bwrap profile) fails while mapping uids with "bwrap: setting
        // up uid map: Permission denied". That is the same host restriction as
        // a disabled user namespace, not an unknown probe failure.
        let user_namespace_restricted = diagnostic.contains("user namespace")
            || diagnostic.contains("unprivileged_userns")
            || diagnostic.contains("operation not permitted")
            || diagnostic.contains("setting up uid map")
            || (diagnostic.contains("apparmor") && diagnostic.contains("permission denied"));
        let code = if user_namespace_restricted {
            LinuxSandboxProbeCode::UserNamespaceDisabled
        } else if diagnostic.contains("/proc") || diagnostic.contains("procfs") {
            LinuxSandboxProbeCode::ProcMountRestricted
        } else {
            LinuxSandboxProbeCode::ProbeFailed
        };
        return LinuxSandboxProbe::unavailable(code, "bubblewrap baseline probe failed");
    }

    let read_protection = READ_PROTECTION_OPTIONS
        .iter()
        .all(|option| help_text.split_whitespace().any(|word| word == *option))
        && {
            let result = host.run(&binary, READ_PROTECTION_BWRAP_ARGS, PROBE_TIMEOUT);
            result.success && !result.timed_out
        };

    let expires_at = host
        .now()
        .checked_add(CACHE_TTL)
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis());
    LinuxSandboxProbe {
        available: true,
        code: if read_protection {
            LinuxSandboxProbeCode::Available
        } else {
            LinuxSandboxProbeCode::AvailableWriteOnly
        },
        path: Some(binary),
        version: Some(version),
        identity: Some(identity),
        capabilities: Some(LinuxSandboxCapabilities::baseline(read_protection)),
        expires_at_unix_ms: expires_at,
        diagnostic: None,
    }
}

fn discover_bwrap(
    host: &dyn ProbeHost,
    path: Option<OsString>,
    workspace: &Path,
    cwd: &Path,
) -> Result<(PathBuf, BwrapIdentity), (LinuxSandboxProbeCode, String)> {
    let Some(path) = path else {
        return Err((LinuxSandboxProbeCode::BinaryMissing, "PATH is unset".into()));
    };
    let workspace = host
        .canonicalize(workspace)
        .unwrap_or_else(|_| workspace.to_path_buf());
    let cwd = host.canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut rejected = false;
    for directory in std::env::split_paths(&path) {
        if !directory.is_absolute() {
            rejected = true;
            continue;
        }
        let candidate = directory.join("bwrap");
        let Ok(canonical) = host.canonicalize(&candidate) else {
            continue;
        };
        if super::super::paths::path_within(&canonical, &workspace)
            || super::super::paths::path_within(&canonical, &cwd)
        {
            rejected = true;
            continue;
        }
        let Some(identity) = executable_identity(host, &canonical) else {
            rejected = true;
            continue;
        };
        // Deliberate trust-boundary tradeoff: this release checks only that the
        // bwrap file is root-owned. It assumes a distribution-installed,
        // root-owned bwrap is not writable by the unprivileged account; parent
        // directories and mode bits are not recursively audited yet. If the AI
        // already has root authority to replace that binary, this sandbox is no
        // longer intended to be the security boundary. Harden the full path
        // chain separately if the threat model expands.
        if !host.is_root_owned(&canonical) {
            rejected = true;
            continue;
        }
        return Ok((canonical, identity));
    }
    if rejected {
        Err((
            LinuxSandboxProbeCode::PathRejected,
            "PATH contained only unsafe or invalid bwrap candidates".into(),
        ))
    } else {
        Err((
            LinuxSandboxProbeCode::BinaryMissing,
            "no bwrap executable was found on safe absolute PATH entries".into(),
        ))
    }
}

fn executable_identity(host: &dyn ProbeHost, path: &Path) -> Option<BwrapIdentity> {
    let metadata = host.metadata(path).ok()?;
    if !metadata.is_file() || !is_executable(&metadata) {
        return None;
    }
    Some(BwrapIdentity::from_metadata(&metadata))
}

fn is_executable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn parse_bwrap_version(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|token| {
        let candidate = token.trim_matches(|ch: char| !ch.is_ascii_digit() && ch != '.');
        let mut parts = candidate.split('.');
        let major = parts.next()?;
        let minor = parts.next()?;
        if major.chars().all(|ch| ch.is_ascii_digit())
            && minor.chars().all(|ch| ch.is_ascii_digit())
            && parts.all(|part| part.chars().all(|ch| ch.is_ascii_digit()))
        {
            Some(candidate.to_string())
        } else {
            None
        }
    })
}

#[cfg(target_os = "linux")]
fn run_bounded(program: &Path, args: &[&str], timeout: Duration) -> ProbeCommandOutput {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        return ProbeCommandOutput {
            success: false,
            stdout: String::new(),
            stderr: "spawn failed".into(),
            timed_out: false,
        };
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child.wait_with_output();
                return match output {
                    Ok(output) => ProbeCommandOutput {
                        success: output.status.success(),
                        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                        timed_out: false,
                    },
                    Err(error) => ProbeCommandOutput {
                        success: false,
                        stdout: String::new(),
                        stderr: error.to_string(),
                        timed_out: false,
                    },
                };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                // End the timed-out probe without ever blocking on its exit: a
                // child wedged in an uninterruptible syscall must not hold up
                // the launch that is asking whether the sandbox works.
                let _ = child.kill();
                let reap_deadline = Instant::now() + Duration::from_millis(500);
                while Instant::now() < reap_deadline {
                    match child.try_wait() {
                        Ok(Some(_)) | Err(_) => break,
                        Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
                return ProbeCommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: true,
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Off Linux the host probe must answer "not this platform" with a
    /// machine-readable code — never `available`, and never an error that the
    /// UI would have to treat as a transient failure.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn host_probe_reports_platform_not_linux_off_linux() {
        let probe = probe_linux_sandbox_host();
        assert!(!probe.available);
        assert_eq!(probe.code, LinuxSandboxProbeCode::PlatformNotLinux);
        assert!(probe.path.is_none());
        assert!(probe.identity.is_none());
        assert_eq!(
            serde_json::to_value(probe.code).unwrap(),
            serde_json::json!("platform_not_linux")
        );
    }

    struct FakeHost {
        now: SystemTime,
        outputs: Mutex<VecDeque<ProbeCommandOutput>>,
        root_owned: bool,
    }

    impl ProbeHost for FakeHost {
        fn metadata(&self, path: &Path) -> std::io::Result<Metadata> {
            std::fs::metadata(path)
        }
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
            std::fs::canonicalize(path)
        }
        fn run(&self, _program: &Path, _args: &[&str], _timeout: Duration) -> ProbeCommandOutput {
            self.outputs.lock().unwrap().pop_front().unwrap()
        }
        fn now(&self) -> SystemTime {
            self.now
        }
        fn is_root_owned(&self, _path: &Path) -> bool {
            self.root_owned
        }
    }

    fn output(success: bool, stdout: &str, stderr: &str) -> ProbeCommandOutput {
        ProbeCommandOutput {
            success,
            stdout: stdout.into(),
            stderr: stderr.into(),
            timed_out: false,
        }
    }

    fn executable(dir: &Path) -> PathBuf {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("bwrap");
        std::fs::write(&path, "fake").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn success_outputs() -> VecDeque<ProbeCommandOutput> {
        VecDeque::from([
            output(true, "bubblewrap 0.11.1", ""),
            output(
                true,
                &format!(
                    "{} {}",
                    REQUIRED_BWRAP_OPTIONS.join(" "),
                    READ_PROTECTION_OPTIONS.join(" ")
                ),
                "",
            ),
            output(true, "", ""),
            output(true, "", ""),
        ])
    }

    #[test]
    fn rejects_relative_and_workspace_path_entries() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        executable(&workspace.join("bin"));
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::new()),
            root_owned: true,
        };
        let joined =
            std::env::join_paths([PathBuf::from("relative"), workspace.join("bin")]).unwrap();
        let probe = probe_with_host(&host, Some(joined), &workspace, &workspace);
        assert_eq!(probe.code, LinuxSandboxProbeCode::PathRejected);
    }

    #[test]
    fn success_records_fixed_identity_capabilities_and_expiry() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        let binary = executable(&system);
        let host = FakeHost {
            now: UNIX_EPOCH + Duration::from_secs(10),
            outputs: Mutex::new(success_outputs()),
            root_owned: true,
        };
        let probe = probe_with_host(
            &host,
            Some(std::env::join_paths([system]).unwrap()),
            &workspace,
            &workspace,
        );
        assert!(probe.available);
        assert_eq!(
            probe.path.as_deref(),
            Some(std::fs::canonicalize(binary).unwrap().as_path())
        );
        assert_eq!(probe.version.as_deref(), Some("0.11.1"));
        assert_eq!(probe.expires_at_unix_ms, Some(310_000));
        assert!(!probe.capabilities.unwrap().network_isolation);
    }

    #[test]
    fn version_help_timeout_and_runtime_failures_are_typed() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());

        for (outputs, expected) in [
            (
                VecDeque::from([output(true, "not-a-version", "")]),
                LinuxSandboxProbeCode::VersionUnreadable,
            ),
            (
                VecDeque::from([output(true, "bwrap 1.0", ""), output(true, "--ro-bind", "")]),
                LinuxSandboxProbeCode::RequiredFeatureMissing,
            ),
            (
                VecDeque::from([
                    output(true, "bwrap 1.0", ""),
                    output(true, &REQUIRED_BWRAP_OPTIONS.join(" "), ""),
                    output(
                        false,
                        "",
                        "creating user namespace: Operation not permitted",
                    ),
                ]),
                LinuxSandboxProbeCode::UserNamespaceDisabled,
            ),
        ] {
            let host = FakeHost {
                now: UNIX_EPOCH,
                outputs: Mutex::new(outputs),
                root_owned: true,
            };
            assert_eq!(
                probe_with_host(&host, path.clone(), &workspace, &workspace).code,
                expected
            );
        }
    }

    #[test]
    fn timeout_is_reported_before_running_later_probe_stages() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::from([ProbeCommandOutput {
                success: false,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: true,
            }])),
            root_owned: true,
        };

        let probe = probe_with_host(
            &host,
            Some(std::env::join_paths([system]).unwrap()),
            &workspace,
            &workspace,
        );
        assert_eq!(probe.code, LinuxSandboxProbeCode::ProbeTimeout);
        assert!(!probe.available);
        assert!(host.outputs.lock().unwrap().is_empty());
    }

    #[test]
    fn failed_probe_is_cached_briefly_then_retried() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());
        let mut host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::from([output(false, "bad-version", "")])),
            root_owned: true,
        };
        let mut cache = LinuxProbeCache::default();
        assert!(
            !cache
                .get_or_probe(&host, path.clone(), &workspace, &workspace)
                .available
        );
        *host.outputs.lock().unwrap() = success_outputs();
        assert!(
            !cache
                .get_or_probe(&host, path.clone(), &workspace, &workspace)
                .available
        );
        assert_eq!(
            host.outputs.lock().unwrap().len(),
            4,
            "negative cache must not run subprocesses"
        );
        host.now += Duration::from_secs(6);
        assert!(
            cache
                .get_or_probe(&host, path, &workspace, &workspace)
                .available
        );
        assert!(host.outputs.lock().unwrap().is_empty());
    }

    #[test]
    fn cache_reuses_only_unexpired_matching_identity() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        let binary = executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(success_outputs()),
            root_owned: true,
        };
        let mut cache = LinuxProbeCache::default();
        assert!(
            cache
                .get_or_probe(&host, path.clone(), &workspace, &workspace)
                .available
        );
        assert!(
            cache
                .get_or_probe(&host, path.clone(), &workspace, &workspace)
                .available
        );
        assert!(host.outputs.lock().unwrap().is_empty());

        std::fs::write(&binary, "changed identity").unwrap();
        host.outputs
            .lock()
            .unwrap()
            .push_back(output(true, "not-a-version", ""));
        let failed = cache.get_or_probe(&host, path, &workspace, &workspace);
        assert!(!failed.available);
        assert_eq!(failed.code, LinuxSandboxProbeCode::VersionUnreadable);
    }

    #[test]
    fn production_argument_list_and_help_contract_cannot_drift() {
        // `--args` is the transport used by production itself; the baseline
        // contents are passed directly by ProbeHost so fake hosts stay simple.
        for required in REQUIRED_BWRAP_OPTIONS
            .iter()
            .filter(|required| **required != "--args")
        {
            assert!(BASELINE_BWRAP_ARGS.contains(required), "{required}");
        }
        assert!(REQUIRED_BWRAP_OPTIONS.contains(&"--args"));
        assert!(!BASELINE_BWRAP_ARGS.contains(&"--unshare-net"));
        assert!(!REQUIRED_BWRAP_OPTIONS.contains(&"--argv0"));
        assert!(!REQUIRED_BWRAP_OPTIONS.contains(&"--ro-bind-fd"));
    }

    #[test]
    fn unparseable_version_shapes_are_rejected() {
        assert_eq!(parse_bwrap_version("bwrap 1.x.2"), None);
        assert_eq!(parse_bwrap_version("not-a-version"), None);
        assert_eq!(
            parse_bwrap_version("bubblewrap 0.4.1"),
            Some("0.4.1".into())
        );
    }

    #[test]
    fn capabilities_override_version_and_read_probe_failures_do_not_disable_writes() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());
        for (read_options, read_success, read_timeout) in [
            (false, false, false),
            (true, false, false),
            (true, false, true),
            (true, true, false),
        ] {
            let mut outputs = VecDeque::from([
                output(true, "bubblewrap 0.4.1", ""),
                output(
                    true,
                    &format!(
                        "{} {}",
                        REQUIRED_BWRAP_OPTIONS.join(" "),
                        if read_options { "--perms --tmpfs" } else { "" }
                    ),
                    "",
                ),
                output(true, "", ""),
            ]);
            if read_options {
                outputs.push_back(ProbeCommandOutput {
                    timed_out: read_timeout,
                    ..output(read_success, "", "")
                });
            }
            let host = FakeHost {
                now: UNIX_EPOCH,
                outputs: Mutex::new(outputs),
                root_owned: true,
            };
            let probe = probe_with_host(&host, path.clone(), &workspace, &workspace);
            assert!(probe.available);
            assert_eq!(
                probe.code,
                if read_success {
                    LinuxSandboxProbeCode::Available
                } else {
                    LinuxSandboxProbeCode::AvailableWriteOnly
                }
            );
            let capabilities = probe.capabilities.unwrap();
            assert!(capabilities.write_protection);
            assert_eq!(capabilities.read_protection, read_success);
            assert!(host.outputs.lock().unwrap().is_empty());
        }
    }

    /// Every probe stage has its own failure report: a `--version` that prints
    /// a version but exits non-zero is unreadable, and a hang at the help or
    /// baseline stage is a timeout — never a "feature missing" verdict, which
    /// would mislabel a slow host as an unsupported one.
    #[test]
    fn each_probe_stage_reports_its_own_failure() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());
        let timed_out = || ProbeCommandOutput {
            success: false,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        };

        for (outputs, expected) in [
            (
                VecDeque::from([output(false, "bwrap 1.0.0", "warning: deprecated")]),
                LinuxSandboxProbeCode::VersionUnreadable,
            ),
            (
                VecDeque::from([output(true, "bwrap 1.0.0", ""), timed_out()]),
                LinuxSandboxProbeCode::ProbeTimeout,
            ),
            (
                VecDeque::from([
                    output(true, "bwrap 1.0.0", ""),
                    output(true, &REQUIRED_BWRAP_OPTIONS.join(" "), ""),
                    timed_out(),
                ]),
                LinuxSandboxProbeCode::ProbeTimeout,
            ),
            (
                VecDeque::from([
                    output(true, "bwrap 1.0.0", ""),
                    output(true, &REQUIRED_BWRAP_OPTIONS.join(" "), ""),
                    output(
                        false,
                        "",
                        "bwrap: Can't mount procfs on /proc: No such file",
                    ),
                ]),
                LinuxSandboxProbeCode::ProcMountRestricted,
            ),
            (
                VecDeque::from([
                    output(true, "bwrap 1.0.0", ""),
                    output(true, &REQUIRED_BWRAP_OPTIONS.join(" "), ""),
                    output(false, "", "bwrap: unexpected io error"),
                ]),
                LinuxSandboxProbeCode::ProbeFailed,
            ),
        ] {
            let host = FakeHost {
                now: UNIX_EPOCH,
                outputs: Mutex::new(outputs),
                root_owned: true,
            };
            assert_eq!(
                probe_with_host(&host, path.clone(), &workspace, &workspace).code,
                expected
            );
        }
    }

    /// Ubuntu 24.04 restricts unprivileged user namespaces through AppArmor
    /// (`kernel.apparmor_restrict_unprivileged_userns=1`, no bwrap profile), so
    /// bwrap fails with "setting up uid map: Permission denied" instead of the
    /// older namespace messages. It must be reported as a user-namespace
    /// restriction, not as an opaque probe failure.
    #[test]
    fn apparmor_uid_map_denial_is_user_namespace_disabled() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::from([
                output(true, "bubblewrap 0.9.0", ""),
                output(true, &REQUIRED_BWRAP_OPTIONS.join(" "), ""),
                output(false, "", "bwrap: setting up uid map: Permission denied"),
            ])),
            root_owned: true,
        };
        let probe = probe_with_host(
            &host,
            Some(std::env::join_paths([system]).unwrap()),
            &workspace,
            &workspace,
        );
        assert!(!probe.available);
        assert_eq!(probe.code, LinuxSandboxProbeCode::UserNamespaceDisabled);
        assert_ne!(probe.code, LinuxSandboxProbeCode::ProbeFailed);
    }

    /// Candidate discovery fails closed for each unusable PATH shape: no PATH
    /// at all, an entry whose `bwrap` cannot be resolved, and a resolvable
    /// `bwrap` that is not an executable regular file (which is what makes the
    /// executable-identity helper return `None`).
    #[test]
    fn unusable_path_shapes_never_yield_an_available_probe() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::new()),
            root_owned: true,
        };

        let unset = probe_with_host(&host, None, &workspace, &workspace);
        assert_eq!(unset.code, LinuxSandboxProbeCode::BinaryMissing);
        assert!(unset
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("PATH is unset"));

        let absent = root.path().join("absent-bin");
        std::fs::create_dir(&absent).unwrap();
        let nowhere = probe_with_host(
            &host,
            Some(std::env::join_paths([absent]).unwrap()),
            &workspace,
            &workspace,
        );
        assert_eq!(nowhere.code, LinuxSandboxProbeCode::BinaryMissing);
        assert!(nowhere
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("no bwrap executable"));

        // Only POSIX metadata has an executable permission bit. The fake
        // runner must never be asked to execute this deliberately inert file.
        #[cfg(unix)]
        {
            let data = root.path().join("data-bin");
            std::fs::create_dir(&data).unwrap();
            let candidate = data.join("bwrap");
            std::fs::write(&candidate, "not executable").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o644)).unwrap();
            let not_executable = probe_with_host(
                &host,
                Some(std::env::join_paths([data]).unwrap()),
                &workspace,
                &workspace,
            );
            assert_eq!(
                not_executable.code,
                LinuxSandboxProbeCode::PathRejected,
                "a non-executable bwrap must be rejected, not probed"
            );
            // The helper itself is the arm under test: a non-executable regular
            // file has no usable identity.
            assert!(executable_identity(&host, &candidate).is_none());
        }
    }

    /// A success receipt is cached for the TTL; past it the probe runs again
    /// rather than serving an expired verdict to a caller that then spawns a
    /// helper with a stale identity.
    #[test]
    fn an_expired_success_receipt_is_reprobed() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let path = Some(std::env::join_paths([system]).unwrap());
        let mut host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(success_outputs()),
            root_owned: true,
        };
        let mut cache = LinuxProbeCache::default();
        let first = cache.get_or_probe(&host, path.clone(), &workspace, &workspace);
        assert!(first.available);

        host.now += CACHE_TTL + Duration::from_secs(1);
        *host.outputs.lock().unwrap() = success_outputs();
        let second = cache.get_or_probe(&host, path, &workspace, &workspace);
        assert!(second.available);
        assert_eq!(
            host.outputs.lock().unwrap().len(),
            0,
            "an expired receipt must be re-probed, not reused"
        );
        assert!(second.expires_at_unix_ms > first.expires_at_unix_ms);
    }

    #[test]
    fn rejects_bwrap_not_owned_by_root_before_executing_it() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let system = root.path().join("system");
        executable(&system);
        let host = FakeHost {
            now: UNIX_EPOCH,
            outputs: Mutex::new(VecDeque::new()),
            root_owned: false,
        };
        let result = probe_with_host(
            &host,
            Some(std::env::join_paths([system]).unwrap()),
            &workspace,
            &workspace,
        );
        assert_eq!(result.code, LinuxSandboxProbeCode::PathRejected);
        assert!(host.outputs.lock().unwrap().is_empty());
    }
}
