use crate::backend::{Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
use crate::protocol::{HelperError, Permissions};

/// Fallback backend for host builds (macOS development/tests) where the Rust
/// helper is not installed; the macOS TCC identity lives in the Swift app.
#[derive(Default)]
pub struct UnsupportedBackend;

impl UnsupportedBackend {
    pub fn new() -> Self {
        Self
    }
}

impl Backend for UnsupportedBackend {
    fn platform(&self) -> &'static str {
        std::env::consts::OS
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "This Rust helper target is not configured for this operating system; macOS uses the signed FutureOS Computer Use.app helper.",
        ))
    }

    fn frontmost(&mut self) -> Result<serde_json::Value, HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn click(
        &mut self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _count: u32,
    ) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn drag(&mut self, _x1: f64, _y1: f64, _x2: f64, _y2: f64) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn scroll(
        &mut self,
        _point: Option<(f64, f64)>,
        _dy: i32,
        _dx: i32,
    ) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn type_text(&mut self, _text: &str) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }

    fn key(&mut self, _combo: &str) -> Result<(), HelperError> {
        Err(HelperError::new(
            "unsupported_platform",
            "Computer Use backend is not implemented for this platform.",
        ))
    }
}

// Keep imports referenced on host test builds.
#[allow(dead_code)]
fn _touch_types() {
    let _ = ScreenBounds {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    let _ = Permissions::default();
}
