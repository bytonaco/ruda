//! macOS capture: ScreenCaptureKit, main Display, `420f` IOSurface frames.
//!
//! Frames are NV12 full range with the BT.601 matrix: the colour contract
//! GPUI's `surface()` draws (ADR 0002). Rudá's own windows are left out by
//! an app filter.

pub mod audio;
pub mod audio_apps;
#[doc(hidden)]
pub mod cf;
mod filters;
pub mod picker;

use filters::filter_for;

use crate::{Capture, Error, GpuFrame, Source, SourceStatus};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSError, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCRunningApplication, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamOutput, SCStreamOutputType,
};
use std::ffi::c_void;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

/// NV12 full range: `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange`.
pub const PIXEL_420F: u32 = u32::from_be_bytes(*b"420f");

/// How long ScreenCaptureKit may take to answer at start and stop.
const SCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs an FFI callback body. A panic must not unwind into the caller's
/// frames (ADR 0003): it is caught and returned as an error.
pub fn guard<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| Error::Backend(format!("panic in {what}")))
}

/// A retained `CVPixelBuffer`: the native frame handle on macOS.
pub struct PixelBuffer(CFRetained<CVPixelBuffer>);

// SAFETY: CoreVideo buffers are reference counted with atomic retains and
// may be passed between threads; nothing here mutates the pixels.
unsafe impl Send for PixelBuffer {}
// SAFETY: as above; shared access is read-only.
unsafe impl Sync for PixelBuffer {}

impl PixelBuffer {
    /// Retains `ptr`, a `CVPixelBufferRef` the caller only borrows.
    ///
    /// # Safety
    /// `ptr` is null or a valid `CVPixelBufferRef`.
    pub unsafe fn retain(ptr: *mut c_void) -> Option<Self> {
        let ptr = NonNull::new(ptr.cast::<CVPixelBuffer>())?;
        // SAFETY: valid per the caller.
        Some(PixelBuffer(unsafe { CFRetained::retain(ptr) }))
    }

    /// Takes over the caller's retain on `ptr`.
    ///
    /// # Safety
    /// `ptr` is null or a valid `CVPixelBufferRef` the caller owns.
    pub unsafe fn from_owned(ptr: *mut c_void) -> Option<Self> {
        let ptr = NonNull::new(ptr.cast::<CVPixelBuffer>())?;
        // SAFETY: valid and owned per the caller.
        Some(PixelBuffer(unsafe { CFRetained::from_raw(ptr) }))
    }

    /// A blank IOSurface-backed `420f` buffer filled with one grey level,
    /// e.g. for codec tests.
    pub fn grey(width: u32, height: u32, luma: u8) -> Result<Self, Error> {
        Self::from_luma(width, height, &vec![luma; width as usize * height as usize])
    }

    /// An IOSurface-backed `420f` buffer whose picture is `luma`
    /// (`width * height` bytes, rows packed) with neutral chroma: a grey
    /// scale image, e.g. a generated page for the bench.
    pub fn from_luma(width: u32, height: u32, luma: &[u8]) -> Result<Self, Error> {
        let (w, h) = (width as usize, height as usize);
        if luma.len() != w * h {
            return Err(Error::Backend(format!(
                "{} luma bytes for a {width}x{height} picture",
                luma.len()
            )));
        }
        let attrs = cf::surface_attributes();
        let mut out = std::ptr::null_mut();
        // SAFETY: `attrs` is a valid dictionary; `out` receives a +1 buffer.
        let status = unsafe {
            cf::CVPixelBufferCreate(cf::kCFAllocatorDefault, w, h, PIXEL_420F, attrs, &mut out)
        };
        cf::release(&[attrs]);
        // SAFETY: on success `out` is a buffer we own.
        let pb = unsafe { Self::from_owned(out) }
            .filter(|_| status == 0)
            .ok_or_else(|| Error::Backend(format!("CVPixelBufferCreate failed: {status}")))?;
        pb.with_rows(|plane, row, bytes| {
            for (y, dst) in bytes.chunks_exact_mut(row).enumerate() {
                if plane == 0 {
                    dst[..w].copy_from_slice(&luma[y * w..(y + 1) * w]);
                } else {
                    dst.fill(128);
                }
            }
        })?;
        Ok(pb)
    }

    /// The luma plane as `width * height` packed bytes.
    pub fn luma(&self) -> Result<Vec<u8>, Error> {
        let (w, h) = self.size();
        let mut out = Vec::with_capacity(w as usize * h as usize);
        self.with_rows(|plane, row, plane_bytes| {
            if plane == 0 {
                for line in plane_bytes.chunks_exact(row).take(h as usize) {
                    out.extend_from_slice(&line[..w as usize]);
                }
            }
        })?;
        Ok(out)
    }

    /// Mean of the luma plane, for tests.
    pub fn mean_luma(&self) -> Result<u8, Error> {
        self.with_planes(|planes| {
            let y = &planes[0];
            (y.iter().map(|&v| u64::from(v)).sum::<u64>() / y.len().max(1) as u64) as u8
        })
    }

    /// Runs `f` over the locked luma and chroma planes.
    fn with_planes<T>(&self, f: impl FnOnce(Vec<&mut [u8]>) -> T) -> Result<T, Error> {
        self.with_planes_stride(|planes| f(planes.into_iter().map(|(_, bytes)| bytes).collect()))
    }

    /// Runs `f` over each locked plane: its index, its row length in bytes
    /// (stride) and its bytes.
    fn with_rows(&self, mut f: impl FnMut(usize, usize, &mut [u8])) -> Result<(), Error> {
        self.with_planes_stride(|planes| {
            for (i, (stride, bytes)) in planes.into_iter().enumerate() {
                f(i, stride, bytes);
            }
        })
    }

    fn with_planes_stride<T>(
        &self,
        f: impl FnOnce(Vec<(usize, &mut [u8])>) -> T,
    ) -> Result<T, Error> {
        let pb = self.as_ptr();
        // SAFETY: `pb` is valid; it is locked for the duration of `f`.
        unsafe {
            if cf::CVPixelBufferLockBaseAddress(pb, 0) != 0 {
                return Err(Error::Backend("could not lock pixel buffer".into()));
            }
            let planes = (0..2)
                .map(|i| {
                    let base = cf::CVPixelBufferGetBaseAddressOfPlane(pb, i);
                    let stride = cf::CVPixelBufferGetBytesPerRowOfPlane(pb, i);
                    let len = stride * cf::CVPixelBufferGetHeightOfPlane(pb, i);
                    (stride, std::slice::from_raw_parts_mut(base, len))
                })
                .collect();
            let out = f(planes);
            cf::CVPixelBufferUnlockBaseAddress(pb, 0);
            Ok(out)
        }
    }

    /// The `CVPixelBufferRef`, borrowed.
    pub fn as_ptr(&self) -> *mut c_void {
        CFRetained::as_ptr(&self.0).as_ptr().cast()
    }

    /// The handle GPUI's `surface()` takes.
    pub fn retained(&self) -> CFRetained<CVPixelBuffer> {
        self.0.clone()
    }

    pub fn size(&self) -> (u32, u32) {
        // SAFETY: a valid buffer.
        unsafe {
            (
                cf::CVPixelBufferGetWidth(self.as_ptr()) as u32,
                cf::CVPixelBufferGetHeight(self.as_ptr()) as u32,
            )
        }
    }

    pub fn pixel_format(&self) -> u32 {
        // SAFETY: a valid buffer.
        unsafe { cf::CVPixelBufferGetPixelFormatType(self.as_ptr()) }
    }

    /// Backed by an IOSurface, so it can be drawn and encoded zero-copy.
    pub fn is_io_surface(&self) -> bool {
        // SAFETY: a valid buffer.
        unsafe { !cf::CVPixelBufferGetIOSurface(self.as_ptr()).is_null() }
    }
}

impl Clone for PixelBuffer {
    fn clone(&self) -> Self {
        PixelBuffer(self.0.clone())
    }
}

/// Same buffer, not same pixels.
impl PartialEq for PixelBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.as_ptr() == other.as_ptr()
    }
}

impl Eq for PixelBuffer {}

impl fmt::Debug for PixelBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (w, h) = self.size();
        write!(f, "PixelBuffer({w}x{h} @ {:p})", self.as_ptr())
    }
}

/// One captured or decoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub buffer: PixelBuffer,
    /// Counts captured frames; 0 on decoded ones.
    pub frame_id: u64,
    /// Capture time on the Sharer's pipeline clock; decoders leave 0 and the
    /// Viewer stamps it from the frame header.
    pub capture_ts_us: u64,
}

impl From<Frame> for GpuFrame {
    fn from(frame: Frame) -> Self {
        GpuFrame::Native(frame)
    }
}

#[derive(Default)]
struct Latest {
    frame: Option<(PixelBuffer, Instant)>,
    error: Option<String>,
    /// The stream stopped because Screen Recording access was taken away.
    revoked: bool,
}

/// `SCStreamErrorUserDeclined`: the stream stopped because the user took
/// away Screen Recording access (TCC) while it ran.
const SC_STREAM_ERROR_USER_DECLINED: isize = -3801;

type Shared = Arc<Mutex<Latest>>;

fn lock(shared: &Shared) -> MutexGuard<'_, Latest> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

struct Ivars {
    latest: Shared,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, ty: SCStreamOutputType) {
            let latest = &self.ivars().latest;
            let result = guard("capture callback", || {
                if ty != SCStreamOutputType::Screen {
                    return;
                }
                // SAFETY: a valid sample buffer; the image is borrowed and
                // retained below. Idle frames carry none.
                let image = unsafe {
                    cf::CMSampleBufferGetImageBuffer((sample as *const CMSampleBuffer).cast())
                };
                // SAFETY: null or a valid CVPixelBufferRef.
                if let Some(pb) = unsafe { PixelBuffer::retain(image) } {
                    lock(latest).frame = Some((pb, Instant::now()));
                }
            });
            if let Err(e) = result {
                lock(latest).error = Some(e.to_string());
            }
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let latest = &self.ivars().latest;
            let message = guard("capture stop callback", || {
                error.localizedDescription().to_string()
            })
            .unwrap_or_else(|e| e.to_string());
            let revoked = error.code() == SC_STREAM_ERROR_USER_DECLINED;
            let mut latest = lock(latest);
            latest.error = Some(message);
            latest.revoked |= revoked;
        }
    }
);

impl Output {
    fn new(latest: Shared) -> Retained<Self> {
        let this = Output::alloc().set_ivars(Ivars { latest });
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// A running ScreenCaptureKit capture of the main Display.
pub struct ScreenCapture {
    stream: Retained<SCStream>,
    config: Retained<SCStreamConfiguration>,
    source: Option<Source>,
    /// When the Source was last looked up, and what was found.
    probed: Option<(Instant, SourceStatus, (u32, u32))>,
    _output: Retained<Output>,
    latest: Shared,
    size: (u32, u32),
    next_id: u64,
}

// SAFETY: SCStream is thread safe; the output object is only touched by
// ScreenCaptureKit and through the mutex.
unsafe impl Send for ScreenCapture {}

impl ScreenCapture {
    /// Whether this process may record the screen, without prompting.
    pub fn has_permission() -> bool {
        objc2_core_graphics::CGPreflightScreenCaptureAccess()
    }

    /// Why capture cannot run now, if it cannot: no permission, or no
    /// Display to capture (e.g. while the screen is locked).
    pub fn probe() -> Result<(), Error> {
        if !Self::has_permission() {
            return Err(Error::Backend("no Screen Recording permission".into()));
        }
        // SAFETY: a plain property read.
        if unsafe { shareable_content()?.displays() }.count() == 0 {
            return Err(Error::Backend("no Display to capture".into()));
        }
        Ok(())
    }

    /// The main Display's size in pixels.
    pub fn main_display_size() -> Result<(u32, u32), Error> {
        let id = objc2_core_graphics::CGMainDisplayID();
        let mode = objc2_core_graphics::CGDisplayCopyDisplayMode(id)
            .ok_or_else(|| Error::Backend("no main display mode".into()))?;
        Ok((
            objc2_core_graphics::CGDisplayMode::pixel_width(Some(&mode)) as u32,
            objc2_core_graphics::CGDisplayMode::pixel_height(Some(&mode)) as u32,
        ))
    }

    /// Starts capturing the main Display scaled to `width` x `height` at
    /// up to `fps`, leaving out every window of this app.
    pub fn start(width: u32, height: u32, fps: u32) -> Result<Self, Error> {
        Self::start_with(width, height, fps, true)
    }

    /// Like [`start`](Self::start), drawing the mouse cursor only if
    /// `cursor`.
    pub fn start_with(width: u32, height: u32, fps: u32, cursor: bool) -> Result<Self, Error> {
        Self::start_source(None, width, height, fps, cursor)
    }

    /// Captures `source` (the main Display for `None`) scaled to `width` x
    /// `height` at up to `fps`. A Source the system picker chose is
    /// captured through the picker's own filter.
    pub fn start_source(
        source: Option<&Source>,
        width: u32,
        height: u32,
        fps: u32,
        cursor: bool,
    ) -> Result<Self, Error> {
        let latest = Shared::default();
        let output = Output::new(latest.clone());
        // SAFETY: plain ScreenCaptureKit calls on objects we hold.
        let (stream, config) = unsafe {
            let filter = filter_for(source)?;
            let cfg = SCStreamConfiguration::new();
            cfg.setWidth(width as usize);
            cfg.setHeight(height as usize);
            cfg.setScalesToFit(true);
            cfg.setPixelFormat(PIXEL_420F);
            cfg.setColorMatrix(objc2_core_graphics::kCGDisplayStreamYCbCrMatrix_ITU_R_601_4);
            // 0.95/fps: at exactly 1/fps delivery falls short of fps
            // (57 of 60, measured on a 120 Hz Display).
            cfg.setMinimumFrameInterval(CMTime {
                value: 95,
                timescale: fps.max(1) as i32 * 100,
                flags: CMTimeFlags(1),
                epoch: 0,
            });
            // Apple asks for surfaces back within minimumFrameInterval x
            // (queueDepth - 1). The Share keeps its last frame for repeats,
            // which holds one surface for as long as the screen is still:
            // one more than the 4 the pipeline needs.
            cfg.setQueueDepth(5);
            cfg.setShowsCursor(cursor);
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &cfg,
                Some(ProtocolObject::from_ref(&*output)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    None,
                )
                .map_err(|e| Error::Backend(e.localizedDescription().to_string()))?;
            (stream, cfg)
        };
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |err: *mut NSError| {
            // SAFETY: null or a valid NSError for the call.
            let _ = tx.send(unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string()));
        });
        // SAFETY: the block outlives the call; SCK copies it.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&done)) };
        match rx.recv_timeout(SCK_TIMEOUT) {
            Ok(None) => {}
            Ok(Some(e)) => return Err(Error::Backend(format!("capture did not start: {e}"))),
            Err(_) => return Err(Error::Backend("capture did not start in time".into())),
        }
        Ok(ScreenCapture {
            stream,
            config,
            source: source.cloned(),
            probed: None,
            _output: output,
            latest,
            size: (width, height),
            next_id: 0,
        })
    }
}

/// How often the Source is looked up for closing, minimising and resizing.
const SOURCE_PROBE: Duration = Duration::from_millis(250);

impl ScreenCapture {
    /// What the system says of the Source now, at most once per
    /// [`SOURCE_PROBE`] unless `force`. `None` while it cannot tell (no
    /// Screen Recording access of our own, e.g. a picker's grant).
    fn look(&mut self, force: bool) -> Option<(SourceStatus, (u32, u32))> {
        if let Some((at, status, size)) = self.probed
            && !force
            && at.elapsed() < SOURCE_PROBE
        {
            return Some((status, size));
        }
        let found = filters::probe_source(self.source.as_ref()).ok()?;
        self.probed = Some((Instant::now(), found.0, found.1));
        Some(found)
    }
}

impl Capture for ScreenCapture {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    /// A stream that stopped because its window or Display went away is a
    /// closed Source, not a failure.
    fn status(&mut self) -> SourceStatus {
        let stopped = lock(&self.latest).error.is_some();
        match self.look(stopped) {
            Some((SourceStatus::Closed, _)) => {
                lock(&self.latest).error = None;
                SourceStatus::Closed
            }
            Some((status, _)) => status,
            None => SourceStatus::Live,
        }
    }

    fn native_size(&mut self) -> (u32, u32) {
        match self.look(false) {
            Some((SourceStatus::Live, size)) if size.0 > 0 && size.1 > 0 => size,
            _ => self.size,
        }
    }

    fn resize(&mut self, size: (u32, u32)) -> Result<(), Error> {
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |err: *mut NSError| {
            // SAFETY: null or a valid NSError for the call.
            let _ = tx.send(unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string()));
        });
        // SAFETY: plain calls on objects we hold; SCK copies the block.
        unsafe {
            self.config.setWidth(size.0 as usize);
            self.config.setHeight(size.1 as usize);
            self.stream
                .updateConfiguration_completionHandler(&self.config, Some(&done));
        }
        match rx.recv_timeout(SCK_TIMEOUT) {
            Ok(None) => {
                self.size = size;
                Ok(())
            }
            Ok(Some(e)) => Err(Error::Backend(format!("capture did not resize: {e}"))),
            Err(_) => Err(Error::Backend("capture did not resize in time".into())),
        }
    }

    fn poll(&mut self, now: Duration) -> Result<Option<GpuFrame>, Error> {
        let mut latest = lock(&self.latest);
        if let Some(e) = latest.error.take() {
            if latest.revoked {
                return Err(Error::Revoked(e));
            }
            return Err(Error::Backend(e));
        }
        let Some((buffer, at)) = latest.frame.take() else {
            return Ok(None);
        };
        let frame_id = self.next_id;
        self.next_id += 1;
        Ok(Some(GpuFrame::Native(Frame {
            buffer,
            frame_id,
            capture_ts_us: now.saturating_sub(at.elapsed()).as_micros() as u64,
        })))
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel();
        let done = RcBlock::new(move |_: *mut NSError| {
            let _ = tx.send(());
        });
        // SAFETY: the block outlives the call; SCK copies it.
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&done)) };
        let _ = rx.recv_timeout(SCK_TIMEOUT);
    }
}

fn shareable_content() -> Result<Retained<SCShareableContent>, Error> {
    shareable_content_of(true)
}

/// Displays and windows, the ones on screen only if `on_screen_only`.
fn shareable_content_of(on_screen_only: bool) -> Result<Retained<SCShareableContent>, Error> {
    let (tx, rx) = mpsc::channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        // SAFETY: each is null or valid for the call.
        let result = match unsafe { content.as_ref() } {
            Some(c) => Ok(c.retain()),
            None => Err(unsafe { err.as_ref() }
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_default()),
        };
        let _ = tx.send(result);
    });
    // SAFETY: the block outlives the call; SCK copies it.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false,
            on_screen_only,
            &handler,
        );
    }
    rx.recv_timeout(SCK_TIMEOUT)
        .map_err(|_| Error::Backend("no answer from ScreenCaptureKit".into()))?
        .map_err(|e| Error::Backend(format!("screen recording not allowed: {e}")))
}

/// This process and every other instance of this app, by name, so a Share
/// never shows a Rudá window.
fn own_apps(content: &SCShareableContent) -> Vec<Retained<SCRunningApplication>> {
    let me = std::process::id() as i32;
    // SAFETY: plain property reads.
    unsafe {
        let apps = content.applications();
        let name = apps
            .iter()
            .find(|a| a.processID() == me)
            .map(|a| a.applicationName().to_string());
        apps.iter()
            .filter(|a| {
                a.processID() == me
                    || name
                        .as_deref()
                        .is_some_and(|n| !n.is_empty() && a.applicationName().to_string() == n)
            })
            .collect()
    }
}
