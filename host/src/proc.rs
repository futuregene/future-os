//! Child-process helpers.
//!
//! The GUI is built with `windows_subsystem = "windows"` (no console). Spawning a
//! console program (`git.exe`, `cmd.exe`) via `std::process::Command` then makes
//! Windows allocate a fresh console for the child, which flashes on screen as a
//! black command-prompt window. Passing `CREATE_NO_WINDOW` suppresses it.
//!
//! Apply `.no_window()` to every `Command` we build directly. (Tauri's sidecar
//! path already sets this flag, so the bundled agent is unaffected.)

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
}
