use std::collections::BTreeMap;
use std::ffi::OsString;

/// Backend selected for a prepared shell invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellBackend {
    Plain,
    MacosSeatbelt,
    LinuxBubblewrap,
    WindowsRestricted,
}

/// Stable metadata attached to a shell process boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxBoundary {
    pub backend: ShellBackend,
    pub policy_digest: Option<String>,
}

/// A platform-neutral, fully structured process invocation.
///
/// Backend planners populate this value; the tools layer remains responsible
/// for cwd, stdio, timeout, interruption, and process-group lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedShell {
    pub program: String,
    pub args: Vec<String>,
    pub env_delta: BTreeMap<String, Option<OsString>>,
    pub boundary: SandboxBoundary,
    /// Linux-only helper JSON. `into_command` copies it to an anonymous file
    /// and exposes that file as fixed FD 3 in the helper child; other backends
    /// must leave it unset.
    pub request_payload: Option<Vec<u8>>,
}

impl PreparedShell {
    pub fn plain(command: &str) -> Self {
        let (program, args) = super::shell_invocation(command);
        Self {
            program: program.to_string(),
            args,
            env_delta: BTreeMap::from([(super::SANDBOX_MCP_DIR_ENV.into(), None)]),
            boundary: SandboxBoundary {
                backend: ShellBackend::Plain,
                policy_digest: None,
            },
            request_payload: None,
        }
    }

    pub fn into_command(self) -> anyhow::Result<tokio::process::Command> {
        self.into_command_with_report().map(|(command, _)| command)
    }

    pub fn into_command_with_report(
        mut self,
    ) -> anyhow::Result<(tokio::process::Command, Option<std::fs::File>)> {
        #[cfg(not(target_os = "linux"))]
        let _ = &mut self;
        let mut report_reader = None;
        #[cfg(not(target_os = "linux"))]
        let _ = &mut report_reader;
        #[cfg(target_os = "linux")]
        let report_writer = if self.boundary.backend == ShellBackend::LinuxBubblewrap {
            use std::os::fd::{AsRawFd, FromRawFd};
            let file = tempfile::tempfile()?;
            // Keep the writer away from fixed request FD 3 and stdio. The
            // child can safely dup the request without clobbering this FD.
            // SAFETY: fcntl duplicates a live FD; successful result is owned below.
            let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 5) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            // SAFETY: fd is the fresh, uniquely owned duplicate from fcntl.
            let writer = unsafe { std::fs::File::from_raw_fd(fd) };
            let mut request = super::linux::request::LinuxSandboxRequest::from_json_bytes(
                self.request_payload
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("missing helper payload"))?,
            )?;
            request.report_fd = Some(fd);
            self.request_payload = Some(request.to_json_bytes()?);
            report_reader = Some(file);
            Some(writer)
        } else {
            None
        };
        let mut command = tokio::process::Command::new(self.program);
        // The embedded Agent runs in a Desktop process without a console.
        // Piped output alone does not stop Windows allocating one for PowerShell.
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        // Shell tools never read the host's terminal. Desktop may have detached
        // it with FreeConsole, leaving a standard input handle unsafe to inherit.
        command.stdin(std::process::Stdio::null());
        command
            .args(self.args)
            .env_remove(super::SANDBOX_MCP_BROKER_ENV);
        for (key, value) in self.env_delta {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(payload) = self.request_payload {
            use std::io::{Seek, Write};
            use std::os::fd::AsRawFd;
            use std::os::unix::process::CommandExt;

            let mut file = tempfile::tempfile()?;
            file.write_all(&payload)?;
            file.rewind()?;
            let source_fd = file.as_raw_fd();
            // SAFETY: the closure only performs async-signal-safe fd operations
            // in the forked child. Capturing `file` keeps the anonymous request
            // alive until spawn; FD 3 is the fixed private helper input.
            unsafe {
                command.as_std_mut().pre_exec(move || {
                    if let Some(writer) = &report_writer {
                        let fd = writer.as_raw_fd();
                        let flags = libc::fcntl(fd, libc::F_GETFD);
                        if flags < 0
                            || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    // The user's `(command) 2>&1` starts too late to capture
                    // helper/bwrap initialization errors. Share the stdout pipe
                    // at the OS boundary; no extra pipe reader or buffering is
                    // needed, and the existing timeout/output handling applies.
                    if libc::dup2(libc::STDOUT_FILENO, libc::STDERR_FILENO) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if source_fd != super::linux::request::HELPER_REQUEST_FD
                        && libc::dup2(source_fd, super::linux::request::HELPER_REQUEST_FD) < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    let flags =
                        libc::fcntl(super::linux::request::HELPER_REQUEST_FD, libc::F_GETFD);
                    if flags < 0
                        || libc::fcntl(
                            super::linux::request::HELPER_REQUEST_FD,
                            libc::F_SETFD,
                            flags & !libc::FD_CLOEXEC,
                        ) < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    let _keep_alive = &file;
                    Ok(())
                });
            }
        }
        Ok((command, report_reader))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn plain_windows_shell_runs_without_a_console() {
        // Inspect the actual child rather than command-builder flags: even
        // when CI itself has a console, this shell must not inherit/create one.
        let script = crate::test_support::console_probe_command();
        let output = PreparedShell::plain(&script)
            .into_command()
            .expect("prepare plain shell")
            .output()
            .await
            .expect("run console probe");
        assert!(
            output.status.success(),
            "console probe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line.ends_with("FUTUREOS_PARENT_CONSOLE=0")),
            "{output:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn helper_stderr_is_captured_before_user_shell_redirection() {
        let mut prepared = PreparedShell::plain("true");
        prepared.program = "/bin/sh".into();
        prepared.args = vec![
            "-c".into(),
            "echo 'helper initialization diagnostic' >&2; exit 125".into(),
        ];
        prepared.request_payload = Some(b"{}".to_vec());
        let output = prepared
            .into_command()
            .unwrap()
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(125));
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("helper initialization diagnostic")
        );
    }

    #[test]
    fn plain_preparation_preserves_structured_argv() {
        let command = "printf 'a b'";
        let prepared = PreparedShell::plain(command);
        assert_eq!(prepared.boundary.backend, ShellBackend::Plain);
        // Plain preparation adds nothing to the platform shell invocation: on
        // Unix the command is passed verbatim, on Windows it is carried in the
        // encoded PowerShell payload `shell_invocation` builds.
        let (program, args) = crate::sandbox::shell_invocation(command);
        assert_eq!(prepared.program, program);
        assert_eq!(prepared.args, args);
        assert_eq!(
            prepared.env_delta,
            BTreeMap::from([(super::super::SANDBOX_MCP_DIR_ENV.into(), None)])
        );
    }

    #[test]
    fn env_delta_is_applied_without_shell_interpolation() {
        let mut prepared = PreparedShell::plain("true");
        prepared
            .env_delta
            .insert("FUTURE_TEST_SET".into(), Some("a b".into()));
        prepared.env_delta.insert("FUTURE_TEST_REMOVE".into(), None);
        let command = prepared.into_command().unwrap();
        let env: Vec<_> = command.as_std().get_envs().collect();
        assert!(env.iter().any(|(key, value)| {
            *key == "FUTURE_TEST_SET" && value.and_then(|v| v.to_str()) == Some("a b")
        }));
        assert!(env
            .iter()
            .any(|(key, value)| *key == "FUTURE_TEST_REMOVE" && value.is_none()));
        assert!(env.iter().any(|(key, value)| {
            *key == super::super::SANDBOX_MCP_BROKER_ENV && value.is_none()
        }));
    }
}
