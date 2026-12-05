//! PROTOTYPE: VideoToolbox HW encode (low-latency RC, two temporal layers) and decode to 420f.

use crate::common::*;
use crate::ffi::*;
use std::ffi::c_void;
use std::ptr;

pub struct Encoded {
    pub id: u64,
    pub key: bool,
    pub droppable: bool,
    pub params: Vec<Vec<u8>>,
    pub au: Vec<u8>,
    pub capture_us: u64,
    pub encoded_us: u64,
    pub bar: BarLayout,
    pub draw_to_capture_ms: f32,
}

/// Passed through VT as the per-frame refcon.
pub struct FrameMeta {
    pub id: u64,
    pub capture_us: u64,
    pub bar: BarLayout,
    pub draw_to_capture_ms: f32,
}

pub struct Encoder {
    session: *mut c_void,
    sink: *mut c_void,
    hevc: bool,
    frames: std::sync::atomic::AtomicU64,
}
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

struct Sink {
    f: Box<dyn Fn(Encoded) + Send>,
    hevc: bool,
}

extern "C" fn on_encoded(refcon: *mut c_void, src: *mut c_void, status: OSStatus, _flags: u32, sbuf: *mut c_void) {
    let meta = unsafe { Box::from_raw(src as *mut FrameMeta) };
    if status != 0 || sbuf.is_null() {
        eprintln!("encode error {status}");
        return;
    }
    let sink = unsafe { &*(refcon as *const Sink) };
    unsafe {
        let mut key = true;
        let mut droppable = false;
        let atts = CMSampleBufferGetSampleAttachmentsArray(sbuf, 0);
        if !atts.is_null() && CFArrayGetCount(atts) > 0 {
            let d = CFArrayGetValueAtIndex(atts, 0);
            let ns = CFDictionaryGetValue(d, kCMSampleAttachmentKey_NotSync);
            key = ns.is_null() || ns == kCFBooleanFalse;
            let dep = CFDictionaryGetValue(d, kCMSampleAttachmentKey_IsDependedOnByOthers);
            droppable = dep == kCFBooleanFalse;
        }
        let bb = CMSampleBufferGetDataBuffer(sbuf);
        let len = CMBlockBufferGetDataLength(bb);
        let mut au = vec![0u8; len];
        CMBlockBufferCopyDataBytes(bb, 0, len, au.as_mut_ptr() as _);
        let mut params = Vec::new();
        if key {
            let fd = CMSampleBufferGetFormatDescription(sbuf);
            let mut count = 0usize;
            let mut i = 0;
            loop {
                let (mut p, mut sz, mut nal) = (ptr::null(), 0usize, 0i32);
                let st = if sink.hevc {
                    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(fd, i, &mut p, &mut sz, &mut count, &mut nal)
                } else {
                    CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, i, &mut p, &mut sz, &mut count, &mut nal)
                };
                if st != 0 {
                    break;
                }
                params.push(std::slice::from_raw_parts(p, sz).to_vec());
                i += 1;
                if i >= count {
                    break;
                }
            }
        }
        (sink.f)(Encoded {
            id: meta.id,
            key,
            droppable,
            params,
            au,
            capture_us: meta.capture_us,
            encoded_us: now_us(),
            bar: meta.bar,
            draw_to_capture_ms: meta.draw_to_capture_ms,
        });
    }
}

fn set(s: *mut c_void, key: CFStringRef, v: CFTypeRef) {
    let st = unsafe { VTSessionSetProperty(s, key, v) };
    let name = cfstr(key);
    if st == 0 {
        println!("  [enc] {name}: ok");
    } else {
        println!("  [enc] {name}: REJECTED ({st})");
    }
}

impl Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bps: u32, hevc: bool, f: Box<dyn Fn(Encoded) + Send>) -> anyhow::Result<Self> {
        unsafe {
            // LL=0 env: compare against the normal (non low-latency) HW encoder
            let ll = std::env::var("LL").map(|v| v != "0").unwrap_or(true);
            println!("  [enc] low-latency rate control: {ll}");
            let spec = dict(&[
                (kVTVideoEncoderSpecification_EnableLowLatencyRateControl as _, if ll { yes() } else { no() }),
                (kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder as _, yes()),
            ]);
            let sink = Box::into_raw(Box::new(Sink { f, hevc }));
            let mut s = ptr::null_mut();
            let st = VTCompressionSessionCreate(
                kCFAllocatorDefault,
                width as i32,
                height as i32,
                if hevc { CODEC_HEVC } else { CODEC_H264 },
                spec,
                ptr::null(),
                kCFAllocatorDefault,
                on_encoded,
                sink as _,
                &mut s,
            );
            anyhow::ensure!(st == 0, "VTCompressionSessionCreate {} low-latency failed: {st}", if hevc { "HEVC" } else { "H.264" });
            println!("encoder {}x{} @{fps} {} kbps {}", width, height, bps / 1000, if hevc { "HEVC" } else { "H.264" });
            set(s, kVTCompressionPropertyKey_RealTime, yes());
            set(
                s,
                kVTCompressionPropertyKey_ProfileLevel,
                if hevc { kVTProfileLevel_HEVC_Main_AutoLevel } else { kVTProfileLevel_H264_ConstrainedHigh_AutoLevel },
            );
            set(s, kVTCompressionPropertyKey_AverageBitRate, num_i32(bps as i32));
            set(s, kVTCompressionPropertyKey_ExpectedFrameRate, num_i32(fps as i32));
            set(s, kVTCompressionPropertyKey_MaxKeyFrameInterval, num_i32(i32::MAX));
            set(s, kVTCompressionPropertyKey_AllowFrameReordering, no());
            set(s, kVTCompressionPropertyKey_BaseLayerFrameRateFraction, num_f64(0.5));
            set(s, kVTCompressionPropertyKey_BaseLayerBitRateFraction, num_f64(0.6));
            // LTR is only probed here, not driven (needs frame-ack plumbing).
            let mut sup: CFDictionaryRef = ptr::null();
            VTSessionCopySupportedPropertyDictionary(s, &mut sup);
            if !sup.is_null() {
                let has = |k: CFStringRef| !CFDictionaryGetValue(sup, k).is_null();
                println!("  [enc] supports EnableLTR: {}", has(kVTCompressionPropertyKey_EnableLTR));
            }
            let mut hw: CFTypeRef = ptr::null();
            VTSessionCopyProperty(s, kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, kCFAllocatorDefault, &mut hw);
            println!("  [enc] hardware: {}", hw == kCFBooleanTrue);
            VTCompressionSessionPrepareToEncodeFrames(s);
            Ok(Encoder { session: s, sink: sink as _, hevc, frames: Default::default() })
        }
    }

    pub fn encode(&self, pb: *mut c_void, meta: FrameMeta, force_key: bool, fps: u32) {
        let pts = CMTime::new(meta.capture_us as i64, 1_000_000);
        let dur = CMTime::new(1, fps as i32);
        let props = if force_key { dict(&[(unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame } as _, yes())]) } else { ptr::null() };
        let src = Box::into_raw(Box::new(meta));
        let st = unsafe { VTCompressionSessionEncodeFrame(self.session, pb, pts, dur, props, src as _, ptr::null_mut()) };
        if st != 0 {
            eprintln!("EncodeFrame {st}");
            drop(unsafe { Box::from_raw(src) });
        }
        if !props.is_null() {
            unsafe { CFRelease(props) };
        }
        let _ = (self.hevc, self.sink);
        if self.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 60 {
            let mut hw: CFTypeRef = ptr::null();
            unsafe { VTSessionCopyProperty(self.session, kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, kCFAllocatorDefault, &mut hw) };
            println!("  [enc] hardware after 60 frames: {}", hw == unsafe { kCFBooleanTrue });
        }
    }
}

// ---------------- decode ----------------

pub struct Decoded {
    pub pb: *mut c_void, // retained
}
unsafe impl Send for Decoded {}

pub struct Decoder {
    session: *mut c_void,
    fd: *const c_void,
    params: Vec<Vec<u8>>,
    last: Box<Option<*mut c_void>>,
    pub hw: bool,
}
unsafe impl Send for Decoder {}

extern "C" fn on_decoded(refcon: *mut c_void, _src: *mut c_void, status: OSStatus, _f: u32, img: *mut c_void, _pts: CMTime, _d: CMTime) {
    let slot = unsafe { &mut *(refcon as *mut Option<*mut c_void>) };
    if status != 0 || img.is_null() {
        eprintln!("decode error {status}");
        return;
    }
    unsafe { CFRetain(img) };
    *slot = Some(img);
}

impl Decoder {
    pub fn new() -> Self {
        Decoder { session: ptr::null_mut(), fd: ptr::null(), params: vec![], last: Box::new(None), hw: false }
    }

    fn reset(&mut self, params: &[Vec<u8>], hevc: bool) -> anyhow::Result<()> {
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session as _);
                self.session = ptr::null_mut();
            }
            let ptrs: Vec<_> = params.iter().map(|p| p.as_ptr()).collect();
            let sizes: Vec<_> = params.iter().map(|p| p.len()).collect();
            let mut fd = ptr::null();
            let st = if hevc {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(kCFAllocatorDefault, params.len(), ptrs.as_ptr(), sizes.as_ptr(), 4, ptr::null(), &mut fd)
            } else {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(kCFAllocatorDefault, params.len(), ptrs.as_ptr(), sizes.as_ptr(), 4, &mut fd)
            };
            anyhow::ensure!(st == 0, "format description {st}");
            let empty = dict(&[]);
            let attrs = dict(&[
                (kCVPixelBufferPixelFormatTypeKey as _, num_i32(PIXEL_420F as i32)),
                (kCVPixelBufferIOSurfacePropertiesKey as _, empty),
                (kCVPixelBufferMetalCompatibilityKey as _, yes()),
            ]);
            let spec = dict(&[(kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder as _, yes())]);
            let rec = VTDecompressionOutputCallbackRecord { callback: on_decoded, refcon: &mut *self.last as *mut _ as _ };
            let mut s = ptr::null_mut();
            let st = VTDecompressionSessionCreate(kCFAllocatorDefault, fd, spec, attrs, &rec, &mut s);
            anyhow::ensure!(st == 0, "VTDecompressionSessionCreate {st}");
            VTSessionSetProperty(s, kVTDecompressionPropertyKey_RealTime, yes());
            let mut hw: CFTypeRef = ptr::null();
            VTSessionCopyProperty(s, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, kCFAllocatorDefault, &mut hw);
            self.hw = hw == kCFBooleanTrue;
            println!("decoder ready ({}, hw={})", if hevc { "HEVC" } else { "H.264" }, self.hw);
            self.session = s;
            self.fd = fd;
            self.params = params.to_vec();
            Ok(())
        }
    }

    /// Synchronous decode. Returns a retained 420f CVPixelBuffer.
    pub fn decode(&mut self, params: &[Vec<u8>], au: &[u8], hevc: bool) -> anyhow::Result<Option<Decoded>> {
        if !params.is_empty() && params != self.params.as_slice() {
            self.reset(params, hevc)?;
        }
        if self.session.is_null() {
            return Ok(None);
        }
        unsafe {
            let mut bb = ptr::null_mut();
            let st = CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, ptr::null_mut(), au.len(), kCFAllocatorDefault, ptr::null(), 0, au.len(), 1, &mut bb);
            anyhow::ensure!(st == 0, "block buffer {st}");
            CMBlockBufferReplaceDataBytes(au.as_ptr() as _, bb, 0, au.len());
            let mut sb = ptr::null_mut();
            let size = au.len();
            let st = CMSampleBufferCreateReady(kCFAllocatorDefault, bb, self.fd, 1, 0, ptr::null(), 1, &size, &mut sb);
            anyhow::ensure!(st == 0, "sample buffer {st}");
            *self.last = None;
            let st = VTDecompressionSessionDecodeFrame(self.session, sb, 0, ptr::null_mut(), ptr::null_mut());
            CFRelease(sb as _);
            CFRelease(bb as _);
            anyhow::ensure!(st == 0, "DecodeFrame {st}");
            Ok(self.last.take().map(|pb| Decoded { pb }))
        }
    }
}
