use crate::backend::{
    ax_tree_header, scaled_dimensions, AxTree, Backend, ModifierGesture, MouseButton,
    ScaledCapture, ScreenBounds,
};
use crate::protocol::{HelperError, HELPER_VERSION, PROTOCOL_VERSION};
use base64::Engine;
use fast_image_resize::images::{Image as FastImage, ImageRef as FastImageRef};
use fast_image_resize::{
    FilterType as FastFilterType, PixelType as FastPixelType, ResizeAlg, ResizeOptions, Resizer,
};
use image::imageops::{crop_imm, resize, FilterType};
use image::RgbaImage;
use jpeg_encoder::{ColorType, Encoder as JpegEncoder};
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const JPEG_QUALITY: u8 = 85;
const MAX_SCREENSHOT_CACHE_ENTRIES: usize = 4;
/// Bounded recent-receipt cache: a mutating request with a `requestId` can be
/// resolved through `command: "receipt"` after a lost response without
/// replaying the action.
const MAX_RECEIPT_ENTRIES: usize = 32;
const MAX_RECEIPT_BYTES: usize = 8 * 1024 * 1024;
const RECEIPT_TTL: Duration = Duration::from_secs(60);
const MAX_SESSIONS: usize = 32;
const MAX_TOTAL_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_WAIT_FOR_NEW_FRAME_MS: u32 = 1_000;
/// Upper bound on the actions in one `batch` request. Each action is a full
/// helper command; keeping the list short bounds the wall time of the single
/// blocking request (and the coordinate staleness a caller can accumulate).
const MAX_BATCH_ACTIONS: usize = 32;
/// Cumulative `wait` time allowed inside one batch, so a batch can never
/// outlive the transport's response deadline.
const MAX_BATCH_WAIT_MS: u64 = 15_000;

/// Longest-edge target for screenshots when the caller gives no `maxWidth`.
/// 2048 keeps high-DPI Windows UI text legible without sending 4K images.
const DEFAULT_SCREENSHOT_MAX_EDGE: u32 = 2048;
/// Native 4K captures remain available when a caller explicitly asks.
const MAX_SCREENSHOT_MAX_EDGE: u32 = 3840;
/// Number of on-disk screenshots kept in the helper cache directory.
const MAX_SCREENSHOT_FILES: usize = 64;
/// Total on-disk bytes kept in the helper screenshot cache directory.
const MAX_SCREENSHOT_DIR_BYTES: u64 = 32 * 1024 * 1024;
/// Total encoded bytes kept across the in-memory screenshot cache.
const MAX_SCREENSHOT_CACHE_BYTES: usize = 24 * 1024 * 1024;
/// Short-lived image handles returned with screenshots and resolved by `command: "image"`.
const MAX_IMAGE_HANDLES: usize = 16;
const MAX_IMAGE_STORE_BYTES: usize = 32 * 1024 * 1024;
const IMAGE_HANDLE_TTL: Duration = Duration::from_secs(120);
static SCREENSHOT_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static IMAGE_ID_SEQ: AtomicU64 = AtomicU64::new(1);
static HELPER_EPOCH_SEQ: AtomicU64 = AtomicU64::new(1);
/// Protocol features advertised by this helper through `status` / `capabilities`.
pub const HELPER_FEATURES: &[&str] = &[
    "protocol_v2",
    "session_scope",
    "deadline",
    "cancel",
    "receipts",
    "image_handle",
    "strict_read_only",
    "structured_results",
    "held_input_lease",
    "target_echo",
];

#[derive(Debug, Clone, Copy)]
struct Frame {
    image_width: f64,
    image_height: f64,
    bounds: ScreenBounds,
}

type JpegBytes = Arc<[u8]>;

struct CachedScreenshot {
    generation: u64,
    /// Raw JPEG bytes shared with live image handles; Base64 is materialized
    /// only when a response needs it.
    jpeg: JpegBytes,
    frame: Frame,
    frame_id: u64,
}

#[derive(Debug, Clone)]
struct HeldButton {
    button: MouseButton,
    owner: Option<String>,
    expires_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct HeldKey {
    key: String,
    owner: Option<String>,
    expires_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct ImageEntry {
    id: String,
    /// Shared immutable encoded frame; never duplicated per cache or handle.
    jpeg: JpegBytes,
    width: u32,
    height: u32,
    frame_id: u64,
    created: Instant,
}

/// Session-scoped short-lived image handles (bounded by count, bytes and TTL).
#[derive(Default)]
struct ImageStore {
    entries: Vec<ImageEntry>,
    total_bytes: usize,
}

impl ImageStore {
    #[allow(clippy::too_many_arguments)]
    fn insert_with_limits(
        &mut self,
        jpeg: JpegBytes,
        width: u32,
        height: u32,
        frame_id: u64,
        now: Instant,
        max_entries: usize,
        max_bytes: usize,
    ) -> String {
        self.prune_with(now);
        let seq = IMAGE_ID_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("img-{}-{seq}", std::process::id());
        let bytes = jpeg.len();
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.push(ImageEntry {
            id: id.clone(),
            jpeg,
            width,
            height,
            frame_id,
            created: now,
        });
        while self.entries.len() > max_entries.max(1) || self.total_bytes > max_bytes {
            if self.entries.len() <= 1 {
                break;
            }
            let removed = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(removed.jpeg.len());
        }
        if self.total_bytes > max_bytes && self.entries.len() == 1 {
            // A single image larger than the whole budget cannot be kept within
            // the cap without truncating; keep the newest handle available.
        }
        id
    }

    fn insert(&mut self, jpeg: JpegBytes, width: u32, height: u32, frame_id: u64) -> String {
        self.insert_with_limits(
            jpeg,
            width,
            height,
            frame_id,
            Instant::now(),
            MAX_IMAGE_HANDLES,
            MAX_IMAGE_STORE_BYTES,
        )
    }

    fn prune_with(&mut self, now: Instant) {
        let mut removed_bytes = 0usize;
        self.entries.retain(|entry| {
            let keep = now.duration_since(entry.created) <= IMAGE_HANDLE_TTL;
            if !keep {
                removed_bytes += entry.jpeg.len();
            }
            keep
        });
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
    }

    fn lookup(&mut self, id: &str) -> Option<ImageEntry> {
        self.prune_with(Instant::now());
        let index = self.entries.iter().position(|entry| entry.id == id)?;
        let entry = self.entries.remove(index);
        let clone = entry.clone();
        self.entries.push(entry);
        Some(clone)
    }

    fn remove_oldest(&mut self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let removed = self.entries.remove(0);
        self.total_bytes = self.total_bytes.saturating_sub(removed.jpeg.len());
        true
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

/// State partitioned by `sessionId`. The default (no sessionId) session keeps
/// the exact legacy single-session behavior.
#[derive(Default)]
struct SessionState {
    frame: Option<Frame>,
    base_frame: Option<Frame>,
    scoped_frames: HashMap<String, Frame>,
    scoped_base_frames: HashMap<String, Frame>,
    held_mouse: Vec<HeldButton>,
    held_keys: Vec<HeldKey>,
    frame_app: Option<String>,
    frame_window: Option<String>,
    frame_window_title: Option<String>,
    screenshot_cache: HashMap<u32, CachedScreenshot>,
    ax_app: Option<String>,
    ax_window: Option<String>,
    ax_max_elements: usize,
    ax_max_depth: usize,
    last_trees: HashMap<String, TreeSnapshot>,
    tree_revision: u64,
    tree_revisions: HashMap<String, u64>,
    current_frame_id: Option<u64>,
    base_frame_id: Option<u64>,
    scoped_frame_ids: HashMap<String, u64>,
    scoped_base_frame_ids: HashMap<String, u64>,
    receipts: Vec<ReceiptEntry>,
    images: ImageStore,
}

struct TreeSnapshot {
    lines: Vec<String>,
    revision: u64,
}

struct ReceiptEntry {
    request_id: String,
    response: Value,
    approx_bytes: usize,
    created: Instant,
}

struct CaptureResponseArgs {
    zoom: bool,
    scope_key: Option<String>,
    persist: bool,
    frame_id: u64,
    include_image: bool,
}

#[derive(Debug, Clone, Copy)]
struct ActionReceipt {
    route: &'static str,
    foreground_changed: Option<bool>,
}

pub struct App<B: Backend> {
    backend: B,
    /// Latest frame overall (legacy fallback for unscoped helper requests).
    frame: Option<Frame>,
    /// Latest un-zoomed full-desktop frame; zoom always crops this frame.
    base_frame: Option<Frame>,
    /// Window-scoped frames keyed `w:<windowId>` or `a:<app>` so a global
    /// screenshot cannot invalidate coordinates belonging to a window handle.
    scoped_frames: HashMap<String, Frame>,
    scoped_base_frames: HashMap<String, Frame>,
    /// Mouse buttons and keys held down by toggleMouse/sendKeyEvent.
    held_mouse: Vec<HeldButton>,
    held_keys: Vec<HeldKey>,
    /// Application captured by the current frame, when it came from
    /// `screenshot app=...` rather than the full display.
    frame_app: Option<String>,
    /// Explicit window id captured by the current frame, when it came from
    /// `screenshot windowId=...`.
    frame_window: Option<String>,
    /// Title reported for the targeted window of the current frame.
    frame_window_title: Option<String>,
    /// Last encoded screenshot per `maxWidth` for the current desktop frame.
    /// Unchanged screens reuse it instead of rescaling and re-encoding.
    screenshot_cache: HashMap<u32, CachedScreenshot>,
    ax_app: Option<String>,
    ax_window: Option<String>,
    ax_max_elements: usize,
    ax_max_depth: usize,
    /// Per-target tree snapshots (`app`/`windowId` key + comparison config)
    /// so `showDiff` diffs against the same target instead of one global tree.
    last_trees: HashMap<String, TreeSnapshot>,
    /// Monotonic revision counter for accessibility tree observations.
    tree_revision: u64,
    /// Latest tree revision per target key for `expectedTreeRevision` checks.
    tree_revisions: HashMap<String, u64>,
    /// Monotonic screenshot frame id counter.
    frame_seq: u64,
    /// Frame id of the latest frame (global coordinate frame).
    current_frame_id: Option<u64>,
    /// Frame id of the latest un-zoomed base frame (global).
    base_frame_id: Option<u64>,
    /// Frame ids for window/app-scoped frames keyed like `scoped_frames`.
    scoped_frame_ids: HashMap<String, u64>,
    /// Base frame ids for window/app-scoped frames.
    scoped_base_frame_ids: HashMap<String, u64>,
    /// Bounded recent response cache for requestId/receipt resolution.
    receipts: Vec<ReceiptEntry>,
    /// Session-scoped short-lived image handles.
    images: ImageStore,
    /// Other sessions' partitioned state; the fields above belong to
    /// `active_session` (None = default legacy session).
    sessions: HashMap<String, SessionState>,
    active_session: Option<String>,
    /// Stable identity of this helper process instance for epoch checks.
    helper_epoch: String,
    /// Duration of the most recently handled request, reported by status.
    last_request_ms: Option<u64>,
    /// Absolute deadline for the request currently being dispatched.
    request_deadline: Option<Instant>,
    /// Request ids that were cancelled before being dispatched.
    cancelled_request_ids: HashSet<String>,
    pub exit_requested: bool,
}

impl<B: Backend> App<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            frame: None,
            base_frame: None,
            scoped_frames: HashMap::new(),
            scoped_base_frames: HashMap::new(),
            held_mouse: Vec::new(),
            held_keys: Vec::new(),
            frame_app: None,
            frame_window: None,
            frame_window_title: None,
            screenshot_cache: HashMap::new(),
            ax_app: None,
            ax_window: None,
            ax_max_elements: 300,
            ax_max_depth: 12,
            last_trees: HashMap::new(),
            tree_revision: 0,
            tree_revisions: HashMap::new(),
            frame_seq: 0,
            current_frame_id: None,
            base_frame_id: None,
            scoped_frame_ids: HashMap::new(),
            scoped_base_frame_ids: HashMap::new(),
            receipts: Vec::new(),
            images: ImageStore::default(),
            sessions: HashMap::new(),
            active_session: None,
            helper_epoch: new_helper_epoch(),
            last_request_ms: None,
            request_deadline: None,
            cancelled_request_ids: HashSet::new(),
            exit_requested: false,
        }
    }

    fn take_session_state(&mut self) -> SessionState {
        SessionState {
            frame: self.frame.take(),
            base_frame: self.base_frame.take(),
            scoped_frames: std::mem::take(&mut self.scoped_frames),
            scoped_base_frames: std::mem::take(&mut self.scoped_base_frames),
            held_mouse: std::mem::take(&mut self.held_mouse),
            held_keys: std::mem::take(&mut self.held_keys),
            frame_app: self.frame_app.take(),
            frame_window: self.frame_window.take(),
            frame_window_title: self.frame_window_title.take(),
            screenshot_cache: std::mem::take(&mut self.screenshot_cache),
            ax_app: self.ax_app.take(),
            ax_window: self.ax_window.take(),
            ax_max_elements: std::mem::replace(&mut self.ax_max_elements, 300),
            ax_max_depth: std::mem::replace(&mut self.ax_max_depth, 12),
            last_trees: std::mem::take(&mut self.last_trees),
            tree_revision: std::mem::replace(&mut self.tree_revision, 0),
            tree_revisions: std::mem::take(&mut self.tree_revisions),
            current_frame_id: self.current_frame_id.take(),
            base_frame_id: self.base_frame_id.take(),
            scoped_frame_ids: std::mem::take(&mut self.scoped_frame_ids),
            scoped_base_frame_ids: std::mem::take(&mut self.scoped_base_frame_ids),
            receipts: std::mem::take(&mut self.receipts),
            images: std::mem::take(&mut self.images),
        }
    }

    fn apply_session_state(&mut self, state: SessionState) {
        self.frame = state.frame;
        self.base_frame = state.base_frame;
        self.scoped_frames = state.scoped_frames;
        self.scoped_base_frames = state.scoped_base_frames;
        self.held_mouse = state.held_mouse;
        self.held_keys = state.held_keys;
        self.frame_app = state.frame_app;
        self.frame_window = state.frame_window;
        self.frame_window_title = state.frame_window_title;
        self.screenshot_cache = state.screenshot_cache;
        self.ax_app = state.ax_app;
        self.ax_window = state.ax_window;
        self.ax_max_elements = if state.ax_max_elements == 0 {
            300
        } else {
            state.ax_max_elements
        };
        self.ax_max_depth = if state.ax_max_depth == 0 && state.last_trees.is_empty() {
            12
        } else {
            state.ax_max_depth
        };
        self.last_trees = state.last_trees;
        self.tree_revision = state.tree_revision;
        self.tree_revisions = state.tree_revisions;
        self.current_frame_id = state.current_frame_id;
        self.base_frame_id = state.base_frame_id;
        self.scoped_frame_ids = state.scoped_frame_ids;
        self.scoped_base_frame_ids = state.scoped_base_frame_ids;
        self.receipts = state.receipts;
        self.images = state.images;
    }

    fn switch_session(&mut self, key: &str) {
        if self.active_session.as_deref() == Some(key) {
            return;
        }
        if let Some(previous) = self.active_session.take() {
            let state = self.take_session_state();
            self.sessions.insert(previous, state);
        }
        while self.sessions.len() >= MAX_SESSIONS {
            let Some(evict) = self
                .sessions
                .keys()
                .find(|candidate| *candidate != key)
                .cloned()
            else {
                break;
            };
            self.sessions.remove(&evict);
        }
        self.enforce_global_image_budget();
        let state = self.sessions.remove(key).unwrap_or_else(|| SessionState {
            ax_max_elements: 300,
            ax_max_depth: 12,
            ..SessionState::default()
        });
        self.apply_session_state(state);
        self.active_session = Some(key.to_string());
    }

    /// Keep the combined byte footprint of image handles across active and
    /// parked sessions bounded. Oldest inactive handles are dropped first; the
    /// active session keeps its own per-session limit and TTL.
    fn enforce_global_image_budget(&mut self) {
        let mut total = self.images.total_bytes
            + self
                .sessions
                .values()
                .map(|state| state.images.total_bytes)
                .sum::<usize>();
        while total > MAX_TOTAL_IMAGE_BYTES {
            let Some(session) = self
                .sessions
                .values_mut()
                .find(|state| !state.images.entries.is_empty())
            else {
                break;
            };
            let before = session.images.total_bytes;
            if !session.images.remove_oldest() {
                break;
            }
            total = total.saturating_sub(before - session.images.total_bytes);
        }
    }

    /// Periodic idle maintenance: expire held inputs without waiting for the
    /// next client request and bound parked-session image memory.
    pub fn tick_idle(&mut self) {
        self.release_expired_held();
        self.enforce_global_image_budget();
    }

    /// Invalidate all observation references (frames, trees, revisions, image
    /// handles) for the active session and lift any held input it owns.
    fn invalidate_observations(&mut self) {
        self.frame = None;
        self.base_frame = None;
        self.scoped_frames.clear();
        self.scoped_base_frames.clear();
        self.frame_app = None;
        self.frame_window = None;
        self.frame_window_title = None;
        self.screenshot_cache.clear();
        self.last_trees.clear();
        self.tree_revisions.clear();
        self.tree_revision = 0;
        self.current_frame_id = None;
        self.base_frame_id = None;
        self.scoped_frame_ids.clear();
        self.scoped_base_frame_ids.clear();
        self.images.clear();
        self.release_held(None);
    }

    fn release_held(&mut self, owner: Option<&str>) -> (Vec<String>, Vec<String>) {
        let matches_owner = |entry_owner: &Option<String>| match owner {
            Some(owner) => entry_owner.as_deref() == Some(owner),
            None => true,
        };
        let other_session_mouse: Vec<MouseButton> = self
            .sessions
            .values()
            .flat_map(|state| state.held_mouse.iter().map(|held| held.button))
            .collect();
        let other_session_keys: Vec<String> = self
            .sessions
            .values()
            .flat_map(|state| state.held_keys.iter().map(|held| held.key.clone()))
            .collect();
        let mut released_mouse: Vec<String> = Vec::new();
        let mut remaining_mouse: Vec<HeldButton> = Vec::new();
        for entry in self.held_mouse.drain(..) {
            if matches_owner(&entry.owner) {
                let name = mouse_button_name(entry.button).to_string();
                if !released_mouse.contains(&name) {
                    released_mouse.push(name);
                }
            } else {
                remaining_mouse.push(entry);
            }
        }
        let buttons_to_lift: Vec<MouseButton> = released_mouse
            .iter()
            .filter_map(|name| match name.as_str() {
                "left" => Some(MouseButton::Left),
                "right" => Some(MouseButton::Right),
                "middle" => Some(MouseButton::Middle),
                _ => None,
            })
            .filter(|button| {
                !remaining_mouse.iter().any(|held| held.button == *button)
                    && !other_session_mouse.contains(button)
            })
            .collect();
        for button in buttons_to_lift {
            let _ = self.backend.toggle_mouse(false, button);
        }
        self.held_mouse = remaining_mouse;
        let mut released_keys: Vec<String> = Vec::new();
        let mut remaining_keys: Vec<HeldKey> = Vec::new();
        for entry in self.held_keys.drain(..) {
            if matches_owner(&entry.owner) {
                if !released_keys.contains(&entry.key) {
                    released_keys.push(entry.key);
                }
            } else {
                remaining_keys.push(entry);
            }
        }
        for key in &released_keys {
            if !remaining_keys.iter().any(|held| held.key == *key)
                && !other_session_keys.iter().any(|held| held == key)
            {
                let _ = self.backend.send_key_event_window(key, false, None, None);
            }
        }
        self.held_keys = remaining_keys;
        (released_mouse, released_keys)
    }

    fn release_expired_held(&mut self) {
        let now = Instant::now();
        let mut expired_mouse: Vec<MouseButton> = Vec::new();
        self.held_mouse.retain(|entry| {
            let expired = entry.expires_at.is_some_and(|at| at <= now);
            if expired {
                expired_mouse.push(entry.button);
            }
            !expired
        });
        let mut expired_keys: Vec<String> = Vec::new();
        self.held_keys.retain(|entry| {
            let expired = entry.expires_at.is_some_and(|at| at <= now);
            if expired {
                expired_keys.push(entry.key.clone());
            }
            !expired
        });
        for state in self.sessions.values_mut() {
            state.held_mouse.retain(|entry| {
                let expired = entry.expires_at.is_some_and(|at| at <= now);
                if expired {
                    expired_mouse.push(entry.button);
                }
                !expired
            });
            state.held_keys.retain(|entry| {
                let expired = entry.expires_at.is_some_and(|at| at <= now);
                if expired {
                    expired_keys.push(entry.key.clone());
                }
                !expired
            });
        }
        let still_held_mouse: Vec<MouseButton> = self
            .held_mouse
            .iter()
            .chain(
                self.sessions
                    .values()
                    .flat_map(|state| state.held_mouse.iter()),
            )
            .map(|held| held.button)
            .collect();
        let still_held_keys: Vec<String> = self
            .held_keys
            .iter()
            .chain(
                self.sessions
                    .values()
                    .flat_map(|state| state.held_keys.iter()),
            )
            .map(|held| held.key.clone())
            .collect();
        expired_mouse.sort_by_key(|button| *button as u8);
        expired_mouse.dedup();
        for button in expired_mouse {
            if !still_held_mouse.contains(&button) {
                let _ = self.backend.toggle_mouse(false, button);
            }
        }
        expired_keys.sort();
        expired_keys.dedup();
        for key in expired_keys {
            if !still_held_keys.contains(&key) {
                let _ = self.backend.send_key_event_window(&key, false, None, None);
            }
        }
    }

    /// Parse one JSON request line and return the response object.
    pub fn handle_line(&mut self, line: &str) -> Value {
        match serde_json::from_str::<Value>(line.trim()) {
            Ok(req) => self.handle_request(&req),
            Err(error) => json!({
                "ok": false,
                "code": "bad_json",
                "error": format!("Invalid JSON request: {error}"),
            }),
        }
    }

    pub fn handle_request(&mut self, req: &Value) -> Value {
        let started = Instant::now();
        let session_id = request_session_id(req);
        let session_key = session_id.clone().unwrap_or_default();
        self.switch_session(&session_key);
        self.release_expired_held();
        let normalized_owned = normalize_request_target(req);
        let normalized = normalized_owned.as_ref().unwrap_or(req);
        let deadline_ms = parse_deadline_ms(normalized);
        let previous_deadline = self.request_deadline;
        self.request_deadline =
            deadline_ms.map(|ms| request_deadline_instant(ms, started, SystemTime::now()));
        let mut response = self.handle_request_inner(normalized, session_id.as_deref());
        self.request_deadline = previous_deadline;
        apply_structured_defaults(&mut response);
        if let Some(object) = response.as_object_mut() {
            object.insert("helperEpoch".into(), json!(self.helper_epoch));
            if let Some(session) = session_id.as_deref() {
                object.insert("sessionId".into(), json!(session));
            }
            if let Some(target) = normalized.get("target").filter(|value| value.is_object()) {
                object.insert("target".into(), target.clone());
            }
            if let Some(deadline) = normalized
                .get("deadlineMs")
                .filter(|value| !value.is_null())
            {
                object.insert("deadlineMs".into(), deadline.clone());
            }
            if let Some(include) = normalized.get("includeImage").and_then(Value::as_bool) {
                object.insert("includeImage".into(), json!(include));
            }
        }
        self.last_request_ms = Some(started.elapsed().as_millis() as u64);
        response
    }

    /// Release held input owned by a request after its client disconnected
    /// before receiving the response. Only the request's own session and
    /// owner are touched, so a dropped client cannot lift another session's
    /// held keys or mouse buttons.
    pub fn release_held_for_request(&mut self, req: &Value) {
        let session_id = request_session_id(req);
        let session_key = session_id.unwrap_or_default();
        self.switch_session(&session_key);
        let owner = request_owner(req);
        let _ = self.release_held(owner.as_deref());
    }

    fn handle_request_inner(&mut self, req: &Value, session_id: Option<&str>) -> Value {
        let command = request_command_lower(req);
        let command_is_receipt = command == "receipt";
        let request_id = req
            .get("requestId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        if command_is_receipt {
            let Some(request_id) = request_id.as_deref() else {
                return json!({
                    "ok": false,
                    "code": "bad_request",
                    "error": "command receipt requires a requestId",
                });
            };
            return match self.receipt_lookup(request_id) {
                Some(response) => response,
                None => json!({
                    "ok": false,
                    "code": "not_found",
                    "requestId": request_id,
                    "error": format!("No recent receipt for requestId {request_id}"),
                }),
            };
        }
        // Epoch mismatch: old frame/tree references belong to an earlier
        // helper process (or an invalidated epoch). Invalidate them and fail
        // explicitly so clients re-observe; status/capabilities still succeed
        // so a client can re-negotiate the current epoch.
        if let Some(epoch) = req
            .get("helperEpoch")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|epoch| !epoch.is_empty())
        {
            if epoch != self.helper_epoch && !matches!(command.as_str(), "status" | "capabilities")
            {
                self.invalidate_observations();
                let mut response = json!({
                    "ok": false,
                    "code": "stale_epoch",
                    "error": format!(
                        "helperEpoch {epoch} is stale; current helperEpoch is {}; frame/tree references were invalidated, re-observe",
                        self.helper_epoch
                    ),
                    "staleEpoch": true,
                    "invalidated": true,
                    "cancelled": false,
                });
                if let Some(request_id) = request_id.as_deref() {
                    if let Some(object) = response.as_object_mut() {
                        object.insert("requestId".into(), json!(request_id));
                    }
                    self.record_receipt(request_id, &response);
                }
                return response;
            }
        }
        if let Some(request_id) = request_id.as_deref() {
            if let Some(cached) = self.receipt_lookup(request_id) {
                return cached;
            }
            if self.cancelled_request_ids.remove(request_id) {
                let response = json!({
                    "ok": false,
                    "code": "cancelled",
                    "reason": "cancelled_before_dispatch",
                    "cancelled": true,
                    "requestId": request_id,
                    "error": format!("Request {request_id} was cancelled before dispatch"),
                    "completedSteps": 0,
                    "failedStep": Value::Null,
                    "dispatch": {"dispatched": false},
                    "observation": Value::Null,
                    "verification": Value::Null,
                });
                self.record_receipt(request_id, &response);
                return response;
            }
        }
        let has_version_guard =
            req.get("expectedFrameId").is_some() || req.get("expectedTreeRevision").is_some();
        let validation = if has_version_guard {
            self.validate_expected_versions(req, &command)
        } else {
            Ok(())
        };
        let deadline_expired = self
            .request_deadline
            .is_some_and(|deadline| Instant::now() >= deadline);
        let deadline_sensitive = !matches!(
            command.as_str(),
            "status" | "capabilities" | "cancel" | "image" | "release_held"
        );
        let mut response = if deadline_expired && deadline_sensitive {
            json!({
                "ok": false,
                "code": "deadline_exceeded",
                "reason": "deadline_exceeded",
                "cancelled": true,
                "error": "Request deadline expired before dispatch; no input was executed",
                "completedSteps": 0,
                "failedStep": 0,
                "dispatch": {"dispatched": false},
                "observation": Value::Null,
                "verification": Value::Null,
            })
        } else {
            match validation {
                Ok(()) => {
                    self.backend
                        .set_request_context(session_id, request_id.as_deref());
                    match self.dispatch(req) {
                        Ok(value) => value,
                        Err(error) => json!({
                            "ok": false,
                            "code": error.code,
                            "error": error.message,
                        }),
                    }
                }
                Err(error) => json!({
                    "ok": false,
                    "code": error.code,
                    "error": error.message,
                }),
            }
        };
        if let Some(request_id) = request_id.as_deref() {
            if let Some(object) = response.as_object_mut() {
                object.insert("requestId".into(), json!(request_id));
            }
            self.record_receipt(request_id, &response);
        }
        let _ = session_id;
        response
    }

    fn receipt_lookup(&mut self, request_id: &str) -> Option<Value> {
        self.prune_receipts();
        self.receipts
            .iter()
            .find(|entry| entry.request_id == request_id)
            .map(|entry| entry.response.clone())
    }

    fn record_receipt(&mut self, request_id: &str, response: &Value) {
        self.prune_receipts();
        self.receipts.retain(|entry| entry.request_id != request_id);
        let approx_bytes = 256
            + response
                .get("image")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0)
            + response
                .get("text")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0);
        self.receipts.push(ReceiptEntry {
            request_id: request_id.to_string(),
            response: response.clone(),
            approx_bytes,
            created: Instant::now(),
        });
        let mut total_bytes: usize = self.receipts.iter().map(|entry| entry.approx_bytes).sum();
        while self.receipts.len() > MAX_RECEIPT_ENTRIES
            || (total_bytes > MAX_RECEIPT_BYTES && self.receipts.len() > 1)
        {
            let removed = self.receipts.remove(0);
            total_bytes = total_bytes.saturating_sub(removed.approx_bytes);
        }
    }

    fn prune_receipts(&mut self) {
        let now = Instant::now();
        self.receipts
            .retain(|entry| now.duration_since(entry.created) <= RECEIPT_TTL);
    }

    fn validate_expected_versions(&self, req: &Value, command: &str) -> Result<(), HelperError> {
        if let Some(expected) = expected_version(req, "expectedFrameId")? {
            let base = command.eq_ignore_ascii_case("zoom");
            let current = self.current_frame_id_for_request(req, base);
            if current != Some(expected) {
                return Err(HelperError::new(
                    "stale_target",
                    format!(
                        "expectedFrameId {expected} does not match the current frame ({})",
                        current
                            .map(|id| id.to_string())
                            .unwrap_or_else(|| "none".to_string())
                    ),
                ));
            }
        }
        if let Some(expected) = expected_version(req, "expectedTreeRevision")? {
            let target = if command.eq_ignore_ascii_case("tree") {
                tree_target_key(
                    string_value(req, "app").as_deref(),
                    request_window_id(req).as_deref(),
                )
            } else {
                self.effective_tree_target(
                    string_value(req, "app").as_deref(),
                    request_window_id(req).as_deref(),
                )
            };
            let current = self.tree_revisions.get(&target).copied();
            if current != Some(expected) {
                return Err(HelperError::new(
                    "stale_target",
                    format!(
                        "expectedTreeRevision {expected} does not match the current tree revision for {target} ({})",
                        current
                            .map(|id| id.to_string())
                            .unwrap_or_else(|| "none".to_string())
                    ),
                ));
            }
        }
        Ok(())
    }

    fn current_frame_id_for_request(&self, req: &Value, base: bool) -> Option<u64> {
        let explicit_window = request_window_id(req);
        let explicit_app = string_value(req, "app")
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty());
        if let Some(window_id) = explicit_window.as_deref() {
            let key = frame_scope_key(None, Some(window_id));
            if base {
                return self
                    .scoped_base_frame_ids
                    .get(&key)
                    .or_else(|| self.scoped_frame_ids.get(&key))
                    .copied();
            }
            return self.scoped_frame_ids.get(&key).copied();
        }
        if let Some(app) = explicit_app.as_deref() {
            let key = frame_scope_key(Some(app), None);
            if base {
                return self
                    .scoped_base_frame_ids
                    .get(&key)
                    .or_else(|| self.scoped_frame_ids.get(&key))
                    .copied();
            }
            return self.scoped_frame_ids.get(&key).copied();
        }
        if base {
            self.base_frame_id.or(self.current_frame_id)
        } else {
            self.current_frame_id
        }
    }

    fn effective_tree_target(&self, app: Option<&str>, window_id: Option<&str>) -> String {
        if window_id
            .and_then(|value| {
                let trimmed = value.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
            .is_some()
            || app.map(|value| !value.trim().is_empty()).unwrap_or(false)
        {
            return tree_target_key(app, window_id);
        }
        if let Some(window) = self.ax_window.as_deref() {
            return tree_target_key(None, Some(window));
        }
        if let Some(app) = self.ax_app.as_deref() {
            return tree_target_key(Some(app), None);
        }
        "default".to_string()
    }

    fn next_frame_id(&mut self) -> u64 {
        self.frame_seq = self.frame_seq.saturating_add(1);
        self.frame_seq
    }

    fn dispatch(&mut self, req: &Value) -> Result<Value, HelperError> {
        let command = string_value(req, "command")
            .unwrap_or_default()
            .to_lowercase();
        match command.as_str() {
            "status" => self.status_payload(),
            "request_permissions" | "requestpermissions" => {
                self.backend.request_permissions()?;
                self.status_payload()
            }
            "open_settings" | "opensettings" => {
                let pane = string_value(req, "pane").unwrap_or_else(|| "screen_recording".into());
                let mut value = self.backend.open_settings(&pane)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.entry("ok").or_insert(Value::Bool(true));
                } else {
                    value = json!({"ok": true, "opened": value});
                }
                Ok(value)
            }
            "frontmost" => Ok(json!({"ok": true, "frontmost": self.backend.frontmost()?})),
            "wait" => {
                let ms = number_value(req, "ms")
                    .unwrap_or(500.0)
                    .clamp(0.0, 10_000.0);
                let mut waited = Duration::from_millis(ms as u64);
                if let Some(deadline) = self.request_deadline {
                    // Sleep the exact remaining duration rather than truncating it to
                    // whole milliseconds: truncation can wake just before the deadline
                    // and let the next batch item run despite an expired budget.
                    waited = waited.min(deadline.saturating_duration_since(Instant::now()));
                }
                std::thread::sleep(waited);
                Ok(json!({"ok": true, "waitedMs": waited.as_millis() as i64}))
            }
            "screenshot" | "zoom" => self.capture_command(req, command == "zoom"),
            "tree" => self.tree_command(req),
            "invoke" => self.ax_action_command(req, false),
            "select" => self.ax_action_command(req, true),
            "set_value" => self.ax_element_command(req, "set_value"),
            "perform_action" => self.ax_element_command(req, "perform_action"),
            "select_text" => self.ax_element_command(req, "select_text"),
            "list_actions" => self.list_actions_command(req),
            "click" | "double_click" | "right_click" => {
                let (x, y) = self.point_for_latest_frame(req, "x", "y")?;
                let requested = string_value(req, "button")
                    .or_else(|| string_value(req, "mouseButton"))
                    .map(|name| name.trim().to_ascii_lowercase())
                    .filter(|name| !name.is_empty());
                let button = match requested.as_deref() {
                    Some("middle") => MouseButton::Middle,
                    Some("right") => MouseButton::Right,
                    Some("left") => MouseButton::Left,
                    Some(other) => {
                        return Err(HelperError::new(
                            "bad_request",
                            format!("click button must be left, right or middle, got {other}"),
                        ));
                    }
                    None if command == "right_click" => MouseButton::Right,
                    None => MouseButton::Left,
                };
                let count = if command == "double_click" { 2 } else { 1 };
                let receipt = self.click_command(req, x, y, button, count)?;
                Ok(self.action_response("ok", Some(receipt)))
            }
            "drag" => {
                let (x1, y1) = self.point_for_latest_frame(req, "x1", "y1")?;
                let (x2, y2) = self.point_for_latest_frame(req, "x2", "y2")?;
                let receipt = self.drag_command(req, x1, y1, x2, y2)?;
                Ok(self.action_response("ok", Some(receipt)))
            }
            "type" => {
                let text = string_value(req, "text").unwrap_or_default();
                let route = self.type_command(req, &text)?;
                let count = text.chars().count();
                self.input_response_with_route(
                    req,
                    format!("Typed {count} characters."),
                    Some(route),
                )
            }
            "key" => {
                let combo = string_value(req, "key").unwrap_or_default();
                let route = self.key_command(req, &combo)?;
                self.input_response_with_route(req, format!("Pressed {combo}."), Some(route))
            }
            "scroll" => {
                let dy = number_value(req, "dy")
                    .unwrap_or(0.0)
                    .clamp(-20000.0, 20000.0) as i32;
                let dx = number_value(req, "dx")
                    .unwrap_or(0.0)
                    .clamp(-20000.0, 20000.0) as i32;
                let has_point =
                    number_value(req, "x").is_some() && number_value(req, "y").is_some();
                if bool_value(req, "relative") && !has_point {
                    return Err(HelperError::new(
                        "bad_request",
                        "Relative scroll requires x and y in 0..999.",
                    ));
                }
                let point = if has_point {
                    Some(self.point_for_latest_frame(req, "x", "y")?)
                } else {
                    None
                };
                let receipt = self.scroll_command(req, point, dy, dx)?;
                Ok(self.action_response("ok", Some(receipt)))
            }
            "batch" => self.batch_command(req),
            "capabilities" => self.capabilities_payload(),
            "state" => self.state_payload(),
            "list_apps" => Ok(json!({"ok": true, "apps": self.backend.list_apps()?})),
            "find_apps" => {
                let query = string_value(req, "query").unwrap_or_default();
                Ok(json!({"ok": true, "apps": self.backend.find_apps(&query)?}))
            }
            "list_windows" => {
                let app = string_value(req, "app");
                Ok(json!({"ok": true, "windows": self.backend.list_windows(app.as_deref())?}))
            }
            "activate" => {
                let selector = string_value(req, "app")
                    .filter(|app| !app.trim().is_empty())
                    .ok_or_else(|| HelperError::new("bad_request", "activate requires `app`"))?;
                let info = self.backend.activate_app(&selector)?;
                Ok(json!({
                    "ok": true,
                    "text": format!("Activated {selector}."),
                    "activated": true,
                    "app": info,
                }))
            }
            "launch_app" => {
                let selector = string_value(req, "app")
                    .filter(|app| !app.trim().is_empty())
                    .ok_or_else(|| HelperError::new("bad_request", "launch_app requires `app`"))?;
                let info = self.backend.launch_app(&selector)?;
                Ok(json!({
                    "ok": true,
                    "text": format!("Launched {selector}."),
                    "app": info,
                }))
            }
            "show" => {
                let app = string_value(req, "app");
                let window_id = request_window_id(req);
                let info = self
                    .backend
                    .show_window(app.as_deref(), window_id.as_deref())?;
                let shown = info.get("shown").and_then(Value::as_bool).unwrap_or(true);
                let app_info = info.get("app").cloned().unwrap_or_else(|| info.clone());
                let mut payload = json!({
                    "ok": true,
                    "text": if shown { "Showed window." } else { "Window was not shown." },
                    "shown": shown,
                    "app": app_info,
                });
                if let Some(id) = info.get("windowId") {
                    payload["windowId"] = id.clone();
                }
                if let Some(title) = info.get("windowTitle") {
                    payload["windowTitle"] = title.clone();
                }
                Ok(payload)
            }
            "paste" => {
                let text = string_value(req, "text").unwrap_or_default();
                let format = string_value(req, "format")
                    .unwrap_or_else(|| "text".into())
                    .to_ascii_lowercase();
                if format != "text" && format != "html" {
                    return Err(HelperError::new(
                        "bad_request",
                        format!("paste format must be text or html, got {format}"),
                    ));
                }
                let app = self.input_target_app(req);
                let window_id = self.input_target_window(req);
                self.backend.paste_window_format(
                    &text,
                    app.as_deref(),
                    window_id.as_deref(),
                    &format,
                )?;
                self.record_input_target(req);
                let count = text.chars().count();
                let unit = if format == "html" {
                    "characters of HTML"
                } else {
                    "characters"
                };
                self.input_response_with_route(req, format!("Pasted {count} {unit}."), None)
            }
            "mouse_move" => {
                let (x, y) = self.point_for_latest_frame(req, "x", "y")?;
                self.backend.mouse_move(x, y)?;
                let mut payload = self.action_response(
                    "ok",
                    Some(ActionReceipt {
                        route: "system",
                        foreground_changed: None,
                    }),
                );
                payload["hoverRoute"] = json!("system-pointer");
                payload["systemPointerMoved"] = json!(true);
                Ok(payload)
            }
            "toggle_mouse" => {
                let down = req.get("down").and_then(Value::as_bool).unwrap_or(true);
                let button_name = string_value(req, "button")
                    .unwrap_or_else(|| "left".into())
                    .to_ascii_lowercase();
                let button = match button_name.as_str() {
                    "right" => MouseButton::Right,
                    "left" => MouseButton::Left,
                    "middle" => MouseButton::Middle,
                    _ => {
                        return Err(HelperError::new(
                            "bad_request",
                            format!(
                                "toggle_mouse button must be left, right or middle, got {button_name}"
                            ),
                        ));
                    }
                };
                if number_value(req, "x").is_some() && number_value(req, "y").is_some() {
                    let (x, y) = self.point_for_latest_frame(req, "x", "y")?;
                    self.backend.mouse_move(x, y)?;
                }
                let before = self.frontmost_snapshot();
                self.backend.toggle_mouse(down, button)?;
                let owner = request_owner(req);
                if down {
                    if !self.held_mouse.iter().any(|held| held.button == button) {
                        self.held_mouse.push(HeldButton {
                            button,
                            owner,
                            expires_at: request_lease(req),
                        });
                    }
                } else {
                    self.held_mouse.retain(|held| held.button != button);
                }
                let changed = self.foreground_changed(before);
                Ok(self.action_response(
                    "ok",
                    Some(ActionReceipt {
                        route: "system",
                        foreground_changed: changed,
                    }),
                ))
            }
            "send_key_event" => {
                let key = string_value(req, "key").unwrap_or_default();
                let down = req.get("down").and_then(Value::as_bool).unwrap_or(true);
                let app = self.input_target_app(req);
                let window_id = self.input_target_window(req);
                self.backend.send_key_event_window(
                    &key,
                    down,
                    app.as_deref(),
                    window_id.as_deref(),
                )?;
                self.record_input_target(req);
                let normalized_key = key.trim().to_ascii_lowercase();
                let owner = request_owner(req);
                if down {
                    if !self.held_keys.iter().any(|held| held.key == normalized_key) {
                        self.held_keys.push(HeldKey {
                            key: normalized_key,
                            owner,
                            expires_at: request_lease(req),
                        });
                    }
                } else {
                    self.held_keys.retain(|held| held.key != normalized_key);
                }
                let verb = if down { "down" } else { "up" };
                self.input_response_with_route(req, format!("Key {key} {verb}."), None)
            }
            "release_held" => {
                let owner = string_value(req, "ownedBy")
                    .or_else(|| string_value(req, "heldOwner"))
                    .or_else(|| string_value(req, "owner"));
                let (mouse, keys) = self.release_held(owner.as_deref());
                Ok(json!({
                    "ok": true,
                    "text": format!("Released held input ({} mouse, {} key(s)).", mouse.len(), keys.len()),
                    "released": {"mouse": mouse, "keys": keys},
                    "cancelled": false,
                }))
            }
            "cancel" => {
                let target_id = string_value(req, "targetRequestId")
                    .or_else(|| string_value(req, "cancelRequestId"))
                    .or_else(|| string_value(req, "requestId"))
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty());
                if let Some(target) = target_id.as_deref() {
                    self.cancelled_request_ids.insert(target.to_string());
                }
                // Release only held input owned by the cancelled request (or
                // all held input in this session when no target is given).
                let (mouse, keys) = self.release_held(target_id.as_deref());
                Ok(json!({
                    "ok": true,
                    "cancelled": true,
                    "targetRequestId": target_id,
                    "text": format!("Cancelled request ({} mouse, {} key(s) released).", mouse.len(), keys.len()),
                    "released": {"mouse": mouse, "keys": keys},
                }))
            }
            "image" => {
                let image_id = string_value(req, "imageId")
                    .or_else(|| string_value(req, "id"))
                    .map(|id| id.trim().to_string())
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        HelperError::new("bad_request", "command image requires an `imageId`")
                    })?;
                match self.images.lookup(&image_id) {
                    Some(entry) => {
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&entry.jpeg);
                        Ok(json!({
                            "ok": true,
                            "imageId": entry.id,
                            "image": encoded,
                            "imageWidth": entry.width,
                            "imageHeight": entry.height,
                            "width": entry.width,
                            "height": entry.height,
                            "frameId": entry.frame_id,
                            "text": format!("Image {} attached: {}x{} pixels.", entry.id, entry.width, entry.height),
                        }))
                    }
                    None => Ok(json!({
                        "ok": false,
                        "code": "image_not_found",
                        "imageId": image_id,
                        "error": format!("Image handle {image_id} is expired or evicted; take a fresh screenshot"),
                    })),
                }
            }
            "shutdown" => {
                self.exit_requested = true;
                Ok(json!({"ok": true, "text": "shutting down"}))
            }
            other => Err(HelperError::new(
                "unknown_command",
                format!("Unknown command: {other}"),
            )),
        }
    }

    /// Run an ordered list of input commands against the current coordinate
    /// frame in one request. `screenshot`/`zoom` would replace that frame and
    /// nesting a batch is pointless, so both are refused. The caller captures
    /// one fresh screenshot after the whole batch returns; on the first failure
    /// the error names the failing step, and earlier steps have already run.
    fn batch_command(&mut self, req: &Value) -> Result<Value, HelperError> {
        let actions = req
            .get("actions")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                HelperError::new("bad_request", "Action=batch requires an `actions` array")
            })?;
        if actions.is_empty() {
            return Err(HelperError::new(
                "bad_request",
                "Action=batch requires at least one action",
            ));
        }
        if actions.len() > MAX_BATCH_ACTIONS {
            return Err(HelperError::new(
                "bad_request",
                format!("Action=batch accepts at most {MAX_BATCH_ACTIONS} actions"),
            ));
        }
        // Validate the whole list before running anything: a malformed later
        // item must not leave earlier actions already applied. `screenshot`,
        // `zoom`, `batch` and unknown commands are refused here.
        let mut total_wait_ms: u64 = 0;
        for (index, action) in actions.iter().enumerate() {
            let step = index + 1;
            if !action.is_object() {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Action=batch item {step} must be an object"),
                ));
            }
            let command = string_value(action, "command")
                .unwrap_or_default()
                .to_lowercase();
            if !matches!(
                command.as_str(),
                "click"
                    | "double_click"
                    | "right_click"
                    | "drag"
                    | "type"
                    | "key"
                    | "scroll"
                    | "invoke"
                    | "select"
                    | "wait"
            ) {
                return Err(HelperError::new(
                    "bad_request",
                    format!(
                        "Action=batch item {step}: `{}` is not allowed inside a batch",
                        if command.is_empty() {
                            "unknown"
                        } else {
                            command.as_str()
                        }
                    ),
                ));
            }
            if matches!(command.as_str(), "invoke" | "select")
                && string_value(action, "id").is_none_or(|id| id.trim().is_empty())
            {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Action=batch item {step}: `{command}` requires an `id`"),
                ));
            }
            if command == "wait" {
                let ms = number_value(action, "ms")
                    .unwrap_or(500.0)
                    .clamp(0.0, 10_000.0) as u64;
                total_wait_ms = total_wait_ms.saturating_add(ms);
                if total_wait_ms > MAX_BATCH_WAIT_MS {
                    return Err(HelperError::new(
                        "bad_request",
                        format!("Action=batch waits may total at most {MAX_BATCH_WAIT_MS} ms"),
                    ));
                }
            }
        }
        let all_ax_like = actions.iter().all(|action| {
            matches!(
                string_value(action, "command")
                    .unwrap_or_default()
                    .to_lowercase()
                    .as_str(),
                "invoke" | "select" | "type" | "key" | "wait"
            )
        });
        let want_refresh = req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(all_ax_like);
        for (index, action) in actions.iter().enumerate() {
            let step = index + 1;
            if let Some(deadline) = self.request_deadline {
                if Instant::now() >= deadline {
                    return Ok(json!({
                        "ok": false,
                        "code": "deadline_exceeded",
                        "reason": "deadline_exceeded",
                        "cancelled": true,
                        "error": format!("Action=batch deadline expired before item {step}; remaining input was not executed"),
                        "completedSteps": index,
                        "failedStep": step,
                        "dispatch": {"dispatched": index > 0, "completedSteps": index},
                        "observation": Value::Null,
                        "verification": Value::Null,
                    }));
                }
            }
            let command = string_value(action, "command")
                .unwrap_or_default()
                .to_lowercase();
            let needs_refresh_flag =
                matches!(command.as_str(), "invoke" | "select" | "type" | "key")
                    && action.get("refreshTree").is_none();
            // Request-level targeting applies to every step unless the step
            // overrides it, so a window-scoped batch keeps acting on that
            // window even for background windows of an app.
            let needs_target = ["app", "windowId", "input"]
                .iter()
                .any(|key| req.get(*key).is_some() && action.get(*key).is_none());
            let mut step_action = (needs_refresh_flag || needs_target).then(|| action.clone());
            if let Some(obj) = step_action.as_mut().and_then(Value::as_object_mut) {
                if needs_refresh_flag {
                    obj.insert("refreshTree".into(), Value::Bool(false));
                }
                if needs_target {
                    for key in ["app", "windowId", "input"] {
                        if obj.get(key).is_none() {
                            if let Some(value) = req.get(key) {
                                obj.insert(key.into(), value.clone());
                            }
                        }
                    }
                }
            }
            let step_request = step_action.as_ref().unwrap_or(action);
            if let Err(error) = self.dispatch(step_request) {
                return Ok(json!({
                    "ok": false,
                    "code": error.code,
                    "error": format!("Action=batch item {step}: {}", error.message),
                    "completedSteps": index,
                    "failedStep": step,
                    "dispatch": {"dispatched": index > 0, "completedSteps": index},
                    "observation": Value::Null,
                    "verification": Value::Null,
                }));
            }
        }
        let mut response = json!({"ok": true, "text": "ok", "actionsRun": actions.len()});
        if want_refresh {
            let app = string_value(req, "app").or_else(|| self.ax_app.clone());
            let window_id = request_window_id(req).or_else(|| self.ax_window.clone());
            let max_elements = number_value(req, "maxElements")
                .unwrap_or(self.ax_max_elements as f64)
                .clamp(1.0, 2000.0) as usize;
            let max_depth = number_value(req, "maxDepth")
                .unwrap_or(self.ax_max_depth as f64)
                .clamp(0.0, 64.0) as usize;
            match self.backend.ax_tree_window(
                app.as_deref(),
                window_id.as_deref(),
                max_elements,
                max_depth,
            ) {
                Ok(tree) => {
                    let target_key =
                        self.effective_tree_target(app.as_deref(), window_id.as_deref());
                    response = self.ax_tree_response(
                        &tree,
                        Some(&format!("ok ({} actions).", actions.len())),
                        false,
                        &target_key,
                    );
                    response["actionsRun"] = json!(actions.len());
                }
                Err(error) => {
                    response["axUnavailable"] = json!(error.message);
                }
            }
        }
        let held = self.held_input_json();
        if !held.is_null() {
            response["heldInput"] = held;
            if let Some(text) = response.get("text").and_then(Value::as_str) {
                response["text"] = json!(self.text_with_held_reminder(text));
            }
        }
        response["completedSteps"] = json!(actions.len());
        response["failedStep"] = Value::Null;
        response["dispatch"] = json!({"dispatched": true, "steps": actions.len()});
        if response.get("observation").is_none() {
            response["observation"] = Value::Null;
        }
        if response.get("verification").is_none() {
            response["verification"] = Value::Null;
        }
        Ok(response)
    }

    fn tree_command(&mut self, req: &Value) -> Result<Value, HelperError> {
        let app = string_value(req, "app");
        let window_id = request_window_id(req);
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(300.0)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(12.0)
            .clamp(0.0, 64.0) as usize;
        let tree = self.backend.ax_tree_window(
            app.as_deref(),
            window_id.as_deref(),
            max_elements,
            max_depth,
        )?;
        let target_key = tree_target_key(app.as_deref(), window_id.as_deref());
        self.ax_app = app;
        self.ax_window = window_id;
        self.ax_max_elements = max_elements;
        self.ax_max_depth = max_depth;
        let show_diff = req
            .get("showDiff")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(self.ax_tree_response(&tree, None, show_diff, &target_key))
    }

    fn ax_action_command(&mut self, req: &Value, select: bool) -> Result<Value, HelperError> {
        let id = string_value(req, "id")
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    format!(
                        "Action={} requires an `id` from the latest tree",
                        if select { "select" } else { "invoke" }
                    ),
                )
            })?;
        let (verb, desc) = if select {
            ("Selected", self.backend.ax_select(&id)?)
        } else {
            ("Invoked", self.backend.ax_invoke(&id)?)
        };
        let prefix = format!("{verb} {desc}.");
        self.ax_refresh_response(req, prefix)
    }

    fn ax_element_command(&mut self, req: &Value, command: &str) -> Result<Value, HelperError> {
        let id = string_value(req, "id")
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    format!("Action={command} requires an `id` from the latest tree"),
                )
            })?;
        let prefix = match command {
            "set_value" => {
                let value = req.get("value").ok_or_else(|| {
                    HelperError::new("bad_request", "Action=set_value requires a `value`")
                })?;
                let desc = self.backend.ax_set_value(&id, value)?;
                format!("Set value of {desc}.")
            }
            "perform_action" => {
                let action = string_value(req, "axAction")
                    .or_else(|| string_value(req, "action_name"))
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        HelperError::new(
                            "bad_request",
                            "Action=perform_action requires `axAction` from action=list_actions",
                        )
                    })?;
                let desc = self
                    .backend
                    .ax_perform_action(&id, &action, req.get("argument"))?;
                format!("Performed {action} on {desc}.")
            }
            "select_text" => {
                let text = string_value(req, "text")
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        HelperError::new("bad_request", "Action=select_text requires `text`")
                    })?;
                let prefix = string_value(req, "prefix");
                let suffix = string_value(req, "suffix");
                let selection_type = string_value(req, "selectionType")
                    .unwrap_or_else(|| "text".to_string())
                    .to_ascii_lowercase();
                if !matches!(
                    selection_type.as_str(),
                    "text" | "cursor_before" | "cursor_after"
                ) {
                    return Err(HelperError::new(
                        "bad_request",
                        "`selectionType` must be text, cursor_before, or cursor_after",
                    ));
                }
                let desc = self.backend.ax_select_text(
                    &id,
                    &text,
                    prefix.as_deref(),
                    suffix.as_deref(),
                    &selection_type,
                )?;
                format!("Selected text on {desc}.")
            }
            other => {
                return Err(HelperError::new(
                    "unknown_command",
                    format!("Unknown AX action: {other}"),
                ));
            }
        };
        self.ax_refresh_response(req, prefix)
    }

    fn list_actions_command(&mut self, req: &Value) -> Result<Value, HelperError> {
        let id = string_value(req, "id")
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=list_actions requires an `id` from the latest tree",
                )
            })?;
        let actions = self.backend.ax_list_actions(&id)?;
        let text = if actions.is_empty() {
            format!("Element [{id}] advertises no accessibility actions.")
        } else {
            format!("Actions for element [{id}]: {}", actions.join(", "))
        };
        Ok(json!({
            "ok": true,
            "text": text,
            "elementId": id,
            "actions": actions,
        }))
    }

    fn ax_refresh_response(&mut self, req: &Value, prefix: String) -> Result<Value, HelperError> {
        let refresh = req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !refresh {
            return Ok(json!({"ok": true, "dispatched": true, "text": prefix}));
        }
        let app = string_value(req, "app").or_else(|| self.ax_app.clone());
        let window_id = request_window_id(req).or_else(|| self.ax_window.clone());
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(self.ax_max_elements as f64)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(self.ax_max_depth as f64)
            .clamp(0.0, 64.0) as usize;
        match self.backend.ax_tree_window(
            app.as_deref(),
            window_id.as_deref(),
            max_elements,
            max_depth,
        ) {
            Ok(tree) => {
                let target_key = self.effective_tree_target(app.as_deref(), window_id.as_deref());
                Ok(self.ax_tree_response(&tree, Some(&prefix), false, &target_key))
            }
            Err(error) => Ok(json!({
                "ok": true,
                "dispatched": true,
                "text": prefix,
                "axUnavailable": error.message,
            })),
        }
    }

    fn held_input_json(&self) -> Value {
        if self.held_mouse.is_empty() && self.held_keys.is_empty() {
            return Value::Null;
        }
        let mouse: Vec<&str> = self
            .held_mouse
            .iter()
            .map(|held| mouse_button_name(held.button))
            .collect();
        let keys: Vec<&str> = self
            .held_keys
            .iter()
            .map(|held| held.key.as_str())
            .collect();
        json!({
            "mouse": mouse,
            "keys": keys,
        })
    }

    fn text_with_held_reminder(&self, text: &str) -> String {
        let held = self.held_input_json();
        if held.is_null() {
            return text.to_string();
        }
        let mouse = held["mouse"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let keys = held["keys"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let mut parts = Vec::new();
        if !mouse.is_empty() {
            parts.push(format!("mouse button(s): {mouse}"));
        }
        if !keys.is_empty() {
            parts.push(format!("key(s): {keys}"));
        }
        format!(
            "{text}\nHeld input still DOWN — {}. Release with toggleMouse(button, \"up\") or sendKeyEvent(key, \"up\"); held input persists across calls.",
            parts.join("; ")
        )
    }

    fn decorate_input_payload(&self, payload: &mut Value, route: Option<&str>) {
        if let Some(object) = payload.as_object_mut() {
            object.insert("dispatched".into(), Value::Bool(true));
            object.insert("foregroundChanged".into(), Value::Null);
            if let Some(route) = route {
                object.insert("route".into(), json!(route));
            }
            let dispatch = json!({
                "dispatched": true,
                "route": route,
                "foregroundChanged": Value::Null,
            });
            object.insert("dispatch".into(), dispatch);
            object.entry("completedSteps").or_insert_with(|| json!(1));
            object.entry("failedStep").or_insert(Value::Null);
            let held = self.held_input_json();
            if !held.is_null() {
                object.insert("heldInput".into(), held);
            }
        }
    }

    fn action_response(&self, text: &str, receipt: Option<ActionReceipt>) -> Value {
        let text = self.text_with_held_reminder(text);
        let mut payload = json!({
            "ok": true,
            "text": text,
            "dispatched": true,
        });
        let route = receipt.map(|receipt| receipt.route);
        let foreground_changed = receipt.and_then(|receipt| receipt.foreground_changed);
        if let Some(route) = route {
            payload["route"] = json!(route);
            payload["foregroundChanged"] = match foreground_changed {
                Some(changed) => json!(changed),
                None => Value::Null,
            };
        } else {
            payload["foregroundChanged"] = Value::Null;
        }
        payload["dispatch"] = json!({
            "dispatched": true,
            "route": route,
            "foregroundChanged": foreground_changed,
        });
        payload["completedSteps"] = json!(1);
        payload["failedStep"] = Value::Null;
        let held = self.held_input_json();
        if !held.is_null() {
            payload["heldInput"] = held;
        }
        payload
    }

    fn frontmost_snapshot(&mut self) -> Option<Value> {
        self.backend.frontmost().ok()
    }

    fn foreground_changed(&mut self, before: Option<Value>) -> Option<bool> {
        let before = before?;
        let after = self.backend.frontmost().ok()?;
        let identity = |value: &Value| {
            (
                value.get("app").cloned().unwrap_or(Value::Null),
                value.get("pid").cloned().unwrap_or(Value::Null),
                value.get("windowId").cloned().unwrap_or(Value::Null),
            )
        };
        Some(identity(&before) != identity(&after))
    }

    /// After type/key, optionally return the refreshed accessibility tree when
    /// the caller asked for AX observation (`refreshTree: true`).
    fn input_response_with_route(
        &mut self,
        req: &Value,
        action_text: String,
        route: Option<&str>,
    ) -> Result<Value, HelperError> {
        let action_text = self.text_with_held_reminder(&action_text);
        if !req
            .get("refreshTree")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let mut payload = json!({"ok": true, "text": action_text});
            self.decorate_input_payload(&mut payload, route);
            return Ok(payload);
        }
        let req_app = string_value(req, "app");
        let app = req_app.clone().or_else(|| self.ax_app.clone());
        let req_window = request_window_id(req);
        let window_id = req_window.clone().or_else(|| self.ax_window.clone());
        let max_elements = number_value(req, "maxElements")
            .unwrap_or(self.ax_max_elements as f64)
            .clamp(1.0, 2000.0) as usize;
        let max_depth = number_value(req, "maxDepth")
            .unwrap_or(self.ax_max_depth as f64)
            .clamp(0.0, 64.0) as usize;
        match self.backend.ax_tree_window(
            app.as_deref(),
            window_id.as_deref(),
            max_elements,
            max_depth,
        ) {
            Ok(tree) => {
                if req_app.is_some() {
                    self.ax_app = req_app;
                }
                if req_window.is_some() {
                    self.ax_window = req_window;
                }
                let target_key = self.effective_tree_target(app.as_deref(), window_id.as_deref());
                let mut payload =
                    self.ax_tree_response(&tree, Some(&action_text), false, &target_key);
                self.decorate_input_payload(&mut payload, route);
                Ok(payload)
            }
            Err(error) => {
                let mut payload = json!({
                    "ok": true,
                    "text": action_text,
                    "axUnavailable": error.message,
                });
                self.decorate_input_payload(&mut payload, route);
                Ok(payload)
            }
        }
    }

    fn ax_tree_response(
        &mut self,
        tree: &AxTree,
        prefix: Option<&str>,
        show_diff: bool,
        target_key: &str,
    ) -> Value {
        let mut text = String::new();
        if let Some(prefix) = prefix {
            text.push_str(prefix);
            text.push('\n');
        }
        text.push_str(&ax_tree_header(
            &tree.app,
            &tree.window_title,
            tree.element_count,
            tree.truncated,
        ));
        let comparison_key = tree_comparison_key(tree, self.ax_max_elements, self.ax_max_depth);
        let mut key = String::with_capacity(target_key.len() + 1 + comparison_key.len());
        key.push_str(target_key);
        key.push('|');
        key.push_str(&comparison_key);
        self.tree_revision = self.tree_revision.saturating_add(1);
        let revision = self.tree_revision;
        if let Some(slot) = self.tree_revisions.get_mut(target_key) {
            *slot = revision;
        } else {
            self.tree_revisions.insert(target_key.to_string(), revision);
        }
        let mut changed = true;
        let mut previous_revision = None;
        let body = if show_diff {
            match self.last_trees.get(&key) {
                Some(previous) => {
                    previous_revision = Some(previous.revision);
                    let diff = diff_ax_lines(&previous.lines, &tree.lines);
                    changed = !diff.is_empty();
                    if changed {
                        format!(
                            "Changes since the previous accessibility tree for this target (+ added, - removed):\n{}",
                            diff.join("\n")
                        )
                    } else {
                        "No accessibility tree changes since the previous comparable observation."
                            .to_string()
                    }
                }
                None => format!(
                    "No comparable previous tree; showing full tree.\n{}",
                    tree.render()
                ),
            }
        } else {
            tree.render()
        };
        self.last_trees.insert(
            key,
            TreeSnapshot {
                lines: tree.lines.clone(),
                revision,
            },
        );
        if !body.is_empty() {
            text.push('\n');
            text.push_str(&body);
        }
        let _ = std::fmt::Write::write_fmt(&mut text, format_args!("\ntreeRevision: {revision}"));
        let mut payload = json!({
            "ok": true,
            "text": text,
            "app": tree.app,
            "windowTitle": tree.window_title,
            "elementCount": tree.element_count,
            "actionableCount": tree.actionable_count,
            "truncated": tree.truncated,
            "treeRevision": revision,
            "observation": {
                "kind": "tree",
                "treeRevision": revision,
                "app": tree.app,
                "windowTitle": tree.window_title,
                "elementCount": tree.element_count,
                "truncated": tree.truncated,
            },
        });
        if show_diff {
            payload["diff"] = json!(true);
            payload["changed"] = json!(changed);
            if let Some(previous) = previous_revision {
                payload["previousTreeRevision"] = json!(previous);
            }
        }
        payload
    }

    fn capabilities_payload(&mut self) -> Result<Value, HelperError> {
        let status = self.backend.status()?;
        let methods: &[&str] = &[
            "activate",
            "batch",
            "cancel",
            "click",
            "doubleClick",
            "drag",
            "expect",
            "findApps",
            "frontmost",
            "getAccessibilityTree",
            "getActionSchema",
            "getApp",
            "getCapabilities",
            "getScreenshot",
            "getState",
            "getWindow",
            "getWindows",
            "image",
            "invoke",
            "key",
            "launchApp",
            "listActions",
            "listApps",
            "listWindows",
            "mouseMove",
            "paste",
            "performAction",
            "pressKey",
            "releaseHeld",
            "rightClick",
            "screenshot",
            "scroll",
            "select",
            "selectText",
            "sendKeyEvent",
            "setValue",
            "show",
            "toggleMouse",
            "tree",
            "type",
            "typeText",
            "verify",
            "fillForm",
            "wait",
            "waitUntil",
            "zoom",
        ];
        let mut payload = json!({
            "ok": true,
            "protocol": PROTOCOL_VERSION,
            "protocolVersion": 2,
            "helperEpoch": self.helper_epoch,
            "features": HELPER_FEATURES,
            "backend": self.backend.platform(),
            "degradation": Value::Null,
            "lastRequestMs": self.last_request_ms,
            "platform": self.backend.platform(),
            "permissions": status.permissions,
            "appLevelAccessibility": self.backend.ax_available(),
            "systemInput": true,
            "systemPointer": true,
            "keyboard": self.backend.keyboard_scopes(),
            "windowTargeting": true,
            "sessionLocked": self.backend.session_locked(),
            "methods": methods,
            "coordinateSpace": "screenshot-pixels",
            "browser": false,
        });
        self.add_platform_availability(&mut payload);
        Ok(payload)
    }

    fn state_payload(&mut self) -> Result<Value, HelperError> {
        let mut payload = self.status_payload()?;
        payload["sessionLocked"] = json!(self.backend.session_locked());
        self.add_platform_availability(&mut payload);
        payload["apps"] = self.backend.list_apps().unwrap_or_else(|_| json!([]));
        payload["windows"] = self
            .backend
            .list_windows(None)
            .unwrap_or_else(|_| json!([]));
        Ok(payload)
    }

    /// Platform availability details (Windows elevation/capture state) are
    /// included only when the backend can answer them.
    fn add_platform_availability(&self, payload: &mut Value) {
        if let Some(elevated) = self.backend.elevated() {
            payload["elevated"] = json!(elevated);
        }
        if let Some(capture_available) = self.backend.capture_available() {
            payload["captureAvailable"] = json!(capture_available);
        }
    }

    fn status_payload(&mut self) -> Result<Value, HelperError> {
        let status = self.backend.status()?;
        let mut payload = json!({
            "ok": true,
            "protocol": PROTOCOL_VERSION,
            "protocolVersion": 2,
            "helperEpoch": self.helper_epoch,
            "features": HELPER_FEATURES,
            "backend": self.backend.platform(),
            "degradation": Value::Null,
            "lastRequestMs": self.last_request_ms,
            "version": HELPER_VERSION,
            "pid": std::process::id(),
            "platform": self.backend.platform(),
            "accessibility": self.backend.ax_available(),
            "permissions": status.permissions,
            "screen": {
                "width": status.screen_width,
                "height": status.screen_height,
            },
            "frontmost": self.backend.frontmost().unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0})),
        });
        if let Some(frame) = self.frame {
            payload["frame"] = json!({
                "width": frame.image_width as i64,
                "height": frame.image_height as i64,
            });
        }
        Ok(payload)
    }

    fn capture_command(&mut self, req: &Value, zoom: bool) -> Result<Value, HelperError> {
        // Persisting the JPEG to disk is the default (protocol v1 behavior).
        // Internal automatic refreshes opt out with `persist: false`.
        let persist = req.get("persist").and_then(Value::as_bool).unwrap_or(true);
        let include_image = req
            .get("includeImage")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let max_edge = number_value(req, "maxWidth")
            .unwrap_or(DEFAULT_SCREENSHOT_MAX_EDGE as f64)
            .clamp(64.0, MAX_SCREENSHOT_MAX_EDGE as f64)
            .round() as u32;
        let explicit_app = string_value(req, "app")
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty());
        let explicit_window = request_window_id(req);
        let requested_app = if zoom {
            explicit_app.or_else(|| self.frame_app.clone())
        } else {
            explicit_app
        };
        let mut requested_window = if zoom {
            explicit_window.or_else(|| self.frame_window.clone())
        } else {
            explicit_window
        };
        let mut requested_app = requested_app;
        if !zoom
            && requested_app.is_none()
            && requested_window.is_none()
            && bool_value(req, "followApp")
        {
            requested_app = self.frame_app.clone();
            requested_window = self.frame_window.clone();
        }
        let targeted = requested_app.is_some() || requested_window.is_some();
        let target_title = if targeted {
            self.backend
                .window_title_for_target(requested_app.as_deref(), requested_window.as_deref())
        } else {
            None
        };
        let scope_key = if targeted {
            Some(frame_scope_key(
                requested_app.as_deref(),
                requested_window.as_deref(),
            ))
        } else {
            None
        };
        if zoom {
            let base = if let Some(key) = scope_key.as_deref() {
                self.scoped_base_frames
                    .get(key)
                    .or_else(|| self.scoped_frames.get(key))
                    .copied()
            } else {
                self.base_frame.or(self.frame)
            }
            .ok_or_else(|| {
                HelperError::new(
                    "no_screenshot",
                    "Action=zoom needs a previous screenshot. Call action=screenshot first.",
                )
            })?;
            let x = number_value(req, "x").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let y = number_value(req, "y").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let w = number_value(req, "w").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            let h = number_value(req, "h").ok_or_else(|| {
                HelperError::new(
                    "bad_request",
                    "Action=zoom requires x, y, w, h in the latest screenshot pixels",
                )
            })?;
            if w <= 0.0
                || h <= 0.0
                || x < 0.0
                || y < 0.0
                || x + w > base.image_width + 0.001
                || y + h > base.image_height + 0.001
            {
                return Err(HelperError::new(
                    "bad_request",
                    format!(
                        "zoom region x/y/w/h must lie inside the latest screenshot {}x{} pixels",
                        base.image_width as i64, base.image_height as i64
                    ),
                ));
            }
            let fresh = if targeted {
                self.backend
                    .capture_window_target(requested_app.as_deref(), requested_window.as_deref())?
            } else {
                self.backend.capture()?
            };
            let raw_w = fresh.image.width() as f64;
            let raw_h = fresh.image.height() as f64;
            let rx = (x / base.image_width * raw_w).round().max(0.0) as u32;
            let ry = (y / base.image_height * raw_h).round().max(0.0) as u32;
            let rw = ((w / base.image_width * raw_w).round() as u32).max(1);
            let rh = ((h / base.image_height * raw_h).round() as u32).max(1);
            let rx = rx.min(fresh.image.width().saturating_sub(1));
            let ry = ry.min(fresh.image.height().saturating_sub(1));
            let rw = rw.min(fresh.image.width() - rx);
            let rh = rh.min(fresh.image.height() - ry);
            let cropped = crop_imm(&fresh.image, rx, ry, rw, rh).to_image();
            let zoomed = scale_to_max_edge(cropped, max_edge, true);
            let screen_bounds = ScreenBounds {
                x: fresh.bounds.x + x / base.image_width * fresh.bounds.width,
                y: fresh.bounds.y + y / base.image_height * fresh.bounds.height,
                width: w / base.image_width * fresh.bounds.width,
                height: h / base.image_height * fresh.bounds.height,
            };
            let frame = Frame {
                image_width: zoomed.width() as f64,
                image_height: zoomed.height() as f64,
                bounds: screen_bounds,
            };
            self.frame_window_title = target_title;
            if scope_key.is_some() {
                self.frame_app = requested_app.clone();
                self.frame_window = requested_window.clone();
            }
            let jpeg: JpegBytes = encode_jpeg(&zoomed)?.into();
            let frame_id = self.next_frame_id();
            return Ok(self.capture_response(
                CaptureResponseArgs {
                    zoom: true,
                    scope_key,
                    persist,
                    frame_id,
                    include_image,
                },
                frame,
                jpeg,
            ));
        }

        let wait_ms = number_value(req, "waitForNewFrameMs")
            .unwrap_or(0.0)
            .clamp(0.0, MAX_WAIT_FOR_NEW_FRAME_MS as f64) as u32;
        if wait_ms > 0 {
            let _ = self.backend.wait_for_new_frame(wait_ms);
        }
        // Poll for a frame that arrived after the optional wait before
        // consulting the cache: a cached image must never mask a UI change
        // when the caller did not ask to wait for a new frame.
        self.backend.poll_frame();

        if targeted {
            let fresh = self
                .backend
                .capture_window_target(requested_app.as_deref(), requested_window.as_deref())?;
            let image = scale_to_max_edge(fresh.image, max_edge, false);
            let frame = Frame {
                image_width: image.width() as f64,
                image_height: image.height() as f64,
                bounds: fresh.bounds,
            };
            let jpeg: JpegBytes = encode_jpeg(&image)?.into();
            self.frame_app = requested_app.clone();
            self.frame_window = requested_window.clone();
            self.frame_window_title = target_title;
            if requested_app.is_some() {
                self.ax_app = requested_app;
            }
            if requested_window.is_some() {
                self.ax_window = requested_window;
            }
            let frame_id = self.next_frame_id();
            return Ok(self.capture_response(
                CaptureResponseArgs {
                    zoom: false,
                    scope_key,
                    persist,
                    frame_id,
                    include_image,
                },
                frame,
                jpeg,
            ));
        }

        if let Some(generation) = self.backend.frame_generation() {
            if let Some(entry) = self.screenshot_cache.get(&max_edge) {
                if entry.generation == generation {
                    let frame = entry.frame;
                    let jpeg = entry.jpeg.clone();
                    let frame_id = entry.frame_id;
                    self.frame_app = None;
                    self.frame_window = None;
                    self.frame_window_title = None;
                    return Ok(self.capture_response(
                        CaptureResponseArgs {
                            zoom: false,
                            scope_key: None,
                            persist,
                            frame_id,
                            include_image,
                        },
                        frame,
                        jpeg,
                    ));
                }
            }
        }

        let scaled = match self.backend.capture_scaled(max_edge) {
            Some(result) => result?,
            None => {
                let fresh = self.backend.capture()?;
                let image = scale_to_max_edge(fresh.image, max_edge, false);
                ScaledCapture {
                    image,
                    bounds: fresh.bounds,
                }
            }
        };
        let frame = Frame {
            image_width: scaled.image.width() as f64,
            image_height: scaled.image.height() as f64,
            bounds: scaled.bounds,
        };
        let jpeg: JpegBytes = encode_jpeg(&scaled.image)?.into();
        let frame_id = self.next_frame_id();
        if let Some(generation) = self.backend.frame_generation() {
            self.screenshot_cache
                .retain(|_, entry| entry.generation == generation);
            let entry = CachedScreenshot {
                generation,
                jpeg: Arc::clone(&jpeg),
                frame,
                frame_id,
            };
            self.insert_screenshot_cache(max_edge, entry);
        }
        self.frame_app = None;
        self.frame_window = None;
        self.frame_window_title = None;
        Ok(self.capture_response(
            CaptureResponseArgs {
                zoom: false,
                scope_key: None,
                persist,
                frame_id,
                include_image,
            },
            frame,
            jpeg,
        ))
    }

    /// Bounded screenshot cache: entry count and total JPEG bytes.
    fn insert_screenshot_cache(&mut self, max_edge: u32, entry: CachedScreenshot) {
        self.screenshot_cache.insert(max_edge, entry);
        loop {
            let total_bytes: usize = self
                .screenshot_cache
                .values()
                .map(|cached| cached.jpeg.len())
                .sum();
            if self.screenshot_cache.len() <= MAX_SCREENSHOT_CACHE_ENTRIES
                && total_bytes <= MAX_SCREENSHOT_CACHE_BYTES
            {
                break;
            }
            if self.screenshot_cache.len() <= 1 {
                break;
            }
            let oldest = self
                .screenshot_cache
                .iter()
                .filter(|(key, _)| **key != max_edge)
                .min_by_key(|(_, cached)| cached.frame_id)
                .map(|(key, _)| *key);
            match oldest {
                Some(key) => {
                    self.screenshot_cache.remove(&key);
                }
                None => break,
            }
        }
    }

    fn wants_directed_input(&self, req: &Value) -> bool {
        !matches!(
            string_value(req, "input")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase()
                .as_str(),
            "system" | "foreground" | "hid"
        )
    }

    fn input_target_app(&self, req: &Value) -> Option<String> {
        if let Some(app) = string_value(req, "app").filter(|app| !app.trim().is_empty()) {
            return Some(app);
        }
        if self.backend.platform() == "android" {
            // Android has no background window targeting: input always goes to
            // the foreground app, so a stored ax_app would only risk launching
            // a stale app over whatever the user is currently looking at.
            return None;
        }
        self.ax_app.clone()
    }

    fn input_target_window(&self, req: &Value) -> Option<String> {
        request_window_id(req).or_else(|| self.ax_window.clone())
    }

    fn record_input_target(&mut self, req: &Value) {
        if let Some(app) = string_value(req, "app") {
            if !app.trim().is_empty() {
                self.ax_app = Some(app);
            }
        }
        if let Some(window_id) = request_window_id(req) {
            self.ax_window = Some(window_id);
        }
    }

    fn ensure_directed_controllable(
        &mut self,
        target_app: Option<&str>,
    ) -> Result<(), HelperError> {
        if let Some(app) = target_app {
            if !app_selector_is_futureos(app) {
                return Ok(());
            }
        }
        self.ensure_controllable()
    }

    fn request_modifiers(req: &Value) -> Vec<String> {
        req.get("modifiers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|value| value.trim().to_ascii_lowercase())
                    .filter(|value| !value.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn click_command(
        &mut self,
        req: &Value,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<ActionReceipt, HelperError> {
        let modifiers = Self::request_modifiers(req);
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.ensure_directed_controllable(app.as_deref())?;
            let background = if modifiers.is_empty() {
                self.backend.click_directed_window(
                    x,
                    y,
                    button,
                    count,
                    app.as_deref(),
                    window_id.as_deref(),
                )?
            } else {
                self.backend.click_directed_modifiers_window(
                    x,
                    y,
                    button,
                    count,
                    &ModifierGesture {
                        modifiers: &modifiers,
                        app: app.as_deref(),
                        window_id: window_id.as_deref(),
                    },
                )?
            };
            if background {
                self.record_input_target(req);
                return Ok(ActionReceipt {
                    route: self.backend.directed_input_route(),
                    foreground_changed: None,
                });
            }
        }
        self.ensure_controllable()?;
        let before = self.frontmost_snapshot();
        if modifiers.is_empty() {
            self.backend.click(x, y, button, count)?;
        } else {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.backend.click_system_modifiers_window(
                x,
                y,
                button,
                count,
                &ModifierGesture {
                    modifiers: &modifiers,
                    app: app.as_deref(),
                    window_id: window_id.as_deref(),
                },
            )?;
        }
        self.record_input_target(req);
        Ok(ActionReceipt {
            route: "system",
            foreground_changed: self.foreground_changed(before),
        })
    }

    fn drag_command(
        &mut self,
        req: &Value,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    ) -> Result<ActionReceipt, HelperError> {
        let modifiers = Self::request_modifiers(req);
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.ensure_directed_controllable(app.as_deref())?;
            let background = if modifiers.is_empty() {
                self.backend.drag_directed_window(
                    x1,
                    y1,
                    x2,
                    y2,
                    app.as_deref(),
                    window_id.as_deref(),
                )?
            } else {
                self.backend.drag_directed_modifiers_window(
                    x1,
                    y1,
                    x2,
                    y2,
                    &ModifierGesture {
                        modifiers: &modifiers,
                        app: app.as_deref(),
                        window_id: window_id.as_deref(),
                    },
                )?
            };
            if background {
                self.record_input_target(req);
                return Ok(ActionReceipt {
                    route: self.backend.directed_input_route(),
                    foreground_changed: None,
                });
            }
        }
        self.ensure_controllable()?;
        let before = self.frontmost_snapshot();
        if modifiers.is_empty() {
            self.backend.drag(x1, y1, x2, y2)?;
        } else {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.backend.drag_system_modifiers_window(
                x1,
                y1,
                x2,
                y2,
                &ModifierGesture {
                    modifiers: &modifiers,
                    app: app.as_deref(),
                    window_id: window_id.as_deref(),
                },
            )?;
        }
        self.record_input_target(req);
        Ok(ActionReceipt {
            route: "system",
            foreground_changed: self.foreground_changed(before),
        })
    }

    fn scroll_command(
        &mut self,
        req: &Value,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
    ) -> Result<ActionReceipt, HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self.backend.scroll_directed_window(
                point,
                dy,
                dx,
                app.as_deref(),
                window_id.as_deref(),
            )? {
                self.record_input_target(req);
                return Ok(ActionReceipt {
                    route: self.backend.directed_input_route(),
                    foreground_changed: None,
                });
            }
        }
        self.ensure_controllable()?;
        let before = self.frontmost_snapshot();
        self.backend.scroll(point, dy, dx)?;
        self.record_input_target(req);
        Ok(ActionReceipt {
            route: "system",
            foreground_changed: self.foreground_changed(before),
        })
    }

    fn type_command(&mut self, req: &Value, text: &str) -> Result<&'static str, HelperError> {
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self
                .backend
                .type_directed_window(text, app.as_deref(), window_id.as_deref())?
            {
                self.record_input_target(req);
                return Ok(self.backend.directed_input_route());
            }
        }
        self.ensure_controllable()?;
        self.backend.type_text(text)?;
        self.record_input_target(req);
        Ok("system")
    }

    fn key_command(&mut self, req: &Value, combo: &str) -> Result<&'static str, HelperError> {
        if self.backend.platform() == "android"
            && matches!(
                combo.trim().to_ascii_lowercase().as_str(),
                "home" | "back" | "recents" | "app_switch" | "overview"
            )
        {
            // Android navigation keys are system-global. Sending them directly
            // avoids launching an app first, and lets the user leave FutureOS
            // itself even though pointer/typing input refuses to drive its UI.
            self.backend.key(combo)?;
            self.record_input_target(req);
            return Ok("system");
        }
        if self.wants_directed_input(req) {
            let app = self.input_target_app(req);
            let window_id = self.input_target_window(req);
            self.ensure_directed_controllable(app.as_deref())?;
            if self
                .backend
                .key_directed_window(combo, app.as_deref(), window_id.as_deref())?
            {
                self.record_input_target(req);
                return Ok(self.backend.directed_input_route());
            }
        }
        self.ensure_controllable()?;
        self.backend.key(combo)?;
        self.record_input_target(req);
        Ok("system")
    }

    fn capture_response(
        &mut self,
        args: CaptureResponseArgs,
        frame: Frame,
        jpeg: JpegBytes,
    ) -> Value {
        let CaptureResponseArgs {
            zoom,
            scope_key,
            persist,
            frame_id,
            include_image,
        } = args;
        self.frame = Some(frame);
        self.current_frame_id = Some(frame_id);
        if let Some(key) = scope_key.as_deref() {
            self.scoped_frames.insert(key.to_string(), frame);
            self.scoped_frame_ids.insert(key.to_string(), frame_id);
            if !zoom {
                self.scoped_base_frames.insert(key.to_string(), frame);
                self.scoped_base_frame_ids.insert(key.to_string(), frame_id);
            }
        } else if !zoom {
            self.base_frame = Some(frame);
            self.base_frame_id = Some(frame_id);
        }
        let width = frame.image_width as u32;
        let height = frame.image_height as u32;
        let image_id = self
            .images
            .insert(Arc::clone(&jpeg), width, height, frame_id);
        let saved_path = if persist {
            save_screenshot_file(&jpeg)
        } else {
            None
        };
        let mut text = if zoom {
            format!(
                "Zoomed screenshot attached: {width}x{height} pixels. Coordinates for the next action are integer pixels in THIS zoomed image, origin (0,0) at the top-left. Action=screenshot returns the full-screen frame; another zoom selects from the un-zoomed screenshot."
            )
        } else {
            format!(
                "Screenshot attached: {width}x{height} pixels. Coordinates for the next action are integer pixels in THIS image, origin (0,0) at the top-left."
            )
        };
        if let Some(path) = saved_path.as_deref() {
            text.push_str(&format!("\nSaved image: {path}"));
        }
        text.push_str(&format!("\nframeId: {frame_id}\nimageId: {image_id}"));
        if !include_image {
            text.push_str(
                "\nImage payload omitted (includeImage=false); fetch it with command `image` and this imageId.",
            );
        }
        let mut payload = json!({
            "ok": true,
            "text": text,
            "imageWidth": width,
            "imageHeight": height,
            "width": width,
            "height": height,
            "pixelWidth": width,
            "pixelHeight": height,
            "frameId": frame_id,
            "imageId": image_id,
            "observation": {
                "kind": if zoom { "zoom" } else { "screenshot" },
                "frameId": frame_id,
                "imageId": image_id,
                "width": width,
                "height": height,
                "included": include_image,
            },
            "verification": Value::Null,
            "frontmost": self.backend.frontmost().unwrap_or_else(|_| json!({"app": "", "bundleId": "", "pid": 0})),
            "screenPoints": {
                "width": frame.bounds.width.round() as i64,
                "height": frame.bounds.height.round() as i64,
            },
        });
        if include_image {
            payload["image"] = json!(base64::engine::general_purpose::STANDARD.encode(&jpeg));
        } else {
            payload["imageOmitted"] = json!(true);
        }
        if let Some(path) = saved_path {
            payload["path"] = json!(path);
        }
        if let Some(key) = scope_key.as_deref() {
            if let Some(window_id) = key.strip_prefix("w:") {
                payload["windowId"] = json!(window_id);
            } else if let Some(app) = key.strip_prefix("a:") {
                payload["app"] = json!(app);
            }
        } else if let Some(window_id) = &self.frame_window {
            payload["windowId"] = json!(window_id);
        }
        if let Some(title) = &self.frame_window_title {
            payload["windowTitle"] = json!(title);
        }
        payload
    }

    fn ensure_controllable(&mut self) -> Result<(), HelperError> {
        let frontmost = self.backend.frontmost()?;
        if let Some(reason) = blocked_frontmost_reason(&frontmost) {
            return Err(HelperError::new("blocked_app", reason));
        }
        Ok(())
    }

    fn point_for_latest_frame(
        &self,
        req: &Value,
        x_key: &str,
        y_key: &str,
    ) -> Result<(f64, f64), HelperError> {
        let explicit_window = request_window_id(req);
        let explicit_app = string_value(req, "app")
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty());
        let scoped = if let Some(window_id) = explicit_window.as_deref() {
            self.scoped_frames
                .get(&frame_scope_key(None, Some(window_id)))
                .or_else(|| {
                    explicit_app
                        .as_deref()
                        .and_then(|app| self.scoped_frames.get(&frame_scope_key(Some(app), None)))
                })
        } else if let Some(app) = explicit_app.as_deref() {
            self.scoped_frames.get(&frame_scope_key(Some(app), None))
        } else {
            None
        };
        let frame = scoped.copied().or(self.frame).ok_or_else(|| {
            HelperError::new(
                "no_screenshot",
                "No screenshot frame is active. Call action=screenshot before sending pointer coordinates.",
            )
        })?;
        let mut x = number_value(req, x_key).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("{x_key} and {y_key} are required pixels in the latest screenshot"),
            )
        })?;
        let mut y = number_value(req, y_key).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("{x_key} and {y_key} are required pixels in the latest screenshot"),
            )
        })?;
        if bool_value(req, "relative") {
            if x.fract() != 0.0
                || y.fract() != 0.0
                || !(0.0..=999.0).contains(&x)
                || !(0.0..=999.0).contains(&y)
            {
                return Err(HelperError::new(
                    "bad_request",
                    format!(
                        "Relative {x_key}/{y_key} must be integers in 0..999 (thousandths of the latest frame)."
                    ),
                ));
            }
            x = relative_to_pixels(x, frame.image_width);
            y = relative_to_pixels(y, frame.image_height);
        }
        if x < 0.0 || y < 0.0 || x > frame.image_width + 0.001 || y > frame.image_height + 0.001 {
            return Err(HelperError::new(
                "coords_out_of_bounds",
                format!(
                    "Coordinates ({},{}) are outside the latest screenshot {}x{} pixels.",
                    x as i64, y as i64, frame.image_width as i64, frame.image_height as i64
                ),
            ));
        }
        let sx = frame.bounds.x + x * frame.bounds.width / frame.image_width;
        let sy = frame.bounds.y + y * frame.bounds.height / frame.image_height;
        Ok((sx, sy))
    }
}

fn frame_scope_key(app: Option<&str>, window_id: Option<&str>) -> String {
    if let Some(window_id) = window_id.map(str::trim).filter(|value| !value.is_empty()) {
        format!("w:{window_id}")
    } else {
        format!("a:{}", app.map(str::trim).unwrap_or(""))
    }
}

fn scale_to_max_edge(image: RgbaImage, max_edge: u32, allow_upscale: bool) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return image;
    }
    let (nw, nh) = scaled_dimensions(w, h, max_edge, allow_upscale);
    if nw == w && nh == h {
        image
    } else {
        let downscale = nw <= w && nh <= h;
        // Full-screen captures are downscaled with a SIMD box filter, which
        // avoids aliasing thin UI strokes while staying faster than scalar
        // thumbnailing. Zoom can upscale a small crop; use a smooth SIMD
        // Catmull-Rom filter there. Keep the image-crate paths as fallbacks
        // for uncommon layouts the fast resizer rejects.
        let mut resized = RgbaImage::new(nw, nh);
        let filter = if downscale {
            FastFilterType::Box
        } else {
            FastFilterType::CatmullRom
        };
        // Screen captures are opaque; skipping alpha premultiplication avoids a
        // second full-frame temporary buffer without changing screenshot pixels.
        let options = ResizeOptions::new()
            .resize_alg(ResizeAlg::Convolution(filter))
            .use_alpha(false);
        let resized_ok = match (
            FastImageRef::new(w, h, image.as_raw(), FastPixelType::U8x4),
            FastImage::from_slice_u8(nw, nh, resized.as_mut(), FastPixelType::U8x4),
        ) {
            (Ok(src), Ok(mut dst)) => Resizer::new().resize(&src, &mut dst, &options).is_ok(),
            _ => false,
        };
        if resized_ok {
            resized
        } else if downscale {
            image::imageops::thumbnail(&image, nw, nh)
        } else {
            resize(&image, nw, nh, FilterType::CatmullRom)
        }
    }
}

fn encode_jpeg(image: &RgbaImage) -> Result<Vec<u8>, HelperError> {
    let width = u16::try_from(image.width()).map_err(|_| {
        HelperError::new("capture_failed", "screenshot is too wide to encode as JPEG")
    })?;
    let height = u16::try_from(image.height()).map_err(|_| {
        HelperError::new("capture_failed", "screenshot is too tall to encode as JPEG")
    })?;
    let mut out = Vec::new();
    let encoder = JpegEncoder::new(&mut out, JPEG_QUALITY);
    // jpeg-encoder uses SIMD AVX2 when available and defaults to 4:2:0 at
    // this quality; it encodes RGBA directly roughly 2.5-3x faster than the
    // scalar image crate encoder that used to dominate screenshot latency.
    encoder
        .encode(image.as_raw(), width, height, ColorType::Rgba)
        .map_err(|e| {
            HelperError::new(
                "capture_failed",
                format!("could not encode screenshot as JPEG: {e}"),
            )
        })?;
    Ok(out)
}

fn screenshot_cache_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("FUTURE_HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join("cua-screenshots");
        }
    }
    std::env::temp_dir().join("futureos-cua-screenshots")
}

fn prune_screenshot_dir(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jpg") {
                return None;
            }
            let metadata = entry.metadata().ok();
            let modified = metadata
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let bytes = metadata.map(|meta| meta.len()).unwrap_or(0);
            Some((modified, bytes, path))
        })
        .collect();
    if files.len() <= MAX_SCREENSHOT_FILES
        && files.iter().map(|(_, bytes, _)| *bytes).sum::<u64>() <= MAX_SCREENSHOT_DIR_BYTES
    {
        return;
    }
    files.sort_by_key(|(modified, _, _)| Reverse(*modified));
    let mut total_bytes: u64 = 0;
    let mut kept = 0usize;
    for (_, bytes, path) in files {
        kept += 1;
        total_bytes = total_bytes.saturating_add(bytes);
        if kept <= MAX_SCREENSHOT_FILES && total_bytes <= MAX_SCREENSHOT_DIR_BYTES {
            continue;
        }
        let _ = std::fs::remove_file(path);
        total_bytes = total_bytes.saturating_sub(bytes);
    }
}

fn schedule_prune_screenshot_dir(dir: PathBuf) {
    static PRUNE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if PRUNE_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cua-screenshot-prune".into())
        .spawn(move || {
            prune_screenshot_dir(&dir);
            PRUNE_RUNNING.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        PRUNE_RUNNING.store(false, Ordering::Release);
    }
}

/// Persist the exact JPEG bytes the model sees and return their absolute path.
/// The caller already has the encoded bytes, so this writes them directly
/// instead of Base64-decoding the response string again. Cleanup of older
/// cached screenshots runs in the background so it never blocks the response.
fn save_screenshot_file(jpeg: &[u8]) -> Option<String> {
    let dir = screenshot_cache_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let seq = SCREENSHOT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("cua-{}-{seq:06}.jpg", std::process::id()));
    std::fs::write(&path, jpeg).ok()?;
    schedule_prune_screenshot_dir(dir);
    Some(path.to_string_lossy().to_string())
}

fn expected_version(req: &Value, key: &str) -> Result<Option<u64>, HelperError> {
    let Some(value) = req.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if let Some(number) = value.as_u64() {
        return Ok(Some(number));
    }
    if let Some(number) = value
        .as_str()
        .and_then(|text| text.trim().parse::<u64>().ok())
    {
        return Ok(Some(number));
    }
    Err(HelperError::new(
        "bad_request",
        format!("`{key}` must be a non-negative integer version"),
    ))
}

fn tree_target_key(app: Option<&str>, window_id: Option<&str>) -> String {
    if let Some(window_id) = window_id.map(str::trim).filter(|value| !value.is_empty()) {
        format!("w:{window_id}")
    } else if let Some(app) = app.map(str::trim).filter(|value| !value.is_empty()) {
        format!("a:{app}")
    } else {
        "default".to_string()
    }
}

fn number_value(req: &Value, key: &str) -> Option<f64> {
    match req.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn string_value(req: &Value, key: &str) -> Option<String> {
    match req.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn request_window_id(req: &Value) -> Option<String> {
    string_value(req, "windowId")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn new_helper_epoch() -> String {
    format!(
        "epoch-{}-{}",
        std::process::id(),
        HELPER_EPOCH_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

fn mouse_button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

fn request_session_id(req: &Value) -> Option<String> {
    req.get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn request_command_lower(req: &Value) -> String {
    string_value(req, "command")
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

pub(crate) fn parse_deadline_ms(req: &Value) -> Option<u64> {
    match req.get("deadlineMs") {
        Some(Value::Number(number)) => number.as_u64().or_else(|| {
            number
                .as_f64()
                .filter(|value| *value >= 0.0)
                .map(|value| value as u64)
        }),
        Some(Value::String(text)) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Values above 1e11 are absolute Unix-epoch milliseconds; smaller values are
/// a relative budget starting at request admission. This matches the Swift
/// helper so clients can pass either form to any platform.
pub(crate) fn request_deadline_instant(ms: u64, started: Instant, now: SystemTime) -> Instant {
    const ABSOLUTE_EPOCH_THRESHOLD_MS: u64 = 100_000_000_000;
    if ms > ABSOLUTE_EPOCH_THRESHOLD_MS {
        let now_ms = now
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        started + Duration::from_millis(ms.saturating_sub(now_ms))
    } else {
        started + Duration::from_millis(ms)
    }
}

/// Copy `target.app` / `target.windowId` into the legacy top-level request
/// fields when the caller only provided the structured target object.
fn normalize_request_target(req: &Value) -> Option<Value> {
    let target = req.get("target").and_then(Value::as_object)?;
    let mut normalized = req.clone();
    let object = normalized.as_object_mut()?;
    if object.get("app").is_none() {
        if let Some(app) = target.get("app") {
            if let Some(name) = app
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    app.get("app")
                        .or_else(|| app.get("name"))
                        .or_else(|| app.get("bundleId"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                })
            {
                object.insert("app".into(), json!(name));
            }
        }
    }
    if object.get("windowId").is_none() {
        if let Some(window_id) = target.get("windowId").and_then(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }) {
            object.insert("windowId".into(), json!(window_id));
        }
    }
    Some(normalized)
}

fn request_owner(req: &Value) -> Option<String> {
    req.get("owner")
        .or_else(|| req.get("leaseOwner"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|owner| !owner.is_empty())
        .map(str::to_string)
        .or_else(|| {
            req.get("requestId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|owner| !owner.is_empty())
                .map(str::to_string)
        })
}

fn request_lease(req: &Value) -> Option<Instant> {
    number_value(req, "leaseMs")
        .or_else(|| number_value(req, "heldLeaseMs"))
        .filter(|ms| *ms > 0.0)
        .map(|ms| Instant::now() + Duration::from_millis(ms as u64))
}

/// Every helper response carries the same structured result envelope so
/// callers can distinguish dispatch from observation and verification without
/// guessing from free-form text. Existing commands keep their fields.
fn apply_structured_defaults(response: &mut Value) {
    let Some(object) = response.as_object_mut() else {
        return;
    };
    let ok = object.get("ok").and_then(Value::as_bool).unwrap_or(false);
    object.entry("completedSteps").or_insert(Value::Null);
    object.entry("failedStep").or_insert(Value::Null);
    if !object.contains_key("dispatch") && ok {
        if let Some(dispatched) = object.get("dispatched").and_then(Value::as_bool) {
            let route = object.get("route").cloned().unwrap_or(Value::Null);
            let foreground_changed = object
                .get("foregroundChanged")
                .cloned()
                .unwrap_or(Value::Null);
            object.insert(
                "dispatch".into(),
                json!({
                    "dispatched": dispatched,
                    "route": route,
                    "foregroundChanged": foreground_changed,
                }),
            );
        }
    }
    object.entry("observation").or_insert(Value::Null);
    object.entry("verification").or_insert(Value::Null);
    object.entry("dispatch").or_insert(Value::Null);
}

fn bool_value(req: &Value, key: &str) -> bool {
    req.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn relative_to_pixels(value: f64, extent: f64) -> f64 {
    if extent <= 1.0 {
        0.0
    } else {
        (value / 999.0 * (extent - 1.0)).round()
    }
}

fn tree_comparison_key(tree: &AxTree, max_elements: usize, max_depth: usize) -> String {
    let pid = tree.app.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let bundle = tree
        .app
        .get("bundleId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let app_name = tree.app.get("app").and_then(Value::as_str).unwrap_or("");
    format!(
        "{pid}|{bundle}|{app_name}|{}|{max_elements}|{max_depth}",
        tree.window_title
    )
}

/// Compare accessibility lines while ignoring transient element ids. Returns
/// only changed lines (`- old` / `+ current`); unchanged nodes are omitted.
fn diff_ax_lines(previous: &[String], current: &[String]) -> Vec<String> {
    let previous_norm: Vec<String> = previous
        .iter()
        .map(|line| normalize_ax_line_for_diff(line))
        .collect();
    let current_norm: Vec<String> = current
        .iter()
        .map(|line| normalize_ax_line_for_diff(line))
        .collect();
    let mut out = Vec::new();
    if previous_norm.len().saturating_mul(current_norm.len()) > 1_000_000 {
        let prev_set: std::collections::HashSet<&String> = previous_norm.iter().collect();
        let curr_set: std::collections::HashSet<&String> = current_norm.iter().collect();
        for line in &previous_norm {
            if !curr_set.contains(line) {
                out.push(format!("- {line}"));
            }
        }
        for (index, line) in current_norm.iter().enumerate() {
            if !prev_set.contains(line) {
                out.push(format!("+ {}", current[index]));
            }
        }
        return out;
    }
    let m = previous_norm.len();
    let n = current_norm.len();
    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if previous_norm[i] == current_norm[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if previous_norm[i] == current_norm[j] {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(format!("- {}", previous_norm[i]));
            i += 1;
        } else {
            out.push(format!("+ {}", current[j]));
            j += 1;
        }
    }
    while i < m {
        out.push(format!("- {}", previous_norm[i]));
        i += 1;
    }
    while j < n {
        out.push(format!("+ {}", current[j]));
        j += 1;
    }
    out
}

fn normalize_ax_line_for_diff(line: &str) -> String {
    let trimmed = line.trim_start_matches(' ');
    let indent_len = line.len() - trimmed.len();
    let indent = &line[..indent_len];
    let rest = if let Some(after_open) = trimmed.strip_prefix('[') {
        after_open
            .find("] ")
            .map(|idx| &after_open[idx + 2..])
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    format!("{indent}{rest}")
}

/// Whether a frontmost-application payload identifies FutureOS or this helper,
/// which must never be controlled by Computer Use.
fn app_selector_is_futureos(app: &str) -> bool {
    let lower = app.to_ascii_lowercase();
    lower.contains("futureos") || lower.contains("future-computer-use")
}

pub fn blocked_frontmost_reason(frontmost: &Value) -> Option<String> {
    let app = frontmost.get("app").and_then(Value::as_str).unwrap_or("");
    let bundle = frontmost
        .get("bundleId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let app_lower = app.to_ascii_lowercase();
    let bundle_lower = bundle.to_ascii_lowercase();
    let blocked = bundle_lower.starts_with("com.futureos.")
        || bundle_lower.starts_with("cn.futureos.")
        || bundle_lower == "futureos"
        || bundle_lower == "futureos.exe"
        || bundle_lower.starts_with("future-computer-use-helper")
        || bundle_lower.starts_with("future-computer-")
        || app_lower == "futureos"
        || app_lower == "futureos.exe"
        || app_lower.starts_with("futureos computer use")
        || app_lower.starts_with("future-computer-use-helper")
        || app_lower.starts_with("future-computer-");
    if blocked {
        let name = if app.is_empty() { bundle } else { app };
        return Some(format!(
            "Computer Use will not control FutureOS itself ({name}). Bring the target application to the front first."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
    use crate::protocol::Permissions;
    use image::RgbaImage;

    #[test]
    fn scale_to_max_edge_preserves_dimensions_and_solid_color() {
        let source = RgbaImage::from_pixel(64, 32, image::Rgba([10, 200, 30, 255]));
        let downscaled = scale_to_max_edge(source.clone(), 16, false);
        assert_eq!(downscaled.dimensions(), (16, 8));
        assert!(downscaled
            .pixels()
            .all(|pixel| pixel.0 == [10, 200, 30, 255]));

        let upscaled = scale_to_max_edge(source, 128, true);
        assert_eq!(upscaled.dimensions(), (128, 64));
        assert!(upscaled.pixels().all(|pixel| pixel.0 == [10, 200, 30, 255]));
    }

    struct FakeBackend {
        width: u32,
        height: u32,
        color: [u8; 4],
        front: Value,
        clicks: Vec<(f64, f64, MouseButton, u32)>,
        typed: String,
        fail_front: bool,
        generation: u64,
        captures: usize,
        window_captures: usize,
        waits: Vec<u32>,
        ax_invoked: Vec<String>,
        ax_selected: Vec<String>,
        ax_values: Vec<(String, Value)>,
        ax_performed: Vec<(String, String)>,
        ax_selected_text: Vec<(String, String, String)>,
        ax_lines: Vec<String>,
        window_targets: Vec<(Option<String>, Option<String>)>,
        window_titles: Vec<(Option<String>, Option<String>)>,
        ax_tree_targets: Vec<(Option<String>, Option<String>)>,
        pasted: Vec<(String, Option<String>, Option<String>)>,
        pasted_formats: Vec<String>,
        key_events: Vec<(String, bool, Option<String>, Option<String>)>,
        mouse_moves: Vec<(f64, f64)>,
        mouse_toggles: Vec<(bool, MouseButton)>,
        shown: Vec<(Option<String>, Option<String>)>,
        launched: Vec<String>,
        listed_apps: Vec<Value>,
        listed_windows: Vec<Value>,
        directed_clicks: Vec<(Option<String>, Option<String>, f64, f64)>,
        directed_click_ok: bool,
        directed_drag_ok: bool,
        directed_scroll_ok: bool,
        directed_type_ok: bool,
        directed_key_ok: bool,
        directed_route: &'static str,
        session_locked: bool,
        elevated: Option<bool>,
        capture_available: Option<bool>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                width: 400,
                height: 200,
                color: [255, 0, 0, 255],
                front: json!({"app": "TextEdit", "bundleId": "com.apple.TextEdit", "pid": 7}),
                clicks: Vec::new(),
                typed: String::new(),
                fail_front: false,
                generation: 1,
                captures: 0,
                window_captures: 0,
                waits: Vec::new(),
                ax_invoked: Vec::new(),
                ax_selected: Vec::new(),
                ax_values: Vec::new(),
                ax_performed: Vec::new(),
                ax_selected_text: Vec::new(),
                ax_lines: vec![
                    "window \"Fake Window\"".into(),
                    "  [0] button \"OK\"".into(),
                ],
                window_targets: Vec::new(),
                window_titles: Vec::new(),
                ax_tree_targets: Vec::new(),
                pasted: Vec::new(),
                pasted_formats: Vec::new(),
                key_events: Vec::new(),
                mouse_moves: Vec::new(),
                mouse_toggles: Vec::new(),
                shown: Vec::new(),
                launched: Vec::new(),
                listed_apps: Vec::new(),
                listed_windows: Vec::new(),
                directed_clicks: Vec::new(),
                directed_click_ok: true,
                directed_drag_ok: false,
                directed_scroll_ok: false,
                directed_type_ok: false,
                directed_key_ok: false,
                directed_route: "background",
                session_locked: false,
                elevated: None,
                capture_available: None,
            }
        }
    }

    impl Backend for FakeBackend {
        fn platform(&self) -> &'static str {
            "fake"
        }

        fn status(&mut self) -> Result<StatusInfo, HelperError> {
            Ok(StatusInfo {
                permissions: Permissions {
                    screen_recording: true,
                    accessibility: true,
                    secure_input: false,
                },
                screen_width: self.width as i32,
                screen_height: self.height as i32,
            })
        }

        fn frontmost(&mut self) -> Result<Value, HelperError> {
            if self.fail_front {
                Err(HelperError::new("front_failed", "no foreground"))
            } else {
                Ok(self.front.clone())
            }
        }

        fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
            self.captures += 1;
            let image = RgbaImage::from_pixel(self.width, self.height, image::Rgba(self.color));
            Ok(CapturedFrame {
                image,
                bounds: ScreenBounds {
                    x: 0.0,
                    y: 0.0,
                    width: self.width as f64,
                    height: self.height as f64,
                },
            })
        }

        fn capture_window(&mut self, _app: &str) -> Result<CapturedFrame, HelperError> {
            self.window_captures += 1;
            let image = RgbaImage::from_pixel(120, 80, image::Rgba(self.color));
            Ok(CapturedFrame {
                image,
                bounds: ScreenBounds {
                    x: 10.0,
                    y: 20.0,
                    width: 120.0,
                    height: 80.0,
                },
            })
        }

        fn capture_window_target(
            &mut self,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Result<CapturedFrame, HelperError> {
            self.window_targets
                .push((app.map(str::to_string), window_id.map(str::to_string)));
            self.window_captures += 1;
            let image = RgbaImage::from_pixel(120, 80, image::Rgba(self.color));
            Ok(CapturedFrame {
                image,
                bounds: ScreenBounds {
                    x: 10.0,
                    y: 20.0,
                    width: 120.0,
                    height: 80.0,
                },
            })
        }

        fn window_title_for_target(
            &mut self,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Option<String> {
            self.window_titles
                .push((app.map(str::to_string), window_id.map(str::to_string)));
            if app.is_none() && window_id.is_none() {
                return None;
            }
            Some("Fake Target Window".to_string())
        }

        fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
            self.waits.push(timeout_ms);
            false
        }

        fn frame_generation(&self) -> Option<u64> {
            Some(self.generation)
        }

        fn click(
            &mut self,
            x: f64,
            y: f64,
            button: MouseButton,
            count: u32,
        ) -> Result<(), HelperError> {
            self.clicks.push((x, y, button, count));
            Ok(())
        }

        fn drag(&mut self, _x1: f64, _y1: f64, _x2: f64, _y2: f64) -> Result<(), HelperError> {
            Ok(())
        }

        fn scroll(
            &mut self,
            _point: Option<(f64, f64)>,
            _dy: i32,
            _dx: i32,
        ) -> Result<(), HelperError> {
            Ok(())
        }

        fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
            self.typed.push_str(text);
            Ok(())
        }

        fn key(&mut self, _combo: &str) -> Result<(), HelperError> {
            Ok(())
        }

        fn ax_available(&self) -> bool {
            true
        }

        fn ax_tree(
            &mut self,
            app: Option<&str>,
            _max_elements: usize,
            _max_depth: usize,
        ) -> Result<AxTree, HelperError> {
            let name = app.unwrap_or("Fake");
            Ok(AxTree {
                app: json!({"app": name, "bundleId": name.to_ascii_lowercase(), "pid": 7}),
                window_title: format!("{name} Window"),
                lines: self.ax_lines.clone(),
                element_count: self.ax_lines.len(),
                actionable_count: 1,
                truncated: false,
            })
        }

        fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
            self.ax_invoked.push(id.to_string());
            Ok(format!("button [{id}] with AXPress"))
        }

        fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
            self.ax_selected.push(id.to_string());
            Ok(format!("row [{id}]"))
        }

        fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
            self.ax_values.push((id.to_string(), value.clone()));
            Ok(format!("textfield [{id}]"))
        }

        fn ax_perform_action(
            &mut self,
            id: &str,
            action: &str,
            _argument: Option<&Value>,
        ) -> Result<String, HelperError> {
            self.ax_performed.push((id.to_string(), action.to_string()));
            Ok(format!("button [{id}]"))
        }

        fn ax_select_text(
            &mut self,
            id: &str,
            text: &str,
            _prefix: Option<&str>,
            _suffix: Option<&str>,
            selection_type: &str,
        ) -> Result<String, HelperError> {
            self.ax_selected_text.push((
                id.to_string(),
                text.to_string(),
                selection_type.to_string(),
            ));
            Ok(format!("textfield [{id}]"))
        }

        fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
            Ok(vec!["AXPress".into(), format!("AXShowMenu[{id}]")])
        }

        fn ax_tree_window(
            &mut self,
            app: Option<&str>,
            window_id: Option<&str>,
            max_elements: usize,
            max_depth: usize,
        ) -> Result<AxTree, HelperError> {
            self.ax_tree_targets
                .push((app.map(str::to_string), window_id.map(str::to_string)));
            self.ax_tree(app, max_elements, max_depth)
        }

        fn list_apps(&mut self) -> Result<Value, HelperError> {
            Ok(Value::Array(self.listed_apps.clone()))
        }

        fn list_windows(&mut self, app: Option<&str>) -> Result<Value, HelperError> {
            let windows = match app.map(str::trim).filter(|value| !value.is_empty()) {
                Some(selector) => {
                    let needle = selector.to_ascii_lowercase();
                    self.listed_windows
                        .iter()
                        .filter(|window| {
                            window["appName"]
                                .as_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&needle)
                        })
                        .cloned()
                        .collect()
                }
                None => self.listed_windows.clone(),
            };
            Ok(Value::Array(windows))
        }

        fn launch_app(&mut self, app: &str) -> Result<Value, HelperError> {
            self.launched.push(app.to_string());
            Ok(json!({
                "app": format!("{app}.exe"),
                "bundleId": format!("{app}.exe"),
                "pid": Value::Null,
            }))
        }

        fn show_window(
            &mut self,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Result<Value, HelperError> {
            self.shown
                .push((app.map(str::to_string), window_id.map(str::to_string)));
            Ok(json!({
                "shown": true,
                "restored": false,
                "windowId": window_id.unwrap_or("77"),
                "windowTitle": "Shown Window",
                "app": {"app": "Fake", "bundleId": "fake", "pid": 7},
            }))
        }

        fn paste_window(
            &mut self,
            text: &str,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Result<(), HelperError> {
            self.paste_window_format(text, app, window_id, "text")
        }

        fn paste_window_format(
            &mut self,
            text: &str,
            app: Option<&str>,
            window_id: Option<&str>,
            format: &str,
        ) -> Result<(), HelperError> {
            self.pasted.push((
                text.to_string(),
                app.map(str::to_string),
                window_id.map(str::to_string),
            ));
            self.pasted_formats.push(format.to_string());
            Ok(())
        }

        fn directed_input_route(&self) -> &'static str {
            self.directed_route
        }

        fn click_directed_window(
            &mut self,
            x: f64,
            y: f64,
            button: MouseButton,
            count: u32,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Result<bool, HelperError> {
            if self.directed_click_ok {
                self.clicks.push((x, y, button, count));
            }
            self.directed_clicks.push((
                app.map(str::to_string),
                window_id.map(str::to_string),
                x,
                y,
            ));
            Ok(self.directed_click_ok)
        }

        fn drag_directed_window(
            &mut self,
            _x1: f64,
            _y1: f64,
            _x2: f64,
            _y2: f64,
            _app: Option<&str>,
            _window_id: Option<&str>,
        ) -> Result<bool, HelperError> {
            Ok(self.directed_drag_ok)
        }

        fn scroll_directed_window(
            &mut self,
            _point: Option<(f64, f64)>,
            _dy: i32,
            _dx: i32,
            _app: Option<&str>,
            _window_id: Option<&str>,
        ) -> Result<bool, HelperError> {
            Ok(self.directed_scroll_ok)
        }

        fn type_directed_window(
            &mut self,
            _text: &str,
            _app: Option<&str>,
            _window_id: Option<&str>,
        ) -> Result<bool, HelperError> {
            Ok(self.directed_type_ok)
        }

        fn key_directed_window(
            &mut self,
            _combo: &str,
            _app: Option<&str>,
            _window_id: Option<&str>,
        ) -> Result<bool, HelperError> {
            Ok(self.directed_key_ok)
        }

        fn mouse_move(&mut self, x: f64, y: f64) -> Result<(), HelperError> {
            self.mouse_moves.push((x, y));
            Ok(())
        }

        fn toggle_mouse(&mut self, down: bool, button: MouseButton) -> Result<(), HelperError> {
            self.mouse_toggles.push((down, button));
            Ok(())
        }

        fn session_locked(&self) -> bool {
            self.session_locked
        }

        fn elevated(&self) -> Option<bool> {
            self.elevated
        }

        fn capture_available(&self) -> Option<bool> {
            self.capture_available
        }

        fn send_key_event_window(
            &mut self,
            key: &str,
            down: bool,
            app: Option<&str>,
            window_id: Option<&str>,
        ) -> Result<(), HelperError> {
            self.key_events.push((
                key.to_string(),
                down,
                app.map(str::to_string),
                window_id.map(str::to_string),
            ));
            Ok(())
        }
    }

    #[test]
    fn screenshot_scales_and_click_maps_back_to_screen_coordinates() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(shot["ok"], true);
        assert_eq!(shot["imageWidth"], 200);
        assert_eq!(shot["imageHeight"], 100);
        assert!(shot["image"].as_str().unwrap().starts_with("/9j/"));

        let click = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        assert_eq!(click["ok"], true);
        // 200x100 screenshot of 400x200 screen: center maps back to (200, 100).
        let (x, y, button, count) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
        assert_eq!(button, MouseButton::Left);
        assert_eq!(count, 1);
    }

    #[test]
    fn coordinates_require_a_screenshot_and_must_be_in_bounds() {
        let mut app = App::new(FakeBackend::new());
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["code"], "no_screenshot");

        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({"command": "click", "x": 999, "y": 10}));
        assert_eq!(out["code"], "coords_out_of_bounds");
    }

    #[test]
    fn zoom_replaces_the_coordinate_frame_with_zoomed_pixels() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let zoom = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 400
        }));
        assert_eq!(zoom["ok"], true);
        assert_eq!(zoom["imageWidth"], 400);
        assert_eq!(zoom["imageHeight"], 200);

        let _ = app.handle_request(&json!({"command": "click", "x": 200, "y": 100}));
        let (x, y, _, _) = app.backend.clicks[0];
        // Region (0..100, 0..50) of the 200x100 frame maps to (0..200, 0..100)
        // screen coordinates; the zoomed center is its center.
        assert_eq!((x, y), (100.0, 50.0));
    }

    #[test]
    fn consecutive_zooms_keep_addressing_the_unzoomed_screenshot() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let first = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 400
        }));
        assert_eq!(first["ok"], true);
        // The second region lies outside the first zoomed image but inside the
        // base screenshot, so it must still resolve against the base frame.
        let second = app.handle_request(&json!({
            "command": "zoom", "x": 100, "y": 50, "w": 100, "h": 50, "maxWidth": 400
        }));
        assert_eq!(second["ok"], true, "{second}");
        assert_eq!(second["imageWidth"], 400);
        assert_eq!(second["imageHeight"], 200);

        let click = app.handle_request(&json!({"command": "click", "x": 200, "y": 100}));
        assert_eq!(click["ok"], true, "{click}");
        let (x, y, _, _) = app.backend.clicks[0];
        assert_eq!((x, y), (300.0, 150.0));

        // A fresh screenshot replaces the base frame again.
        let fresh = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(fresh["ok"], true);
        let third = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 400
        }));
        assert_eq!(third["ok"], true, "{third}");
        let _ = app.handle_request(&json!({"command": "click", "x": 200, "y": 100}));
        let (x, y, _, _) = app.backend.clicks[1];
        assert_eq!((x, y), (100.0, 50.0));
    }

    #[test]
    fn futureos_and_helper_windows_are_blocked() {
        let mut app = App::new(FakeBackend::new());
        app.backend.front =
            json!({"app": "FutureOS", "bundleId": "com.futureos.desktop", "pid": 1});
        let out = app.handle_request(&json!({"command": "screenshot"}));
        assert_eq!(out["ok"], true);
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["ok"], false);
        assert_eq!(click["code"], "blocked_app");
        assert!(click["error"].as_str().unwrap().contains("FutureOS itself"));

        app.backend.front =
            json!({"app": "cn.futureos.mobile", "bundleId": "cn.futureos.mobile", "pid": 2});
        let click = app.handle_request(&json!({"command": "click", "x": 10, "y": 10}));
        assert_eq!(click["code"], "blocked_app");
    }

    #[test]
    fn status_and_unknown_commands_keep_protocol_shape() {
        let mut app = App::new(FakeBackend::new());
        let status = app.handle_request(&json!({"command": "status"}));
        assert_eq!(status["ok"], true);
        assert_eq!(status["protocol"], 1);
        assert_eq!(status["platform"], "fake");
        assert_eq!(status["permissions"]["screenRecording"], true);
        assert_eq!(status["screen"]["width"], 400);

        let unknown = app.handle_request(&json!({"command": "nope"}));
        assert_eq!(unknown["ok"], false);
        assert_eq!(unknown["code"], "unknown_command");

        let bad = app.handle_line("not json");
        assert_eq!(bad["code"], "bad_json");
    }

    #[test]
    fn tree_invoke_select_and_input_refresh_share_ax_protocol() {
        let mut app = App::new(FakeBackend::new());
        let tree = app.handle_request(&json!({"command": "tree"}));
        assert_eq!(tree["ok"], true, "{tree}");
        assert_eq!(tree["actionableCount"], 1);
        assert!(tree["text"].as_str().unwrap().contains("[0] button"));
        assert!(tree["text"]
            .as_str()
            .unwrap()
            .contains("Accessibility tree for Fake"));

        let invoked = app.handle_request(&json!({"command": "invoke", "id": "0"}));
        assert_eq!(invoked["ok"], true, "{invoked}");
        assert_eq!(app.backend.ax_invoked, vec!["0"]);
        assert!(invoked["text"]
            .as_str()
            .unwrap()
            .starts_with("Invoked button [0] with AXPress."));
        assert!(invoked["text"]
            .as_str()
            .unwrap()
            .contains("Accessibility tree"));

        let quiet = app.handle_request(&json!({
            "command": "invoke", "id": "0", "refreshTree": false
        }));
        assert_eq!(quiet["text"], "Invoked button [0] with AXPress.");

        let selected = app.handle_request(&json!({"command": "select", "id": "0"}));
        assert_eq!(selected["ok"], true, "{selected}");
        assert_eq!(app.backend.ax_selected, vec!["0"]);
        assert!(selected["text"]
            .as_str()
            .unwrap()
            .starts_with("Selected row [0]."));

        let typed = app.handle_request(&json!({
            "command": "type", "text": "hi", "refreshTree": true
        }));
        assert_eq!(typed["ok"], true, "{typed}");
        assert!(typed["text"]
            .as_str()
            .unwrap()
            .starts_with("Typed 2 characters."));
        assert!(typed["text"].as_str().unwrap().contains("[0] button"));

        let pressed = app.handle_request(&json!({
            "command": "key", "key": "return", "refreshTree": true
        }));
        assert_eq!(pressed["ok"], true, "{pressed}");
        assert!(pressed["text"]
            .as_str()
            .unwrap()
            .starts_with("Pressed return."));
        assert!(pressed["text"].as_str().unwrap().contains("[0] button"));
    }

    #[test]
    fn relative_pointer_coordinates_map_thousandths_across_latest_frame() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "click", "x": 999, "y": 999, "relative": true
        }));
        assert_eq!(out["ok"], true, "{out}");
        let (x, y, _, _) = app.backend.clicks[0];
        // 200x100 screenshot of a 400x200 screen: 999 maps to the last pixel (199,99).
        assert_eq!((x, y), (398.0, 198.0));

        let out = app.handle_request(&json!({
            "command": "click", "x": 500, "y": 500, "relative": true
        }));
        assert_eq!(out["ok"], true, "{out}");
        let (x, y, _, _) = app.backend.clicks[1];
        assert_eq!((x, y), (200.0, 100.0));

        let bad = app.handle_request(&json!({
            "command": "click", "x": 1000, "y": 1, "relative": true
        }));
        assert_eq!(bad["code"], "bad_request");
        let relative_scroll = app.handle_request(&json!({
            "command": "scroll", "dy": 1, "relative": true
        }));
        assert_eq!(relative_scroll["code"], "bad_request");
    }

    #[test]
    fn tree_show_diff_reports_only_changed_lines_with_current_ids() {
        let mut app = App::new(FakeBackend::new());
        let first = app.handle_request(&json!({"command": "tree", "showDiff": true}));
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["changed"], true);
        assert!(first["text"]
            .as_str()
            .unwrap()
            .contains("No comparable previous tree"));
        assert!(first["text"].as_str().unwrap().contains("[0] button"));

        let unchanged = app.handle_request(&json!({"command": "tree", "showDiff": true}));
        assert_eq!(unchanged["ok"], true, "{unchanged}");
        assert_eq!(unchanged["changed"], false);
        assert!(unchanged["text"]
            .as_str()
            .unwrap()
            .contains("No accessibility tree changes"));

        app.backend.ax_lines = vec![
            "window \"Fake Window\"".into(),
            "  [0] button \"OK\"".into(),
            "  [1] textfield \"Name\" = \"Ada\"".into(),
        ];
        let changed = app.handle_request(&json!({"command": "tree", "showDiff": true}));
        assert_eq!(changed["ok"], true, "{changed}");
        assert_eq!(changed["changed"], true);
        let text = changed["text"].as_str().unwrap();
        assert!(
            text.contains("Changes since the previous accessibility tree"),
            "{text}"
        );
        assert!(
            text.contains("+   [1] textfield \"Name\" = \"Ada\""),
            "{text}"
        );
        assert!(!text.lines().any(|line| line.starts_with("- ")), "{text}");
        assert!(!text.contains("button \"OK\""), "{text}");
    }

    #[test]
    fn element_commands_write_values_perform_actions_select_text_and_list_actions() {
        let mut app = App::new(FakeBackend::new());
        let set = app.handle_request(&json!({
            "command": "set_value", "id": "0", "value": "Ada"
        }));
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(app.backend.ax_values, vec![("0".to_string(), json!("Ada"))]);
        assert!(set["text"]
            .as_str()
            .unwrap()
            .starts_with("Set value of textfield [0]."));
        assert!(set["text"].as_str().unwrap().contains("[0] button"));

        let performed = app.handle_request(&json!({
            "command": "perform_action", "id": "0", "axAction": "AXShowMenu"
        }));
        assert_eq!(performed["ok"], true, "{performed}");
        assert_eq!(
            app.backend.ax_performed,
            vec![("0".to_string(), "AXShowMenu".to_string())]
        );
        assert!(performed["text"]
            .as_str()
            .unwrap()
            .starts_with("Performed AXShowMenu on button [0]."));

        let selected = app.handle_request(&json!({
            "command": "select_text",
            "id": "0",
            "text": "Ada",
            "prefix": "Name ",
            "selectionType": "cursor_after"
        }));
        assert_eq!(selected["ok"], true, "{selected}");
        assert_eq!(
            app.backend.ax_selected_text,
            vec![(
                "0".to_string(),
                "Ada".to_string(),
                "cursor_after".to_string()
            )]
        );

        let listed = app.handle_request(&json!({"command": "list_actions", "id": "0"}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["actions"], json!(["AXPress", "AXShowMenu[0]"]));
        assert!(listed["text"]
            .as_str()
            .unwrap()
            .contains("Actions for element [0]: AXPress, AXShowMenu[0]"));
    }

    #[test]
    fn batch_supports_invoke_select_and_final_ax_refresh() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "refreshTree": true,
            "actions": [
                {"command": "invoke", "id": "0"},
                {"command": "select", "id": "0"},
                {"command": "wait", "ms": 1}
            ]
        }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["actionsRun"], 3);
        assert_eq!(app.backend.ax_invoked, vec!["0"]);
        assert_eq!(app.backend.ax_selected, vec!["0"]);
        assert!(out["text"].as_str().unwrap().contains("ok (3 actions)."));
        assert!(out["text"].as_str().unwrap().contains("[0] button"));

        let bad = app.handle_request(&json!({
            "command": "batch",
            "actions": [{"command": "invoke"}]
        }));
        assert_eq!(bad["code"], "bad_request");
        assert!(bad["error"].as_str().unwrap().contains("requires an `id`"));
    }

    #[test]
    fn wait_is_bounded_and_shutdown_sets_flag() {
        let mut app = App::new(FakeBackend::new());
        let waited = app.handle_request(&json!({"command": "wait", "ms": 1}));
        assert_eq!(waited["ok"], true);
        assert_eq!(waited["waitedMs"], 1);
        let shutdown = app.handle_request(&json!({"command": "shutdown"}));
        assert_eq!(shutdown["ok"], true);
        assert!(app.exit_requested);
    }

    #[test]
    fn screenshot_waits_for_new_frame_and_reuses_cached_jpeg() {
        let mut app = App::new(FakeBackend::new());
        let first = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "waitForNewFrameMs": 50
        }));
        assert_eq!(first["ok"], true);
        assert_eq!(app.backend.waits, vec![50]);
        assert_eq!(app.backend.captures, 1);

        let second = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "waitForNewFrameMs": 50
        }));
        assert_eq!(second["ok"], true);
        assert_eq!(second["image"], first["image"]);
        assert_eq!(app.backend.waits, vec![50, 50]);
        // Same generation and size: returned from cache, no capture/encode.
        assert_eq!(app.backend.captures, 1);

        // Different maxWidth needs its own scaled capture and cache entry.
        let small = app.handle_request(&json!({"command": "screenshot", "maxWidth": 100}));
        assert_eq!(small["ok"], true);
        assert_eq!(small["imageWidth"], 100);
        assert_eq!(app.backend.captures, 2);

        let again = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(again["ok"], true);
        assert_eq!(again["image"], first["image"]);
        assert_eq!(app.backend.captures, 2);

        // A new desktop frame invalidates the cached bytes.
        app.backend.generation += 1;
        app.backend.color = [0, 255, 0, 255];
        let changed = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(changed["ok"], true);
        assert_ne!(changed["image"], first["image"]);
        assert_eq!(app.backend.captures, 3);
    }

    #[test]
    fn cached_screenshot_restores_full_frame_after_zoom() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let zoom = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 100, "h": 50, "maxWidth": 200
        }));
        assert_eq!(zoom["ok"], true);
        assert_eq!(zoom["imageWidth"], 200);

        let cached = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(cached["ok"], true);
        assert_eq!(cached["imageWidth"], 200);
        assert_eq!(cached["imageHeight"], 100);

        let _ = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        let (x, y, _, _) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
    }

    #[test]
    fn batch_runs_actions_in_order_against_one_frame() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 100, "y": 50},
                {"command": "type", "text": "hi"},
                {"command": "wait", "ms": 1},
                {"command": "key", "key": "pageup"}
            ]
        }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(out["actionsRun"], 4);
        assert_eq!(app.backend.clicks.len(), 1);
        let (x, y, button, count) = app.backend.clicks[0];
        assert_eq!((x, y), (200.0, 100.0));
        assert_eq!(button, MouseButton::Left);
        assert_eq!(count, 1);
        assert_eq!(app.backend.typed, "hi");
        // No screenshot is captured per sub-action.
        assert_eq!(app.backend.captures, 1);
    }

    #[test]
    fn batch_requires_frame_and_names_the_failing_step() {
        let mut app = App::new(FakeBackend::new());
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [{"command": "click", "x": 10, "y": 10}]
        }));
        assert_eq!(out["ok"], false);
        assert_eq!(out["code"], "no_screenshot");
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("Action=batch item 1"),
            "{out}"
        );

        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 10, "y": 10},
                {"command": "click", "x": 999, "y": 10}
            ]
        }));
        assert_eq!(out["ok"], false);
        assert_eq!(out["code"], "coords_out_of_bounds");
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("Action=batch item 2"),
            "{out}"
        );
    }

    #[test]
    fn batch_refuses_bad_shape_nested_capture_and_wait_overflow_before_running() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));

        for bad in [
            json!({"command": "batch"}),
            json!({"command": "batch", "actions": []}),
            json!({"command": "batch", "actions": ["click"]}),
        ] {
            let out = app.handle_request(&bad);
            assert_eq!(out["ok"], false, "{bad} -> {out}");
            assert_eq!(out["code"], "bad_request");
        }

        let too_many: Vec<Value> = (0..33)
            .map(|_| json!({"command": "click", "x": 10, "y": 10}))
            .collect();
        let out = app.handle_request(&json!({"command": "batch", "actions": too_many}));
        assert_eq!(out["code"], "bad_request");
        assert!(
            out["error"].as_str().unwrap().contains("at most 32"),
            "{out}"
        );

        for forbidden in ["screenshot", "zoom", "batch", "nope"] {
            let out = app.handle_request(&json!({
                "command": "batch",
                "actions": [
                    {"command": "click", "x": 10, "y": 10},
                    {"command": forbidden}
                ]
            }));
            assert_eq!(out["ok"], false, "{forbidden}");
            assert_eq!(out["code"], "bad_request");
            let error = out["error"].as_str().unwrap();
            assert!(error.contains("Action=batch item 2"), "{error}");
            assert!(error.contains("not allowed inside a batch"), "{error}");
        }
        // Validation is upfront: the valid first item must not have run.
        assert!(app.backend.clicks.is_empty());
        assert!(app.backend.typed.is_empty());

        let started = std::time::Instant::now();
        let out = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "wait", "ms": 9000},
                {"command": "wait", "ms": 9000}
            ]
        }));
        assert_eq!(out["code"], "bad_request");
        assert!(out["error"].as_str().unwrap().contains("15000"), "{out}");
        assert!(started.elapsed().as_millis() < 1000);
    }

    #[test]
    fn window_screenshot_and_zoom_reuse_window_source() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({
            "command": "screenshot",
            "app": "Calculator",
            "maxWidth": 60
        }));
        assert_eq!(shot["ok"], true, "{shot}");
        assert_eq!(app.backend.window_captures, 1);
        assert_eq!(app.backend.captures, 0);
        assert_eq!(shot["screenPoints"]["width"], 120);
        assert_eq!(shot["screenPoints"]["height"], 80);

        let zoom = app.handle_request(&json!({
            "command": "zoom",
            "x": 0,
            "y": 0,
            "w": 30,
            "h": 20,
            "maxWidth": 120
        }));
        assert_eq!(zoom["ok"], true, "{zoom}");
        assert_eq!(app.backend.window_captures, 2);
        assert_eq!(app.backend.captures, 0);

        let full = app.handle_request(&json!({"command": "screenshot", "maxWidth": 100}));
        assert_eq!(full["ok"], true, "{full}");
        assert_eq!(app.backend.captures, 1);
        assert_eq!(full["screenPoints"]["width"], 400);
    }

    #[test]
    fn window_id_screenshot_reports_pixel_and_window_fields_and_keeps_target() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({
            "command": "screenshot",
            "windowId": "555",
            "maxWidth": 120
        }));
        assert_eq!(shot["ok"], true, "{shot}");
        assert_eq!(
            app.backend.window_targets,
            vec![(None, Some("555".to_string()))]
        );
        assert_eq!(shot["windowId"], "555");
        assert_eq!(shot["windowTitle"], "Fake Target Window");
        assert_eq!(shot["pixelWidth"], 120);
        assert_eq!(shot["pixelHeight"], 80);
        assert_eq!(shot["screenPoints"]["width"], 120);
        assert_eq!(shot["screenPoints"]["height"], 80);

        let zoom = app.handle_request(&json!({
            "command": "zoom",
            "x": 0,
            "y": 0,
            "w": 60,
            "h": 40,
            "maxWidth": 120
        }));
        assert_eq!(zoom["ok"], true, "{zoom}");
        assert_eq!(zoom["windowId"], "555");
        assert_eq!(zoom["windowTitle"], "Fake Target Window");
        assert_eq!(zoom["pixelWidth"], 120);
        assert_eq!(zoom["pixelHeight"], 80);
        assert_eq!(
            app.backend.window_targets.last(),
            Some(&(None, Some("555".to_string())))
        );

        // A followApp screenshot keeps targeting the same window.
        let follow = app.handle_request(&json!({
            "command": "screenshot",
            "followApp": true,
            "maxWidth": 120
        }));
        assert_eq!(follow["ok"], true, "{follow}");
        assert_eq!(follow["windowId"], "555");
        assert_eq!(
            app.backend.window_targets.last(),
            Some(&(None, Some("555".to_string())))
        );
    }

    #[test]
    fn paste_and_key_event_route_to_window_and_fall_back_to_stored_window() {
        let mut app = App::new(FakeBackend::new());
        let tree = app.handle_request(&json!({"command": "tree", "windowId": "999"}));
        assert_eq!(tree["ok"], true, "{tree}");
        assert_eq!(
            app.backend.ax_tree_targets,
            vec![(None, Some("999".to_string()))]
        );

        // Neither request carries a windowId: the stored AX window is used.
        let paste = app.handle_request(&json!({"command": "paste", "text": "hello"}));
        assert_eq!(paste["ok"], true, "{paste}");
        assert_eq!(
            app.backend.pasted,
            vec![("hello".to_string(), None, Some("999".to_string()))]
        );
        let press = app.handle_request(&json!({
            "command": "send_key_event", "key": "ctrl+a", "down": true
        }));
        assert_eq!(press["ok"], true, "{press}");
        assert_eq!(
            app.backend.key_events,
            vec![("ctrl+a".to_string(), true, None, Some("999".to_string()))]
        );

        // Explicit windowId/app override the stored target.
        let explicit = app.handle_request(&json!({
            "command": "paste", "text": "world", "app": "Fake", "windowId": "1000"
        }));
        assert_eq!(explicit["ok"], true, "{explicit}");
        assert_eq!(
            app.backend.pasted.last(),
            Some(&(
                "world".to_string(),
                Some("Fake".to_string()),
                Some("1000".to_string())
            ))
        );
        let release = app.handle_request(&json!({
            "command": "send_key_event", "key": "a", "down": false, "windowId": "1001"
        }));
        assert_eq!(release["ok"], true, "{release}");
        assert_eq!(
            app.backend.key_events.last(),
            Some(&(
                "a".to_string(),
                false,
                Some("Fake".to_string()),
                Some("1001".to_string())
            ))
        );
    }

    #[test]
    fn show_activate_launch_and_catalog_commands_keep_protocol_shape() {
        let mut app = App::new(FakeBackend::new());
        app.backend.listed_apps = vec![json!({"id": "fake.exe", "displayName": "Fake"})];
        app.backend.listed_windows = vec![
            json!({"windowId": "1", "appName": "fake.exe", "title": "Fake Window"}),
            json!({"windowId": "2", "appName": "other.exe", "title": "Other"}),
        ];

        let listed = app.handle_request(&json!({"command": "list_apps"}));
        assert_eq!(listed["ok"], true, "{listed}");
        assert_eq!(listed["apps"].as_array().unwrap().len(), 1);
        let found = app.handle_request(&json!({"command": "find_apps", "query": "fake"}));
        assert_eq!(found["ok"], true, "{found}");
        assert_eq!(found["apps"][0]["id"], "fake.exe");

        let windows = app.handle_request(&json!({"command": "list_windows"}));
        assert_eq!(windows["ok"], true, "{windows}");
        assert_eq!(windows["windows"].as_array().unwrap().len(), 2);
        let filtered = app.handle_request(&json!({"command": "list_windows", "app": "fake"}));
        assert_eq!(filtered["windows"].as_array().unwrap().len(), 1);

        let activated = app.handle_request(&json!({"command": "activate", "app": "Fake"}));
        assert_eq!(activated["ok"], true, "{activated}");
        assert_eq!(activated["activated"], true);
        assert_eq!(activated["app"]["app"], "TextEdit");

        let launched = app.handle_request(&json!({"command": "launch_app", "app": "Fake"}));
        assert_eq!(launched["ok"], true, "{launched}");
        assert_eq!(app.backend.launched, vec!["Fake"]);
        assert_eq!(launched["app"]["app"], "Fake.exe");

        let missing = app.handle_request(&json!({"command": "activate"}));
        assert_eq!(missing["code"], "bad_request");
        let missing = app.handle_request(&json!({"command": "launch_app"}));
        assert_eq!(missing["code"], "bad_request");

        let shown = app.handle_request(&json!({
            "command": "show", "app": "Fake", "windowId": "77"
        }));
        assert_eq!(shown["ok"], true, "{shown}");
        assert_eq!(shown["shown"], true);
        assert_eq!(shown["windowId"], "77");
        assert_eq!(shown["windowTitle"], "Shown Window");
        assert_eq!(shown["app"]["app"], "Fake");
        assert_eq!(
            app.backend.shown,
            vec![(Some("Fake".to_string()), Some("77".to_string()))]
        );
    }

    #[test]
    fn mouse_move_and_toggle_mouse_validate_button_and_use_latest_frame() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let moved = app.handle_request(&json!({"command": "mouse_move", "x": 100, "y": 50}));
        assert_eq!(moved["ok"], true, "{moved}");
        assert_eq!(moved["hoverRoute"], "system-pointer");
        assert_eq!(moved["systemPointerMoved"], true);
        assert_eq!(app.backend.mouse_moves, vec![(200.0, 100.0)]);

        let right_down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "right", "x": 0, "y": 0
        }));
        assert_eq!(right_down["ok"], true, "{right_down}");
        assert_eq!(app.backend.mouse_moves.last(), Some(&(0.0, 0.0)));
        assert_eq!(app.backend.mouse_toggles, vec![(true, MouseButton::Right)]);

        let left_up = app.handle_request(&json!({
            "command": "toggle_mouse", "down": false, "button": "left"
        }));
        assert_eq!(left_up["ok"], true, "{left_up}");
        assert_eq!(
            app.backend.mouse_toggles.last(),
            Some(&(false, MouseButton::Left))
        );

        let bad = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "side"
        }));
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["code"], "bad_request");
        assert!(bad["error"]
            .as_str()
            .unwrap()
            .contains("left, right or middle"));

        let middle_down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "middle"
        }));
        assert_eq!(middle_down["ok"], true, "{middle_down}");
        assert_eq!(
            app.backend.mouse_toggles.last(),
            Some(&(true, MouseButton::Middle))
        );

        let middle_click = app.handle_request(&json!({
            "command": "click", "x": 10, "y": 20, "button": "middle"
        }));
        assert_eq!(middle_click["ok"], true, "{middle_click}");
        assert_eq!(
            app.backend.clicks.last().map(|click| click.2),
            Some(MouseButton::Middle)
        );

        let invalid_click = app.handle_request(&json!({
            "command": "click", "x": 10, "y": 20, "button": "back"
        }));
        assert_eq!(invalid_click["code"], "bad_request");

        let without_frame = App::new(FakeBackend::new())
            .handle_request(&json!({"command": "mouse_move", "x": 1, "y": 1}));
        assert_eq!(without_frame["code"], "no_screenshot");
    }

    #[test]
    fn batch_inherits_window_id_and_app_for_every_step() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let out = app.handle_request(&json!({
            "command": "batch",
            "app": "Fake",
            "windowId": "555",
            "actions": [
                {"command": "click", "x": 100, "y": 50},
                {"command": "click", "x": 0, "y": 0, "windowId": "556"}
            ]
        }));
        assert_eq!(out["ok"], true, "{out}");
        assert_eq!(
            app.backend.directed_clicks,
            vec![
                (
                    Some("Fake".to_string()),
                    Some("555".to_string()),
                    200.0,
                    100.0
                ),
                (Some("Fake".to_string()), Some("556".to_string()), 0.0, 0.0),
            ]
        );
    }

    #[test]
    fn state_and_capabilities_report_catalogs_pointer_keyboard_and_window_targeting() {
        let mut app = App::new(FakeBackend::new());
        app.backend.listed_apps = vec![json!({"id": "fake.exe"})];
        app.backend.listed_windows = vec![json!({"windowId": "1", "title": "Fake Window"})];
        let state = app.handle_request(&json!({"command": "state"}));
        assert_eq!(state["ok"], true, "{state}");
        assert_eq!(state["apps"][0]["id"], "fake.exe");
        assert_eq!(state["windows"][0]["windowId"], "1");
        assert_eq!(state["frontmost"]["app"], "TextEdit");
        assert_eq!(state["sessionLocked"], false);

        let caps = app.handle_request(&json!({"command": "capabilities"}));
        assert_eq!(caps["ok"], true, "{caps}");
        assert_eq!(caps["platform"], "fake");
        assert_eq!(caps["systemInput"], true);
        assert_eq!(caps["systemPointer"], true);
        assert_eq!(caps["windowTargeting"], true);
        assert_eq!(caps["keyboard"], json!(["app"]));
        assert_eq!(caps["coordinateSpace"], "screenshot-pixels");
        let methods = caps["methods"].as_array().unwrap();
        for expected in [
            "getCapabilities",
            "getState",
            "getActionSchema",
            "getApp",
            "listApps",
            "findApps",
            "listWindows",
            "activate",
            "launchApp",
            "show",
            "paste",
            "mouseMove",
            "toggleMouse",
            "sendKeyEvent",
        ] {
            assert!(
                methods
                    .iter()
                    .any(|method| method.as_str() == Some(expected)),
                "methods missing {expected}: {methods:?}"
            );
        }

        // A locked desktop must be reported by both state and capabilities
        // (hard-coding false leaves agents sending input into a lock screen).
        app.backend.session_locked = true;
        app.backend.elevated = Some(true);
        app.backend.capture_available = Some(false);
        let locked_state = app.handle_request(&json!({"command": "state"}));
        assert_eq!(locked_state["sessionLocked"], true, "{locked_state}");
        assert_eq!(locked_state["elevated"], true, "{locked_state}");
        assert_eq!(locked_state["captureAvailable"], false, "{locked_state}");
        let locked_caps = app.handle_request(&json!({"command": "capabilities"}));
        assert_eq!(locked_caps["sessionLocked"], true, "{locked_caps}");
        assert_eq!(locked_caps["elevated"], true, "{locked_caps}");
        assert_eq!(locked_caps["captureAvailable"], false, "{locked_caps}");
    }

    #[test]
    fn paste_validates_format_and_forwards_html_to_the_backend() {
        let mut app = App::new(FakeBackend::new());
        let html = app.handle_request(&json!({
            "command": "paste", "text": "<b>hi</b>", "format": "html", "windowId": "42"
        }));
        assert_eq!(html["ok"], true, "{html}");
        assert_eq!(
            app.backend.pasted.last(),
            Some(&("<b>hi</b>".to_string(), None, Some("42".to_string())))
        );
        assert_eq!(app.backend.pasted_formats, vec!["html"]);

        let plain = app.handle_request(&json!({"command": "paste", "text": "hi"}));
        assert_eq!(plain["ok"], true, "{plain}");
        assert_eq!(
            app.backend.pasted_formats.last().map(String::as_str),
            Some("text")
        );

        let bad = app.handle_request(&json!({"command": "paste", "text": "hi", "format": "rtf"}));
        assert_eq!(bad["ok"], false, "{bad}");
        assert_eq!(bad["code"], "bad_request", "{bad}");
        assert_eq!(
            app.backend.pasted.len(),
            2,
            "invalid format must not dispatch a paste"
        );
    }

    #[test]
    fn screenshot_defaults_to_2048_and_returns_a_persisted_jpeg_file() {
        let mut app = App::new(FakeBackend::new());
        app.backend.width = 3000;
        app.backend.height = 1000;
        let shot = app.handle_request(&json!({"command": "screenshot"}));
        assert_eq!(shot["ok"], true, "{shot}");
        assert_eq!(shot["width"], 2048, "{shot}");
        assert_eq!(shot["height"], 683, "{shot}");
        assert_eq!(shot["imageWidth"], 2048, "{shot}");
        assert!(shot["text"].as_str().unwrap().contains("Saved image: "));
        let path = shot["path"].as_str().expect("screenshot path");
        let bytes = std::fs::read(path).expect("saved screenshot exists");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(shot["image"].as_str().unwrap())
            .unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(bytes, decoded);
    }

    #[test]
    fn screenshot_persist_opt_out_skips_file_and_path_while_explicit_true_persists() {
        let mut app = App::new(FakeBackend::new());
        let skipped = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "persist": false
        }));
        assert_eq!(skipped["ok"], true, "{skipped}");
        assert!(skipped.get("path").is_none(), "{skipped}");
        assert!(
            !skipped["text"].as_str().unwrap().contains("Saved image:"),
            "{skipped}"
        );
        assert!(skipped["image"].as_str().unwrap().starts_with("/9j/"));

        // Zoom follows the same opt-out; explicit true keeps default behavior.
        let zoom = app.handle_request(&json!({
            "command": "zoom",
            "x": 0, "y": 0, "w": 50, "h": 50, "maxWidth": 100,
            "persist": false
        }));
        assert_eq!(zoom["ok"], true, "{zoom}");
        assert!(zoom.get("path").is_none(), "{zoom}");
        assert!(!zoom["text"].as_str().unwrap().contains("Saved image:"));

        let persisted = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "persist": true
        }));
        assert_eq!(persisted["ok"], true, "{persisted}");
        let path = persisted["path"].as_str().expect("explicit persist path");
        let bytes = std::fs::read(path).expect("saved screenshot exists");
        let _ = std::fs::remove_file(path);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(persisted["image"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, decoded);
        assert!(persisted["text"]
            .as_str()
            .unwrap()
            .contains("Saved image: "));

        // A cached frame still honors persist: false on the cache-hit path.
        let cached_skip = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "persist": false
        }));
        assert_eq!(cached_skip["ok"], true, "{cached_skip}");
        assert!(cached_skip.get("path").is_none(), "{cached_skip}");

        let cached_save = app.handle_request(&json!({
            "command": "screenshot", "maxWidth": 200, "persist": true
        }));
        let cached_path = cached_save["path"].as_str().expect("cached save path");
        let _ = std::fs::remove_file(cached_path);
    }

    #[test]
    fn directed_input_route_hook_labels_directed_receipts_without_duplicating_input() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        app.backend.directed_route = "system";
        app.backend.directed_drag_ok = true;
        app.backend.directed_scroll_ok = true;
        app.backend.directed_type_ok = true;
        app.backend.directed_key_ok = true;

        let click = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        assert_eq!(click["ok"], true, "{click}");
        assert_eq!(click["dispatched"], true, "{click}");
        assert_eq!(click["route"], "system", "{click}");
        // The directed call succeeded: the system fallback must not run again.
        assert_eq!(app.backend.clicks.len(), 1);

        let drag = app.handle_request(&json!({
            "command": "drag", "x1": 1, "y1": 2, "x2": 3, "y2": 4
        }));
        assert_eq!(drag["ok"], true, "{drag}");
        assert_eq!(drag["route"], "system", "{drag}");

        let scroll = app.handle_request(&json!({
            "command": "scroll", "x": 10, "y": 10, "dy": -3
        }));
        assert_eq!(scroll["ok"], true, "{scroll}");
        assert_eq!(scroll["route"], "system", "{scroll}");

        let typed = app.handle_request(&json!({"command": "type", "text": "hi"}));
        assert_eq!(typed["ok"], true, "{typed}");
        assert_eq!(typed["route"], "system", "{typed}");
        assert!(
            app.backend.typed.is_empty(),
            "system fallback must not type"
        );

        let keyed = app.handle_request(&json!({"command": "key", "key": "return"}));
        assert_eq!(keyed["ok"], true, "{keyed}");
        assert_eq!(keyed["route"], "system", "{keyed}");

        // The default hook keeps the previous background label.
        let mut default_app = App::new(FakeBackend::new());
        let _ = default_app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let background = default_app.handle_request(&json!({
            "command": "click", "x": 100, "y": 50
        }));
        assert_eq!(background["route"], "background", "{background}");
    }

    #[test]
    fn window_frame_survives_a_later_global_screenshot_for_scoped_clicks() {
        let mut app = App::new(FakeBackend::new());
        let window = app.handle_request(&json!({
            "command": "screenshot", "windowId": "42"
        }));
        assert_eq!(window["ok"], true, "{window}");
        assert_eq!(window["imageWidth"], 120, "{window}");
        let global = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(global["ok"], true, "{global}");
        assert_eq!(global["imageWidth"], 200, "{global}");

        let click = app.handle_request(&json!({
            "command": "click", "windowId": "42", "x": 60, "y": 40
        }));
        assert_eq!(click["ok"], true, "{click}");
        assert_eq!(click["route"], "background", "{click}");
        assert_eq!(
            app.backend.directed_clicks.last(),
            Some(&(None, Some("42".to_string()), 70.0, 60.0))
        );
        let global_click = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        assert_eq!(global_click["ok"], true, "{global_click}");
        assert_eq!(
            app.backend.clicks.last(),
            Some(&(200.0, 100.0, MouseButton::Left, 1))
        );
    }

    #[test]
    fn directed_click_falls_back_to_system_input_and_reports_the_route() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        app.backend.directed_click_ok = false;
        let click = app.handle_request(&json!({
            "command": "click", "x": 100, "y": 50, "app": "Fake", "input": "auto"
        }));
        assert_eq!(click["ok"], true, "{click}");
        assert_eq!(click["route"], "system", "{click}");
        assert_eq!(click["dispatched"], true, "{click}");
        assert_eq!(click["foregroundChanged"], false, "{click}");
        assert_eq!(app.backend.directed_clicks.len(), 1);
        assert_eq!(
            app.backend.clicks,
            vec![(200.0, 100.0, MouseButton::Left, 1)]
        );
    }

    #[test]
    fn modifiers_click_holds_and_releases_each_modifier_around_the_gesture() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let click = app.handle_request(&json!({
            "command": "click", "x": 100, "y": 50, "modifiers": ["ctrl", "shift"]
        }));
        assert_eq!(click["ok"], true, "{click}");
        assert_eq!(click["route"], "system", "{click}");
        assert_eq!(app.backend.clicks.len(), 1);
        let events: Vec<(&str, bool)> = app
            .backend
            .key_events
            .iter()
            .map(|(key, down, _, _)| (key.as_str(), *down))
            .collect();
        assert_eq!(
            events,
            vec![
                ("ctrl", true),
                ("shift", true),
                ("shift", false),
                ("ctrl", false)
            ]
        );
    }

    #[test]
    fn held_mouse_and_keys_are_reported_until_released() {
        let mut app = App::new(FakeBackend::new());
        let down =
            app.handle_request(&json!({"command": "toggle_mouse", "down": true, "button": "left"}));
        assert_eq!(down["dispatched"], true, "{down}");
        assert_eq!(down["heldInput"]["mouse"], json!(["left"]), "{down}");
        assert!(down["text"]
            .as_str()
            .unwrap()
            .contains("Held input still DOWN"));

        let key_down =
            app.handle_request(&json!({"command": "send_key_event", "key": "shift", "down": true}));
        assert_eq!(key_down["foregroundChanged"], Value::Null, "{key_down}");
        assert_eq!(
            key_down["heldInput"]["mouse"],
            json!(["left"]),
            "{key_down}"
        );
        assert_eq!(
            key_down["heldInput"]["keys"],
            json!(["shift"]),
            "{key_down}"
        );
        assert!(key_down["text"].as_str().unwrap().contains("key(s): shift"));

        let key_up = app
            .handle_request(&json!({"command": "send_key_event", "key": "shift", "down": false}));
        assert_eq!(key_up["heldInput"]["mouse"], json!(["left"]), "{key_up}");
        assert_eq!(key_up["heldInput"]["keys"], json!([]), "{key_up}");
        assert!(key_up["text"]
            .as_str()
            .unwrap()
            .contains("mouse button(s): left"));

        let up = app
            .handle_request(&json!({"command": "toggle_mouse", "down": false, "button": "left"}));
        assert!(up.get("heldInput").is_none(), "{up}");
        assert!(!up["text"]
            .as_str()
            .unwrap()
            .contains("Held input still DOWN"));
        assert_eq!(app.backend.mouse_toggles.len(), 2);
        assert_eq!(app.backend.key_events.len(), 2);
    }

    #[test]
    fn request_ids_cache_receipts_and_do_not_replay_actions() {
        let mut app = App::new(FakeBackend::new());
        let _ = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let request = json!({
            "command": "click", "x": 100, "y": 50, "requestId": "req-1"
        });
        let first = app.handle_request(&request);
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["requestId"], "req-1");
        assert_eq!(app.backend.clicks.len(), 1);

        // Re-sending the same requestId returns the cached receipt instead of
        // executing the click a second time.
        let replay = app.handle_request(&request);
        assert_eq!(replay["dispatched"], true, "{replay}");
        assert_eq!(replay["requestId"], "req-1");
        assert_eq!(app.backend.clicks.len(), 1);

        let receipt = app.handle_request(&json!({
            "command": "receipt", "requestId": "req-1"
        }));
        assert_eq!(receipt["ok"], true, "{receipt}");
        assert_eq!(receipt["requestId"], "req-1");
        assert_eq!(receipt["dispatched"], true);
        assert_eq!(app.backend.clicks.len(), 1);

        let missing = app.handle_request(&json!({
            "command": "receipt", "requestId": "unknown"
        }));
        assert_eq!(missing["ok"], false, "{missing}");
        assert_eq!(missing["code"], "not_found");

        // Errors are echoed and cached under their requestId too.
        let error = app.handle_request(&json!({
            "command": "click", "x": 999, "y": 10, "requestId": "req-err"
        }));
        assert_eq!(error["ok"], false, "{error}");
        assert_eq!(error["code"], "coords_out_of_bounds");
        assert_eq!(error["requestId"], "req-err");
        let error_receipt = app.handle_request(&json!({
            "command": "receipt", "requestId": "req-err"
        }));
        assert_eq!(error_receipt["code"], "coords_out_of_bounds");
        assert_eq!(error_receipt["requestId"], "req-err");
        assert_eq!(app.backend.clicks.len(), 1);

        // The receipt cache is bounded: the oldest of 40 entries is evicted.
        for index in 0..40 {
            let response = app.handle_request(&json!({
                "command": "status", "requestId": format!("status-{index}")
            }));
            assert_eq!(response["ok"], true, "{response}");
        }
        let evicted = app.handle_request(&json!({
            "command": "receipt", "requestId": "status-0"
        }));
        assert_eq!(evicted["code"], "not_found");
        let kept = app.handle_request(&json!({
            "command": "receipt", "requestId": "status-39"
        }));
        assert_eq!(kept["ok"], true, "{kept}");
    }

    #[test]
    fn screenshot_frame_ids_are_monotonic_and_guarded_actions_reject_stale_frames() {
        let mut app = App::new(FakeBackend::new());
        let first = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(first["ok"], true, "{first}");
        let first_id = first["frameId"].as_u64().expect("frameId");
        assert!(first_id >= 1, "{first}");
        assert!(first["text"]
            .as_str()
            .unwrap()
            .contains(&format!("frameId: {first_id}")));

        // Same cached desktop frame keeps the same id.
        let cached = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        assert_eq!(cached["frameId"].as_u64(), Some(first_id));

        app.backend.generation += 1;
        let second = app.handle_request(&json!({"command": "screenshot", "maxWidth": 200}));
        let second_id = second["frameId"].as_u64().expect("frameId");
        assert!(second_id > first_id, "{first_id} -> {second_id}");

        let stale = app.handle_request(&json!({
            "command": "click", "x": 100, "y": 50, "expectedFrameId": first_id
        }));
        assert_eq!(stale["ok"], false, "{stale}");
        assert_eq!(stale["code"], "stale_target");
        assert!(app.backend.clicks.is_empty());

        let fresh = app.handle_request(&json!({
            "command": "click", "x": 100, "y": 50, "expectedFrameId": second_id
        }));
        assert_eq!(fresh["ok"], true, "{fresh}");
        assert_eq!(app.backend.clicks.len(), 1);
        let unguarded = app.handle_request(&json!({"command": "click", "x": 100, "y": 50}));
        assert_eq!(unguarded["ok"], true, "{unguarded}");
        assert_eq!(app.backend.clicks.len(), 2);
    }

    #[test]
    fn tree_revisions_guard_actions_and_diffs_are_per_target() {
        let mut app = App::new(FakeBackend::new());
        let alpha = app.handle_request(&json!({
            "command": "tree", "app": "Alpha", "showDiff": true
        }));
        assert_eq!(alpha["ok"], true, "{alpha}");
        let alpha_rev = alpha["treeRevision"].as_u64().expect("treeRevision");
        assert!(alpha["text"]
            .as_str()
            .unwrap()
            .contains("No comparable previous tree"));
        assert!(alpha["text"]
            .as_str()
            .unwrap()
            .contains(&format!("treeRevision: {alpha_rev}")));

        let beta = app.handle_request(&json!({
            "command": "tree", "app": "Beta", "showDiff": true
        }));
        assert_eq!(beta["ok"], true, "{beta}");
        let beta_rev = beta["treeRevision"].as_u64().expect("treeRevision");
        assert!(beta_rev > alpha_rev, "{alpha_rev} -> {beta_rev}");
        assert!(beta["text"]
            .as_str()
            .unwrap()
            .contains("No comparable previous tree"));

        // Returning to Alpha diffs against Alpha's snapshot, not Beta's.
        let alpha_again = app.handle_request(&json!({
            "command": "tree", "app": "Alpha", "showDiff": true
        }));
        assert_eq!(alpha_again["ok"], true, "{alpha_again}");
        assert_eq!(alpha_again["changed"], false, "{alpha_again}");
        assert_eq!(
            alpha_again["previousTreeRevision"].as_u64(),
            Some(alpha_rev)
        );
        let alpha_rev_3 = alpha_again["treeRevision"].as_u64().expect("treeRevision");
        assert!(alpha_rev_3 > beta_rev);

        let stale = app.handle_request(&json!({
            "command": "invoke", "id": "0", "app": "Alpha", "expectedTreeRevision": alpha_rev
        }));
        assert_eq!(stale["ok"], false, "{stale}");
        assert_eq!(stale["code"], "stale_target");
        assert!(app.backend.ax_invoked.is_empty());

        let fresh = app.handle_request(&json!({
            "command": "invoke", "id": "0", "app": "Alpha", "expectedTreeRevision": alpha_rev_3
        }));
        assert_eq!(fresh["ok"], true, "{fresh}");
        assert_eq!(app.backend.ax_invoked, vec!["0"]);
        let refreshed_rev = fresh["treeRevision"].as_u64().expect("treeRevision");
        assert!(refreshed_rev > alpha_rev_3);

        let stale_again = app.handle_request(&json!({
            "command": "invoke", "id": "0", "app": "Alpha", "expectedTreeRevision": alpha_rev_3
        }));
        assert_eq!(stale_again["code"], "stale_target");
        let unguarded = app.handle_request(&json!({"command": "invoke", "id": "0"}));
        assert_eq!(unguarded["ok"], true, "{unguarded}");
    }

    #[test]
    fn capabilities_and_status_negotiate_epoch_features_and_echo_request_context() {
        let mut app = App::new(FakeBackend::new());
        let status = app.handle_request(&json!({"command": "status"}));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["protocol"], 1, "{status}");
        assert_eq!(status["protocolVersion"], 2, "{status}");
        let epoch = status["helperEpoch"].as_str().expect("helperEpoch");
        assert!(!epoch.is_empty());
        assert_eq!(status["degradation"], Value::Null, "{status}");
        assert_eq!(status["lastRequestMs"], Value::Null, "{status}");
        assert_eq!(status["backend"], "fake", "{status}");
        let features = status["features"].as_array().expect("features array");
        for expected in [
            "protocol_v2",
            "session_scope",
            "deadline",
            "receipts",
            "image_handle",
        ] {
            assert!(
                features.iter().any(|value| value == expected),
                "missing feature {expected}: {status}"
            );
        }

        let capabilities = app.handle_request(&json!({"command": "capabilities"}));
        assert_eq!(capabilities["ok"], true, "{capabilities}");
        assert_eq!(capabilities["helperEpoch"], status["helperEpoch"]);
        assert_eq!(capabilities["degradation"], Value::Null);
        let methods = capabilities["methods"].as_array().unwrap();
        for expected in ["image", "verify", "fillForm", "releaseHeld"] {
            assert!(
                methods.iter().any(|value| value == expected),
                "missing method {expected}: {capabilities}"
            );
        }

        let second_status = app.handle_request(&json!({"command": "status"}));
        assert!(
            second_status["lastRequestMs"].is_u64(),
            "status should report the previous request duration: {second_status}"
        );

        let echo = app.handle_request(&json!({
            "command": "screenshot",
            "sessionId": "s-echo",
            "helperEpoch": epoch,
            "deadlineMs": 5000,
            "includeImage": false,
            "persist": false,
            "target": {"app": "TextEdit", "windowId": 42, "display": 0}
        }));
        assert_eq!(echo["ok"], true, "{echo}");
        assert_eq!(echo["helperEpoch"], epoch);
        assert_eq!(echo["sessionId"], "s-echo");
        assert_eq!(echo["target"]["windowId"], 42);
        assert_eq!(echo["deadlineMs"], 5000);
        assert_eq!(echo["includeImage"], false);
        assert_eq!(
            app.backend.window_targets.last(),
            Some(&(Some("TextEdit".to_string()), Some("42".to_string()))),
            "target fields must normalize into the legacy targeting path"
        );
    }

    #[test]
    fn stale_epoch_invalidates_frame_tree_and_image_references() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({"command": "screenshot", "persist": false}));
        let image_id = shot["imageId"].as_str().unwrap().to_string();
        let frame_id = shot["frameId"].as_u64().unwrap();
        let tree = app.handle_request(&json!({"command": "tree", "app": "Alpha"}));
        let revision = tree["treeRevision"].as_u64().unwrap();
        let epoch = tree["helperEpoch"].as_str().unwrap().to_string();

        let stale = app.handle_request(&json!({
            "command": "click", "x": 5, "y": 5, "helperEpoch": "epoch-old"
        }));
        assert_eq!(stale["ok"], false, "{stale}");
        assert_eq!(stale["code"], "stale_epoch", "{stale}");
        assert_eq!(stale["invalidated"], true, "{stale}");
        assert_eq!(stale["helperEpoch"], epoch);
        assert!(app.backend.clicks.is_empty());

        let no_frame = app.handle_request(&json!({
            "command": "click", "x": 5, "y": 5, "helperEpoch": epoch,
            "expectedFrameId": frame_id
        }));
        assert_eq!(no_frame["ok"], false, "{no_frame}");
        assert_eq!(no_frame["code"], "stale_target", "{no_frame}");
        let stale_tree = app.handle_request(&json!({
            "command": "invoke", "id": "0", "app": "Alpha",
            "helperEpoch": epoch, "expectedTreeRevision": revision
        }));
        assert_eq!(stale_tree["code"], "stale_target", "{stale_tree}");
        let missing_image = app.handle_request(&json!({
            "command": "image", "imageId": image_id
        }));
        assert_eq!(missing_image["ok"], false, "{missing_image}");
        assert_eq!(missing_image["code"], "image_not_found", "{missing_image}");

        // A stale epoch still lets status/capabilities negotiate the new epoch.
        let status = app.handle_request(&json!({"command": "status", "helperEpoch": "epoch-old"}));
        assert_eq!(status["ok"], true, "{status}");
        assert_eq!(status["helperEpoch"], epoch);
    }

    #[test]
    fn sessions_partition_frames_trees_receipts_images_and_held_input() {
        let mut app = App::new(FakeBackend::new());
        let s1_shot = app.handle_request(&json!({
            "command": "screenshot", "sessionId": "s1", "persist": false
        }));
        let s1_frame = s1_shot["frameId"].as_u64().unwrap();
        let s1_image = s1_shot["imageId"].as_str().unwrap().to_string();
        let s2_shot = app.handle_request(&json!({
            "command": "screenshot", "sessionId": "s2", "persist": false
        }));
        let s2_frame = s2_shot["frameId"].as_u64().unwrap();
        assert!(s2_frame > s1_frame);

        // Each session keeps its own current frame even though frame ids are global.
        let s1_click = app.handle_request(&json!({
            "command": "click", "x": 5, "y": 5, "sessionId": "s1",
            "expectedFrameId": s1_frame, "requestId": "s1-click"
        }));
        assert_eq!(s1_click["ok"], true, "{s1_click}");
        let s2_click = app.handle_request(&json!({
            "command": "click", "x": 6, "y": 6, "sessionId": "s2",
            "expectedFrameId": s2_frame
        }));
        assert_eq!(s2_click["ok"], true, "{s2_click}");

        // Receipts are session scoped.
        let in_s1 = app.handle_request(&json!({
            "command": "receipt", "requestId": "s1-click", "sessionId": "s1"
        }));
        assert_eq!(in_s1["ok"], true, "{in_s1}");
        let in_s2 = app.handle_request(&json!({
            "command": "receipt", "requestId": "s1-click", "sessionId": "s2"
        }));
        assert_eq!(in_s2["ok"], false, "{in_s2}");
        assert_eq!(in_s2["code"], "not_found", "{in_s2}");

        // Tree revisions and snapshots are independent per session for the
        // same app/window name.
        let s1_tree = app.handle_request(&json!({
            "command": "tree", "app": "Same", "windowId": "7", "sessionId": "s1"
        }));
        let s1_rev = s1_tree["treeRevision"].as_u64().unwrap();
        let s2_tree = app.handle_request(&json!({
            "command": "tree", "app": "Same", "windowId": "7", "sessionId": "s2"
        }));
        let s2_rev = s2_tree["treeRevision"].as_u64().unwrap();
        assert_eq!(
            s1_rev, s2_rev,
            "new session starts its own revision sequence"
        );
        let s1_tree_again = app.handle_request(&json!({
            "command": "tree", "app": "Same", "windowId": "7", "sessionId": "s1", "showDiff": true
        }));
        assert_eq!(s1_tree_again["changed"], false, "{s1_tree_again}");
        assert_eq!(s1_tree_again["previousTreeRevision"].as_u64(), Some(s1_rev));
        let s2_guarded = app.handle_request(&json!({
            "command": "invoke", "id": "0", "app": "Same", "windowId": "7",
            "sessionId": "s2", "expectedTreeRevision": s2_rev
        }));
        assert_eq!(s2_guarded["ok"], true, "{s2_guarded}");

        // Image handles are session scoped.
        let s2_image = app.handle_request(&json!({
            "command": "image", "imageId": s1_image, "sessionId": "s2"
        }));
        assert_eq!(s2_image["code"], "image_not_found", "{s2_image}");
        let s1_image_ok = app.handle_request(&json!({
            "command": "image", "imageId": s1_image, "sessionId": "s1"
        }));
        assert_eq!(s1_image_ok["ok"], true, "{s1_image_ok}");

        // Held input is owned per session: cancelling s2's hold must not lift
        // s1's mouse button.
        let s1_down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "left",
            "sessionId": "s1", "requestId": "s1-hold"
        }));
        assert_eq!(s1_down["heldInput"]["mouse"], json!(["left"]), "{s1_down}");
        let s2_down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "left",
            "sessionId": "s2", "requestId": "s2-hold"
        }));
        assert_eq!(s2_down["heldInput"]["mouse"], json!(["left"]), "{s2_down}");
        let cancelled = app.handle_request(&json!({
            "command": "cancel", "targetRequestId": "s2-hold", "sessionId": "s2"
        }));
        assert_eq!(cancelled["ok"], true, "{cancelled}");
        assert_eq!(
            cancelled["released"]["mouse"],
            json!(["left"]),
            "{cancelled}"
        );
        let ups = app
            .backend
            .mouse_toggles
            .iter()
            .filter(|(down, _)| !down)
            .count();
        assert_eq!(
            ups, 0,
            "s1 still holds left: {:?}",
            app.backend.mouse_toggles
        );
        let s1_after = app.handle_request(&json!({
            "command": "status", "sessionId": "s1"
        }));
        assert_eq!(s1_after["ok"], true, "{s1_after}");
        let s1_release = app.handle_request(&json!({
            "command": "release_held", "sessionId": "s1"
        }));
        assert_eq!(
            s1_release["released"]["mouse"],
            json!(["left"]),
            "{s1_release}"
        );
        assert_eq!(
            app.backend
                .mouse_toggles
                .iter()
                .filter(|(down, _)| !down)
                .count(),
            1,
            "releasing the last session lifts the button once: {:?}",
            app.backend.mouse_toggles
        );
    }

    #[test]
    fn idle_tick_releases_expired_input_in_parked_session() {
        let mut app = App::new(FakeBackend::new());
        let down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "middle",
            "sessionId": "parked", "requestId": "parked-hold", "leaseMs": 2
        }));
        assert_eq!(down["heldInput"]["mouse"], json!(["middle"]), "{down}");
        let other = app.handle_request(&json!({"command": "status", "sessionId": "other"}));
        assert_eq!(other["ok"], true, "{other}");
        std::thread::sleep(std::time::Duration::from_millis(10));
        app.tick_idle();
        assert!(
            app.backend
                .mouse_toggles
                .iter()
                .any(|(down, button)| !down && *button == MouseButton::Middle),
            "idle maintenance must lift an expired parked-session hold: {:?}",
            app.backend.mouse_toggles
        );
    }

    #[test]
    fn held_input_leases_expire_and_disconnect_release_only_own_session() {
        let mut app = App::new(FakeBackend::new());
        let down = app.handle_request(&json!({
            "command": "toggle_mouse", "down": true, "button": "right",
            "sessionId": "lease", "requestId": "lease-1", "leaseMs": 2
        }));
        assert_eq!(down["heldInput"]["mouse"], json!(["right"]), "{down}");
        std::thread::sleep(std::time::Duration::from_millis(10));
        let expired = app.handle_request(&json!({"command": "status", "sessionId": "lease"}));
        assert_eq!(expired["ok"], true, "{expired}");
        assert!(
            app.backend
                .mouse_toggles
                .iter()
                .any(|(down, button)| !down && *button == MouseButton::Right),
            "expired lease must lift the held button: {:?}",
            app.backend.mouse_toggles
        );

        // Key events also carry an owner; a disconnect release only touches
        // the request's own session.
        let key_hold = app.handle_request(&json!({
            "command": "send_key_event", "key": "Shift", "down": true,
            "sessionId": "disc", "requestId": "disc-1"
        }));
        assert_eq!(
            key_hold["heldInput"]["keys"],
            json!(["shift"]),
            "{key_hold}"
        );
        let other_hold = app.handle_request(&json!({
            "command": "send_key_event", "key": "Alt", "down": true,
            "sessionId": "other", "requestId": "other-1"
        }));
        assert_eq!(
            other_hold["heldInput"]["keys"],
            json!(["alt"]),
            "{other_hold}"
        );
        app.release_held_for_request(&json!({
            "sessionId": "disc", "requestId": "disc-1"
        }));
        let released = app
            .backend
            .key_events
            .iter()
            .filter(|(key, down, _, _)| key == "shift" && !down)
            .count();
        assert_eq!(
            released, 1,
            "disconnect releases its key: {:?}",
            app.backend.key_events
        );
        let other_release =
            app.handle_request(&json!({ "command": "status", "sessionId": "other" }));
        assert_eq!(other_release["ok"], true);
        let other_held = app.handle_request(&json!({
            "command": "screenshot", "sessionId": "other", "persist": false
        }));
        assert_eq!(other_held["ok"], true, "{other_held}");
        let other_click = app.handle_request(&json!({
            "command": "click", "x": 1, "y": 1, "sessionId": "other"
        }));
        assert_eq!(
            other_click["heldInput"]["keys"],
            json!(["alt"]),
            "{other_click}"
        );
        // Clear the still-held Alt from the shared backend after the assertion.
        let _ = app.handle_request(&json!({ "command": "release_held", "sessionId": "other" }));
    }

    #[test]
    fn include_image_false_omits_base64_and_image_command_fetches_image_handles() {
        let mut app = App::new(FakeBackend::new());
        let omitted = app.handle_request(&json!({
            "command": "screenshot", "includeImage": false, "persist": false
        }));
        assert_eq!(omitted["ok"], true, "{omitted}");
        assert!(omitted.get("image").is_none(), "{omitted}");
        assert_eq!(omitted["imageOmitted"], true, "{omitted}");
        assert_eq!(omitted["observation"]["included"], false, "{omitted}");
        let image_id = omitted["imageId"].as_str().expect("imageId").to_string();
        assert!(omitted["text"].as_str().unwrap().contains(&image_id));

        let fetched = app.handle_request(&json!({"command": "image", "imageId": image_id}));
        assert_eq!(fetched["ok"], true, "{fetched}");
        assert_eq!(fetched["imageId"], image_id);
        assert_eq!(fetched["imageWidth"], omitted["imageWidth"]);
        assert!(fetched["image"].as_str().unwrap().starts_with("/9j/"));
        assert!(fetched.get("imageId").is_some());

        // Default behavior still includes the base64 image (v1 compatibility).
        let with_image = app.handle_request(&json!({
            "command": "screenshot", "persist": false
        }));
        assert!(with_image["image"].as_str().unwrap().starts_with("/9j/"));
        assert!(with_image.get("imageOmitted").is_none());

        // Zoom also carries an image handle and honors includeImage.
        let zoom = app.handle_request(&json!({
            "command": "zoom", "x": 0, "y": 0, "w": 20, "h": 20,
            "maxWidth": 100, "includeImage": false, "persist": false
        }));
        assert_eq!(zoom["ok"], true, "{zoom}");
        assert!(zoom.get("image").is_none(), "{zoom}");
        let zoom_id = zoom["imageId"].as_str().unwrap().to_string();
        let zoom_fetched = app.handle_request(&json!({"command": "image", "imageId": zoom_id}));
        assert_eq!(zoom_fetched["ok"], true, "{zoom_fetched}");
        assert_eq!(zoom_fetched["observation"], Value::Null);

        let missing = app.handle_request(&json!({"command": "image", "imageId": "img-missing"}));
        assert_eq!(missing["ok"], false, "{missing}");
        assert_eq!(missing["code"], "image_not_found", "{missing}");
        let no_id = app.handle_request(&json!({"command": "image"}));
        assert_eq!(no_id["ok"], false, "{no_id}");
    }

    #[test]
    fn image_store_enforces_count_byte_and_ttl_limits() {
        let now = Instant::now();
        let mut store = ImageStore::default();
        for index in 0..4 {
            let old =
                store.insert_with_limits(vec![index as u8; 10].into(), 10, 10, index, now, 3, 100);
            if index > 0 {
                assert!(store.lookup(&old).is_some(), "recent handle {old} is live");
            }
        }
        assert_eq!(store.entries.len(), 3, "count bound enforced");
        assert!(
            store.total_bytes <= 100,
            "byte bound enforced: {}",
            store.total_bytes
        );

        let mut byte_store = ImageStore::default();
        byte_store.insert_with_limits(vec![0u8; 60].into(), 10, 10, 1, now, 8, 100);
        byte_store.insert_with_limits(vec![0u8; 45].into(), 10, 10, 2, now, 8, 100);
        assert_eq!(
            byte_store.entries.len(),
            1,
            "oldest evicted to fit byte budget"
        );
        assert_eq!(byte_store.total_bytes, 45);

        let expired_id =
            byte_store.insert_with_limits(vec![0u8; 10].into(), 10, 10, 3, now, 8, 100);
        assert!(byte_store.lookup(&expired_id).is_some());
        byte_store.prune_with(now + IMAGE_HANDLE_TTL + Duration::from_millis(1));
        assert!(byte_store.entries.is_empty(), "TTL expiry clears handles");
        assert_eq!(byte_store.total_bytes, 0);
    }

    #[test]
    fn screenshot_dir_prune_bounds_file_count_and_total_bytes() {
        let base = std::env::temp_dir().join(format!("cua3-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let count_dir = base.join("count");
        std::fs::create_dir_all(&count_dir).unwrap();
        for index in 0..(MAX_SCREENSHOT_FILES + 5) {
            std::fs::write(count_dir.join(format!("cua-{index:06}.jpg")), [0u8; 4]).unwrap();
        }
        prune_screenshot_dir(&count_dir);
        let remaining = std::fs::read_dir(&count_dir).unwrap().count();
        assert_eq!(remaining, MAX_SCREENSHOT_FILES, "count bound");

        let bytes_dir = base.join("bytes");
        std::fs::create_dir_all(&bytes_dir).unwrap();
        let chunk = 9 * 1024 * 1024u64;
        for index in 0..4 {
            std::fs::write(
                bytes_dir.join(format!("cua-{index:06}.jpg")),
                vec![0u8; chunk as usize],
            )
            .unwrap();
        }
        prune_screenshot_dir(&bytes_dir);
        let total: u64 = std::fs::read_dir(&bytes_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len())
            .sum();
        assert!(total <= MAX_SCREENSHOT_DIR_BYTES, "byte bound: {total}");
        assert!(
            std::fs::read_dir(&bytes_dir).unwrap().count() < 4,
            "oldest files pruned"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn deadline_and_batch_failures_report_structured_results_without_extra_input() {
        let mut app = App::new(FakeBackend::new());
        let shot = app.handle_request(&json!({"command": "screenshot", "persist": false}));
        assert_eq!(shot["ok"], true);
        assert_eq!(shot["observation"]["kind"], "screenshot", "{shot}");
        assert_eq!(shot["verification"], Value::Null, "{shot}");
        assert_eq!(shot["failedStep"], Value::Null, "{shot}");

        // A non-batch action response carries dispatch and step fields.
        let click = app.handle_request(&json!({"command": "click", "x": 5, "y": 5}));
        assert_eq!(click["ok"], true, "{click}");
        assert_eq!(click["dispatch"]["dispatched"], true, "{click}");
        assert_eq!(click["completedSteps"], 1, "{click}");
        assert_eq!(click["failedStep"], Value::Null, "{click}");
        assert_eq!(click["observation"], Value::Null, "{click}");
        assert_eq!(click["verification"], Value::Null, "{click}");
        let clicks_before = app.backend.clicks.len();

        // An already-expired deadline must not execute queued input.
        let expired = app.handle_request(&json!({
            "command": "click", "x": 5, "y": 5, "deadlineMs": 0
        }));
        assert_eq!(expired["ok"], false, "{expired}");
        assert_eq!(expired["code"], "deadline_exceeded", "{expired}");
        assert_eq!(expired["cancelled"], true, "{expired}");
        assert_eq!(expired["dispatch"]["dispatched"], false, "{expired}");
        assert_eq!(expired["completedSteps"], 0, "{expired}");
        assert_eq!(expired["observation"], Value::Null, "{expired}");
        assert_eq!(expired["verification"], Value::Null, "{expired}");
        assert_eq!(
            app.backend.clicks.len(),
            clicks_before,
            "expired click did not dispatch"
        );

        // Absolute epoch deadlines use the same threshold as the Swift helper.
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let expired_abs = app.handle_request(&json!({
            "command": "click", "x": 5, "y": 5, "deadlineMs": now_ms.saturating_sub(1000)
        }));
        assert_eq!(expired_abs["ok"], false, "{expired_abs}");
        assert_eq!(expired_abs["code"], "deadline_exceeded", "{expired_abs}");
        assert_eq!(expired_abs["cancelled"], true, "{expired_abs}");
        assert_eq!(
            app.backend.clicks.len(),
            clicks_before,
            "pasted absolute epoch deadline did not dispatch"
        );

        // Batch failure keeps completed step count and the failing step index.
        let batch = app.handle_request(&json!({
            "command": "batch",
            "actions": [
                {"command": "click", "x": 5, "y": 5},
                {"command": "click", "x": 9999, "y": 5}
            ]
        }));
        assert_eq!(batch["ok"], false, "{batch}");
        assert_eq!(batch["code"], "coords_out_of_bounds", "{batch}");
        assert_eq!(batch["completedSteps"], 1, "{batch}");
        assert_eq!(batch["failedStep"], 2, "{batch}");
        assert_eq!(batch["dispatch"]["dispatched"], true, "{batch}");
        assert_eq!(batch["observation"], Value::Null, "{batch}");
        assert_eq!(batch["verification"], Value::Null, "{batch}");
        assert_eq!(app.backend.clicks.len(), clicks_before + 1);

        // A batch deadline expiring before the second step stops further input.
        let before_deadline = app.backend.clicks.len();
        let batch_timeout = app.handle_request(&json!({
            "command": "batch", "deadlineMs": 30,
            "actions": [
                {"command": "wait", "ms": 40},
                {"command": "click", "x": 5, "y": 5}
            ]
        }));
        assert_eq!(batch_timeout["ok"], false, "{batch_timeout}");
        assert_eq!(
            batch_timeout["code"], "deadline_exceeded",
            "{batch_timeout}"
        );
        assert_eq!(batch_timeout["completedSteps"], 1, "{batch_timeout}");
        assert_eq!(batch_timeout["failedStep"], 2, "{batch_timeout}");
        assert_eq!(batch_timeout["cancelled"], true, "{batch_timeout}");
        assert_eq!(
            app.backend.clicks.len(),
            before_deadline,
            "step after deadline must not click"
        );

        // A type action with an automatic tree observation keeps the input
        // receipt fields alongside the structured observation.
        let refreshed = app.handle_request(&json!({
            "command": "type", "text": "hi", "refreshTree": true
        }));
        assert_eq!(refreshed["ok"], true, "{refreshed}");
        assert_eq!(refreshed["dispatch"]["dispatched"], true, "{refreshed}");
        assert_eq!(refreshed["completedSteps"], 1, "{refreshed}");
        assert_eq!(refreshed["observation"]["kind"], "tree", "{refreshed}");
        assert!(refreshed["text"]
            .as_str()
            .unwrap()
            .contains("Typed 2 characters."));
    }
}
