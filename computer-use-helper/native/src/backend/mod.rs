use crate::protocol::{HelperError, Permissions};
use image::RgbaImage;
use std::time::Duration;

#[cfg(target_os = "android")]
pub mod android;
#[cfg(target_os = "windows")]
pub mod dxgi;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub mod stub;
#[cfg(target_os = "windows")]
pub mod windows;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub struct CapturedFrame {
    pub image: RgbaImage,
    pub bounds: ScreenBounds,
}

/// A screenshot already scaled to the requested maximum edge. Backends that
/// can scale straight from their native surface return this through
/// [`Backend::capture_scaled`] to avoid building a full-resolution RGBA image
/// only to downsample it.
pub struct ScaledCapture {
    pub image: RgbaImage,
    pub bounds: ScreenBounds,
}

/// Output dimensions used by screenshot scaling. Shared by the generic
/// `scale_to_max_edge` path and platform fast paths so they agree exactly.
pub fn scaled_dimensions(
    width: u32,
    height: u32,
    max_edge: u32,
    allow_upscale: bool,
) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let longest = width.max(height) as f64;
    let scale = if allow_upscale {
        max_edge as f64 / longest
    } else {
        (max_edge as f64 / longest).min(1.0)
    };
    let nw = ((width as f64 * scale).round() as u32).max(1);
    let nh = ((height as f64 * scale).round() as u32).max(1);
    (nw, nh)
}

#[derive(Debug, Clone, Copy)]
pub struct StatusInfo {
    pub permissions: Permissions,
    pub screen_width: i32,
    pub screen_height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

/// Platform-specific screen and input backend.
///
/// Coordinates passed to the action methods are in the backend's screen
/// coordinate space (the same one reported through [`CapturedFrame::bounds`]),
/// never screenshot pixels.  The shared [`crate::app::App`] performs the
/// screenshot-pixel to screen-coordinate mapping.
pub trait Backend {
    fn platform(&self) -> &'static str;

    /// Permission state and physical screen size.  Returning an error means
    /// the backend cannot operate at all (for example no X11 DISPLAY).
    fn status(&mut self) -> Result<StatusInfo, HelperError>;

    /// Trigger any OS permission prompts.  Platforms without per-process
    /// permissions just succeed.
    fn request_permissions(&mut self) -> Result<(), HelperError> {
        Ok(())
    }

    /// Open the OS settings pane for a permission, when one exists.
    fn open_settings(&mut self, _pane: &str) -> Result<Value, HelperError> {
        Ok(json!({"opened": "none"}))
    }

    fn frontmost(&mut self) -> Result<Value, HelperError>;

    /// Capture the full screen at native pixel resolution.
    fn capture(&mut self) -> Result<CapturedFrame, HelperError>;

    /// Optional fast path for a full-screen screenshot at `max_edge`.
    ///
    /// Return `None` (the default) to use `capture` followed by the generic
    /// scaler. A backend that can scale straight from its native surface
    /// returns `Some(Ok(...))` to skip the full-resolution RGBA copy.
    fn capture_scaled(&mut self, _max_edge: u32) -> Option<Result<ScaledCapture, HelperError>> {
        None
    }

    /// Wait up to `timeout_ms` for the desktop to present a new frame.
    ///
    /// Backends that can observe frame presentation return as soon as a new
    /// frame is available. The default has no way to detect repaints and
    /// sleeps for the requested timeout, preserving the previous fixed
    /// post-action settle behaviour.
    fn wait_for_new_frame(&mut self, timeout_ms: u32) -> bool {
        if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        }
        false
    }

    /// Observe whether the desktop changed since the last capture without
    /// waiting, updating [`Backend::frame_generation`] when a new frame is
    /// available. Called before serving the screenshot cache so a cached
    /// image is never returned after the screen changed.
    fn poll_frame(&mut self) {}

    /// Current frame generation after the last capture, wait, or poll, when
    /// the backend can distinguish unchanged desktop frames.
    fn frame_generation(&self) -> Option<u64> {
        None
    }

    fn click(&mut self, x: f64, y: f64, button: MouseButton, count: u32)
        -> Result<(), HelperError>;

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError>;

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError>;

    fn type_text(&mut self, text: &str) -> Result<(), HelperError>;

    fn key(&mut self, combo: &str) -> Result<(), HelperError>;
}
