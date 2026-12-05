//! PROTOTYPE: ScreenCaptureKit display capture to 420f, adapted from Zed's gpui_macos/screen_capture.rs.
//! Excludes other `latency-loop` processes (the loopback Viewer) so the capture has no mirror tunnel.

use block2::RcBlock;
use objc2::Message;
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, ProtocolObject},
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCRunningApplication, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamOutput, SCStreamOutputType, SCWindow,
};
use std::ffi::c_void;
use std::sync::mpsc;

pub type FrameCb = Box<dyn Fn(*mut c_void) + Send>;

struct Ivars {
    cb: FrameCb,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _s: &SCStream, sb: &CMSampleBuffer, ty: SCStreamOutputType) {
            if ty != SCStreamOutputType::Screen {
                return;
            }
            let img = unsafe { crate::ffi::CMSampleBufferGetImageBuffer(sb as *const _ as *const c_void) };
            if !img.is_null() {
                (self.ivars().cb)(img);
            }
        }
    }
);

/// Returns (display pixel width, pixel height) of the main display, and starts capturing
/// it scaled to `out_w x out_h` at up to `fps`. Stream objects are leaked (prototype).
pub fn start(out_w: u32, out_h: u32, fps: u32, cb: FrameCb) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        let r = if let Some(c) = unsafe { content.as_ref() } {
            Ok(c.retain())
        } else {
            Err(unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default())
        };
        let _ = tx.send(r);
    });
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, true, &handler);
    }
    let content = rx.recv()?.map_err(|e| anyhow::anyhow!("shareable content: {e} (grant Screen Recording to your terminal)"))?;

    unsafe {
        let displays = content.displays();
        let display = displays.firstObject().ok_or_else(|| anyhow::anyhow!("no display"))?;
        let me = std::process::id() as i32;
        let apps: Vec<Retained<SCRunningApplication>> = content
            .applications()
            .into_iter()
            .filter(|a| a.processID() != me && a.applicationName().to_string().contains("latency-loop"))
            .collect();
        println!("capture: display {}x{} pt, excluding {} other latency-loop process(es)", display.width(), display.height(), apps.len());
        let apps = NSArray::from_retained_slice(&apps);
        let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &apps,
            &NSArray::<SCWindow>::new(),
        );
        let cfg = SCStreamConfiguration::new();
        cfg.setWidth(out_w as usize);
        cfg.setHeight(out_h as usize);
        cfg.setScalesToFit(true);
        cfg.setPixelFormat(crate::ffi::PIXEL_420F);
        cfg.setMinimumFrameInterval(CMTime { value: 1, timescale: fps as i32, flags: objc2_core_media::CMTimeFlags(1), epoch: 0 });
        cfg.setQueueDepth(4);
        cfg.setShowsCursor(true);

        let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &cfg, None);
        let out: Retained<Output> = {
            let this = Output::alloc().set_ivars(Ivars { cb });
            msg_send![super(this), init]
        };
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*out), SCStreamOutputType::Screen, None)
            .map_err(|e| anyhow::anyhow!("addStreamOutput: {}", e.localizedDescription()))?;
        let (tx, rx) = mpsc::channel();
        let h = RcBlock::new(move |err: *mut NSError| {
            let _ = tx.send(err.as_ref().map(|e| e.localizedDescription().to_string()));
        });
        stream.startCaptureWithCompletionHandler(Some(&h));
        if let Some(e) = rx.recv()? {
            anyhow::bail!("startCapture: {e}");
        }
        std::mem::forget(stream);
        std::mem::forget(out);
    }
    Ok(())
}

/// Main display size in pixels (for choosing an aspect-correct capture size).
pub fn main_display_px() -> (u32, u32) {
    unsafe {
        let id = objc2_core_graphics::CGMainDisplayID();
        let m = objc2_core_graphics::CGDisplayCopyDisplayMode(id);
        (
            objc2_core_graphics::CGDisplayMode::pixel_width(m.as_deref()) as u32,
            objc2_core_graphics::CGDisplayMode::pixel_height(m.as_deref()) as u32,
        )
    }
}
