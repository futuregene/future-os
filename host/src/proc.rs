//! Child-process helpers.
//!
//! The GUI is built with `windows_subsystem = "windows"` (no console). Spawning a
//! console program (`git.exe`, `cmd.exe`) via `std::process::Command` then makes
//! Windows allocate a fresh console for the child, which flashes on screen as a
//! black command-prompt window. Passing `CREATE_NO_WINDOW` suppresses it.
//!
//! Apply `.no_window()` to every `Command` we build directly. (Tauri's sidecar
//! path already sets this flag, so the bundled agent is unaffected.)
//!
//! [`spawn_inheriting_only_stdio`] is the other Windows-only trap: a child
//! created from here inherits every inheritable handle this process holds, so a
//! long-lived child pins the pipe a caller put around us.

/// Suppress the transient console window Windows creates for a spawned console
/// child. No-op on non-Windows targets.
pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for std::process::Command {
    #[cfg(windows)]
    fn no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        /// `CREATE_NO_WINDOW` — the child runs without allocating a console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        self.creation_flags(CREATE_NO_WINDOW)
    }

    #[cfg(not(windows))]
    fn no_window(&mut self) -> &mut Self {
        self
    }
}

/// The same suppression for the asynchronous spawner (`tokio::process`), whose
/// `Command` is not the std type: a scheduled command's tree is torn down with
/// `taskkill`, and that helper must not flash a console either.
impl NoWindow for tokio::process::Command {
    #[cfg(windows)]
    fn no_window(&mut self) -> &mut Self {
        /// `CREATE_NO_WINDOW` — the child runs without allocating a console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        self.creation_flags(CREATE_NO_WINDOW)
    }

    #[cfg(not(windows))]
    fn no_window(&mut self) -> &mut Self {
        self
    }
}

/// Spawn `command` as a child that inherits **nothing from this process but the
/// stdio it was given**.
///
/// Windows creates every child with `bInheritHandles = TRUE` — redirected stdio
/// cannot work without it — and that hands the child *every* inheritable handle
/// this process holds, not just the three it was given. A caller that captured
/// our output (`Command::output()`, a shell pipeline, a test runner) leaves its
/// pipe inheritable in us; a child of ours that outlives us therefore keeps that
/// pipe open, and the caller's read to EOF never returns even though we printed
/// and exited long before. Clearing the inherit bit on our own stdin, stdout and
/// stderr for the spawn is what removes the handle that leak runs through.
///
/// Use it for a child that outlives this process. On Unix it is a plain spawn:
/// only the explicitly passed descriptors survive `exec`.
pub fn spawn_inheriting_only_stdio(
    command: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    stop_inheriting_our_stdio();
    command.spawn()
}

/// Windows: stop handing this process's own stdin/stdout/stderr to children.
///
/// The flags are cleared for good rather than restored afterwards: nothing this
/// process starts should inherit them, and `std` duplicates (and re-marks) our
/// handles per spawn when a child really does want an inherited stream.
#[cfg(windows)]
fn stop_inheriting_our_stdio() {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: both calls only read the pseudo-handle this process already
        // owns and flip a flag on it; a failure (a closed std handle) is ignored
        // because there is then nothing to stop inheriting.
        let handle: HANDLE = unsafe { GetStdHandle(which) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::NoWindow;
    /// Both spawners carry the suppression, and both chain: a scheduled
    /// command's tree is torn down with `taskkill`, so the asynchronous spawner
    /// has to accept the same call the std one does or its callers would have
    /// to fork on the two types.
    #[test]
    fn both_command_types_accept_the_suppression() {
        let mut synchronous = std::process::Command::new("true");
        assert!(
            std::ptr::eq(&*synchronous.no_window(), &synchronous),
            "the std spawner returns the same command"
        );
        let mut asynchronous = tokio::process::Command::new("true");
        assert!(
            std::ptr::eq(&*asynchronous.no_window(), &asynchronous),
            "the tokio spawner returns the same command"
        );
    }

    /// The child must not come away with a copy of this process's own stdout.
    /// That copy is the whole bug: the caller that captured our output left the
    /// pipe inheritable in us, and Windows hands every inheritable handle to the
    /// child — so a child that outlives us pins the caller's pipe open.
    #[cfg(windows)]
    #[test]
    fn a_spawn_stops_handing_our_stdout_to_the_child() {
        use windows_sys::Win32::Foundation::{
            GetHandleInformation, SetHandleInformation, HANDLE_FLAG_INHERIT,
        };
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};

        // SAFETY: the harness's own stdout pseudo-handle, read only.
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        assert!(!handle.is_null(), "the harness has no stdout handle");
        // Put the flag back the way a caller that captured our output leaves it,
        // so the assertion below proves the spawn cleared it instead of finding
        // a flag nobody ever set.
        // SAFETY: same handle; the call only flips the inherit bit on it.
        assert!(
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } != 0,
            "mark our stdout inheritable, as a capturing caller does"
        );

        let mut command = std::process::Command::new("cmd");
        command.args(["/c", "exit"]);
        let mut child = super::spawn_inheriting_only_stdio(&mut command)
            .expect("spawn a child that exits at once");
        let _ = child.wait();

        let mut flags = 0u32;
        // SAFETY: the handle is still this process's stdout, and `flags` is a
        // live out-parameter for the read.
        assert!(
            unsafe { GetHandleInformation(handle, &mut flags) } != 0,
            "read our stdout's handle flags"
        );
        assert_eq!(
            flags & HANDLE_FLAG_INHERIT,
            0,
            "the child could still inherit our stdout, and a caller reading it \
             to EOF would wait for a child that outlives us"
        );
    }
}
