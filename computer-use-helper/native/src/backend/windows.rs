use crate::backend::dxgi::{self, DxgiCapture, Refresh};
use crate::backend::{
    scaled_dimensions, Backend, CapturedFrame, MouseButton, ScaledCapture, ScreenBounds, StatusInfo,
};
use crate::protocol::{HelperError, Permissions};
use image::RgbaImage;
use serde_json::{json, Value};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    SRCCOPY,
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
    GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SetCursorPos, SM_CXSCREEN,
    SM_CYSCREEN,
};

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
        }
        Self {
            capture_surface: None,
            dxgi: None,
        }
    }

    /// Refresh the DXGI duplication state and borrow the mapped BGRA frame.
    /// `None` means the caller should use the GDI fallback for this capture.
    fn dxgi_frame(&mut self) -> Option<DxgiFrame> {
        let (width, height) = Self::screen_size().ok()?;
        if self.dxgi.is_none() {
            self.dxgi = DxgiCapture::new(width, height);
        }
        let capture = self.dxgi.as_mut()?;
        match capture.refresh() {
            Refresh::Ready => {}
            Refresh::Empty => return None,
            Refresh::Lost => {
                // Secure desktop, mode switch, session change: recreate next time.
                self.dxgi = None;
                return None;
            }
        }
        let (ptr, pitch) = capture.pixels()?;
        Some(DxgiFrame {
            ptr,
            pitch,
            width: capture.width(),
            height: capture.height(),
        })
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
        if let Some(frame) = self.dxgi_frame() {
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
        let (width, height) = Self::screen_size()?;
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
                0,
                0,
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
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn capture_scaled(&mut self, max_edge: u32) -> Option<Result<ScaledCapture, HelperError>> {
        let frame = self.dxgi_frame()?;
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

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        let (screen_w, screen_h) = Self::screen_size()?;
        let px = x.round().clamp(0.0, (screen_w - 1).max(0) as f64) as i32;
        let py = y.round().clamp(0.0, (screen_h - 1).max(0) as f64) as i32;
        if unsafe { SetCursorPos(px, py) } == 0 {
            return Err(HelperError::new(
                "input_failed",
                format!("SetCursorPos({px},{py}) failed (Win32 error {})", unsafe {
                    GetLastError()
                }),
            ));
        }
        std::thread::sleep(Duration::from_millis(35));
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
        let (screen_w, screen_h) = Self::screen_size()?;
        let clamp_x = |v: f64| v.round().clamp(0.0, (screen_w - 1).max(0) as f64) as i32;
        let clamp_y = |v: f64| v.round().clamp(0.0, (screen_h - 1).max(0) as f64) as i32;
        let start_x = clamp_x(x1);
        let start_y = clamp_y(y1);
        let end_x = clamp_x(x2);
        let end_y = clamp_y(y2);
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
            let (screen_w, screen_h) = Self::screen_size()?;
            let px = x.round().clamp(0.0, (screen_w - 1).max(0) as f64) as i32;
            let py = y.round().clamp(0.0, (screen_h - 1).max(0) as f64) as i32;
            unsafe {
                SetCursorPos(px, py);
            }
            std::thread::sleep(Duration::from_millis(25));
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
