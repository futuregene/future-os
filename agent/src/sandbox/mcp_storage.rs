//! Trusted MCP registration storage shared by the CLI and sandbox broker.

use super::paths;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MCP_DIR: &str = "mcp";
const SANDBOX_DIR: &str = "sandbox";
const CONFIG_FILE: &str = "mcp.json";
pub(super) const SANDBOX_MIGRATION_MARKER: &str = "sandbox-registry.migrated";
const MAX_LEGACY_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    #[serde(default)]
    pub servers: BTreeMap<String, ServerSpec>,
    /// Local servers registered by a sandbox retain that launch requirement
    /// when invoked by ordinary terminals.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sandbox_managed: BTreeSet<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpMutation {
    Add { name: String, spec: Box<ServerSpec> },
    Remove { name: String },
}

pub fn valid_mcp_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

/// Read the shared registry without touching the filesystem when unconfigured.
pub fn load_mcp_config(home: &Path) -> Result<McpConfig, String> {
    let parent = home.join(MCP_DIR);
    if metadata_if_present(&parent)
        .map_err(|error| read_error(&parent, error))?
        .is_none()
    {
        return Ok(McpConfig::default());
    }
    let directory = RegistryDirectory::open(&parent).map_err(|error| read_error(&parent, error))?;
    read_config(&directory).map(|config| config.unwrap_or_default())
}

/// Trusted callers migrate before listing or opening servers. A clean home
/// stays untouched until the first registry mutation.
pub fn prepare_mcp_config(home: &Path) -> Result<(), String> {
    // Windows reports a child beneath a regular-file home as NotFound, so
    // validate the home itself before probing the registry's children.
    if fs::metadata(home).is_ok_and(|metadata| !metadata.is_dir()) {
        return Err(read_error(
            home,
            invalid_path(home, "MCP home must be a directory"),
        ));
    }
    let shared = home.join(MCP_DIR);
    let legacy_user = home.join(CONFIG_FILE);
    let user_migration = metadata_if_present(&legacy_user)
        .map_err(|error| read_error(&legacy_user, error))?
        .is_some();
    let sandbox_migration = !sandbox_migration_complete(&shared)?
        && [home.join("sandbox-mcp"), sandbox_mcp_dir(home)]
            .iter()
            .any(|parent| {
                metadata_if_present(&parent.join(CONFIG_FILE)).is_ok_and(|file| file.is_some())
            });
    if user_migration || sandbox_migration {
        initialize_sandbox_mcp(home)?;
    }
    Ok(())
}

/// Seal the sandbox imports before making the old runtime directory writable.
pub(super) fn initialize_sandbox_mcp(home: &Path) -> Result<(), String> {
    let legacy_user = home.join(CONFIG_FILE);
    if sandbox_migration_complete(&home.join(MCP_DIR))?
        && metadata_if_present(&legacy_user)
            .map_err(|error| read_error(&legacy_user, error))?
            .is_none()
    {
        return Ok(());
    }
    let (home, directory, _lock) = lock_config(home)?;
    migrate_config(&home, &directory).map(|_| ())
}

/// The terminal durability step of a registry write. Production always calls
/// `File::sync_all`; tests may substitute a counting or failing double without
/// changing the lock, write, rename or error paths around it.
trait StoreSync {
    fn file(&self, file: &File) -> io::Result<()>;

    #[cfg(unix)]
    fn directory(&self, directory: &File) -> io::Result<()>;
}

struct DiskSync;

impl StoreSync for DiskSync {
    fn file(&self, file: &File) -> io::Result<()> {
        file.sync_all()
    }

    #[cfg(unix)]
    fn directory(&self, directory: &File) -> io::Result<()> {
        directory.sync_all()
    }
}

fn sandbox_migration_complete(directory: &Path) -> Result<bool, String> {
    let path = directory.join(SANDBOX_MIGRATION_MARKER);
    let Some(metadata) = metadata_if_present(&path).map_err(|error| read_error(&path, error))?
    else {
        return Ok(false);
    };
    validate_regular_file(&path, &metadata).map_err(|error| read_error(&path, error))?;
    Ok(true)
}

/// Apply a validated request under the same lock as migration. The trusted
/// caller supplies provenance separately from the request.
pub fn apply_mcp_mutation(
    home: &Path,
    mutation: McpMutation,
    sandbox_managed: bool,
) -> Result<(), String> {
    apply_mcp_mutation_with_sync(home, mutation, sandbox_managed, &DiskSync)
}

fn apply_mcp_mutation_with_sync(
    home: &Path,
    mutation: McpMutation,
    sandbox_managed: bool,
    sync: &dyn StoreSync,
) -> Result<(), String> {
    let name = match &mutation {
        McpMutation::Add { name, .. } | McpMutation::Remove { name } => name,
    };
    if !valid_mcp_server_name(name) {
        return Err(format!(
            "'{name}' is not a usable server name — use letters, digits, '.', '_' or '-'"
        ));
    }
    if let McpMutation::Add { spec, .. } = &mutation {
        spec.transport()
            .map_err(|error| format!("MCP server '{name}' {error}"))?;
        if let Some(url) = &spec.url {
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err("--url must start with http:// or https://".into());
            }
        }
        if let Some((key, _)) = spec
            .env
            .iter()
            .find(|(key, value)| key.is_empty() || key.contains(['=', '\0']) || !value.is_string())
        {
            return Err(format!(
                "MCP server '{name}' has an invalid environment entry '{key}'"
            ));
        }
    }
    let (home, directory, _lock) = lock_config(home)?;
    let mut config = migrate_config_with_sync(&home, &directory, sync)?;
    let path = directory.path.join(CONFIG_FILE);

    match mutation {
        McpMutation::Add { name, spec } => {
            if config.servers.contains_key(&name) {
                return Err(format!(
                    "MCP server '{name}' already exists in {} — remove it first with `future mcp remove {name}`",
                    path.display()
                ));
            }
            if sandbox_managed {
                config.sandbox_managed.insert(name.clone());
            }
            config.servers.insert(name, *spec);
        }
        McpMutation::Remove { name } => {
            if !config.servers.contains_key(&name) {
                return Err(format!(
                    "no MCP server named '{name}' in {}",
                    path.display()
                ));
            }
            if sandbox_managed && !config.sandbox_managed.contains(&name) {
                return Err(format!(
                    "MCP server '{name}' is configured in {}. Manage user-configured servers from outside the FutureOS sandbox.",
                    path.display()
                ));
            }
            config.servers.remove(&name);
            config.sandbox_managed.remove(&name);
        }
    }

    save_config_with_sync(&directory, &config, sync)
}

fn lock_config(home: &Path) -> Result<(PathBuf, RegistryDirectory, File), String> {
    let path = user_mcp_config_path(home);
    lock_config_inner(home).map_err(|error| {
        format!(
            "could not prepare the MCP registry {}: {error}",
            path.display()
        )
    })
}

fn lock_config_inner(home: &Path) -> io::Result<(PathBuf, RegistryDirectory, File)> {
    fs::create_dir_all(home)?;
    let home = paths::canonicalize_existing(home)?;
    let parent = ensure_directory(&home.join(MCP_DIR))?;
    let directory = RegistryDirectory::open(&parent)?;
    let path = parent.join("mcp.json.lock");
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let lock = options.open(&path)?;
    validate_open_file(&path, &lock)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match fs2::FileExt::try_lock_exclusive(&lock) {
            Ok(()) => return Ok((home, directory, lock)),
            Err(error)
                if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LegacyMcpConfig {
    #[serde(default)]
    servers: BTreeMap<String, ServerSpec>,
}

struct LegacyRegistry {
    directory: RegistryDirectory,
    body: Vec<u8>,
    servers: BTreeMap<String, ServerSpec>,
}

impl LegacyRegistry {
    fn load(parent: &Path) -> Result<Option<Self>, String> {
        if metadata_if_present(parent)
            .map_err(|error| read_error(parent, error))?
            .is_none()
        {
            return Ok(None);
        }
        let directory =
            RegistryDirectory::open(parent).map_err(|error| read_error(parent, error))?;
        let Some(body) = directory.read_config_file(Some(MAX_LEGACY_CONFIG_BYTES))? else {
            return Ok(None);
        };
        let config: LegacyMcpConfig = decode_config(&directory, &body)?;
        Ok(Some(Self {
            directory,
            body,
            servers: config.servers,
        }))
    }

    fn clear_persisted_file(&self) -> Result<(), String> {
        // Old writers may still be finishing a replacement. Retain any
        // changed data so a later migration can process it.
        let current = self
            .directory
            .read_config_file(Some(MAX_LEGACY_CONFIG_BYTES))?;
        if let Some(current) = current {
            if current != self.body {
                return Err(format!(
                    "legacy MCP registry {} changed while it was being migrated; retry the migration",
                    self.directory.path.join(CONFIG_FILE).display()
                ));
            }
            self.directory.remove_config_file().map_err(|error| {
                format!(
                    "could not remove migrated registry {}: {error}",
                    self.directory.path.join(CONFIG_FILE).display()
                )
            })?;
        }
        Ok(())
    }
}

fn migrate_config(home: &Path, directory: &RegistryDirectory) -> Result<McpConfig, String> {
    migrate_config_with_sync(home, directory, &DiskSync)
}

fn migrate_config_with_sync(
    home: &Path,
    directory: &RegistryDirectory,
    sync: &dyn StoreSync,
) -> Result<McpConfig, String> {
    let current = read_config(directory)?;
    let mut legacy_user = LegacyRegistry::load(home)?;
    let import_sandbox = !sandbox_migration_complete(&directory.path)?;
    let mut legacy_sandbox = if import_sandbox {
        [home.join("sandbox-mcp"), sandbox_mcp_dir(home)].map(|path| {
            match LegacyRegistry::load(&path) {
                Ok(config) => config,
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %&error[..error.floor_char_boundary(error.len().min(1024))],
                        "retaining unreadable legacy sandbox MCP registry"
                    );
                    None
                }
            }
        })
    } else {
        [None, None]
    };

    let copy_user_body = current.is_none() && legacy_sandbox.iter().all(Option::is_none);
    let mut config = current.unwrap_or_default();
    let reserved_sandbox_names = legacy_sandbox
        .iter()
        .flatten()
        .flat_map(|legacy| legacy.servers.keys().cloned())
        .collect();

    if let Some(legacy) = &mut legacy_user {
        for (name, spec) in std::mem::take(&mut legacy.servers) {
            if config.sandbox_managed.remove(&name) {
                if let Some(existing) = config
                    .servers
                    .remove(&name)
                    .filter(|existing| existing != &spec)
                {
                    let alias = available_alias(
                        &config,
                        &name,
                        "sandbox",
                        &existing,
                        true,
                        &reserved_sandbox_names,
                    );
                    config.sandbox_managed.insert(alias.clone());
                    config.servers.insert(alias, existing);
                }
            }
            let target = match config.servers.get(&name) {
                Some(existing) if existing != &spec => {
                    available_alias(&config, &name, "legacy", &spec, false, &BTreeSet::new())
                }
                _ => name,
            };
            config.servers.insert(target, spec);
        }
    }
    for legacy in legacy_sandbox.iter_mut().flatten() {
        for (name, spec) in std::mem::take(&mut legacy.servers) {
            if config.servers.get(&name) == Some(&spec) {
                continue;
            }
            let target = if config.servers.contains_key(&name) {
                available_alias(
                    &config,
                    &name,
                    "sandbox",
                    &spec,
                    true,
                    &reserved_sandbox_names,
                )
            } else {
                name
            };
            config.sandbox_managed.insert(target.clone());
            config.servers.insert(target, spec);
        }
    }

    if let Some(legacy) = legacy_user.as_ref().filter(|_| copy_user_body) {
        persist_file_with_sync(directory, CONFIG_FILE, &legacy.body, sync)?;
    } else if legacy_user.is_some() || legacy_sandbox.iter().any(Option::is_some) {
        save_config_with_sync(directory, &config, sync)?;
    }
    for legacy in legacy_user.iter().chain(legacy_sandbox.iter().flatten()) {
        legacy.clear_persisted_file()?;
    }
    if import_sandbox {
        persist_file_with_sync(directory, SANDBOX_MIGRATION_MARKER, b"1\n", sync)?;
    }
    Ok(config)
}

/// Match an existing identical alias on retry. Avoid taking an original name
/// from another pending registration when an alias needs a suffix.
fn available_alias(
    config: &McpConfig,
    name: &str,
    suffix: &str,
    spec: &ServerSpec,
    sandbox_managed: bool,
    reserved: &BTreeSet<String>,
) -> String {
    for number in 1.. {
        let suffix = if number == 1 {
            format!("-{suffix}")
        } else {
            format!("-{suffix}-{number}")
        };
        let prefix_len = 64_usize.saturating_sub(suffix.len());
        // CLI-managed names are ASCII. Preserve JSON from manually named
        // legacy entries without slicing through a multibyte character.
        let prefix = &name[..name.floor_char_boundary(prefix_len.min(name.len()))];
        let alias = format!("{prefix}{suffix}");
        match config.servers.get(&alias) {
            Some(existing)
                if existing == spec
                    && config.sandbox_managed.contains(&alias) == sandbox_managed =>
            {
                return alias
            }
            None if !reserved.contains(&alias) => return alias,
            _ => {}
        }
    }
    unreachable!("MCP registrations cannot exhaust alias suffixes");
}

fn read_config(directory: &RegistryDirectory) -> Result<Option<McpConfig>, String> {
    let Some(body) = directory.read_config_file(None)? else {
        return Ok(None);
    };
    let mut config: McpConfig = decode_config(directory, &body)?;
    config
        .sandbox_managed
        .retain(|name| config.servers.contains_key(name));
    Ok(Some(config))
}

fn decode_config<T>(directory: &RegistryDirectory, body: &[u8]) -> Result<T, String>
where
    T: serde::de::DeserializeOwned + Default,
{
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|error| {
        format!(
            "{} is not valid: {error}",
            directory.path.join(CONFIG_FILE).display()
        )
    })
}

fn save_config_with_sync(
    directory: &RegistryDirectory,
    config: &McpConfig,
    sync: &dyn StoreSync,
) -> Result<(), String> {
    let mut body = serde_json::to_vec_pretty(config)
        .map_err(|error| format!("could not encode the MCP configuration: {error}"))?;
    body.push(b'\n');
    persist_file_with_sync(directory, CONFIG_FILE, &body, sync)
}

fn persist_file_with_sync(
    directory: &RegistryDirectory,
    file_name: &str,
    body: &[u8],
    sync: &dyn StoreSync,
) -> Result<(), String> {
    let path = directory.path.join(file_name);
    let mut temp = tempfile::NamedTempFile::new_in(&directory.path).map_err(|error| {
        format!(
            "could not create an MCP configuration file in {}: {error}",
            directory.path.display()
        )
    })?;
    temp.write_all(body)
        .and_then(|()| sync.file(temp.as_file()))
        .map_err(|error| format!("could not write {}: {error}", temp.path().display()))?;
    temp.persist(&path)
        .map_err(|error| format!("could not replace {}: {}", path.display(), error.error))?;
    #[cfg(unix)]
    sync.directory(&directory.handle).map_err(|error| {
        format!(
            "could not sync the MCP registry directory {}: {error}",
            directory.path.display()
        )
    })?;
    Ok(())
}

fn read_error(path: &Path, error: io::Error) -> String {
    format!("could not read {}: {error}", path.display())
}

/// Pin the parent of an old sandbox-owned registry during migration. Reject
/// links and special files and never follow a stale path when deleting it.
struct RegistryDirectory {
    path: PathBuf,
    #[cfg_attr(windows, allow(dead_code))] // Held to prevent directory replacement.
    handle: File,
}

impl RegistryDirectory {
    fn open(path: &Path) -> io::Result<Self> {
        let path = validate_directory(path)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
                FILE_SHARE_WRITE,
            };
            options
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let handle = options.open(&path)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(invalid_path(&path, "MCP storage must be a real directory"));
        }
        Ok(Self { path, handle })
    }

    fn read_config_file(&self, byte_limit: Option<u64>) -> Result<Option<Vec<u8>>, String> {
        let path = self.path.join(CONFIG_FILE);
        let read = || {
            let file = match self.open_config_file() {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let metadata = validate_open_file(&path, &file)?;
            let mut body = Vec::new();
            if let Some(limit) = byte_limit {
                if metadata.len() > limit {
                    return Err(invalid_path(&path, "legacy MCP registry is too large"));
                }
                file.take(limit + 1).read_to_end(&mut body)?;
                if body.len() as u64 > limit {
                    return Err(invalid_path(&path, "legacy MCP registry is too large"));
                }
            } else {
                (&file).read_to_end(&mut body)?;
            }
            Ok(Some(body))
        };
        read().map_err(|error| read_error(&path, error))
    }

    #[cfg(unix)]
    fn open_config_file(&self) -> io::Result<File> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: the parent descriptor and constant filename are valid.
        let fd = unsafe {
            libc::openat(
                self.handle.as_raw_fd(),
                c"mcp.json".as_ptr(),
                libc::O_RDONLY
                    | libc::O_CLOEXEC
                    | libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | libc::O_NOCTTY,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a fresh, owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    #[cfg(windows)]
    fn open_config_file(&self) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(CONFIG_FILE))
    }

    #[cfg(unix)]
    fn remove_config_file(&self) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: the parent descriptor and constant filename are valid.
        let result = unsafe { libc::unlinkat(self.handle.as_raw_fd(), c"mcp.json".as_ptr(), 0) };
        if result == 0 {
            Ok(())
        } else {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(error)
            }
        }
    }

    #[cfg(windows)]
    fn remove_config_file(&self) -> io::Result<()> {
        match fs::remove_file(self.path.join(CONFIG_FILE)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn validate_open_file(path: &Path, file: &File) -> io::Result<Metadata> {
    let metadata = file.metadata()?;
    validate_regular_file(path, &metadata)?;
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink()
    };
    #[cfg(windows)]
    let links = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file supplies a live handle and information points to a writable buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
            return Err(io::Error::last_os_error());
        }
        u64::from(information.nNumberOfLinks)
    };
    if links != 1 {
        return Err(invalid_path(
            path,
            "MCP storage file must have exactly one hard link",
        ));
    }
    Ok(metadata)
}

fn validate_regular_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    if !metadata.is_file() || is_link(metadata) {
        return Err(invalid_path(
            path,
            "MCP configuration must be a regular file",
        ));
    }
    Ok(())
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

/// How a configured server is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// A local process, spawned with piped stdio.
    Stdio,
    /// A Streamable HTTP endpoint.
    Http,
}

/// One configured MCP server in a FutureOS MCP registry.
///
/// The two transports are distinguished by which of `command` / `url` is set:
/// exactly one of them, never both (see [`ServerSpec::transport`]). Everything a
/// stdio process needs (`args`, `env`, `cwd`) and everything an HTTP endpoint
/// needs (`headers`) is optional, so the file stays a plain map of servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerSpec {
    /// The executable to spawn. Resolved through `PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments passed verbatim.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables. The parent environment is inherited.
    #[serde(default)]
    pub env: Map<String, Value>,
    /// Working directory for the server process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The HTTP endpoint (Streamable HTTP transport: one URL, POST + SSE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Extra request headers for a `url` server — credentials, mostly.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Disabled servers stay in the file but are refused by name.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl ServerSpec {
    /// Which transport this entry describes.
    ///
    /// Both keys and neither are configuration mistakes, and both are reported
    /// here rather than deeper down, where the message would be about whatever
    /// failed first (a spawn of an absent command, a connect to an absent URL).
    pub fn transport(&self) -> Result<Transport, String> {
        match (self.command.as_ref(), self.url.as_ref()) {
            (Some(_), None) => {
                // The settings of the other transport are refused rather than
                // ignored: an entry that looks configured and quietly is not is
                // worse than one that says what is wrong with it.
                if !self.headers.is_empty() {
                    return Err(
                        "sets \"headers\", which belongs to an HTTP endpoint — remove them, or \
                         use \"url\" instead of \"command\""
                            .to_string(),
                    );
                }
                Ok(Transport::Stdio)
            }
            (None, Some(_)) => {
                if !self.args.is_empty() || !self.env.is_empty() || self.cwd.is_some() {
                    return Err(
                        "sets \"args\", \"env\" or \"cwd\", which describe a local process — \
                         remove them, or use \"command\" instead of \"url\""
                            .to_string(),
                    );
                }
                Ok(Transport::Http)
            }
            (Some(_), Some(_)) => Err(
                "set either \"command\" (a local process over stdio) or \"url\" (an HTTP \
                 endpoint), not both"
                    .to_string(),
            ),
            (None, None) => Err(
                "needs a \"command\" (a local process over stdio) or a \"url\" (an HTTP \
                 endpoint)"
                    .to_string(),
            ),
        }
    }

    /// The endpoint, for a list row or an error message: the command line of a
    /// stdio server (`rea --mcp`), or the URL of an HTTP one.
    pub fn endpoint(&self) -> String {
        if let Some(url) = self.url.as_ref() {
            return url.clone();
        }
        std::iter::once(self.command.as_deref().unwrap_or(""))
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(command: &str) -> ServerSpec {
        serde_json::from_value(serde_json::json!({ "command": command })).unwrap()
    }

    fn add(home: &Path, name: &str, command: &str, sandbox_managed: bool) -> Result<(), String> {
        apply_mcp_mutation(
            home,
            McpMutation::Add {
                name: name.to_owned(),
                spec: Box::new(spec(command)),
            },
            sandbox_managed,
        )
    }

    fn old_config(path: &Path, specs: &[(&str, &str)]) {
        let mut config = McpConfig::default();
        config.servers.extend(
            specs
                .iter()
                .map(|(name, command)| (name.to_string(), spec(command))),
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
    }

    #[test]
    fn legacy_user_migration_is_lazy_and_preserves_the_original_bytes() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        prepare_mcp_config(&home).unwrap();
        assert!(load_mcp_config(&home).unwrap().servers.is_empty());
        assert!(!home.exists());

        let source = home.join(CONFIG_FILE);
        fs::create_dir(&home).unwrap();
        let body = br#"{ "servers": { "existing": { "command": "existing-tool" } } }"#;
        fs::write(&source, body).unwrap();

        prepare_mcp_config(&home).unwrap();
        prepare_mcp_config(&home).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(user_mcp_config_path(&home)).unwrap(), body);
        let config = load_mcp_config(&home).unwrap();
        assert_eq!(config.servers["existing"], spec("existing-tool"));
        assert!(config.sandbox_managed.is_empty());
    }

    #[test]
    fn migration_preserves_both_sandbox_layouts_and_their_collisions() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let old_sandbox = home.join("sandbox-mcp");
        let old_runtime = old_sandbox.join("node");
        let moved_sandbox = sandbox_mcp_dir(home);
        old_config(&user_mcp_config_path(home), &[("shared", "ordinary")]);
        old_config(
            &home.join(CONFIG_FILE),
            &[
                ("shared", "ordinary-legacy"),
                ("canonical", "ordinary-canonical"),
            ],
        );
        old_config(
            &old_sandbox.join(CONFIG_FILE),
            &[("shared", "sandbox-old"), ("shared-sandbox", "own-name")],
        );
        old_config(
            &moved_sandbox.join(CONFIG_FILE),
            &[
                ("shared", "sandbox-new"),
                ("canonical", "ordinary-canonical"),
            ],
        );
        fs::create_dir(&old_runtime).unwrap();

        prepare_mcp_config(home).unwrap();
        let merged = load_mcp_config(home).unwrap();
        assert_eq!(merged.servers["shared"], spec("ordinary"));
        assert_eq!(merged.servers["shared-legacy"], spec("ordinary-legacy"));
        assert_eq!(merged.servers["shared-sandbox"], spec("own-name"));
        assert_eq!(merged.servers["shared-sandbox-2"], spec("sandbox-old"));
        assert_eq!(merged.servers["shared-sandbox-3"], spec("sandbox-new"));
        assert_eq!(merged.servers["canonical"], spec("ordinary-canonical"));
        assert_eq!(
            merged.sandbox_managed,
            BTreeSet::from([
                "shared-sandbox".to_owned(),
                "shared-sandbox-2".to_owned(),
                "shared-sandbox-3".to_owned(),
            ])
        );
        assert!(old_runtime.is_dir());
        for path in [home, &old_sandbox, &moved_sandbox] {
            assert!(!path.join(CONFIG_FILE).exists());
        }

        // Simulate a retry after persist succeeded but before cleanup.
        fs::remove_file(user_mcp_config_path(home).with_file_name(SANDBOX_MIGRATION_MARKER))
            .unwrap();
        old_config(&old_sandbox.join(CONFIG_FILE), &[("shared", "sandbox-old")]);
        prepare_mcp_config(home).unwrap();
        let retried = load_mcp_config(home).unwrap();
        assert_eq!(retried.servers, merged.servers);
        assert_eq!(retried.sandbox_managed, merged.sandbox_managed);
        assert!(!old_sandbox.join(CONFIG_FILE).exists());

        // Sandbox runtime writes to the retired filename are never imported.
        fs::write(moved_sandbox.join(CONFIG_FILE), b"{broken").unwrap();
        prepare_mcp_config(home).unwrap();
        add(home, "last", "ordinary-last", false).unwrap();
        let current = load_mcp_config(home).unwrap();
        assert_eq!(current.servers.len(), merged.servers.len() + 1);
        assert_eq!(current.sandbox_managed, merged.sandbox_managed);
    }

    #[test]
    fn late_legacy_user_registration_can_keep_a_name_held_by_a_sandbox() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        add(home, "shared", "sandbox-command", true).unwrap();
        old_config(&home.join(CONFIG_FILE), &[("shared", "ordinary-command")]);
        prepare_mcp_config(home).unwrap();

        let config = load_mcp_config(home).unwrap();
        assert_eq!(config.servers["shared"], spec("ordinary-command"));
        assert_eq!(config.servers["shared-sandbox"], spec("sandbox-command"));
        assert_eq!(
            config.sandbox_managed,
            BTreeSet::from(["shared-sandbox".to_owned()])
        );
    }

    #[test]
    fn mutations_share_one_file_and_protect_ordinary_registrations() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        // A stale hand-edited provenance entry does not affect an ordinary add.
        let shared = user_mcp_config_path(home);
        fs::create_dir_all(shared.parent().unwrap()).unwrap();
        fs::write(&shared, r#"{"sandbox_managed":["ordinary"]}"#).unwrap();
        add(home, "ordinary", "regular-cli", false).unwrap();
        add(home, "managed", "model-tool", true).unwrap();
        assert!(add(home, "ordinary", "replacement", true)
            .unwrap_err()
            .contains("already exists"));
        let remove = |name: &str, sandbox_managed| {
            apply_mcp_mutation(
                home,
                McpMutation::Remove {
                    name: name.to_owned(),
                },
                sandbox_managed,
            )
        };
        assert!(remove("ordinary", true)
            .unwrap_err()
            .contains("outside the FutureOS sandbox"));
        assert_eq!(
            load_mcp_config(home).unwrap().sandbox_managed,
            BTreeSet::from(["managed".to_owned()])
        );

        remove("managed", true).unwrap();
        assert!(remove("managed", false)
            .unwrap_err()
            .contains("no MCP server named"));
        remove("ordinary", false).unwrap();
        assert!(load_mcp_config(home).unwrap().servers.is_empty());
        assert!(!sandbox_mcp_dir(home).join(CONFIG_FILE).exists());
        let error = add(home, "invalid name", "model-tool", true).unwrap_err();
        assert!(error.contains("not a usable server name"));
    }

    #[derive(Default)]
    struct CountingSync {
        file: std::sync::atomic::AtomicUsize,
        #[cfg(unix)]
        directory: std::sync::atomic::AtomicUsize,
    }

    impl CountingSync {
        fn file_syncs(&self) -> usize {
            self.file.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn directory_syncs(&self) -> usize {
            #[cfg(unix)]
            {
                self.directory.load(std::sync::atomic::Ordering::SeqCst)
            }
            #[cfg(not(unix))]
            {
                0
            }
        }
    }

    impl StoreSync for CountingSync {
        fn file(&self, _file: &File) -> io::Result<()> {
            self.file.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        #[cfg(unix)]
        fn directory(&self, _directory: &File) -> io::Result<()> {
            self.directory
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    struct FailingFileSync;

    impl StoreSync for FailingFileSync {
        fn file(&self, _file: &File) -> io::Result<()> {
            Err(io::Error::other("injected file sync failure"))
        }

        #[cfg(unix)]
        fn directory(&self, _directory: &File) -> io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    struct FailingDirectorySync;

    #[cfg(unix)]
    impl StoreSync for FailingDirectorySync {
        fn file(&self, _file: &File) -> io::Result<()> {
            Ok(())
        }

        fn directory(&self, _directory: &File) -> io::Result<()> {
            Err(io::Error::other("injected directory sync failure"))
        }
    }

    #[test]
    fn serializes_concurrent_terminal_and_sandbox_mutations() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        // Registry creation and the one-time sandbox migration belong to setup.
        // The terminal fsyncs are replaced by a deterministic counting double
        // so the eight mutations contest only the real shared file lock and
        // read-modify-write serialization, not host disk latency. Production
        // writes (`apply_mcp_mutation`) still call `File::sync_all`.
        initialize_sandbox_mcp(home).unwrap();
        let sync = CountingSync::default();
        std::thread::scope(|scope| {
            for index in 0..8 {
                let sync = &sync;
                scope.spawn(move || {
                    apply_mcp_mutation_with_sync(
                        home,
                        McpMutation::Add {
                            name: format!("tool-{index}"),
                            spec: Box::new(spec("tool")),
                        },
                        index % 2 == 0,
                        sync,
                    )
                    .unwrap()
                });
            }
        });
        assert_eq!(
            sync.file_syncs(),
            8,
            "each serialized mutation must sync its temporary configuration once"
        );
        #[cfg(unix)]
        assert_eq!(
            sync.directory_syncs(),
            8,
            "each serialized mutation must sync the registry directory once"
        );
        #[cfg(not(unix))]
        assert_eq!(
            sync.directory_syncs(),
            0,
            "Windows does not sync the registry directory"
        );
        let config = load_mcp_config(home).unwrap();
        let expected_names: BTreeSet<String> =
            (0..8).map(|index| format!("tool-{index}")).collect();
        let expected_managed: BTreeSet<String> = (0..8)
            .filter(|index| index % 2 == 0)
            .map(|index| format!("tool-{index}"))
            .collect();
        assert_eq!(
            config.servers.keys().cloned().collect::<BTreeSet<_>>(),
            expected_names
        );
        assert_eq!(config.sandbox_managed, expected_managed);
        assert!(config
            .servers
            .values()
            .all(|server| server == &spec("tool")));
    }

    #[test]
    fn a_sync_failure_does_not_publish_an_incomplete_configuration() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        initialize_sandbox_mcp(home).unwrap();
        let add_with_sync = |name: &str, sync: &dyn StoreSync| {
            apply_mcp_mutation_with_sync(
                home,
                McpMutation::Add {
                    name: name.to_owned(),
                    spec: Box::new(spec("tool")),
                },
                false,
                sync,
            )
        };

        // A failed file sync on an empty registry must not publish the file.
        let error = add_with_sync("failed", &FailingFileSync).unwrap_err();
        assert!(error.contains("injected file sync failure"), "{error}");
        assert!(!user_mcp_config_path(home).exists());
        assert!(load_mcp_config(home).unwrap().servers.is_empty());

        // A failed file sync on an existing registry leaves the previous
        // complete configuration in place.
        add(home, "first", "first-tool", false).unwrap();
        let error = add_with_sync("second", &FailingFileSync).unwrap_err();
        assert!(error.contains("injected file sync failure"), "{error}");
        let config = load_mcp_config(home).unwrap();
        assert_eq!(
            config.servers.keys().cloned().collect::<Vec<_>>(),
            vec!["first".to_owned()]
        );
        assert_eq!(config.servers["first"], spec("first-tool"));

        // The failed write leaves no temporary file behind, only the registry,
        // its lock and the migration marker.
        let registry = user_mcp_config_path(home);
        let mut names: Vec<String> = fs::read_dir(registry.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                CONFIG_FILE.to_owned(),
                "mcp.json.lock".to_owned(),
                SANDBOX_MIGRATION_MARKER.to_owned(),
            ]
        );

        #[cfg(unix)]
        {
            // A directory-sync failure reports the error after the rename; the
            // published file is still the complete new configuration.
            let error = add_with_sync("second", &FailingDirectorySync).unwrap_err();
            assert!(
                error.contains("could not sync the MCP registry directory"),
                "{error}"
            );
            let config = load_mcp_config(home).unwrap();
            assert_eq!(config.servers.len(), 2);
            assert_eq!(config.servers["second"], spec("tool"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn untrusted_legacy_symlinks_and_fifos_are_retained_without_reading_or_blocking() {
        use std::os::unix::fs::symlink;
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        let outside = fixture.path().join("outside");
        let unrelated = outside.join(CONFIG_FILE);
        old_config(&unrelated, &[("outside", "outside-tool")]);

        let source = sandbox_mcp_dir(&home).join(CONFIG_FILE);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        symlink(&outside, home.join("sandbox-mcp")).unwrap();
        let source_path = std::ffi::CString::new(source.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: the path is a live, NUL-terminated C string.
        assert_eq!(unsafe { libc::mkfifo(source_path.as_ptr(), 0o600) }, 0);

        initialize_sandbox_mcp(&home).unwrap();
        assert!(fs::read_to_string(&unrelated)
            .unwrap()
            .contains("outside-tool"));
        assert!(load_mcp_config(&home).unwrap().servers.is_empty());
        assert!(fs::symlink_metadata(&source).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn shared_registry_rejects_linked_configurations_and_parents() {
        use std::os::unix::fs::symlink;
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        let outside = fixture.path().join("outside");
        let outside_config = outside.join(CONFIG_FILE);
        old_config(&outside_config, &[("outside", "outside-tool")]);

        fs::create_dir(&home).unwrap();
        let shared = user_mcp_config_path(&home);
        let parent = shared.parent().unwrap();
        symlink(&outside, parent).unwrap();
        assert!(load_mcp_config(&home)
            .unwrap_err()
            .contains("real directory"));
        assert!(add(&home, "own", "own-tool", false).is_err());
        fs::remove_file(parent).unwrap();
        fs::create_dir(parent).unwrap();

        fs::hard_link(&outside_config, &shared).unwrap();
        assert!(load_mcp_config(&home)
            .unwrap_err()
            .contains("one hard link"));
        assert!(add(&home, "own", "own-tool", false).is_err());
        fs::remove_file(&shared).unwrap();

        symlink(&outside_config, &shared).unwrap();
        assert!(load_mcp_config(&home)
            .unwrap_err()
            .contains("could not read"));
        assert!(add(&home, "own", "own-tool", false).is_err());
        assert!(fs::read_to_string(outside_config)
            .unwrap()
            .contains("outside-tool"));
    }

    /// A transport is decided by which key is set. Every wrong combination is
    /// named at the one place that holds the whole spec — before a process is
    /// spawned or a connection attempted — and `endpoint` is that same decision
    /// read back for a list row or an error message.
    #[test]
    fn a_spec_names_its_transport_and_refuses_every_mixed_configuration() {
        let stdio: ServerSpec = serde_json::from_value(
            serde_json::json!({"command": "rea", "args": ["--mcp", "serve"]}),
        )
        .unwrap();
        assert_eq!(stdio.transport().unwrap(), Transport::Stdio);
        assert_eq!(stdio.endpoint(), "rea --mcp serve");

        let http: ServerSpec = serde_json::from_value(serde_json::json!({
            "url": "https://mcp.test/sse",
            "headers": {"Authorization": "Bearer token"},
        }))
        .unwrap();
        assert_eq!(http.transport().unwrap(), Transport::Http);
        assert_eq!(http.endpoint(), "https://mcp.test/sse");

        // HTTP-only settings on a stdio server, process-only settings on an HTTP
        // one, both keys, and neither: four mistakes, four different answers.
        for (value, expected) in [
            (
                serde_json::json!({"command": "rea", "headers": {"A": "b"}}),
                "sets \"headers\"",
            ),
            (
                serde_json::json!({"url": "https://mcp.test/sse", "args": ["--x"]}),
                "sets \"args\", \"env\" or \"cwd\"",
            ),
            (
                serde_json::json!({"command": "rea", "url": "https://mcp.test/sse"}),
                "not both",
            ),
            (serde_json::json!({}), "needs a \"command\""),
        ] {
            let spec: ServerSpec = serde_json::from_value(value.clone()).unwrap();
            let error = spec.transport().unwrap_err();
            assert!(
                error.contains(expected),
                "{value} must be refused with {expected:?}, got {error:?}"
            );
        }
    }

    /// The validation that runs before the registry is opened: a URL that is not
    /// an HTTP endpoint and an environment entry that cannot be an environment
    /// variable are refused with the server's name, and nothing is written.
    #[test]
    fn a_url_that_is_not_http_and_an_unusable_environment_entry_are_refused_unwritten() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let add_spec = |value: serde_json::Value| {
            apply_mcp_mutation(
                home,
                McpMutation::Add {
                    name: "remote".to_owned(),
                    spec: Box::new(serde_json::from_value(value).unwrap()),
                },
                false,
            )
        };

        let error = add_spec(serde_json::json!({"url": "ftp://mcp.test/listen"})).unwrap_err();
        assert!(
            error.contains("must start with http:// or https://"),
            "{error}"
        );
        assert!(
            !user_mcp_config_path(home).exists(),
            "a refused spec must not create the registry"
        );

        let error =
            add_spec(serde_json::json!({"command": "rea", "env": {"": "value"}})).unwrap_err();
        assert!(error.contains("invalid environment entry"), "{error}");
        let error =
            add_spec(serde_json::json!({"command": "rea", "env": {"PORT": 8080}})).unwrap_err();
        assert!(error.contains("invalid environment entry"), "{error}");
        assert!(
            !user_mcp_config_path(home).exists(),
            "neither refusal may leave a registry behind"
        );
    }

    /// A registry written as nothing but whitespace means "empty"; one that is not
    /// JSON at all is an error that names the file, so an operator can find it.
    #[test]
    fn a_blank_registry_reads_as_empty_and_a_malformed_one_names_its_file() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        let shared = user_mcp_config_path(home);
        fs::create_dir_all(shared.parent().unwrap()).unwrap();

        fs::write(&shared, b"  \n\t\n").unwrap();
        assert!(load_mcp_config(home).unwrap().servers.is_empty());

        fs::write(&shared, br#"{"servers": {"half": "#).unwrap();
        let error = load_mcp_config(home).unwrap_err();
        assert!(error.contains("is not valid"), "{error}");
        assert!(
            error.contains("mcp.json"),
            "the message must name the file an operator has to fix: {error}"
        );
    }

    /// The legacy reader refuses a registry above its byte cap from the stat
    /// alone: a 16 MiB file is never read into memory to discover that it is too
    /// large, and the refused file is left where the operator can see it.
    #[test]
    fn a_legacy_registry_above_the_byte_cap_is_refused_without_reading_it() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        fs::create_dir_all(&home).unwrap();
        let legacy = home.join(CONFIG_FILE);
        let file = fs::File::create(&legacy).unwrap();
        // Sparse: the length is what makes it too large, so nothing is allocated.
        file.set_len(MAX_LEGACY_CONFIG_BYTES + 1).unwrap();
        drop(file);

        let error = prepare_mcp_config(&home).unwrap_err();
        assert!(error.contains("too large"), "{error}");
        assert!(legacy.exists(), "a refused registry is not deleted");
    }

    /// Unlinking the migrated legacy file is idempotent: a concurrent cleaner
    /// may already have removed it, and that is the same end state, not an
    /// error. The second call is the positive control for the `NotFound` arm.
    #[test]
    fn removing_a_legacy_registry_twice_is_idempotent() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(CONFIG_FILE);
        fs::write(&path, b"{\"servers\":{}}").unwrap();
        let directory = RegistryDirectory::open(fixture.path()).unwrap();

        directory.remove_config_file().unwrap();
        assert!(!path.exists());
        directory.remove_config_file().unwrap();
    }

    /// `NotFound` is harmless, but a directory occupying the filename is an
    /// operator-visible error: unlinking it as though it were the migrated
    /// registry must neither succeed nor recursively remove that directory.
    #[test]
    fn a_legacy_registry_directory_is_not_unlinked_as_a_file() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join(CONFIG_FILE);
        fs::create_dir(&path).unwrap();
        let directory = RegistryDirectory::open(fixture.path()).unwrap();

        let error = directory.remove_config_file().unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::NotFound, "{error}");
        assert!(path.is_dir(), "the unexpected directory is left alone");
    }

    /// Migration re-reads the legacy body before deleting it. A writer that got
    /// there first must not lose its registration: the difference is reported so
    /// the next migration imports both.
    #[test]
    fn a_legacy_registry_that_changed_while_being_migrated_is_kept() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        old_config(&home.join(CONFIG_FILE), &[("first", "one")]);
        let legacy = LegacyRegistry::load(home).unwrap().unwrap();
        // The other writer's registration lands after this migration read it.
        old_config(
            &home.join(CONFIG_FILE),
            &[("first", "one"), ("second", "two")],
        );

        let error = legacy.clear_persisted_file().unwrap_err();
        assert!(
            error.contains("changed while it was being migrated"),
            "{error}"
        );
        assert!(
            home.join(CONFIG_FILE).exists(),
            "the newer bytes are what the next migration has to import"
        );
    }

    /// The directory guard is what keeps the registry inside the active home, and
    /// one shape reaches it that no product path builds: a `..` tail, which
    /// canonicalizes to a directory the path no longer names directly. The check
    /// is two containment tests (the path inside its direct child, and back), and
    /// both must be satisfied or the directory is refused — otherwise an alias
    /// could hand the registry a parent outside the home.
    #[test]
    fn a_directory_named_through_its_own_parent_component_is_refused() {
        let fixture = tempfile::tempdir().unwrap();
        let inner = fixture.path().join("a").join("b");
        fs::create_dir_all(&inner).unwrap();

        // Positive control: the same directory, named by its own last component,
        // is accepted and returned canonicalized.
        assert_eq!(
            validate_directory(&inner).unwrap(),
            paths::canonicalize_existing(&inner).unwrap()
        );

        // `a/b/..` names `a` through `b`, so its canonical form is not the direct
        // child of the parent it claims: the guard refuses it.
        let climbing = fixture.path().join("a").join("b").join("..");
        let error = validate_directory(&climbing).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error
                .to_string()
                .contains("must stay within the active FutureOS home"),
            "{error}"
        );
    }

    /// A legacy sandbox registry that cannot be decoded is reported and retained:
    /// those bytes are what a fixed migration needs, and deleting them would drop
    /// a registration nobody asked to lose.
    #[test]
    fn an_unreadable_legacy_sandbox_registry_is_retained_and_reported() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        let legacy = home.join("sandbox-mcp").join(CONFIG_FILE);
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, b"{ not a registry").unwrap();

        prepare_mcp_config(&home).unwrap();
        assert!(
            legacy.exists(),
            "an unreadable legacy registry is not deleted"
        );
        assert!(
            load_mcp_config(&home).unwrap().servers.is_empty(),
            "nothing may be imported from bytes that could not be decoded"
        );
    }

    /// The URL gate has two outcomes, and only the refusal was ever asserted:
    /// an http endpoint passes the same check that rejects `ftp://`, reaches the
    /// store, and reads back byte-identical. Without this arm a gate that
    /// refused *every* url would still be green on the refusal test.
    #[test]
    fn an_http_endpoint_passes_the_gate_the_ftp_one_fails() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path();
        for url in ["https://mcp.test/sse", "http://127.0.0.1:8931/mcp"] {
            apply_mcp_mutation(
                home,
                McpMutation::Add {
                    name: format!("remote-{}", url.len()),
                    spec: Box::new(
                        serde_json::from_value(serde_json::json!({ "url": url })).unwrap(),
                    ),
                },
                false,
            )
            .unwrap_or_else(|error| panic!("{url} is a valid endpoint: {error}"));
        }
        let stored = load_mcp_config(home).unwrap();
        assert_eq!(
            stored
                .servers
                .values()
                .filter_map(|s| s.url.as_deref())
                .count(),
            2,
            "both endpoints are stored: {stored:?}"
        );
        assert!(stored
            .servers
            .values()
            .any(|s| s.url.as_deref() == Some("https://mcp.test/sse")));
    }

    /// A home that is not a directory cannot hold a registry: the storage path
    /// under it is not "absent", it is unreadable (`ENOTDIR`), and that must be
    /// an error naming the path rather than a silent empty configuration.
    #[test]
    fn a_home_that_is_a_regular_file_cannot_hold_a_registry() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("future");
        fs::write(&home, b"not a directory").unwrap();

        let error = prepare_mcp_config(&home).expect_err("a file home has no storage dir");
        assert!(
            error.contains("could not read") || error.contains("Not a directory"),
            "the refusal must name the unreadable path, got {error}"
        );
        assert!(
            error.contains(home.to_string_lossy().as_ref()),
            "the refusal must identify the file home, got {error}"
        );
        assert!(home.is_file(), "the fixture file is left untouched");
        assert_eq!(fs::read(&home).unwrap(), b"not a directory");
    }
}
