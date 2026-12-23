//! Windows Graphics Capture (WGC) dedicated-window capture path.
//!
//! WGC renders a window's composited content through DWM, so unlike
//! `PrintWindow` it works for occluded/background windows and WINUI/WPF/
//! Electron surfaces. It requires Windows 10 1809+ (and WinRT activation).
//! Every failure returns an error so `capture_window_target` keeps its
//! existing GDI `BitBlt` dashboard capture and isolated `PrintWindow` worker
//! fallback path untouched.

use crate::backend::dxgi;
use crate::protocol::HelperError;
use image::RgbaImage;
use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoGetActivationFactory, RoInitialize, RO_INIT_MULTITHREADED};

const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(5);
const FRAME_POOL_BUFFERS: i32 = 2;

fn wgc_error(stage: &str, error: windows::core::Error) -> HelperError {
    HelperError::new(
        "capture_failed",
        format!("Windows Graphics Capture {stage} failed: {error}"),
    )
}

/// Capture a single window through Windows Graphics Capture, waiting at most
/// `timeout` for its first frame. Returns the frame image and its WGC pixel
/// size; the caller verifies that the size matches the window bounds before
/// using it, otherwise falls back to GDI/PrintWindow.
pub(crate) fn capture_window(
    hwnd: windows_sys::Win32::Foundation::HWND,
    timeout: Duration,
) -> Result<(RgbaImage, u32, u32), HelperError> {
    if hwnd.is_null() {
        return Err(HelperError::new(
            "capture_failed",
            "Windows Graphics Capture received a null HWND",
        ));
    }
    unsafe {
        // Ignore RPC_E_CHANGED_MODE when the thread already has COM initialized.
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let mut device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut level = D3D_FEATURE_LEVEL(0);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut level),
            Some(&mut context),
        )
    }
    .map_err(|error| wgc_error("D3D11CreateDevice", error))?;
    let device = device.ok_or_else(|| {
        HelperError::new(
            "capture_failed",
            "Windows Graphics Capture has no D3D11 device",
        )
    })?;
    let context = context.ok_or_else(|| {
        HelperError::new(
            "capture_failed",
            "Windows Graphics Capture has no D3D11 context",
        )
    })?;
    let dxgi_device: IDXGIDevice = device
        .cast()
        .map_err(|error| wgc_error("IDXGIDevice cast", error))?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
        .map_err(|error| wgc_error("WinRT device", error))?;
    let winrt_device: IDirect3DDevice = inspectable
        .cast()
        .map_err(|error| wgc_error("WinRT device cast", error))?;

    let interop: IGraphicsCaptureItemInterop = unsafe {
        RoGetActivationFactory(&HSTRING::from(
            "Windows.Graphics.Capture.GraphicsCaptureItem",
        ))
    }
    .map_err(|error| wgc_error("activation factory", error))?;
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForWindow(windows::Win32::Foundation::HWND(hwnd)) }
            .map_err(|error| wgc_error("CreateForWindow", error))?;
    let size = item.Size().map_err(|error| wgc_error("item.Size", error))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(HelperError::new(
            "capture_failed",
            format!(
                "Windows Graphics Capture returned invalid item size {}x{}",
                size.Width, size.Height
            ),
        ));
    }
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        FRAME_POOL_BUFFERS,
        size,
    )
    .map_err(|error| wgc_error("frame pool", error))?;
    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|error| wgc_error("capture session", error))?;
    // Old Windows 10 builds lack IGraphicsCaptureSession2/3; border/cursor
    // flags are best-effort and must not fail the capture.
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    session
        .StartCapture()
        .map_err(|error| wgc_error("StartCapture", error))?;

    let deadline = Instant::now() + timeout;
    let frame = loop {
        match pool.TryGetNextFrame() {
            Ok(frame) => break Some(frame),
            Err(_) => {
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(CAPTURE_POLL_INTERVAL);
            }
        }
    };
    let frame = match frame {
        Some(frame) => frame,
        None => {
            let _ = session.Close();
            let _ = pool.Close();
            return Err(HelperError::new(
                "capture_failed",
                format!(
                    "Windows Graphics Capture produced no frame within {}ms",
                    timeout.as_millis()
                ),
            ));
        }
    };

    let read_result = (|| -> Result<(RgbaImage, u32, u32), HelperError> {
        let surface = frame
            .Surface()
            .map_err(|error| wgc_error("frame.Surface", error))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|error| wgc_error("DXGI surface access", error))?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|error| wgc_error("ID3D11Texture2D query", error))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Width == 0 || desc.Height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "Windows Graphics Capture frame has zero dimensions",
            ));
        }
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .map_err(|error| wgc_error("staging texture", error))?;
        let staging: ID3D11Texture2D = staging.ok_or_else(|| {
            HelperError::new(
                "capture_failed",
                "Windows Graphics Capture staging texture missing",
            )
        })?;
        unsafe { context.CopyResource(&staging, &texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if let Err(error) =
            unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        {
            return Err(wgc_error("Map staging", error));
        }
        if mapped.pData.is_null() {
            unsafe { context.Unmap(&staging, 0) };
            return Err(HelperError::new(
                "capture_failed",
                "Windows Graphics Capture mapped null pixels",
            ));
        }
        let image = dxgi::bgra_to_rgba(
            mapped.pData as *const u8,
            mapped.RowPitch,
            desc.Width,
            desc.Height,
        );
        unsafe { context.Unmap(&staging, 0) };
        Ok((image, desc.Width, desc.Height))
    })();

    let _ = frame.Close();
    let _ = session.Close();
    let _ = pool.Close();
    read_result
}
