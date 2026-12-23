use crate::backend::dxgi::{self, DxgiCapture, Refresh};
use crate::backend::{
    ax_line, scaled_dimensions, AxNode, AxTree, Backend, CapturedFrame, ModifierGesture,
    MouseButton, ScaledCapture, ScreenBounds, StatusInfo,
};
use crate::protocol::{HelperError, Permissions};
use image::RgbaImage;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::GUID;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Ole::{
    SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound,
    SafeArrayGetUBound, SafeArrayPutElement,
};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_ARRAY, VT_I4};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_Full, CUIAutomation, IUIAutomation, IUIAutomationCacheRequest,
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
    IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, TextUnit_Character,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId,
    UIA_CalendarControlTypeId, UIA_CheckBoxControlTypeId, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_DataGridControlTypeId, UIA_DataItemControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId,
    UIA_HasKeyboardFocusPropertyId, UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId,
    UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId,
    UIA_PaneControlTypeId, UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_RangeValuePatternId, UIA_RuntimeIdPropertyId, UIA_ScrollBarControlTypeId,
    UIA_SelectionItemPatternId, UIA_SemanticZoomControlTypeId, UIA_SeparatorControlTypeId,
    UIA_SliderControlTypeId, UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId,
    UIA_StatusBarControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TableControlTypeId, UIA_TextControlTypeId, UIA_TextPatternId, UIA_ThumbControlTypeId,
    UIA_TitleBarControlTypeId, UIA_TogglePatternId, UIA_ToolBarControlTypeId,
    UIA_ToolTipControlTypeId, UIA_TreeControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
    UIA_WindowControlTypeId, UIA_CONTROLTYPE_ID, UIA_PATTERN_ID, UIA_PROPERTY_ID,
};
use windows::Win32::UI::Shell::IVirtualDesktopManager;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, HANDLE, HWND, POINT, RECT,
};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CopyEnhMetaFileW, CreateCompatibleDC, CreateDIBSection, CreatePalette, DeleteDC,
    DeleteEnhMetaFile, DeleteObject, GetDC, GetObjectW, ReleaseDC, ScreenToClient, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HENHMETAFILE, HGDIOBJ,
    LOGPALETTE, SRCCOPY,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, ChildWindowFromPointEx, CopyImage, EnumWindows,
    GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics,
    GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
    SendMessageTimeoutW, SetCursorPos, SetForegroundWindow, ShowWindow, WindowFromPoint, CWP_FLAGS,
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GA_ROOT, GUITHREADINFO, IMAGE_BITMAP,
    SMTO_ABORTIFHUNG, SMTO_BLOCK, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    WINDOWPLACEMENT, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_NULL,
};

/// Minimum number of changed grid samples required for a presented frame to
/// count as the post-action repaint. A pointer/focus or small background
/// animation changes far fewer samples than a typical control/window repaint;
/// tiny UI changes fall back to the wait cap instead of returning early on
/// pre-repaint composition frames.
const MIN_POST_ACTION_CHANGED_SAMPLES: usize = 512;

/// Windows helper backend using GDI BitBlt for capture and SendInput for
/// mouse/keyboard injection. The helper process is per-monitor DPI aware so
/// screenshot pixels and screen coordinates stay in physical pixels.
pub struct WindowsBackend {
    /// Reused screen-sized DIB: recreating a 4K DIB for every screenshot costs
    /// ~20ms on Windows, so keep it across captures and only rebuild it when
    /// the screen dimensions change.
    capture_surface: Option<CaptureSurface>,
    /// Preferred DXGI Desktop Duplication path; `None` means either not
    /// initialized yet or unavailable (falls back to GDI).
    dxgi: Option<DxgiCapture>,
    /// Monotonic id of the currently mapped desktop frame, for the
    /// screenshot cache. Only set while DXGI can observe frame changes.
    next_generation: u64,
    current_generation: Option<u64>,
    /// Sampled pixel fingerprint of the frame the current generation refers to.
    generation_signature: Option<u64>,
    /// Screen-space bounds of the top-level window targeted by the latest
    /// input action. Post-action waits watch this window's pixels for the
    /// repaint instead of unrelated windows/animations on the desktop.
    action_target_rect: Option<(i32, i32, i32, i32)>,
    uia: Option<IUIAutomation>,
    ax_elements: HashMap<String, WindowsAxTarget>,
    /// HWND whose tree produced `ax_elements`; used to resolve worker-produced
    /// targets by runtime id without re-walking the tree in-process.
    ax_target_hwnd: Option<usize>,
    /// Stable AutomationId strings mapped to actionable positional ids from
    /// the latest tree, so `invoke("WpfButton")` works across tree refreshes.
    ax_aliases: HashMap<String, Vec<String>>,
    /// Session owning the active AX maps above.
    ax_session: String,
    /// Suspended AX maps for other helper sessions. Switching sessions swaps
    /// these in instead of resolving an id against another session's tree.
    ax_sessions: HashMap<String, WindowsAxSession>,
}

#[derive(Default)]
struct WindowsAxSession {
    elements: HashMap<String, WindowsAxTarget>,
    aliases: HashMap<String, Vec<String>>,
    target_hwnd: Option<usize>,
}

#[derive(Clone)]
struct WindowsAxTarget {
    /// Present for targets built in-process; `None` when the tree/worker
    /// returned only a runtime id that is resolved lazily on action.
    element: Option<IUIAutomationElement>,
    runtime_id: Option<Vec<i32>>,
    role: String,
}

/// Borrowed mapped DXGI frame data for one capture operation.
struct DxgiFrame {
    ptr: *const u8,
    pitch: u32,
    width: u32,
    height: u32,
}

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsBackend {
    pub fn new() -> Self {
        unsafe {
            // Already-set awareness returns FALSE; that is fine.
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            // UI Automation needs COM on the helper thread. Ignore
            // RPC_E_CHANGED_MODE when the process already initialized COM.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        Self {
            capture_surface: None,
            dxgi: None,
            next_generation: 0,
            current_generation: None,
            generation_signature: None,
            action_target_rect: None,
            uia: None,
            ax_elements: HashMap::new(),
            ax_target_hwnd: None,
            ax_aliases: HashMap::new(),
            ax_session: String::new(),
            ax_sessions: HashMap::new(),
        }
    }

    fn switch_ax_session(&mut self, session: &str) {
        let session = session.trim();
        if session == self.ax_session {
            return;
        }
        let previous = std::mem::replace(&mut self.ax_session, session.to_string());
        let old = WindowsAxSession {
            elements: std::mem::take(&mut self.ax_elements),
            aliases: std::mem::take(&mut self.ax_aliases),
            target_hwnd: self.ax_target_hwnd.take(),
        };
        if !old.elements.is_empty() || !old.aliases.is_empty() || old.target_hwnd.is_some() {
            self.ax_sessions.insert(previous, old);
        }
        if self.ax_sessions.len() > 64 {
            if let Some(evict) = self.ax_sessions.keys().find(|key| *key != session).cloned() {
                self.ax_sessions.remove(&evict);
            }
        }
        if let Some(next) = self.ax_sessions.remove(session) {
            self.ax_elements = next.elements;
            self.ax_aliases = next.aliases;
            self.ax_target_hwnd = next.target_hwnd;
        }
    }

    fn remember_window_rect(&mut self, hwnd: HWND) {
        if hwnd.is_null() {
            self.action_target_rect = None;
            return;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rect) } != 0
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            self.action_target_rect = Some((rect.left, rect.top, rect.right, rect.bottom));
        } else {
            self.action_target_rect = None;
        }
    }

    fn remember_foreground_target(&mut self) {
        let hwnd = unsafe { GetForegroundWindow() };
        self.remember_window_rect(hwnd);
    }

    fn remember_target_at_point(&mut self, px: i32, py: i32) {
        unsafe {
            let mut hwnd = WindowFromPoint(POINT { x: px, y: py });
            if !hwnd.is_null() {
                let root = GetAncestor(hwnd, GA_ROOT);
                if !root.is_null() {
                    hwnd = root;
                }
            }
            self.remember_window_rect(hwnd);
        }
    }

    fn mark_new_frame(&mut self) {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.current_generation = Some(self.next_generation);
    }

    fn current_frame_signature(&self) -> Option<u64> {
        let capture = self.dxgi.as_ref()?;
        let (ptr, pitch) = capture.pixels()?;
        Some(dxgi::frame_signature(
            ptr,
            pitch,
            capture.width(),
            capture.height(),
        ))
    }

    fn current_frame_samples(&self) -> Option<Vec<u32>> {
        let capture = self.dxgi.as_ref()?;
        let (ptr, pitch) = capture.pixels()?;
        let width = capture.width() as usize;
        let height = capture.height() as usize;
        let pitch = pitch as usize;
        let mut samples = Vec::with_capacity(width.div_ceil(4) * height.div_ceil(4));
        for y in (0..height).step_by(4) {
            let row = unsafe { ptr.add(y * pitch) };
            for x in (0..width).step_by(4) {
                samples.push(unsafe { (row.add(x * 4) as *const u32).read_unaligned() });
            }
        }
        Some(samples)
    }

    /// Count sampled pixels in the current mapped frame inside the foreground
    /// window that differ from `baseline`, stopping once `limit` changes were
    /// seen. Restricting the comparison to the foreground window ignores
    /// animations in other windows (streaming text, clocks, video) that are
    /// unrelated to the action that triggered the wait.
    fn changed_sample_count(
        &self,
        baseline: &[u32],
        limit: usize,
        changed_bounds: Option<dxgi::RectI>,
    ) -> Option<usize> {
        let capture = self.dxgi.as_ref()?;
        let (ptr, pitch) = capture.pixels()?;
        let width = capture.width() as usize;
        let height = capture.height() as usize;
        let pitch = pitch as usize;
        let cols = width.div_ceil(4);
        let rows = height.div_ceil(4);
        let (mut sx0, mut sx1, mut sy0, mut sy1) = (0usize, cols, 0usize, rows);
        let target_rect = self.action_target_rect.or_else(|| {
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.is_null() {
                return None;
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(hwnd, &mut rect) } != 0
                && rect.right > rect.left
                && rect.bottom > rect.top
            {
                Some((rect.left, rect.top, rect.right, rect.bottom))
            } else {
                None
            }
        });
        let target_rect_set = target_rect.is_some();
        let target_i = target_rect.and_then(|(left, top, right, bottom)| {
            let rect = dxgi::RectI {
                left,
                top,
                right,
                bottom,
            };
            dxgi::sample_grid_bounds(rect, cols, rows).map(|grid| (rect, grid))
        });
        if let Some((_, (a, b, c, d))) = target_i {
            sx0 = a;
            sx1 = b;
            sy0 = c;
            sy1 = d;
        }
        // Restrict the comparison to the DXGI dirty/move region when the
        // frame carried validated rect metadata. The sample grid is rounded
        // outward so every sample touching a changed rect is included; this
        // is a superset, never missing a changed sample and still a valid
        // baseline comparison. When both a target window and changed bounds
        // exist, compare their intersection; a disjoint pair means no sampled
        // change within the target.
        if let Some(bounds) = changed_bounds {
            let region = match target_i {
                Some((target, _)) => match target.intersect(bounds) {
                    Some(intersection) => intersection,
                    None => return Some(0),
                },
                None if target_rect_set => bounds,
                None => bounds,
            };
            match dxgi::sample_grid_bounds(region, cols, rows) {
                Some((a, b, c, d)) => {
                    sx0 = sx0.max(a);
                    sx1 = sx1.min(b);
                    sy0 = sy0.max(c);
                    sy1 = sy1.min(d);
                }
                None => return Some(0),
            }
        }
        let mut changed = 0usize;
        for sy in sy0..sy1 {
            let row = unsafe { ptr.add(sy * 4 * pitch) };
            let base_index = sy * cols;
            for sx in sx0..sx1 {
                let value = unsafe { (row.add(sx * 4 * 4) as *const u32).read_unaligned() };
                if baseline
                    .get(base_index + sx)
                    .is_some_and(|&old| old != value)
                {
                    changed += 1;
                    if changed >= limit {
                        return Some(changed);
                    }
                }
            }
        }
        Some(changed)
    }

    fn drop_dxgi(&mut self) {
        self.dxgi = None;
        self.current_generation = None;
        self.generation_signature = None;
    }

    fn apply_refresh(&mut self, refresh: Refresh) -> bool {
        match refresh {
            Refresh::NewFrame => {
                let signature = self.current_frame_signature();
                let (metadata_trusted, metadata_has_changes) = match self.dxgi.as_ref() {
                    Some(capture) => (
                        capture.has_trusted_change_metadata(),
                        capture.last_change_has_rects(),
                    ),
                    None => (false, false),
                };
                let signature_available = signature.is_some();
                let signature_changed =
                    signature.is_some() && signature != self.generation_signature;
                if !dxgi::frame_requires_refetch(
                    metadata_trusted,
                    metadata_has_changes,
                    signature_available,
                    signature_changed,
                ) {
                    return false;
                }
                self.generation_signature = signature;
                self.mark_new_frame();
                true
            }
            Refresh::Unchanged => false,
            Refresh::Empty => {
                self.current_generation = None;
                self.generation_signature = None;
                false
            }
            Refresh::Lost => {
                self.drop_dxgi();
                false
            }
        }
    }

    /// Poll DXGI for a new frame without waiting and update the generation.
    fn poll_dxgi(&mut self) -> bool {
        if !self.ensure_dxgi() {
            return false;
        }
        let refresh = match self.dxgi.as_mut() {
            Some(capture) => capture.refresh(),
            None => {
                self.current_generation = None;
                return false;
            }
        };
        self.apply_refresh(refresh)
    }

    /// Lazily create DXGI Desktop Duplication for the current screen size.
    fn ensure_dxgi(&mut self) -> bool {
        if self.dxgi.is_some() {
            return true;
        }
        let Ok((width, height)) = Self::screen_size() else {
            self.current_generation = None;
            return false;
        };
        let Some(capture) = DxgiCapture::new(width, height) else {
            self.current_generation = None;
            return false;
        };
        let has_frame = capture.has_frame();
        self.dxgi = Some(capture);
        if has_frame {
            self.generation_signature = self.current_frame_signature();
            self.mark_new_frame();
        } else {
            self.current_generation = None;
            self.generation_signature = None;
        }
        true
    }

    /// Refresh the DXGI duplication state and borrow the mapped BGRA frame.
    /// `None` means the caller should use the GDI fallback for this capture.
    fn dxgi_frame(&mut self) -> Option<DxgiFrame> {
        if !self.ensure_dxgi() {
            return None;
        }
        let refresh = {
            let capture = self.dxgi.as_mut()?;
            capture.refresh()
        };
        if matches!(refresh, Refresh::Empty | Refresh::Lost) {
            let _ = self.apply_refresh(refresh);
            return None;
        }
        let _ = self.apply_refresh(refresh);
        let capture = self.dxgi.as_ref()?;
        let (ptr, pitch) = capture.pixels()?;
        Some(DxgiFrame {
            ptr,
            pitch,
            width: capture.width(),
            height: capture.height(),
        })
    }

    /// Event-driven post-action wait: return as soon as a presented DXGI
    /// frame actually changes the desktop image relative to the pre-action
    /// snapshot, up to `timeout_ms`. A small minimum change threshold ignores
    /// cursor/focus/background noise so the wait does not finish on a frame
    /// presented before the application repaint; changes smaller than the
    /// threshold fall back to waiting out the cap. Falls back to a plain sleep
    /// when DXGI is unavailable so GDI-only sessions keep their settle.
    fn wait_for_frame(&mut self, timeout_ms: u32) -> bool {
        if !self.ensure_dxgi() {
            if timeout_ms > 0 {
                std::thread::sleep(Duration::from_millis(timeout_ms as u64));
            }
            self.current_generation = None;
            self.generation_signature = None;
            return false;
        }
        let baseline_samples = self.current_frame_samples();
        // Accumulated dirty/move bounds since the baseline snapshot. A new
        // frame whose rect metadata is unavailable switches this wait back to
        // full-frame comparison.
        let mut observed_bounds: Option<dxgi::RectI> = None;
        let mut full_frame_compare = false;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait_slice = if remaining.is_zero() {
                0
            } else {
                remaining.as_micros().div_ceil(1000).min(u32::MAX as u128) as u32
            };
            let refresh = match self.dxgi.as_mut() {
                Some(capture) => capture.refresh_with_wait(wait_slice),
                None => {
                    self.current_generation = None;
                    self.generation_signature = None;
                    return false;
                }
            };
            match refresh {
                Refresh::NewFrame => {
                    let signature = self.current_frame_signature();
                    let (metadata_trusted, metadata_has_changes) = match self.dxgi.as_ref() {
                        Some(capture) => (
                            capture.has_trusted_change_metadata(),
                            capture.last_change_has_rects(),
                        ),
                        None => (false, false),
                    };
                    let signature_available = signature.is_some();
                    let signature_changed =
                        signature.is_some() && signature != self.generation_signature;
                    if dxgi::frame_requires_refetch(
                        metadata_trusted,
                        metadata_has_changes,
                        signature_available,
                        signature_changed,
                    ) {
                        self.generation_signature = signature;
                        self.mark_new_frame();
                    }
                    let frame_bounds = self.dxgi.as_ref().and_then(|c| c.changed_bounds());
                    match frame_bounds {
                        Some(bounds) if !full_frame_compare => {
                            observed_bounds = Some(match observed_bounds {
                                Some(current) => current.union(bounds),
                                None => bounds,
                            });
                        }
                        _ => {
                            full_frame_compare = true;
                            observed_bounds = None;
                        }
                    }
                    let compare_bounds = if full_frame_compare {
                        None
                    } else {
                        observed_bounds
                    };
                    let changed = baseline_samples.as_ref().map_or(usize::MAX, |baseline| {
                        self.changed_sample_count(
                            baseline,
                            MIN_POST_ACTION_CHANGED_SAMPLES,
                            compare_bounds,
                        )
                        .unwrap_or(usize::MAX)
                    });
                    if changed >= MIN_POST_ACTION_CHANGED_SAMPLES {
                        return true;
                    }
                    if Instant::now() >= deadline {
                        return false;
                    }
                }
                Refresh::Unchanged => return false,
                Refresh::Empty => {
                    self.current_generation = None;
                    self.generation_signature = None;
                    return false;
                }
                Refresh::Lost => {
                    self.drop_dxgi();
                    return false;
                }
            }
        }
    }

    fn screen_size() -> Result<(i32, i32), HelperError> {
        let width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        if width <= 0 || height <= 0 {
            return Err(HelperError::new(
                "capture_failed",
                "Windows reported a zero-sized screen",
            ));
        }
        Ok((width, height))
    }

    fn virtual_screen() -> Result<(i32, i32, i32, i32), HelperError> {
        let (x, y, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if width <= 0 || height <= 0 {
            return Err(HelperError::new(
                "capture_failed",
                "Windows reported a zero-sized virtual screen",
            ));
        }
        Ok((x, y, width, height))
    }

    fn clamp_to_screen(x: f64, y: f64) -> (i32, i32) {
        let (vx, vy, vw, vh) = Self::virtual_screen().unwrap_or((0, 0, 1920, 1080));
        clamp_point_to_virtual_screen(x, y, vx, vy, vw, vh)
    }
}

struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(std::ptr::null_mut(), self.0);
        }
    }
}

struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.0);
        }
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0 as HGDIOBJ);
        }
    }
}

struct SelectedObject {
    dc: HDC,
    old: HGDIOBJ,
}
impl Drop for SelectedObject {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
        }
    }
}

/// A screen-sized memory DC + DIB with its bitmap selected. Fields are
/// declared in drop order: restore the previous bitmap before deleting the
/// bitmap and DC.
struct CaptureSurface {
    _selected: SelectedObject,
    _bitmap: Bitmap,
    mem_dc: MemDc,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl CaptureSurface {
    fn create(screen_dc: HDC, width: i32, height: i32) -> Result<Self, HelperError> {
        let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
        if mem_dc.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                "CreateCompatibleDC failed while capturing the screen",
            ));
        }
        let mem_dc = MemDc(mem_dc);

        let mut bmi: BITMAPINFO = unsafe { zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height requests a top-down DIB.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(
                mem_dc.0,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            )
        };
        if bitmap.is_null() || bits.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                format!("CreateDIBSection failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        let bitmap = Bitmap(bitmap);
        let old = unsafe { SelectObject(mem_dc.0, bitmap.0 as HGDIOBJ) };
        if old.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                format!("SelectObject failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        Ok(Self {
            _selected: SelectedObject { dc: mem_dc.0, old },
            _bitmap: bitmap,
            mem_dc,
            bits: bits as *mut u8,
            width,
            height,
        })
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), HelperError> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        return Err(HelperError::new(
            "input_failed",
            format!(
                "SendInput sent {sent}/{} events (Win32 error {})",
                inputs.len(),
                unsafe { GetLastError() }
            ),
        ));
    }
    Ok(())
}

fn mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn virtual_key_for_name(key: &str) -> Option<(u16, bool)> {
    let (vk, extended) = match key {
        "return" | "enter" => (VK_RETURN, false),
        "tab" => (VK_TAB, false),
        "escape" | "esc" => (VK_ESCAPE, false),
        "delete" | "forwarddelete" | "deleteforward" => (VK_DELETE, true),
        "backspace" => (VK_BACK, false),
        "insert" => (VK_INSERT, true),
        "left" => (VK_LEFT, true),
        "right" => (VK_RIGHT, true),
        "up" => (VK_UP, true),
        "down" => (VK_DOWN, true),
        "home" => (VK_HOME, true),
        "end" => (VK_END, true),
        "pageup" => (VK_PRIOR, true),
        "pagedown" => (VK_NEXT, true),
        "space" => (VK_SPACE, false),
        "f1" => (VK_F1, false),
        "f2" => (VK_F1 + 1, false),
        "f3" => (VK_F1 + 2, false),
        "f4" => (VK_F1 + 3, false),
        "f5" => (VK_F1 + 4, false),
        "f6" => (VK_F1 + 5, false),
        "f7" => (VK_F1 + 6, false),
        "f8" => (VK_F1 + 7, false),
        "f9" => (VK_F1 + 8, false),
        "f10" => (VK_F1 + 9, false),
        "f11" => (VK_F1 + 10, false),
        "f12" => (VK_F1 + 11, false),
        _ => return None,
    };
    Some((vk, extended))
}

fn char_virtual_key(ch: char) -> Option<(u16, bool, bool, bool)> {
    // Returns (vk, needs_shift, needs_ctrl, needs_alt) using the active layout.
    let encoded = ch as u32;
    if encoded > 0xFFFF {
        return None;
    }
    let scan = unsafe { VkKeyScanW(encoded as u16) };
    if scan == -1 {
        return None;
    }
    let vk = (scan as u16) & 0xff;
    let modifiers = ((scan as u16) >> 8) & 0xff;
    Some((
        vk,
        modifiers & 1 != 0,
        modifiers & 2 != 0,
        modifiers & 4 != 0,
    ))
}

/// Normalize newline sequences the way a textarea expects: Windows text
/// (files, clipboard content) often carries CRLF, and treating `\r` and `\n`
/// as two keystrokes would insert two newlines. Every `\r\n`, lone `\r` and
/// lone `\n` becomes exactly one `\n`. Tabs and all other characters pass
/// through unchanged.
fn normalized_typed_chars(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_combo(combo: &str) -> Option<(Vec<&str>, &str)> {
    if combo == "+" {
        return Some((Vec::new(), "+"));
    }
    // A literal plus key is written as `+` or as a chord ending in `++`
    // (`ctrl++`), which plain splitting would drop as empty segments.
    if let Some(prefix) = combo.strip_suffix("++") {
        let modifiers: Vec<&str> = prefix.split('+').filter(|p| !p.is_empty()).collect();
        return Some((modifiers, "+"));
    }
    // A dangling trailing `+` (`ctrl+`) names no key.
    if combo.ends_with('+') {
        return None;
    }
    let mut parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
    let key = parts.pop()?;
    Some((parts, key))
}

fn modifier_vk(modifier: &str) -> Option<u16> {
    Some(match modifier.to_ascii_lowercase().as_str() {
        "cmd" | "command" | "super" | "meta" | "win" | "windows" => VK_LWIN,
        "shift" => VK_LSHIFT,
        "alt" | "option" => VK_LMENU,
        "ctrl" | "control" => VK_CONTROL,
        _ => return None,
    })
}

fn tap_key(vk: u16, extended: bool) -> Result<(), HelperError> {
    let flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    send_inputs(&[
        key_input(vk, 0, flags),
        key_input(vk, 0, flags | KEYEVENTF_KEYUP),
    ])
}

impl Backend for WindowsBackend {
    fn set_request_context(&mut self, session_id: Option<&str>, _request_id: Option<&str>) {
        self.switch_ax_session(session_id.unwrap_or(""));
    }

    fn platform(&self) -> &'static str {
        "windows"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let (width, height) = Self::screen_size()?;
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: width,
            screen_height: height,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        let raw: HWND = unsafe { GetForegroundWindow() };
        if raw.is_null() {
            return Ok(json!({"app": "", "bundleId": "", "pid": 0}));
        }
        let root = unsafe { GetAncestor(raw, GA_ROOT) };
        let hwnd = if root.is_null() { raw } else { root };
        let mut info = windows_app_info_for_hwnd(hwnd);
        if info
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            return Ok(json!({"app": "", "bundleId": "", "pid": pid}));
        }
        if let Some(object) = info.as_object_mut() {
            let title = windows_window_title(hwnd);
            if !title.trim().is_empty() {
                object.insert("windowTitle".into(), json!(title));
            }
            object.insert("windowId".into(), json!(hwnd_to_id(hwnd)));
        }
        Ok(info)
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        let (screen_x, screen_y, virtual_w, virtual_h) = Self::virtual_screen()?;
        if let Some(frame) = self.dxgi_frame() {
            if screen_x == 0
                && screen_y == 0
                && frame.width == virtual_w as u32
                && frame.height == virtual_h as u32
            {
                // Safety: the mapped staging texture is not refreshed or unmapped
                // until the next call to `dxgi_frame` / drop, and this conversion
                // finishes inside this call.
                let image = dxgi::bgra_to_rgba(frame.ptr, frame.pitch, frame.width, frame.height);
                return Ok(CapturedFrame {
                    image,
                    bounds: ScreenBounds {
                        x: 0.0,
                        y: 0.0,
                        width: frame.width as f64,
                        height: frame.height as f64,
                    },
                });
            }
        }
        self.current_generation = None;
        let width = virtual_w;
        let height = virtual_h;
        let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
        if screen_dc.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                "GetDC(NULL) failed while capturing the screen",
            ));
        }
        let screen_dc = ScreenDc(screen_dc);

        let needs_surface = !matches!(
            self.capture_surface.as_ref(),
            Some(surface) if surface.width == width && surface.height == height
        );
        if needs_surface {
            self.capture_surface = None;
            self.capture_surface = Some(CaptureSurface::create(screen_dc.0, width, height)?);
        }
        let surface = self
            .capture_surface
            .as_mut()
            .expect("capture surface was just created");
        let blt = unsafe {
            BitBlt(
                surface.mem_dc.0,
                0,
                0,
                width,
                height,
                screen_dc.0,
                screen_x,
                screen_y,
                SRCCOPY,
            )
        };
        if blt == 0 {
            return Err(HelperError::new(
                "capture_failed",
                format!("BitBlt failed (Win32 error {})", unsafe { GetLastError() }),
            ));
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| HelperError::new("capture_failed", "screen dimensions overflow"))?;
        let pixels = unsafe { std::slice::from_raw_parts(surface.bits, len) };
        let mut rgba = vec![0u8; len];
        for (src, dst) in pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            // DIB is BGRX; alpha is ignored and set opaque.
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        let image = RgbaImage::from_raw(width as u32, height as u32, rgba).ok_or_else(|| {
            HelperError::new("capture_failed", "could not construct screenshot image")
        })?;
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: screen_x as f64,
                y: screen_y as f64,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn capture_scaled(&mut self, max_edge: u32) -> Option<Result<ScaledCapture, HelperError>> {
        let (screen_x, screen_y, virtual_w, virtual_h) = Self::virtual_screen().ok()?;
        let frame = self.dxgi_frame()?;
        if screen_x != 0
            || screen_y != 0
            || frame.width != virtual_w as u32
            || frame.height != virtual_h as u32
        {
            return None;
        }
        let (target_w, target_h) = scaled_dimensions(frame.width, frame.height, max_edge, false);
        // Safety: same lifetime argument as `capture` above — the converted
        // image is fully owned before any further DXGI call.
        let image = if target_w == frame.width && target_h == frame.height {
            dxgi::bgra_to_rgba(frame.ptr, frame.pitch, frame.width, frame.height)
        } else {
            dxgi::downscale_bgra_to_rgba(
                frame.ptr,
                frame.pitch,
                frame.width,
                frame.height,
                target_w,
                target_h,
            )
        };
        Some(Ok(ScaledCapture {
            image,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: frame.width as f64,
                height: frame.height as f64,
            },
        }))
    }

    fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
        self.wait_for_frame(timeout_ms)
    }

    fn poll_frame(&mut self) {
        let _ = self.poll_dxgi();
    }

    fn frame_generation(&self) -> Option<u64> {
        self.current_generation
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        let (px, py) = Self::clamp_to_screen(x, y);
        self.remember_target_at_point(px, py);
        if unsafe { SetCursorPos(px, py) } == 0 {
            return Err(HelperError::new(
                "input_failed",
                format!("SetCursorPos({px},{py}) failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        // SetCursorPos is synchronous; SendInput's button events are queued
        // after the cursor move and target the new cursor position. Avoid
        // the legacy 35ms sleep here: clicking previously paid 35ms on every
        // single click just to wait for a move that Windows already applied.
        let (down, up) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        for i in 0..count.max(1) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(80));
            }
            send_inputs(&[mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)])?;
        }
        Ok(())
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        let (start_x, start_y) = Self::clamp_to_screen(x1, y1);
        let (end_x, end_y) = Self::clamp_to_screen(x2, y2);
        self.remember_target_at_point(start_x, start_y);
        unsafe {
            SetCursorPos(start_x, start_y);
        }
        std::thread::sleep(Duration::from_millis(40));
        send_inputs(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN)])?;
        std::thread::sleep(Duration::from_millis(25));
        let steps = 15;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = start_x + ((end_x - start_x) as f64 * t).round() as i32;
            let y = start_y + ((end_y - start_y) as f64 * t).round() as i32;
            unsafe {
                SetCursorPos(x, y);
            }
            std::thread::sleep(Duration::from_millis(18));
        }
        send_inputs(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)])?;
        Ok(())
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        if let Some((x, y)) = point {
            let (px, py) = Self::clamp_to_screen(x, y);
            self.remember_target_at_point(px, py);
            unsafe {
                SetCursorPos(px, py);
            }
            std::thread::sleep(Duration::from_millis(25));
        } else {
            self.remember_foreground_target();
        }
        let wheel_delta = |delta: i32| -> i32 {
            if delta == 0 {
                0
            } else {
                let notches = ((delta.abs() as f64) / 100.0).round().clamp(1.0, 50.0) as i32;
                notches * 120 * delta.signum()
            }
        };
        if dy != 0 {
            let delta = wheel_delta(dy);
            send_inputs(&[mouse_input(0, 0, delta as u32, MOUSEEVENTF_WHEEL)])?;
        }
        if dx != 0 {
            let delta = wheel_delta(dx);
            send_inputs(&[mouse_input(0, 0, delta as u32, MOUSEEVENTF_HWHEEL)])?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        self.remember_foreground_target();
        for ch in normalized_typed_chars(text) {
            match ch {
                '\n' => {
                    tap_key(VK_RETURN, false)?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                '\t' => {
                    tap_key(VK_TAB, false)?;
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let mut buf = [0u16; 2];
                    let units = ch.encode_utf16(&mut buf);
                    let mut inputs = Vec::with_capacity(units.len() * 2);
                    for unit in units.iter() {
                        inputs.push(key_input(0, *unit, KEYEVENTF_UNICODE));
                    }
                    for unit in units.iter().rev() {
                        inputs.push(key_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                    send_inputs(&inputs)?;
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        Ok(())
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        self.remember_foreground_target();
        let chord = resolve_key_chord(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;

        let mut inputs = Vec::new();
        for modifier in &chord.modifiers {
            inputs.push(key_input(*modifier, 0, 0));
        }
        let key_flags = if chord.extended {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        inputs.push(key_input(chord.vk, 0, key_flags));
        inputs.push(key_input(chord.vk, 0, key_flags | KEYEVENTF_KEYUP));
        for modifier in chord.modifiers.iter().rev() {
            inputs.push(key_input(*modifier, 0, KEYEVENTF_KEYUP));
        }
        send_inputs(&inputs)
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        self.capture_window_target(Some(app), None)
    }

    fn capture_window_target(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<CapturedFrame, HelperError> {
        let hwnd = find_window_for_target(app, window_id)?;
        let (rect, minimized) = window_capture_bounds(hwnd);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return Err(HelperError::new(
                "capture_failed",
                format!(
                    "Could not determine the window bounds for {}",
                    app.unwrap_or("window")
                ),
            ));
        }
        let frame_bounds = ScreenBounds {
            x: rect.left as f64,
            y: rect.top as f64,
            width: width as f64,
            height: height as f64,
        };
        let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
        if screen_dc.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                "GetDC(NULL) failed while capturing a window",
            ));
        }
        let screen_dc = ScreenDc(screen_dc);
        let surface = CaptureSurface::create(screen_dc.0, width, height)?;
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| HelperError::new("capture_failed", "window dimensions overflow"))?;
        // Background capture: PrintWindow renders the target window into our
        // DC even when it is covered or behind another app. PW_RENDERFULLCONTENT
        // (flag 2) captures DirectComposition/Electron content; fall back to
        // the legacy flag 0 for older window procedures, then to a screen
        // BitBlt crop when the window is visible on screen. Some GPU-composited
        // windows report success but leave the surface all zero, so treat a
        // blank result as a failed attempt too.
        let mut captured = 0;
        let mut blank = false;
        // Visible/unoccluded: capture the composited desktop rectangle at the
        // exact DWM visible bounds. PrintWindow on a DPI-unaware WinForms window
        // at 225% scaling renders only a 735x611 logical image into a 1656x1393
        // DIB, leaving the rest black; the desktop pixels are already complete.
        if window_composited_capture_usable(hwnd, rect) {
            let copied = unsafe {
                BitBlt(
                    surface.mem_dc.0,
                    0,
                    0,
                    width,
                    height,
                    screen_dc.0,
                    rect.left,
                    rect.top,
                    SRCCOPY,
                )
            };
            if copied != 0 {
                captured = 1;
                blank = surface_is_blank(surface.bits, len);
            }
        }
        let mut image_override: Option<RgbaImage> = None;
        // Windows Graphics Capture dedicated-window path: works for occluded
        // windows and GPU-composited surfaces without PrintWindow's hangs.
        // Best-effort: any failure falls through to PrintWindow/BitBlt below.
        if (captured == 0 || blank) && !minimized && worker_enabled("FUTURE_CUA_WGC") {
            let timeout = worker_timeout(
                "FUTURE_CUA_WGC_TIMEOUT_MS",
                DEFAULT_WGC_TIMEOUT_MS,
                100,
                5_000,
            );
            match crate::backend::windows_wgc::capture_window(hwnd, timeout) {
                Ok((image, w, h)) if w as i32 == width && h as i32 == height => {
                    if !surface_is_blank(image.as_raw().as_ptr(), image.as_raw().len()) {
                        image_override = Some(image);
                    }
                }
                Ok((_, w, h)) => {
                    eprintln!(
                        "future-computer-use-helper: Windows Graphics Capture size {}x{} differs from window bounds {}x{}; falling back",
                        w, h, width, height
                    );
                }
                Err(error) => {
                    eprintln!(
                        "future-computer-use-helper: Windows Graphics Capture unavailable ({}); falling back to PrintWindow/BitBlt",
                        error.message
                    );
                }
            }
        }
        let mut skip_local_print_window = false;
        let mut worker_timed_out = false;
        if image_override.is_none()
            && (captured == 0 || blank)
            && worker_enabled("FUTURE_CUA_WINDOW_WORKER")
        {
            let timeout = worker_timeout(
                "FUTURE_CUA_PRINTWINDOW_WORKER_TIMEOUT_MS",
                DEFAULT_PRINTWINDOW_WORKER_TIMEOUT_MS,
                200,
                60_000,
            );
            match request_print_window_worker(hwnd, width, height, timeout) {
                PrintWindowWorker::Image(image, w, h)
                    if w as i32 == width && h as i32 == height =>
                {
                    image_override = Some(image);
                }
                PrintWindowWorker::Image(_, w, h) => {
                    eprintln!(
                        "future-computer-use-helper: PrintWindow worker returned {}x{}, expected {}x{}; using in-process fallback",
                        w, h, width, height
                    );
                }
                PrintWindowWorker::Blank => {
                    captured = 1;
                    blank = true;
                    skip_local_print_window = true;
                }
                PrintWindowWorker::TimedOut => {
                    worker_timed_out = true;
                    skip_local_print_window = true;
                }
                PrintWindowWorker::Failed(message) => {
                    eprintln!(
                        "future-computer-use-helper: PrintWindow worker failed ({}); using in-process fallback",
                        message
                    );
                }
            }
        }
        if image_override.is_none() && !skip_local_print_window {
            for flag in [2u32, 0u32] {
                if captured != 0 && !blank {
                    break;
                }
                let ok = unsafe {
                    PrintWindow(
                        windows::Win32::Foundation::HWND(hwnd),
                        windows::Win32::Graphics::Gdi::HDC(surface.mem_dc.0),
                        PRINT_WINDOW_FLAGS(flag),
                    )
                    .as_bool()
                };
                if ok {
                    captured = 1;
                    blank = surface_is_blank(surface.bits, len);
                    if !blank {
                        break;
                    }
                }
            }
        }
        if image_override.is_none() && (captured == 0 || blank) && !minimized {
            let copied = unsafe {
                BitBlt(
                    surface.mem_dc.0,
                    0,
                    0,
                    width,
                    height,
                    screen_dc.0,
                    rect.left,
                    rect.top,
                    SRCCOPY,
                )
            };
            if copied != 0 {
                captured = 1;
            }
        }
        let image = if let Some(image) = image_override {
            image
        } else {
            if captured == 0 {
                let detail = if worker_timed_out {
                    "PrintWindow worker timed out and was reclaimed; BitBlt fallback unavailable"
                } else {
                    "PrintWindow/BitBlt failed"
                };
                return Err(HelperError::new(
                    "capture_failed",
                    format!(
                        "{} for {} (Win32 error {})",
                        detail,
                        app.unwrap_or("window"),
                        unsafe { GetLastError() }
                    ),
                ));
            }
            let pixels = unsafe { std::slice::from_raw_parts(surface.bits, len) };
            let mut rgba = vec![0u8; len];
            for (src, dst) in pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
            RgbaImage::from_raw(width as u32, height as u32, rgba).ok_or_else(|| {
                HelperError::new("capture_failed", "could not construct window image")
            })?
        };
        self.remember_window_rect(hwnd);
        Ok(CapturedFrame {
            image,
            bounds: frame_bounds,
        })
    }

    fn window_title_for_target(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Option<String> {
        find_window_for_target(app, window_id)
            .ok()
            .map(windows_window_title)
    }

    fn click_directed(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.click_directed_window(x, y, button, count, app, None)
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
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, Some((x, y)))? else {
            return Ok(false);
        };
        let sx = x.round() as i32;
        let sy = y.round() as i32;
        let target = windows_child_at_screen(hwnd, sx, sy);
        if !directed_pointer_supported(hwnd, target) {
            return Ok(false);
        }
        let (lx, ly) = windows_client_point_target(target, x, y);
        let lparam = windows_lparam(lx, ly);
        let (down, up, dbl, mk) = match button {
            MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
            MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
            MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MBUTTONDBLCLK, MK_MBUTTON),
        };
        let mut ok = post_windows_message(target, WM_MOUSEMOVE, 0, lparam);
        for i in 0..count.max(1) {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(60));
            }
            let down_msg = if count > 1 && i == 1 { dbl } else { down };
            ok &= post_windows_message(target, down_msg, mk, lparam);
            std::thread::sleep(Duration::from_millis(25));
            ok &= post_windows_message(target, up, 0, lparam);
        }
        self.remember_window_rect(hwnd);
        Ok(ok)
    }

    fn drag_directed(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.drag_directed_window(x1, y1, x2, y2, app, None)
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
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, Some((x1, y1)))? else {
            return Ok(false);
        };
        let target = windows_child_at_screen(hwnd, x1.round() as i32, y1.round() as i32);
        if !directed_pointer_supported(hwnd, target) {
            return Ok(false);
        }
        let (lx, ly) = windows_client_point_target(target, x1, y1);
        let mut ok = post_windows_message(target, WM_MOUSEMOVE, 0, windows_lparam(lx, ly));
        ok &= post_windows_message(target, WM_LBUTTONDOWN, MK_LBUTTON, windows_lparam(lx, ly));
        let steps = 15;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = x1 + (x2 - x1) * t;
            let y = y1 + (y2 - y1) * t;
            let (mx, my) = windows_client_point_target(target, x, y);
            std::thread::sleep(Duration::from_millis(15));
            ok &= post_windows_message(target, WM_MOUSEMOVE, MK_LBUTTON, windows_lparam(mx, my));
        }
        let (ex, ey) = windows_client_point_target(target, x2, y2);
        ok &= post_windows_message(target, WM_LBUTTONUP, 0, windows_lparam(ex, ey));
        self.remember_window_rect(hwnd);
        Ok(ok)
    }

    fn scroll_directed(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        self.scroll_directed_window(point, dy, dx, app, None)
    }

    fn scroll_directed_window(
        &mut self,
        point: Option<(f64, f64)>,
        dy: i32,
        dx: i32,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, point)? else {
            return Ok(false);
        };
        let (sx, sy) = if let Some((x, y)) = point {
            (x.round() as i32, y.round() as i32)
        } else {
            let mut rect: RECT = unsafe { zeroed() };
            if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
                return Ok(false);
            }
            ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
        };
        let target = if point.is_some() {
            windows_child_at_screen(hwnd, sx, sy)
        } else {
            hwnd
        };
        if !directed_pointer_supported(hwnd, target) {
            return Ok(false);
        }
        let lparam = windows_lparam(sx, sy);
        let mut ok = true;
        if dy != 0 {
            let delta = windows_wheel_delta(dy) as i16 as u16 as usize;
            ok &= post_windows_message(target, WM_MOUSEWHEEL, delta << 16, lparam);
        }
        if dx != 0 {
            let delta = windows_wheel_delta(dx) as i16 as u16 as usize;
            ok &= post_windows_message(target, WM_MOUSEHWHEEL, delta << 16, lparam);
        }
        self.remember_window_rect(hwnd);
        Ok(ok)
    }

    fn type_directed(&mut self, text: &str, app: Option<&str>) -> Result<bool, HelperError> {
        self.type_directed_window(text, app, None)
    }

    fn type_directed_window(
        &mut self,
        text: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, None)? else {
            return Ok(false);
        };
        if !directed_keyboard_supported(hwnd) {
            return Ok(false);
        }
        let target = focused_child_window(hwnd);
        let mut ok = true;
        for ch in normalized_typed_chars(text) {
            let ch = if ch == '\n' { '\r' } else { ch };
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                ok &= post_windows_message(target, WM_CHAR, *unit as usize, 1);
            }
        }
        self.remember_window_rect(hwnd);
        Ok(ok)
    }

    fn key_directed(&mut self, combo: &str, app: Option<&str>) -> Result<bool, HelperError> {
        self.key_directed_window(combo, app, None)
    }

    fn key_directed_window(
        &mut self,
        combo: &str,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, None)? else {
            return Ok(false);
        };
        if !directed_keyboard_supported(hwnd) {
            return Ok(false);
        }
        let target = focused_child_window(hwnd);
        let chord = resolve_key_chord(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mut ok = true;
        for modifier in &chord.modifiers {
            ok &= post_key_message(target, *modifier, false, false);
        }
        ok &= post_key_message(target, chord.vk, chord.extended, false);
        std::thread::sleep(Duration::from_millis(25));
        ok &= post_key_message(target, chord.vk, chord.extended, true);
        for modifier in chord.modifiers.iter().rev() {
            ok &= post_key_message(target, *modifier, false, true);
        }
        self.remember_window_rect(hwnd);
        Ok(ok)
    }

    fn click_directed_modifiers_window(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
        gesture: &ModifierGesture<'_>,
    ) -> Result<bool, HelperError> {
        // Modifier state is keyboard-global; PostMessage clicks cannot convey
        // WinForms ModifierKeys/Control. Always use the real input path.
        Ok(gesture.modifiers.is_empty() && false)
    }

    fn click_system_modifiers_window(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        gesture: &ModifierGesture<'_>,
    ) -> Result<(), HelperError> {
        let mut modifier_vks = Vec::with_capacity(gesture.modifiers.len());
        for modifier in gesture.modifiers {
            modifier_vks.push(modifier_vk(modifier).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier: {modifier}"))
            })?);
        }
        let (px, py) = Self::clamp_to_screen(x, y);
        self.remember_target_at_point(px, py);
        if unsafe { SetCursorPos(px, py) } == 0 {
            return Err(HelperError::new(
                "input_failed",
                format!("SetCursorPos({px},{py}) failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        let (down, up) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        let mut pressed = Vec::new();
        for vk in modifier_vks.iter().copied() {
            pressed.push(key_input(vk, 0, 0));
        }
        send_inputs(&pressed)?;
        let result = (|| -> Result<(), HelperError> {
            for i in 0..count.max(1) {
                if i > 0 {
                    std::thread::sleep(Duration::from_millis(80));
                }
                send_inputs(&[mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)])?;
            }
            Ok(())
        })();
        let mut released = Vec::new();
        for vk in modifier_vks.iter().rev().copied() {
            released.push(key_input(vk, 0, KEYEVENTF_KEYUP));
        }
        let _ = send_inputs(&released);
        result
    }

    fn drag_system_modifiers_window(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        gesture: &ModifierGesture<'_>,
    ) -> Result<(), HelperError> {
        let mut modifier_vks = Vec::with_capacity(gesture.modifiers.len());
        for modifier in gesture.modifiers {
            modifier_vks.push(modifier_vk(modifier).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier: {modifier}"))
            })?);
        }
        let (start_x, start_y) = Self::clamp_to_screen(x1, y1);
        let (end_x, end_y) = Self::clamp_to_screen(x2, y2);
        self.remember_target_at_point(start_x, start_y);
        unsafe {
            SetCursorPos(start_x, start_y);
        }
        std::thread::sleep(Duration::from_millis(30));
        let mut held: Vec<INPUT> = modifier_vks.iter().map(|vk| key_input(*vk, 0, 0)).collect();
        held.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN));
        send_inputs(&held)?;
        std::thread::sleep(Duration::from_millis(25));
        let steps = 15;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let x = start_x + ((end_x - start_x) as f64 * t).round() as i32;
            let y = start_y + ((end_y - start_y) as f64 * t).round() as i32;
            unsafe {
                SetCursorPos(x, y);
            }
            std::thread::sleep(Duration::from_millis(18));
        }
        let mut release: Vec<INPUT> = vec![mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)];
        release.extend(
            modifier_vks
                .iter()
                .rev()
                .map(|vk| key_input(*vk, 0, KEYEVENTF_KEYUP)),
        );
        send_inputs(&release)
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
        self.ax_tree_window(app, None, max_elements, max_depth)
    }

    fn ax_tree_window(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
        max_elements: usize,
        max_depth: usize,
    ) -> Result<AxTree, HelperError> {
        let hwnd = find_window_for_target(app, window_id)?;
        if worker_enabled("FUTURE_CUA_UIA_WORKER") {
            let request = json!({
                "op": "uia_tree",
                "hwnd": hwnd as usize as u64,
                "maxElements": max_elements,
                "maxDepth": max_depth,
            });
            let timeout = worker_timeout(
                "FUTURE_CUA_UIA_WORKER_TIMEOUT_MS",
                DEFAULT_UIA_WORKER_TIMEOUT_MS,
                500,
                60_000,
            );
            match run_mta_worker_request(&request, timeout) {
                WorkerWait::Response(response) => {
                    if response.header.get("ok").and_then(Value::as_bool) == Some(true) {
                        match parse_worker_uia_tree(&response.header) {
                            Ok((tree, targets, aliases)) => {
                                self.ax_elements = targets;
                                self.ax_aliases = aliases;
                                self.ax_target_hwnd = Some(hwnd as usize);
                                return Ok(tree);
                            }
                            Err(error) => {
                                eprintln!(
                                    "future-computer-use-helper: UIA worker response invalid ({}); using in-process UIA",
                                    error.message
                                );
                            }
                        }
                    } else {
                        let message = response
                            .header
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("worker returned an error");
                        eprintln!(
                            "future-computer-use-helper: UIA worker failed ({}); using in-process UIA",
                            message
                        );
                    }
                }
                WorkerWait::Failed(message) => {
                    eprintln!(
                        "future-computer-use-helper: UIA worker unavailable ({}); using in-process UIA",
                        message
                    );
                }
                WorkerWait::TimedOut => {
                    return Err(HelperError::new(
                        "ax_timeout",
                        format!(
                            "UI Automation worker timed out after {}ms and was reclaimed. Retry action=tree; the main helper stayed responsive.",
                            timeout.as_millis()
                        ),
                    ));
                }
            }
        }
        let uia = self.uia_client()?;
        // Batch every node's properties and pattern availability into one
        // BuildCache round trip. If the cache request cannot be configured
        // (or the root cannot be built with it), walk_uia falls back to the
        // live Current* / GetCurrentPattern* path.
        let from_handle = || {
            unsafe { uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) }.map_err(
                |error| {
                    HelperError::new(
                        "ax_unavailable",
                        format!("UI Automation ElementFromHandle failed: {error}"),
                    )
                },
            )
        };
        let (root, cache_request) = match build_uia_cache_request(&uia) {
            Some(cache) => match unsafe {
                uia.ElementFromHandleBuildCache(windows::Win32::Foundation::HWND(hwnd), &cache)
            } {
                Ok(root) => (root, Some(cache)),
                Err(_) => (from_handle()?, None),
            },
            None => (from_handle()?, None),
        };
        let walker = unsafe { uia.ControlViewWalker() }.map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("UI Automation ControlViewWalker failed: {error}"),
            )
        })?;
        let mut visited = 0usize;
        let mut truncated = false;
        let mut nodes: Vec<AxNode> = Vec::new();
        let mut targets: HashMap<String, WindowsAxTarget> = HashMap::new();
        let mut next_id = 0usize;
        walk_uia(
            &root,
            cache_request.as_ref(),
            &walker,
            0,
            max_elements,
            max_depth,
            &mut visited,
            &mut truncated,
            &mut nodes,
            &mut targets,
            &mut next_id,
        );
        let mut aliases: HashMap<String, Vec<String>> = HashMap::new();
        for node in &nodes {
            if let (Some(id), Some(automation_id)) =
                (node.id.as_deref(), node.automation_id.as_deref())
            {
                let automation_id = automation_id.trim();
                if !id.is_empty() && !automation_id.is_empty() {
                    aliases
                        .entry(automation_id.to_string())
                        .or_default()
                        .push(id.to_string());
                }
            }
        }
        self.ax_aliases = aliases;
        self.ax_elements = targets;
        self.ax_target_hwnd = Some(hwnd as usize);
        let lines = nodes.iter().map(ax_line).collect();
        let actionable_count = self.ax_elements.len();
        Ok(AxTree {
            app: windows_app_info_for_hwnd(hwnd),
            window_title: windows_window_title(hwnd),
            lines,
            element_count: nodes.len(),
            actionable_count,
            truncated,
        })
    }

    fn ax_invoke(&mut self, id: &str) -> Result<String, HelperError> {
        let (id, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        if let Ok(pattern) = unsafe {
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        } {
            unsafe { pattern.Invoke() }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation Invoke failed: {error}"),
                )
            })?;
            return Ok(format!("{} [{}] with UIA Invoke", target.role, id));
        }
        if let Ok(pattern) = unsafe {
            element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        } {
            unsafe { pattern.Toggle() }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation Toggle failed: {error}"),
                )
            })?;
            return Ok(format!("{} [{}] with UIA Toggle", target.role, id));
        }
        if let Ok(pattern) = unsafe {
            element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            )
        } {
            unsafe { pattern.Select() }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation SelectionItem.Select failed: {error}"),
                )
            })?;
            return Ok(format!("{} [{}] with UIA Select", target.role, id));
        }
        Err(HelperError::new(
            "unsupported_action",
            format!(
                "{} [{}] exposes no Invoke, Toggle, or SelectionItem action",
                target.role, id
            ),
        ))
    }

    fn ax_select(&mut self, id: &str) -> Result<String, HelperError> {
        let (id, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        let pattern = unsafe {
            element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            )
        }
        .map_err(|_| {
            HelperError::new(
                "unsupported_action",
                format!("{} [{}] exposes no SelectionItem pattern", target.role, id),
            )
        })?;
        unsafe { pattern.Select() }.map_err(|error| {
            HelperError::new(
                "action_failed",
                format!("UI Automation SelectionItem.Select failed: {error}"),
            )
        })?;
        Ok(format!("{} [{}]", target.role, id))
    }

    fn ax_set_value(&mut self, id: &str, value: &Value) -> Result<String, HelperError> {
        let (id, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => {
                return Err(HelperError::new(
                    "bad_request",
                    "set_value on Windows expects a string, number, or boolean",
                ));
            }
        };
        if let Ok(pattern) =
            unsafe { element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        {
            let value = windows::core::BSTR::from(text.clone());
            unsafe { pattern.SetValue(&value) }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation Value.SetValue failed: {error}"),
                )
            })?;
            // Numeric spinner edits (for example WinForms NumericUpDown's
            // inner EDIT) accept Value.SetValue but only push the numeric
            // ValueChanged once editing commits. Tab mirrors the normal blur
            // so callers observe the new value immediately; non-numeric text
            // fields keep their focus.
            if target.role == "textfield" && text.trim().parse::<f64>().is_ok() {
                // Focus the edited control first so the Tab reaches this
                // window even when it was not the foreground target.
                let _ = unsafe { element.SetFocus() };
                let _ = self.key("tab");
                return Ok(format!(
                    "{} [{}] with UIA Value.SetValue and commit",
                    target.role, id
                ));
            }
            return Ok(format!("{} [{}] with UIA Value.SetValue", target.role, id));
        }
        let numeric = value.as_f64().or_else(|| text.trim().parse::<f64>().ok());
        if let Some(number) = numeric {
            if let Ok(pattern) = unsafe {
                element
                    .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
            } {
                match unsafe { pattern.SetValue(number) } {
                    Ok(()) => {
                        return Ok(format!(
                            "{} [{}] with UIA RangeValue.SetValue",
                            target.role, id
                        ));
                    }
                    Err(pattern_error) => {
                        // Some WinForms NumericUpDown providers reject RangeValue
                        // even for an in-range value. Focus the spinner, select
                        // its edit text, and type the value through real input.
                        let focused = unsafe { element.SetFocus() }.is_ok()
                            || unsafe { pattern.SetValue(number) }.is_ok();
                        if focused && self.key("ctrl+a").is_ok() && self.type_text(&text).is_ok() {
                            return Ok(format!(
                                "{} [{}] with UIA focus + keyboard fallback",
                                target.role, id
                            ));
                        }
                        return Err(HelperError::new(
                            "action_failed",
                            format!("UI Automation RangeValue.SetValue failed: {pattern_error}"),
                        ));
                    }
                }
            }
        }
        Err(HelperError::new(
            "unsupported_action",
            format!(
                "{} [{}] exposes no settable Value or RangeValue pattern",
                target.role, id
            ),
        ))
    }

    fn ax_perform_action(
        &mut self,
        id: &str,
        action: &str,
        argument: Option<&Value>,
    ) -> Result<String, HelperError> {
        let (id, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        let normalized = action.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "invoke" => {
                let pattern = unsafe {
                    element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                }
                .map_err(|_| {
                    HelperError::new(
                        "unsupported_action",
                        format!("{} [{}] exposes no Invoke pattern", target.role, id),
                    )
                })?;
                unsafe { pattern.Invoke() }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation Invoke failed: {error}"),
                    )
                })?;
            }
            "toggle" => {
                let pattern = unsafe {
                    element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                }
                .map_err(|_| {
                    HelperError::new(
                        "unsupported_action",
                        format!("{} [{}] exposes no Toggle pattern", target.role, id),
                    )
                })?;
                unsafe { pattern.Toggle() }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation Toggle failed: {error}"),
                    )
                })?;
            }
            "select" => {
                let pattern = unsafe {
                    element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                }
                .map_err(|_| {
                    HelperError::new(
                        "unsupported_action",
                        format!("{} [{}] exposes no SelectionItem pattern", target.role, id),
                    )
                })?;
                unsafe { pattern.Select() }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation SelectionItem.Select failed: {error}"),
                    )
                })?;
            }
            "expand" | "collapse" => {
                let pattern = unsafe {
                    element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )
                }
                .map_err(|_| {
                    HelperError::new(
                        "unsupported_action",
                        format!("{} [{}] exposes no ExpandCollapse pattern", target.role, id),
                    )
                })?;
                let result = if normalized == "expand" {
                    unsafe { pattern.Expand() }
                } else {
                    unsafe { pattern.Collapse() }
                };
                result.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation ExpandCollapse failed: {error}"),
                    )
                })?;
            }
            "set_value" => {
                let value = argument.ok_or_else(|| {
                    HelperError::new(
                        "bad_request",
                        "perform_action set_value requires an `argument`",
                    )
                })?;
                return self.ax_set_value(&id, value);
            }
            other => {
                return Err(HelperError::new(
                    "unsupported_action",
                    format!(
                        "Unsupported UI Automation action `{other}`; use action=list_actions for supported names"
                    ),
                ));
            }
        }
        Ok(format!(
            "{} [{}] with UIA {}",
            target.role,
            id,
            action.trim()
        ))
    }

    fn ax_list_actions(&mut self, id: &str) -> Result<Vec<String>, HelperError> {
        let (_, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        let mut actions = Vec::new();
        macro_rules! has_pattern {
            ($ty:ty, $id:expr, $name:literal) => {
                if unsafe { element.GetCurrentPatternAs::<$ty>($id).is_ok() } {
                    actions.push($name.to_string());
                }
            };
        }
        has_pattern!(IUIAutomationInvokePattern, UIA_InvokePatternId, "invoke");
        has_pattern!(IUIAutomationTogglePattern, UIA_TogglePatternId, "toggle");
        has_pattern!(
            IUIAutomationSelectionItemPattern,
            UIA_SelectionItemPatternId,
            "select"
        );
        has_pattern!(
            IUIAutomationExpandCollapsePattern,
            UIA_ExpandCollapsePatternId,
            "expand"
        );
        has_pattern!(
            IUIAutomationExpandCollapsePattern,
            UIA_ExpandCollapsePatternId,
            "collapse"
        );
        has_pattern!(IUIAutomationValuePattern, UIA_ValuePatternId, "set_value");
        has_pattern!(
            IUIAutomationRangeValuePattern,
            UIA_RangeValuePatternId,
            "range_value"
        );
        Ok(actions)
    }

    fn ax_select_text(
        &mut self,
        id: &str,
        text: &str,
        prefix: Option<&str>,
        suffix: Option<&str>,
        selection_type: &str,
    ) -> Result<String, HelperError> {
        let (id, target) = self.resolve_ax_target(id)?;
        let element = self.resolve_ax_element(&target)?;
        let pattern =
            unsafe { element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
                .map_err(|_| {
                HelperError::new(
                    "unsupported_action",
                    format!(
                        "{} [{}] exposes no UI Automation Text pattern",
                        target.role, id
                    ),
                )
            })?;
        let document = unsafe { pattern.DocumentRange() }.map_err(|error| {
            HelperError::new(
                "action_failed",
                format!("UI Automation TextPattern.DocumentRange failed: {error}"),
            )
        })?;
        let find =
            |needle: &str| -> Option<windows::Win32::UI::Accessibility::IUIAutomationTextRange> {
                let bstr = windows::core::BSTR::from(needle.to_string());
                unsafe { document.FindText(&bstr, false, false) }.ok()
            };
        let has_context = prefix.is_some_and(|value| !value.is_empty())
            || suffix.is_some_and(|value| !value.is_empty());
        let range = if has_context {
            let context = format!("{}{}{}", prefix.unwrap_or(""), text, suffix.unwrap_or(""));
            find(&context).inspect(|found| {
                let prefix_len = prefix.unwrap_or("").encode_utf16().count() as i32;
                let suffix_len = suffix.unwrap_or("").encode_utf16().count() as i32;
                unsafe {
                    if prefix_len > 0 {
                        let _ = found.MoveEndpointByUnit(
                            TextPatternRangeEndpoint_Start,
                            TextUnit_Character,
                            prefix_len,
                        );
                    }
                    if suffix_len > 0 {
                        let _ = found.MoveEndpointByUnit(
                            TextPatternRangeEndpoint_End,
                            TextUnit_Character,
                            -suffix_len,
                        );
                    }
                }
            })
        } else {
            None
        }
        .or_else(|| find(text))
        .ok_or_else(|| {
            HelperError::new(
                "text_not_found",
                format!(
                    "Could not find text \"{}\" in {} [{}]",
                    text, target.role, id
                ),
            )
        })?;
        match selection_type {
            "text" => unsafe { range.Select() }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation TextRange.Select failed: {error}"),
                )
            })?,
            "cursor_before" | "cursor_after" => {
                let collapsed = unsafe { range.Clone() }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation TextRange.Clone failed: {error}"),
                    )
                })?;
                let moved = if selection_type == "cursor_before" {
                    unsafe {
                        collapsed.MoveEndpointByRange(
                            TextPatternRangeEndpoint_End,
                            &range,
                            TextPatternRangeEndpoint_Start,
                        )
                    }
                } else {
                    unsafe {
                        collapsed.MoveEndpointByRange(
                            TextPatternRangeEndpoint_Start,
                            &range,
                            TextPatternRangeEndpoint_End,
                        )
                    }
                };
                moved.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation TextRange.MoveEndpointByRange failed: {error}"),
                    )
                })?;
                unsafe { collapsed.Select() }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation TextRange.Select failed: {error}"),
                    )
                })?;
            }
            other => {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Unsupported selectionType: {other}"),
                ));
            }
        }
        Ok(format!("{} [{}] with UIA Text", target.role, id))
    }

    fn list_apps(&mut self) -> Result<Value, HelperError> {
        Ok(Value::Array(running_apps_snapshot()))
    }

    fn find_apps(&mut self, query: &str) -> Result<Value, HelperError> {
        Ok(Value::Array(find_apps_snapshot(query)))
    }

    fn list_windows(&mut self, app: Option<&str>) -> Result<Value, HelperError> {
        Ok(Value::Array(list_windows_snapshot(app)))
    }

    fn activate_app(&mut self, app: &str) -> Result<Value, HelperError> {
        if let Ok(hwnd) = find_windows_app_window(Some(app)) {
            force_foreground_window(hwnd);
            return Ok(windows_app_info_for_hwnd(hwnd));
        }
        let info = self.launch_app(app)?;
        if let Ok(hwnd) = find_windows_app_window(Some(app)) {
            force_foreground_window(hwnd);
            return Ok(windows_app_info_for_hwnd(hwnd));
        }
        if let Some(pid) = info.get("pid").and_then(Value::as_u64) {
            if let Some(hwnd) = find_window_by_pid(pid as u32) {
                force_foreground_window(hwnd);
                return Ok(windows_app_info_for_hwnd(hwnd));
            }
        }
        Ok(info)
    }

    fn launch_app(&mut self, app: &str) -> Result<Value, HelperError> {
        if let Ok(hwnd) = find_windows_app_window(Some(app)) {
            if unsafe { IsIconic(hwnd) } != 0 {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            return Ok(windows_app_info_for_hwnd(hwnd));
        }
        let target = resolve_launch_target(app).ok_or_else(|| {
            HelperError::new(
                "app_not_found",
                format!("No application matched launch selector: {app}"),
            )
        })?;
        let before: Vec<usize> = enumerate_top_level_windows(false)
            .into_iter()
            .map(|hwnd| hwnd as usize)
            .collect();
        shell_execute_open(&target.path)?;
        let deadline = Instant::now() + Duration::from_millis(3000);
        loop {
            if let Ok(hwnd) = find_windows_app_window(Some(app)) {
                return Ok(windows_app_info_for_hwnd(hwnd));
            }
            if !target.display.eq_ignore_ascii_case(app) {
                if let Ok(hwnd) = find_windows_app_window(Some(&target.display)) {
                    return Ok(windows_app_info_for_hwnd(hwnd));
                }
            }
            for hwnd in enumerate_top_level_windows(false) {
                if before.contains(&(hwnd as usize)) {
                    continue;
                }
                let title = windows_window_title(hwnd);
                if title.trim().is_empty() {
                    continue;
                }
                let info = windows_app_info_for_hwnd(hwnd);
                let exe = info.get("app").and_then(Value::as_str).unwrap_or("");
                if exe_matches_launch_target(exe, &target, app) {
                    return Ok(info);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Start Menu shortcuts (.lnk) can point at an executable whose name
        // differs from the shortcut (e.g. Calculator -> CalculatorApp.exe).
        // When no new window matched by name within the deadline, accept the
        // largest new titled window that appeared after the launch.
        if let Some(hwnd) = largest_new_launch_window(&before) {
            return Ok(windows_app_info_for_hwnd(hwnd));
        }
        Ok(Value::Object(launch_target_info(&target)))
    }

    fn show_window(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<Value, HelperError> {
        let hwnd = find_window_for_target(app, window_id)?;
        let was_minimized = unsafe { IsIconic(hwnd) } != 0;
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        // Restore/show in the background without stealing foreground focus:
        // SW_SHOWNOACTIVATE also restores a minimized window without
        // activating it (SW_RESTORE would bring it to the foreground).
        if was_minimized || !visible {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        let is_minimized = unsafe { IsIconic(hwnd) } != 0;
        let now_visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let (shown, restored) = show_window_outcome(was_minimized, is_minimized, now_visible);
        let title = windows_window_title(hwnd);
        Ok(json!({
            "shown": shown,
            "restored": restored,
            "windowId": hwnd_to_id(hwnd),
            "windowTitle": title,
            "app": windows_app_info_for_hwnd(hwnd),
        }))
    }

    fn paste(&mut self, text: &str, app: Option<&str>) -> Result<(), HelperError> {
        self.paste_window_format(text, app, None, "text")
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
        // Snapshot every clipboard format (text, HTML/RTF, images, file
        // lists, custom registered formats) so restoring after the paste does
        // not destroy non-text clipboard contents.
        let previous = capture_clipboard();
        let written = if format == "html" {
            write_clipboard_html(text)
        } else {
            write_clipboard_text(text)
        };
        if written.is_err() {
            // Clipboard unavailable: fall back to typing so paste still works.
            if !self.type_directed_window(text, app, window_id)? {
                self.type_text(text)?;
            }
            return Ok(());
        }
        let written_sequence = unsafe { GetClipboardSequenceNumber() };
        let mut target_hwnd: Option<HWND> = None;
        let directed = self.paste_directed_window(app, window_id)?;
        if directed {
            target_hwnd = find_window_for_target(app, window_id).ok();
        } else {
            // The directed path failed (e.g. the target rejects posted
            // messages): bring the requested target to the foreground before
            // the system Ctrl+V, otherwise the pasted text would land in
            // whichever app happens to be foreground.
            let has_target = app.is_some_and(|value| !value.trim().is_empty())
                || window_id.is_some_and(|value| !value.trim().is_empty());
            if has_target {
                if let Ok(hwnd) = find_window_for_target(app, window_id) {
                    target_hwnd = Some(hwnd);
                    force_foreground_window(hwnd);
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
            self.ensure_paste_foreground_safe()?;
            self.key("ctrl+v")?;
            if target_hwnd.is_none() {
                target_hwnd = Some(unsafe { GetForegroundWindow() }).filter(|hwnd| !hwnd.is_null());
            }
        }
        wait_for_paste_settle(target_hwnd, Duration::from_millis(1200));
        // Only put the old clipboard back if nobody else replaced it while the
        // paste was in flight.
        if unsafe { GetClipboardSequenceNumber() } == written_sequence {
            if let Some(previous) = previous {
                let _ = restore_clipboard(previous);
            }
        }
        Ok(())
    }

    fn mouse_move(&mut self, x: f64, y: f64) -> Result<(), HelperError> {
        let (px, py) = Self::clamp_to_screen(x, y);
        if unsafe { SetCursorPos(px, py) } == 0 {
            return Err(HelperError::new(
                "input_failed",
                format!("SetCursorPos({px},{py}) failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        Ok(())
    }

    fn toggle_mouse(&mut self, down: bool, button: MouseButton) -> Result<(), HelperError> {
        let flag = match (button, down) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        self.remember_foreground_target();
        send_inputs(&[mouse_input(0, 0, 0, flag)])
    }

    fn send_key_event(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
    ) -> Result<(), HelperError> {
        self.send_key_event_window(key, down, app, None)
    }

    fn send_key_event_window(
        &mut self,
        key: &str,
        down: bool,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<(), HelperError> {
        let spec = parse_key_event_spec(key).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("Unknown key for sendKeyEvent: {key}"),
            )
        })?;
        if let Some(hwnd) = resolve_windows_target_window_full(app, window_id, None)? {
            let target = focused_child_window(hwnd);
            let mut ok = true;
            if down {
                for modifier in &spec.modifiers {
                    ok &= post_key_message(target, *modifier, false, false);
                }
                ok &= post_key_message(target, spec.vk, spec.extended, false);
            } else {
                ok &= post_key_message(target, spec.vk, spec.extended, true);
                for modifier in spec.modifiers.iter().rev() {
                    ok &= post_key_message(target, *modifier, false, true);
                }
            }
            if ok {
                self.remember_window_rect(hwnd);
                return Ok(());
            }
        }
        let mut inputs = Vec::new();
        if down {
            for modifier in &spec.modifiers {
                inputs.push(key_input(*modifier, 0, 0));
            }
            inputs.push(key_input(
                spec.vk,
                0,
                if spec.extended {
                    KEYEVENTF_EXTENDEDKEY
                } else {
                    0
                },
            ));
        } else {
            inputs.push(key_input(
                spec.vk,
                0,
                KEYEVENTF_KEYUP
                    | if spec.extended {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        0
                    },
            ));
            for modifier in spec.modifiers.iter().rev() {
                inputs.push(key_input(*modifier, 0, KEYEVENTF_KEYUP));
            }
        }
        send_inputs(&inputs)
    }

    fn keyboard_scopes(&self) -> Vec<&'static str> {
        vec!["app", "window"]
    }

    fn session_locked(&self) -> bool {
        windows_session_locked()
    }

    fn elevated(&self) -> Option<bool> {
        Some(process_elevated())
    }

    fn capture_available(&self) -> Option<bool> {
        Some(!windows_session_locked())
    }
}

/// Whether this process token is elevated (UAC "Run as administrator").
fn process_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned: u32 = 0;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Query the interactive session's lock flag (`WTSSessionInfoEx`).
/// Returns `false` when the state cannot be determined so callers keep the
/// previous "unknown = unlocked" behaviour rather than blocking all input.
fn windows_session_locked() -> bool {
    let mut buffer: *mut u16 = std::ptr::null_mut();
    let mut bytes: u32 = 0;
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 || buffer.is_null() {
        return false;
    }
    let mut locked = false;
    unsafe {
        if bytes as usize >= size_of::<WTSINFOEXW>() {
            let info = &*(buffer as *const WTSINFOEXW);
            if info.Level == 1 {
                locked = info.Data.WTSInfoExLevel1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK;
            }
        }
        WTSFreeMemory(buffer as *mut core::ffi::c_void);
    }
    locked
}

/// Reported fields after a background `show`: `(shown, restored)`.
/// `shown` requires the window to be visible and not minimized (restore may
/// fail); `restored` is only true when a minimized window actually left the
/// minimized state.
fn show_window_outcome(was_minimized: bool, is_minimized: bool, is_visible: bool) -> (bool, bool) {
    (is_visible && !is_minimized, was_minimized && !is_minimized)
}

impl WindowsBackend {
    /// Deliver the clipboard paste to a targeted window without moving the
    /// system pointer or stealing focus. Standard edit controls handle
    /// `WM_PASTE`; posted Ctrl+V key messages do not update their keyboard
    /// state and insert a literal `v` instead. Fall back to posted Ctrl+V for
    /// windows that ignore `WM_PASTE`.
    fn paste_directed_window(
        &mut self,
        app: Option<&str>,
        window_id: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(hwnd) = resolve_windows_target_window_full(app, window_id, None)? else {
            return Ok(false);
        };
        let target = focused_child_window(hwnd);
        let mut result: usize = 0;
        let answered = unsafe {
            SendMessageTimeoutW(
                target,
                WM_PASTE,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                200,
                &mut result,
            )
        };
        if answered != 0 && result != 0 {
            self.remember_window_rect(hwnd);
            return Ok(true);
        }
        self.key_directed_window("ctrl+v", app, window_id)
    }

    fn ensure_paste_foreground_safe(&mut self) -> Result<(), HelperError> {
        let frontmost = self.frontmost()?;
        if let Some(reason) = crate::app::blocked_frontmost_reason(&frontmost) {
            return Err(HelperError::new("blocked_app", reason));
        }
        Ok(())
    }
}

impl WindowsBackend {
    /// Resolve a positional id from the latest tree, or a stable
    /// AutomationId shown on a tree line (e.g. `WpfButton`).
    fn resolve_ax_target(&self, id: &str) -> Result<(String, WindowsAxTarget), HelperError> {
        if let Some(target) = self.ax_elements.get(id) {
            return Ok((id.to_string(), target.clone()));
        }
        let trimmed = id.trim();
        let automation_id = trimmed
            .strip_prefix("automationId:")
            .or_else(|| trimmed.strip_prefix("automation_id:"))
            .unwrap_or(trimmed);
        if let Some(ids) = self.ax_aliases.get(automation_id) {
            if let Some(real) = ids.iter().find(|real| self.ax_elements.contains_key(*real)) {
                if let Some(target) = self.ax_elements.get(real) {
                    return Ok((real.clone(), target.clone()));
                }
            }
        }
        Err(HelperError::new(
            "unknown_element",
            format!(
                "Element id {id} is not in the latest accessibility tree. Call action=tree first and use a positional [id] or an automationId shown on that line."
            ),
        ))
    }

    /// Obtain the live UI Automation element for a target. In-process trees
    /// carry the element directly; worker-built trees carry a runtime id that
    /// is resolved on demand against the window root.
    fn resolve_ax_element(
        &mut self,
        target: &WindowsAxTarget,
    ) -> Result<IUIAutomationElement, HelperError> {
        if let Some(element) = &target.element {
            return Ok(element.clone());
        }
        let runtime_id = target.runtime_id.as_deref().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                "Element has neither a live UI Automation element nor a runtime id; call action=tree again.",
            )
        })?;
        let hwnd_value = self.ax_target_hwnd.ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                "No window is associated with the latest accessibility tree; call action=tree again.",
            )
        })?;
        let uia = self.uia_client()?;
        let root = unsafe {
            uia.ElementFromHandle(windows::Win32::Foundation::HWND(
                hwnd_value as *mut core::ffi::c_void,
            ))
        }
        .map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("UI Automation ElementFromHandle failed: {error}"),
            )
        })?;
        let condition = runtime_id_condition(&uia, runtime_id)?;
        let element =
            unsafe { root.FindFirst(TreeScope_Subtree, &condition) }.map_err(|error| {
                HelperError::new(
                    "unknown_element",
                    format!(
                        "Element runtime id {:?} is no longer present in the window tree: {error}",
                        runtime_id
                    ),
                )
            })?;
        Ok(element)
    }

    fn uia_client(&mut self) -> Result<IUIAutomation, HelperError> {
        if let Some(uia) = &self.uia {
            return Ok(uia.clone());
        }
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
                |error| {
                    HelperError::new(
                        "ax_unavailable",
                        format!("could not create UI Automation client: {error}"),
                    )
                },
            )?;
        self.uia = Some(uia.clone());
        Ok(uia)
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn process_image_info(pid: u32) -> (String, String) {
    if pid == 0 {
        return (String::new(), String::new());
    }
    let process: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return (String::new(), String::new());
    }
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len) };
    unsafe {
        CloseHandle(process);
    }
    if ok == 0 {
        return (String::new(), String::new());
    }
    let full_path = std::ffi::OsString::from_wide(&buffer[..len as usize])
        .to_string_lossy()
        .to_string();
    let file_name = std::path::Path::new(&full_path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| full_path.clone());
    (file_name, full_path)
}

fn start_apps_entries() -> &'static Vec<InstalledApp> {
    static START_APPS: OnceLock<Vec<InstalledApp>> = OnceLock::new();
    START_APPS.get_or_init(|| {
        let script = "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Get-StartApps | ForEach-Object { \"$($_.Name)`t$($_.AppID)\" }";
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(0x0800_0000)
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut apps = Vec::new();
        for line in text.lines() {
            let Some((name, app_id)) = line.split_once('\t') else {
                continue;
            };
            let name = name.trim();
            let app_id = app_id.trim();
            if name.is_empty() || app_id.is_empty() || !app_id.contains('!') {
                continue;
            }
            apps.push(InstalledApp {
                id: app_id.to_string(),
                display_name: name.to_string(),
                path: app_id.to_string(),
            });
        }
        apps
    })
}

fn start_app_alias_for_selector(selector: &str) -> Option<&'static str> {
    let lower = selector.trim().to_ascii_lowercase();
    start_apps_entries()
        .iter()
        .find(|app| app.id.to_ascii_lowercase() == lower)
        .map(|app| app.display_name.as_str())
}

fn windows_app_info_for_hwnd(hwnd: HWND) -> Value {
    let pid = window_pid(hwnd);
    let (file_name, full_path) = process_image_info(pid);
    // UWP windows are hosted by ApplicationFrameHost.exe. Resolve the hosted
    // app from the Start menu catalog so listWindows/actions report Calculator
    // (and its AUMID) instead of the generic frame host.
    if window_class_name(hwnd).eq_ignore_ascii_case("ApplicationFrameWindow") {
        let title = windows_window_title(hwnd);
        if let Some(app) = start_apps_entries().iter().find(|app| {
            !title.trim().is_empty() && app.display_name.eq_ignore_ascii_case(title.trim())
        }) {
            let aumid = app.id.to_ascii_lowercase();
            return json!({
                "app": app.display_name,
                "bundleId": aumid,
                "id": aumid,
                "pid": pid,
                "path": full_path,
                "aumid": app.id,
            });
        }
    }
    json!({
        "app": file_name,
        "bundleId": file_name.to_ascii_lowercase(),
        "pid": pid,
        "path": full_path,
    })
}

fn windows_window_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; (len + 1) as usize];
    let written = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if written <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

fn enumerate_top_level_windows(include_untitled: bool) -> Vec<HWND> {
    unsafe extern "system" fn callback(hwnd: HWND, lparam: isize) -> i32 {
        let state = &mut *(lparam as *mut (Vec<HWND>, bool));
        if IsWindowVisible(hwnd) != 0 && (state.1 || GetWindowTextLengthW(hwnd) > 0) {
            state.0.push(hwnd);
        }
        1
    }
    let mut state: (Vec<HWND>, bool) = (Vec::new(), include_untitled);
    unsafe {
        let _ = EnumWindows(Some(callback), &mut state as *mut _ as isize);
    }
    state.0
}

fn enumerate_visible_windows() -> Vec<HWND> {
    enumerate_top_level_windows(false)
}

fn window_matches_selector(hwnd: HWND, selector: &str) -> bool {
    let lower = selector.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let pid = window_pid(hwnd);
    if let Ok(selector_pid) = lower.parse::<u32>() {
        if selector_pid == pid {
            return true;
        }
    }
    let (file_name, full_path) = process_image_info(pid);
    let file_lower = file_name.to_ascii_lowercase();
    let stem = file_lower.strip_suffix(".exe").unwrap_or(&file_lower);
    let selector_base = lower
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(lower.as_str())
        .to_string();
    let selector_stem = selector_base
        .strip_suffix(".exe")
        .unwrap_or(selector_base.as_str());
    if lower == file_lower
        || lower == stem
        || selector_base == file_lower
        || selector_stem == stem
        || full_path.to_ascii_lowercase() == lower
    {
        return true;
    }
    let title = windows_window_title(hwnd);
    if selector_matches_window_title(&title, &lower, selector_stem) {
        return true;
    }
    // Packaged/UWP selectors use the Start-menu AUMID rather than the frame
    // host's executable name. Match their friendly display name to the title.
    if let Some(display) = start_app_alias_for_selector(&lower) {
        let display_lower = display.to_ascii_lowercase();
        let display_stem = display_lower
            .strip_suffix(".exe")
            .unwrap_or(display_lower.as_str());
        return selector_matches_window_title(&title, &display_lower, display_stem);
    }
    false
}

fn selector_matches_window_title(title: &str, lower_selector: &str, selector_stem: &str) -> bool {
    if lower_selector.is_empty() && selector_stem.is_empty() {
        return false;
    }
    let title = title.to_ascii_lowercase();
    !title.is_empty()
        && (title.contains(lower_selector)
            || (!selector_stem.is_empty() && title.contains(selector_stem)))
}

fn largest_new_launch_window(before: &[usize]) -> Option<HWND> {
    let mut best: Option<(HWND, i64)> = None;
    for hwnd in enumerate_top_level_windows(false) {
        if before.contains(&(hwnd as usize)) {
            continue;
        }
        let title = windows_window_title(hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let mut rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            continue;
        }
        let area = (rect.right - rect.left).max(0) as i64 * (rect.bottom - rect.top).max(0) as i64;
        if area > 0 && best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((hwnd, area));
        }
    }
    best.map(|(hwnd, _)| hwnd)
}

fn find_windows_app_window(app: Option<&str>) -> Result<HWND, HelperError> {
    let raw_foreground = unsafe { GetForegroundWindow() };
    // UI Automation Invoke can leave the foreground handle pointing at the
    // invoked child control; resolve to its top-level window before matching.
    let foreground = if raw_foreground.is_null() {
        raw_foreground
    } else {
        unsafe { GetAncestor(raw_foreground, GA_ROOT) }
    };
    let Some(selector) = app.map(str::trim).filter(|s| !s.is_empty()) else {
        if !foreground.is_null() {
            return Ok(foreground);
        }
        return Err(HelperError::new(
            "ax_unavailable",
            "no foreground window is available for accessibility",
        ));
    };
    if !foreground.is_null() && window_matches_selector(foreground, selector) {
        return Ok(foreground);
    }
    let mut best: Option<(HWND, i64)> = None;
    for hwnd in enumerate_visible_windows() {
        if !window_matches_selector(hwnd, selector) {
            continue;
        }
        let (rect, _minimized) = window_capture_bounds(hwnd);
        let area = (rect.right - rect.left).max(0) as i64 * (rect.bottom - rect.top).max(0) as i64;
        if area > 0 && best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((hwnd, area));
        }
    }
    best.map(|(hwnd, _)| hwnd).ok_or_else(|| {
        HelperError::new(
            "app_not_found",
            format!("No visible window matched application selector: {selector}"),
        )
    })
}

const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_RBUTTONDBLCLK: u32 = 0x0206;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_MOUSEHWHEEL: u32 = 0x020E;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;
const MK_LBUTTON: usize = 0x0001;
const MK_RBUTTON: usize = 0x0002;
const MK_MBUTTON: usize = 0x0010;

fn resolve_windows_target_window_full(
    app: Option<&str>,
    window_id: Option<&str>,
    point: Option<(f64, f64)>,
) -> Result<Option<HWND>, HelperError> {
    let has_window_id = window_id
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    if has_window_id {
        return find_window_for_target(app, window_id).map(Some);
    }
    if let Some(selector) = app.map(str::trim).filter(|s| !s.is_empty()) {
        return find_windows_app_window(Some(selector)).map(Some);
    }
    if let Some((x, y)) = point {
        let hwnd = unsafe {
            WindowFromPoint(POINT {
                x: x.round() as i32,
                y: y.round() as i32,
            })
        };
        if !hwnd.is_null() {
            return Ok(Some(hwnd));
        }
    }
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        Ok(None)
    } else {
        Ok(Some(foreground))
    }
}

fn windows_child_at_screen(root: HWND, sx: i32, sy: i32) -> HWND {
    let mut current = root;
    for _ in 0..16 {
        let mut point = POINT { x: sx, y: sy };
        if unsafe { ScreenToClient(current, &mut point) } == 0 {
            break;
        }
        let child = unsafe {
            ChildWindowFromPointEx(
                current,
                point,
                (CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT) as CWP_FLAGS,
            )
        };
        if child.is_null() || child == current {
            break;
        }
        current = child;
    }
    current
}

fn windows_client_point_target(hwnd: HWND, sx: f64, sy: f64) -> (i32, i32) {
    let mut point = POINT {
        x: sx.round() as i32,
        y: sy.round() as i32,
    };
    unsafe {
        ScreenToClient(hwnd, &mut point);
    }
    (point.x, point.y)
}

fn windows_lparam(x: i32, y: i32) -> isize {
    (((y as u32 & 0xffff) << 16) | (x as u32 & 0xffff)) as isize
}

fn post_windows_message(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> bool {
    unsafe { PostMessageW(hwnd, msg, wparam, lparam) != 0 }
}

fn focused_child_window(hwnd: HWND) -> HWND {
    let mut pid = 0u32;
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if thread == 0 {
        return hwnd;
    }
    let mut info: GUITHREADINFO = unsafe { zeroed() };
    info.cbSize = size_of::<GUITHREADINFO>() as u32;
    if unsafe { GetGUIThreadInfo(thread, &mut info) } != 0 && !info.hwndFocus.is_null() {
        // A thread can own several top-level windows; only use the thread's
        // focused control when it belongs to the window we are posting to.
        let root = unsafe { GetAncestor(info.hwndFocus, GA_ROOT) };
        if root == hwnd {
            return info.hwndFocus;
        }
    }
    hwnd
}

fn windows_wheel_delta(delta: i32) -> i32 {
    if delta == 0 {
        0
    } else {
        let notches = ((delta.abs() as f64) / 100.0).round().clamp(1.0, 50.0) as i32;
        notches * 120 * delta.signum()
    }
}

fn uia_role(control_type: i32) -> String {
    let id = UIA_CONTROLTYPE_ID(control_type);
    if id == UIA_ButtonControlTypeId || id == UIA_SplitButtonControlTypeId {
        "button"
    } else if id == UIA_CalendarControlTypeId {
        "calendar"
    } else if id == UIA_CheckBoxControlTypeId {
        "checkbox"
    } else if id == UIA_ComboBoxControlTypeId {
        "combobox"
    } else if id == UIA_EditControlTypeId {
        "textfield"
    } else if id == UIA_HyperlinkControlTypeId {
        "link"
    } else if id == UIA_ImageControlTypeId {
        "image"
    } else if id == UIA_ListItemControlTypeId {
        "row"
    } else if id == UIA_ListControlTypeId {
        "list"
    } else if id == UIA_MenuBarControlTypeId {
        "menubar"
    } else if id == UIA_MenuControlTypeId {
        "menu"
    } else if id == UIA_MenuItemControlTypeId {
        "menuitem"
    } else if id == UIA_ProgressBarControlTypeId {
        "progressbar"
    } else if id == UIA_RadioButtonControlTypeId {
        "radio"
    } else if id == UIA_ScrollBarControlTypeId {
        "scrollbar"
    } else if id == UIA_SliderControlTypeId {
        "slider"
    } else if id == UIA_SpinnerControlTypeId {
        "spinner"
    } else if id == UIA_StatusBarControlTypeId {
        "statusbar"
    } else if id == UIA_TabControlTypeId {
        "tabgroup"
    } else if id == UIA_TabItemControlTypeId {
        "tab"
    } else if id == UIA_TextControlTypeId {
        "text"
    } else if id == UIA_ToolBarControlTypeId {
        "toolbar"
    } else if id == UIA_ToolTipControlTypeId {
        "tooltip"
    } else if id == UIA_TreeControlTypeId {
        "outline"
    } else if id == UIA_TreeItemControlTypeId {
        "row"
    } else if id == UIA_DataGridControlTypeId || id == UIA_TableControlTypeId {
        "table"
    } else if id == UIA_DataItemControlTypeId {
        "cell"
    } else if id == UIA_DocumentControlTypeId {
        "document"
    } else if id == UIA_GroupControlTypeId {
        "group"
    } else if id == UIA_HeaderControlTypeId || id == UIA_HeaderItemControlTypeId {
        "header"
    } else if id == UIA_PaneControlTypeId {
        "group"
    } else if id == UIA_CustomControlTypeId {
        "custom"
    } else if id == UIA_WindowControlTypeId {
        "window"
    } else if id == UIA_TitleBarControlTypeId {
        "titlebar"
    } else if id == UIA_ThumbControlTypeId {
        "thumb"
    } else if id == UIA_SeparatorControlTypeId {
        "separator"
    } else if id == UIA_SemanticZoomControlTypeId {
        "zoom"
    } else {
        "element"
    }
    .to_string()
}

fn uia_toggle_state_label(state: i32) -> String {
    match state {
        1 => "true",
        0 => "false",
        _ => "indeterminate",
    }
    .to_string()
}

fn non_empty_uia_text(text: String) -> Option<String> {
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Builds the per-traversal cache request: the six element properties read by
/// `walk_uia` plus the control patterns it probes. Properties that the walk
/// never reads (e.g. BoundingRectangle) stay out so each node caches only
/// what it consumes. `AutomationElementMode_Full` keeps the returned elements
/// usable for later actions through `GetCurrentPatternAs`.
const UIA_CACHE_PROPERTY_IDS: [UIA_PROPERTY_ID; 7] = [
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_RuntimeIdPropertyId,
];

const UIA_CACHE_PATTERN_IDS: [UIA_PATTERN_ID; 7] = [
    UIA_InvokePatternId,
    UIA_TogglePatternId,
    UIA_SelectionItemPatternId,
    UIA_ExpandCollapsePatternId,
    UIA_ValuePatternId,
    UIA_RangeValuePatternId,
    UIA_TextPatternId,
];

fn build_uia_cache_request(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    let cache = unsafe { uia.CreateCacheRequest() }.ok()?;
    for property in UIA_CACHE_PROPERTY_IDS {
        unsafe { cache.AddProperty(property) }.ok()?;
    }
    for pattern in UIA_CACHE_PATTERN_IDS {
        unsafe { cache.AddPattern(pattern) }.ok()?;
    }
    unsafe { cache.SetAutomationElementMode(AutomationElementMode_Full) }.ok()?;
    Some(cache)
}

fn uia_pattern_state<P, T>(
    element: &IUIAutomationElement,
    pattern: &P,
    pattern_id: UIA_PATTERN_ID,
    prefer_cached: bool,
    read_cached: impl FnOnce(&P) -> windows::core::Result<T>,
    read_current: impl Fn(&P) -> windows::core::Result<T>,
) -> Option<T>
where
    P: windows::core::Interface,
{
    if prefer_cached {
        if let Ok(value) = read_cached(pattern) {
            return Some(value);
        }
    }
    if let Ok(value) = read_current(pattern) {
        return Some(value);
    }
    if prefer_cached {
        let live = unsafe { element.GetCurrentPatternAs::<P>(pattern_id) }.ok()?;
        return read_current(&live).ok();
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn walk_uia(
    element: &IUIAutomationElement,
    cache_request: Option<&IUIAutomationCacheRequest>,
    walker: &IUIAutomationTreeWalker,
    depth: usize,
    max_elements: usize,
    max_depth: usize,
    visited: &mut usize,
    truncated: &mut bool,
    nodes: &mut Vec<AxNode>,
    targets: &mut HashMap<String, WindowsAxTarget>,
    next_id: &mut usize,
) {
    if *visited >= max_elements {
        *truncated = true;
        return;
    }
    *visited += 1;
    if depth > max_depth {
        *truncated = true;
        return;
    }
    let has_cache = cache_request.is_some();
    macro_rules! element_property {
        ($cached:ident, $current:ident) => {{
            if has_cache {
                unsafe { element.$cached() }.or_else(|_| unsafe { element.$current() })
            } else {
                unsafe { element.$current() }
            }
        }};
    }
    macro_rules! cached_pattern {
        ($ty:ty, $id:expr) => {{
            unsafe {
                if has_cache {
                    element.GetCachedPatternAs::<$ty>($id).ok()
                } else {
                    element.GetCurrentPatternAs::<$ty>($id).ok()
                }
            }
        }};
    }
    let role = element_property!(CachedControlType, CurrentControlType)
        .map(|control_type| uia_role(control_type.0))
        .unwrap_or_else(|_| "element".to_string());
    let name = element_property!(CachedName, CurrentName)
        .map(|value| value.to_string())
        .unwrap_or_default();
    let automation_id = element_property!(CachedAutomationId, CurrentAutomationId)
        .map(|value| value.to_string())
        .ok()
        .filter(|value| !value.trim().is_empty());
    let class_name = element_property!(CachedClassName, CurrentClassName)
        .map(|value| value.to_string())
        .ok()
        .filter(|value| !value.trim().is_empty());
    let mut patterns: Vec<String> = Vec::new();
    let invoke = cached_pattern!(IUIAutomationInvokePattern, UIA_InvokePatternId);
    if invoke.is_some() {
        patterns.push("Invoke".to_string());
    }
    let toggle = cached_pattern!(IUIAutomationTogglePattern, UIA_TogglePatternId);
    let mut toggle_value = None;
    if let Some(pattern) = &toggle {
        patterns.push("Toggle".to_string());
        if let Some(state) = uia_pattern_state(
            element,
            pattern,
            UIA_TogglePatternId,
            has_cache,
            |pattern| unsafe { pattern.CachedToggleState() },
            |pattern| unsafe { pattern.CurrentToggleState() },
        ) {
            toggle_value = Some(uia_toggle_state_label(state.0));
        }
    }
    let selection = cached_pattern!(
        IUIAutomationSelectionItemPattern,
        UIA_SelectionItemPatternId
    );
    let selectable = selection.is_some();
    if selectable {
        patterns.push("SelectionItem".to_string());
    }
    let expand = cached_pattern!(
        IUIAutomationExpandCollapsePattern,
        UIA_ExpandCollapsePatternId
    );
    if expand.is_some() {
        patterns.push("ExpandCollapse".to_string());
    }
    let value_pattern = cached_pattern!(IUIAutomationValuePattern, UIA_ValuePatternId);
    let mut value_writable = None;
    let mut value = None;
    if let Some(pattern) = &value_pattern {
        patterns.push("Value".to_string());
        value = uia_pattern_state(
            element,
            pattern,
            UIA_ValuePatternId,
            has_cache,
            |pattern| unsafe { pattern.CachedValue() },
            |pattern| unsafe { pattern.CurrentValue() },
        )
        .map(|value| value.to_string())
        .and_then(non_empty_uia_text);
        value_writable = uia_pattern_state(
            element,
            pattern,
            UIA_ValuePatternId,
            has_cache,
            |pattern| unsafe { pattern.CachedIsReadOnly() },
            |pattern| unsafe { pattern.CurrentIsReadOnly() },
        )
        .map(|read_only| !read_only.as_bool());
    }
    let range_pattern = cached_pattern!(IUIAutomationRangeValuePattern, UIA_RangeValuePatternId);
    if let Some(pattern) = &range_pattern {
        patterns.push("RangeValue".to_string());
        if value.is_none() {
            value = uia_pattern_state(
                element,
                pattern,
                UIA_RangeValuePatternId,
                has_cache,
                |pattern| unsafe { pattern.CachedValue() },
                |pattern| unsafe { pattern.CurrentValue() },
            )
            .map(|number| number.to_string());
        }
    }
    let text_pattern = cached_pattern!(IUIAutomationTextPattern, UIA_TextPatternId);
    if let Some(pattern) = &text_pattern {
        patterns.push("Text".to_string());
        if value.is_none() {
            let read_document = |pattern: &IUIAutomationTextPattern| unsafe {
                pattern
                    .DocumentRange()
                    .ok()
                    .and_then(|document| document.GetText(2000).ok())
            };
            let text = read_document(pattern).or_else(|| {
                if has_cache {
                    unsafe {
                        element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    }
                    .ok()
                    .and_then(|live| read_document(&live))
                } else {
                    None
                }
            });
            if let Some(text) = text {
                value = non_empty_uia_text(text.to_string());
            }
        }
    }
    if value.is_none() {
        value = toggle_value;
    }
    let selected = selection
        .as_ref()
        .and_then(|pattern| {
            uia_pattern_state(
                element,
                pattern,
                UIA_SelectionItemPatternId,
                has_cache,
                |pattern| unsafe { pattern.CachedIsSelected() },
                |pattern| unsafe { pattern.CurrentIsSelected() },
            )
        })
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let invokable = invoke.is_some() || toggle.is_some();
    let actionable = invokable
        || selectable
        || value_pattern.is_some()
        || range_pattern.is_some()
        || text_pattern.is_some()
        || expand.is_some();
    let focused = element_property!(CachedHasKeyboardFocus, CurrentHasKeyboardFocus)
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let enabled = element_property!(CachedIsEnabled, CurrentIsEnabled)
        .map(|value| value.as_bool())
        .unwrap_or(true);
    let mut node = AxNode::new(depth, role.clone());
    if matches!(
        role.as_str(),
        "text" | "textfield" | "document" | "spinner" | "slider" | "checkbox"
    ) || value.is_some()
    {
        node.value = value.or_else(|| {
            if name.trim().is_empty() {
                None
            } else {
                Some(name.clone())
            }
        });
    } else if !name.trim().is_empty() {
        node.title = Some(name.clone());
    }
    node.automation_id = automation_id;
    node.class_name = class_name;
    node.patterns = patterns;
    node.value_writable = value_writable;
    node.focused = focused;
    node.selected = selected;
    node.enabled = enabled;
    let transparent = matches!(role.as_str(), "group" | "custom")
        && node.title.is_none()
        && node.value.is_none()
        && !actionable
        && !focused
        && !selected;
    if !transparent {
        if actionable {
            let id = next_id.to_string();
            *next_id += 1;
            node.id = Some(id.clone());
            targets.insert(
                id,
                WindowsAxTarget {
                    element: Some(element.clone()),
                    runtime_id: None,
                    role,
                },
            );
        }
        nodes.push(node);
    }
    if depth >= max_depth {
        return;
    }
    let child_depth = depth + usize::from(!transparent);
    let mut child = match cache_request {
        Some(cache) => unsafe { walker.GetFirstChildElementBuildCache(element, cache).ok() },
        None => unsafe { walker.GetFirstChildElement(element).ok() },
    };
    while let Some(current) = child {
        if *visited >= max_elements {
            *truncated = true;
            break;
        }
        walk_uia(
            &current,
            cache_request,
            walker,
            child_depth,
            max_elements,
            max_depth,
            visited,
            truncated,
            nodes,
            targets,
            next_id,
        );
        child = match cache_request {
            Some(cache) => unsafe { walker.GetNextSiblingElementBuildCache(&current, cache).ok() },
            None => unsafe { walker.GetNextSiblingElement(&current).ok() },
        };
    }
}

const DEFAULT_UIA_WORKER_TIMEOUT_MS: u64 = 8_000;
const DEFAULT_PRINTWINDOW_WORKER_TIMEOUT_MS: u64 = 2_500;
const DEFAULT_WGC_TIMEOUT_MS: u64 = 500;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn worker_enabled(env_name: &str) -> bool {
    match std::env::var(env_name) {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

fn parse_timeout_ms(raw: Option<&str>, default_ms: u64, min: u64, max: u64) -> u64 {
    let parsed = raw
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default_ms);
    parsed.clamp(min, max)
}

fn worker_timeout(env_name: &str, default_ms: u64, min: u64, max: u64) -> Duration {
    let raw = std::env::var(env_name).ok();
    Duration::from_millis(parse_timeout_ms(raw.as_deref(), default_ms, min, max))
}

/// Parse a mutable timeout env value (testable without touching the process
/// environment).
#[cfg_attr(not(test), allow(dead_code))]
fn worker_timeout_for(
    env_name: &str,
    raw: Option<&str>,
    default_ms: u64,
    min: u64,
    max: u64,
) -> u64 {
    let _ = env_name;
    parse_timeout_ms(raw, default_ms, min, max)
}

struct WorkerResponse {
    header: Value,
    raw: Vec<u8>,
}

enum WorkerWait {
    Response(WorkerResponse),
    Failed(String),
    TimedOut,
}

fn reap_worker_child(child: &mut std::process::Child) {
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// Run one request in an isolated, reclaimable MTA worker process. The worker
/// is `current_exe --mta-worker`: it initializes COM as multi-threaded, reads
/// one JSON-line request, writes a JSON-line response header (+ optional raw
/// bytes), and exits. On timeout the child is killed and reaped so a stuck UIA
/// provider or PrintWindow call cannot block the main helper. Returns
/// `WorkerWait::Failed` when spawning/protocol fails (caller falls back to its
/// existing in-process path) and `WorkerWait::TimedOut` when the deadline hit.
fn run_mta_worker_request(request: &Value, timeout: Duration) -> WorkerWait {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return WorkerWait::Failed(format!("current_exe failed: {error}")),
    };
    let mut child = match Command::new(exe)
        .arg("--mta-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return WorkerWait::Failed(format!("spawn failed: {error}")),
    };
    let mut payload = request.to_string();
    payload.push('\n');
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(error) = stdin.write_all(payload.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return WorkerWait::Failed(format!("write request failed: {error}"));
        }
    }
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return WorkerWait::Failed("worker stdout missing".to_string());
        }
    };
    let (tx, rx) = std::sync::mpsc::channel::<Result<WorkerResponse, String>>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        if let Err(error) = reader.read_line(&mut line) {
            let _ = tx.send(Err(format!("read header failed: {error}")));
            return;
        }
        let header: Value = match serde_json::from_str(line.trim()) {
            Ok(header) => header,
            Err(error) => {
                let _ = tx.send(Err(format!("invalid worker JSON: {error}")));
                return;
            }
        };
        let raw_len = header.get("rawBytes").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut raw = vec![0u8; raw_len];
        if raw_len > 0 {
            if let Err(error) = reader.read_exact(&mut raw) {
                let _ = tx.send(Err(format!("read raw bytes failed: {error}")));
                return;
            }
        }
        let _ = tx.send(Ok(WorkerResponse { header, raw }));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(response)) => {
            reap_worker_child(&mut child);
            WorkerWait::Response(response)
        }
        Ok(Err(message)) => {
            reap_worker_child(&mut child);
            WorkerWait::Failed(message)
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = child.kill();
            let _ = child.wait();
            WorkerWait::TimedOut
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            let _ = child.kill();
            let _ = child.wait();
            WorkerWait::Failed("worker response channel disconnected".to_string())
        }
    }
}

/// Entry point for `future-computer-use-helper --mta-worker`. Returns the
/// process exit code.
pub fn run_mta_worker() -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut line = String::new();
    if let Err(error) = std::io::stdin().read_line(&mut line) {
        eprintln!("future-computer-use-helper worker: read request failed: {error}");
        return 1;
    }
    let request: Value = match serde_json::from_str(line.trim()) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("future-computer-use-helper worker: invalid request JSON: {error}");
            return 1;
        }
    };
    let op = request.get("op").and_then(Value::as_str).unwrap_or("");
    let mut stdout = std::io::stdout().lock();
    match op {
        "uia_tree" => match worker_uia_tree(&request) {
            Ok(response) => {
                if writeln!(stdout, "{response}").is_err() {
                    return 1;
                }
                let _ = stdout.flush();
                0
            }
            Err(error) => {
                let response = json!({
                    "ok": false,
                    "error": {"code": error.code, "message": error.message},
                });
                let _ = writeln!(stdout, "{response}");
                let _ = stdout.flush();
                1
            }
        },
        "print_window" => match worker_print_window(&request) {
            Ok((header, raw)) => {
                if writeln!(stdout, "{header}").is_err()
                    || (!raw.is_empty() && stdout.write_all(&raw).is_err())
                    || stdout.flush().is_err()
                {
                    return 1;
                }
                0
            }
            Err(error) => {
                let response = json!({
                    "ok": false,
                    "error": {"code": error.code, "message": error.message},
                });
                let _ = writeln!(stdout, "{response}");
                let _ = stdout.flush();
                1
            }
        },
        other => {
            let response = json!({
                "ok": false,
                "error": {"code": "bad_request", "message": format!("Unknown worker op: {other}")},
            });
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
            1
        }
    }
}

fn worker_uia_tree(request: &Value) -> Result<Value, HelperError> {
    let hwnd = request
        .get("hwnd")
        .and_then(Value::as_u64)
        .map(|raw| raw as usize as HWND)
        .ok_or_else(|| HelperError::new("bad_request", "uia_tree request is missing hwnd"))?;
    let max_elements = request
        .get("maxElements")
        .and_then(Value::as_u64)
        .unwrap_or(300) as usize;
    let max_depth = request
        .get("maxDepth")
        .and_then(Value::as_u64)
        .unwrap_or(12) as usize;
    let uia = worker_uia_client()?;
    let (root, cache_request) = match build_uia_cache_request(&uia) {
        Some(cache) => match unsafe {
            uia.ElementFromHandleBuildCache(windows::Win32::Foundation::HWND(hwnd), &cache)
        } {
            Ok(root) => (root, Some(cache)),
            Err(_) => (
                unsafe { uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) }.map_err(
                    |error| {
                        HelperError::new(
                            "ax_unavailable",
                            format!("UI Automation ElementFromHandle failed: {error}"),
                        )
                    },
                )?,
                None,
            ),
        },
        None => (
            unsafe { uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) }.map_err(
                |error| {
                    HelperError::new(
                        "ax_unavailable",
                        format!("UI Automation ElementFromHandle failed: {error}"),
                    )
                },
            )?,
            None,
        ),
    };
    let walker = unsafe { uia.ControlViewWalker() }.map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("UI Automation ControlViewWalker failed: {error}"),
        )
    })?;
    let mut visited = 0usize;
    let mut truncated = false;
    let mut nodes: Vec<AxNode> = Vec::new();
    let mut targets: HashMap<String, WindowsAxTarget> = HashMap::new();
    let mut next_id = 0usize;
    walk_uia(
        &root,
        cache_request.as_ref(),
        &walker,
        0,
        max_elements,
        max_depth,
        &mut visited,
        &mut truncated,
        &mut nodes,
        &mut targets,
        &mut next_id,
    );
    let mut aliases: HashMap<String, Vec<String>> = HashMap::new();
    for node in &nodes {
        if let (Some(id), Some(automation_id)) = (node.id.as_deref(), node.automation_id.as_deref())
        {
            let automation_id = automation_id.trim();
            if !id.is_empty() && !automation_id.is_empty() {
                aliases
                    .entry(automation_id.to_string())
                    .or_default()
                    .push(id.to_string());
            }
        }
    }
    let lines: Vec<String> = nodes.iter().map(ax_line).collect();
    let mut serialized_targets: Vec<Value> = targets
        .iter()
        .map(|(id, target)| {
            let runtime_id = target
                .element
                .as_ref()
                .and_then(runtime_id_to_vec)
                .unwrap_or_default();
            json!({
                "id": id,
                "role": target.role,
                "runtimeId": runtime_id,
            })
        })
        .collect();
    serialized_targets.sort_by(|a, b| {
        let left = a["id"].as_str().unwrap_or("");
        let right = b["id"].as_str().unwrap_or("");
        left.cmp(right)
    });
    Ok(json!({
        "ok": true,
        "tree": {
            "app": windows_app_info_for_hwnd(hwnd),
            "windowTitle": windows_window_title(hwnd),
            "lines": lines,
            "elementCount": nodes.len(),
            "actionableCount": targets.len(),
            "truncated": truncated,
        },
        "aliases": aliases,
        "targets": serialized_targets,
    }))
}

fn worker_uia_client() -> Result<IUIAutomation, HelperError> {
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("UI Automation is unavailable: {error}"),
        )
    })
}

fn runtime_id_to_vec(element: &IUIAutomationElement) -> Option<Vec<i32>> {
    unsafe {
        let array = element.GetRuntimeId().ok()?;
        if array.is_null() {
            return None;
        }
        let result = (|| {
            let lower = SafeArrayGetLBound(array, 1).ok()?;
            let upper = SafeArrayGetUBound(array, 1).ok()?;
            if upper < lower {
                return Some(Vec::new());
            }
            let mut values = Vec::with_capacity((upper - lower + 1) as usize);
            for index in lower..=upper {
                let indices = [index];
                let mut value = 0i32;
                SafeArrayGetElement(
                    array,
                    indices.as_ptr(),
                    &mut value as *mut i32 as *mut core::ffi::c_void,
                )
                .ok()?;
                values.push(value);
            }
            Some(values)
        })();
        let _ = SafeArrayDestroy(array);
        result
    }
}

fn runtime_id_condition(
    uia: &IUIAutomation,
    runtime_id: &[i32],
) -> Result<windows::Win32::UI::Accessibility::IUIAutomationCondition, HelperError> {
    if runtime_id.is_empty() {
        return Err(HelperError::new(
            "unknown_element",
            "Cannot resolve an empty UI Automation runtime id",
        ));
    }
    let array = unsafe { SafeArrayCreateVector(VT_I4, 0, runtime_id.len() as u32) };
    if array.is_null() {
        return Err(HelperError::new(
            "ax_unavailable",
            "SafeArrayCreateVector failed for a UI Automation runtime id",
        ));
    }
    let build = (|| -> Result<VARIANT, HelperError> {
        for (index, value) in runtime_id.iter().enumerate() {
            let index = index as i32;
            unsafe {
                SafeArrayPutElement(
                    array,
                    &index,
                    value as *const i32 as *const core::ffi::c_void,
                )
            }
            .map_err(|error| {
                HelperError::new(
                    "ax_unavailable",
                    format!("SafeArrayPutElement failed: {error}"),
                )
            })?;
        }
        let mut variant = VARIANT::default();
        unsafe {
            let inner = &mut *variant.Anonymous.Anonymous;
            inner.vt = VARENUM(VT_I4.0 | VT_ARRAY.0);
            inner.Anonymous.parray = array;
        }
        Ok(variant)
    })();
    let variant = match build {
        Ok(variant) => variant,
        Err(error) => {
            let _ = unsafe { SafeArrayDestroy(array) };
            return Err(error);
        }
    };
    // `VARIANT` owns `parray` and `VariantClear`s it on drop (windows-rs
    // implements Drop for VARIANT). Do not also call SafeArrayDestroy here:
    // freeing the array twice corrupts the heap, which crashed every
    // invoke/set_value that resolved an element by runtime id.
    unsafe { uia.CreatePropertyCondition(UIA_RuntimeIdPropertyId, &variant) }.map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("UI Automation CreatePropertyCondition failed: {error}"),
        )
    })
}

type WorkerUiaTree = (
    AxTree,
    HashMap<String, WindowsAxTarget>,
    HashMap<String, Vec<String>>,
);

fn parse_worker_uia_tree(header: &Value) -> Result<WorkerUiaTree, HelperError> {
    let tree_json = header
        .get("tree")
        .ok_or_else(|| HelperError::new("worker_invalid", "worker response has no tree"))?;
    let lines = tree_json
        .get("lines")
        .and_then(Value::as_array)
        .ok_or_else(|| HelperError::new("worker_invalid", "worker tree has no lines"))?
        .iter()
        .map(|line| line.as_str().unwrap_or("").to_string())
        .collect::<Vec<_>>();
    let app = tree_json.get("app").cloned().unwrap_or_else(|| json!({}));
    let window_title = tree_json
        .get("windowTitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let element_count = tree_json
        .get("elementCount")
        .and_then(Value::as_u64)
        .unwrap_or(lines.len() as u64) as usize;
    let actionable_count = tree_json
        .get("actionableCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let truncated = tree_json
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut targets = HashMap::new();
    if let Some(items) = header.get("targets").and_then(Value::as_array) {
        for item in items {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("element")
                .to_string();
            let runtime_id = item
                .get("runtimeId")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_i64)
                        .map(|value| value as i32)
                        .collect::<Vec<_>>()
                })
                .filter(|values| !values.is_empty());
            if runtime_id.is_none() {
                return Err(HelperError::new(
                    "worker_invalid",
                    format!("worker target {id} has no runtime id"),
                ));
            }
            targets.insert(
                id.to_string(),
                WindowsAxTarget {
                    element: None,
                    runtime_id,
                    role,
                },
            );
        }
    }
    if targets.len() != actionable_count {
        return Err(HelperError::new(
            "worker_invalid",
            format!(
                "worker returned {} targets for {} actionable elements",
                targets.len(),
                actionable_count
            ),
        ));
    }
    let mut aliases = HashMap::new();
    if let Some(entries) = header.get("aliases").and_then(Value::as_object) {
        for (key, value) in entries {
            let ids = value
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            aliases.insert(key.clone(), ids);
        }
    }
    Ok((
        AxTree {
            app,
            window_title,
            lines,
            element_count,
            actionable_count,
            truncated,
        },
        targets,
        aliases,
    ))
}

enum PrintWindowWorker {
    Image(RgbaImage, u32, u32),
    Blank,
    TimedOut,
    Failed(String),
}

fn worker_print_window(request: &Value) -> Result<(Value, Vec<u8>), HelperError> {
    let hwnd = request
        .get("hwnd")
        .and_then(Value::as_u64)
        .map(|raw| raw as usize as HWND)
        .ok_or_else(|| HelperError::new("bad_request", "print_window request is missing hwnd"))?;
    let width = request
        .get("width")
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| HelperError::new("bad_request", "print_window width must be positive"))?;
    let height = request
        .get("height")
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| HelperError::new("bad_request", "print_window height must be positive"))?;
    let (image, blank) = print_window_pixels(hwnd, width, height)?;
    if blank {
        return Ok((
            json!({
                "ok": true,
                "blank": true,
                "width": width,
                "height": height,
                "rawBytes": 0,
            }),
            Vec::new(),
        ));
    }
    let raw = image.into_raw();
    Ok((
        json!({
            "ok": true,
            "blank": false,
            "width": width,
            "height": height,
            "rawBytes": raw.len(),
        }),
        raw,
    ))
}

/// Allocate a DIB sized `width`x`height` and run PrintWindow with
/// PW_RENDERFULLCONTENT then the legacy flag. Shared by the isolated worker.
fn print_window_pixels(
    hwnd: HWND,
    width: i32,
    height: i32,
) -> Result<(RgbaImage, bool), HelperError> {
    let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
    if screen_dc.is_null() {
        return Err(HelperError::new(
            "capture_failed",
            "GetDC(NULL) failed while running PrintWindow",
        ));
    }
    let screen_dc = ScreenDc(screen_dc);
    let surface = CaptureSurface::create(screen_dc.0, width, height)?;
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| HelperError::new("capture_failed", "window dimensions overflow"))?;
    let mut captured = false;
    let mut blank = true;
    for flag in [2u32, 0u32] {
        let ok = unsafe {
            PrintWindow(
                windows::Win32::Foundation::HWND(hwnd),
                windows::Win32::Graphics::Gdi::HDC(surface.mem_dc.0),
                PRINT_WINDOW_FLAGS(flag),
            )
            .as_bool()
        };
        if ok {
            captured = true;
            blank = surface_is_blank(surface.bits, len);
            if !blank {
                break;
            }
        }
    }
    if !captured {
        return Err(HelperError::new(
            "capture_failed",
            format!("PrintWindow failed (Win32 error {})", unsafe {
                GetLastError()
            }),
        ));
    }
    let pixels = unsafe { std::slice::from_raw_parts(surface.bits, len) };
    let mut rgba = vec![0u8; len];
    for (src, dst) in pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    let image = RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| HelperError::new("capture_failed", "could not construct window image"))?;
    Ok((image, blank))
}

fn parse_print_window_response(
    header: &Value,
    raw: &[u8],
    width: i32,
    height: i32,
) -> Result<Option<RgbaImage>, String> {
    if header.get("ok").and_then(Value::as_bool) != Some(true) {
        let message = header
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("worker returned an error");
        return Err(message.to_string());
    }
    if header.get("blank").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let raw_bytes = header.get("rawBytes").and_then(Value::as_u64).unwrap_or(0) as usize;
    if raw_bytes != raw.len() {
        return Err(format!(
            "worker announced {} raw bytes but sent {}",
            raw_bytes,
            raw.len()
        ));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "window dimensions overflow".to_string())?;
    if raw.len() != expected {
        return Err(format!(
            "worker sent {} bytes for {}x{} (expected {})",
            raw.len(),
            width,
            height,
            expected
        ));
    }
    RgbaImage::from_raw(width as u32, height as u32, raw.to_vec())
        .map(Some)
        .ok_or_else(|| "could not construct worker window image".to_string())
}

fn request_print_window_worker(
    hwnd: HWND,
    width: i32,
    height: i32,
    timeout: Duration,
) -> PrintWindowWorker {
    let request = json!({
        "op": "print_window",
        "hwnd": hwnd as usize as u64,
        "width": width,
        "height": height,
    });
    match run_mta_worker_request(&request, timeout) {
        WorkerWait::Response(response) => {
            match parse_print_window_response(&response.header, &response.raw, width, height) {
                Ok(Some(image)) => PrintWindowWorker::Image(image, width as u32, height as u32),
                Ok(None) => PrintWindowWorker::Blank,
                Err(message) => PrintWindowWorker::Failed(message),
            }
        }
        WorkerWait::Failed(message) => PrintWindowWorker::Failed(message),
        WorkerWait::TimedOut => PrintWindowWorker::TimedOut,
    }
}

fn clamp_point_to_virtual_screen(x: f64, y: f64, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let max_x = (vx as i64 + (vw as i64).max(1) - 1).min(i32::MAX as i64) as f64;
    let max_y = (vy as i64 + (vh as i64).max(1) - 1).min(i32::MAX as i64) as f64;
    (
        x.round().clamp(vx as f64, max_x) as i32,
        y.round().clamp(vy as f64, max_y) as i32,
    )
}

fn rect_within_virtual_screen(rect: RECT, vx: i32, vy: i32, vw: i32, vh: i32) -> bool {
    if rect.right <= rect.left || rect.bottom <= rect.top || vw <= 0 || vh <= 0 {
        return false;
    }
    let right = vx as i64 + vw as i64;
    let bottom = vy as i64 + vh as i64;
    rect.left as i64 >= vx as i64
        && rect.top as i64 >= vy as i64
        && (rect.right as i64) <= right
        && (rect.bottom as i64) <= bottom
}

const CF_UNICODETEXT: u32 = 13;

fn hwnd_to_id(hwnd: HWND) -> String {
    (hwnd as usize).to_string()
}

fn parse_window_id_parts(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        trimmed.parse::<u64>().ok()?
    };
    (parsed != 0).then_some(parsed)
}

fn parse_window_id(raw: &str) -> Option<HWND> {
    parse_window_id_parts(raw).map(|value| value as usize as HWND)
}

fn find_window_for_target(app: Option<&str>, window_id: Option<&str>) -> Result<HWND, HelperError> {
    if let Some(raw) = window_id.map(str::trim).filter(|value| !value.is_empty()) {
        let hwnd = parse_window_id(raw).ok_or_else(|| {
            HelperError::new(
                "bad_request",
                format!("windowId must be a numeric HWND, got {raw}"),
            )
        })?;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(HelperError::new(
                "no_window",
                format!("No window with id {raw}. Call action=list_windows to refresh window ids."),
            ));
        }
        return Ok(hwnd);
    }
    find_windows_app_window(app)
}

fn window_capture_bounds(hwnd: HWND) -> (RECT, bool) {
    let minimized = unsafe { IsIconic(hwnd) } != 0;
    let mut placement: WINDOWPLACEMENT = unsafe { zeroed() };
    placement.length = size_of::<WINDOWPLACEMENT>() as u32;
    if minimized && unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0 {
        let normal = placement.rcNormalPosition;
        if normal.right > normal.left && normal.bottom > normal.top {
            return (normal, true);
        }
    }
    let mut rect: RECT = unsafe { zeroed() };
    let rect_ok = unsafe { GetWindowRect(hwnd, &mut rect) } != 0
        && rect.right > rect.left
        && rect.bottom > rect.top
        && rect.left > -30000
        && rect.top > -30000;
    // GetWindowRect includes the invisible DWM resize border. The extended
    // frame bounds are the pixels actually visible/composed and keep screenshot
    // coordinates aligned with the image on high-DPI windows.
    let mut extended: RECT = unsafe { zeroed() };
    let extended_ok = !minimized
        && unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                &mut extended as *mut RECT as *mut core::ffi::c_void,
                size_of::<RECT>() as u32,
            )
        } == 0
        && extended.right > extended.left
        && extended.bottom > extended.top;
    if extended_ok {
        return (extended, minimized);
    }
    if rect_ok {
        return (rect, minimized);
    }
    // Minimized windows report the off-screen icon rectangle from
    // GetWindowRect; fall back to the restored placement rectangle so the
    // captured bounds stay meaningful (and PrintWindow has real dimensions).
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0 {
        let normal = placement.rcNormalPosition;
        if normal.right > normal.left && normal.bottom > normal.top {
            return (normal, minimized);
        }
    }
    (rect, minimized)
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..len as usize])
    }
}

/// Whether cooperative window messages are reliable for pointer input on this
/// target. WPF and UWP keep their input/rendering outside the Win32 message
/// loop used by PostMessage, so they must use system input in auto mode.
fn directed_pointer_supported(hwnd: HWND, target: HWND) -> bool {
    let root_class = window_class_name(hwnd).to_ascii_lowercase();
    let target_class = window_class_name(target).to_ascii_lowercase();
    let class = format!("{root_class} {target_class}");
    !(class.contains("hwndwrapper")
        || class.contains("applicationframewindow")
        || class.contains("windows.ui.core.corewindow"))
}

fn directed_keyboard_supported(hwnd: HWND) -> bool {
    !window_class_name(hwnd)
        .to_ascii_lowercase()
        .contains("hwndwrapper")
}

/// A visible, unoccluded window can be captured straight from the composited
/// desktop. This avoids PrintWindow's per-monitor DPI scaling bug on DPI-unaware
/// WinForms windows, which otherwise renders into only the top-left quadrant.
fn window_composited_capture_usable(hwnd: HWND, rect: RECT) -> bool {
    if unsafe { IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 } {
        return false;
    }
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if !rect_within_virtual_screen(rect, vx, vy, vw, vh) {
        return false;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < 8 || height < 8 {
        return false;
    }
    let mut sampled = 0u32;
    let mut owned = 0u32;
    for fy in [12, 28, 50, 72, 88] {
        for fx in [12, 28, 50, 72, 88] {
            let x = rect.left + width * fx / 100;
            let y = rect.top + height * fy / 100;
            let hit = unsafe { WindowFromPoint(POINT { x, y }) };
            if hit.is_null() {
                continue;
            }
            let root = unsafe { GetAncestor(hit, GA_ROOT) };
            sampled += 1;
            if root == hwnd || hit == hwnd {
                owned += 1;
            }
        }
    }
    sampled >= 8 && owned * 100 >= sampled * 75
}

fn force_foreground_window(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let foreground = GetForegroundWindow();
        let mut foreground_pid = 0u32;
        let foreground_thread = if !foreground.is_null() {
            GetWindowThreadProcessId(foreground, &mut foreground_pid)
        } else {
            0
        };
        let mut target_pid = 0u32;
        let target_thread = GetWindowThreadProcessId(hwnd, &mut target_pid);
        let current_thread = GetCurrentThreadId();
        let attach_foreground = foreground_thread != 0 && foreground_thread != current_thread;
        let attach_target = target_thread != 0 && target_thread != current_thread;
        if attach_foreground {
            let _ = AttachThreadInput(current_thread, foreground_thread, 1);
        }
        if attach_target && target_thread != foreground_thread {
            let _ = AttachThreadInput(current_thread, target_thread, 1);
        }
        let _ = AllowSetForegroundWindow(u32::MAX);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attach_target && target_thread != foreground_thread {
            let _ = AttachThreadInput(current_thread, target_thread, 0);
        }
        if attach_foreground {
            let _ = AttachThreadInput(current_thread, foreground_thread, 0);
        }
    }
}

fn find_window_by_pid(pid: u32) -> Option<HWND> {
    if pid == 0 {
        return None;
    }
    enumerate_visible_windows()
        .into_iter()
        .find(|hwnd| window_pid(*hwnd) == pid)
}

fn window_info_json(
    window_id: &str,
    app_name: &str,
    title: &str,
    rect: RECT,
    is_on_screen: bool,
    on_current_space: Option<bool>,
) -> Value {
    json!({
        "windowId": window_id,
        "appName": app_name,
        "title": title,
        "bounds": {
            "x": rect.left,
            "y": rect.top,
            "width": (rect.right - rect.left).max(0),
            "height": (rect.bottom - rect.top).max(0),
        },
        "isOnScreen": is_on_screen,
        "onCurrentSpace": on_current_space,
    })
}

fn running_app_entry(file_name: &str, full_path: &str, pid: u32) -> Value {
    let lower = file_name.to_ascii_lowercase();
    let display = std::path::Path::new(file_name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string());
    json!({
        "id": lower,
        "bundleId": lower,
        "displayName": display,
        "name": display,
        "app": file_name,
        "pid": pid,
        "isRunning": true,
        "identity": full_path,
        "path": full_path,
    })
}

fn running_apps_snapshot() -> Vec<Value> {
    let mut seen_pids = HashSet::new();
    let mut seen_packaged = HashSet::new();
    let mut apps = Vec::new();
    for hwnd in enumerate_top_level_windows(true) {
        let info = windows_app_info_for_hwnd(hwnd);
        if let Some(aumid) = info.get("aumid").and_then(Value::as_str) {
            let key = aumid.to_ascii_lowercase();
            if key.is_empty() || !seen_packaged.insert(key) {
                continue;
            }
            let display = info["app"].as_str().unwrap_or(aumid);
            let lower = aumid.to_ascii_lowercase();
            apps.push(json!({
                "id": lower,
                "bundleId": lower,
                "displayName": display,
                "name": display,
                "app": display,
                "aumid": aumid,
                "pid": info["pid"],
                "isRunning": true,
                "identity": aumid,
                "path": info["path"],
            }));
            continue;
        }
        let pid = window_pid(hwnd);
        if pid == 0 || !seen_pids.insert(pid) {
            continue;
        }
        let (file_name, full_path) = process_image_info(pid);
        if file_name.is_empty() {
            continue;
        }
        apps.push(running_app_entry(&file_name, &full_path, pid));
    }
    apps.sort_by(|lhs, rhs| {
        let l_id = lhs["id"].as_str().unwrap_or("");
        let r_id = rhs["id"].as_str().unwrap_or("");
        l_id.cmp(r_id)
    });
    apps
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledApp {
    id: String,
    display_name: String,
    path: String,
}

fn collect_shortcuts_from_root(root: &std::path::Path, depth: usize, out: &mut Vec<InstalledApp>) {
    if depth > 4 {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<std::fs::DirEntry> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_shortcuts_from_root(&path, depth + 1, out);
            continue;
        }
        let Some(ext) = path.extension().and_then(|value| value.to_str()) else {
            continue;
        };
        if !(ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("exe")) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let display = stem.trim();
        if display.is_empty() {
            continue;
        }
        let file_name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default();
        let id = if ext.eq_ignore_ascii_case("exe") {
            file_name.to_ascii_lowercase()
        } else {
            format!("{}.exe", display.to_ascii_lowercase())
        };
        out.push(InstalledApp {
            id,
            display_name: display.to_string(),
            path: path.to_string_lossy().to_string(),
        });
    }
}

fn registry_app_paths_for(root: HKEY, out: &mut Vec<InstalledApp>) {
    let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\0"
        .encode_utf16()
        .collect();
    let mut key: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return;
    }
    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 512];
        let mut name_len = name_buf.len() as u32;
        let result = unsafe {
            RegEnumKeyExW(
                key,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if result != 0 {
            break;
        }
        index += 1;
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sub: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(key, wide_name.as_ptr(), 0, KEY_READ, &mut sub) } != 0 {
            continue;
        }
        let mut value_type = 0u32;
        let mut size = 0u32;
        if unsafe {
            RegQueryValueExW(
                sub,
                std::ptr::null(),
                std::ptr::null(),
                &mut value_type,
                std::ptr::null_mut(),
                &mut size,
            )
        } == 0
            && size > 0
            && value_type == REG_SZ
        {
            let mut data = vec![0u8; size as usize];
            let mut read_size = size;
            if unsafe {
                RegQueryValueExW(
                    sub,
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut value_type,
                    data.as_mut_ptr(),
                    &mut read_size,
                )
            } == 0
            {
                let (pairs, _) = data[..read_size as usize].as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
                let path = String::from_utf16_lossy(&units)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                if !path.is_empty() {
                    let display = std::path::Path::new(&name)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone());
                    out.push(InstalledApp {
                        id: name.to_ascii_lowercase(),
                        display_name: display,
                        path,
                    });
                }
            }
        }
        unsafe {
            RegCloseKey(sub);
        }
    }
    unsafe {
        RegCloseKey(key);
    }
}

fn installed_apps_snapshot() -> Vec<InstalledApp> {
    let mut raw = Vec::new();
    if let Ok(program_data) = std::env::var("ProgramData") {
        let root =
            std::path::PathBuf::from(program_data).join("Microsoft\\Windows\\Start Menu\\Programs");
        collect_shortcuts_from_root(&root, 0, &mut raw);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let root =
            std::path::PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs");
        collect_shortcuts_from_root(&root, 0, &mut raw);
    }
    registry_app_paths_for(HKEY_LOCAL_MACHINE, &mut raw);
    registry_app_paths_for(HKEY_CURRENT_USER, &mut raw);
    // Packaged/UWP apps are not shortcuts in the Start Menu Programs folder;
    // enumerate their AUMIDs once through the shell's Start-apps catalog.
    raw.extend(start_apps_entries().iter().cloned());
    let mut deduped: HashMap<String, InstalledApp> = HashMap::new();
    for app in raw {
        let key = app.id.to_ascii_lowercase();
        match deduped.get(&key) {
            Some(existing)
                if existing.path.to_ascii_lowercase().ends_with(".exe")
                    || app.path.to_ascii_lowercase().ends_with(".lnk") => {}
            _ => {
                deduped.insert(key, app);
            }
        }
    }
    let mut apps: Vec<InstalledApp> = deduped.into_values().collect();
    apps.sort_by(|lhs, rhs| {
        lhs.display_name
            .to_lowercase()
            .cmp(&rhs.display_name.to_lowercase())
    });
    apps
}

fn installed_app_entry_json(app: &InstalledApp) -> Value {
    let id = app.id.to_ascii_lowercase();
    json!({
        "id": id,
        "bundleId": id,
        "displayName": app.display_name,
        "name": app.display_name,
        "app": app.display_name,
        "pid": Value::Null,
        "isRunning": false,
        "identity": app.path,
        "path": app.path,
    })
}

fn filter_and_sort_app_entries(entries: Vec<Value>, query: &str) -> Vec<Value> {
    let needle = query.trim().to_lowercase();
    let mut filtered: Vec<Value> = entries
        .into_iter()
        .filter(|entry| {
            if needle.is_empty() {
                return true;
            }
            [
                "displayName",
                "name",
                "bundleId",
                "id",
                "identity",
                "path",
                "app",
            ]
            .iter()
            .filter_map(|key| entry.get(*key).and_then(Value::as_str))
            .any(|value| value.to_lowercase().contains(&needle))
        })
        .collect();
    filtered.sort_by(|lhs, rhs| {
        let l_run = lhs["isRunning"].as_bool().unwrap_or(false);
        let r_run = rhs["isRunning"].as_bool().unwrap_or(false);
        if l_run != r_run {
            return r_run.cmp(&l_run);
        }
        let l_name = lhs["displayName"].as_str().unwrap_or("").to_lowercase();
        let r_name = rhs["displayName"].as_str().unwrap_or("").to_lowercase();
        l_name.cmp(&r_name)
    });
    filtered
}

fn find_apps_snapshot(query: &str) -> Vec<Value> {
    let running = running_apps_snapshot();
    let running_ids: HashSet<String> = running
        .iter()
        .filter_map(|entry| entry["id"].as_str().map(str::to_lowercase))
        .collect();
    let mut entries = running;
    for app in installed_apps_snapshot() {
        if running_ids.contains(&app.id.to_ascii_lowercase()) {
            continue;
        }
        entries.push(installed_app_entry_json(&app));
    }
    filter_and_sort_app_entries(entries, query)
}

/// CLSID_VirtualDesktopManager: the public shell COM service for virtual
/// desktop membership (Windows 10+).
const CLSID_VIRTUAL_DESKTOP_MANAGER: GUID = GUID::from_u128(0xaa509086_5ca9_4c25_8f95_589d3c07b48a);

/// RAII COM initialization for calls that may run on a thread which has not
/// initialized COM yet (unit tests, snapshot helpers). A thread that is
/// already initialized in a different apartment model keeps its state.
struct ComInitGuard {
    should_uninitialize: bool,
}

impl ComInitGuard {
    fn new() -> Self {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninitialize: result.is_ok(),
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn virtual_desktop_manager() -> Option<IVirtualDesktopManager> {
    unsafe { CoCreateInstance(&CLSID_VIRTUAL_DESKTOP_MANAGER, None, CLSCTX_INPROC_SERVER) }.ok()
}

/// Whether `hwnd` lives on the currently active virtual desktop. `None` when
/// the shell service is unavailable or rejects the window (reported as JSON
/// `null`, meaning Space membership is unknown).
fn on_current_virtual_desktop(
    manager: Option<&IVirtualDesktopManager>,
    hwnd: HWND,
) -> Option<bool> {
    let manager = manager?;
    unsafe { manager.IsWindowOnCurrentVirtualDesktop(windows::Win32::Foundation::HWND(hwnd)) }
        .ok()
        .map(|flag| flag.as_bool())
}

fn list_windows_snapshot(app: Option<&str>) -> Vec<Value> {
    let selector = app.map(str::trim).filter(|value| !value.is_empty());
    let _com = ComInitGuard::new();
    let desktop_manager = virtual_desktop_manager();
    let mut windows = Vec::new();
    for hwnd in enumerate_visible_windows() {
        if let Some(selector) = selector {
            if !window_matches_selector(hwnd, selector) {
                continue;
            }
        }
        let title = windows_window_title(hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let (rect, _minimized) = window_capture_bounds(hwnd);
        let info = windows_app_info_for_hwnd(hwnd);
        let app_name = info
            .get("app")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let on_screen = unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
        // A visible window may sit on another virtual desktop: it is on screen
        // in the desktop-manager sense yet not on the current space. `None`
        // (JSON null) means the shell service could not answer.
        let on_current_space = on_current_virtual_desktop(desktop_manager.as_ref(), hwnd);
        windows.push(window_info_json(
            &hwnd_to_id(hwnd),
            &app_name,
            &title,
            rect,
            on_screen,
            on_current_space,
        ));
    }
    // Present the main/largest window first; owned dialogs are smaller.
    windows.sort_by(|lhs, rhs| {
        let area = |window: &Value| -> i64 {
            let bounds = &window["bounds"];
            bounds["width"].as_i64().unwrap_or(0) * bounds["height"].as_i64().unwrap_or(0)
        };
        area(rhs).cmp(&area(lhs))
    });
    windows
}

#[derive(Debug, Clone)]
struct LaunchTarget {
    display: String,
    path: String,
    exe_name: Option<String>,
}

fn resolve_launch_target(selector: &str) -> Option<LaunchTarget> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    if path.is_file() {
        let file_name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| trimmed.to_string());
        let display = path
            .file_stem()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| file_name.clone());
        let exe_name = file_name
            .to_ascii_lowercase()
            .ends_with(".exe")
            .then(|| file_name.to_ascii_lowercase());
        return Some(LaunchTarget {
            display,
            path: trimmed.to_string(),
            exe_name,
        });
    }
    let lower = trimmed.to_lowercase();
    let candidates = installed_apps_snapshot();
    if let Some(entry) = candidates.iter().find(|entry| {
        let id_lower = entry.id.to_ascii_lowercase();
        id_lower == lower
            || id_lower.trim_end_matches(".exe") == lower
            || entry.display_name.eq_ignore_ascii_case(trimmed)
            || entry.path.eq_ignore_ascii_case(trimmed)
    }) {
        let exe_name = if entry.path.to_ascii_lowercase().ends_with(".exe") {
            std::path::Path::new(&entry.path)
                .file_name()
                .map(|value| value.to_string_lossy().to_ascii_lowercase())
        } else if entry.path.contains('!') {
            // AUMID: launch through AppsFolder and resolve windows by title.
            None
        } else {
            Some(entry.id.to_ascii_lowercase())
        };
        return Some(LaunchTarget {
            display: entry.display_name.clone(),
            path: entry.path.clone(),
            exe_name,
        });
    }
    let exe_name = if lower.ends_with(".exe") {
        lower.clone()
    } else {
        format!("{lower}.exe")
    };
    let resolved_path = if trimmed.contains(['\\', '/']) {
        None
    } else {
        find_exe_in_path(&exe_name)
    };
    Some(LaunchTarget {
        display: trimmed.to_string(),
        path: resolved_path.unwrap_or_else(|| trimmed.to_string()),
        exe_name: Some(exe_name),
    })
}

fn find_exe_in_path(name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path_var).collect();
    find_exe_in_paths(name, &dirs)
}

fn find_exe_in_paths(name: &str, dirs: &[std::path::PathBuf]) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidates: Vec<String> = if trimmed.to_ascii_lowercase().ends_with(".exe") {
        vec![trimmed.to_string()]
    } else {
        vec![format!("{trimmed}.exe"), trimmed.to_string()]
    };
    for dir in dirs {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full.to_string_lossy().to_string());
            }
        }
    }
    None
}

fn launch_target_info(target: &LaunchTarget) -> serde_json::Map<String, Value> {
    let exe = target
        .exe_name
        .clone()
        .unwrap_or_else(|| format!("{}.exe", target.display.to_ascii_lowercase()));
    json!({
        "id": exe,
        "bundleId": exe,
        "displayName": target.display,
        "name": target.display,
        "app": target.display,
        "pid": Value::Null,
        "isRunning": false,
        "identity": target.path,
        "path": target.path,
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

fn shell_execute_open(path: &str) -> Result<(), HelperError> {
    let operation: Vec<u16> = "open\0".encode_utf16().collect();
    let (file, params) = if path.contains('!') && !path.contains(['\\', '/']) {
        (
            "explorer.exe".to_string(),
            format!("shell:AppsFolder\\{path}"),
        )
    } else {
        (path.to_string(), String::new())
    };
    let file_wide: Vec<u16> = file.encode_utf16().chain(std::iter::once(0)).collect();
    let params_wide: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let params_ptr = if params.is_empty() {
        std::ptr::null()
    } else {
        params_wide.as_ptr()
    };
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file_wide.as_ptr(),
            params_ptr,
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) <= 32 {
        return Err(HelperError::new(
            "app_not_found",
            format!(
                "Could not launch {path} (ShellExecuteW returned {})",
                result as isize
            ),
        ));
    }
    Ok(())
}

fn exe_matches_launch_target(exe: &str, target: &LaunchTarget, selector: &str) -> bool {
    let exe = exe.to_ascii_lowercase();
    if let Some(expected) = &target.exe_name {
        if exe == expected.to_ascii_lowercase() {
            return true;
        }
    }
    let display = target.display.to_ascii_lowercase();
    let stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    stem == display
        || stem == display.strip_suffix(".exe").unwrap_or(&display)
        || exe == selector.trim().to_ascii_lowercase()
}

fn clipboard_open() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

const WM_PASTE: u32 = 0x0302;

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_GDIOBJFIRST: u32 = 0x0300;
const CF_GDIOBJLAST: u32 = 0x03FF;

enum ClipboardData {
    /// HGLOBAL-backed format bytes copied verbatim.
    Bytes(Vec<u8>),
    /// Owned HBITMAP copy (freed with `DeleteObject` unless transferred).
    Bitmap(isize),
    /// Raw LOGPALETTE bytes (rebuilt with `CreatePalette` on restore).
    Palette(Vec<u8>),
    /// Owned HENHMETAFILE copy (freed with `DeleteEnhMetaFile` unless transferred).
    EnhMetaFile(isize),
    /// Ownership was transferred back to the clipboard (or already freed).
    Empty,
}

impl Drop for ClipboardFormat {
    fn drop(&mut self) {
        match self.data {
            ClipboardData::Bitmap(handle) if handle != 0 => unsafe {
                DeleteObject(handle as HGDIOBJ);
            },
            ClipboardData::EnhMetaFile(handle) if handle != 0 => unsafe {
                DeleteEnhMetaFile(handle as HENHMETAFILE);
            },
            _ => {}
        }
    }
}

struct ClipboardFormat {
    format: u32,
    data: ClipboardData,
}

struct ClipboardSnapshot {
    formats: Vec<ClipboardFormat>,
}

fn capture_palette_bytes(handle: HANDLE) -> Option<Vec<u8>> {
    let size = unsafe { GetObjectW(handle as HGDIOBJ, 0, std::ptr::null_mut()) };
    if size <= 0 {
        return None;
    }
    let mut buffer = vec![0u8; size as usize];
    let copied = unsafe {
        GetObjectW(
            handle as HGDIOBJ,
            size,
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
        )
    };
    if copied == 0 {
        None
    } else {
        Some(buffer)
    }
}

/// Copy every clipboard format that can be faithfully duplicated.
/// HGLOBAL-backed formats (Unicode/ANSI text, HTML Format, Rich Text Format,
/// PNG, DIB, HDROP, custom registered formats, ...) are copied byte-for-byte;
/// CF_BITMAP, CF_PALETTE and CF_ENHMETAFILE get real GDI copies. Legacy
/// CF_METAFILEPICT and private GDI-object formats are skipped because their
/// handles embed resources that cannot be duplicated generically.
fn capture_clipboard() -> Option<ClipboardSnapshot> {
    if !clipboard_open() {
        return None;
    }
    let mut formats = Vec::new();
    let mut format = 0u32;
    for _ in 0..1024 {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        let handle = unsafe { GetClipboardData(format) };
        if handle.is_null() {
            continue;
        }
        let data = match format {
            CF_BITMAP => {
                let copy = unsafe { CopyImage(handle, IMAGE_BITMAP, 0, 0, 0) };
                if copy.is_null() {
                    continue;
                }
                ClipboardData::Bitmap(copy as isize)
            }
            CF_PALETTE => match capture_palette_bytes(handle) {
                Some(bytes) => ClipboardData::Palette(bytes),
                None => continue,
            },
            CF_ENHMETAFILE => {
                let copy = unsafe { CopyEnhMetaFileW(handle as HENHMETAFILE, std::ptr::null()) };
                if copy.is_null() {
                    continue;
                }
                ClipboardData::EnhMetaFile(copy as isize)
            }
            CF_METAFILEPICT | CF_GDIOBJFIRST..=CF_GDIOBJLAST => continue,
            _ => {
                let size = unsafe { GlobalSize(handle) };
                if size == 0 {
                    continue;
                }
                let pointer = unsafe { GlobalLock(handle) } as *const u8;
                if pointer.is_null() {
                    continue;
                }
                let bytes = unsafe { std::slice::from_raw_parts(pointer, size).to_vec() };
                unsafe {
                    GlobalUnlock(handle);
                }
                ClipboardData::Bytes(bytes)
            }
        };
        formats.push(ClipboardFormat { format, data });
    }
    unsafe {
        CloseClipboard();
    }
    Some(ClipboardSnapshot { formats })
}

/// Caller must hold the clipboard open.
fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> bool {
    let size = bytes.len().max(1);
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) };
    if hmem.is_null() {
        return false;
    }
    let pointer = unsafe { GlobalLock(hmem) } as *mut u8;
    if pointer.is_null() {
        unsafe {
            GlobalFree(hmem);
        }
        return false;
    }
    unsafe {
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
        }
        GlobalUnlock(hmem);
        let stored = SetClipboardData(format, hmem);
        if stored.is_null() {
            GlobalFree(hmem);
            false
        } else {
            true
        }
    }
}

/// Put a snapshot back onto the clipboard in its original format order. A
/// no-op snapshot restores an empty clipboard.
fn restore_clipboard(mut snapshot: ClipboardSnapshot) -> Result<(), HelperError> {
    if !clipboard_open() {
        return Err(HelperError::new(
            "clipboard_failed",
            "Could not open the Windows clipboard to restore it.",
        ));
    }
    let mut restored_all = true;
    let result = unsafe {
        if EmptyClipboard() == 0 {
            Err(HelperError::new(
                "clipboard_failed",
                "EmptyClipboard failed while restoring the clipboard.",
            ))
        } else {
            for entry in &mut snapshot.formats {
                let data = std::mem::replace(&mut entry.data, ClipboardData::Empty);
                let ok = match data {
                    ClipboardData::Bytes(bytes) => set_clipboard_bytes(entry.format, &bytes),
                    ClipboardData::Palette(bytes) => {
                        let mut aligned: Vec<u16> = vec![0u16; bytes.len().div_ceil(2)];
                        std::ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            aligned.as_mut_ptr() as *mut u8,
                            bytes.len(),
                        );
                        let palette = CreatePalette(aligned.as_ptr() as *const LOGPALETTE);
                        if palette.is_null() {
                            false
                        } else {
                            let stored = SetClipboardData(CF_PALETTE, palette as HANDLE);
                            if stored.is_null() {
                                DeleteObject(palette as HGDIOBJ);
                                false
                            } else {
                                true
                            }
                        }
                    }
                    ClipboardData::Bitmap(handle) => {
                        let stored = SetClipboardData(CF_BITMAP, handle as HANDLE);
                        if stored.is_null() {
                            DeleteObject(handle as HGDIOBJ);
                            false
                        } else {
                            true
                        }
                    }
                    ClipboardData::EnhMetaFile(handle) => {
                        let stored = SetClipboardData(CF_ENHMETAFILE, handle as HANDLE);
                        if stored.is_null() {
                            DeleteEnhMetaFile(handle as HENHMETAFILE);
                            false
                        } else {
                            true
                        }
                    }
                    ClipboardData::Empty => true,
                };
                restored_all &= ok;
            }
            if restored_all {
                Ok(())
            } else {
                Err(HelperError::new(
                    "clipboard_failed",
                    "Some clipboard formats could not be restored.",
                ))
            }
        }
    };
    unsafe {
        CloseClipboard();
    }
    result
}

/// Bound how long `paste` keeps its own text on the clipboard. A fixed delay
/// is either too short for slow apps or wastes time for fast ones: wait until
/// the target window answers a round-trip probe (bounded), plus a short grace
/// period so it can finish reading the clipboard.
fn wait_for_paste_settle(target: Option<HWND>, max_wait: Duration) {
    let started = Instant::now();
    std::thread::sleep(Duration::from_millis(25));
    let Some(hwnd) = target.filter(|hwnd| !hwnd.is_null()) else {
        // No window to probe (e.g. a non-GUI paste target): keep a
        // conservative fixed grace.
        std::thread::sleep(Duration::from_millis(125));
        return;
    };
    while started.elapsed() < max_wait {
        if unsafe { IsWindow(hwnd) } == 0 {
            break;
        }
        let mut result: usize = 0;
        let answered = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                80,
                &mut result,
            )
        };
        if answered != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let minimum = Duration::from_millis(60);
    let elapsed = started.elapsed();
    if elapsed < minimum {
        std::thread::sleep(minimum - elapsed);
    }
}

/// A 32-bit BGRA surface is blank when every pixel is zero — what
/// `PrintWindow` leaves behind when it reports success without painting.
fn surface_is_blank(bits: *const u8, len: usize) -> bool {
    if bits.is_null() || len == 0 {
        return true;
    }
    let pixels = unsafe { std::slice::from_raw_parts(bits, len) };
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel == &[0, 0, 0, 0])
}

fn write_clipboard_text(text: &str) -> Result<(), HelperError> {
    if !clipboard_open() {
        return Err(HelperError::new(
            "clipboard_failed",
            "Could not open the Windows clipboard.",
        ));
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    let result = unsafe {
        if EmptyClipboard() == 0 {
            Err(HelperError::new(
                "clipboard_failed",
                "EmptyClipboard failed.",
            ))
        } else {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem.is_null() {
                Err(HelperError::new(
                    "clipboard_failed",
                    "GlobalAlloc failed for the clipboard buffer.",
                ))
            } else {
                let pointer = GlobalLock(hmem) as *mut u8;
                if pointer.is_null() {
                    GlobalFree(hmem);
                    Err(HelperError::new(
                        "clipboard_failed",
                        "GlobalLock failed for the clipboard buffer.",
                    ))
                } else {
                    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, pointer, bytes);
                    GlobalUnlock(hmem);
                    let stored = SetClipboardData(CF_UNICODETEXT, hmem);
                    if stored.is_null() {
                        GlobalFree(hmem);
                        Err(HelperError::new(
                            "clipboard_failed",
                            "SetClipboardData failed for CF_UNICODETEXT.",
                        ))
                    } else {
                        Ok(())
                    }
                }
            }
        }
    };
    unsafe {
        CloseClipboard();
    }
    result
}

/// Wrap an HTML fragment in the Windows CF_HTML header ("HTML Format").
/// Offsets are UTF-8 byte positions and the buffer is NUL-terminated for
/// consumers that expect a C string; `EndHTML` still excludes the terminator.
fn build_cf_html(fragment: &str) -> Vec<u8> {
    let header_len =
        format!("Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n", 0, 0, 0, 0)
            .len();
    let prefix = "<html><body>\r\n<!--StartFragment-->";
    let suffix = "<!--EndFragment-->\r\n</body></html>";
    let start_html = header_len;
    let start_fragment = start_html + prefix.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + suffix.len();
    let mut bytes = format!(
        "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n",
        start_html, end_html, start_fragment, end_fragment
    )
    .into_bytes();
    bytes.extend_from_slice(prefix.as_bytes());
    bytes.extend_from_slice(fragment.as_bytes());
    bytes.extend_from_slice(suffix.as_bytes());
    bytes.push(0);
    bytes
}

/// Put HTML on the clipboard as the registered `HTML Format` (CF_HTML).
fn write_clipboard_html(fragment: &str) -> Result<(), HelperError> {
    let name: Vec<u16> = "HTML Format"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
    if format == 0 {
        return Err(HelperError::new(
            "clipboard_failed",
            "RegisterClipboardFormatW(\"HTML Format\") failed.",
        ));
    }
    let bytes = build_cf_html(fragment);
    if !clipboard_open() {
        return Err(HelperError::new(
            "clipboard_failed",
            "Could not open the Windows clipboard.",
        ));
    }
    let result = unsafe {
        if EmptyClipboard() == 0 {
            Err(HelperError::new(
                "clipboard_failed",
                "EmptyClipboard failed.",
            ))
        } else if set_clipboard_bytes(format, &bytes) {
            Ok(())
        } else {
            Err(HelperError::new(
                "clipboard_failed",
                "SetClipboardData failed for HTML Format.",
            ))
        }
    };
    unsafe {
        CloseClipboard();
    }
    result
}

struct KeyEventSpec {
    vk: u16,
    extended: bool,
    modifiers: Vec<u16>,
}

/// Resolve a key or chord (`ctrl+shift+delete`, `win`, `ctrl++`) to the final
/// virtual key, whether it is an extended key, and any modifiers (including
/// layout-required Shift/Ctrl/Alt) that must be held with it.
fn resolve_key_chord(combo: &str) -> Option<KeyEventSpec> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(vk) = modifier_vk(&lower) {
        return Some(KeyEventSpec {
            vk,
            extended: vk == VK_LWIN,
            modifiers: Vec::new(),
        });
    }
    let (modifier_names, key_part) = parse_combo(trimmed)?;
    let mut modifiers = Vec::new();
    for name in modifier_names {
        let vk = modifier_vk(name)?;
        if !modifiers.contains(&vk) {
            modifiers.push(vk);
        }
    }
    let key_lower = key_part.to_ascii_lowercase();
    let (vk, extended, shift, ctrl, alt) =
        if let Some((vk, extended)) = virtual_key_for_name(&key_lower) {
            (vk, extended, false, false, false)
        } else if let Some(vk) = modifier_vk(&key_lower) {
            // `ctrl+shift`, `ctrl+win`: the chord ends on a modifier key.
            (vk, vk == VK_LWIN, false, false, false)
        } else if key_part.chars().count() == 1 {
            let ch = key_part.chars().next()?;
            let (vk, shift, ctrl, alt) = char_virtual_key(ch)?;
            (vk, false, shift, ctrl, alt)
        } else {
            return None;
        };
    if shift && !modifiers.contains(&VK_LSHIFT) && !modifiers.contains(&VK_SHIFT) {
        modifiers.push(VK_LSHIFT);
    }
    if ctrl && !modifiers.contains(&VK_CONTROL) {
        modifiers.push(VK_CONTROL);
    }
    if alt && !modifiers.contains(&VK_MENU) && !modifiers.contains(&VK_LMENU) {
        modifiers.push(VK_LMENU);
    }
    Some(KeyEventSpec {
        vk,
        extended,
        modifiers,
    })
}

fn parse_key_event_spec(key: &str) -> Option<KeyEventSpec> {
    resolve_key_chord(key)
}

fn build_key_lparam(scan: u16, extended: bool, up: bool) -> isize {
    let mut value = 1u32 | ((scan as u32) << 16);
    if extended {
        value |= 1 << 24;
    }
    if up {
        value |= (1 << 30) | (1 << 31);
    }
    value as isize
}

fn post_key_message(hwnd: HWND, vk: u16, extended: bool, up: bool) -> bool {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let message = if up { WM_KEYUP } else { WM_KEYDOWN };
    post_windows_message(
        hwnd,
        message,
        vk as usize,
        build_key_lparam(scan, extended, up),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

    const WM_GETTEXT: u32 = 0x000D;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(label: &str) -> std::path::PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "future-win-backend-test-{}-{}-{}",
            std::process::id(),
            label,
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_windows_combos() {
        assert_eq!(parse_combo("ctrl+s"), Some((vec!["ctrl"], "s")));
        assert_eq!(parse_combo("return"), Some((vec![], "return")));
        assert_eq!(
            parse_combo("cmd+shift+tab"),
            Some((vec!["cmd", "shift"], "tab"))
        );
        assert_eq!(modifier_vk("control"), Some(VK_CONTROL));
        assert_eq!(modifier_vk("option"), Some(VK_LMENU));
        assert_eq!(modifier_vk("meta"), Some(VK_LWIN));
        assert!(modifier_vk("nope").is_none());
        assert_eq!(virtual_key_for_name("f12"), Some((VK_F1 + 11, false)));
        assert_eq!(virtual_key_for_name("delete"), Some((VK_DELETE, true)));
        assert_eq!(virtual_key_for_name("backspace"), Some((VK_BACK, false)));
        // A literal plus key survives chord splitting (`ctrl++` zoom in).
        assert_eq!(parse_combo("+"), Some((vec![], "+")));
        assert_eq!(parse_combo("ctrl++"), Some((vec!["ctrl"], "+")));
        assert_eq!(
            parse_combo("cmd+shift++"),
            Some((vec!["cmd", "shift"], "+"))
        );
    }

    #[test]
    fn delete_and_backspace_map_to_distinct_windows_keys() {
        // On Windows "delete" is the forward Delete key, not Backspace.
        let delete = parse_key_event_spec("delete").expect("delete");
        assert_eq!(delete.vk, VK_DELETE);
        assert!(delete.extended, "Delete is an extended key");
        assert!(delete.modifiers.is_empty());

        let backspace = parse_key_event_spec("backspace").expect("backspace");
        assert_eq!(backspace.vk, VK_BACK);
        assert!(!backspace.extended);

        let chord = parse_key_event_spec("ctrl+shift+delete").expect("chord");
        assert_eq!(chord.vk, VK_DELETE);
        assert!(chord.extended);
        assert!(chord.modifiers.contains(&VK_CONTROL));
        assert!(chord.modifiers.contains(&VK_LSHIFT));

        let plus = parse_key_event_spec("ctrl++").expect("ctrl++");
        let (plus_vk, _, _, _) = char_virtual_key('+').expect("+");
        assert_eq!(plus.vk, plus_vk);
        assert!(!plus.extended);
        assert!(plus.modifiers.contains(&VK_CONTROL));

        let ctrl_shift = parse_key_event_spec("ctrl+shift").expect("ctrl+shift");
        assert_eq!(ctrl_shift.vk, VK_LSHIFT);
        assert!(ctrl_shift.modifiers.contains(&VK_CONTROL));

        // `key`/`pressKey` also accept single modifier keys (e.g. pressKey("win")).
        let win = resolve_key_chord("win").expect("win");
        assert_eq!(win.vk, VK_LWIN);
        assert!(win.extended);
    }

    #[test]
    fn normalized_typed_chars_collapse_crlf_and_cr_to_one_newline() {
        assert_eq!(
            normalized_typed_chars("one\r\ntwo\rthree\nfour"),
            vec![
                'o', 'n', 'e', '\n', 't', 'w', 'o', '\n', 't', 'h', 'r', 'e', 'e', '\n', 'f', 'o',
                'u', 'r'
            ]
        );
        // Trailing CRLF yields exactly one Enter, not two.
        assert_eq!(normalized_typed_chars("a\r\n"), vec!['a', '\n']);
        assert_eq!(
            normalized_typed_chars("a\r\r\n\n"),
            vec!['a', '\n', '\n', '\n']
        );
        assert_eq!(
            normalized_typed_chars("tab\there"),
            vec!['t', 'a', 'b', '\t', 'h', 'e', 'r', 'e']
        );
        assert_eq!(normalized_typed_chars("中文\r\n"), vec!['中', '文', '\n']);
        assert!(normalized_typed_chars("").is_empty());
    }

    #[test]
    fn show_window_outcome_requires_visible_unminimized_state() {
        assert_eq!(show_window_outcome(false, false, true), (true, false));
        assert_eq!(show_window_outcome(true, false, true), (true, true));
        // Restore failed: still minimized is not "shown" or "restored".
        assert_eq!(show_window_outcome(true, true, true), (false, false));
        // Hidden window that ShowWindow failed to reveal is not "shown".
        assert_eq!(show_window_outcome(false, false, false), (false, false));
    }

    #[test]
    fn parses_window_ids_decimal_hex_and_rejects_zero_or_garbage() {
        assert_eq!(parse_window_id_parts(" 12345 "), Some(12345));
        assert_eq!(parse_window_id_parts("0x1A2B"), Some(0x1A2B));
        assert_eq!(parse_window_id_parts("0XFF"), Some(0xFF));
        assert_eq!(parse_window_id_parts("0"), None);
        assert_eq!(parse_window_id_parts("0x0"), None);
        assert_eq!(parse_window_id_parts("   "), None);
        assert_eq!(parse_window_id_parts("not-a-hwnd"), None);
        assert_eq!(parse_window_id_parts("0xZZ"), None);
    }

    #[test]
    fn parses_key_event_specs_for_modifiers_chords_and_extended_keys() {
        let ctrl = parse_key_event_spec("ctrl").expect("ctrl");
        assert_eq!(ctrl.vk, VK_CONTROL);
        assert!(!ctrl.extended);
        assert!(ctrl.modifiers.is_empty());

        let win = parse_key_event_spec("win").expect("win");
        assert_eq!(win.vk, VK_LWIN);
        assert!(win.extended, "Win key must be flagged extended");

        let right = parse_key_event_spec("right").expect("right");
        assert_eq!(right.vk, VK_RIGHT);
        assert!(right.extended);

        let chord = parse_key_event_spec("ctrl+shift+return").expect("chord");
        assert_eq!(chord.vk, VK_RETURN);
        assert!(chord.modifiers.contains(&VK_CONTROL));
        assert!(chord.modifiers.contains(&VK_LSHIFT));
        assert_eq!(
            chord
                .modifiers
                .iter()
                .filter(|vk| **vk == VK_CONTROL)
                .count(),
            1,
            "modifiers must not repeat"
        );

        // A shifted character adds Shift to the modifier list.
        let shifted = parse_key_event_spec("shift+a").expect("shift+a");
        assert_ne!(shifted.vk, 0);
        assert!(shifted.modifiers.contains(&VK_LSHIFT));
        assert!(!shifted.modifiers.contains(&VK_CONTROL));

        assert!(parse_key_event_spec("").is_none());
        assert!(parse_key_event_spec("ctrl+").is_none());
        assert!(parse_key_event_spec("ctrl+notakey").is_none());
    }

    #[test]
    fn key_lparam_sets_scan_extended_and_keyup_bits() {
        let down = build_key_lparam(0x1e, false, false) as u32;
        assert_eq!(down, 1 | (0x1e << 16));
        let extended = build_key_lparam(0x4d, true, false) as u32;
        assert_eq!(extended & (1 << 24), 1 << 24);
        assert_eq!(extended & (1 << 31), 0);
        let up = build_key_lparam(0x1e, false, true) as u32;
        assert_eq!(up & (1 << 30), 1 << 30);
        assert_eq!(up & (1 << 31), 1 << 31);
        assert_eq!(up & 0xffff, 1);
    }

    #[test]
    fn window_info_json_reports_bounds_and_flags() {
        let info = window_info_json(
            "42",
            "notepad.exe",
            "Notes",
            RECT {
                left: 10,
                top: 20,
                right: 210,
                bottom: 170,
            },
            true,
            Some(false),
        );
        assert_eq!(info["windowId"], "42");
        assert_eq!(info["appName"], "notepad.exe");
        assert_eq!(info["title"], "Notes");
        assert_eq!(info["bounds"]["x"], 10);
        assert_eq!(info["bounds"]["y"], 20);
        assert_eq!(info["bounds"]["width"], 200);
        assert_eq!(info["bounds"]["height"], 150);
        assert_eq!(info["isOnScreen"], true);
        // A visible window on another virtual desktop is on screen but not on
        // the current space; the field must come from the desktop query, not
        // mirror isOnScreen.
        assert_eq!(info["onCurrentSpace"], false);

        // Unknown Space membership is null, not a guess derived from
        // isOnScreen (null and false have different meanings).
        let unknown = window_info_json(
            "43",
            "notepad.exe",
            "Notes",
            RECT {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            },
            true,
            None,
        );
        assert!(unknown["onCurrentSpace"].is_null(), "{unknown}");
    }

    #[test]
    fn filter_and_sort_apps_puts_running_first_and_matches_any_field() {
        let entries = vec![
            json!({"id": "zeta.exe", "displayName": "Zeta", "isRunning": false, "path": "C:\\Zeta\\zeta.exe"}),
            json!({"id": "alpha.exe", "displayName": "Alpha", "isRunning": true, "path": "C:\\Alpha\\alpha.exe"}),
            json!({"id": "notepad.exe", "displayName": "Notepad", "isRunning": false, "path": "C:\\Windows\\notepad.exe"}),
        ];
        let all = filter_and_sort_app_entries(entries.clone(), "");
        assert_eq!(all[0]["id"], "alpha.exe", "running app sorts first");
        assert_eq!(all[1]["id"], "notepad.exe");
        assert_eq!(all[2]["id"], "zeta.exe");

        let query = filter_and_sort_app_entries(entries.clone(), "  NOTEPAD ");
        assert_eq!(query.len(), 1);
        assert_eq!(query[0]["id"], "notepad.exe");

        let by_path = filter_and_sort_app_entries(entries, "zeta\\");
        assert_eq!(by_path.len(), 1);
        assert_eq!(by_path[0]["id"], "zeta.exe");
    }

    #[test]
    fn collect_shortcuts_walks_nested_dirs_and_names_ids_consistently() {
        let dir = temp_test_dir("shortcuts");
        let nested = dir.join("Tools");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.join("My App.lnk"), b"").unwrap();
        std::fs::write(dir.join("readme.txt"), b"").unwrap();
        std::fs::write(nested.join("Widget.EXE"), b"").unwrap();
        let mut out = Vec::new();
        collect_shortcuts_from_root(&dir, 0, &mut out);
        let _ = std::fs::remove_dir_all(&dir);

        let ids: Vec<&str> = out.iter().map(|app| app.id.as_str()).collect();
        assert!(ids.contains(&"my app.exe"), "{ids:?}");
        assert!(ids.contains(&"widget.exe"), "{ids:?}");
        assert_eq!(out.len(), 2, "non-shortcut files must be ignored");
        let lnk = out.iter().find(|app| app.id == "my app.exe").unwrap();
        assert_eq!(lnk.display_name, "My App");
        assert!(lnk.path.ends_with("My App.lnk"));
    }

    #[test]
    fn launch_target_matching_accepts_selector_stems_and_exe_names() {
        let target = LaunchTarget {
            display: "Notepad".into(),
            path: "notepad.exe".into(),
            exe_name: Some("notepad.exe".into()),
        };
        assert!(exe_matches_launch_target("notepad.exe", &target, "notepad"));
        assert!(exe_matches_launch_target("NOTEPAD.EXE", &target, "notepad"));
        assert!(exe_matches_launch_target("notepad", &target, "notepad"));
        assert!(!exe_matches_launch_target("calc.exe", &target, "notepad"));
        assert!(!exe_matches_launch_target("", &target, "notepad"));

        assert!(selector_matches_window_title(
            "Untitled - Notepad",
            "notepad.exe",
            "notepad"
        ));
        assert!(selector_matches_window_title(
            "Untitled - Notepad",
            "notepad",
            "notepad"
        ));
        assert!(selector_matches_window_title(
            "Notes - app",
            "notes.exe",
            "notes"
        ));
        assert!(!selector_matches_window_title(
            "Other window",
            "notepad.exe",
            "notepad"
        ));
        assert!(!selector_matches_window_title("", "notepad.exe", "notepad"));
        assert!(!selector_matches_window_title("Any title", "", ""));
    }

    #[test]
    fn find_exe_in_paths_prefers_exact_exe_in_listed_dirs() {
        let dir = temp_test_dir("path");
        std::fs::write(dir.join("DemoTool.exe"), b"").unwrap();
        let dirs = vec![dir.clone()];
        let found = find_exe_in_paths("DemoTool", &dirs).expect("bare name resolves");
        assert!(found.ends_with("DemoTool.exe"), "{found}");
        let found = find_exe_in_paths("DemoTool.exe", &dirs).expect("exe name resolves");
        assert!(found.ends_with("DemoTool.exe"), "{found}");
        assert!(find_exe_in_paths("missing", &dirs).is_none());
        assert!(find_exe_in_paths("  ", &dirs).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_launch_target_resolves_existing_files_and_bare_names_via_path() {
        let dir = temp_test_dir("launch");
        let exe_path = dir.join("Widget.exe");
        std::fs::write(&exe_path, b"").unwrap();
        let direct = resolve_launch_target(&exe_path.to_string_lossy()).expect("existing file");
        assert_eq!(direct.path, exe_path.to_string_lossy());
        assert_eq!(direct.display, "Widget");
        assert_eq!(direct.exe_name.as_deref(), Some("widget.exe"));

        // A bare selector not in installed shortcuts/PATH still maps to an
        // .exe name for ShellExecuteW.
        let bare = resolve_launch_target("definitely-not-installed-cua-selector")
            .expect("fallback target");
        assert_eq!(
            bare.exe_name.as_deref(),
            Some("definitely-not-installed-cua-selector.exe")
        );
        assert_eq!(bare.path, "definitely-not-installed-cua-selector");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_launch_target_finds_bare_names_on_path() {
        let dir = temp_test_dir("path-launch");
        std::fs::write(dir.join("PathOnlyTool.exe"), b"").unwrap();
        let original = std::env::var_os("PATH");
        let mut paths = vec![dir.clone()];
        if let Some(original) = &original {
            paths.extend(std::env::split_paths(original));
        }
        let joined = std::env::join_paths(paths).unwrap();
        std::env::set_var("PATH", &joined);
        let target = resolve_launch_target("PathOnlyTool");
        match original {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
        let _ = std::fs::remove_dir_all(&dir);

        let target = target.expect("fallback target");
        assert_eq!(target.exe_name.as_deref(), Some("pathonlytool.exe"));
        assert!(
            target
                .path
                .to_ascii_lowercase()
                .ends_with("pathonlytool.exe"),
            "bare selector should resolve to its PATH executable, got {}",
            target.path
        );
    }

    fn read_clipboard_format(format: u32) -> Option<Vec<u8>> {
        if !clipboard_open() {
            return None;
        }
        let bytes = unsafe {
            let handle = GetClipboardData(format);
            if handle.is_null() {
                None
            } else {
                let size = GlobalSize(handle);
                let pointer = GlobalLock(handle) as *const u8;
                let result = if pointer.is_null() || size == 0 {
                    None
                } else {
                    Some(std::slice::from_raw_parts(pointer, size).to_vec())
                };
                if !pointer.is_null() {
                    GlobalUnlock(handle);
                }
                result
            }
        };
        unsafe {
            CloseClipboard();
        }
        bytes
    }

    /// Puts the caller's original clipboard contents back even when an
    /// assertion panics mid-test.
    struct ClipboardRestoreGuard(Option<ClipboardSnapshot>);

    impl Drop for ClipboardRestoreGuard {
        fn drop(&mut self) {
            if let Some(snapshot) = self.0.take() {
                let _ = restore_clipboard(snapshot);
            }
        }
    }

    #[test]
    fn clamp_points_handle_negative_virtual_origin_and_edges() {
        // Secondary monitor to the left/above the primary: virtual origin is
        // negative and physical pixel coordinates are preserved (mixed-DPI
        // layouts still use physical pixels here).
        assert_eq!(
            clamp_point_to_virtual_screen(-500.4, -200.6, -1920, -1080, 3840, 2160),
            (-500, -201)
        );
        // Exact outer boundary clamps to the last physical pixel.
        assert_eq!(
            clamp_point_to_virtual_screen(1920.0, 1080.0, 0, 0, 1920, 1080),
            (1919, 1079)
        );
        assert_eq!(
            clamp_point_to_virtual_screen(-9999.0, 9999.0, -1920, 0, 3840, 1080),
            (-1920, 1079)
        );
        // Degenerate virtual size never panics and pins to the origin.
        assert_eq!(
            clamp_point_to_virtual_screen(50.0, 50.0, 10, 20, 0, 0),
            (10, 20)
        );
    }

    #[test]
    fn virtual_screen_rect_checks_respect_edges_and_mixed_dpi_physical_bounds() {
        // A 225%-scaled window on a negative-origin secondary monitor fits
        // entirely in physical virtual-screen coordinates.
        let rect = RECT {
            left: -1656,
            top: -300,
            right: -330,
            bottom: 700,
        };
        assert!(rect_within_virtual_screen(rect, -1920, -1080, 3840, 2160));
        // Exact right/bottom edges are inclusive; one physical pixel past is not.
        let touching = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(rect_within_virtual_screen(touching, 0, 0, 1920, 1080));
        assert!(!rect_within_virtual_screen(
            RECT {
                left: 0,
                top: 0,
                right: 1921,
                bottom: 1080,
            },
            0,
            0,
            1920,
            1080
        ));
        // Negative-origin monitor boundary: left/top inclusive.
        assert!(rect_within_virtual_screen(rect, -1656, -300, 1656, 1000));
        assert!(!rect_within_virtual_screen(rect, -1655, -300, 2000, 1000));
        // Degenerate or empty rectangles are rejected.
        assert!(!rect_within_virtual_screen(
            RECT {
                left: 10,
                top: 10,
                right: 10,
                bottom: 20,
            },
            0,
            0,
            100,
            100
        ));
        assert!(!rect_within_virtual_screen(touching, 0, 0, 0, 1080));
    }

    #[test]
    fn uia_cache_request_lists_stay_scoped_to_walk_consumers() {
        // Seven element properties (including RuntimeId for the isolated
        // worker's lazy target resolution) and seven control patterns, no
        // duplicates.
        assert_eq!(UIA_CACHE_PROPERTY_IDS.len(), 7);
        assert_eq!(UIA_CACHE_PATTERN_IDS.len(), 7);
        let property_ids: Vec<i32> = UIA_CACHE_PROPERTY_IDS.iter().map(|id| id.0).collect();
        let mut unique = property_ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), property_ids.len());
        for required in [
            UIA_ControlTypePropertyId.0,
            UIA_NamePropertyId.0,
            UIA_AutomationIdPropertyId.0,
            UIA_ClassNamePropertyId.0,
            UIA_HasKeyboardFocusPropertyId.0,
            UIA_IsEnabledPropertyId.0,
            UIA_RuntimeIdPropertyId.0,
        ] {
            assert!(
                property_ids.contains(&required),
                "missing property {required}"
            );
        }
        // BoundingRectangle is intentionally not cached by the walk.
        assert!(!property_ids
            .contains(&windows::Win32::UI::Accessibility::UIA_BoundingRectanglePropertyId.0));
        let pattern_ids: Vec<i32> = UIA_CACHE_PATTERN_IDS.iter().map(|id| id.0).collect();
        let mut unique_patterns = pattern_ids.clone();
        unique_patterns.sort_unstable();
        unique_patterns.dedup();
        assert_eq!(unique_patterns.len(), pattern_ids.len());
        for required in [
            UIA_InvokePatternId.0,
            UIA_TogglePatternId.0,
            UIA_SelectionItemPatternId.0,
            UIA_ExpandCollapsePatternId.0,
            UIA_ValuePatternId.0,
            UIA_RangeValuePatternId.0,
            UIA_TextPatternId.0,
        ] {
            assert!(
                pattern_ids.contains(&required),
                "missing pattern {required}"
            );
        }
        // BuildCache roles still map from control type ids.
        assert_eq!(uia_role(UIA_ButtonControlTypeId.0), "button");
        assert_eq!(uia_role(UIA_EditControlTypeId.0), "textfield");
        assert_eq!(uia_role(UIA_WindowControlTypeId.0), "window");
    }

    #[test]
    fn worker_timeout_env_parsing_clamps_and_defaults() {
        assert_eq!(parse_timeout_ms(None, 8000, 500, 60000), 8000);
        assert_eq!(parse_timeout_ms(Some("2500"), 8000, 500, 60000), 2500);
        assert_eq!(parse_timeout_ms(Some("10"), 8000, 500, 60000), 500);
        assert_eq!(parse_timeout_ms(Some("999999"), 8000, 500, 60000), 60000);
        assert_eq!(parse_timeout_ms(Some("0"), 8000, 500, 60000), 8000);
        assert_eq!(parse_timeout_ms(Some("abc"), 8000, 500, 60000), 8000);
        assert_eq!(
            worker_timeout_for(
                "FUTURE_CUA_UIA_WORKER_TIMEOUT_MS",
                Some("1234"),
                8000,
                500,
                60000
            ),
            1234
        );
    }

    #[test]
    fn worker_uia_tree_response_parses_targets_runtime_ids_and_aliases() {
        let header = json!({
            "ok": true,
            "tree": {
                "app": {"app": "notepad.exe", "bundleId": "notepad.exe", "pid": 42},
                "windowTitle": "Notes",
                "lines": ["button [0] Save"],
                "elementCount": 1,
                "actionableCount": 1,
                "truncated": false
            },
            "aliases": {"Save": ["0"]},
            "targets": [{"id": "0", "role": "button", "runtimeId": [42, 7, -1]}]
        });
        let (tree, targets, aliases) =
            parse_worker_uia_tree(&header).expect("parse worker tree response");
        assert_eq!(tree.window_title, "Notes");
        assert_eq!(tree.lines, vec!["button [0] Save".to_string()]);
        assert_eq!(tree.app["app"], "notepad.exe");
        assert_eq!(tree.element_count, 1);
        assert_eq!(tree.actionable_count, 1);
        assert!(!tree.truncated);
        assert_eq!(aliases.get("Save"), Some(&vec!["0".to_string()]));
        let target = targets.get("0").expect("target 0");
        assert_eq!(target.role, "button");
        assert_eq!(target.runtime_id.as_deref(), Some(&[42, 7, -1][..]));
        assert!(target.element.is_none());

        // Missing runtime id is rejected so the caller falls back in-process.
        let missing_runtime = json!({
            "ok": true,
            "tree": {
                "app": {},
                "windowTitle": "",
                "lines": [],
                "elementCount": 1,
                "actionableCount": 1,
                "truncated": false
            },
            "aliases": {},
            "targets": [{"id": "0", "role": "button"}]
        });
        assert!(parse_worker_uia_tree(&missing_runtime).is_err());

        // Actionable count mismatch is rejected as an untrustworthy response.
        let mismatched = json!({
            "ok": true,
            "tree": {
                "app": {},
                "windowTitle": "",
                "lines": [],
                "elementCount": 1,
                "actionableCount": 2,
                "truncated": false
            },
            "aliases": {},
            "targets": [{"id": "0", "role": "button", "runtimeId": [1]}]
        });
        assert!(parse_worker_uia_tree(&mismatched).is_err());
    }

    #[test]
    fn print_window_worker_response_checks_blank_errors_and_byte_counts() {
        let width = 2;
        let height = 1;
        let pending_blank = json!({"ok": true, "blank": true, "rawBytes": 0});
        assert_eq!(
            parse_print_window_response(&pending_blank, &[], width, height),
            Ok(None)
        );
        let pixels = vec![1u8; 8];
        let header = json!({"ok": true, "blank": false, "rawBytes": 8});
        let image = parse_print_window_response(&header, &pixels, width, height)
            .expect("parse image")
            .expect("non-blank image");
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.as_raw(), &pixels);

        // Byte-count mismatch and unexpected image size are rejected.
        let wrong_len = json!({"ok": true, "blank": false, "rawBytes": 8});
        assert!(parse_print_window_response(&wrong_len, &pixels[..4], width, height).is_err());
        assert!(parse_print_window_response(&header, &pixels, 3, 1).is_err());

        // Worker-level errors carry through for the in-process fallback.
        let failed = json!({"ok": false, "error": {"code": "capture_failed", "message": "hung"}});
        assert_eq!(
            parse_print_window_response(&failed, &[], width, height),
            Err("hung".to_string())
        );
    }

    #[test]
    fn clipboard_snapshot_round_trips_text_and_custom_binary_format() {
        let Some(original) = capture_clipboard() else {
            // No interactive clipboard (headless session): nothing to assert.
            return;
        };
        let mut restore_original = ClipboardRestoreGuard(Some(original));
        let name: Vec<u16> = "FutureOS.CuaSnapshotTest"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let custom = unsafe {
            windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW(name.as_ptr())
        };
        assert_ne!(custom, 0, "register custom clipboard format");

        let custom_bytes = vec![0u8, 1, 2, 250, 255, 0, 42, 7];
        let before: Vec<u16> = "before-paste ✓"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let before_bytes: Vec<u8> = before.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        if !clipboard_open() {
            return;
        }
        let seeded = unsafe { EmptyClipboard() != 0 }
            && set_clipboard_bytes(custom, &custom_bytes)
            && set_clipboard_bytes(CF_UNICODETEXT, &before_bytes);
        unsafe {
            CloseClipboard();
        }
        assert!(seeded, "seed text + custom binary clipboard formats");

        let snapshot = capture_clipboard().expect("snapshot seeded clipboard");
        // Simulate paste: overwrite the clipboard with only the paste text.
        write_clipboard_text("pasted text").expect("overwrite clipboard");
        assert_eq!(
            read_clipboard_format(custom),
            None,
            "paste replaced the clipboard contents"
        );

        restore_clipboard(snapshot).expect("restore snapshot");
        assert_eq!(
            read_clipboard_format(custom),
            Some(custom_bytes),
            "custom non-text format must survive paste restore"
        );
        let text_bytes = read_clipboard_format(CF_UNICODETEXT).expect("restored unicode text");
        let restored: Vec<u16> = text_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect();
        assert_eq!(String::from_utf16_lossy(&restored), "before-paste ✓");

        // CF_HTML written for paste(format: "html") is read back intact and
        // survives a snapshot/restore cycle just like text and custom bytes.
        let fragment = "<b>你好 ✓</b>";
        write_clipboard_html(fragment).expect("write CF_HTML");
        let html_name: Vec<u16> = "HTML Format"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let html_format = unsafe { RegisterClipboardFormatW(html_name.as_ptr()) };
        assert_ne!(html_format, 0, "register HTML Format");
        assert_eq!(
            read_clipboard_format(html_format),
            Some(build_cf_html(fragment)),
            "HTML Format contains the rendered CF_HTML header and fragment"
        );
        let html_snapshot = capture_clipboard().expect("snapshot CF_HTML clipboard");
        write_clipboard_text("plain replacement").expect("overwrite HTML clipboard");
        assert_eq!(read_clipboard_format(html_format), None);
        restore_clipboard(html_snapshot).expect("restore CF_HTML snapshot");
        assert_eq!(
            read_clipboard_format(html_format),
            Some(build_cf_html(fragment)),
            "CF_HTML must survive clipboard restore"
        );

        // A directed paste into a standard edit control must use WM_PASTE:
        // posted Ctrl+V key messages do not update its keyboard state and
        // insert a literal "v" instead of pasting the clipboard.
        let edit_class: Vec<u16> = "EDIT".encode_utf16().chain(std::iter::once(0)).collect();
        let edit_hwnd = unsafe {
            CreateWindowExW(
                0,
                edit_class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                120,
                30,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!edit_hwnd.is_null(), "create hidden EDIT control");
        write_clipboard_text("wm-paste-direct").expect("seed clipboard for WM_PASTE");
        let mut backend = WindowsBackend::new();
        let edit_id = hwnd_to_id(edit_hwnd);
        let directed = backend
            .paste_directed_window(None, Some(&edit_id))
            .expect("directed paste into EDIT");
        assert!(
            directed,
            "WM_PASTE must be accepted by a standard edit control"
        );
        let mut buffer = [0u16; 64];
        let mut copied: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                edit_hwnd,
                WM_GETTEXT,
                buffer.len(),
                buffer.as_mut_ptr() as isize,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                500,
                &mut copied,
            )
        };
        assert_ne!(ok, 0, "query edited text");
        let edited = String::from_utf16_lossy(&buffer[..copied.min(buffer.len())]);
        assert_eq!(
            edited, "wm-paste-direct",
            "directed paste must insert the clipboard text, not a literal v"
        );
        unsafe {
            DestroyWindow(edit_hwnd);
        }

        let original = restore_original.0.take().expect("original snapshot");
        restore_clipboard(original).expect("restore original clipboard");
    }

    fn cf_html_offset(document: &str, key: &str) -> usize {
        let prefix = format!("{key}:");
        document
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("missing {key} in CF_HTML header"))
            .trim()
            .parse()
            .expect("numeric CF_HTML offset")
    }

    #[test]
    fn cf_html_offsets_use_utf8_byte_positions() {
        let fragment = "<p>你好 ✓</p>";
        let bytes = build_cf_html(fragment);
        assert_eq!(bytes.last(), Some(&0), "CF_HTML is NUL-terminated");
        let document = std::str::from_utf8(&bytes[..bytes.len() - 1]).expect("UTF-8 CF_HTML");
        let start_html = cf_html_offset(document, "StartHTML");
        let end_html = cf_html_offset(document, "EndHTML");
        let start_fragment = cf_html_offset(document, "StartFragment");
        let end_fragment = cf_html_offset(document, "EndFragment");
        assert_eq!(end_html, bytes.len() - 1);
        assert_eq!(
            &document[start_html..start_fragment],
            "<html><body>\r\n<!--StartFragment-->"
        );
        assert_eq!(&document[start_fragment..end_fragment], fragment);
        assert_eq!(
            &document[end_fragment..end_html],
            "<!--EndFragment-->\r\n</body></html>"
        );
        assert!(
            start_fragment > fragment.chars().count(),
            "offsets are bytes, not chars"
        );
    }

    #[test]
    fn surface_is_blank_only_for_all_zero_pixels() {
        assert!(surface_is_blank(std::ptr::null(), 0));
        assert!(surface_is_blank(std::ptr::null(), 16));
        let zeros = [0u8; 16];
        assert!(surface_is_blank(zeros.as_ptr(), zeros.len()));
        let mut painted = [0u8; 16];
        painted[7] = 1;
        assert!(!surface_is_blank(painted.as_ptr(), painted.len()));
    }

    #[test]
    fn uia_toggle_state_labels_match_protocol_values() {
        assert_eq!(uia_toggle_state_label(0), "false");
        assert_eq!(uia_toggle_state_label(1), "true");
        assert_eq!(uia_toggle_state_label(2), "indeterminate");
        assert_eq!(uia_toggle_state_label(-1), "indeterminate");
    }

    #[test]
    fn non_empty_uia_text_drops_blank_document_text() {
        assert_eq!(non_empty_uia_text(String::new()), None);
        assert_eq!(non_empty_uia_text("  \r\n\t ".to_string()), None);
        assert_eq!(
            non_empty_uia_text("  hello \u{4f60}\u{597d}  ".to_string()),
            Some("  hello \u{4f60}\u{597d}  ".to_string())
        );
    }
}
