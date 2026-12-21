use crate::backend::linux_ax::{self, LinuxAxTarget};
use crate::backend::{AxTree, Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
use crate::protocol::{HelperError, Permissions};
use image::imageops::crop_imm;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::composite;
use x11rb::protocol::damage;
use x11rb::protocol::shm;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as XprotoExt, EventMask, ImageFormat};
use x11rb::protocol::xtest;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

/// Linux X11 backend (also works through XWayland).
///
/// Capture uses `GetImage`, input uses the XTEST extension. Wayland-native
/// sessions without an X11 DISPLAY are reported as a clear unsupported error
/// rather than silently doing nothing.
/// X11 extensions probed once when the connection opens. Reported through
/// [`X11Backend::capabilities`] so capture paths and diagnostics can state
/// which acceleration/occlusion support is actually available.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct X11CaptureCapabilities {
    pub shm: bool,
    pub composite: bool,
    pub damage: bool,
}

/// How the most recent `capture_window` obtained pixels. `visible_only` is set
/// when the backend had to read the root window rectangle because XComposite
/// was unavailable or could not produce the window pixmap, meaning occluded
/// parts show whatever is on top.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowCaptureReport {
    pub visible_only: bool,
    pub occluded: bool,
    pub composite_used: bool,
    pub shm_used: bool,
}

/// Shared-memory segment for `shm_get_image`. The segment is created private
/// and marked `IPC_RMID` immediately so it is reclaimed when the last attach
/// (this helper or the X server) detaches.
struct ShmSegment {
    shmid: libc::c_int,
    addr: *mut libc::c_void,
    size: usize,
}

impl ShmSegment {
    fn new(size: usize) -> Option<Self> {
        if size == 0 || size > i32::MAX as usize {
            return None;
        }
        let shmid = unsafe { libc::shmget(libc::IPC_PRIVATE, size, libc::IPC_CREAT | 0o600) };
        if shmid < 0 {
            return None;
        }
        let addr = unsafe { libc::shmat(shmid, std::ptr::null(), 0) };
        if addr == (-1isize) as *mut libc::c_void {
            unsafe {
                libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
            }
            return None;
        }
        unsafe {
            libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
        }
        Some(Self { shmid, addr, size })
    }

    fn bytes(&self) -> &[u8] {
        // Safety: `addr` came from `shmat` for `size` bytes and lives until Drop.
        unsafe { std::slice::from_raw_parts(self.addr as *const u8, self.size) }
    }
}

impl Drop for ShmSegment {
    fn drop(&mut self) {
        unsafe {
            libc::shmdt(self.addr);
        }
    }
}

type LinuxAxMap = HashMap<String, LinuxAxTarget>;

fn switch_linux_ax_session(
    elements: &mut LinuxAxMap,
    active: &mut String,
    sessions: &mut HashMap<String, LinuxAxMap>,
    session: &str,
) {
    let session = session.trim();
    if session == active {
        return;
    }
    let previous = std::mem::replace(active, session.to_string());
    let old = std::mem::take(elements);
    if !old.is_empty() {
        sessions.insert(previous, old);
    }
    if sessions.len() > 64 {
        if let Some(evict) = sessions.keys().find(|key| *key != session).cloned() {
            sessions.remove(&evict);
        }
    }
    *elements = sessions.remove(session).unwrap_or_default();
}

pub struct X11Backend {
    connection: Option<(RustConnection, usize)>,
    init_error: Option<String>,
    ax_elements: LinuxAxMap,
    ax_session: String,
    ax_sessions: HashMap<String, LinuxAxMap>,
    /// XDamage resource id on the root window when the DAMAGE extension is
    /// available. `None` keeps the legacy sleep/no-generation behaviour.
    damage: Option<u32>,
    damage_tracker: X11DamageTracker,
    /// MIT-SHM extension + usable SysV segment path. Disabled after a failed
    /// attempt so capture falls back to plain GetImage.
    shm: bool,
    composite: bool,
    last_window_capture: Option<WindowCaptureReport>,
}

impl Default for X11Backend {
    fn default() -> Self {
        Self::new()
    }
}

impl X11Backend {
    pub fn new() -> Self {
        match RustConnection::connect(None) {
            Ok((conn, screen_num)) => {
                let root = conn.setup().roots[screen_num].root;
                let (damage, damage_tracker) = match Self::subscribe_damage(&conn, root) {
                    Some(id) => (Some(id), X11DamageTracker::enabled()),
                    None => (None, X11DamageTracker::disabled()),
                };
                let shm = Self::probe_shm(&conn);
                let composite = Self::probe_composite(&conn);
                Self {
                    connection: Some((conn, screen_num)),
                    init_error: None,
                    ax_elements: HashMap::new(),
                    ax_session: String::new(),
                    ax_sessions: HashMap::new(),
                    damage,
                    damage_tracker,
                    shm,
                    composite,
                    last_window_capture: None,
                }
            }
            Err(error) => {
                let display = std::env::var("DISPLAY").unwrap_or_default();
                let wayland = std::env::var("WAYLAND_DISPLAY").ok();
                let message = if display.trim().is_empty() {
                    format!(
                        "Cannot open an X11 display. Wayland-native sessions need an xdg-desktop-portal RemoteDesktop/ScreenCast backend (the X11 backend requires XWayland with DISPLAY set){}: {error}",
                        wayland
                            .filter(|w| !w.trim().is_empty())
                            .map(|w| format!(" (WAYLAND_DISPLAY={w})"))
                            .unwrap_or_default()
                    )
                } else {
                    format!("Cannot connect to X11 display {display}: {error}")
                };
                Self {
                    connection: None,
                    init_error: Some(message),
                    ax_elements: HashMap::new(),
                    ax_session: String::new(),
                    ax_sessions: HashMap::new(),
                    damage: None,
                    damage_tracker: X11DamageTracker::disabled(),
                    shm: false,
                    composite: false,
                    last_window_capture: None,
                }
            }
        }
    }

    /// Extension capabilities detected when the connection opened.
    pub fn capabilities(&self) -> X11CaptureCapabilities {
        X11CaptureCapabilities {
            shm: self.shm,
            composite: self.composite,
            damage: self.damage.is_some(),
        }
    }

    /// Report from the latest `capture_window` (visible-only fallback vs.
    /// XComposite-backed capture and whether occlusion was detected).
    pub fn last_window_capture_report(&self) -> Option<WindowCaptureReport> {
        self.last_window_capture
    }

    fn probe_shm(conn: &RustConnection) -> bool {
        shm::ConnectionExt::shm_query_version(conn)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|version| version.major_version >= 1)
    }

    fn probe_composite(conn: &RustConnection) -> bool {
        composite::ConnectionExt::composite_query_version(conn, 0, 4)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    }

    /// Subscribe to XDamage notifications on the root window. Returns `None`
    /// when the extension is missing or rejects the request so callers can keep
    /// the fixed-sleep fallback.
    fn subscribe_damage(conn: &RustConnection, root: xproto::Window) -> Option<u32> {
        let version = damage::ConnectionExt::damage_query_version(conn, 1, 1)
            .ok()?
            .reply()
            .ok()?;
        if version.major_version < 1 {
            return None;
        }
        let damage_id = conn.generate_id().ok()?;
        damage::ConnectionExt::damage_create(conn, damage_id, root, damage::ReportLevel::NON_EMPTY)
            .ok()?
            .check()
            .ok()?;
        conn.flush().ok()?;
        Some(damage_id)
    }

    /// Stop observing damage and release the XDamage resource. Safe to call on
    /// drop and after a connection error; subsequent frame observation falls
    /// back to the legacy sleep/no-generation behaviour.
    fn disable_damage(&mut self) {
        let id = self.damage.take();
        if let Some(id) = id {
            if let Some((conn, _)) = self.connection.as_ref() {
                let _ = damage::ConnectionExt::damage_destroy(conn, id);
                let _ = conn.flush();
            }
        }
        self.damage_tracker.disable();
    }

    /// Drain all queued X events and coalesce the damage notifications for our
    /// root subscription. Returns `Ok(true)` when at least one non-empty
    /// damage rectangle was observed and committed as a new generation.
    fn drain_damage_events(
        conn: &RustConnection,
        damage_id: u32,
        tracker: &mut X11DamageTracker,
    ) -> Result<bool, ()> {
        loop {
            match conn.poll_for_event() {
                Ok(Some(Event::DamageNotify(event))) => {
                    if event.damage == damage_id {
                        tracker.record(DamageRect::from_area(event.area));
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return Err(()),
            }
        }
        Ok(tracker.commit().is_some())
    }

    fn drain_damage(&mut self) -> Result<bool, ()> {
        let Self {
            connection,
            damage,
            damage_tracker,
            ..
        } = self;
        let Some(damage_id) = *damage else {
            return Ok(false);
        };
        let Some((conn, _)) = connection.as_ref() else {
            return Ok(false);
        };
        Self::drain_damage_events(conn, damage_id, damage_tracker)
    }

    fn sleep_remaining(deadline: Instant) -> bool {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
        false
    }

    fn connection(&self) -> Result<&(RustConnection, usize), HelperError> {
        self.connection.as_ref().ok_or_else(|| {
            HelperError::new(
                "display_unavailable",
                self.init_error
                    .clone()
                    .unwrap_or_else(|| "Cannot connect to an X11 display".to_string()),
            )
        })
    }

    fn root(&self) -> Result<xproto::Window, HelperError> {
        let (conn, screen_num) = self.connection()?;
        Ok(conn.setup().roots[*screen_num].root)
    }

    fn xtest_input(&self, event_type: u8, detail: u8, x: i16, y: i16) -> Result<(), HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        xtest::fake_input(conn, event_type, detail, 0, root, x, y, 0)
            .map_err(|e| HelperError::new("xtest_failed", format!("XTest fake_input: {e}")))?;
        conn.flush()
            .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))
    }

    fn move_pointer(&self, x: f64, y: f64) -> Result<(), HelperError> {
        let (sw, sh) = self.screen_size()?;
        let px = x.round().clamp(0.0, (sw - 1.0).max(0.0)) as i16;
        let py = y.round().clamp(0.0, (sh - 1.0).max(0.0)) as i16;
        self.xtest_input(xproto::MOTION_NOTIFY_EVENT, 0, px, py)
    }

    fn button(&self, button: u8, count: u32) -> Result<(), HelperError> {
        for i in 0..count.max(1) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(60));
            }
            self.xtest_input(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
            std::thread::sleep(Duration::from_millis(30));
            self.xtest_input(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)?;
        }
        Ok(())
    }

    fn screen_size(&self) -> Result<(f64, f64), HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let geometry = conn
            .get_geometry(root)
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry reply: {e}")))?;
        Ok((geometry.width as f64, geometry.height as f64))
    }

    fn key_mapping(&self) -> Result<KeyboardRows, HelperError> {
        let (conn, _) = self.connection()?;
        let setup = conn.setup();
        let min = setup.min_keycode;
        let max = setup.max_keycode;
        let count = max.wrapping_sub(min).wrapping_add(1);
        let reply = conn
            .get_keyboard_mapping(min, count)
            .map_err(|e| HelperError::new("x11_failed", format!("get_keyboard_mapping: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("keyboard mapping reply: {e}")))?;
        let per = reply.keysyms_per_keycode as usize;
        if per == 0 {
            return Err(HelperError::new(
                "x11_failed",
                "X11 keyboard mapping has zero keysyms per keycode",
            ));
        }
        let rows_count = reply.keysyms.len() / per;
        let mut rows = Vec::with_capacity(rows_count);
        for i in 0..rows_count {
            rows.push(reply.keysyms[i * per..(i + 1) * per].to_vec());
        }
        Ok(KeyboardRows {
            min_keycode: min,
            per_keycode: per,
            rows,
        })
    }

    /// Type a sequence of keysyms through XTEST in one pass. The keyboard
    /// mapping is fetched once, mapped keysyms are dispatched without the old
    /// per-character 15-25ms sleeps, and unmapped keysyms reuse one spare
    /// keycode that is restored at the end. Requests flush every 32 keysyms.
    fn type_keysyms_xtest(&self, keysyms: &[u32]) -> Result<(), HelperError> {
        if keysyms.is_empty() {
            return Ok(());
        }
        let mapping = self.key_mapping()?;
        let shift_key = mapping.find(0xffe1).map(|(k, _)| k);
        let spare = mapping
            .rows
            .iter()
            .position(|row| row.iter().all(|ks| *ks == 0));
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let send = |event_type: u8, detail: u8| -> Result<(), HelperError> {
            xtest::fake_input(conn, event_type, detail, 0, root, 0, 0, 0)
                .map_err(|e| HelperError::new("xtest_failed", format!("XTest fake_input: {e}")))?;
            Ok(())
        };
        let mut pending = 0usize;
        let mut spare_state: Option<(u8, Vec<u32>)> = None;
        let result = (|| -> Result<(), HelperError> {
            for &keysym in keysyms {
                if let Some((keycode, shift)) = mapping.find(keysym) {
                    if shift {
                        if let Some(sk) = shift_key {
                            send(xproto::KEY_PRESS_EVENT, sk)?;
                        }
                    }
                    send(xproto::KEY_PRESS_EVENT, keycode)?;
                    send(xproto::KEY_RELEASE_EVENT, keycode)?;
                    if shift {
                        if let Some(sk) = shift_key {
                            send(xproto::KEY_RELEASE_EVENT, sk)?;
                        }
                    }
                } else {
                    let spare_index = spare.ok_or_else(|| {
                        HelperError::new(
                            "x11_failed",
                            "No spare X11 keycode is available to type an unmapped keysym",
                        )
                    })?;
                    let keycode = mapping.min_keycode.wrapping_add(spare_index as u8);
                    let original = mapping.rows[spare_index].clone();
                    if spare_state.is_none() {
                        spare_state = Some((keycode, original));
                    }
                    let mut remapped = vec![0u32; mapping.per_keycode];
                    remapped[0] = keysym;
                    conn.change_keyboard_mapping(1, keycode, mapping.per_keycode as u8, &remapped)
                        .map_err(|e| {
                            HelperError::new("x11_failed", format!("change_keyboard_mapping: {e}"))
                        })?;
                    conn.sync()
                        .map_err(|e| HelperError::new("x11_failed", format!("sync keymap: {e}")))?;
                    send(xproto::KEY_PRESS_EVENT, keycode)?;
                    send(xproto::KEY_RELEASE_EVENT, keycode)?;
                    conn.flush()
                        .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
                    // Let clients translate the remapped keycode before the
                    // spare keycode changes again or is restored.
                    std::thread::sleep(Duration::from_millis(5));
                    pending = 0;
                    continue;
                }
                pending += 1;
                if pending >= 32 {
                    conn.flush()
                        .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
                    pending = 0;
                }
            }
            if pending > 0 {
                conn.flush()
                    .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
            }
            Ok(())
        })();
        if let Some((keycode, original)) = spare_state {
            let _ = conn.change_keyboard_mapping(1, keycode, mapping.per_keycode as u8, &original);
            let _ = conn.sync();
        }
        result
    }

    fn key_combo(&self, combo: &str) -> Result<(), HelperError> {
        let (modifiers, key) = parse_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mapping = self.key_mapping()?;
        let mut modifier_codes = Vec::new();
        for modifier in &modifiers {
            let keysym = keysym_for_modifier(modifier).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier in combo: {combo}"))
            })?;
            let (code, shift) = mapping.find(keysym).ok_or_else(|| {
                HelperError::new("x11_failed", format!("X11 keymap has no {modifier} key"))
            })?;
            modifier_codes.push((code, shift));
        }
        let (key_code, key_shift) = mapping.find(key).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        for (code, _) in &modifier_codes {
            self.xtest_input(xproto::KEY_PRESS_EVENT, *code, 0, 0)?;
            std::thread::sleep(Duration::from_millis(10));
        }
        if key_shift && !modifiers.contains(&"shift") {
            if let Some((shift_code, _)) = mapping.find(0xffe1) {
                self.xtest_input(xproto::KEY_PRESS_EVENT, shift_code, 0, 0)?;
            }
        }
        self.xtest_input(xproto::KEY_PRESS_EVENT, key_code, 0, 0)?;
        std::thread::sleep(Duration::from_millis(30));
        self.xtest_input(xproto::KEY_RELEASE_EVENT, key_code, 0, 0)?;
        if key_shift && !modifiers.contains(&"shift") {
            if let Some((shift_code, _)) = mapping.find(0xffe1) {
                self.xtest_input(xproto::KEY_RELEASE_EVENT, shift_code, 0, 0)?;
            }
        }
        for (code, _) in modifier_codes.iter().rev() {
            std::thread::sleep(Duration::from_millis(10));
            self.xtest_input(xproto::KEY_RELEASE_EVENT, *code, 0, 0)?;
        }
        Ok(())
    }

    fn client_windows(&self) -> Result<Vec<xproto::Window>, HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let atom = conn
            .intern_atom(false, b"_NET_CLIENT_LIST")
            .map_err(|e| HelperError::new("x11_failed", format!("intern _NET_CLIENT_LIST: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("_NET_CLIENT_LIST reply: {e}")))?
            .atom;
        if let Ok(cookie) = conn.get_property(false, root, atom, AtomEnum::WINDOW, 0, 512) {
            if let Ok(reply) = cookie.reply() {
                if let Some(values) = reply.value32() {
                    let windows: Vec<xproto::Window> = values.collect();
                    if !windows.is_empty() {
                        return Ok(windows);
                    }
                }
            }
        }
        let tree = conn
            .query_tree(root)
            .map_err(|e| HelperError::new("x11_failed", format!("query_tree: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("query_tree reply: {e}")))?;
        Ok(tree.children)
    }

    fn window_prop_string(&self, win: xproto::Window, name: &str) -> Option<String> {
        let (conn, _) = self.connection().ok()?;
        let atom = conn
            .intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        let reply = conn
            .get_property(false, win, atom, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        if reply.value.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&reply.value).to_string())
        }
    }

    fn window_pid(&self, win: xproto::Window) -> u32 {
        let (conn, _) = match self.connection() {
            Ok(value) => value,
            Err(_) => return 0,
        };
        let atom = match conn
            .intern_atom(false, b"_NET_WM_PID")
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        {
            Some(reply) => reply.atom,
            None => return 0,
        };
        conn.get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
            .unwrap_or(0)
    }

    fn window_matches_selector(&self, win: xproto::Window, selector: &str) -> bool {
        let lower = selector.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return false;
        }
        let pid = self.window_pid(win);
        if let Ok(selector_pid) = lower.parse::<u32>() {
            if selector_pid == pid {
                return true;
            }
        }
        if pid != 0 {
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
                .ok()
                .and_then(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase())
                })
                .unwrap_or_default();
            let base = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
            if lower == comm || lower == exe || base == comm || base == exe {
                return true;
            }
        }
        for prop in ["WM_CLASS", "_NET_WM_NAME", "WM_NAME"] {
            if let Some(text) = self.window_prop_string(win, prop) {
                if text.to_ascii_lowercase().contains(&lower) {
                    return true;
                }
            }
        }
        false
    }

    fn window_app_name(&self, win: xproto::Window) -> String {
        let pid = self.window_pid(win);
        if pid != 0 {
            if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
                let name = comm.trim();
                if !name.is_empty() {
                    return name.to_string();
                }
            }
        }
        let class = self.window_prop_string(win, "WM_CLASS").unwrap_or_default();
        class
            .split('\0')
            .rfind(|part| !part.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    }

    fn windows_list(&self, app: Option<&str>) -> Result<Value, HelperError> {
        let selector = app.map(str::trim).filter(|value| !value.is_empty());
        let (conn, _) = self.connection()?;
        let mut windows = Vec::new();
        for win in self.client_windows()? {
            if let Some(selector) = selector {
                if !self.window_matches_selector(win, selector) {
                    continue;
                }
            }
            let title = self
                .window_prop_string(win, "_NET_WM_NAME")
                .or_else(|| self.window_prop_string(win, "WM_NAME"))
                .unwrap_or_default();
            let app_name = self.window_app_name(win);
            let (x, y, width, height) = self.window_geometry_root(win)?;
            let is_on_screen = conn
                .get_window_attributes(win)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|attrs| attrs.map_state == xproto::MapState::VIEWABLE);
            if title.trim().is_empty() && app_name.trim().is_empty() {
                continue;
            }
            windows.push(json!({
                "windowId": win.to_string(),
                "appName": app_name,
                "title": title,
                "bounds": {
                    "x": x,
                    "y": y,
                    "width": width,
                    "height": height,
                },
                "isOnScreen": is_on_screen,
                "onCurrentSpace": Value::Null,
            }));
        }
        windows.sort_by(|lhs, rhs| {
            let area = |value: &Value| {
                let bounds = value.get("bounds");
                let width = bounds
                    .and_then(|b| b.get("width"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let height = bounds
                    .and_then(|b| b.get("height"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                width.saturating_mul(height)
            };
            area(rhs).cmp(&area(lhs))
        });
        Ok(Value::Array(windows))
    }

    fn window_geometry_root(
        &self,
        win: xproto::Window,
    ) -> Result<(i32, i32, u32, u32), HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let geom = conn
            .get_geometry(win)
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry reply: {e}")))?;
        let translated = conn
            .translate_coordinates(win, root, 0, 0)
            .map_err(|e| HelperError::new("x11_failed", format!("translate_coordinates: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("translate reply: {e}")))?;
        Ok((
            translated.dst_x as i32,
            translated.dst_y as i32,
            geom.width as u32,
            geom.height as u32,
        ))
    }

    fn root_size(&self) -> Result<(u32, u32), HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let geometry = conn
            .get_geometry(root)
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry reply: {e}")))?;
        Ok((geometry.width.into(), geometry.height.into()))
    }

    /// Capture one drawable region through MIT-SHM (`shm_get_image`) into a
    /// SysV segment, avoiding the reply copy through the X connection.
    fn capture_drawable_shm(
        &self,
        drawable: xproto::Drawable,
        x: i16,
        y: i16,
        width: u32,
        height: u32,
        depth: u8,
    ) -> Result<image::RgbaImage, HelperError> {
        let (conn, screen_idx) = self.connection()?;
        let screen_idx = *screen_idx;
        let size = shm_image_bytes(width, height, depth).ok_or_else(|| {
            HelperError::new(
                "capture_failed",
                format!("MIT-SHM cannot size a {width}x{height} depth-{depth} image"),
            )
        })?;
        let segment = ShmSegment::new(size)
            .ok_or_else(|| HelperError::new("capture_failed", "shmget/shmat failed"))?;
        let seg_id = conn
            .generate_id()
            .map_err(|e| HelperError::new("x11_failed", format!("generate shm id: {e}")))?;
        let result = (|| {
            shm::ConnectionExt::shm_attach(conn, seg_id, segment.shmid as u32, false)
                .map_err(|e| HelperError::new("x11_failed", format!("shm_attach: {e}")))?
                .check()
                .map_err(|e| {
                    HelperError::new("capture_failed", format!("shm_attach check: {e}"))
                })?;
            let reply = shm::ConnectionExt::shm_get_image(
                conn,
                drawable,
                x,
                y,
                width as u16,
                height as u16,
                !0u32,
                ImageFormat::Z_PIXMAP.into(),
                seg_id,
                0,
            )
            .map_err(|e| HelperError::new("x11_failed", format!("shm_get_image: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("capture_failed", format!("shm_get_image reply: {e}")))?;
            decode_x11_image(
                conn,
                screen_idx,
                reply.depth,
                reply.visual,
                segment.bytes(),
                width,
                height,
            )
        })();
        let _ = shm::ConnectionExt::shm_detach(conn, seg_id);
        let _ = conn.flush();
        result
    }

    /// Read only the given root-relative rectangle with `GetImage` instead of
    /// fetching the whole root window and cropping it afterwards. Uses MIT-SHM
    /// when available and transparently falls back to `GetImage` (latching the
    /// extension off if the SHM request failed).
    fn capture_region_frame(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<CapturedFrame, HelperError> {
        if self.shm {
            let depth = self
                .root()
                .and_then(|root| {
                    let (conn, _) = self.connection()?;
                    conn.get_geometry(root)
                        .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
                        .reply()
                        .map_err(|e| {
                            HelperError::new("x11_failed", format!("get_geometry reply: {e}"))
                        })
                })
                .map(|geometry| geometry.depth);
            if let Ok(depth) = depth {
                let root = self.root()?;
                match self.capture_drawable_shm(root, x as i16, y as i16, width, height, depth) {
                    Ok(image) => {
                        return Ok(CapturedFrame {
                            image,
                            bounds: ScreenBounds {
                                x: x as f64,
                                y: y as f64,
                                width: width as f64,
                                height: height as f64,
                            },
                        });
                    }
                    Err(error) => {
                        eprintln!(
                            "future-computer-use-helper: X11 MIT-SHM capture failed ({}); falling back to GetImage",
                            error.message
                        );
                        self.shm = false;
                    }
                }
            }
        }
        let (conn, screen_idx) = self.connection()?;
        let screen_idx = *screen_idx;
        let root = self.root()?;
        let reply = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                root,
                x as i16,
                y as i16,
                width as u16,
                height as u16,
                !0u32,
            )
            .map_err(|e| HelperError::new("x11_failed", format!("GetImage: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("capture_failed", format!("GetImage reply: {e}")))?;
        let image = decode_x11_image(
            conn,
            screen_idx,
            reply.depth,
            reply.visual,
            &reply.data,
            width,
            height,
        )?;
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: x as f64,
                y: y as f64,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn top_level_window(&self, mut win: xproto::Window) -> Option<xproto::Window> {
        let (conn, _) = self.connection().ok()?;
        let root = self.root().ok()?;
        for _ in 0..32 {
            let tree = conn.query_tree(win).ok()?.reply().ok()?;
            if tree.parent == root || tree.parent == 0 || tree.parent == win {
                return Some(win);
            }
            win = tree.parent;
        }
        None
    }

    /// Sample the target window interior (center plus quarter points) and
    /// report whether another top-level window is stacked above it at any
    /// sample. Used to decide when the root-visible capture needs XComposite.
    fn window_is_occluded(
        &self,
        window: xproto::Window,
        gx: i32,
        gy: i32,
        gw: u32,
        gh: u32,
    ) -> bool {
        let Some(target_top) = self.top_level_window(window) else {
            return false;
        };
        for (sx, sy) in window_sample_points(gx, gy, gw, gh) {
            if let Ok(Some(found)) = self.find_window_at_point(sx as f64, sy as f64) {
                if let Some(found_top) = self.top_level_window(found) {
                    if found_top != target_top {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn capture_drawable_get_image(
        &self,
        drawable: xproto::Drawable,
        x: i16,
        y: i16,
        width: u32,
        height: u32,
    ) -> Result<image::RgbaImage, HelperError> {
        let (conn, screen_idx) = self.connection()?;
        let screen_idx = *screen_idx;
        let reply = conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                x,
                y,
                width as u16,
                height as u16,
                !0u32,
            )
            .map_err(|e| HelperError::new("x11_failed", format!("GetImage: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("capture_failed", format!("GetImage reply: {e}")))?;
        decode_x11_image(
            conn,
            screen_idx,
            reply.depth,
            reply.visual,
            &reply.data,
            width,
            height,
        )
    }

    /// Capture an occluded window's own pixels through XComposite
    /// (`NameWindowPixmap`), redirecting the window automatically only when it
    /// is not already redirected. Returns an error so callers fall back to the
    /// root-visible region capture.
    fn capture_window_composite(
        &mut self,
        window: xproto::Window,
        gx: i32,
        gy: i32,
        gw: u32,
        gh: u32,
    ) -> Result<CapturedFrame, HelperError> {
        let (conn, _) = self.connection()?;
        let geometry = conn
            .get_geometry(window)
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("get_geometry reply: {e}")))?;
        let depth = geometry.depth;
        let pixmap = conn
            .generate_id()
            .map_err(|e| HelperError::new("x11_failed", format!("generate pixmap id: {e}")))?;
        let name_pixmap =
            || match composite::ConnectionExt::composite_name_window_pixmap(conn, window, pixmap) {
                Ok(cookie) => cookie.check().is_ok(),
                Err(_) => false,
            };
        let mut redirected = false;
        let mut named = name_pixmap();
        if !named {
            redirected = match composite::ConnectionExt::composite_redirect_window(
                conn,
                window,
                composite::Redirect::AUTOMATIC,
            ) {
                Ok(cookie) => cookie.check().is_ok(),
                Err(_) => false,
            };
            if redirected {
                named = name_pixmap();
            }
        }
        if !named {
            if redirected {
                let _ = composite::ConnectionExt::composite_unredirect_window(
                    conn,
                    window,
                    composite::Redirect::AUTOMATIC,
                );
            }
            return Err(HelperError::new(
                "capture_failed",
                "XComposite NameWindowPixmap failed",
            ));
        }
        let shm_image = if self.shm {
            self.capture_drawable_shm(pixmap, 0, 0, gw, gh, depth).ok()
        } else {
            None
        };
        let image = match shm_image {
            Some(image) => image,
            None => self.capture_drawable_get_image(pixmap, 0, 0, gw, gh)?,
        };
        let _ = conn.free_pixmap(pixmap);
        if redirected {
            let _ = composite::ConnectionExt::composite_unredirect_window(
                conn,
                window,
                composite::Redirect::AUTOMATIC,
            );
        }
        let _ = conn.flush();
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: gx as f64,
                y: gy as f64,
                width: gw as f64,
                height: gh as f64,
            },
        })
    }

    fn capture_window_fallback(
        &mut self,
        gx: i32,
        gy: i32,
        gw: u32,
        gh: u32,
    ) -> Result<CapturedFrame, HelperError> {
        let full = self.capture()?;
        let img_w = full.image.width() as i32;
        let img_h = full.image.height() as i32;
        let x = gx.clamp(0, img_w.saturating_sub(1)) as u32;
        let y = gy.clamp(0, img_h.saturating_sub(1)) as u32;
        let w = (gw as i32).min(img_w - x as i32).max(1) as u32;
        let h = (gh as i32).min(img_h - y as i32).max(1) as u32;
        let cropped = crop_imm(&full.image, x, y, w, h).to_image();
        Ok(CapturedFrame {
            image: cropped,
            bounds: ScreenBounds {
                x: x as f64,
                y: y as f64,
                width: w as f64,
                height: h as f64,
            },
        })
    }

    fn find_window_for_app(&self, selector: &str) -> Result<Option<xproto::Window>, HelperError> {
        let mut best: Option<(xproto::Window, u64)> = None;
        for win in self.client_windows()? {
            if !self.window_matches_selector(win, selector) {
                continue;
            }
            if let Ok((_, _, w, h)) = self.window_geometry_root(win) {
                let area = w as u64 * h as u64;
                if area > 0 && best.is_none_or(|(_, best_area)| area > best_area) {
                    best = Some((win, area));
                }
            }
        }
        Ok(best.map(|(win, _)| win))
    }

    fn active_window(&self) -> Option<xproto::Window> {
        let (conn, _) = self.connection().ok()?;
        let root = self.root().ok()?;
        let atom = conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        conn.get_property(false, root, atom, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()
            .and_then(|mut values| values.next())
            .filter(|id| *id != 0)
    }

    fn find_window_at_point(&self, x: f64, y: f64) -> Result<Option<xproto::Window>, HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let mut current = root;
        for _ in 0..16 {
            let tree = conn
                .query_tree(current)
                .map_err(|e| HelperError::new("x11_failed", format!("query_tree: {e}")))?
                .reply()
                .map_err(|e| HelperError::new("x11_failed", format!("query_tree reply: {e}")))?;
            let mut found = None;
            for child in tree.children.into_iter().rev() {
                if let Ok((cx, cy, cw, ch)) = self.window_geometry_root(child) {
                    if x >= cx as f64
                        && x < (cx as f64 + cw as f64)
                        && y >= cy as f64
                        && y < (cy as f64 + ch as f64)
                    {
                        found = Some(child);
                        break;
                    }
                }
            }
            match found {
                Some(child) => current = child,
                None => break,
            }
        }
        if current == root {
            Ok(None)
        } else {
            Ok(Some(current))
        }
    }

    fn resolve_target_window(
        &self,
        app: Option<&str>,
        point: Option<(f64, f64)>,
        window_id: Option<&str>,
    ) -> Result<Option<xproto::Window>, HelperError> {
        if let Some(raw_id) = window_id.map(str::trim).filter(|id| !id.is_empty()) {
            let parsed = raw_id
                .strip_prefix("0x")
                .or_else(|| raw_id.strip_prefix("0X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| raw_id.parse::<u32>().ok())
                .ok_or_else(|| {
                    HelperError::new("bad_request", format!("invalid X11 windowId: {raw_id}"))
                })?;
            return Ok(Some(parsed));
        }
        if let Some(selector) = app.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(win) = self.find_window_for_app(selector)? {
                return Ok(Some(win));
            }
            return Ok(None);
        }
        if let Some((x, y)) = point {
            if let Some(win) = self.find_window_at_point(x, y)? {
                return Ok(Some(win));
            }
        }
        Ok(self.active_window())
    }

    fn translate_to_window(
        &self,
        win: xproto::Window,
        x: f64,
        y: f64,
    ) -> Result<(i16, i16), HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let reply = conn
            .translate_coordinates(root, win, x.round() as i16, y.round() as i16)
            .map_err(|e| HelperError::new("x11_failed", format!("translate_coordinates: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("translate reply: {e}")))?;
        Ok((reply.dst_x, reply.dst_y))
    }

    fn send_x11_event<E: Into<[u8; 32]>>(
        &self,
        win: xproto::Window,
        event: E,
    ) -> Result<(), HelperError> {
        let (conn, _) = self.connection()?;
        xproto::send_event(conn, false, win, EventMask::NO_EVENT, event)
            .map_err(|e| HelperError::new("x11_failed", format!("XSendEvent: {e}")))?;
        conn.flush()
            .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))
    }

    fn send_button_event(
        &self,
        win: xproto::Window,
        press: bool,
        button: u8,
        x: f64,
        y: f64,
        state: u16,
    ) -> Result<(), HelperError> {
        let root = self.root()?;
        let (ex, ey) = self.translate_to_window(win, x, y)?;
        let ev = xproto::ButtonPressEvent {
            response_type: if press {
                xproto::BUTTON_PRESS_EVENT
            } else {
                xproto::BUTTON_RELEASE_EVENT
            },
            detail: button,
            sequence: 0,
            time: 0,
            root,
            event: win,
            child: 0,
            root_x: x.round() as i16,
            root_y: y.round() as i16,
            event_x: ex,
            event_y: ey,
            state: xproto::KeyButMask::from(state),
            same_screen: true,
        };
        self.send_x11_event(win, ev)
    }

    fn send_motion_event(
        &self,
        win: xproto::Window,
        x: f64,
        y: f64,
        state: u16,
    ) -> Result<(), HelperError> {
        let root = self.root()?;
        let (ex, ey) = self.translate_to_window(win, x, y)?;
        let ev = xproto::MotionNotifyEvent {
            response_type: xproto::MOTION_NOTIFY_EVENT,
            detail: xproto::Motion::NORMAL,
            sequence: 0,
            time: 0,
            root,
            event: win,
            child: 0,
            root_x: x.round() as i16,
            root_y: y.round() as i16,
            event_x: ex,
            event_y: ey,
            state: xproto::KeyButMask::from(state),
            same_screen: true,
        };
        self.send_x11_event(win, ev)
    }

    fn send_x11_key_event(
        &self,
        win: xproto::Window,
        press: bool,
        keycode: u8,
        state: u16,
    ) -> Result<(), HelperError> {
        let root = self.root()?;
        let ev = xproto::KeyPressEvent {
            response_type: if press {
                xproto::KEY_PRESS_EVENT
            } else {
                xproto::KEY_RELEASE_EVENT
            },
            detail: keycode,
            sequence: 0,
            time: 0,
            root,
            event: win,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: xproto::KeyButMask::from(state),
            same_screen: true,
        };
        self.send_x11_event(win, ev)
    }

    /// Send a whole text run's key events directly to `win` without the old
    /// per-character 15ms sleep. Shifted keysyms set the shift state bit (same
    /// as the previous single-keysym directed path); unmapped keysyms reuse a
    /// spare keycode restored at the end.
    fn type_keysyms_directed(
        &self,
        win: xproto::Window,
        keysyms: &[u32],
    ) -> Result<(), HelperError> {
        if keysyms.is_empty() {
            return Ok(());
        }
        let mapping = self.key_mapping()?;
        let spare = mapping
            .rows
            .iter()
            .position(|row| row.iter().all(|ks| *ks == 0));
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let mut pending = 0usize;
        let mut spare_state: Option<(u8, Vec<u32>)> = None;
        let result = (|| -> Result<(), HelperError> {
            for &keysym in keysyms {
                if let Some((keycode, shift)) = mapping.find(keysym) {
                    let state = if shift { 1 } else { 0 };
                    queue_x11_key_event(conn, root, win, true, keycode, state)?;
                    queue_x11_key_event(conn, root, win, false, keycode, state)?;
                } else {
                    let spare_index = spare.ok_or_else(|| {
                        HelperError::new(
                            "x11_failed",
                            "No spare X11 keycode is available to type an unmapped keysym",
                        )
                    })?;
                    let keycode = mapping.min_keycode.wrapping_add(spare_index as u8);
                    let original = mapping.rows[spare_index].clone();
                    if spare_state.is_none() {
                        spare_state = Some((keycode, original));
                    }
                    let mut remapped = vec![0u32; mapping.per_keycode];
                    remapped[0] = keysym;
                    conn.change_keyboard_mapping(1, keycode, mapping.per_keycode as u8, &remapped)
                        .map_err(|e| {
                            HelperError::new("x11_failed", format!("change_keyboard_mapping: {e}"))
                        })?;
                    conn.sync()
                        .map_err(|e| HelperError::new("x11_failed", format!("sync keymap: {e}")))?;
                    queue_x11_key_event(conn, root, win, true, keycode, 0)?;
                    queue_x11_key_event(conn, root, win, false, keycode, 0)?;
                    conn.flush()
                        .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
                    std::thread::sleep(Duration::from_millis(5));
                    pending = 0;
                    continue;
                }
                pending += 1;
                if pending >= 32 {
                    conn.flush()
                        .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
                    pending = 0;
                }
            }
            if pending > 0 {
                conn.flush()
                    .map_err(|e| HelperError::new("x11_failed", format!("X11 flush: {e}")))?;
            }
            Ok(())
        })();
        if let Some((keycode, original)) = spare_state {
            let _ = conn.change_keyboard_mapping(1, keycode, mapping.per_keycode as u8, &original);
            let _ = conn.sync();
        }
        result
    }

    fn type_text_via_clipboard_xtest(&self, text: &str) -> bool {
        set_and_verify_x11_clipboard(text) && self.paste_xtest().is_ok()
    }

    /// Paste the verified clipboard contents with XTEST Ctrl+V.
    fn paste_xtest(&self) -> Result<(), HelperError> {
        let mapping = self.key_mapping()?;
        let ctrl = mapping.find(0xffe3).map(|(k, _)| k);
        let v = mapping.find(b'v' as u32).map(|(k, _)| k);
        let (ctrl, v) = match (ctrl, v) {
            (Some(ctrl), Some(v)) => (ctrl, v),
            _ => {
                return Err(HelperError::new(
                    "x11_failed",
                    "X11 keymap has no Ctrl+V keycodes for clipboard paste",
                ))
            }
        };
        self.xtest_input(xproto::KEY_PRESS_EVENT, ctrl, 0, 0)?;
        self.xtest_input(xproto::KEY_PRESS_EVENT, v, 0, 0)?;
        std::thread::sleep(Duration::from_millis(20));
        self.xtest_input(xproto::KEY_RELEASE_EVENT, v, 0, 0)?;
        self.xtest_input(xproto::KEY_RELEASE_EVENT, ctrl, 0, 0)?;
        Ok(())
    }

    /// Paste the verified clipboard contents with directed Ctrl+V events.
    fn paste_directed(&self, win: xproto::Window) -> Result<(), HelperError> {
        let mapping = self.key_mapping()?;
        let ctrl = mapping.find(0xffe3).map(|(k, _)| k);
        let v = mapping.find(b'v' as u32).map(|(k, _)| k);
        let (ctrl, v) = match (ctrl, v) {
            (Some(ctrl), Some(v)) => (ctrl, v),
            _ => {
                return Err(HelperError::new(
                    "x11_failed",
                    "X11 keymap has no Ctrl+V keycodes for clipboard paste",
                ))
            }
        };
        let ctrl_state = 1 << 2;
        self.send_x11_key_event(win, true, ctrl, 0)?;
        self.send_x11_key_event(win, true, v, ctrl_state)?;
        self.send_x11_key_event(win, false, v, ctrl_state)?;
        self.send_x11_key_event(win, false, ctrl, 0)?;
        Ok(())
    }

    fn modifier_state(names: &[&str]) -> u16 {
        let mut state = 0u16;
        for name in names {
            match *name {
                "shift" => state |= 1 << 0,
                "ctrl" | "control" => state |= 1 << 2,
                "alt" | "option" => state |= 1 << 3,
                "cmd" | "super" | "meta" | "win" => state |= 1 << 6,
                _ => {}
            }
        }
        state
    }
}

impl X11Backend {
    fn capture_window_by_id(
        &mut self,
        window: xproto::Window,
    ) -> Result<CapturedFrame, HelperError> {
        let (gx, gy, gw, gh) = self.window_geometry_root(window)?;
        let (screen_w, screen_h) = self.root_size()?;
        if screen_w == 0 || screen_h == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "X11 root window has zero size",
            ));
        }
        let gx_end = gx as i64 + gw as i64;
        let gy_end = gy as i64 + gh as i64;
        let in_bounds = gw > 0
            && gh > 0
            && gx_end > 0
            && gy_end > 0
            && gx < screen_w as i32
            && gy < screen_h as i32;
        let occluded = self.window_is_occluded(window, gx, gy, gw, gh);
        if occluded && self.composite && gw > 0 && gh > 0 {
            if let Ok(frame) = self.capture_window_composite(window, gx, gy, gw, gh) {
                self.last_window_capture = Some(WindowCaptureReport {
                    visible_only: false,
                    occluded,
                    composite_used: true,
                    shm_used: self.shm,
                });
                return Ok(frame);
            }
        }
        if occluded && !self.composite {
            eprintln!(
                "future-computer-use-helper: X11 XComposite extension unavailable; occluded window capture returns visible root pixels only"
            );
        }
        if in_bounds {
            let (x, y, w, h) = clip_capture_region(gx, gy, gw, gh, screen_w, screen_h);
            if let Ok(frame) = self.capture_region_frame(x, y, w, h) {
                self.last_window_capture = Some(WindowCaptureReport {
                    visible_only: true,
                    occluded,
                    composite_used: false,
                    shm_used: self.shm,
                });
                return Ok(frame);
            }
        }
        // Zero/out-of-range geometry, or a failed region read: preserve the
        // previous full-root capture plus crop behavior.
        let frame = self.capture_window_fallback(gx, gy, gw, gh)?;
        self.last_window_capture = Some(WindowCaptureReport {
            visible_only: true,
            occluded,
            composite_used: false,
            shm_used: self.shm,
        });
        Ok(frame)
    }

    fn click_directed_target(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(window) = self.resolve_target_window(app, Some((x, y)), window_id)? else {
            return Ok(false);
        };
        let button_number = x11_button_number(button);
        for i in 0..count.max(1) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            self.send_button_event(window, true, button_number, x, y, 0)?;
            std::thread::sleep(Duration::from_millis(25));
            self.send_button_event(window, false, button_number, x, y, 0)?;
        }
        Ok(true)
    }

    fn drag_directed_target(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(window) = self.resolve_target_window(app, Some((x1, y1)), window_id)? else {
            return Ok(false);
        };
        self.send_motion_event(window, x1, y1, 0)?;
        self.send_button_event(window, true, 1, x1, y1, 0)?;
        let steps = 15;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = x1 + (x2 - x1) * t;
            let y = y1 + (y2 - y1) * t;
            self.send_motion_event(window, x, y, 1 << 8)?;
            std::thread::sleep(Duration::from_millis(12));
        }
        self.send_button_event(window, false, 1, x2, y2, 0)?;
        Ok(true)
    }

    fn scroll_directed_target(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(window) = self.resolve_target_window(app, point, window_id)? else {
            return Ok(false);
        };
        let (sx, sy) = if let Some((x, y)) = point {
            (x, y)
        } else {
            let (gx, gy, gw, gh) = self.window_geometry_root(window)?;
            (gx as f64 + gw as f64 / 2.0, gy as f64 + gh as f64 / 2.0)
        };
        let notches = |delta: i32| -> u32 {
            if delta == 0 {
                0
            } else {
                ((delta.abs() as f64) / 100.0).round().clamp(1.0, 50.0) as u32
            }
        };
        if dy != 0 {
            let button = if dy > 0 { 4 } else { 5 };
            for _ in 0..notches(dy) {
                self.send_button_event(window, true, button, sx, sy, 0)?;
                self.send_button_event(window, false, button, sx, sy, 0)?;
            }
        }
        if dx != 0 {
            let button = if dx > 0 { 7 } else { 6 };
            for _ in 0..notches(dx) {
                self.send_button_event(window, true, button, sx, sy, 0)?;
                self.send_button_event(window, false, button, sx, sy, 0)?;
            }
        }
        Ok(true)
    }

    fn type_directed_target(
        &mut self,
        text: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(window) = self.resolve_target_window(app, None, window_id)? else {
            return Ok(false);
        };
        let keysyms = x11_text_keysyms(text);
        if keysyms.is_empty() {
            return Ok(true);
        }
        if should_try_x11_clipboard(text)
            && set_and_verify_x11_clipboard(text)
            && self.paste_directed(window).is_ok()
        {
            return Ok(true);
        }
        self.type_keysyms_directed(window, &keysyms)?;
        Ok(true)
    }

    fn key_directed_target(
        &mut self,
        combo: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(window) = self.resolve_target_window(app, None, window_id)? else {
            return Ok(false);
        };
        let (modifier_names, key) = parse_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mapping = self.key_mapping()?;
        let mut modifier_codes = Vec::new();
        for modifier in &modifier_names {
            let keysym = keysym_for_modifier(modifier).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier in combo: {combo}"))
            })?;
            let (code, _) = mapping.find(keysym).ok_or_else(|| {
                HelperError::new("x11_failed", format!("X11 keymap has no {modifier} key"))
            })?;
            modifier_codes.push(code);
        }
        let (key_code, key_shift) = mapping.find(key).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mut state = Self::modifier_state(&modifier_names);
        if key_shift && !modifier_names.contains(&"shift") {
            state |= 1;
        }
        for code in &modifier_codes {
            self.send_x11_key_event(window, true, *code, 0)?;
        }
        if key_shift && !modifier_names.contains(&"shift") {
            if let Some((shift_code, _)) = mapping.find(0xffe1) {
                self.send_x11_key_event(window, true, shift_code, 0)?;
            }
        }
        self.send_x11_key_event(window, true, key_code, state)?;
        std::thread::sleep(Duration::from_millis(20));
        self.send_x11_key_event(window, false, key_code, state)?;
        if key_shift && !modifier_names.contains(&"shift") {
            if let Some((shift_code, _)) = mapping.find(0xffe1) {
                self.send_x11_key_event(window, false, shift_code, 0)?;
            }
        }
        for code in modifier_codes.iter().rev() {
            self.send_x11_key_event(window, false, *code, 0)?;
        }
        Ok(true)
    }
}

impl Backend for X11Backend {
    fn set_request_context(&mut self, session_id: Option<&str>, _request_id: Option<&str>) {
        switch_linux_ax_session(
            &mut self.ax_elements,
            &mut self.ax_session,
            &mut self.ax_sessions,
            session_id.unwrap_or(""),
        );
    }

    fn platform(&self) -> &'static str {
        "linux"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let (w, h) = self.screen_size()?;
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: w as i32,
            screen_height: h as i32,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        let (conn, _) = self.connection()?;
        let root = self.root()?;
        let atoms = conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")
            .map_err(|e| HelperError::new("x11_failed", format!("intern _NET_ACTIVE_WINDOW: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("_NET_ACTIVE_WINDOW reply: {e}")))?
            .atom;
        let active_atom = atoms;
        let active_reply = conn
            .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
            .map_err(|e| HelperError::new("x11_failed", format!("_NET_ACTIVE_WINDOW: {e}")))?
            .reply()
            .map_err(|e| {
                HelperError::new("x11_failed", format!("_NET_ACTIVE_WINDOW reply: {e}"))
            })?;
        let active = active_reply
            .value32()
            .and_then(|mut vals| vals.next())
            .unwrap_or(0);
        if active == 0 {
            return Ok(json!({"app": "", "bundleId": "", "pid": 0}));
        }
        let pid_atom = conn
            .intern_atom(false, b"_NET_WM_PID")
            .map_err(|e| HelperError::new("x11_failed", format!("intern _NET_WM_PID: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("intern reply: {e}")))?
            .atom;
        let pid_reply = conn
            .get_property(false, active, pid_atom, AtomEnum::CARDINAL, 0, 1)
            .map_err(|e| HelperError::new("x11_failed", format!("_NET_WM_PID: {e}")))?
            .reply()
            .map_err(|e| HelperError::new("x11_failed", format!("_NET_WM_PID reply: {e}")))?;
        let pid = pid_reply
            .value32()
            .and_then(|mut vals| vals.next())
            .unwrap_or(0);
        if pid == 0 {
            return Ok(json!({"app": "", "bundleId": "", "pid": 0}));
        }
        let proc_dir = format!("/proc/{pid}");
        let comm = std::fs::read_to_string(format!("{proc_dir}/comm"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let exe = std::fs::read_link(format!("{proc_dir}/exe"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .unwrap_or_default();
        let app = if comm.is_empty() { exe.clone() } else { comm };
        let bundle = if exe.is_empty() { app.clone() } else { exe };
        Ok(json!({
            "app": app,
            "bundleId": bundle,
            "pid": pid,
        }))
    }

    fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
        if self.damage.is_none() {
            if timeout_ms > 0 {
                std::thread::sleep(Duration::from_millis(timeout_ms as u64));
            }
            return false;
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        loop {
            match self.drain_damage() {
                Ok(true) => return true,
                Ok(false) => {}
                Err(()) => {
                    self.disable_damage();
                    return Self::sleep_remaining(deadline);
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining_ms = deadline
                .saturating_duration_since(now)
                .as_micros()
                .div_ceil(1000)
                .min(i32::MAX as u128) as i32;
            let fd = match self.connection.as_ref() {
                Some((conn, _)) => conn.stream().as_raw_fd(),
                None => {
                    self.disable_damage();
                    return Self::sleep_remaining(deadline);
                }
            };
            match poll_fd_readable(fd, remaining_ms) {
                PollOutcome::Readable | PollOutcome::Interrupted => continue,
                PollOutcome::Timeout => match self.drain_damage() {
                    Ok(true) => return true,
                    Ok(false) => {
                        if Instant::now() >= deadline {
                            return false;
                        }
                    }
                    Err(()) => {
                        self.disable_damage();
                        return Self::sleep_remaining(deadline);
                    }
                },
                PollOutcome::Error => {
                    self.disable_damage();
                    return Self::sleep_remaining(deadline);
                }
            }
        }
    }

    fn poll_frame(&mut self) {
        if self.drain_damage().is_err() {
            self.disable_damage();
        }
    }

    fn frame_generation(&self) -> Option<u64> {
        if self.damage.is_some() {
            self.damage_tracker.generation()
        } else {
            None
        }
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        // Commit any queued damage before reading pixels so the generation
        // stored with the cached screenshot matches the frame just captured.
        self.poll_frame();
        let root = self.root()?;
        let geometry = {
            let (conn, _) = self.connection()?;
            conn.get_geometry(root)
                .map_err(|e| HelperError::new("x11_failed", format!("get_geometry: {e}")))?
                .reply()
                .map_err(|e| HelperError::new("x11_failed", format!("get_geometry reply: {e}")))?
        };
        let width = geometry.width as u32;
        let height = geometry.height as u32;
        if width == 0 || height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "X11 root window has zero size",
            ));
        }
        if self.shm {
            match self.capture_drawable_shm(root, 0, 0, width, height, geometry.depth) {
                Ok(image) => {
                    return Ok(CapturedFrame {
                        image,
                        bounds: ScreenBounds {
                            x: 0.0,
                            y: 0.0,
                            width: width as f64,
                            height: height as f64,
                        },
                    });
                }
                Err(error) => {
                    eprintln!(
                        "future-computer-use-helper: X11 MIT-SHM capture failed ({}); falling back to GetImage",
                        error.message
                    );
                    self.shm = false;
                }
            }
        }
        let image = self.capture_drawable_get_image(root, 0, 0, width, height)?;
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        self.move_pointer(x, y)?;
        std::thread::sleep(Duration::from_millis(40));
        self.button(x11_button_number(button), count)
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        self.move_pointer(x1, y1)?;
        std::thread::sleep(Duration::from_millis(50));
        self.xtest_input(xproto::BUTTON_PRESS_EVENT, 1, 0, 0)?;
        std::thread::sleep(Duration::from_millis(30));
        let steps = 15;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = x1 + (x2 - x1) * t;
            let y = y1 + (y2 - y1) * t;
            self.move_pointer(x, y)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        self.xtest_input(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0)?;
        Ok(())
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        if let Some((x, y)) = point {
            self.move_pointer(x, y)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        let notches = |delta: i32| -> u32 {
            if delta == 0 {
                0
            } else {
                ((delta.abs() as f64) / 100.0).round().clamp(1.0, 50.0) as u32
            }
        };
        if dy != 0 {
            let button = if dy > 0 { 4 } else { 5 };
            self.button(button, notches(dy))?;
        }
        if dx != 0 {
            let button = if dx > 0 { 7 } else { 6 };
            self.button(button, notches(dx))?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        let keysyms = x11_text_keysyms(text);
        if keysyms.is_empty() {
            return Ok(());
        }
        if should_try_x11_clipboard(text) && self.type_text_via_clipboard_xtest(text) {
            return Ok(());
        }
        self.type_keysyms_xtest(&keysyms)
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        self.key_combo(combo)
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        let window = self.find_window_for_app(app)?.ok_or_else(|| {
            HelperError::new(
                "app_not_found",
                format!("No X11 window matched application selector: {app}"),
            )
        })?;
        self.capture_window_by_id(window)
    }

    fn click_directed(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.click_directed_target(x, y, button, count, app, None)
    }

    fn drag_directed(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.drag_directed_target(x1, y1, x2, y2, app, None)
    }

    fn scroll_directed(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.scroll_directed_target(point, dy, dx, app, None)
    }

    fn type_directed(&mut self, text: &str, app: Option<&str>) -> Result<bool, HelperError> {
        self.type_directed_target(text, app, None)
    }

    fn key_directed(&mut self, combo: &str, app: Option<&str>) -> Result<bool, HelperError> {
        self.key_directed_target(combo, app, None)
    }

    fn send_key_event(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
    ) -> Result<(), HelperError> {
        let combo = key.trim();
        let (modifier_names, keysym) = parse_combo(combo).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("Unknown key for sendKeyEvent: {key}"),
            )
        })?;
        let mapping = self.key_mapping()?;
        let (key_code, key_shift) = mapping.find(keysym).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("Unknown key for sendKeyEvent: {key}"),
            )
        })?;
        let mut state = Self::modifier_state(&modifier_names) | modifier_mask_for_keysym(keysym);
        if key_shift && !modifier_names.contains(&"shift") {
            state |= 1;
        }
        if let Some(window) = self.resolve_target_window(app, None, None)? {
            return self.send_x11_key_event(window, down, key_code, state);
        }
        let mut active_modifiers = Vec::new();
        for modifier in &modifier_names {
            let modifier_keysym = keysym_for_modifier(modifier).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier in key: {key}"))
            })?;
            let (code, _) = mapping.find(modifier_keysym).ok_or_else(|| {
                HelperError::new("x11_failed", format!("X11 keymap has no {modifier} key"))
            })?;
            active_modifiers.push(code);
        }
        if key_shift && !modifier_names.contains(&"shift") && keysym != 0xffe1 {
            if let Some((shift_code, _)) = mapping.find(0xffe1) {
                active_modifiers.push(shift_code);
            }
        }
        let event_type = if down {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        if down {
            for code in &active_modifiers {
                self.xtest_input(event_type, *code, 0, 0)?;
            }
            self.xtest_input(event_type, key_code, 0, 0)
        } else {
            self.xtest_input(event_type, key_code, 0, 0)?;
            for code in active_modifiers.iter().rev() {
                self.xtest_input(event_type, *code, 0, 0)?;
            }
            Ok(())
        }
    }

    fn ax_available(&self) -> bool {
        true
    }

    fn ax_tree(
        &mut self,
        app: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        let frontmost = self.frontmost().ok();
        let (tree, targets) =
            linux_ax::read_ax_tree(frontmost.as_ref(), app, max_elements, max_depth)?;
        self.ax_elements = targets;
        Ok(tree)
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        linux_ax::invoke(&self.ax_elements, id)
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        linux_ax::select(&self.ax_elements, id)
    }

    fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
        let text = ax_value_text(value)?;
        linux_ax::set_value(&self.ax_elements, id, &text)
    }

    fn ax_perform_action(
        &mut self,
        id: &str,
        action: &str,
        _argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        linux_ax::perform_action(&self.ax_elements, id, action)
    }

    fn ax_select_text(
        &mut self,
        id: &str,
        text: &str,
        prefix: Option<&str>,
        suffix: Option<&str>,
        selection_type: &str,
    ) -> Result<String, HelperError> {
        linux_ax::select_text(&self.ax_elements, id, text, prefix, suffix, selection_type)
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        linux_ax::list_actions(&self.ax_elements, id)
    }
}

/// X11 core pointer button numbers: 1 left, 2 middle, 3 right.
fn x11_button_number(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
    }
}

struct KeyboardRows {
    min_keycode: u8,
    per_keycode: usize,
    rows: Vec<Vec<u32>>,
}

impl KeyboardRows {
    fn find(&self, keysym: u32) -> Option<(u8, bool)> {
        for (index, row) in self.rows.iter().enumerate() {
            if row.first() == Some(&keysym) {
                return Some((self.min_keycode.wrapping_add(index as u8), false));
            }
            if row.get(1) == Some(&keysym) {
                return Some((self.min_keycode.wrapping_add(index as u8), true));
            }
        }
        None
    }
}

pub(crate) fn keysym_for_modifier(modifier: &str) -> Option<u32> {
    Some(match modifier {
        "cmd" | "command" | "super" | "win" => 0xffeb, // Super_L
        "shift" => 0xffe1,                             // Shift_L
        "alt" | "option" => 0xffe9,                    // Alt_L
        "ctrl" | "control" => 0xffe3,                  // Control_L
        _ => return None,
    })
}

fn modifier_mask_for_keysym(keysym: u32) -> u16 {
    match keysym {
        0xffe1 => 1 << 0, // Shift_L
        0xffe3 => 1 << 2, // Control_L
        0xffe9 => 1 << 3, // Alt_L
        0xffeb => 1 << 6, // Super_L
        _ => 0,
    }
}

pub(crate) fn parse_combo(combo: &str) -> Option<(Vec<&str>, u32)> {
    if combo == "+" {
        return Some((vec!["shift"], 0x2b));
    }
    let mut parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
    let key = parts.pop()?.to_ascii_lowercase();
    let modifiers: Vec<&str> = parts
        .into_iter()
        .map(|p| match p.to_ascii_lowercase().as_str() {
            "command" | "cmd" => "cmd",
            "control" | "ctrl" => "ctrl",
            "option" | "alt" => "alt",
            "super" | "win" => "super",
            "shift" => "shift",
            _ => "",
        })
        .collect();
    if modifiers.iter().any(|m| m.is_empty()) {
        return None;
    }
    let keysym = key_name_to_keysym(&key)?;
    Some((modifiers, keysym))
}

fn key_name_to_keysym(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let c = key.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    Some(match key {
        "return" | "enter" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "delete" | "backspace" => 0xff08,
        "left" => 0xff51,
        "right" => 0xff53,
        "up" => 0xff52,
        "down" => 0xff54,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "space" => 0x20,
        "f1" => 0xffbe,
        "f2" => 0xffbf,
        "f3" => 0xffc0,
        "f4" => 0xffc1,
        "f5" => 0xffc2,
        "f6" => 0xffc3,
        "f7" => 0xffc4,
        "f8" => 0xffc5,
        "f9" => 0xffc6,
        "f10" => 0xffc7,
        "f11" => 0xffc8,
        "f12" => 0xffc9,
        "shift" => 0xffe1,
        "ctrl" | "control" => 0xffe3,
        "alt" | "option" => 0xffe9,
        "cmd" | "command" | "super" | "win" => 0xffeb,
        "-" => 0x2d,
        "=" => 0x3d,
        "[" => 0x5b,
        "]" => 0x5d,
        "\\" => 0x5c,
        ";" => 0x3b,
        "'" => 0x27,
        "," => 0x2c,
        "." => 0x2e,
        "/" => 0x2f,
        "`" => 0x60,
        "+" => 0x2b,
        _ => return None,
    })
}

/// Byte size of a ZPixmap buffer for `width` x `height` at `depth`, matching
/// the X11 scanline padding (each row is padded up to a multiple of 4 bytes).
fn shm_image_bytes(width: u32, height: u32, depth: u8) -> Option<usize> {
    if width == 0 || height == 0 || depth == 0 {
        return None;
    }
    let bpp: usize = if depth > 16 {
        4
    } else if depth > 8 {
        2
    } else {
        1
    };
    let row = (width as usize).checked_mul(bpp)?.checked_add(3)? & !3;
    row.checked_mul(height as usize)
}

/// Sample points used to decide whether another top-level window is stacked
/// above a target window: center plus the four quarter points, clamped to the
/// window interior and deduplicated for tiny windows.
fn window_sample_points(gx: i32, gy: i32, gw: u32, gh: u32) -> Vec<(i32, i32)> {
    if gw == 0 || gh == 0 {
        return Vec::new();
    }
    // Sample points are signed screen coordinates. Clamp the interior
    // before casting so a u32 window wider than i32::MAX cannot wrap a
    // positive quarter offset into a negative coordinate.
    let max_coord = i32::MAX as u64;
    let last_x = (gw.saturating_sub(1) as u64).min(max_coord);
    let last_y = (gh.saturating_sub(1) as u64).min(max_coord);
    let w = gw as u64;
    let h = gh as u64;
    let offsets = [
        (w / 2, h / 2),
        (w / 4, h / 4),
        ((w * 3) / 4, h / 4),
        (w / 4, (h * 3) / 4),
        ((w * 3) / 4, (h * 3) / 4),
    ];
    let mut points = Vec::with_capacity(offsets.len());
    for (ox, oy) in offsets {
        let ox = ox.min(last_x) as i32;
        let oy = oy.min(last_y) as i32;
        let point = (gx.saturating_add(ox), gy.saturating_add(oy));
        if !points.contains(&point) {
            points.push(point);
        }
    }
    points
}

fn x11_text_keysyms(text: &str) -> Vec<u32> {
    let mut out = Vec::with_capacity(text.chars().count());
    for ch in text.chars() {
        let keysym = match ch {
            '\n' | '\r' => 0xff0d,
            '\t' => 0xff09,
            '\0' => continue,
            _ => {
                let cp = ch as u32;
                if cp <= 0xff {
                    cp
                } else {
                    0x0100_0000 | cp
                }
            }
        };
        out.push(keysym);
    }
    out
}

/// Smallest text length worth putting on the clipboard and pasting instead of
/// synthesizing key events. Kept low enough for paragraphs/paths, high enough
/// that short strings never touch the user's clipboard.
const X11_CLIPBOARD_MIN_CHARS: usize = 32;

fn should_try_x11_clipboard(text: &str) -> bool {
    let enabled = match std::env::var("FUTURE_CUA_X11_CLIPBOARD") {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    };
    should_try_clipboard(text, enabled)
}

fn should_try_clipboard(text: &str, enabled: bool) -> bool {
    enabled && text.chars().count() >= X11_CLIPBOARD_MIN_CHARS
}

fn clipboard_content_matches(expected: &str, actual: &[u8]) -> bool {
    actual == expected.as_bytes()
}

/// Feed `input` to a short-lived helper process (xclip/xsel for clipboard
/// ownership) with a bounded wait; the process is killed if it does not exit.
fn run_input_with_timeout(program: &str, args: &[&str], input: &[u8], timeout: Duration) -> bool {
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    if let Some(mut stdin) = child.stdin.take() {
        let data = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
}

/// Read a helper process's stdout (clipboard verification) with a bounded wait.
fn run_capture_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break None,
        }
    };
    let bytes = reader.join().ok()?;
    status.filter(|status| status.success()).map(|_| bytes)
}

/// Set the X11 clipboard with xclip (falling back to xsel) and read it back;
/// only an exact byte-for-byte match counts as verified so the caller can
/// safely paste a long text run without losing characters.
fn set_and_verify_x11_clipboard(text: &str) -> bool {
    const CLIPBOARD_TIMEOUT: Duration = Duration::from_millis(800);
    let input = text.as_bytes();
    let set = run_input_with_timeout(
        "xclip",
        &["-selection", "clipboard", "-i"],
        input,
        CLIPBOARD_TIMEOUT,
    ) || run_input_with_timeout(
        "xsel",
        &["--clipboard", "--input"],
        input,
        CLIPBOARD_TIMEOUT,
    );
    if !set {
        return false;
    }
    let actual = run_capture_with_timeout(
        "xclip",
        &["-selection", "clipboard", "-o"],
        CLIPBOARD_TIMEOUT,
    )
    .or_else(|| run_capture_with_timeout("xsel", &["--clipboard", "--output"], CLIPBOARD_TIMEOUT));
    actual.is_some_and(|bytes| clipboard_content_matches(text, &bytes))
}

/// Queue a KeyPress/KeyRelease XSendEvent request without flushing, so a long
/// directed text run can batch its flush.
fn queue_x11_key_event(
    conn: &RustConnection,
    root: xproto::Window,
    win: xproto::Window,
    press: bool,
    keycode: u8,
    state: u16,
) -> Result<(), HelperError> {
    let ev = xproto::KeyPressEvent {
        response_type: if press {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        },
        detail: keycode,
        sequence: 0,
        time: 0,
        root,
        event: win,
        child: 0,
        root_x: 0,
        root_y: 0,
        event_x: 0,
        event_y: 0,
        state: xproto::KeyButMask::from(state),
        same_screen: true,
    };
    xproto::send_event(conn, false, win, EventMask::NO_EVENT, ev)
        .map_err(|e| HelperError::new("x11_failed", format!("XSendEvent: {e}")))?;
    Ok(())
}

fn decode_x11_image(
    conn: &RustConnection,
    screen_idx: usize,
    depth: u8,
    visual_id: u32,
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<image::RgbaImage, HelperError> {
    let screen = &conn.setup().roots[screen_idx];
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == visual_id)
        .cloned();
    let (red_mask, green_mask, blue_mask) = match visual {
        Some(v) => (v.red_mask, v.green_mask, v.blue_mask),
        None => {
            // Standard 24/32-bit TrueColor fallback.
            if depth == 24 || depth == 32 {
                (0x00ff0000, 0x0000ff00, 0x000000ff)
            } else {
                return Err(HelperError::new(
                    "capture_failed",
                    format!("unsupported X11 visual/depth {depth}"),
                ));
            }
        }
    };
    let byte_order = conn.setup().image_byte_order;
    x11_pixels_to_rgba(
        data,
        width,
        height,
        depth,
        byte_order,
        [red_mask, green_mask, blue_mask],
    )
    .ok_or_else(|| HelperError::new("capture_failed", "unexpected X11 image buffer size"))
}

/// Clip a root-relative window rectangle to the root screen while preserving
/// the bounds mapping the previous crop-from-full-screen implementation used
/// (at least 1x1, pinned to the last edge pixel when the window is off-screen).
fn clip_capture_region(
    gx: i32,
    gy: i32,
    gw: u32,
    gh: u32,
    screen_w: u32,
    screen_h: u32,
) -> (u32, u32, u32, u32) {
    let max_x = screen_w.saturating_sub(1) as i32;
    let max_y = screen_h.saturating_sub(1) as i32;
    let x = gx.clamp(0, max_x) as u32;
    let y = gy.clamp(0, max_y) as u32;
    let w = (gw as i32).min(screen_w as i32 - x as i32).max(1) as u32;
    let h = (gh as i32).min(screen_h as i32 - y as i32).max(1) as u32;
    (x, y, w, h)
}

fn x11_pixels_to_rgba(
    data: &[u8],
    width: u32,
    height: u32,
    depth: u8,
    byte_order: xproto::ImageOrder,
    masks: [u32; 3],
) -> Option<image::RgbaImage> {
    let [red_mask, green_mask, blue_mask] = masks;
    let bpp = if depth > 16 {
        4
    } else if depth > 8 {
        2
    } else {
        1
    };
    let stride = (width as usize * bpp + 3) & !3;
    if data.len() < stride * height as usize {
        return None;
    }
    let little = byte_order == xproto::ImageOrder::LSB_FIRST;
    let mut out = image::RgbaImage::new(width, height);
    for y in 0..height {
        let row = &data[y as usize * stride..y as usize * stride + width as usize * bpp];
        for x in 0..width {
            let p = &row[x as usize * bpp..x as usize * bpp + bpp];
            let pixel = match bpp {
                4 => {
                    if little {
                        u32::from_le_bytes([p[0], p[1], p[2], p[3]])
                    } else {
                        u32::from_be_bytes([p[0], p[1], p[2], p[3]])
                    }
                }
                2 => {
                    if little {
                        u32::from(u16::from_le_bytes([p[0], p[1]]))
                    } else {
                        u32::from(u16::from_be_bytes([p[0], p[1]]))
                    }
                }
                _ => u32::from(p[0]),
            };
            let r = mask_channel(pixel, red_mask);
            let g = mask_channel(pixel, green_mask);
            let b = mask_channel(pixel, blue_mask);
            out.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    Some(out)
}

fn mask_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    let value = (pixel & mask) >> shift;
    if max == 0 {
        return 0;
    }
    ((value as u64 * 255 + (max as u64 / 2)) / max as u64) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DamageRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl DamageRect {
    fn from_area(area: xproto::Rectangle) -> Self {
        Self {
            x: area.x as i32,
            y: area.y as i32,
            width: area.width as i32,
            height: area.height as i32,
        }
    }

    fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    fn union(&self, other: &Self) -> Self {
        let x1 = self.x.min(other.x);
        let y1 = self.y.min(other.y);
        let x2 = (self.x + self.width).max(other.x + other.width);
        let y2 = (self.y + self.height).max(other.y + other.height);
        Self {
            x: x1,
            y: y1,
            width: x2 - x1,
            height: y2 - y1,
        }
    }
}

/// Coalesces XDamage notifications into frame generations. Any number of
/// damage rectangles drained in one batch advances the generation once, and
/// empty rectangles (no pixel change) are ignored.
#[derive(Debug, Clone)]
struct X11DamageTracker {
    enabled: bool,
    generation: Option<u64>,
    next_generation: u64,
    pending: bool,
    pending_bounds: Option<DamageRect>,
}

impl X11DamageTracker {
    fn enabled() -> Self {
        Self {
            enabled: true,
            generation: Some(0),
            next_generation: 1,
            pending: false,
            pending_bounds: None,
        }
    }

    fn disabled() -> Self {
        Self {
            enabled: false,
            generation: None,
            next_generation: 1,
            pending: false,
            pending_bounds: None,
        }
    }

    fn record(&mut self, rect: DamageRect) -> bool {
        if !self.enabled || rect.is_empty() {
            return false;
        }
        self.pending = true;
        self.pending_bounds = Some(match self.pending_bounds {
            Some(bounds) => bounds.union(&rect),
            None => rect,
        });
        true
    }

    fn commit(&mut self) -> Option<u64> {
        if !self.enabled || !self.pending {
            return None;
        }
        self.pending = false;
        self.pending_bounds = None;
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        self.generation = Some(generation);
        Some(generation)
    }

    fn generation(&self) -> Option<u64> {
        if self.enabled {
            self.generation
        } else {
            None
        }
    }

    fn disable(&mut self) {
        self.enabled = false;
        self.generation = None;
        self.pending = false;
        self.pending_bounds = None;
    }

    #[cfg(test)]
    fn pending_bounds(&self) -> Option<DamageRect> {
        self.pending_bounds
    }
}

impl Drop for X11Backend {
    fn drop(&mut self) {
        self.disable_damage();
    }
}

enum PollOutcome {
    Readable,
    Timeout,
    Interrupted,
    Error,
}

fn poll_fd_readable(fd: RawFd, timeout_ms: i32) -> PollOutcome {
    let mut poll_fd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
    if result > 0 {
        PollOutcome::Readable
    } else if result == 0 {
        PollOutcome::Timeout
    } else {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::Interrupted {
            PollOutcome::Interrupted
        } else {
            PollOutcome::Error
        }
    }
}

/// Linux backend wrapper: X11/XWayland first, then a best-effort Wayland
/// native fallback driven by `grim`/`gnome-screenshot`, `wtype` and `ydotool`.
pub enum LinuxBackend {
    X11(Box<X11Backend>),
    Wayland(WaylandBackend),
}

impl LinuxBackend {
    pub fn new() -> Self {
        let x11 = X11Backend::new();
        if x11.connection.is_some() {
            return Self::X11(Box::new(x11));
        }
        let wayland = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .filter(|v| !v.trim().is_empty());
        if wayland.is_some() {
            Self::Wayland(WaylandBackend::new())
        } else {
            Self::X11(Box::new(x11))
        }
    }
}

impl Default for LinuxBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for LinuxBackend {
    fn set_request_context(&mut self, session_id: Option<&str>, request_id: Option<&str>) {
        match self {
            Self::X11(backend) => backend.set_request_context(session_id, request_id),
            Self::Wayland(backend) => backend.set_request_context(session_id, request_id),
        }
    }

    fn platform(&self) -> &'static str {
        "linux"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        match self {
            Self::X11(b) => b.status(),
            Self::Wayland(b) => b.status(),
        }
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        match self {
            Self::X11(b) => b.frontmost(),
            Self::Wayland(b) => b.frontmost(),
        }
    }

    fn list_windows(&mut self, app: Option<&str>) -> Result<Value, HelperError> {
        match self {
            Self::X11(b) => b.windows_list(app),
            // Wayland has no portable window inventory without a compositor
            // protocol; the shell fallback remains the capture/input path.
            Self::Wayland(_) => Ok(json!([])),
        }
    }

    fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
        match self {
            Self::X11(b) => b.wait_for_new_frame(timeout_ms),
            Self::Wayland(b) => b.wait_for_new_frame(timeout_ms),
        }
    }

    fn poll_frame(&mut self) {
        match self {
            Self::X11(b) => b.poll_frame(),
            Self::Wayland(b) => b.poll_frame(),
        }
    }

    fn frame_generation(&self) -> Option<u64> {
        match self {
            Self::X11(b) => b.frame_generation(),
            Self::Wayland(b) => b.frame_generation(),
        }
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        match self {
            Self::X11(b) => b.capture(),
            Self::Wayland(b) => b.capture(),
        }
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.click(x, y, button, count),
            Self::Wayland(b) => b.click(x, y, button, count),
        }
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.drag(x1, y1, x2, y2),
            Self::Wayland(b) => b.drag(x1, y1, x2, y2),
        }
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.scroll(point, dy, dx),
            Self::Wayland(b) => b.scroll(point, dy, dx),
        }
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.type_text(text),
            Self::Wayland(b) => b.type_text(text),
        }
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.key(combo),
            Self::Wayland(b) => b.key(combo),
        }
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        match self {
            Self::X11(b) => b.capture_window(app),
            Self::Wayland(b) => b.capture_window(app),
        }
    }

    fn capture_window_target(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<CapturedFrame, HelperError> {
        if let Some(raw_id) = window_id.map(str::trim).filter(|id| !id.is_empty()) {
            if let Self::X11(backend) = self {
                let parsed = raw_id
                    .strip_prefix("0x")
                    .or_else(|| raw_id.strip_prefix("0X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| raw_id.parse::<u32>().ok())
                    .ok_or_else(|| {
                        HelperError::new("bad_request", format!("invalid X11 windowId: {raw_id}"))
                    })?;
                return backend.capture_window_by_id(parsed);
            }
        }
        match app.map(str::trim).filter(|value| !value.is_empty()) {
            Some(app) => self.capture_window(app),
            None => self.capture(),
        }
    }

    fn click_directed(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.click_directed(x, y, button, count, app),
            Self::Wayland(b) => b.click_directed(x, y, button, count, app),
        }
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
        match self {
            Self::X11(b) => b.click_directed_target(x, y, button, count, app, window_id),
            Self::Wayland(b) => b.click_directed(x, y, button, count, app),
        }
    }

    fn drag_directed_window(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.drag_directed_target(x1, y1, x2, y2, app, window_id),
            Self::Wayland(b) => b.drag_directed(x1, y1, x2, y2, app),
        }
    }

    fn scroll_directed_window(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.scroll_directed_target(point, dy, dx, app, window_id),
            Self::Wayland(b) => b.scroll_directed(point, dy, dx, app),
        }
    }

    fn type_directed_window(
        &mut self,
        text: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.type_directed_target(text, app, window_id),
            Self::Wayland(b) => b.type_directed(text, app),
        }
    }

    fn key_directed_window(
        &mut self,
        combo: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.key_directed_target(combo, app, window_id),
            Self::Wayland(b) => b.key_directed(combo, app),
        }
    }

    fn drag_directed(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.drag_directed(x1, y1, x2, y2, app),
            Self::Wayland(b) => b.drag_directed(x1, y1, x2, y2, app),
        }
    }

    fn scroll_directed(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.scroll_directed(point, dy, dx, app),
            Self::Wayland(b) => b.scroll_directed(point, dy, dx, app),
        }
    }

    fn type_directed(&mut self, text: &str, app: Option<&str>) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.type_directed(text, app),
            Self::Wayland(b) => b.type_directed(text, app),
        }
    }

    fn key_directed(&mut self, combo: &str, app: Option<&str>) -> Result<bool, HelperError> {
        match self {
            Self::X11(b) => b.key_directed(combo, app),
            Self::Wayland(b) => b.key_directed(combo, app),
        }
    }

    fn send_key_event(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
    ) -> Result<(), HelperError> {
        match self {
            Self::X11(b) => b.send_key_event(key, down, app),
            Self::Wayland(b) => b.send_key_event(key, down, app),
        }
    }

    fn ax_available(&self) -> bool {
        match self {
            Self::X11(b) => b.ax_available(),
            Self::Wayland(_) => true,
        }
    }

    fn ax_tree(
        &mut self,
        app: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        match self {
            Self::X11(b) => b.ax_tree(app, max_elements, max_depth),
            Self::Wayland(b) => b.ax_tree(app, max_elements, max_depth),
        }
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        match self {
            Self::X11(b) => b.ax_invoke(id),
            Self::Wayland(b) => b.ax_invoke(id),
        }
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        match self {
            Self::X11(b) => b.ax_select(id),
            Self::Wayland(b) => b.ax_select(id),
        }
    }

    fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
        match self {
            Self::X11(b) => b.ax_set_value(id, value),
            Self::Wayland(b) => b.ax_set_value(id, value),
        }
    }

    fn ax_perform_action(
        &mut self,
        id: &str,
        action: &str,
        argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        match self {
            Self::X11(b) => b.ax_perform_action(id, action, argument),
            Self::Wayland(b) => b.ax_perform_action(id, action, argument),
        }
    }

    fn ax_select_text(
        &mut self,
        id: &str,
        text: &str,
        prefix: Option<&str>,
        suffix: Option<&str>,
        selection_type: &str,
    ) -> Result<String, HelperError> {
        match self {
            Self::X11(b) => b.ax_select_text(id, text, prefix, suffix, selection_type),
            Self::Wayland(b) => b.ax_select_text(id, text, prefix, suffix, selection_type),
        }
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        match self {
            Self::X11(b) => b.ax_list_actions(id),
            Self::Wayland(b) => b.ax_list_actions(id),
        }
    }
}

pub struct WaylandBackend {
    screen: Option<(u32, u32)>,
    ax_elements: LinuxAxMap,
    ax_session: String,
    ax_sessions: HashMap<String, LinuxAxMap>,
    /// Lazily negotiated RemoteDesktop portal session for pointer/keyboard
    /// input. `None` while not negotiated; `portal_input_failed` latches a
    /// handshake failure so every input action does not pay the timeout again.
    portal_input: Option<crate::backend::linux_wayland_portal::RemoteDesktopSession>,
    portal_input_failed: bool,
}

impl WaylandBackend {
    fn new() -> Self {
        Self {
            screen: None,
            ax_elements: HashMap::new(),
            ax_session: String::new(),
            ax_sessions: HashMap::new(),
            portal_input: None,
            portal_input_failed: false,
        }
    }

    fn portal_input_enabled() -> bool {
        !matches!(
            std::env::var("FUTURE_CUA_WAYLAND_PORTAL_INPUT")
                .ok()
                .as_deref(),
            Some("0") | Some("false") | Some("off")
        )
    }

    /// Try the RemoteDesktop portal for one input action. On failure the
    /// session is dropped and latched off so the existing tool path takes
    /// over without retrying the permission handshake on every character.
    fn with_portal_input(
        &mut self,
        action: impl FnOnce(
            &crate::backend::linux_wayland_portal::RemoteDesktopSession,
        ) -> Result<(), crate::backend::linux_wayland_portal::PortalError>,
    ) -> bool {
        if !Self::portal_input_enabled() || self.portal_input_failed {
            return false;
        }
        if self.portal_input.is_none() {
            match crate::backend::linux_wayland_portal::open_remote_desktop_session() {
                Ok(session) => self.portal_input = Some(session),
                Err(error) => {
                    self.portal_input_failed = true;
                    eprintln!(
                        "future-computer-use-helper: Wayland portal RemoteDesktop input unavailable ({}); using ydotool/wtype fallback",
                        error.summary()
                    );
                    return false;
                }
            }
        }
        let Some(session) = self.portal_input.as_ref() else {
            return false;
        };
        match action(session) {
            Ok(()) => true,
            Err(error) => {
                eprintln!(
                    "future-computer-use-helper: Wayland portal RemoteDesktop input failed ({}); dropping session and using ydotool/wtype fallback",
                    error.summary()
                );
                self.portal_input = None;
                self.portal_input_failed = true;
                false
            }
        }
    }

    fn run_tool(program: &str, args: &[&str]) -> Result<Vec<u8>, HelperError> {
        let output = Command::new(program).args(args).output().map_err(|error| {
            HelperError::new(
                "display_unavailable",
                format!(
                    "Wayland-native sessions require the `{program}` command (install wl-clipboard/wtype/grim/ydotool or enable XWayland): {error}"
                ),
            )
        })?;
        if !output.status.success() {
            return Err(HelperError::new(
                "tool_failed",
                format!(
                    "{program} failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
        Ok(output.stdout)
    }

    fn ydotool(args: &[String]) -> Result<(), HelperError> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        Self::run_tool("ydotool", &refs).map(|_| ())
    }

    fn move_pointer(x: f64, y: f64) -> Result<(), HelperError> {
        let xs = x.round().max(0.0) as i64;
        let ys = y.round().max(0.0) as i64;
        let a = vec![
            "mousemove".to_string(),
            "--absolute".to_string(),
            xs.to_string(),
            ys.to_string(),
        ];
        if Self::ydotool(&a).is_ok() {
            return Ok(());
        }
        let b = vec![
            "mousemove".to_string(),
            "-a".to_string(),
            xs.to_string(),
            ys.to_string(),
        ];
        Self::ydotool(&b)
    }

    fn click_button(button: MouseButton) -> Result<(), HelperError> {
        let code = match button {
            MouseButton::Right => "0xC1",
            MouseButton::Left => "0xC0",
            MouseButton::Middle => "0xC2",
        };
        Self::ydotool(&["click".to_string(), code.to_string()])
    }

    fn portal_button(button: MouseButton) -> u32 {
        use crate::backend::linux_wayland_portal::{
            PORTAL_BUTTON_LEFT, PORTAL_BUTTON_MIDDLE, PORTAL_BUTTON_RIGHT,
        };
        match button {
            MouseButton::Left => PORTAL_BUTTON_LEFT,
            MouseButton::Right => PORTAL_BUTTON_RIGHT,
            MouseButton::Middle => PORTAL_BUTTON_MIDDLE,
        }
    }

    fn pointer_move(&mut self, x: f64, y: f64) -> Result<(), HelperError> {
        let x = x.round().max(0.0);
        let y = y.round().max(0.0);
        if self.with_portal_input(|session| session.notify_pointer_motion_absolute(0, x, y)) {
            return Ok(());
        }
        Self::move_pointer(x, y)
    }

    fn pointer_click(&mut self, button: MouseButton, count: u32) -> Result<(), HelperError> {
        let count = count.max(1);
        let portal_code = Self::portal_button(button);
        if self.with_portal_input(|session| {
            for index in 0..count {
                if index > 0 {
                    std::thread::sleep(Duration::from_millis(20));
                }
                session.notify_pointer_button(portal_code, true)?;
                session.notify_pointer_button(portal_code, false)?;
            }
            Ok(())
        }) {
            return Ok(());
        }
        for index in 0..count {
            if index > 0 {
                std::thread::sleep(Duration::from_millis(70));
            }
            Self::click_button(button)?;
        }
        Ok(())
    }

    /// Legacy Wayland screenshot tools kept as the portal fallback.
    fn capture_with_tools() -> Result<Vec<u8>, HelperError> {
        Self::run_tool("grim", &["-t", "png", "-"])
            .or_else(|_| Self::run_tool("gnome-screenshot", &["-f", "-"]))
            .or_else(|_| Self::run_tool("spectacle", &["-b", "-n", "-o", "-"]))
    }

    /// Capture PNG bytes through the xdg-desktop-portal ScreenCast path,
    /// falling back to the legacy `grim`/`gnome-screenshot`/`spectacle` tools
    /// and reporting why the portal was skipped.
    fn capture_png() -> Result<Vec<u8>, HelperError> {
        use crate::backend::linux_wayland_portal::{
            capture_screen, portal_with_fallback, CaptureSource, PortalError,
        };
        let portal_result = capture_screen();
        let fallback = || {
            Self::capture_with_tools().map_err(|error| PortalError::new(error.code, error.message))
        };
        match portal_with_fallback(|| portal_result.map(|capture| capture.png), fallback) {
            Ok(CaptureSource::Portal(png)) => Ok(png),
            Ok(CaptureSource::Fallback {
                value,
                portal_error,
            }) => {
                eprintln!(
                    "future-computer-use-helper: Wayland portal ScreenCast unavailable ({}); used fallback screenshot tool",
                    portal_error.summary()
                );
                Ok(value)
            }
            Err(failure) => Err(HelperError::new(
                failure.fallback.code,
                format!("Wayland capture failed: {}", failure.summary()),
            )),
        }
    }
}

impl Backend for WaylandBackend {
    fn set_request_context(&mut self, session_id: Option<&str>, _request_id: Option<&str>) {
        switch_linux_ax_session(
            &mut self.ax_elements,
            &mut self.ax_session,
            &mut self.ax_sessions,
            session_id.unwrap_or(""),
        );
    }

    fn platform(&self) -> &'static str {
        "linux"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let (w, h) = self
            .screen
            .or_else(|| {
                self.capture()
                    .ok()
                    .map(|f| (f.image.width(), f.image.height()))
            })
            .unwrap_or((1920, 1080));
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: w as i32,
            screen_height: h as i32,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        Ok(json!({"app": "", "bundleId": "", "pid": 0}))
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        let bytes = Self::capture_png()?;
        let image = image::load_from_memory(&bytes)
            .map_err(|e| {
                HelperError::new("capture_failed", format!("decode Wayland capture: {e}"))
            })?
            .to_rgba8();
        let (width, height) = (image.width(), image.height());
        if width == 0 || height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "Wayland screenshot returned an empty image",
            ));
        }
        self.screen = Some((width, height));
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        self.pointer_move(x, y)?;
        self.pointer_click(button, count)
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        let steps = 15;
        let portal_button = Self::portal_button(MouseButton::Left);
        if self.with_portal_input(|session| {
            session.notify_pointer_motion_absolute(0, x1, y1)?;
            session.notify_pointer_button(portal_button, true)?;
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                session.notify_pointer_motion_absolute(
                    0,
                    x1 + (x2 - x1) * t,
                    y1 + (y2 - y1) * t,
                )?;
            }
            session.notify_pointer_button(portal_button, false)
        }) {
            return Ok(());
        }
        self.pointer_move(x1, y1)?;
        Self::ydotool(&["mousedown".to_string(), "0x40".to_string()])?;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = x1 + (x2 - x1) * t;
            let y = y1 + (y2 - y1) * t;
            std::thread::sleep(Duration::from_millis(15));
            Self::move_pointer(x, y)?;
        }
        Self::ydotool(&["mouseup".to_string(), "0x80".to_string()])?;
        Ok(())
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        if let Some((x, y)) = point {
            self.pointer_move(x, y)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        let v = (dy as f64 / 100.0).round() as i32;
        let h = (dx as f64 / 100.0).round() as i32;
        if v != 0 || h != 0 {
            Self::ydotool(&["wheel".to_string(), v.to_string(), h.to_string()])?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        if text.is_empty() {
            return Ok(());
        }
        if self.with_portal_input(|session| session.type_text(text)) {
            return Ok(());
        }
        let child = Command::new("wtype")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(output) = child.wait_with_output() {
                if output.status.success() {
                    return Ok(());
                }
            }
        }
        Self::ydotool(&["type".to_string(), text.to_string()])
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        if let Some((modifiers, keysym)) = parse_combo(combo) {
            let modifier_keysyms: Option<Vec<u32>> = modifiers
                .iter()
                .map(|name| {
                    let lower = name.to_ascii_lowercase();
                    let normalized = match lower.as_str() {
                        "cmd" | "command" | "super" | "meta" | "win" => "super",
                        "option" => "alt",
                        "control" => "ctrl",
                        other => other,
                    };
                    keysym_for_modifier(normalized)
                })
                .collect();
            if let Some(modifier_keysyms) = modifier_keysyms {
                if self.with_portal_input(|session| {
                    for modifier in &modifier_keysyms {
                        session.notify_keyboard_keysym(*modifier, true)?;
                    }
                    session.notify_keyboard_keysym(keysym, true)?;
                    session.notify_keyboard_keysym(keysym, false)?;
                    for modifier in modifier_keysyms.iter().rev() {
                        session.notify_keyboard_keysym(*modifier, false)?;
                    }
                    Ok(())
                }) {
                    return Ok(());
                }
            }
        }
        let mut parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
        if combo == "+" {
            parts = vec!["shift", "="];
        }
        let key = parts.pop().ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let key_name = wayland_key_name(key).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mut modifiers = Vec::new();
        for part in parts {
            let name = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => "ctrl",
                "shift" => "shift",
                "alt" | "option" => "alt",
                "cmd" | "command" | "super" | "meta" | "win" => "logo",
                _ => {
                    return Err(HelperError::new(
                        "bad_request",
                        format!("Unknown key combo: {combo}"),
                    ))
                }
            };
            modifiers.push(name);
        }
        let mut args = Vec::new();
        for modifier in &modifiers {
            args.push("-M".to_string());
            args.push((*modifier).to_string());
        }
        args.push("-k".to_string());
        args.push(key_name.to_string());
        for modifier in modifiers.iter().rev() {
            args.push("-m".to_string());
            args.push((*modifier).to_string());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        Self::run_tool("wtype", &refs).map(|_| ())
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        let _ = app;
        self.capture()
    }

    fn click_directed(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn drag_directed(
        &mut self,
        _x1: f64,
        _y1: f64,
        _x2: f64,
        _y2: f64,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn scroll_directed(
        &mut self,
        _point: Option<(f64, f64)>,
        _dy: i32,
        _dx: i32,
        _app: Option<&str>,
    ) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn type_directed(&mut self, _text: &str, _app: Option<&str>) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn key_directed(&mut self, _combo: &str, _app: Option<&str>) -> Result<bool, HelperError> {
        Ok(false)
    }

    fn ax_available(&self) -> bool {
        true
    }

    fn ax_tree(
        &mut self,
        app: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        let (tree, targets) = linux_ax::read_ax_tree(None, app, max_elements, max_depth)?;
        self.ax_elements = targets;
        Ok(tree)
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        linux_ax::invoke(&self.ax_elements, id)
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        linux_ax::select(&self.ax_elements, id)
    }

    fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
        let text = ax_value_text(value)?;
        linux_ax::set_value(&self.ax_elements, id, &text)
    }

    fn ax_perform_action(
        &mut self,
        id: &str,
        action: &str,
        _argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        linux_ax::perform_action(&self.ax_elements, id, action)
    }

    fn ax_select_text(
        &mut self,
        id: &str,
        text: &str,
        prefix: Option<&str>,
        suffix: Option<&str>,
        selection_type: &str,
    ) -> Result<String, HelperError> {
        linux_ax::select_text(&self.ax_elements, id, text, prefix, suffix, selection_type)
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        linux_ax::list_actions(&self.ax_elements, id)
    }
}

fn ax_value_text(value: &Value) -> Result<String, HelperError> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(flag.to_string()),
        _ => Err(HelperError::new(
            "bad_request",
            "set_value on Linux expects a string, number, or boolean",
        )),
    }
}

fn wayland_key_name(key: &str) -> Option<&'static str> {
    Some(match key.to_ascii_lowercase().as_str() {
        "return" | "enter" => "Return",
        "tab" => "Tab",
        "escape" | "esc" => "Escape",
        "space" => "space",
        "delete" | "backspace" => "BackSpace",
        "forward_delete" => "Delete",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Prior",
        "pagedown" => "Next",
        "insert" => "Insert",
        "minus" | "-" => "minus",
        "equal" | "=" => "equal",
        "plus" | "+" => "plus",
        "comma" | "," => "comma",
        "period" | "." => "period",
        "slash" | "/" => "slash",
        "backslash" | "\\" => "backslash",
        "semicolon" | ";" => "semicolon",
        "apostrophe" | "'" => "apostrophe",
        "grave" | "`" => "grave",
        "[" => "bracketleft",
        "]" => "bracketright",
        "a" => "a",
        "b" => "b",
        "c" => "c",
        "d" => "d",
        "e" => "e",
        "f" => "f",
        "g" => "g",
        "h" => "h",
        "i" => "i",
        "j" => "j",
        "k" => "k",
        "l" => "l",
        "m" => "m",
        "n" => "n",
        "o" => "o",
        "p" => "p",
        "q" => "q",
        "r" => "r",
        "s" => "s",
        "t" => "t",
        "u" => "u",
        "v" => "v",
        "w" => "w",
        "x" => "x",
        "y" => "y",
        "z" => "z",
        "0" => "0",
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "4" => "4",
        "5" => "5",
        "6" => "6",
        "7" => "7",
        "8" => "8",
        "9" => "9",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_x11_combos_and_keysyms() {
        assert_eq!(parse_combo("ctrl+s"), Some((vec!["ctrl"], b's' as u32)));
        assert_eq!(parse_combo("return"), Some((vec![], 0xff0d)));
        assert_eq!(
            parse_combo("cmd+shift+tab"),
            Some((vec!["cmd", "shift"], 0xff09))
        );
        assert!(parse_combo("ctrl+nope").is_none());
        assert_eq!(keysym_for_modifier("super"), Some(0xffeb));
        assert_eq!(parse_combo("shift"), Some((vec![], 0xffe1)));
        assert_eq!(parse_combo("cmd"), Some((vec![], 0xffeb)));
        assert_eq!(parse_combo("alt+t"), Some((vec!["alt"], b't' as u32)));
        assert_eq!(modifier_mask_for_keysym(0xffe9), 1 << 3);
    }

    #[test]
    fn maps_middle_button_to_x11_button_two() {
        assert_eq!(x11_button_number(MouseButton::Left), 1);
        assert_eq!(x11_button_number(MouseButton::Middle), 2);
        assert_eq!(x11_button_number(MouseButton::Right), 3);
    }

    #[test]
    fn converts_bgrx_x11_pixels_to_rgba() {
        // 2x1 little-endian BGRX pixels: pure red, then pure green.
        let data = vec![0, 0, 255, 0, 0, 255, 0, 0];
        let img = x11_pixels_to_rgba(
            &data,
            2,
            1,
            24,
            xproto::ImageOrder::LSB_FIRST,
            [0x00ff0000, 0x0000ff00, 0x000000ff],
        )
        .unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 255, 0, 255]);
    }

    #[test]
    fn clips_x11_capture_regions_like_full_crop() {
        // Normal in-bounds window preserves position and size.
        assert_eq!(
            clip_capture_region(100, 50, 640, 480, 1920, 1080),
            (100, 50, 640, 480)
        );
        // Partially off the right/bottom edge is truncated to the root.
        assert_eq!(
            clip_capture_region(1800, 1000, 400, 300, 1920, 1080),
            (1800, 1000, 120, 80)
        );
        // Negative origin clamps to 0 while keeping the requested size.
        assert_eq!(
            clip_capture_region(-40, -20, 200, 100, 1920, 1080),
            (0, 0, 200, 100)
        );
        // Zero-size window still yields a 1x1 region at the clamped origin.
        assert_eq!(
            clip_capture_region(300, 200, 0, 0, 1920, 1080),
            (300, 200, 1, 1)
        );
        // Fully off-screen pins to the last root pixel with at least 1x1.
        assert_eq!(
            clip_capture_region(4000, 3000, 100, 100, 1920, 1080),
            (1919, 1079, 1, 1)
        );
    }

    #[test]
    fn coalesces_x11_damage_rects_and_bumps_generation_once() {
        let mut tracker = X11DamageTracker::enabled();
        assert_eq!(tracker.generation(), Some(0));
        assert_eq!(tracker.commit(), None);
        assert!(tracker.record(DamageRect {
            x: 10,
            y: 10,
            width: 20,
            height: 10,
        }));
        assert!(tracker.record(DamageRect {
            x: 50,
            y: 40,
            width: 10,
            height: 10,
        }));
        assert_eq!(
            tracker.pending_bounds(),
            Some(DamageRect {
                x: 10,
                y: 10,
                width: 50,
                height: 40,
            })
        );
        assert_eq!(tracker.commit(), Some(1));
        assert_eq!(tracker.generation(), Some(1));
        assert!(tracker.pending_bounds().is_none());
        assert_eq!(tracker.commit(), None);
        assert_eq!(tracker.generation(), Some(1));
        assert!(tracker.record(DamageRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }));
        assert_eq!(tracker.commit(), Some(2));
        assert_eq!(tracker.generation(), Some(2));
    }

    #[test]
    fn ignores_empty_damage_and_disabled_tracker_has_no_generation() {
        let mut tracker = X11DamageTracker::enabled();
        assert!(!tracker.record(DamageRect {
            x: 5,
            y: 5,
            width: 0,
            height: 10,
        }));
        assert!(!tracker.record(DamageRect {
            x: 5,
            y: 5,
            width: 10,
            height: 0,
        }));
        assert_eq!(tracker.commit(), None);
        assert_eq!(tracker.generation(), Some(0));

        let mut disabled = X11DamageTracker::disabled();
        assert_eq!(disabled.generation(), None);
        assert!(!disabled.record(DamageRect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }));
        assert_eq!(disabled.commit(), None);

        tracker.disable();
        assert_eq!(tracker.generation(), None);
        assert!(!tracker.record(DamageRect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }));
        assert_eq!(tracker.commit(), None);
    }

    #[test]
    fn sizes_shm_images_with_x11_scanline_padding() {
        assert_eq!(shm_image_bytes(1, 1, 24), Some(4));
        assert_eq!(shm_image_bytes(2, 3, 24), Some(24));
        assert_eq!(shm_image_bytes(3, 2, 16), Some(16));
        assert_eq!(shm_image_bytes(3, 1, 8), Some(4));
        assert_eq!(shm_image_bytes(0, 1, 24), None);
        assert_eq!(shm_image_bytes(1, 0, 24), None);
        assert_eq!(shm_image_bytes(1, 1, 0), None);
        assert_eq!(shm_image_bytes(u32::MAX, u32::MAX, 32), None);
    }

    #[test]
    fn samples_window_center_quarters_and_tiny_bounds() {
        assert_eq!(
            window_sample_points(10, 20, 100, 100),
            vec![(60, 70), (35, 45), (85, 45), (35, 95), (85, 95)]
        );
        assert_eq!(window_sample_points(10, 20, 1, 1), vec![(10, 20)]);
        // A 2x2 window has four distinct pixels; all four quarter samples
        // survive deduplication (the center sample repeats the last corner).
        assert_eq!(
            window_sample_points(-4, -8, 2, 2),
            vec![(-3, -7), (-4, -8), (-3, -8), (-4, -7)]
        );
        assert!(window_sample_points(0, 0, 0, 100).is_empty());
        assert!(window_sample_points(0, 0, 100, 0).is_empty());
        let wide = window_sample_points(0, 0, u32::MAX, 10);
        assert!(wide
            .iter()
            .all(|&(x, y)| x >= 0 && y >= 0 && (0..10).contains(&y)));
    }

    #[test]
    fn maps_x11_text_to_keysyms() {
        assert_eq!(
            x11_text_keysyms("a\n\t\u{4e2d}\0é"),
            vec![0x61, 0xff0d, 0xff09, 0x0100_4e2d, 0xe9]
        );
        assert_eq!(x11_text_keysyms("\r"), vec![0xff0d]);
        assert!(x11_text_keysyms("").is_empty());
    }

    #[test]
    fn chooses_x11_clipboard_only_for_long_enabled_text() {
        let short = "a".repeat(X11_CLIPBOARD_MIN_CHARS - 1);
        let threshold = "a".repeat(X11_CLIPBOARD_MIN_CHARS);
        assert!(!should_try_clipboard(&short, true));
        assert!(should_try_clipboard(&threshold, true));
        assert!(!should_try_clipboard(&threshold, false));
        assert!(!should_try_clipboard("", true));
        assert!(should_try_clipboard(
            "中".repeat(X11_CLIPBOARD_MIN_CHARS).as_str(),
            true
        ));
    }

    #[test]
    fn verifies_clipboard_content_byte_exactly() {
        assert!(clipboard_content_matches("hello\nworld", b"hello\nworld"));
        assert!(!clipboard_content_matches("hello", b"hello\n"));
        assert!(!clipboard_content_matches("hello", b"hell"));
        assert!(clipboard_content_matches("", b""));
    }

    #[test]
    fn builds_damage_rect_from_x11_area_and_unions() {
        let area = xproto::Rectangle {
            x: -4,
            y: 8,
            width: 12,
            height: 6,
        };
        let rect = DamageRect::from_area(area);
        assert_eq!(
            rect,
            DamageRect {
                x: -4,
                y: 8,
                width: 12,
                height: 6,
            }
        );
        assert!(!rect.is_empty());
        let union = rect.union(&DamageRect {
            x: 20,
            y: -2,
            width: 4,
            height: 3,
        });
        assert_eq!(
            union,
            DamageRect {
                x: -4,
                y: -2,
                width: 28,
                height: 16,
            }
        );
    }
}
