//! Windows capture: Windows.Graphics.Capture of the primary monitor as
//! D3D11 textures, converted on the GPU to NV12 full range with the BT.601
//! matrix (the colour contract of ADR 0002) at the Share's size.
//!
//! Every window of this process is kept out of the capture with
//! `WDA_EXCLUDEFROMCAPTURE`. Capture is borderless where Windows allows it
//! (Windows 11); elsewhere Windows draws its yellow border.

pub mod audio;
pub mod audio_apps;
mod d3d;
mod picking;

pub use d3d::{
    Converter, CpuImage, Device, Direction, Readback, Texture, is_device_lost, render_device,
    set_render_device,
};
pub use picking::{Thumbnail, list_sources, thumbnail};

use crate::pace::Pacer;
use crate::sizing::{pool_size_for, readable_input};
use crate::{Capture, Error, GpuFrame, Source, SourceKind, SourceStatus};
use d3d::backend;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindow, SetWindowDisplayAffinity,
    WDA_EXCLUDEFROMCAPTURE,
};
use windows::core::{BOOL, Interface};

/// Frames the capture may hold at once: one being converted, one waiting
/// to encode, one being encoded, the one the Share keeps for repeats, and
/// slack.
const POOL: usize = 7;
/// Buffers of the WGC frame pool: the frame held back for pacing takes
/// one, so the capture still has two to draw into.
const WGC_BUFFERS: i32 = 3;
/// How often a running capture re-checks that every Rudá window is
/// excluded, so windows opened mid-Share stay out too.
const SWEEP: Duration = Duration::from_secs(1);

/// Runs an FFI callback body. A panic must not unwind into the caller's
/// frames (ADR 0003): it is caught and returned as an error.
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| Error::Backend(format!("panic in {what}")))
}

/// Keeps a process-wide COM multithreaded apartment alive, so any thread
/// that has not joined an apartment (the pipeline threads) may use COM,
/// WinRT and Media Foundation. GPUI's main thread stays an STA.
pub fn com_init() -> Result<(), Error> {
    static MTA: OnceLock<Result<(), String>> = OnceLock::new();
    MTA.get_or_init(|| {
        // SAFETY: the cookie is never released: the MTA lives as long as
        // the process.
        unsafe { CoIncrementMTAUsage() }
            .map(drop)
            .map_err(|e| format!("CoIncrementMTAUsage: {e}"))
    })
    .clone()
    .map_err(Error::Backend)
}

/// Keeps `hwnd` out of every screen capture, Rudá's own included.
pub fn exclude_window(hwnd: isize) -> Result<(), Error> {
    // SAFETY: a plain call; an invalid handle is an error, not UB.
    unsafe { SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE) }
        .map_err(|e| backend("SetWindowDisplayAffinity", e))
}

/// Excludes every top-level window of this process from capture.
pub fn exclude_own_windows() {
    unsafe extern "system" fn each(hwnd: HWND, _: LPARAM) -> BOOL {
        let mut pid = 0;
        // SAFETY: `hwnd` comes from `EnumWindows`.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            // SAFETY: as above. Fails for windows that cannot take it
            // (e.g. child-less message windows); nothing to do then.
            let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
        }
        true.into()
    }
    // SAFETY: the callback only reads its arguments.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(0)) };
}

/// One captured or decoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// NV12 full range, BT.601 matrix.
    pub texture: Texture,
    /// Counts captured frames; 0 on decoded ones.
    pub frame_id: u64,
    /// Capture time on the pipeline clock; 0 on decoded ones.
    pub capture_ts_us: u64,
    /// The frame as BGRA in memory, for the `img()` fallback: set on
    /// decoded frames whose texture the UI cannot draw with no copy
    /// (ADR 0002).
    pub image: Option<Arc<CpuImage>>,
}

impl From<Frame> for GpuFrame {
    fn from(frame: Frame) -> Self {
        GpuFrame::Native(frame)
    }
}

/// A set of same-size NV12 textures, each reused once no frame refers to
/// it any more.
struct Pool {
    size: (u32, u32),
    textures: Vec<(ID3D11Texture2D, Arc<()>)>,
}

impl Pool {
    /// A free texture, or `None` if all are in use.
    fn take(&mut self, device: &Device) -> Result<Option<Texture>, Error> {
        let free = self
            .textures
            .iter()
            .find(|(_, used)| Arc::strong_count(used) == 1);
        let (texture, used) = match free {
            Some(t) => t.clone(),
            None if self.textures.len() < POOL => {
                let t = (device.texture(self.size, DXGI_FORMAT_NV12)?, Arc::new(()));
                self.textures.push(t.clone());
                t
            }
            None => return Ok(None),
        };
        Ok(Some(Texture {
            texture,
            subresource: 0,
            size: self.size,
            keep: Some(used),
        }))
    }
}

#[derive(Default)]
struct Latest {
    frame: Option<(Texture, Instant)>,
    error: Option<String>,
    /// The capture item closed: its window or monitor is gone.
    closed: bool,
}

type Shared = Arc<Mutex<Latest>>;

fn lock(shared: &Shared) -> MutexGuard<'_, Latest> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// A captured frame not sent on yet: pacing rejected it, or no texture was
/// free. WGC delivers only on a change, so with nothing newer it would
/// never go; it is sent once [`Pacer::release`] says it is due.
struct Held {
    frame: Direct3D11CaptureFrame,
    content: (u32, u32),
    arrived: Instant,
}

/// What the frame callback owns: pacing, conversion and the texture pool.
struct Arrival {
    device: &'static Device,
    /// The device the frame pool was made with, for `Recreate`.
    winrt: IDirect3DDevice,
    /// The size the frame pool delivers frames at.
    pool_size: (u32, u32),
    pacer: Pacer,
    held: Option<Held>,
    started: Instant,
    converter: Option<Converter>,
    pool: Pool,
    latest: Shared,
}

// SAFETY: only touched under its mutex, from WGC's free-threaded pool.
unsafe impl Send for Arrival {}

impl Arrival {
    fn on_frame(&mut self, pool: &Direct3D11CaptureFramePool) -> Result<(), Error> {
        let wgc = |e| backend("capture frame", e);
        // Only the newest frame matters; older ones go back at once.
        let mut newest = None;
        while let Ok(frame) = pool.TryGetNextFrame() {
            newest = Some(frame);
        }
        let Some(frame) = newest else { return Ok(()) };
        let arrived = Instant::now();
        let size = frame.ContentSize().map_err(wgc)?;
        let content = (size.Width.max(1) as u32, size.Height.max(1) as u32);
        // The pool clips content larger than its frames: follow the
        // content size, before pacing so a rejected frame still counts.
        if let Some(new) = pool_size_for(self.pool_size, content) {
            pool.Recreate(
                &self.winrt,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                WGC_BUFFERS,
                SizeInt32 {
                    Width: new.0 as i32,
                    Height: new.1 as i32,
                },
            )
            .map_err(wgc)?;
            self.pool_size = new;
        }
        let held = Held {
            frame,
            content,
            arrived,
        };
        // A newer frame supersedes a held one, admitted or not.
        self.held = None;
        if !self.pacer.admit(arrived - self.started) {
            self.held = Some(held);
            return Ok(());
        }
        self.convert(held)
    }

    /// Sends the held frame on if it is due.
    fn release(&mut self) -> Result<(), Error> {
        if self.held.is_some()
            && self.pacer.release(self.started.elapsed())
            && let Some(held) = self.held.take()
        {
            self.convert(held)?;
        }
        Ok(())
    }

    /// Converts `held` into a texture and makes it the latest frame. With
    /// no texture free it is held again, one slot on.
    fn convert(&mut self, held: Held) -> Result<(), Error> {
        let wgc = |e| backend("capture frame", e);
        let Held {
            frame,
            content,
            arrived,
        } = held;
        let access: IDirect3DDxgiInterfaceAccess =
            frame.Surface().map_err(wgc)?.cast().map_err(wgc)?;
        // SAFETY: the surface is a D3D11 texture for as long as `frame`.
        let src: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(wgc)?;
        // Frames of the old size may still arrive after a `Recreate`:
        // never read past the texture we were given.
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: a plain query of a texture we hold.
        unsafe { src.GetDesc(&mut desc) };
        let input = readable_input(content, (desc.Width, desc.Height));
        if self.converter.as_ref().is_none_or(|c| c.input() != input) {
            self.converter = Some(Converter::new(
                self.device,
                input,
                self.pool.size,
                Direction::BgraToNv12,
            )?);
        }
        let Some(dst) = self.pool.take(self.device)? else {
            // The encoder holds every texture: keep this frame for when
            // one is back, rather than lose the last change of the screen.
            self.pacer.lost();
            self.held = Some(Held {
                frame,
                content,
                arrived,
            });
            return Ok(());
        };
        if let Some(c) = &self.converter {
            c.blt(&src, 0, &dst.texture)?;
        }
        drop(frame);
        lock(&self.latest).frame = Some((dst, arrived));
        Ok(())
    }
}

/// A running Windows.Graphics.Capture of the primary monitor.
pub struct ScreenCapture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: GraphicsCaptureItem,
    source: Option<Source>,
    arrival: Arc<Mutex<Arrival>>,
    latest: Shared,
    size: (u32, u32),
    next_id: u64,
    swept: Instant,
    device: &'static Device,
}

// SAFETY: the frame pool is free threaded and the session agile; both
// are only closed from here.
unsafe impl Send for ScreenCapture {}

impl ScreenCapture {
    /// Why capture cannot run now, if it cannot.
    pub fn probe() -> Result<(), Error> {
        Self::probe_source(None)
    }

    /// Like [`probe`](Self::probe), for capturing `source`.
    pub fn probe_source(source: Option<&Source>) -> Result<(), Error> {
        com_init()?;
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(Error::Backend(
                "Windows.Graphics.Capture is not supported".into(),
            ));
        }
        Device::shared()?;
        item_for(source).map(drop)
    }

    /// The primary monitor's size in pixels.
    pub fn main_display_size() -> Result<(u32, u32), Error> {
        Self::source_size(None)
    }

    /// Native size of `source` in pixels (the primary monitor for `None`).
    pub fn source_size(source: Option<&Source>) -> Result<(u32, u32), Error> {
        com_init()?;
        let size = item_for(source)?
            .Size()
            .map_err(|e| backend("capture item size", e))?;
        Ok((size.Width as u32, size.Height as u32))
    }

    /// Starts capturing the primary monitor scaled to `width` x `height`
    /// at up to `fps`, leaving out every window of this process.
    pub fn start(width: u32, height: u32, fps: u32) -> Result<Self, Error> {
        Self::start_with(width, height, fps, true)
    }

    /// Like [`start`](Self::start), drawing the mouse cursor only if
    /// `cursor`.
    pub fn start_with(width: u32, height: u32, fps: u32, cursor: bool) -> Result<Self, Error> {
        Self::start_source(None, width, height, fps, cursor)
    }

    /// Captures `source` (the primary monitor for `None`) scaled to `width`
    /// x `height` at up to `fps`.
    pub fn start_source(
        source: Option<&Source>,
        width: u32,
        height: u32,
        fps: u32,
        cursor: bool,
    ) -> Result<Self, Error> {
        Self::probe_source(source)?;
        exclude_own_windows();
        request_borderless();
        let device = Device::shared()?;
        let item = item_for(source)?;
        let fail = |what: &'static str| move |e| backend(what, e);
        let dxgi: IDXGIDevice = device.device.cast().map_err(fail("IDXGIDevice"))?;
        // SAFETY: a valid DXGI device.
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|d| d.cast())
            .map_err(fail("CreateDirect3D11DeviceFromDXGIDevice"))?;
        let item_size = item.Size().map_err(fail("capture item size"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            WGC_BUFFERS,
            item_size,
        )
        .map_err(fail("CreateFreeThreaded"))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(fail("CreateCaptureSession"))?;
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        // Windows 11: no yellow border (needs the Borderless access).
        let _ = session.SetIsBorderRequired(false);
        let latest = Shared::default();
        let arrival = Arc::new(Mutex::new(Arrival {
            device,
            winrt,
            pool_size: (
                item_size.Width.max(1) as u32,
                item_size.Height.max(1) as u32,
            ),
            pacer: Pacer::new(fps),
            held: None,
            started: Instant::now(),
            converter: None,
            pool: Pool {
                size: (width, height),
                textures: Vec::new(),
            },
            latest: latest.clone(),
        }));
        let on_frame = arrival.clone();
        let errors = latest.clone();
        pool.FrameArrived(&TypedEventHandler::new(
            move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                let result = guard("capture callback", || match pool.as_ref() {
                    Some(pool) => on_frame
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .on_frame(pool),
                    None => Ok(()),
                })
                .and_then(|r| r);
                if let Err(e) = result {
                    lock(&errors).error = Some(e.to_string());
                }
                Ok(())
            },
        ))
        .map_err(fail("FrameArrived"))?;
        let closed = latest.clone();
        item.Closed(&TypedEventHandler::new(move |_, _| {
            lock(&closed).closed = true;
            Ok(())
        }))
        .map_err(fail("Closed"))?;
        session.StartCapture().map_err(fail("StartCapture"))?;
        Ok(ScreenCapture {
            pool,
            session,
            item,
            source: source.cloned(),
            arrival,
            latest,
            size: (width, height),
            next_id: 0,
            swept: Instant::now(),
            device,
        })
    }
}

impl Capture for ScreenCapture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    /// A closed item, a destroyed window or a gone monitor is a closed
    /// Source, not a capture failure; a minimised window is paused too.
    fn status(&mut self) -> SourceStatus {
        if lock(&self.latest).closed {
            return SourceStatus::Closed;
        }
        if let Some(Source {
            kind: SourceKind::Window,
            id,
            ..
        }) = &self.source
        {
            let hwnd = HWND(*id as isize as *mut _);
            // SAFETY: plain calls; a stale handle answers false.
            unsafe {
                if !IsWindow(Some(hwnd)).as_bool() {
                    lock(&self.latest).closed = true;
                    return SourceStatus::Closed;
                }
                if IsIconic(hwnd).as_bool() {
                    return SourceStatus::Minimised;
                }
            }
        }
        SourceStatus::Live
    }

    fn native_size(&mut self) -> (u32, u32) {
        match self.item.Size() {
            Ok(s) if s.Width > 0 && s.Height > 0 => (s.Width as u32, s.Height as u32),
            _ => self.size,
        }
    }

    /// New frames come out at `size`: the converter and the textures are
    /// rebuilt on the next frame.
    fn resize(&mut self, size: (u32, u32)) -> Result<(), Error> {
        let mut arrival = self.arrival.lock().unwrap_or_else(|e| e.into_inner());
        arrival.pool = Pool {
            size,
            textures: Vec::new(),
        };
        arrival.converter = None;
        arrival.held = None;
        lock(&self.latest).frame = None;
        self.size = size;
        Ok(())
    }

    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error> {
        if self.swept.elapsed() >= SWEEP {
            exclude_own_windows();
            self.swept = Instant::now();
        }
        // A frame held back goes now if it is due.
        let released = self
            .arrival
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release();
        let mut latest = lock(&self.latest);
        if let Err(e) = released {
            latest.error = Some(e.to_string());
        }
        // A lost device stops the frame pool without a word: say so.
        if self.device.is_lost() {
            let why = latest.error.take().unwrap_or_default();
            return Err(Error::DeviceLost(why));
        }
        // Any other capture stream error stops the Share, as a revoked
        // permission does: Windows gives no finer reason.
        if let Some(e) = latest.error.take() {
            return Err(Error::Revoked(e));
        }
        let Some((texture, at)) = latest.frame.take() else {
            return Ok(None);
        };
        let frame_id = self.next_id;
        self.next_id += 1;
        Ok(Some(GpuFrame::Native(Frame {
            texture,
            frame_id,
            capture_ts_us: now.saturating_sub(at.elapsed()).as_micros() as u64,
            image: None,
        })))
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn primary_monitor() -> HMONITOR {
    // SAFETY: a plain call.
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

/// The capture item of `source`: a monitor or a window, the primary
/// monitor for `None`.
fn item_for(source: Option<&Source>) -> Result<GraphicsCaptureItem, Error> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| backend("capture item factory", e))?;
    match source {
        Some(Source {
            kind: SourceKind::Window,
            id,
            ..
        }) => {
            // SAFETY: a stale handle is an error, not UB.
            unsafe { interop.CreateForWindow(HWND(*id as isize as *mut _)) }
                .map_err(|e| backend("CreateForWindow", e))
        }
        Some(Source {
            kind: SourceKind::Display,
            id,
            ..
        }) => {
            // SAFETY: as above.
            unsafe { interop.CreateForMonitor(HMONITOR(*id as isize as *mut _)) }
                .map_err(|e| backend("CreateForMonitor", e))
        }
        None => {
            // SAFETY: a valid monitor handle.
            unsafe { interop.CreateForMonitor(primary_monitor()) }
                .map_err(|e| backend("CreateForMonitor", e))
        }
    }
}

/// Asks once for borderless capture. Unpackaged apps get it with no
/// prompt on Windows 11 (#18); older Windows lack the API and keep the
/// border.
fn request_borderless() {
    static ASKED: OnceLock<()> = OnceLock::new();
    ASKED.get_or_init(|| {
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
            .and_then(|op| op.join());
    });
}
