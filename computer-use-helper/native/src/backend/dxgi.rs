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
use windows::Win32::Foundation::RECT;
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
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_MORE_DATA,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
};

const INITIAL_FRAME_TIMEOUT_MS: u32 = 100;
/// Small starting buffers for dirty/move rect queries. DXGI returns
/// `DXGI_ERROR_MORE_DATA` with the required byte count when they are too
/// small; we retry once with a bounded allocation.
const INITIAL_DIRTY_RECTS: usize = 64;
const INITIAL_MOVE_RECTS: usize = 32;
const MAX_DIRTY_RECTS: usize = 1024;
const MAX_MOVE_RECTS: usize = 512;

/// Axis-aligned desktop rectangle in physical pixels, normalized to
/// `[left, right) x [top, bottom)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct RectI {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI {
    pub(crate) fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub(crate) fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub(crate) fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    /// Clamp to the desktop bounds and reject degenerate rectangles. A
    /// rectangle completely outside the desktop becomes `None`.
    pub(crate) fn clamp_to(self, width: u32, height: u32) -> Option<RectI> {
        let w = i32::try_from(width).ok()?;
        let h = i32::try_from(height).ok()?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let clamped = RectI {
            left: self.left.clamp(0, w),
            top: self.top.clamp(0, h),
            right: self.right.clamp(0, w),
            bottom: self.bottom.clamp(0, h),
        };
        if clamped.is_empty() {
            None
        } else {
            Some(clamped)
        }
    }

    pub(crate) fn union(self, other: RectI) -> RectI {
        RectI {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// Intersection of two normalized rectangles, or `None` when they do not
    /// overlap. Coordinates may be negative (monitors left of / above the
    /// primary display).
    pub(crate) fn intersect(self, other: RectI) -> Option<RectI> {
        let intersected = RectI {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (!intersected.is_empty()).then_some(intersected)
    }
}

/// Split a multi-output desktop into per-output regions clipped to an optional
/// target window rectangle (all in virtual-desktop physical pixels). Outputs
/// that do not overlap the target are omitted, so a compositor/caller can
/// capture and stitch only the target window across monitors instead of
/// reading every output.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn output_regions_for_target(
    outputs: &[RectI],
    target: Option<RectI>,
) -> Vec<(usize, RectI)> {
    outputs
        .iter()
        .enumerate()
        .filter_map(|(index, output)| {
            let clipped = match target {
                Some(target) => output.intersect(target)?,
                None => {
                    if output.is_empty() {
                        return None;
                    }
                    *output
                }
            };
            Some((index, clipped))
        })
        .collect()
}

/// Convert a desktop-space rectangle into the sample-grid ranges used by
/// `changed_sample_count` (4-pixel sample step, rounded outward so every
/// sample touching the rectangle is included). Returns `None` when the
/// rectangle has no overlap with the desktop.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sample_grid_bounds(
    rect: RectI,
    cols: usize,
    rows: usize,
) -> Option<(usize, usize, usize, usize)> {
    if cols == 0 || rows == 0 || rect.is_empty() {
        return None;
    }
    let pixel_width = cols.saturating_mul(4);
    let pixel_height = rows.saturating_mul(4);
    let left = rect.left.max(0) as usize;
    let top = rect.top.max(0) as usize;
    let right = (rect.right.max(0) as usize).min(pixel_width);
    let bottom = (rect.bottom.max(0) as usize).min(pixel_height);
    if right <= left || bottom <= top {
        return None;
    }
    let sx0 = (left / 4).min(cols);
    let sx1 = right.div_ceil(4).min(cols);
    let sy0 = (top / 4).min(rows);
    let sy1 = bottom.div_ceil(4).min(rows);
    if sx1 <= sx0 || sy1 <= sy0 {
        return None;
    }
    Some((sx0, sx1, sy0, sy1))
}

/// Whether a newly presented frame must invalidate the cached screenshot.
/// The sampled pixel signature is only a hint: when DXGI's validated dirty /
/// move rect metadata is unavailable, the full frame is untrusted and a
/// matching signature must not suppress a refetch (a small checkbox change
/// can fall between samples). With validated metadata, any reported change
/// is authoritative even when the coarse samples happen to match.
pub(crate) fn frame_requires_refetch(
    metadata_trusted: bool,
    metadata_has_changes: bool,
    signature_available: bool,
    signature_changed: bool,
) -> bool {
    if metadata_trusted {
        metadata_has_changes || signature_changed || !signature_available
    } else {
        true
    }
}

/// A validated DXGI move rectangle. Both the source (which gets revealed or
/// cleared) and the destination are changed desktop regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MoveRect {
    pub source: RectI,
    pub destination: RectI,
}

impl MoveRect {
    pub(crate) fn bounds(self) -> RectI {
        if self.source.is_empty() {
            self.destination
        } else {
            self.destination.union(self.source)
        }
    }
}

/// Validate and clamp one move rectangle to the desktop. Returns `None` when
/// the destination is degenerate or the implied source rectangle overflows.
/// The source size comes from the unclamped destination rectangle (DXGI moves
/// a destination-sized block), then both regions are clipped to the desktop
/// so an edge-clipped destination does not under-report the exposed source.
pub(crate) fn normalize_move_rect(
    source_x: i32,
    source_y: i32,
    destination: RectI,
    width: u32,
    height: u32,
) -> Option<MoveRect> {
    let dest_width = destination.width();
    let dest_height = destination.height();
    if dest_width <= 0 || dest_height <= 0 {
        return None;
    }
    let source_raw = RectI {
        left: source_x,
        top: source_y,
        right: source_x.checked_add(dest_width)?,
        bottom: source_y.checked_add(dest_height)?,
    };
    let destination = destination.clamp_to(width, height)?;
    // Keep the move when only the source is clipped off-screen: the
    // destination still changed. An empty clamped source is represented as
    // an empty rectangle whose union is ignored by `bounds`.
    let w = i32::try_from(width).ok()?;
    let h = i32::try_from(height).ok()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    let source = RectI {
        left: source_raw.left.clamp(0, w),
        top: source_raw.top.clamp(0, h),
        right: source_raw.right.clamp(0, w),
        bottom: source_raw.bottom.clamp(0, h),
    };
    Some(MoveRect {
        source,
        destination,
    })
}

fn normalize_dxgi_move_rect(
    raw: &DXGI_OUTDUPL_MOVE_RECT,
    width: u32,
    height: u32,
) -> Option<MoveRect> {
    normalize_move_rect(
        raw.SourcePoint.x,
        raw.SourcePoint.y,
        RectI {
            left: raw.DestinationRect.left,
            top: raw.DestinationRect.top,
            right: raw.DestinationRect.right,
            bottom: raw.DestinationRect.bottom,
        },
        width,
        height,
    )
}

/// Convert a byte count returned by DXGI's rect queries into an element
/// count, rejecting non-multiple sizes and counts larger than the buffer.
pub(crate) fn rect_count_from_bytes(
    used_bytes: u32,
    capacity: usize,
    elem_size: usize,
) -> Option<usize> {
    let elem_size = u32::try_from(elem_size).ok()?;
    if elem_size == 0 {
        return None;
    }
    if !used_bytes.is_multiple_of(elem_size) {
        return None;
    }
    let count = (used_bytes / elem_size) as usize;
    if count > capacity {
        return None;
    }
    Some(count)
}

/// Decide whether an acquired frame advances the mapped desktop image.
/// Validated dirty/move metadata decides (empty rects = pointer-only present);
/// otherwise fall back to the previous present-time rule. The initial frame
/// is always taken.
pub(crate) fn frame_is_new(has_frame: bool, timestamp_changed: bool, change: &FrameChange) -> bool {
    if !has_frame {
        return true;
    }
    if change.is_usable() {
        change.has_changes()
    } else {
        timestamp_changed
    }
}

/// Bounded per-frame change metadata derived from `GetFrameDirtyRects` and
/// `GetFrameMoveRects`. It is an acceleration hint ("which desktop regions
/// changed for the mapped frame"); capture always copies the full frame.
/// When rect metadata is unavailable, coalesced, failed or implausible the
/// struct reports `is_usable() == false` so callers fall back to full-frame
/// comparison, preserving the previous behavior.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameChange {
    dirty: Vec<RectI>,
    moves: Vec<MoveRect>,
    usable: bool,
}

impl FrameChange {
    pub(crate) fn unavailable() -> Self {
        Self::default()
    }

    pub(crate) fn from_parts(dirty: Vec<RectI>, moves: Vec<MoveRect>, usable: bool) -> Self {
        Self {
            dirty,
            moves,
            usable,
        }
    }

    pub(crate) fn is_usable(&self) -> bool {
        self.usable
    }

    /// True only when rect metadata is complete and reports no changed
    /// desktop region (for example a pointer-only present).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn no_change(&self) -> bool {
        self.usable && self.dirty.is_empty() && self.moves.is_empty()
    }

    pub(crate) fn has_changes(&self) -> bool {
        !self.dirty.is_empty() || !self.moves.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn dirty_count(&self) -> usize {
        self.dirty.len()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn move_count(&self) -> usize {
        self.moves.len()
    }

    /// Union of all changed (dirty + move) rectangles clamped to the desktop.
    /// `None` when metadata is unusable or empty (callers compare full frame).
    pub(crate) fn changed_bounds(&self, width: u32, height: u32) -> Option<RectI> {
        if !self.usable {
            return None;
        }
        let mut union: Option<RectI> = None;
        for rect in &self.dirty {
            union = Some(match union {
                Some(current) => current.union(*rect),
                None => *rect,
            });
        }
        for mv in &self.moves {
            let bounds = mv.bounds();
            if bounds.is_empty() {
                continue;
            }
            union = Some(match union {
                Some(current) => current.union(bounds),
                None => bounds,
            });
        }
        union.and_then(|rect| rect.clamp_to(width, height))
    }

    /// Intersect the frame's changed (dirty + move) bounds with a target
    /// window rectangle. Used to focus post-action waits on the target
    /// window's portion of a changed frame on single- or multi-monitor
    /// desktops.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn changed_bounds_within(
        &self,
        width: u32,
        height: u32,
        target: RectI,
    ) -> Option<RectI> {
        let bounds = self.changed_bounds(width, height)?;
        bounds.intersect(target)
    }

    pub(crate) fn has_rect_changes(&self) -> bool {
        self.has_changes()
    }
}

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
    /// Change metadata for the currently mapped frame.
    last_change: FrameChange,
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
            last_change: FrameChange::unavailable(),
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
        self.last_change = FrameChange::unavailable();
    }

    /// Changed desktop region for the mapped frame, or `None` when rect
    /// metadata was unavailable/invalid and the caller must use full-frame
    /// comparison.
    pub(crate) fn changed_bounds(&self) -> Option<RectI> {
        self.last_change.changed_bounds(self.width, self.height)
    }

    /// Whether the currently mapped frame carries validated dirty/move rect
    /// metadata (as opposed to the full-frame fallback).
    pub(crate) fn has_trusted_change_metadata(&self) -> bool {
        self.last_change.is_usable()
    }

    pub(crate) fn last_change_has_rects(&self) -> bool {
        self.last_change.has_rect_changes()
    }

    /// Query DXGI dirty and move rectangles for the frame that was just
    /// acquired. Must be called before `ReleaseFrame`. Any failure falls back
    /// to `FrameChange::unavailable()` (full-frame behavior).
    fn query_frame_change(&self, info: &DXGI_OUTDUPL_FRAME_INFO) -> FrameChange {
        // Coalesced metadata means DXGI could not report precise rectangles;
        // treat it like an unavailable signal rather than trusting bounds.
        if info.RectsCoalesced.as_bool() {
            return FrameChange::unavailable();
        }
        let Some(dirty) = self.query_dirty_rects() else {
            return FrameChange::unavailable();
        };
        let Some(moves) = self.query_move_rects() else {
            return FrameChange::unavailable();
        };
        FrameChange::from_parts(dirty, moves, true)
    }

    fn query_dirty_rects(&self) -> Option<Vec<RectI>> {
        let elem_size = std::mem::size_of::<RECT>();
        let mut buffer = vec![RECT::default(); INITIAL_DIRTY_RECTS];
        let mut retried = false;
        loop {
            let byte_len = u32::try_from(buffer.len().checked_mul(elem_size)?).ok()?;
            let mut used_bytes: u32 = 0;
            let result = unsafe {
                self.duplication
                    .GetFrameDirtyRects(byte_len, buffer.as_mut_ptr(), &mut used_bytes)
            };
            match result {
                Ok(()) => {
                    let count = rect_count_from_bytes(used_bytes, buffer.len(), elem_size)?;
                    let mut rects = Vec::with_capacity(count);
                    for raw in &buffer[..count] {
                        let rect = RectI {
                            left: raw.left,
                            top: raw.top,
                            right: raw.right,
                            bottom: raw.bottom,
                        };
                        if let Some(clamped) = rect.clamp_to(self.width, self.height) {
                            rects.push(clamped);
                        }
                    }
                    return Some(rects);
                }
                Err(error) if error.code() == DXGI_ERROR_MORE_DATA => {
                    // Retry once with the required size, capped to a bounded
                    // rectangle count. A zero, non-growing or oversized
                    // request is treated as unavailable.
                    if retried {
                        return None;
                    }
                    retried = true;
                    let needed_bytes = usize::try_from(used_bytes).ok()?;
                    if needed_bytes == 0 || !needed_bytes.is_multiple_of(elem_size) {
                        return None;
                    }
                    let needed = needed_bytes / elem_size;
                    if needed <= buffer.len() || needed > MAX_DIRTY_RECTS {
                        return None;
                    }
                    buffer.resize(needed, RECT::default());
                }
                Err(_) => return None,
            }
        }
    }

    fn query_move_rects(&self) -> Option<Vec<MoveRect>> {
        let elem_size = std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let mut buffer = vec![DXGI_OUTDUPL_MOVE_RECT::default(); INITIAL_MOVE_RECTS];
        let mut retried = false;
        loop {
            let byte_len = u32::try_from(buffer.len().checked_mul(elem_size)?).ok()?;
            let mut used_bytes: u32 = 0;
            let result = unsafe {
                self.duplication
                    .GetFrameMoveRects(byte_len, buffer.as_mut_ptr(), &mut used_bytes)
            };
            match result {
                Ok(()) => {
                    let count = rect_count_from_bytes(used_bytes, buffer.len(), elem_size)?;
                    let mut moves = Vec::with_capacity(count);
                    for raw in &buffer[..count] {
                        if let Some(mv) = normalize_dxgi_move_rect(raw, self.width, self.height) {
                            moves.push(mv);
                        }
                    }
                    return Some(moves);
                }
                Err(error) if error.code() == DXGI_ERROR_MORE_DATA => {
                    if retried {
                        return None;
                    }
                    retried = true;
                    let needed_bytes = usize::try_from(used_bytes).ok()?;
                    if needed_bytes == 0 || !needed_bytes.is_multiple_of(elem_size) {
                        return None;
                    }
                    let needed = needed_bytes / elem_size;
                    if needed <= buffer.len() || needed > MAX_MOVE_RECTS {
                        return None;
                    }
                    buffer.resize(needed, DXGI_OUTDUPL_MOVE_RECT::default());
                }
                Err(_) => return None,
            }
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
                    // Query dirty/move metadata while the frame is still
                    // acquired (before ReleaseFrame).
                    let change = self.query_frame_change(&info);
                    let present_time = info.LastPresentTime;
                    // A pointer-only update often carries the previous
                    // desktop present time (or zero) or empty dirty/move
                    // rectangles. When validated metadata is available it
                    // decides whether desktop pixels changed; otherwise fall
                    // back to the previous present-time rule. The initial
                    // frame is always taken.
                    let timestamp_changed =
                        present_time != 0 && present_time != self.last_present_time;
                    let desktop_changed = frame_is_new(self.has_frame, timestamp_changed, &change);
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
                    self.last_change = change;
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

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RectI {
        RectI {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn clamp_rect_handles_inside_negative_partial_and_degenerate() {
        // Fully inside: unchanged.
        assert_eq!(
            rect(10, 20, 30, 40).clamp_to(100, 100),
            Some(rect(10, 20, 30, 40))
        );
        // Partially outside on all sides: clamped to desktop bounds.
        assert_eq!(
            rect(-5, -10, 120, 150).clamp_to(100, 100),
            Some(rect(0, 0, 100, 100))
        );
        // Entirely left of the desktop clamps to an empty rectangle: rejected.
        assert_eq!(rect(-20, -20, -5, 10).clamp_to(100, 100), None);
        // Completely off-screen or degenerate/inverted: rejected.
        assert_eq!(rect(200, 0, 300, 10).clamp_to(100, 100), None);
        assert_eq!(rect(10, 10, 10, 20).clamp_to(100, 100), None);
        assert_eq!(rect(30, 10, 10, 20).clamp_to(100, 100), None);
        // Zero desktop size cannot contain any rectangle.
        assert_eq!(rect(0, 0, 1, 1).clamp_to(0, 100), None);
    }

    #[test]
    fn union_of_rects_expands_bounds() {
        let a = rect(10, 10, 20, 20);
        let b = rect(5, 15, 30, 18);
        assert_eq!(a.union(b), rect(5, 10, 30, 20));
        assert_eq!(b.union(a), a.union(b));
    }

    #[test]
    fn normalize_move_rect_builds_source_and_clamps_both_regions() {
        // 10x5 block moved from (2,3) to (50,60).
        let mv = normalize_move_rect(2, 3, rect(50, 60, 60, 65), 100, 100).unwrap();
        assert_eq!(mv.source, rect(2, 3, 12, 8));
        assert_eq!(mv.destination, rect(50, 60, 60, 65));
        assert_eq!(mv.bounds(), rect(2, 3, 60, 65));

        // Destination partially off-screen: both regions are clamped, while
        // the source keeps the original destination size so the exposed
        // source area is not under-reported.
        let clipped = normalize_move_rect(90, 90, rect(95, 95, 110, 105), 100, 100).unwrap();
        assert_eq!(clipped.destination, rect(95, 95, 100, 100));
        assert_eq!(clipped.source, rect(90, 90, 100, 100));
        assert_eq!(clipped.bounds(), rect(90, 90, 100, 100));

        // Source off-screen to the left: destination still contributes.
        let off = normalize_move_rect(-50, 10, rect(10, 10, 20, 15), 100, 100).unwrap();
        assert!(off.source.is_empty());
        assert_eq!(off.bounds(), rect(10, 10, 20, 15));

        // Degenerate destination or overflowing source point is rejected.
        assert!(normalize_move_rect(0, 0, rect(10, 10, 10, 20), 100, 100).is_none());
        assert!(normalize_move_rect(i32::MAX, 0, rect(0, 0, 10, 10), 100, 100).is_none());
    }

    #[test]
    fn frame_change_union_and_empty_semantics() {
        let dirty = vec![rect(1, 2, 10, 20), rect(8, 18, 30, 40)];
        let moves = vec![normalize_move_rect(50, 50, rect(60, 60, 70, 70), 100, 100).unwrap()];
        let change = FrameChange::from_parts(dirty, moves, true);
        assert!(change.is_usable());
        assert!(!change.no_change());
        assert!(change.has_changes());
        assert_eq!(change.dirty_count(), 2);
        assert_eq!(change.move_count(), 1);
        // Union covers dirty rects plus move source and destination.
        assert_eq!(change.changed_bounds(100, 100), Some(rect(1, 2, 70, 70)));

        // Complete, empty metadata means pointer-only/no desktop change.
        let empty = FrameChange::from_parts(Vec::new(), Vec::new(), true);
        assert!(empty.no_change());
        assert!(!empty.has_changes());
        assert_eq!(empty.changed_bounds(100, 100), None);

        // Unavailable metadata ignores any rects and reports no bounds.
        let unavailable = FrameChange::unavailable();
        assert!(!unavailable.is_usable());
        assert!(!unavailable.no_change());
        assert!(!unavailable.has_changes());
        assert_eq!(unavailable.changed_bounds(100, 100), None);
    }

    #[test]
    fn frame_is_new_prefers_valid_rects_and_falls_back_to_timestamp() {
        let dirty = FrameChange::from_parts(vec![rect(0, 0, 1, 1)], Vec::new(), true);
        let empty = FrameChange::from_parts(Vec::new(), Vec::new(), true);
        let unavailable = FrameChange::unavailable();

        // First frame is always taken, regardless of metadata.
        assert!(frame_is_new(false, false, &empty));
        assert!(frame_is_new(false, true, &unavailable));

        // Validated rects override the timestamp signal.
        assert!(frame_is_new(true, false, &dirty));
        assert!(!frame_is_new(true, true, &empty));

        // Unavailable metadata uses the previous timestamp rule.
        assert!(frame_is_new(true, true, &unavailable));
        assert!(!frame_is_new(true, false, &unavailable));
    }

    #[test]
    fn rect_count_from_bytes_validates_alignment_and_capacity() {
        assert_eq!(rect_count_from_bytes(0, 10, 16), Some(0));
        assert_eq!(rect_count_from_bytes(48, 10, 16), Some(3));
        // Non-multiple byte count is implausible.
        assert_eq!(rect_count_from_bytes(17, 10, 16), None);
        // Count larger than the allocated buffer is rejected.
        assert_eq!(rect_count_from_bytes(176, 10, 16), None);
        assert_eq!(rect_count_from_bytes(160, 10, 16), Some(10));
        assert_eq!(rect_count_from_bytes(16, 10, 0), None);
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
    fn multi_output_tiling_clips_to_target_and_skips_disjoint_outputs() {
        // Secondary monitor to the left of the primary (negative origin) plus
        // a second monitor below: virtual desktop space spans negative x.
        let outputs = [
            rect(-1920, 0, 0, 1080),
            rect(0, 0, 1920, 1080),
            rect(0, 1080, 1920, 2160),
        ];
        let all = output_regions_for_target(&outputs, None);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0], (0, rect(-1920, 0, 0, 1080)));

        // A window straddling the negative-origin left monitor and primary
        // monitor splits into one clipped region per output.
        let target = rect(-500, 100, 400, 700);
        let split = output_regions_for_target(&outputs, Some(target));
        assert_eq!(
            split,
            vec![(0, rect(-500, 100, 0, 700)), (1, rect(0, 100, 400, 700)),]
        );

        // Target fully outside every output yields no tiles.
        let off = output_regions_for_target(&outputs, Some(rect(-3000, 0, -2500, 100)));
        assert!(off.is_empty());
        // Empty outputs are skipped even without a target.
        let with_empty = [rect(0, 0, 0, 10), rect(0, 0, 10, 10)];
        assert_eq!(
            output_regions_for_target(&with_empty, None),
            vec![(1, rect(0, 0, 10, 10))]
        );
    }

    #[test]
    fn frame_change_bounds_intersect_target_window() {
        let dirty = vec![rect(100, 100, 200, 200)];
        let moves = vec![normalize_move_rect(10, 10, rect(30, 30, 60, 60), 400, 400).unwrap()];
        let change = FrameChange::from_parts(dirty, moves, true);
        // Overlap with dirty rect only.
        assert_eq!(
            change.changed_bounds_within(400, 400, rect(150, 150, 350, 350)),
            Some(rect(150, 150, 200, 200))
        );
        // Overlap spans both the moved block bounds and dirty rect. The move
        // covers its source (10,10)-(40,40) and destination (30,30)-(60,60),
        // so the union starts at (10,10), not the target's (0,0) origin.
        assert_eq!(
            change.changed_bounds_within(400, 400, rect(0, 0, 250, 250)),
            Some(rect(10, 10, 200, 200))
        );
        // Disjoint target: no changed region inside it.
        assert_eq!(
            change.changed_bounds_within(400, 400, rect(300, 300, 400, 400)),
            None
        );
        // Unavailable metadata never claims a target intersection.
        assert_eq!(
            FrameChange::unavailable().changed_bounds_within(400, 400, rect(0, 0, 400, 400)),
            None
        );
    }

    #[test]
    fn sample_grid_bounds_rounds_outward_and_handles_negative_rects() {
        // Desktop 100x100 -> cols=25, rows=25.
        assert_eq!(
            sample_grid_bounds(rect(0, 0, 4, 4), 25, 25),
            Some((0, 1, 0, 1))
        );
        // Partial sample rectangles round outward to cover touching samples.
        assert_eq!(
            sample_grid_bounds(rect(5, 6, 9, 10), 25, 25),
            Some((1, 3, 1, 3))
        );
        // Negative origin clamps to the desktop start.
        assert_eq!(
            sample_grid_bounds(rect(-50, -20, 6, 8), 25, 25),
            Some((0, 2, 0, 2))
        );
        // Entirely off-screen or degenerate is rejected.
        assert_eq!(sample_grid_bounds(rect(-50, -50, -10, 0), 25, 25), None);
        assert_eq!(sample_grid_bounds(rect(200, 0, 240, 20), 25, 25), None);
        assert_eq!(sample_grid_bounds(rect(10, 10, 10, 20), 25, 25), None);
        assert_eq!(sample_grid_bounds(rect(0, 0, 4, 4), 0, 25), None);
    }

    #[test]
    fn frame_requires_refetch_treats_signature_as_hint() {
        // Trusted metadata with a reported change: refetch even when coarse
        // samples match (small checkbox / edge pixel change).
        assert!(frame_requires_refetch(true, true, true, false));
        // Trusted metadata with no changes and unchanged signature: cached
        // frame may stay.
        assert!(!frame_requires_refetch(true, false, true, false));
        assert!(frame_requires_refetch(true, false, true, true));
        // Missing signature always refetches.
        assert!(frame_requires_refetch(true, false, false, false));
        // Untrusted full frame: a matching signature is only a hint, so the
        // full frame is refetched rather than reusing cache.
        assert!(frame_requires_refetch(false, false, true, false));
        assert!(frame_requires_refetch(false, false, true, true));
        assert!(frame_requires_refetch(false, false, false, false));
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
