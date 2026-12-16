//! Windows DXGI Desktop Duplication capture path.
//!
//! GDI `BitBlt` of a 4K desktop costs ~75-115ms because it synchronously
//! copies a full frame through GDI. DXGI Desktop Duplication keeps the
//! desktop image on the GPU; we copy it into one reusable CPU-readable
//! staging texture and, when the desktop has not changed, reuse the mapped
//! snapshot. The screenshot fast path scales directly from the mapped BGRA
//! rows into the requested RGBA thumbnail, skipping a full-resolution RGBA
//! image entirely.
//!
//! Every step is best-effort: `WindowsBackend` falls back to the GDI path if
//! Desktop Duplication cannot be initialized (for example in a remote or
//! locked session) or loses access (mode switch / secure desktop).

use image::RgbaImage;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

const INITIAL_FRAME_TIMEOUT_MS: u32 = 100;

pub(crate) enum Refresh {
    /// A newly presented desktop frame was copied and mapped.
    NewFrame,
    /// No desktop image change; the existing mapped snapshot is still valid.
    Unchanged,
    /// No frame has ever arrived yet; the caller should use its fallback.
    Empty,
    /// Desktop Duplication was lost and should be recreated on the next use.
    Lost,
}

pub(crate) struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    mapped: Option<D3D11_MAPPED_SUBRESOURCE>,
    has_frame: bool,
    last_present_time: i64,
}

impl DxgiCapture {
    /// Initialize Desktop Duplication for the primary output at `(0, 0)`.
    /// Returns `None` on any failure so the caller can fall back to GDI.
    pub(crate) fn new(screen_width: i32, screen_height: i32) -> Option<Self> {
        let width = u32::try_from(screen_width).ok()?;
        let height = u32::try_from(screen_height).ok()?;
        if width == 0 || height == 0 {
            return None;
        }

        let mut device: Option<ID3D11Device> = None;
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
            .ok()?;
        }
        let device = device?;
        let context = context?;

        let dxgi_device: IDXGIDevice = device.cast().ok()?;
        let adapter = unsafe { dxgi_device.GetAdapter().ok()? };
        let output = unsafe { adapter.EnumOutputs(0).ok()? };
        let output1: IDXGIOutput1 = output.cast().ok()?;
        let duplication = unsafe { output1.DuplicateOutput(&device).ok()? };

        // Desktop Duplication can only duplicate the output matching the
        // desktop we report. If the adapter's first output is not the primary
        // screen size, fall back rather than mixing coordinate spaces.
        let desc = unsafe { duplication.GetDesc() };
        if desc.ModeDesc.Width != width || desc.ModeDesc.Height != height {
            return None;
        }

        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&texture_desc, None, Some(&mut staging))
                .ok()?;
        }

        let mut capture = Self {
            device,
            context,
            duplication,
            staging: staging?,
            width,
            height,
            mapped: None,
            has_frame: false,
            last_present_time: 0,
        };

        // The very first AcquireNextFrame after DuplicateOutput can return an
        // all-black placeholder frame before DWM's first present. Do not show
        // that to the caller: if the initial frame is blank, drop it and wait
        // briefly for the first real desktop frame. If no second frame arrives
        // yet, `has_frame` stays false and the first screenshot falls back to
        // GDI while later captures retry DXGI.
        if matches!(capture.refresh(), Refresh::NewFrame) {
            let blank = capture
                .mapped
                .as_ref()
                .map(|mapped| mapped_is_blank(mapped, capture.width, capture.height))
                .unwrap_or(true);
            if blank {
                capture.discard_mapped();
                capture.has_frame = false;
                capture.last_present_time = 0;
                let _ = capture.refresh();
            }
        }

        Some(capture)
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn has_frame(&self) -> bool {
        self.has_frame
    }

    fn discard_mapped(&mut self) {
        if self.mapped.take().is_some() {
            unsafe { self.context.Unmap(&self.staging, 0) };
        }
    }

    /// Fetch a newer desktop frame if one is ready, or keep the mapped
    /// snapshot when the desktop has not changed.
    pub(crate) fn refresh(&mut self) -> Refresh {
        self.refresh_with_wait(0)
    }

    /// Wait up to `wait_ms` for a newly presented desktop frame.
    ///
    /// Pointer-only updates (the cursor moving without a desktop image
    /// change) do not refresh the mapped texture and do not count as a new
    /// frame, so a click's cursor movement cannot satisfy a post-action wait
    /// before the application repaints.
    pub(crate) fn refresh_with_wait(&mut self, wait_ms: u32) -> Refresh {
        let deadline = Instant::now() + Duration::from_millis(wait_ms as u64);
        let mut first_attempt = true;
        loop {
            let timeout_ms = if first_attempt && !self.has_frame {
                INITIAL_FRAME_TIMEOUT_MS.max(wait_ms)
            } else if wait_ms == 0 {
                0
            } else {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return if self.has_frame {
                        Refresh::Unchanged
                    } else {
                        Refresh::Empty
                    };
                }
                (remaining.as_micros().div_ceil(1000)).min(u32::MAX as u128) as u32
            };
            first_attempt = false;
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let acquired = unsafe {
                self.duplication
                    .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
            };
            match acquired {
                Ok(()) => {
                    let Some(resource) = resource else {
                        let _ = unsafe { self.duplication.ReleaseFrame() };
                        return if self.has_frame {
                            Refresh::Unchanged
                        } else {
                            Refresh::Empty
                        };
                    };
                    let present_time = info.LastPresentTime;
                    // A pointer-only update often carries the previous
                    // desktop present time (or zero). Only a present whose
                    // timestamp differs from the last mapped frame changes
                    // the desktop texture; the initial frame is always taken.
                    let desktop_changed = !self.has_frame
                        || (present_time != 0 && present_time != self.last_present_time);
                    if !desktop_changed {
                        let _ = unsafe { self.duplication.ReleaseFrame() };
                        if wait_ms == 0 {
                            return if self.has_frame {
                                Refresh::Unchanged
                            } else {
                                Refresh::Empty
                            };
                        }
                        continue;
                    }
                    let texture: ID3D11Texture2D = match resource.cast() {
                        Ok(texture) => texture,
                        Err(_) => {
                            let _ = unsafe { self.duplication.ReleaseFrame() };
                            return Refresh::Lost;
                        }
                    };
                    self.discard_mapped();
                    unsafe {
                        self.context.CopyResource(&self.staging, &texture);
                        let _ = self.duplication.ReleaseFrame();
                    }
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    if unsafe {
                        self.context
                            .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    }
                    .is_err()
                    {
                        return Refresh::Lost;
                    }
                    self.mapped = Some(mapped);
                    self.has_frame = true;
                    if present_time != 0 {
                        self.last_present_time = present_time;
                    }
                    let _ = &self.device;
                    return Refresh::NewFrame;
                }
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    return if self.has_frame {
                        Refresh::Unchanged
                    } else {
                        Refresh::Empty
                    };
                }
                Err(_) => return Refresh::Lost,
            }
        }
    }

    /// Mapped BGRA rows and their byte pitch. Valid until the next `refresh`
    /// or drop.
    pub(crate) fn pixels(&self) -> Option<(*const u8, u32)> {
        if !self.has_frame {
            return None;
        }
        let mapped = self.mapped.as_ref()?;
        Some((mapped.pData as *const u8, mapped.RowPitch))
    }
}

/// Cheap full-desktop fingerprint sampled on a fixed grid. It is used only to
/// tell whether a newly presented DXGI frame actually changed the desktop
/// pixels compared with the pre-action snapshot, and to avoid invalidating
/// the screenshot cache for pointer-only/no-op presents.
pub(crate) fn frame_signature(src: *const u8, pitch: u32, width: u32, height: u32) -> u64 {
    const STEP: usize = 4;
    let pitch = pitch as usize;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for y in (0..height as usize).step_by(STEP) {
        let row = unsafe { src.add(y * pitch) };
        for x in (0..width as usize).step_by(STEP) {
            let pixel = unsafe { (row.add(x * 4) as *const u32).read_unaligned() };
            hash ^= pixel as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

impl Drop for DxgiCapture {
    fn drop(&mut self) {
        if self.mapped.take().is_some() {
            unsafe { self.context.Unmap(&self.staging, 0) };
        }
    }
}

/// True when every mapped pixel has zero RGB (the desktop-duplication
/// placeholder frame; alpha is ignored).
fn mapped_is_blank(mapped: &D3D11_MAPPED_SUBRESOURCE, width: u32, height: u32) -> bool {
    if mapped.pData.is_null() {
        return true;
    }
    let src = mapped.pData as *const u8;
    let pitch = mapped.RowPitch as usize;
    let row_len = width as usize * 4;
    if pitch < row_len {
        return true;
    }
    for y in 0..height as usize {
        let row = unsafe { src.add(y * pitch) };
        for x in 0..width as usize {
            let pixel = unsafe { (row.add(x * 4) as *const u32).read_unaligned() };
            if pixel & 0x00ff_ffff != 0 {
                return false;
            }
        }
    }
    true
}

/// Convert mapped BGRA rows to a full-size opaque RGBA image.
pub(crate) fn bgra_to_rgba(src: *const u8, pitch: u32, width: u32, height: u32) -> RgbaImage {
    let row_len = width as usize * 4;
    let mut out = vec![0u8; row_len * height as usize];
    for y in 0..height as usize {
        let src_row = unsafe { src.add(y * pitch as usize) };
        let dst_row = &mut out[y * row_len..(y + 1) * row_len];
        for x in 0..width as usize {
            let pixel = unsafe { (src_row.add(x * 4) as *const u32).read_unaligned() };
            let o = x * 4;
            dst_row[o] = ((pixel >> 16) & 0xff) as u8;
            dst_row[o + 1] = ((pixel >> 8) & 0xff) as u8;
            dst_row[o + 2] = (pixel & 0xff) as u8;
            dst_row[o + 3] = 255;
        }
    }
    RgbaImage::from_raw(width, height, out).expect("BGRA->RGBA buffer has width*height*4 bytes")
}

/// Wrapper that lets the read-only mapped DXGI frame pointer cross thread
/// boundaries. The caller guarantees the mapping stays alive and immutable
/// for the whole downscale call.
#[derive(Clone, Copy)]
struct ReadOnlyPtr(*const u8);
unsafe impl Send for ReadOnlyPtr {}
unsafe impl Sync for ReadOnlyPtr {}

const MAX_DOWNSCALE_THREADS: usize = 8;
const MIN_ROWS_PER_THREAD: usize = 24;

/// Area-average downscale straight from mapped BGRA rows into an opaque RGBA
/// image. Integer box spans avoid resampling kernels and per-row allocation.
/// Large thumbnails are split into row bands and scaled in parallel: the 4K
/// desktop read is the main memory-bound part of a fresh screenshot.
pub(crate) fn downscale_bgra_to_rgba(
    src: *const u8,
    pitch: u32,
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
) -> RgbaImage {
    let mut xs = Vec::with_capacity(dst_width as usize);
    for x in 0..dst_width {
        let x0 = ((x as u64 * src_width as u64) / dst_width as u64) as u32;
        let x1 = (((x as u64 + 1) * src_width as u64) / dst_width as u64) as u32;
        xs.push((x0, x1.max(x0 + 1).min(src_width)));
    }
    let mut ys = Vec::with_capacity(dst_height as usize);
    for y in 0..dst_height {
        let y0 = ((y as u64 * src_height as u64) / dst_height as u64) as u32;
        let y1 = (((y as u64 + 1) * src_height as u64) / dst_height as u64) as u32;
        ys.push((y0, y1.max(y0 + 1).min(src_height)));
    }
    let dst_row_len = dst_width as usize * 4;
    let mut out = vec![0u8; dst_row_len * dst_height as usize];
    let pitch = pitch as usize;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(MAX_DOWNSCALE_THREADS)
        .min((dst_height as usize / MIN_ROWS_PER_THREAD).max(1));
    if threads <= 1 {
        downscale_rows(
            ReadOnlyPtr(src),
            pitch,
            &xs,
            &ys,
            dst_width as usize,
            &mut out,
        );
    } else {
        let src = ReadOnlyPtr(src);
        let xs = &xs;
        let ys = &ys;
        let dst_width_usize = dst_width as usize;
        let rows_per_band = (dst_height as usize).div_ceil(threads);
        std::thread::scope(|scope| {
            for (out_band, ys_band) in out
                .chunks_mut(dst_row_len * rows_per_band)
                .zip(ys.chunks(rows_per_band))
            {
                scope.spawn(move || {
                    downscale_rows(src, pitch, xs, ys_band, dst_width_usize, out_band);
                });
            }
        });
    }
    RgbaImage::from_raw(dst_width, dst_height, out)
        .expect("downscaled buffer has dst_width*dst_height*4 bytes")
}

fn downscale_rows(
    src: ReadOnlyPtr,
    pitch: usize,
    xs: &[(u32, u32)],
    ys: &[(u32, u32)],
    dst_width: usize,
    out: &mut [u8],
) {
    let dst_row_len = dst_width * 4;
    for (dy, &(y0, y1)) in ys.iter().enumerate() {
        let out_row = &mut out[dy * dst_row_len..(dy + 1) * dst_row_len];
        downscale_row(src.0, pitch, xs, y0, y1, out_row);
    }
}

fn downscale_row(
    src: *const u8,
    pitch: usize,
    xs: &[(u32, u32)],
    y0: u32,
    y1: u32,
    out_row: &mut [u8],
) {
    for (dx, &(x0, x1)) in xs.iter().enumerate() {
        let mut sum_b = 0u32;
        let mut sum_g = 0u32;
        let mut sum_r = 0u32;
        for y in y0..y1 {
            let row = unsafe { src.add(y as usize * pitch) };
            for x in x0..x1 {
                let pixel = unsafe { (row.add(x as usize * 4) as *const u32).read_unaligned() };
                sum_b += pixel & 0xff;
                sum_g += (pixel >> 8) & 0xff;
                sum_r += (pixel >> 16) & 0xff;
            }
        }
        let count = (x1 - x0) * (y1 - y0);
        let o = dx * 4;
        out_row[o] = ((sum_r + count / 2) / count) as u8;
        out_row[o + 1] = ((sum_g + count / 2) / count) as u8;
        out_row[o + 2] = ((sum_b + count / 2) / count) as u8;
        out_row[o + 3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bgra_pixel(b: u8, g: u8, r: u8) -> [u8; 4] {
        [b, g, r, 255]
    }

    #[test]
    fn downscale_averages_bgra_channels_and_honours_pitch() {
        // Two 2-pixel rows with 4 bytes of padding after each row.
        let pitch = 12usize;
        let mut rows = vec![0u8; pitch * 2];
        rows[0..4].copy_from_slice(&bgra_pixel(10, 20, 30));
        rows[4..8].copy_from_slice(&bgra_pixel(30, 40, 50));
        rows[pitch..pitch + 4].copy_from_slice(&bgra_pixel(50, 60, 70));
        rows[pitch + 4..pitch + 8].copy_from_slice(&bgra_pixel(70, 80, 90));
        let image = downscale_bgra_to_rgba(rows.as_ptr(), pitch as u32, 2, 2, 1, 1);
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(image.get_pixel(0, 0).0, [60, 50, 40, 255]);
    }

    #[test]
    fn frame_signature_changes_when_a_sampled_pixel_changes() {
        let pitch = 8 * 4;
        let mut rows = vec![0u8; pitch * 8];
        let before = frame_signature(rows.as_ptr(), pitch as u32, 8, 8);
        // Grid sample (4, 4) maps to byte offset y * pitch + x * 4.
        rows[4 * pitch + 4 * 4] = 1;
        let after = frame_signature(rows.as_ptr(), pitch as u32, 8, 8);
        assert_ne!(before, after);
        rows[4 * pitch + 4 * 4] = 0;
        assert_eq!(before, frame_signature(rows.as_ptr(), pitch as u32, 8, 8));
    }

    #[test]
    fn full_swizzle_converts_bgra_to_opaque_rgba() {
        let pitch = 8u32;
        let rows = [
            10, 20, 30, 0, 40, 50, 60, 0, // 1 pixel + 4 bytes padding
        ];
        let image = bgra_to_rgba(rows.as_ptr(), pitch, 1, 1);
        assert_eq!(image.get_pixel(0, 0).0, [30, 20, 10, 255]);
    }

    #[test]
    fn parallel_downscale_matches_box_average() {
        let (sw, sh) = (400u32, 260u32);
        let (dw, dh) = (200u32, 130u32);
        let pitch = sw as usize * 4 + 12;
        let mut rows = vec![0u8; pitch * sh as usize];
        for y in 0..sh {
            for x in 0..sw {
                let o = y as usize * pitch + x as usize * 4;
                rows[o] = (x % 251) as u8;
                rows[o + 1] = (y % 241) as u8;
                rows[o + 2] = ((x + y) % 239) as u8;
                rows[o + 3] = 255;
            }
        }
        let image = downscale_bgra_to_rgba(rows.as_ptr(), pitch as u32, sw, sh, dw, dh);
        assert_eq!(image.dimensions(), (dw, dh));
        for dy in 0..dh {
            let y0 = ((dy as u64 * sh as u64) / dh as u64) as u32;
            let y1 = (((dy as u64 + 1) * sh as u64) / dh as u64) as u32;
            for dx in 0..dw {
                let x0 = ((dx as u64 * sw as u64) / dw as u64) as u32;
                let x1 = (((dx as u64 + 1) * sw as u64) / dw as u64) as u32;
                let mut sum = [0u32; 3];
                for y in y0..y1 {
                    for x in x0..x1 {
                        let o = y as usize * pitch + x as usize * 4;
                        sum[0] += rows[o + 2] as u32;
                        sum[1] += rows[o + 1] as u32;
                        sum[2] += rows[o] as u32;
                    }
                }
                let count = (x1 - x0) * (y1 - y0);
                let expected = [
                    ((sum[0] + count / 2) / count) as u8,
                    ((sum[1] + count / 2) / count) as u8,
                    ((sum[2] + count / 2) / count) as u8,
                    255,
                ];
                assert_eq!(image.get_pixel(dx, dy).0, expected, "pixel ({dx},{dy})");
            }
        }
    }
}
