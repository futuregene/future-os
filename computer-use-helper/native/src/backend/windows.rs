use crate::backend::dxgi::{self, DxgiCapture, Refresh};
use crate::backend::{
    ax_line, scaled_dimensions, AxNode, AxTree, Backend, CapturedFrame, MouseButton, ScaledCapture,
    ScreenBounds, StatusInfo,
};
use crate::protocol::{HelperError, Permissions};
use image::RgbaImage;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::time::{Duration, Instant};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    UIA_ButtonControlTypeId, UIA_CalendarControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId, UIA_DataGridControlTypeId,
    UIA_DataItemControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId, UIA_HeaderControlTypeId,
    UIA_HeaderItemControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
    UIA_InvokePatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
    UIA_PaneControlTypeId, UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_RangeValuePatternId, UIA_ScrollBarControlTypeId, UIA_SelectionItemPatternId,
    UIA_SemanticZoomControlTypeId, UIA_SeparatorControlTypeId, UIA_SliderControlTypeId,
    UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId, UIA_StatusBarControlTypeId,
    UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TableControlTypeId, UIA_TextControlTypeId,
    UIA_ThumbControlTypeId, UIA_TitleBarControlTypeId, UIA_TogglePatternId,
    UIA_ToolBarControlTypeId, UIA_ToolTipControlTypeId, UIA_TreeControlTypeId,
    UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId, UIA_CONTROLTYPE_ID,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    ScreenToClient, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, SRCCOPY,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, EnumWindows, GetAncestor, GetForegroundWindow, GetGUIThreadInfo,
    GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SetCursorPos, WindowFromPoint,
    CWP_FLAGS, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GA_ROOT, GUITHREADINFO,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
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
}

#[derive(Clone)]
struct WindowsAxTarget {
    element: IUIAutomationElement,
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
    fn changed_sample_count(&self, baseline: &[u32], limit: usize) -> Option<usize> {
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
        if let Some((left, top, right, bottom)) = target_rect {
            let left = left.max(0) as usize;
            let top = top.max(0) as usize;
            let right = (right.max(0) as usize).min(width);
            let bottom = (bottom.max(0) as usize).min(height);
            if right > left && bottom > top {
                sx0 = (left / 4).min(cols);
                sx1 = right.div_ceil(4).min(cols);
                sy0 = (top / 4).min(rows);
                sy1 = bottom.div_ceil(4).min(rows);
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
                if signature.is_some() && signature == self.generation_signature {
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
                    if signature.is_some() && signature != self.generation_signature {
                        self.generation_signature = signature;
                        self.mark_new_frame();
                    }
                    let changed = baseline_samples.as_ref().map_or(usize::MAX, |baseline| {
                        self.changed_sample_count(baseline, MIN_POST_ACTION_CHANGED_SAMPLES)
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
        let px = x.round().clamp(vx as f64, (vx + vw - 1).max(vx) as f64) as i32;
        let py = y.round().clamp(vy as f64, (vy + vh - 1).max(vy) as f64) as i32;
        (px, py)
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
        "delete" | "backspace" => (VK_BACK, false),
        "forwarddelete" | "deleteforward" => (VK_DELETE, true),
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

fn parse_combo(combo: &str) -> Option<(Vec<&str>, &str)> {
    if combo == "+" {
        return Some((vec!["shift"], "+"));
    }
    let mut parts: Vec<&str> = combo.split('+').filter(|p| !p.is_empty()).collect();
    let key = parts.pop()?;
    Some((parts, key))
}

fn modifier_vk(modifier: &str) -> Option<u16> {
    Some(match modifier.to_ascii_lowercase().as_str() {
        "cmd" | "command" | "super" | "win" | "windows" => VK_LWIN,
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
        let hwnd: HWND = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return Ok(json!({"app": "", "bundleId": "", "pid": 0}));
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 {
            return Ok(json!({"app": "", "bundleId": "", "pid": 0}));
        }
        let process: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Ok(json!({"app": "", "bundleId": "", "pid": pid}));
        }
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len) };
        unsafe {
            CloseHandle(process);
        }
        if ok == 0 {
            return Ok(json!({"app": "", "bundleId": "", "pid": pid}));
        }
        let full_path = std::ffi::OsString::from_wide(&buffer[..len as usize])
            .to_string_lossy()
            .to_string();
        let file_name = std::path::Path::new(&full_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| full_path.clone());
        Ok(json!({
            "app": file_name,
            "bundleId": file_name.to_ascii_lowercase(),
            "pid": pid,
            "path": full_path,
        }))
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
        for ch in text.chars() {
            match ch {
                '\n' | '\r' => {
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
        let (modifier_names, key) = parse_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mut modifiers = Vec::new();
        for name in modifier_names {
            let vk = modifier_vk(name).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier in combo: {combo}"))
            })?;
            if !modifiers.contains(&vk) {
                modifiers.push(vk);
            }
        }
        let lower = key.to_ascii_lowercase();
        let (vk, extended, shift, ctrl, alt) =
            if let Some((vk, extended)) = virtual_key_for_name(&lower) {
                (vk, extended, false, false, false)
            } else if key.chars().count() == 1 {
                let ch = key.chars().next().unwrap();
                let (vk, shift, ctrl, alt) = char_virtual_key(ch).ok_or_else(|| {
                    HelperError::new("bad_request", format!("Unsupported key in combo: {combo}"))
                })?;
                (vk, false, shift, ctrl, alt)
            } else {
                return Err(HelperError::new(
                    "bad_request",
                    format!("Unknown key combo: {combo}"),
                ));
            };
        // Ensure modifiers required by the keyboard layout are held too.
        if shift && !modifiers.contains(&(VK_LSHIFT)) && !modifiers.contains(&(VK_SHIFT)) {
            modifiers.push(VK_LSHIFT);
        }
        if ctrl && !modifiers.contains(&(VK_CONTROL)) {
            modifiers.push(VK_CONTROL);
        }
        if alt && !modifiers.contains(&(VK_MENU)) && !modifiers.contains(&(VK_LMENU)) {
            modifiers.push(VK_LMENU);
        }

        let mut inputs = Vec::new();
        for modifier in &modifiers {
            inputs.push(key_input(*modifier, 0, 0));
        }
        let key_flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
        inputs.push(key_input(vk, 0, key_flags));
        inputs.push(key_input(vk, 0, key_flags | KEYEVENTF_KEYUP));
        for modifier in modifiers.iter().rev() {
            inputs.push(key_input(*modifier, 0, KEYEVENTF_KEYUP));
        }
        send_inputs(&inputs)
    }

    fn capture_window(&mut self, app: &str) -> Result<CapturedFrame, HelperError> {
        let hwnd = find_windows_app_window(Some(app))?;
        let mut rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return Err(HelperError::new(
                "capture_failed",
                format!("Could not determine the window bounds for {app}"),
            ));
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
        if screen_dc.is_null() {
            return Err(HelperError::new(
                "capture_failed",
                "GetDC(NULL) failed while capturing a window",
            ));
        }
        let screen_dc = ScreenDc(screen_dc);
        let surface = CaptureSurface::create(screen_dc.0, width, height)?;
        let mut captured = if unsafe {
            PrintWindow(
                windows::Win32::Foundation::HWND(hwnd),
                windows::Win32::Graphics::Gdi::HDC(surface.mem_dc.0),
                PRINT_WINDOW_FLAGS(2),
            )
        }
        .as_bool()
        {
            1
        } else {
            0
        };
        if captured == 0 {
            captured = unsafe {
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
        }
        if captured == 0 {
            return Err(HelperError::new(
                "capture_failed",
                format!(
                    "PrintWindow/BitBlt failed for {app} (Win32 error {})",
                    unsafe { GetLastError() }
                ),
            ));
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(4))
            .ok_or_else(|| HelperError::new("capture_failed", "window dimensions overflow"))?;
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
        let image = RgbaImage::from_raw(width as u32, height as u32, rgba).ok_or_else(|| {
            HelperError::new("capture_failed", "could not construct window image")
        })?;
        self.remember_window_rect(hwnd);
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: rect.left as f64,
                y: rect.top as f64,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn click_directed(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        app: Option<&str>,
    ) -> Result<bool, HelperError> {
        let Some(hwnd) = resolve_windows_target_window(app, Some((x, y)))? else {
            return Ok(false);
        };
        let sx = x.round() as i32;
        let sy = y.round() as i32;
        let target = windows_child_at_screen(hwnd, sx, sy);
        let (lx, ly) = windows_client_point_target(target, x, y);
        let lparam = windows_lparam(lx, ly);
        let (down, up, dbl, mk) = match button {
            MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, MK_LBUTTON),
            MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK, MK_RBUTTON),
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
        let Some(hwnd) = resolve_windows_target_window(app, Some((x1, y1)))? else {
            return Ok(false);
        };
        let target = windows_child_at_screen(hwnd, x1.round() as i32, y1.round() as i32);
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
        let Some(hwnd) = resolve_windows_target_window(app, point)? else {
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
        let Some(hwnd) = resolve_windows_target_window(app, None)? else {
            return Ok(false);
        };
        let target = focused_child_window(hwnd);
        let mut ok = true;
        for ch in text.chars() {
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
        let Some(hwnd) = resolve_windows_target_window(app, None)? else {
            return Ok(false);
        };
        let target = focused_child_window(hwnd);
        let (modifier_names, key) = parse_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        let mut modifiers = Vec::new();
        for name in modifier_names {
            let vk = modifier_vk(name).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unknown modifier in combo: {combo}"))
            })?;
            if !modifiers.contains(&vk) {
                modifiers.push(vk);
            }
        }
        let lower = key.to_ascii_lowercase();
        let (vk, shift, ctrl, alt) = if let Some((vk, _)) = virtual_key_for_name(&lower) {
            (vk, false, false, false)
        } else if key.chars().count() == 1 {
            let ch = key.chars().next().unwrap();
            let (vk, shift, ctrl, alt) = char_virtual_key(ch).ok_or_else(|| {
                HelperError::new("bad_request", format!("Unsupported key in combo: {combo}"))
            })?;
            (vk, shift, ctrl, alt)
        } else {
            return Err(HelperError::new(
                "bad_request",
                format!("Unknown key combo: {combo}"),
            ));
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
        let mut ok = true;
        for modifier in &modifiers {
            ok &= post_windows_message(target, WM_KEYDOWN, *modifier as usize, 1);
        }
        ok &= post_windows_message(target, WM_KEYDOWN, vk as usize, 1);
        std::thread::sleep(Duration::from_millis(25));
        ok &= post_windows_message(target, WM_KEYUP, vk as usize, 0xC000_0001u32 as isize);
        for modifier in modifiers.iter().rev() {
            ok &= post_windows_message(
                target,
                WM_KEYUP,
                *modifier as usize,
                0xC000_0001u32 as isize,
            );
        }
        self.remember_window_rect(hwnd);
        Ok(ok)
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
        let uia = self.uia_client()?;
        let hwnd = find_windows_app_window(app)?;
        let root = unsafe { uia.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd)) }
            .map_err(|error| {
                HelperError::new(
                    "ax_unavailable",
                    format!("UI Automation ElementFromHandle failed: {error}"),
                )
            })?;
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
        self.ax_elements = targets;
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
        let target = self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })?;
        if let Ok(pattern) = unsafe {
            target
                .element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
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
            target
                .element
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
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
            target
                .element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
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
        let target = self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })?;
        let pattern = unsafe {
            target
                .element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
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
        let target = self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })?;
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
        if let Ok(pattern) = unsafe {
            target
                .element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        } {
            let value = windows::core::BSTR::from(text);
            unsafe { pattern.SetValue(&value) }.map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("UI Automation Value.SetValue failed: {error}"),
                )
            })?;
            return Ok(format!("{} [{}] with UIA Value.SetValue", target.role, id));
        }
        if let Some(number) = value.as_f64() {
            if let Ok(pattern) = unsafe {
                target
                    .element
                    .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
            } {
                unsafe { pattern.SetValue(number) }.map_err(|error| {
                    HelperError::new(
                        "action_failed",
                        format!("UI Automation RangeValue.SetValue failed: {error}"),
                    )
                })?;
                return Ok(format!(
                    "{} [{}] with UIA RangeValue.SetValue",
                    target.role, id
                ));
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
        let target = self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })?;
        let normalized = action.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "invoke" => {
                let pattern = unsafe {
                    target
                        .element
                        .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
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
                    target
                        .element
                        .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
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
                    target
                        .element
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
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
                    target
                        .element
                        .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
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
                return self.ax_set_value(id, value);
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
        let target = self.ax_elements.get(id).cloned().ok_or_else(|| {
            HelperError::new(
                "unknown_element",
                format!("Element id {id} is not in the latest accessibility tree. Call action=tree first."),
            )
        })?;
        let mut actions = Vec::new();
        macro_rules! has_pattern {
            ($ty:ty, $id:expr, $name:literal) => {
                if unsafe { target.element.GetCurrentPatternAs::<$ty>($id).is_ok() } {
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
}

impl WindowsBackend {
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

fn windows_app_info_for_hwnd(hwnd: HWND) -> Value {
    let pid = window_pid(hwnd);
    let (file_name, full_path) = process_image_info(pid);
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

fn enumerate_visible_windows() -> Vec<HWND> {
    unsafe extern "system" fn callback(hwnd: HWND, lparam: isize) -> i32 {
        let windows = &mut *(lparam as *mut Vec<HWND>);
        if IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 {
            windows.push(hwnd);
        }
        1
    }
    let mut windows: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(callback), &mut windows as *mut _ as isize);
    }
    windows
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
    let title = windows_window_title(hwnd).to_ascii_lowercase();
    !title.is_empty() && title.contains(&lower)
}

fn find_windows_app_window(app: Option<&str>) -> Result<HWND, HelperError> {
    let foreground = unsafe { GetForegroundWindow() };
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
        let mut rect: RECT = unsafe { zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            continue;
        }
        let area = (rect.right - rect.left).max(0) as i64 * (rect.bottom - rect.top).max(0) as i64;
        if area > 0 && best.map_or(true, |(_, best_area)| area > best_area) {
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

fn resolve_windows_target_window(
    app: Option<&str>,
    point: Option<(f64, f64)>,
) -> Result<Option<HWND>, HelperError> {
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
        info.hwndFocus
    } else {
        hwnd
    }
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

#[allow(clippy::too_many_arguments)]
fn walk_uia(
    element: &IUIAutomationElement,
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
    let role = unsafe { element.CurrentControlType() }
        .map(|control_type| uia_role(control_type.0))
        .unwrap_or_else(|_| "element".to_string());
    let name = unsafe { element.CurrentName() }
        .map(|value| value.to_string())
        .unwrap_or_default();
    let value = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()
            .and_then(|pattern| pattern.CurrentValue().ok())
            .map(|value| value.to_string())
    }
    .filter(|value| !value.trim().is_empty());
    let invokable = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .is_ok()
            || element
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .is_ok()
    };
    let selection = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            .ok()
    };
    let selectable = selection.is_some();
    let selected = selection
        .as_ref()
        .and_then(|pattern| unsafe { pattern.CurrentIsSelected().ok() })
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let actionable = invokable || selectable;
    let focused = unsafe { element.CurrentHasKeyboardFocus() }
        .map(|value| value.as_bool())
        .unwrap_or(false);
    let enabled = unsafe { element.CurrentIsEnabled() }
        .map(|value| value.as_bool())
        .unwrap_or(true);
    let mut node = AxNode::new(depth, role.clone());
    if matches!(role.as_str(), "text" | "textfield") {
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
                    element: element.clone(),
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
    let mut child = unsafe { walker.GetFirstChildElement(element).ok() };
    while let Some(current) = child {
        if *visited >= max_elements {
            *truncated = true;
            break;
        }
        walk_uia(
            &current,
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
        child = unsafe { walker.GetNextSiblingElement(&current).ok() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(modifier_vk("nope").is_none());
        assert_eq!(virtual_key_for_name("f12"), Some((VK_F1 + 11, false)));
    }
}
