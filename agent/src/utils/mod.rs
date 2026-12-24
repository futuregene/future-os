//! Utility functions — matching Go internal/utils

use std::collections::VecDeque;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const IMAGE_CACHE_ENTRIES: usize = 32;
const IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
const IMAGE_CACHE_MAX_ENTRY_BYTES: usize = 8 * 1024 * 1024;

// Content identity, not path/mtime: replacing a file while preserving its
// timestamp and length must never resurrect the previous image in a prompt.
type ImageCacheKey = [u8; 32];

#[derive(Clone, Debug)]
pub struct ModelImage {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    /// Actual region size after clamping a requested crop; `None` for a full image.
    pub crop: Option<(u32, u32)>,
}

#[derive(Default)]
struct ImageUrlCache {
    entries: VecDeque<(ImageCacheKey, ModelImage)>,
    bytes: usize,
}

static IMAGE_URL_CACHE: LazyLock<parking_lot::Mutex<ImageUrlCache>> =
    LazyLock::new(Default::default);

impl ImageUrlCache {
    fn get(&mut self, key: &ImageCacheKey) -> Option<ModelImage> {
        let index = self
            .entries
            .iter()
            .position(|(candidate, _)| candidate == key)?;
        let entry = self.entries.remove(index)?;
        let image = entry.1.clone();
        self.entries.push_back(entry);
        Some(image)
    }

    fn put(&mut self, key: ImageCacheKey, image: &ModelImage) {
        let len = image.data_url.len();
        if len > IMAGE_CACHE_MAX_ENTRY_BYTES {
            return;
        }
        if let Some(index) = self
            .entries
            .iter()
            .position(|(candidate, _)| candidate == &key)
        {
            if let Some((_, old)) = self.entries.remove(index) {
                self.bytes = self.bytes.saturating_sub(old.data_url.len());
            }
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= IMAGE_CACHE_ENTRIES
                || self.bytes.saturating_add(len) > IMAGE_CACHE_BYTES)
        {
            if let Some((_, old)) = self.entries.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.data_url.len());
            }
        }
        self.bytes = self.bytes.saturating_add(len);
        self.entries.push_back((key, image.clone()));
    }
}

fn cached_image_url(key: &ImageCacheKey) -> Option<ModelImage> {
    IMAGE_URL_CACHE.lock().get(key)
}

fn remember_image_url(key: ImageCacheKey, image: &ModelImage) {
    IMAGE_URL_CACHE.lock().put(key, image);
}

/// Standard UUID v4 for new application-owned identities. Time is stored in
/// record metadata, not embedded in the identity. All 122 random bits remain.
pub fn generate_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Public journal/operation identity uses the same canonical 36-character UUID
/// as database inspection. The storage adapter owns the 16-byte representation.
pub fn generate_entry_id() -> String {
    generate_id()
}

/// encode_cwd converts a filesystem path into a safe directory name using base32.
/// Matches Go: `base32.StdEncoding.WithPadding(base32.NoPadding).EncodeToString([]byte(s))`
pub fn encode_cwd(cwd: &str) -> String {
    let s = cwd.strip_prefix('/').unwrap_or(cwd);
    let s = if s.is_empty() || s == "." { "root" } else { s };
    let encoded = base32::encode(base32::Alphabet::Rfc4648 { padding: false }, s.as_bytes());
    // Remove padding (Go uses NoPadding)
    encoded.trim_end_matches('=').to_lowercase()
}

/// Normalize a workspace cwd for storage: trim surrounding whitespace and
/// trailing path separators, but preserve the filesystem root. The root
/// directory "/" would otherwise collapse to an empty string
/// (`"/".trim_end_matches(['/', '\\'])` is empty), and an empty cwd later
/// fails workspace validation with the misleading "workspace path does not
/// exist: " — so a path that is entirely separators is kept verbatim.
pub fn normalize_cwd(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']).to_string();
    if trimmed.is_empty() && !path.trim().is_empty() {
        // All separators (e.g. "/"): the root. Keep it instead of returning
        // an empty path that workspace validation would reject.
        path.trim().to_string()
    } else {
        trimmed
    }
}

/// Detect image MIME type from file extension
pub fn detect_image_mime_type_from_extension(path: &Path) -> Option<String> {
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "png" => Some("image/png".to_string()),
        "jpg" | "jpeg" => Some("image/jpeg".to_string()),
        "gif" => Some("image/gif".to_string()),
        "webp" => Some("image/webp".to_string()),
        "svg" => Some("image/svg+xml".to_string()),
        "bmp" => Some("image/bmp".to_string()),
        _ => None,
    }
}

/// Detect image MIME type by reading file header magic bytes
pub fn detect_image_mime_type(path: &Path) -> Option<String> {
    use std::fs::File;
    use std::io::Read;
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    match &header[..4] {
        [0x89, 0x50, 0x4E, 0x47] => Some("image/png".to_string()),
        [0xFF, 0xD8, 0xFF, _] => Some("image/jpeg".to_string()),
        [0x47, 0x49, 0x46, _] => Some("image/gif".to_string()),
        [0x52, 0x49, 0x46, 0x46] if &header[8..12] == b"WEBP" => Some("image/webp".to_string()),
        _ => None,
    }
}

const MAX_IMAGE_SOURCE_BYTES: usize = 25 * 1024 * 1024;

/// Read a user-attached image and return a `data:<mime>;base64,…` URL for a
/// vision model's image_url block. Oversized images are downscaled so one
/// attachment can't blow up the model request (mirrors opencode's normalize):
/// an image within `MAX_DIM`×`MAX_DIM` whose base64 is ≤ `MAX_BASE64_BYTES` is
/// used verbatim (format preserved); otherwise it's resized to fit `MAX_DIM`
/// and JPEG-re-encoded at decreasing quality until it fits. Returns `None` when
/// the file can't be read/decoded or won't fit even at the lowest quality — the
/// caller then skips the image (a path reference is useless: it's unreadable or
/// too large either way).
pub fn image_data_url_for_model(path: &str) -> Option<String> {
    image_data_url_for_model_sized(path).map(|image| image.data_url)
}

/// Like [`image_data_url_for_model`], also returning the source image's pixel
/// dimensions so a caller can reason about crop coordinates.
pub fn image_data_url_for_model_sized(path: &str) -> Option<ModelImage> {
    load_model_image(path, false)
}

pub(crate) fn attachment_image_url(path: &str, original: bool) -> Option<String> {
    load_model_image(path, original).map(|image| image.data_url)
}

fn load_model_image(path: &str, original: bool) -> Option<ModelImage> {
    use std::io::Read as _;
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_SOURCE_BYTES as u64 {
        return None;
    }
    // A source may grow or be replaced between metadata and admission.
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    std::fs::File::open(path)
        .ok()?
        .take(MAX_IMAGE_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    encode_model_image(&bytes, original)
}

// ── Audio / video attachments ────────────────────────────────────────────

/// Raw audio bytes are base64-inlined into the request; keep the encoded URL
/// under the providers' 50 MiB inline media ceiling.
const MAX_AUDIO_SOURCE_BYTES: usize = 30 * 1024 * 1024;
/// Bound the video even when its data URL is later uploaded as a file.
const MAX_VIDEO_SOURCE_BYTES: usize = 32 * 1024 * 1024;

pub fn detect_audio_mime_type_from_extension(path: &Path) -> Option<String> {
    let mime = match path.extension()?.to_str()?.to_lowercase().as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" | "aac" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "webm" => "audio/webm",
        "flac" => "audio/flac",
        "pcm" => "audio/pcm",
        _ => return None,
    };
    Some(mime.to_string())
}

pub fn detect_video_mime_type_from_extension(path: &Path) -> Option<String> {
    let mime = match path.extension()?.to_str()?.to_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mpg" | "mpeg" => "video/mpeg",
        "3gp" => "video/3gpp",
        _ => return None,
    };
    Some(mime.to_string())
}

/// Classify an attachment path by extension when its declared kind is a
/// generic `"file"`. Explicit `image`/`audio`/`video` kinds always win.
pub fn attachment_media_kind<'a>(kind: &'a str, path: &str) -> &'a str {
    if matches!(kind, "image" | "audio" | "video") {
        return kind;
    }
    let path = Path::new(path);
    if detect_audio_mime_type_from_extension(path).is_some() {
        "audio"
    } else if detect_video_mime_type_from_extension(path).is_some() {
        "video"
    } else {
        kind
    }
}

/// Admission reserves the exact URL size before reading or encoding. Keep
/// the open handle so a replacement path cannot change the planned input.
pub(crate) struct MediaSource {
    file: std::fs::File,
    size: usize,
    prefix: String,
}

impl MediaSource {
    pub(crate) fn open(kind: &str, path: &str) -> Option<Self> {
        let path = Path::new(path);
        let (mime, limit) = match kind {
            "audio" => (
                detect_audio_mime_type_from_extension(path)?,
                MAX_AUDIO_SOURCE_BYTES,
            ),
            "video" => (
                detect_video_mime_type_from_extension(path)?,
                MAX_VIDEO_SOURCE_BYTES,
            ),
            _ => return None,
        };
        // Avoid opening special files (in particular, blocking on a pipe).
        if !std::fs::metadata(path).ok()?.is_file() {
            return None;
        }
        let file = std::fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > limit as u64 {
            return None;
        }
        Some(Self {
            file,
            size: meta.len() as usize,
            prefix: format!("data:{mime};base64,"),
        })
    }

    pub(crate) fn encoded_len(&self) -> usize {
        self.prefix.len() + self.size.div_ceil(3) * 4
    }

    pub(crate) fn data_url(self) -> Option<String> {
        use base64::Engine as _;
        use std::io::Read as _;
        let mut bytes = Vec::with_capacity(self.size + 1);
        self.file
            .take(self.size as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() != self.size {
            return None;
        }
        let mut url = self.prefix;
        base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut url);
        Some(url)
    }
}

/// Read a user-attached audio file and return a `data:audio/...;base64,...`
/// URL for an audio_url content block. Returns `None` when the extension is
/// not a known audio format, the file cannot be read, or it is too large.
pub fn audio_data_url_for_model(path: &str) -> Option<String> {
    MediaSource::open("audio", path)?.data_url()
}

/// Read a user-attached video file and return a `data:video/...;base64,...`
/// URL for a video_url content block.
pub fn video_data_url_for_model(path: &str) -> Option<String> {
    MediaSource::open("video", path)?.data_url()
}

/// Split a `data:<mime>;base64,<payload>` URL into `(mime, payload)`. Returns
/// `None` for remote URLs or non-base64 data URLs.
pub fn split_base64_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (header, data) = rest.split_once(',')?;
    let mime = header.strip_suffix(";base64")?;
    Some((mime.to_string(), data.to_string()))
}

/// Like [`image_data_url_for_model`], but first crops the image to the given
/// pixel rectangle so a model can inspect small details at full resolution.
/// The region is clamped to the image bounds; an empty or fully out-of-bounds
/// region returns `None`.
pub fn image_data_url_for_model_crop(
    path: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Option<String> {
    image_data_url_for_model_crop_sized(path, x, y, width, height).map(|image| image.data_url)
}

/// Like [`image_data_url_for_model_crop`], returning the source image's full
/// pixel dimensions alongside the cropped data URL.
pub fn image_data_url_for_model_crop_sized(
    path: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Option<ModelImage> {
    if std::fs::metadata(path).ok()?.len() > MAX_IMAGE_SOURCE_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (img_width, img_height) = (img.width(), img.height());
    if width == 0 || height == 0 || x >= img_width || y >= img_height {
        return None;
    }
    let width = width.min(img_width - x);
    let height = height.min(img_height - y);
    let crop_size = (width, height);
    let cropped = img.crop_imm(x, y, width, height);
    let mut png = Vec::new();
    cropped
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    let mut image = model_image_data_url(&png)?;
    image.width = img_width;
    image.height = img_height;
    image.crop = Some(crop_size);
    Some(image)
}

/// Accept only embedded images. Remote URLs may change after the parent turn.
pub(crate) fn normalize_inline_model_image(url: &str) -> Option<String> {
    use base64::Engine as _;
    let (header, data) = url.split_once(',')?;
    if !header.starts_with("data:image/")
        || !header.ends_with(";base64")
        || data.len() > MAX_IMAGE_SOURCE_BYTES.div_ceil(3) * 4
    {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    model_image_data_url(&bytes).map(|image| image.data_url)
}

fn model_image_data_url(bytes: &[u8]) -> Option<ModelImage> {
    encode_model_image(bytes, false)
}

fn encode_model_image(bytes: &[u8], original: bool) -> Option<ModelImage> {
    use base64::Engine as _;
    use sha2::Digest as _;

    // Retain high-detail screenshots within the same input and payload byte
    // budgets. Avoid turning a very compressible bitmap into unbounded tokens.
    let max_dim = if original { 6000 } else { 2000 };
    const MAX_BASE64_BYTES: usize = 5 * 1024 * 1024;

    let data_url = |mime: &str, bytes: &[u8]| {
        format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    };
    // Projected base64 length is ~4/3 of the raw byte count.
    let fits_base64 = |len: usize| len.div_ceil(3) * 4 <= MAX_BASE64_BYTES;

    if bytes.len() > MAX_IMAGE_SOURCE_BYTES {
        return None;
    }
    // The URL cache avoids repeated full decode + base64 work, but correctness
    // must not depend on filesystem timestamp granularity. Hashing the bytes we
    // actually read also closes the metadata/read replacement race.
    let key = <[u8; 32]>::from(
        sha2::Sha256::new()
            .chain_update([u8::from(original)])
            .chain_update(bytes)
            .finalize(),
    );
    if let Some(url) = cached_image_url(&key) {
        return Some(url);
    }

    // Validate the complete stream before sending original bytes. Header-only
    // dimensions would accept a truncated PNG/JPEG and turn what used to be a
    // skipped attachment into a provider-wide request failure.
    // Cap the decoder's allocation so a decompression bomb (a tiny file that
    // decodes to a huge bitmap) can't OOM the agent. 512MB comfortably fits any
    // legitimate photo/screenshot while rejecting absurd dimensions.
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let format = reader.format()?;
    let img = reader.decode().ok()?;
    let (width, height) = (img.width(), img.height());
    let pixels = f64::from(width) * f64::from(height);
    let max_dim = if original && pixels > 10_000_000.0 {
        max_dim.min((f64::from(width.max(height)) * (10_000_000.0 / pixels).sqrt()) as u32)
    } else {
        max_dim
    };

    // Small enough already: send the original bytes, keeping the source format
    // (e.g. PNG transparency) instead of forcing a JPEG re-encode.
    if width <= max_dim && height <= max_dim && fits_base64(bytes.len()) {
        let image = ModelImage {
            data_url: data_url(format.to_mime_type(), bytes),
            width,
            height,
            crop: None,
        };
        remember_image_url(key, &image);
        return Some(image);
    }

    // Downscale to fit MAX_DIM (aspect-preserving), then JPEG-compress at
    // decreasing quality until the payload fits.
    let scaled = if width > max_dim || height > max_dim {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let rgb = scaled.to_rgb8();
    // First quality whose JPEG fits the base64 budget wins. `None` (every
    // quality too big, or the encoder failed) means the caller skips the
    // image — with the current caps a 2000px JPEG at q40 is always far under
    // 5 MiB, so in practice this only triggers on an encoder error.
    let image = ModelImage {
        data_url: [80u8, 70, 60, 50, 40].into_iter().find_map(|quality| {
            let mut buf = Vec::new();
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
            let encoded = image::ImageEncoder::write_image(
                encoder,
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .is_ok();
            (encoded && fits_base64(buf.len())).then(|| data_url("image/jpeg", &buf))
        })?,
        width,
        height,
        crop: None,
    };
    remember_image_url(key, &image);
    Some(image)
}

/// Version string — injected at build time via build.rs from FUTURE_VERSION
/// (see scripts/version.mjs). Release builds are a plain `X.Y.Z`; dev builds
/// carry a `-<hash>` suffix (`+local[.dirty]` for local builds).
pub const VERSION: &str = env!("FUTURE_VERSION");

/// Build identity of this agent binary, injected by `agent/build.rs` and
/// reported through `get_agent_info`. `VERSION` alone cannot identify the code:
/// a release tag (`1.2.3`) and a coordinated test/nightly build
/// (`0.0.2-<run>+test`) contain no commit at all, so a client checking whether
/// the *running* process is the commit it is reading needs these separately.
/// `unknown` means the build had no git checkout.
pub const GIT_COMMIT: &str = env!("FUTURE_GIT_COMMIT");
pub const GIT_COMMIT_SHORT: &str = env!("FUTURE_GIT_COMMIT_SHORT");
pub const GIT_DIRTY: &str = env!("FUTURE_GIT_DIRTY");
pub const BUILD_TARGET: &str = env!("FUTURE_BUILD_TARGET");
pub const BUILD_PROFILE: &str = env!("FUTURE_BUILD_PROFILE");

/// The build identity as JSON, ready to merge into a response object.
///
/// `gitCommit` is `null` rather than the literal `"unknown"` when the build had
/// no checkout: a caller comparing it against `git rev-parse HEAD` must not read
/// "no commit recorded" as a commit name. `gitDirty` follows the same rule —
/// with no working tree there is nothing to be dirty, which is not the same as
/// verified clean.
pub fn build_identity_json() -> serde_json::Value {
    let known =
        |value: &str| (!value.is_empty() && value != "unknown").then(|| serde_json::json!(value));
    let commit_present = known(GIT_COMMIT).is_some();
    serde_json::json!({
        "gitCommit": known(GIT_COMMIT),
        "gitCommitShort": if commit_present { known(GIT_COMMIT_SHORT) } else { None },
        "gitDirty": commit_present.then(|| GIT_DIRTY == "1"),
        "buildTarget": known(BUILD_TARGET),
        "buildProfile": known(BUILD_PROFILE),
    })
}

/// Resolve the user home directory consistently for every Agent subsystem.
///
/// `HOME`/`USERPROFILE` are honoured first so isolated home redirects
/// (integration tests, portable setups) apply on every platform. Empty and
/// relative values are ignored: neither is safe as the root of credentials,
/// sandbox policy or capability state. On Windows the `dirs` crate alone reads
/// the token profile and therefore does not observe a redirected portable home.
pub fn home_dir_opt() -> Option<PathBuf> {
    home_dir_from(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        dirs::home_dir(),
    )
}

fn home_dir_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    system_home: Option<PathBuf>,
) -> Option<PathBuf> {
    home.into_iter()
        .chain(userprofile)
        .map(PathBuf::from)
        .find(|path| !path.as_os_str().is_empty() && path.is_absolute())
        .or(system_home)
}

/// User home directory, falling back to the OS temporary directory only on a
/// host where neither environment nor the platform profile API yields one.
pub fn home_dir() -> PathBuf {
    home_dir_opt().unwrap_or_else(std::env::temp_dir)
}

/// The configured FutureOS home override, when this process has one — set by
/// `FUTURE_HOME` (see [`future_home`]). `None` means the state root
/// is the default `~/.future`.
pub fn future_home_override() -> Option<PathBuf> {
    future_rpc::home::future_home_override()
}

/// FutureOS home root: the directory that owns all local Agent state
/// (`<home>/agent`, `<home>/run`, ...), normally `~/.future`.
///
/// `FUTURE_HOME` replaces the whole root, which is how a second, fully isolated
/// Agent instance runs beside the default one: its own singleton lock,
/// database, sessions, logs and local IPC endpoint. Only paths FutureOS owns
/// move — the user's real home (sandbox guards over `~/.ssh`, the shared
/// `~/.agents/skills` scope) is unaffected.
///
/// None only on a host where neither environment nor the platform profile API
/// yields a home directory (same edge case as [`home_dir_opt`]).
pub fn future_home_opt() -> Option<PathBuf> {
    future_home_from(future_home_override(), home_dir_opt())
}

fn future_home_from(override_dir: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    override_dir.or_else(|| home.map(|home| home.join(".future")))
}

/// FutureOS home root, falling back to the OS temporary directory only when no
/// home can be resolved at all (see [`future_home_opt`]).
pub fn future_home() -> PathBuf {
    future_home_opt().unwrap_or_else(|| std::env::temp_dir().join(".future"))
}

/// Default base session directory (contains per-cwd subdirectories)
pub fn default_session_dir(_cwd: &str) -> PathBuf {
    future_home().join("agent").join("sessions")
}

/// Default config directory
pub fn default_config_dir() -> PathBuf {
    future_home().join("agent")
}

/// Get default settings paths (global and project-level)
pub fn default_settings_paths() -> (PathBuf, PathBuf) {
    let home = default_config_dir();
    (
        home.join("settings.json"),
        PathBuf::from(".future/agent/settings.json"),
    )
}

/// Canonical path (resolve symlinks, absolute)
pub fn canonical_path(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// Detect if running in a terminal
pub fn is_tty() -> bool {
    std::io::stdin().is_terminal()
}

/// True when `path` lives under the FutureOS-managed data root (default
/// `~/.future/`, or the `FUTURE_HOME` override — see [`future_home`]). These
/// directories (chat temp workspaces, the agent's default workspace) are owned
/// by FutureOS, so the agent may auto-create and repair them. A user-chosen
/// workspace directory never qualifies — it must not be silently recreated or
/// chmod'ed.
pub fn is_future_managed_dir(path: &Path) -> bool {
    future_home_opt().is_some_and(|home| path.starts_with(home))
}

/// Ensure a workspace directory exists and is writable. Creates the directory
/// (and parents) if missing. When the directory exists but is not writable and
/// `auto_repair` is true, attempts a permission repair on Unix (grant owner
/// read/write/execute) before retrying once. `auto_repair` should only be true
/// for FutureOS-managed directories (see [`is_future_managed_dir`]); a user
/// workspace that is missing or blocked returns an error so the caller can
/// surface it instead of silently rebuilding the user's project dir. Returns an
/// error when the path is not a directory or a write test still fails.
pub fn ensure_workspace_accessible(path: &Path, auto_repair: bool) -> Result<(), std::io::Error> {
    // A plain file at the workspace path is never recoverable — reject it
    // before create_dir_all (which would fail with AlreadyExists anyway).
    if path.exists() && !path.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("workspace path is not a directory: {}", path.display()),
        ));
    }
    // FutureOS-managed dirs are auto-created when missing; a user workspace
    // that vanished is an error the caller surfaces (never silently rebuilt).
    if path.exists() {
        // Verify writability with a test file.
        let test = path.join(".future_write_test");
        return match std::fs::write(&test, b"") {
            Ok(()) => {
                let _ = std::fs::remove_file(&test);
                Ok(())
            }
            // Directory exists but the process can't write it. For FutureOS-
            // managed dirs, repair owner permissions and retry once (e.g. a
            // workspace chmod'ed read-only by a previous session). A user
            // workspace is left untouched — the caller surfaces the error.
            Err(_error) if auto_repair => {
                repair_dir_permissions(path)?;
                std::fs::write(&test, b"")?;
                let _ = std::fs::remove_file(&test);
                Ok(())
            }
            Err(error) => Err(error),
        };
    }
    if auto_repair {
        std::fs::create_dir_all(path)?;
        let test = path.join(".future_write_test");
        std::fs::write(&test, b"")?;
        let _ = std::fs::remove_file(&test);
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("workspace path does not exist: {}", path.display()),
        ))
    }
}

/// Grant the owner read/write/execute on `dir` (Unix only; a no-op elsewhere).
fn repair_dir_permissions(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let current = std::fs::metadata(dir)?.permissions();
        let mode = current.mode();
        // Add owner rwx — never strip any existing bits.
        let repaired = mode | 0o700;
        if repaired != mode {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(repaired))?;
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// ANSI color codes (matching Go constants)
pub mod ansi {
    pub const RESET: &str = "\x1b[0m";
    pub const BOLD: &str = "\x1b[1m";
    pub const RED: &str = "\x1b[31m";
    pub const GREEN: &str = "\x1b[32m";
    pub const YELLOW: &str = "\x1b[33m";
    pub const BLUE: &str = "\x1b[34m";
    pub const MAGENTA: &str = "\x1b[35m";
}

#[cfg(test)]
mod image_prep_tests {
    use super::image_data_url_for_model;

    fn write_png(tag: &str, w: u32, h: u32) -> std::path::PathBuf {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let path = std::env::temp_dir().join(format!(
            "futureos-imgtest-{}-{}.png",
            std::process::id(),
            tag
        ));
        img.save(&path).unwrap();
        path
    }

    #[test]
    fn bmp_with_nonstandard_extension_keeps_true_mime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attachment.bin");
        image::RgbImage::new(2, 2)
            .save_with_format(&path, image::ImageFormat::Bmp)
            .unwrap();
        let url = image_data_url_for_model(path.to_str().unwrap()).unwrap();
        assert!(url.starts_with("data:image/bmp;base64,"));
    }

    #[test]
    fn original_detail_has_a_separate_cache_and_preserves_wide_screenshots() {
        let p = write_png("wide", 3200, 40);
        let path = p.to_str().unwrap();
        let standard = super::attachment_image_url(path, false).unwrap();
        let original = super::attachment_image_url(path, true).unwrap();
        assert!(standard.starts_with("data:image/jpeg;"));
        assert_eq!(super::split_base64_data_url(&original).unwrap().1, {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(std::fs::read(&p).unwrap())
        });
        assert_eq!(super::attachment_image_url(path, false).unwrap(), standard);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn small_image_keeps_format() {
        let p = write_png("small", 64, 64);
        let url = image_data_url_for_model(p.to_str().unwrap());
        std::fs::remove_file(&p).ok();
        let url = url.expect("data url");
        // Within limits → original PNG bytes, format preserved.
        assert!(url.starts_with("data:image/png;base64,"), "{url:.40}");
    }

    #[test]
    fn oversized_image_is_downscaled_to_jpeg() {
        let p = write_png("big", 4000, 3000);
        let url = image_data_url_for_model(p.to_str().unwrap());
        std::fs::remove_file(&p).ok();
        let url = url.expect("data url");
        // Exceeds the 2000px cap → resized + JPEG re-encoded.
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url:.40}");
    }

    #[test]
    fn missing_or_undecodable_returns_none() {
        assert!(image_data_url_for_model("/no/such/file-xyz.png").is_none());
    }

    #[test]
    fn truncated_stream_with_a_valid_header_is_not_sent() {
        let path = write_png("truncated", 64, 64);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let truncated = std::fs::read(&path).unwrap();
        assert!(
            image::ImageReader::new(std::io::Cursor::new(&truncated))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .is_ok(),
            "the fixture must keep a readable dimensions header"
        );
        assert!(image_data_url_for_model(path.to_str().unwrap()).is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn cache_does_not_reuse_old_content_when_mtime_and_length_are_preserved() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replacement.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let first_bytes = std::fs::read(&path).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let first_url = image_data_url_for_model(path.to_str().unwrap()).unwrap();

        image::RgbImage::from_pixel(2, 2, image::Rgb([0, 255, 0]))
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let second_bytes = std::fs::read(&path).unwrap();
        assert_eq!(first_bytes.len(), second_bytes.len());
        assert_ne!(first_bytes, second_bytes);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();

        let second_url = image_data_url_for_model(path.to_str().unwrap()).unwrap();
        assert_ne!(second_url, first_url);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(second_url.split_once(",").unwrap().1)
            .unwrap();
        assert_eq!(decoded, second_bytes);
    }

    #[test]
    fn over_25mb_source_returns_none() {
        // Sparse file past MAX_SOURCE_BYTES: rejected before any decode work.
        let path =
            std::env::temp_dir().join(format!("futureos-imgtest-{}-huge.bin", std::process::id()));
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(26 * 1024 * 1024).unwrap();
        drop(f);
        assert!(image_data_url_for_model(path.to_str().unwrap()).is_none());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn small_dims_but_fat_bytes_reencode_without_resize() {
        // Dimensions under MAX_DIM but a payload over the base64 budget
        // (incompressible noise): takes the no-resize arm and JPEG-encodes.
        let mut state: u32 = 0x12345678;
        let img = image::RgbImage::from_fn(1200, 1200, |_, _| {
            // xorshift32 — deterministic high-entropy pixels.
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            image::Rgb([state as u8, (state >> 8) as u8, (state >> 16) as u8])
        });
        let path =
            std::env::temp_dir().join(format!("futureos-imgtest-{}-noise.png", std::process::id()));
        img.save(&path).unwrap();
        // Sanity: the fixture really is over the base64 budget, or the test
        // stops exercising the re-encode path.
        let raw_len = std::fs::metadata(&path).unwrap().len() as usize;
        assert!(
            raw_len.div_ceil(3) * 4 > 5 * 1024 * 1024,
            "fixture too small"
        );

        let url = image_data_url_for_model(path.to_str().unwrap());
        std::fs::remove_file(&path).ok();
        let url = url.expect("noise image should still fit after JPEG q80");
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url:.40}");
    }
}

#[cfg(test)]
mod image_url_tests {
    use super::*;

    /// A real PNG produced by the encoder the product code already depends on,
    /// so the fixture cannot be a magic string with a broken stream.
    fn png_data_url(width: u32, height: u32) -> String {
        use base64::Engine as _;
        use image::ImageEncoder as _;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![0x40u8; (width * height * 4) as usize],
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .expect("the PNG encoder must accept a solid RGBA bitmap");
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        )
    }

    #[test]
    fn an_embedded_png_is_accepted_and_forwarded_unchanged() {
        let source = png_data_url(4, 4);
        let normalized =
            normalize_inline_model_image(&source).expect("a 4x4 PNG data URL must be accepted");
        assert_eq!(
            normalized, source,
            "an image under the dimension and payload caps must be forwarded byte-for-byte \
             rather than re-encoded, but it came back as {normalized}"
        );
    }

    #[test]
    fn anything_that_is_not_an_embedded_base64_image_is_refused() {
        for (input, why) in [
            (
                "https://example.test/cat.png",
                "a remote URL may change after the parent turn",
            ),
            (
                "data:text/plain;base64,aGVsbG8=",
                "only image media types may be embedded",
            ),
            (
                "data:image/png,aGVsbG8=",
                "the payload must be base64-encoded",
            ),
            (
                "data:image/png;base64,!!!not base64!!!",
                "the payload must decode with the standard alphabet",
            ),
            (
                "data:image/png;base64,aGVsbG8=",
                "the decoded bytes must be a decodable image",
            ),
        ] {
            assert!(
                normalize_inline_model_image(input).is_none(),
                "{input:?} should be refused because {why}"
            );
        }
    }

    #[test]
    fn a_source_larger_than_the_cap_is_refused_before_any_decoding() {
        let oversized = vec![0u8; MAX_IMAGE_SOURCE_BYTES + 1];
        assert!(
            model_image_data_url(&oversized).is_none(),
            "{} bytes is above the {} byte source cap and must be refused",
            oversized.len(),
            MAX_IMAGE_SOURCE_BYTES
        );
    }
}

#[cfg(test)]
mod image_cache_tests {
    use super::*;

    fn hash(seed: u8) -> ImageCacheKey {
        [seed; 32]
    }

    fn image(url: &str) -> ModelImage {
        ModelImage {
            data_url: url.to_owned(),
            width: 1,
            height: 1,
            crop: None,
        }
    }

    #[test]
    fn a_url_above_the_entry_cap_is_never_stored() {
        let mut cache = ImageUrlCache::default();
        let oversized = image(&"u".repeat(IMAGE_CACHE_MAX_ENTRY_BYTES + 1));
        let key = hash(0xC1);
        cache.put(key, &oversized);
        assert!(
            cache.get(&key).is_none(),
            "a {} byte url is above the {} byte per-entry cap and must not enter the cache",
            oversized.data_url.len(),
            IMAGE_CACHE_MAX_ENTRY_BYTES
        );
        assert!(
            cache.entries.is_empty(),
            "the refusal must not leave a slot behind"
        );
    }

    #[test]
    fn a_repeated_key_replaces_its_entry_and_leaves_the_byte_counter_exact() {
        let mut cache = ImageUrlCache::default();
        let key = hash(0xC2);
        cache.put(key, &image("data:image/png;base64,first"));
        cache.put(key, &image("data:image/png;base64,second"));
        assert_eq!(
            cache.get(&key).map(|entry| entry.data_url),
            Some("data:image/png;base64,second".to_string()),
            "a second url for one content hash must replace the first, not sit beside it"
        );
        assert_eq!(
            cache.entries.iter().filter(|(k, _)| *k == key).count(),
            1,
            "one content hash must occupy exactly one slot"
        );
        let accounted: usize = cache
            .entries
            .iter()
            .map(|(_, image)| image.data_url.len())
            .sum();
        assert_eq!(
            cache.bytes, accounted,
            "the replaced entry's bytes must be subtracted, so the counter stays equal to \
             the size of the urls actually held"
        );
    }

    #[test]
    fn filling_the_cache_past_its_slot_limit_evicts_the_oldest_entries() {
        let mut cache = ImageUrlCache::default();
        let oldest = hash(0xD0);
        cache.put(oldest, &image("data:image/png;base64,oldest"));
        let mut newest = oldest;
        for i in 0..(IMAGE_CACHE_ENTRIES + 8) {
            newest = hash(i as u8 + 1);
            cache.put(newest, &image(&format!("data:image/png;base64,{i}")));
        }
        assert_eq!(
            cache.entries.len(),
            IMAGE_CACHE_ENTRIES,
            "the slot cap must bound the queue once more keys than slots are inserted"
        );
        assert!(
            cache.entries.iter().all(|(k, _)| *k != oldest),
            "eviction removes from the front, so the very first entry must be gone"
        );
        assert_eq!(
            cache.entries.back().map(|(k, _)| *k),
            Some(newest),
            "the newest entry must be appended at the back"
        );
        let accounted: usize = cache
            .entries
            .iter()
            .map(|(_, image)| image.data_url.len())
            .sum();
        assert_eq!(
            cache.bytes, accounted,
            "the byte counter must match the entries left after eviction"
        );
    }
}

#[cfg(test)]
mod util_tests {
    use super::*;

    #[test]
    fn home_resolution_prefers_valid_environment_paths() {
        let home = std::env::temp_dir().join("futureos-home-env");
        let profile = std::env::temp_dir().join("futureos-profile-env");
        let system = std::env::temp_dir().join("futureos-system-home");

        assert_eq!(
            home_dir_from(
                Some(home.clone().into_os_string()),
                Some(profile.into_os_string()),
                Some(system),
            ),
            Some(home)
        );
    }

    #[test]
    fn home_resolution_ignores_empty_and_relative_environment_paths() {
        let profile = std::env::temp_dir().join("futureos-profile-env");
        let system = std::env::temp_dir().join("futureos-system-home");

        assert_eq!(
            home_dir_from(
                Some(std::ffi::OsString::new()),
                Some(profile.clone().into_os_string()),
                Some(system.clone()),
            ),
            Some(profile)
        );
        assert_eq!(
            home_dir_from(
                Some(std::ffi::OsString::from("relative-home")),
                Some(std::ffi::OsString::from("relative-profile")),
                Some(system.clone()),
            ),
            Some(system)
        );
        assert_eq!(home_dir_from(None, None, None), None);
    }

    #[test]
    fn future_home_defaults_to_dot_future_under_the_user_home() {
        let home = std::env::temp_dir().join("futureos-user-home");
        assert_eq!(
            future_home_from(None, Some(home.clone())),
            Some(home.join(".future"))
        );
        assert_eq!(future_home_from(None, None), None);
    }

    #[test]
    fn future_home_override_replaces_the_whole_root() {
        let home = std::env::temp_dir().join("futureos-user-home");
        let isolated = std::env::temp_dir().join("futureos-isolated-home");
        assert_eq!(
            future_home_from(Some(isolated.clone()), Some(home)),
            Some(isolated)
        );
    }

    #[test]
    fn generate_id_is_unique() {
        let id1 = generate_id();
        let id2 = generate_id();
        assert_ne!(id1, id2);
        assert_eq!(id1.len(), 36);
        assert_eq!(uuid::Uuid::parse_str(&id1).unwrap().to_string(), id1);
    }

    #[test]
    fn ensure_workspace_accessible_creates_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nested").join("workspace");
        ensure_workspace_accessible(&missing, true).unwrap();
        assert!(missing.is_dir());
    }

    #[test]
    fn ensure_workspace_accessible_does_not_create_without_repair() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nested").join("workspace");
        let err = ensure_workspace_accessible(&missing, false).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!missing.exists(), "user workspace must not be auto-created");
    }

    #[test]
    fn ensure_workspace_accessible_accepts_writable_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ensure_workspace_accessible(dir.path(), true).is_ok());
        assert!(ensure_workspace_accessible(dir.path(), false).is_ok());
    }

    /// The repair path is entered for any blocked managed directory: the write
    /// test fails because `.future_write_test` is an existing directory, the
    /// repair runs (a no-op when the owner bits are already intact), and the
    /// retry fails the same way — so the caller gets the write error instead of
    /// a false "the workspace is fine".
    #[test]
    fn ensure_workspace_accessible_repair_retry_reports_the_same_blockage() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".future_write_test")).unwrap();
        let error = ensure_workspace_accessible(dir.path(), true).unwrap_err();
        assert_ne!(
            error.kind(),
            std::io::ErrorKind::NotFound,
            "a blocked existing directory is not a missing one: {error:?}"
        );
        assert!(dir.path().join(".future_write_test").is_dir());
    }

    /// Without `auto_repair` the blocked directory is returned as-is: a user
    /// workspace must never be chmod'ed, rebuilt or removed.
    #[test]
    fn ensure_workspace_accessible_reports_a_blocked_dir_without_repair() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".future_write_test")).unwrap();
        let error = ensure_workspace_accessible(dir.path(), false).unwrap_err();
        assert_ne!(error.kind(), std::io::ErrorKind::NotFound, "{error:?}");
        assert!(dir.path().is_dir(), "the caller's directory is left alone");
        assert!(dir.path().join(".future_write_test").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn ensure_workspace_accessible_repairs_readonly_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // chmod 000 — directory still exists but the test file write must fail.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        // The test created the tempdir, so the repair always succeeds.
        let result = ensure_workspace_accessible(dir.path(), true);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        result.expect("repair of an owned dir must succeed");
        let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode();
        assert_ne!(mode & 0o700, 0, "owner bits should have been restored");
    }

    #[cfg(unix)]
    #[test]
    fn repair_dir_permissions_noop_when_owner_bits_present() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // Force the repair path with permissions already intact: the write
        // test fails because `.future_write_test` is an existing DIRECTORY,
        // not because of mode bits — repaired == mode, so no chmod happens.
        std::fs::create_dir(dir.path().join(".future_write_test")).unwrap();
        let mode_before = std::fs::metadata(dir.path()).unwrap().permissions().mode();
        assert_eq!(mode_before & 0o700, 0o700, "tempdir starts with owner rwx");
        // The repair runs (no-op chmod arm) and the retry still fails on the
        // directory collision → overall error.
        assert!(ensure_workspace_accessible(dir.path(), true).is_err());
        let mode_after = std::fs::metadata(dir.path()).unwrap().permissions().mode();
        assert_eq!(mode_before, mode_after);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_workspace_accessible_does_not_repair_without_flag() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = ensure_workspace_accessible(dir.path(), false);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // auto_repair=false must surface the write failure, not repair.
        assert!(result.is_err());
    }

    #[test]
    fn ensure_workspace_accessible_rejects_plain_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let err = ensure_workspace_accessible(&file, false).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotADirectory);
    }

    #[test]
    fn is_future_managed_dir_detects_future_root() {
        // `home_dir()` reads HOME and `is_future_managed_dir` reads FUTURE_HOME, and every
        // fixture that redirects either one holds this lock while it does. Taking it here
        // keeps the two reads on one environment: without it a concurrent `HomeGuard`
        // section can be entered between them, and the test then compares a path under
        // the developer's home with a FutureOS root under a temp dir.
        let _guard = crate::test_support::home_env_lock();
        let home = home_dir();
        assert!(is_future_managed_dir(
            &home
                .join(".future")
                .join("workspaces")
                .join("chat")
                .join("x")
        ));
        assert!(is_future_managed_dir(&home.join(".future/agent/workspace")));
        // A sibling dir like ~/.futureworks or a user project is NOT managed.
        assert!(!is_future_managed_dir(&home.join(".futureworks")));
        assert!(!is_future_managed_dir(Path::new(
            "/home/user/projects/my-app"
        )));
    }

    #[test]
    fn generate_entry_id_format() {
        let id = generate_entry_id();
        assert_eq!(id.len(), 36);
        let uuid = uuid::Uuid::parse_str(&id).unwrap();
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.get_variant(), uuid::Variant::RFC4122);
        assert_eq!(uuid.to_string(), id);
    }

    #[test]
    fn encode_cwd_basic() {
        let encoded = encode_cwd("/home/user/projects/my-app");
        assert!(!encoded.is_empty());
        assert_eq!(encoded, encoded.to_lowercase());
    }

    #[test]
    fn encode_cwd_root_fallback() {
        let encoded = encode_cwd("");
        assert!(!encoded.is_empty());
    }

    #[test]
    fn encode_cwd_dot_fallback() {
        let encoded = encode_cwd(".");
        assert!(!encoded.is_empty());
    }

    #[test]
    fn normalize_cwd_preserves_the_filesystem_root() {
        // The root "/" must survive the trailing-separator trim: collapsing it
        // to an empty string later fails workspace validation.
        assert_eq!(normalize_cwd("/"), "/");
        assert_eq!(normalize_cwd("//"), "//");
    }

    #[test]
    fn normalize_cwd_trims_separators_from_ordinary_paths() {
        assert_eq!(normalize_cwd("/tmp/project/"), "/tmp/project");
        assert_eq!(normalize_cwd("/tmp/project\\"), "/tmp/project");
        assert_eq!(normalize_cwd("  /tmp/project  "), "/tmp/project");
    }

    #[test]
    fn normalize_cwd_keeps_an_already_clean_path_untouched() {
        assert_eq!(normalize_cwd("/tmp/project"), "/tmp/project");
    }

    #[test]
    fn normalize_cwd_empty_stays_empty() {
        assert_eq!(normalize_cwd(""), "");
        assert_eq!(normalize_cwd("   "), "");
    }

    #[test]
    fn detect_image_mime_type_from_extension_all_formats() {
        use std::path::Path;
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.png")),
            Some("image/png".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.jpg")),
            Some("image/jpeg".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.jpeg")),
            Some("image/jpeg".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.gif")),
            Some("image/gif".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.webp")),
            Some("image/webp".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.svg")),
            Some("image/svg+xml".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.bmp")),
            Some("image/bmp".to_string())
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("test.txt")),
            None
        );
        assert_eq!(
            detect_image_mime_type_from_extension(Path::new("noext")),
            None
        );
    }

    #[test]
    fn detect_image_mime_type_by_magic() {
        use std::io::Write;
        // Create a real PNG file and test magic detection
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.png");
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0])
                .unwrap();
        }
        assert_eq!(detect_image_mime_type(&path), Some("image/png".to_string()));

        // JPEG magic
        let path2 = dir.path().join("test.jpg");
        {
            let mut f = std::fs::File::create(&path2).unwrap();
            f.write_all(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0])
                .unwrap();
        }
        assert_eq!(
            detect_image_mime_type(&path2),
            Some("image/jpeg".to_string())
        );

        // GIF magic
        let path3 = dir.path().join("test.gif");
        {
            let mut f = std::fs::File::create(&path3).unwrap();
            f.write_all(&[0x47, 0x49, 0x46, 0x38, 0, 0, 0, 0, 0, 0, 0, 0])
                .unwrap();
        }
        assert_eq!(
            detect_image_mime_type(&path3),
            Some("image/gif".to_string())
        );

        // WEBP magic
        let path4 = dir.path().join("test.webp");
        {
            let mut f = std::fs::File::create(&path4).unwrap();
            f.write_all(&[0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50])
                .unwrap();
        }
        assert_eq!(
            detect_image_mime_type(&path4),
            Some("image/webp".to_string())
        );

        // Unknown magic
        let path5 = dir.path().join("test.unk");
        {
            let mut f = std::fs::File::create(&path5).unwrap();
            f.write_all(&[0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0])
                .unwrap();
        }
        assert_eq!(detect_image_mime_type(&path5), None);
    }

    #[test]
    fn default_session_dir_exists() {
        let dir = default_session_dir("/any/path");
        assert!(dir.to_string_lossy().contains("sessions"));
    }

    #[test]
    fn default_config_dir_exists() {
        // This is the one accessor here whose value depends on `FUTURE_HOME`
        // (`default_session_dir`'s assertion only checks its leaf, and
        // `default_settings_paths_are_valid` checks a filename): a concurrent
        // test that redirects the root under `test_support::home_env_lock()`
        // makes `$HOME/.future` become its temp directory, and `.contains(".future")`
        // then fails for a reason that has nothing to do with this function.
        // Every other reader of a home-derived path in this crate takes this
        // lock; this test was the one that did not (observed failing once in a
        // gate run under parallel load).
        let _guard = crate::test_support::home_env_lock();
        let dir = default_config_dir();
        assert!(dir.to_string_lossy().contains(".future"));
    }

    #[test]
    fn default_settings_paths_are_valid() {
        let (global, project) = default_settings_paths();
        assert!(global.to_string_lossy().contains("settings.json"));
        assert!(project.to_string_lossy().contains("settings.json"));
        assert_ne!(global, project);
    }

    #[test]
    fn canonical_path_resolves() {
        // The crate directory exists on every platform; a hard-coded `/tmp`
        // would make this a Unix-only test.
        let result = canonical_path(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(result.is_ok());
    }

    #[test]
    fn is_tty_inspects_standard_input() {
        use std::io::IsTerminal;
        // Pins *which* stream the helper reads: a redirect of stdout (how cargo
        // test runs) must not change the answer, so this cannot be replaced by
        // `stdout().is_terminal()`. A discriminating test needs a pty.
        assert_eq!(is_tty(), std::io::stdin().is_terminal());
    }

    #[test]
    fn media_source_bounds_reads_even_if_the_file_grows_after_open() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, name, limit) in [
            ("audio", "clip.wav", super::MAX_AUDIO_SOURCE_BYTES),
            ("video", "clip.mp4", super::MAX_VIDEO_SOURCE_BYTES),
        ] {
            let path = dir.path().join(name);
            let path = path.to_str().unwrap();
            let file = std::fs::File::create(path).unwrap();
            assert!(super::MediaSource::open(kind, path).is_none());
            file.set_len(5).unwrap();
            let source = super::MediaSource::open(kind, path).unwrap();
            file.set_len(limit as u64 + 1).unwrap();
            assert!(source.data_url().is_none());
            assert!(super::MediaSource::open(kind, path).is_none());
        }
    }

    #[test]
    fn audio_and_video_data_urls_use_extension_mime_and_classify_kind() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("clip.mp3");
        std::fs::write(&audio, b"ID3data").unwrap();
        let audio_url = super::audio_data_url_for_model(audio.to_str().unwrap()).unwrap();
        assert!(audio_url.starts_with("data:audio/mpeg;base64,"));
        assert_eq!(
            super::split_base64_data_url(&audio_url).unwrap().0,
            "audio/mpeg"
        );

        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"mp4data").unwrap();
        let video_url = super::video_data_url_for_model(video.to_str().unwrap()).unwrap();
        assert!(video_url.starts_with("data:video/mp4;base64,"));

        let unknown = dir.path().join("notes.txt");
        std::fs::write(&unknown, b"text").unwrap();
        assert!(super::audio_data_url_for_model(unknown.to_str().unwrap()).is_none());
        assert!(super::video_data_url_for_model(unknown.to_str().unwrap()).is_none());
        assert_eq!(
            super::attachment_media_kind("file", audio.to_str().unwrap()),
            "audio"
        );
        assert_eq!(
            super::attachment_media_kind("file", video.to_str().unwrap()),
            "video"
        );
        assert_eq!(
            super::attachment_media_kind("image", "whatever.mp4"),
            "image"
        );
    }

    #[test]
    fn ansi_constants_are_non_empty() {
        assert!(!ansi::RESET.is_empty());
        assert!(!ansi::BOLD.is_empty());
        assert!(!ansi::RED.is_empty());
        assert!(!ansi::GREEN.is_empty());
        assert!(!ansi::YELLOW.is_empty());
        assert!(!ansi::BLUE.is_empty());
        assert!(!ansi::MAGENTA.is_empty());
    }
}
