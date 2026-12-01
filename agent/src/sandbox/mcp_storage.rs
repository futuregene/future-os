//! Shared on-disk MCP layout. Only the sandbox child is writable by an
//! OS-sandboxed shell. Trusted callers handle moves from older layouts.

use super::paths;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

const MCP_DIR: &str = "mcp";
const SANDBOX_DIR: &str = "sandbox";
const CONFIG_FILE: &str = "mcp.json";

pub fn user_mcp_config_path(home: &Path) -> PathBuf {
    home.join(MCP_DIR).join(CONFIG_FILE)
}

pub fn sandbox_mcp_dir(home: &Path) -> PathBuf {
    home.join(MCP_DIR).join(SANDBOX_DIR)
}

pub(super) fn provision_sandbox_mcp_dir(home: &Path) -> io::Result<PathBuf> {
    let home = paths::canonicalize_existing(home)?;
    let mcp_dir = ensure_directory(&home.join(MCP_DIR))?;
    ensure_directory(&mcp_dir.join(SANDBOX_DIR))
}

/// Move the old user registry on first use. A clean home stays untouched.
pub fn migrate_legacy_user_mcp(home: &Path) -> io::Result<()> {
    migrate_config(&home.join(CONFIG_FILE), &user_mcp_config_path(home))
}

/// Carry over registrations from the earlier sandbox layout. Their command
/// and environment can point into its runtime directory, which stays put.
pub(super) fn migrate_legacy_sandbox_mcp(home: &Path) -> io::Result<()> {
    let old_dir = home.join("sandbox-mcp");
    if metadata_if_present(&old_dir.join(CONFIG_FILE))?.is_none() {
        return Ok(());
    }
    validate_directory(&old_dir)?;
    migrate_config(
        &old_dir.join(CONFIG_FILE),
        &sandbox_mcp_dir(home).join(CONFIG_FILE),
    )
}

/// Serialize migration and subsequent read-modify-write operations against the
/// same registry. Keep the file in place since other writers may have it open.
pub fn lock_mcp_config(path: &Path) -> io::Result<File> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_path(path, "MCP configuration must have a parent"))?;
    let sandbox = parent.file_name().is_some_and(|name| name == SANDBOX_DIR);
    let mcp_dir = if sandbox {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    };
    let home = mcp_dir
        .parent()
        .filter(|_| mcp_dir.file_name().is_some_and(|name| name == MCP_DIR))
        .ok_or_else(|| invalid_path(path, "MCP configuration must be under the MCP directory"))?;
    if path.file_name().is_none_or(|name| name != CONFIG_FILE) {
        return Err(invalid_path(path, "unexpected MCP configuration filename"));
    }
    if metadata_if_present(home)?.is_none() {
        fs::create_dir_all(home)?;
    }
    let home = paths::canonicalize_existing(home)?;
    let mcp_dir = ensure_directory(&home.join(MCP_DIR))?;
    let parent = if sandbox {
        ensure_directory(&mcp_dir.join(SANDBOX_DIR))?
    } else {
        mcp_dir
    };
    let lock_path = parent.join("mcp.json.lock");
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = options.open(&lock_path)?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(invalid_path(&lock_path, "MCP lock must be a regular file"));
    }
    fs2::FileExt::try_lock_exclusive(&lock)?;
    Ok(lock)
}

fn migrate_config(source: &Path, target: &Path) -> io::Result<()> {
    if metadata_if_present(source)?.is_none() {
        return Ok(());
    }
    let _lock = lock_mcp_config(target)?;
    let Some(source_metadata) = metadata_if_present(source)? else {
        return Ok(());
    };
    if !source_metadata.is_file() || is_link(&source_metadata) {
        return Err(invalid_path(
            source,
            "legacy MCP configuration must be a regular file",
        ));
    }
    if let Some(target_metadata) = metadata_if_present(target)? {
        if target_metadata.is_file()
            && !is_link(&target_metadata)
            && fs::read(source)? == fs::read(target)?
        {
            return fs::remove_file(source);
        }
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "conflicting MCP configurations at {} and {}",
                source.display(),
                target.display()
            ),
        ));
    }
    fs::rename(source, target)
}

fn ensure_directory(path: &Path) -> io::Result<PathBuf> {
    if metadata_if_present(path)?.is_none() {
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let _ = &mut builder;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    validate_directory(path)
}

fn validate_directory(path: &Path) -> io::Result<PathBuf> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(invalid_path(path, "MCP storage must be a real directory"));
    }
    let canonical = paths::canonicalize_existing(path)?;
    // Callers pass a path under the canonical active home, except the legacy
    // directory check, which permits an alias for the home itself.
    let parent = paths::canonicalize_existing(path.parent().unwrap_or(path))?;
    let direct_child = parent.join(path.file_name().unwrap_or_default());
    if !paths::path_within(&canonical, &direct_child)
        || !paths::path_within(&direct_child, &canonical)
    {
        return Err(invalid_path(
            path,
            "MCP storage must stay within the active FutureOS home",
        ));
    }
    Ok(canonical)
}

fn metadata_if_present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn invalid_path(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{reason}: {}", path.display()),
    )
}

#[cfg(windows)]
fn is_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_is_lazy_and_moves_legacy_configuration_once() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        migrate_legacy_user_mcp(&home).unwrap();
        assert!(!home.exists());

        fs::create_dir(&home).unwrap();
        let source = home.join(CONFIG_FILE);
        let target = user_mcp_config_path(&home);
        fs::write(&source, b"{\"servers\":{}}\n").unwrap();
        migrate_legacy_user_mcp(&home).unwrap();
        migrate_legacy_user_mcp(&home).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(target).unwrap(), b"{\"servers\":{}}\n");
    }

    #[test]
    fn migration_keeps_conflicting_files_and_drops_an_identical_legacy_copy() {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join(CONFIG_FILE);
        let target = user_mcp_config_path(home.path());
        let lock = lock_mcp_config(&target).unwrap();
        fs::write(&target, b"destination").unwrap();
        drop(lock);
        fs::write(&source, b"legacy").unwrap();
        assert_eq!(
            migrate_legacy_user_mcp(home.path()).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&source).unwrap(), b"legacy");
        assert_eq!(fs::read(&target).unwrap(), b"destination");

        fs::write(&source, b"destination").unwrap();
        migrate_legacy_user_mcp(home.path()).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(target).unwrap(), b"destination");
    }

    #[test]
    fn sandbox_migration_keeps_legacy_runtime_paths() {
        let home = tempfile::tempdir().unwrap();
        let old_dir = home.path().join("sandbox-mcp");
        fs::create_dir(&old_dir).unwrap();
        let runtime = old_dir.join("node");
        fs::create_dir(&runtime).unwrap();
        let source = old_dir.join(CONFIG_FILE);
        fs::write(&source, runtime.to_string_lossy().as_bytes()).unwrap();
        migrate_legacy_sandbox_mcp(home.path()).unwrap();
        assert!(!source.exists());
        assert!(runtime.is_dir());
        assert_eq!(
            fs::read(sandbox_mcp_dir(home.path()).join(CONFIG_FILE)).unwrap(),
            runtime.to_string_lossy().as_bytes()
        );
    }

    #[cfg(unix)]
    #[test]
    fn migration_rejects_a_symlinked_mcp_parent() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        let outside = fixture.path().join("outside");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(home.join(CONFIG_FILE), b"legacy").unwrap();
        std::os::unix::fs::symlink(&outside, home.join(MCP_DIR)).unwrap();
        assert_eq!(
            migrate_legacy_user_mcp(&home).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(home.join(CONFIG_FILE).is_file());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}
