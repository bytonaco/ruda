//! VideoToolbox hardware H.264: low-latency rate control, infinite GOP and
//! two temporal layers on the encoder; NV12 full-range IOSurface output on
//! the decoder. Both run synchronously on the calling thread: the encoder
//! waits for its own callback, the decoder decodes in-line.
#![allow(non_upper_case_globals, non_snake_case)]

use crate::avcc::{ParameterSets, keyframe_payload, split_payload};
use crate::settings::{Recorder, announce};
use crate::{Decoder, EncodeConfig, EncodedFrame, Encoder, Error, GpuFrame, Kind, hevc};
use ruda_capture::macos::cf::{self, CFDictionaryRef, CFStringRef, CFTypeRef, OSStatus};
use ruda_capture::macos::{Frame, PixelBuffer, guard};
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

const CODEC_H264: u32 = u32::from_be_bytes(*b"avc1");
const CODEC_HEVC: u32 = u32::from_be_bytes(*b"hvc1");

fn codec_type(kind: Kind) -> u32 {
    match kind {
        Kind::H264 => CODEC_H264,
        Kind::Hevc => CODEC_HEVC,
    }
}
/// `kVTCouldNotFindVideoEncoderErr` / `kVTCouldNotFindVideoDecoderErr`.
const NO_CODEC: [OSStatus; 2] = [-12908, -12906];
/// `kVTEncodeInfo_FrameDropped`.
const FRAME_DROPPED: u32 = 1 << 1;
/// Longest an encode may take before the Share counts it as failed.
const ENCODE_TIMEOUT: Duration = Duration::from_secs(1);

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

impl CMTime {
    fn new(value: i64, timescale: i32) -> Self {
        CMTime {
            value,
            timescale,
            flags: 1,
            epoch: 0,
        }
    }
}

type CompressionCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void);
type DecompressionCallback =
    extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void, CMTime, CMTime);

#[repr(C)]
struct DecompressionCallbackRecord {
    callback: DecompressionCallback,
    refcon: *mut c_void,
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMSampleAttachmentKey_NotSync: CFStringRef;
    static kCMSampleAttachmentKey_IsDependedOnByOthers: CFStringRef;
    fn CMSampleBufferGetDataBuffer(sbuf: *const c_void) -> *mut c_void;
    fn CMSampleBufferGetFormatDescription(sbuf: *const c_void) -> *const c_void;
    fn CMSampleBufferGetSampleAttachmentsArray(sbuf: *const c_void, create: u8) -> CFTypeRef;
    fn CMBlockBufferGetDataLength(bb: *const c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(
        bb: *const c_void,
        off: usize,
        len: usize,
        dst: *mut c_void,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        alloc: CFTypeRef,
        mem: *mut c_void,
        block_len: usize,
        block_alloc: CFTypeRef,
        custom: *const c_void,
        off: usize,
        data_len: usize,
        flags: u32,
        out: *mut *mut c_void,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(
        src: *const c_void,
        bb: *mut c_void,
        off: usize,
        len: usize,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        alloc: CFTypeRef,
        data: *mut c_void,
        fd: *const c_void,
        num_samples: isize,
        num_timing: isize,
        timing: *const c_void,
        num_sizes: isize,
        sizes: *const usize,
        out: *mut *mut c_void,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        fd: *const c_void,
        i: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_len: *mut i32,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
        fd: *const c_void,
        i: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_len: *mut i32,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        alloc: CFTypeRef,
        count: usize,
        ptrs: *const *const u8,
        sizes: *const usize,
        nal_len: i32,
        extensions: CFDictionaryRef,
        out: *mut *const c_void,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        alloc: CFTypeRef,
        count: usize,
        ptrs: *const *const u8,
        sizes: *const usize,
        nal_len: i32,
        out: *mut *const c_void,
    ) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFNumberGetValue(n: CFTypeRef, ty: isize, out: *mut c_void) -> u8;
}

/// `kCFNumberSInt64Type`.
const CF_SINT64: isize = 4;

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFStringRef;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kVTVideoEncoderSpecification_EnableLowLatencyRateControl: CFStringRef;
    static kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: CFStringRef;
    static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    static kVTCompressionPropertyKey_RealTime: CFStringRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    static kVTCompressionPropertyKey_BaseLayerFrameRateFraction: CFStringRef;
    static kVTCompressionPropertyKey_BaseLayerBitRateFraction: CFStringRef;
    static kVTCompressionPropertyKey_YCbCrMatrix: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    static kVTCompressionPropertyKey_EnableLTR: CFStringRef;
    static kVTCompressionPropertyKey_MaxAllowedFrameQP: CFStringRef;
    static kVTEncodeFrameOptionKey_AcknowledgedLTRTokens: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceLTRRefresh: CFStringRef;
    static kVTSampleAttachmentKey_RequireLTRAcknowledgementToken: CFStringRef;
    static kVTProfileLevel_H264_ConstrainedHigh_AutoLevel: CFStringRef;
    static kVTProfileLevel_HEVC_Main_AutoLevel: CFStringRef;
    static kVTDecompressionPropertyKey_RealTime: CFStringRef;

    fn VTCompressionSessionCreate(
        alloc: CFTypeRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_spec: CFDictionaryRef,
        src_attrs: CFDictionaryRef,
        compressed_alloc: CFTypeRef,
        cb: CompressionCallback,
        refcon: *mut c_void,
        out: *mut *mut c_void,
    ) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(s: *mut c_void) -> OSStatus;
    fn VTCompressionSessionEncodeFrame(
        s: *mut c_void,
        image: *mut c_void,
        pts: CMTime,
        dur: CMTime,
        props: CFDictionaryRef,
        src_ref: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionInvalidate(s: *mut c_void);
    fn VTSessionSetProperty(s: *mut c_void, key: CFStringRef, value: CFTypeRef) -> OSStatus;
    fn VTDecompressionSessionCreate(
        alloc: CFTypeRef,
        fd: *const c_void,
        decoder_spec: CFDictionaryRef,
        dst_attrs: CFDictionaryRef,
        cb: *const DecompressionCallbackRecord,
        out: *mut *mut c_void,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        s: *mut c_void,
        sbuf: *mut c_void,
        flags: u32,
        src_ref: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionInvalidate(s: *mut c_void);
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
}

/// Whether this Mac decodes H.264 in hardware.
pub fn hardware_decode_available() -> bool {
    hardware_decode_available_for(Kind::H264)
}

/// Whether this Mac decodes `kind` in hardware.
pub fn hardware_decode_available_for(kind: Kind) -> bool {
    // SAFETY: a plain query.
    unsafe { VTIsHardwareDecodeSupported(codec_type(kind)) != 0 }
}

/// Whether this Mac encodes `kind` in a hardware session: it opens one, small.
pub fn hardware_encode_available_for(kind: Kind) -> bool {
    let probe = EncodeConfig {
        width: 1280,
        height: 720,
        fps: 30,
        bitrate_bps: 2_000_000,
        kind,
        max_qp: None,
    };
    VtEncoder::with_kind(probe, kind).is_ok()
}

fn backend(what: &str, status: OSStatus) -> Error {
    Error::Backend(format!("{what} failed: {status}"))
}

// ---------------- encode ----------------

struct Meta {
    frame_id: u64,
    capture_ts_us: u64,
}

/// An encoded frame, and the LTR token VideoToolbox gave it if it is an
/// LTR frame.
type Encoded = Result<(EncodedFrame, Option<i64>), Error>;

struct Sink(Kind, Mutex<mpsc::Sender<Encoded>>);

extern "C" fn on_encoded(
    refcon: *mut c_void,
    src: *mut c_void,
    status: OSStatus,
    info: u32,
    sbuf: *mut c_void,
) {
    // SAFETY: `refcon` is the encoder's `Sink`, alive until the session is
    // invalidated; `src` is the `Meta` boxed for this frame.
    let sink = unsafe { &*(refcon as *const Sink) };
    let meta = (!src.is_null()).then(|| unsafe { Box::from_raw(src.cast::<Meta>()) });
    let out = guard("encoder callback", || {
        encoded(sink.0, meta, status, info, sbuf)
    })
    .map_err(|e| Error::Backend(e.to_string()))
    .and_then(|r| r);
    let _ = sink.1.lock().unwrap_or_else(|e| e.into_inner()).send(out);
}

fn encoded(
    kind: Kind,
    meta: Option<Box<Meta>>,
    status: OSStatus,
    info: u32,
    sbuf: *mut c_void,
) -> Encoded {
    if status != 0 {
        return Err(backend("encode", status));
    }
    if sbuf.is_null() || info & FRAME_DROPPED != 0 {
        return Err(Error::FrameDropped);
    }
    let meta = meta.ok_or_else(|| Error::Backend("encoded frame without metadata".into()))?;
    // SAFETY: a valid sample buffer for the duration of the callback.
    unsafe {
        let (keyframe, droppable) = sync_flags(sbuf);
        let token = ltr_token(sbuf);
        let bb = CMSampleBufferGetDataBuffer(sbuf);
        let len = CMBlockBufferGetDataLength(bb);
        let mut au = vec![0u8; len];
        let st = CMBlockBufferCopyDataBytes(bb, 0, len, au.as_mut_ptr().cast());
        if st != 0 {
            return Err(backend("copy encoded bytes", st));
        }
        let data = if keyframe {
            match kind {
                Kind::H264 => keyframe_payload(&parameter_sets(sbuf)?, &au),
                Kind::Hevc => hevc::keyframe_payload(&hevc_parameter_sets(sbuf)?, &au),
            }
        } else {
            au
        };
        let frame = EncodedFrame {
            frame_id: meta.frame_id,
            capture_ts_us: meta.capture_ts_us,
            layer: u8::from(droppable && !keyframe),
            keyframe,
            ltr_mark: token.is_some(),
            data,
            ..Default::default()
        };
        Ok((frame, token))
    }
}

/// The token a Viewer must ack before an LTR-P frame may refer to this
/// one; `None` if it is no LTR frame.
///
/// # Safety
/// `sbuf` is a valid sample buffer.
unsafe fn ltr_token(sbuf: *mut c_void) -> Option<i64> {
    // SAFETY: per the caller; attachments are borrowed.
    unsafe {
        let atts = CMSampleBufferGetSampleAttachmentsArray(sbuf, 0);
        if atts.is_null() || cf::CFArrayGetCount(atts) == 0 {
            return None;
        }
        let d = cf::CFArrayGetValueAtIndex(atts, 0);
        let n = cf::CFDictionaryGetValue(d, kVTSampleAttachmentKey_RequireLTRAcknowledgementToken);
        if n.is_null() {
            return None;
        }
        let mut token = 0i64;
        (CFNumberGetValue(n, CF_SINT64, (&raw mut token).cast()) != 0).then_some(token)
    }
}

/// Whether the sample is a sync frame, and whether nothing refers to it
/// (an enhancement-layer frame).
///
/// # Safety
/// `sbuf` is a valid sample buffer.
unsafe fn sync_flags(sbuf: *mut c_void) -> (bool, bool) {
    // SAFETY: per the caller; attachments are borrowed.
    unsafe {
        let atts = CMSampleBufferGetSampleAttachmentsArray(sbuf, 0);
        if atts.is_null() || cf::CFArrayGetCount(atts) == 0 {
            return (true, false);
        }
        let d = cf::CFArrayGetValueAtIndex(atts, 0);
        let not_sync = cf::CFDictionaryGetValue(d, kCMSampleAttachmentKey_NotSync);
        let depended = cf::CFDictionaryGetValue(d, kCMSampleAttachmentKey_IsDependedOnByOthers);
        (
            not_sync.is_null() || not_sync == cf::no(),
            depended == cf::no(),
        )
    }
}

/// # Safety
/// `sbuf` is a valid H.264 sample buffer.
unsafe fn parameter_sets(sbuf: *mut c_void) -> Result<ParameterSets, Error> {
    let mut sets = ParameterSets::default();
    // SAFETY: per the caller; the sets are copied out.
    unsafe {
        let fd = CMSampleBufferGetFormatDescription(sbuf);
        let mut count = 0usize;
        let mut i = 0;
        loop {
            let (mut p, mut size, mut nal) = (ptr::null(), 0usize, 0i32);
            let st = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                fd, i, &mut p, &mut size, &mut count, &mut nal,
            );
            if st != 0 {
                return Err(backend("read parameter sets", st));
            }
            let set = std::slice::from_raw_parts(p, size).to_vec();
            // NAL type 7 is an SPS, 8 a PPS.
            match set.first().map(|b| b & 0x1F) {
                Some(7) => sets.sps.push(set),
                Some(8) => sets.pps.push(set),
                _ => {}
            }
            i += 1;
            if i >= count {
                return Ok(sets);
            }
        }
    }
}

/// # Safety
/// `sbuf` is a valid HEVC sample buffer.
unsafe fn hevc_parameter_sets(sbuf: *mut c_void) -> Result<hevc::ParameterSets, Error> {
    let mut sets = hevc::ParameterSets::default();
    // SAFETY: per the caller; the sets are copied out.
    unsafe {
        let fd = CMSampleBufferGetFormatDescription(sbuf);
        let mut count = 0usize;
        let mut i = 0;
        loop {
            let (mut p, mut size, mut nal) = (ptr::null(), 0usize, 0i32);
            let st = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                fd, i, &mut p, &mut size, &mut count, &mut nal,
            );
            if st != 0 {
                return Err(backend("read parameter sets", st));
            }
            let set = std::slice::from_raw_parts(p, size).to_vec();
            match set.first().map(|b| (b >> 1) & 0x3F) {
                Some(32) => sets.vps.push(set),
                Some(33) => sets.sps.push(set),
                Some(34) => sets.pps.push(set),
                _ => {}
            }
            i += 1;
            if i >= count {
                return Ok(sets);
            }
        }
    }
}

/// Hardware H.264 or HEVC encoder with low-latency rate control.
pub struct VtEncoder {
    session: *mut c_void,
    sink: *mut Sink,
    layers: u8,
    results: mpsc::Receiver<Encoded>,
    config: EncodeConfig,
    /// The session took `EnableLTR`.
    ltr: bool,
    /// LTR frames since the last IDR: (frame id, token).
    ltr_tokens: Vec<(u64, i64)>,
    /// Acked tokens not yet passed to VideoToolbox.
    acks: Vec<i64>,
    /// Some LTR frame was acked since the last IDR.
    acked: bool,
    /// The next frame is an LTR-P frame.
    refresh: bool,
}

// SAFETY: the session is used from one thread at a time; VideoToolbox
// sessions may move between threads.
unsafe impl Send for VtEncoder {}

impl VtEncoder {
    /// Opens a hardware H.264 session; [`Error::NoHardware`] if there is none.
    pub fn new(config: EncodeConfig) -> Result<Self, Error> {
        Self::with_kind(config, Kind::H264)
    }

    /// Opens a hardware session of `kind`.
    pub fn with_kind(config: EncodeConfig, kind: Kind) -> Result<Self, Error> {
        let (tx, results) = mpsc::channel();
        let sink = Box::into_raw(Box::new(Sink(kind, Mutex::new(tx))));
        // SAFETY: valid dictionaries; `sink` lives until `Drop`.
        unsafe {
            let spec = cf::dict(&[
                (
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                    cf::yes(),
                ),
                (
                    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                    cf::yes(),
                ),
            ]);
            let mut session = ptr::null_mut();
            let st = VTCompressionSessionCreate(
                ptr::null(),
                config.width as i32,
                config.height as i32,
                codec_type(kind),
                spec,
                ptr::null(),
                ptr::null(),
                on_encoded,
                sink.cast(),
                &mut session,
            );
            cf::release(&[spec]);
            if st != 0 {
                drop(Box::from_raw(sink));
                return Err(if NO_CODEC.contains(&st) {
                    Error::NoHardware
                } else {
                    backend("VTCompressionSessionCreate", st)
                });
            }
            let mut enc = VtEncoder {
                session,
                sink,
                layers: 2,
                results,
                config,
                ltr: false,
                ltr_tokens: Vec::new(),
                acks: Vec::new(),
                acked: false,
                refresh: false,
            };
            let bitrate = cf::num_i32(config.bitrate_bps as i32);
            let fps = cf::num_i32(config.fps as i32);
            let gop = cf::num_i32(i32::MAX);
            let half = cf::num_f64(0.5);
            let base_share = cf::num_f64(0.6);
            let props = [
                (kVTCompressionPropertyKey_RealTime, cf::yes()),
                (
                    kVTCompressionPropertyKey_ProfileLevel,
                    match kind {
                        Kind::H264 => kVTProfileLevel_H264_ConstrainedHigh_AutoLevel,
                        Kind::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
                    },
                ),
                (kVTCompressionPropertyKey_AverageBitRate, bitrate),
                (kVTCompressionPropertyKey_ExpectedFrameRate, fps),
                // Infinite GOP: IDRs only when asked.
                (kVTCompressionPropertyKey_MaxKeyFrameInterval, gop),
                (kVTCompressionPropertyKey_AllowFrameReordering, cf::no()),
                (
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCVImageBufferYCbCrMatrix_ITU_R_601_4,
                ),
            ];
            let mut failed = None;
            for (key, value) in props {
                let st = VTSessionSetProperty(session, key, value);
                if st != 0 && failed.is_none() {
                    failed = Some(st);
                }
            }
            // Two temporal layers: base on every other frame. H.264 has
            // them or fails; an HEVC encoder without them runs on one.
            let layer_props = [
                (kVTCompressionPropertyKey_BaseLayerFrameRateFraction, half),
                (
                    kVTCompressionPropertyKey_BaseLayerBitRateFraction,
                    base_share,
                ),
            ];
            for (key, value) in layer_props {
                let st = VTSessionSetProperty(session, key, value);
                if st != 0 {
                    match kind {
                        Kind::H264 => failed = failed.or(Some(st)),
                        Kind::Hevc => enc.layers = 1,
                    }
                }
            }
            cf::release(&[bitrate, fps, gop, half, base_share]);
            if let Some(st) = failed {
                return Err(backend("configure encoder", st));
            }
            // LTR with acks where the hardware has it; else loss recovers
            // with an IDR.
            enc.ltr =
                VTSessionSetProperty(session, kVTCompressionPropertyKey_EnableLTR, cf::yes()) == 0;
            let cap = config
                .max_qp
                .map_or_else(String::new, |q| format!(", max QP {q}"));
            let mut rec = Recorder::new(format!("VideoToolbox ({kind:?}{cap})"));
            rec.set("long-term references", enc.ltr);
            // The cap is optional: a session that refuses it keeps working
            // without, and the refusal is logged.
            if let Some(qp) = config.max_qp {
                let value = cf::num_i32(i32::from(qp));
                let st = VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_MaxAllowedFrameQP,
                    value,
                );
                cf::release(&[value]);
                rec.set("max QP", st == 0);
            }
            announce(rec.finish());
            VTCompressionSessionPrepareToEncodeFrames(session);
            Ok(enc)
        }
    }
}

impl VtEncoder {
    /// Acked LTR tokens as a CFArray of numbers for the next frame's
    /// options, or null if there are none.
    fn take_acks(&mut self) -> CFTypeRef {
        if self.acks.is_empty() {
            return ptr::null();
        }
        let nums: Vec<CFTypeRef> = self
            .acks
            .drain(..)
            .map(|t| {
                // SAFETY: a plain number from an i64 we own.
                unsafe { cf::CFNumberCreate(ptr::null(), CF_SINT64, (&raw const t).cast()) }
            })
            .collect();
        // SAFETY: the array retains each number, which we then release.
        unsafe {
            let array = CFArrayCreate(
                ptr::null(),
                nums.as_ptr(),
                nums.len() as isize,
                (&raw const kCFTypeArrayCallBacks).cast(),
            );
            cf::release(&nums);
            array
        }
    }
}

impl Encoder for VtEncoder {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, Error> {
        let Some(Frame {
            buffer,
            frame_id,
            capture_ts_us,
        }) = frame.into_native()
        else {
            return Err(Error::Backend("not a native frame".into()));
        };
        let refresh = !keyframe && std::mem::take(&mut self.refresh);
        let acks = self.take_acks();
        let mut options = Vec::new();
        // SAFETY: process-wide constant keys.
        unsafe {
            if keyframe {
                options.push((kVTEncodeFrameOptionKey_ForceKeyFrame, cf::yes()));
            }
            if refresh {
                options.push((kVTEncodeFrameOptionKey_ForceLTRRefresh, cf::yes()));
            }
            if !acks.is_null() {
                options.push((kVTEncodeFrameOptionKey_AcknowledgedLTRTokens, acks));
            }
        }
        let props = if options.is_empty() {
            ptr::null()
        } else {
            cf::dict(&options)
        };
        let meta = Box::into_raw(Box::new(Meta {
            frame_id,
            capture_ts_us,
        }));
        // SAFETY: a valid session and buffer; `meta` comes back through
        // the callback, or is freed here if the frame was refused.
        let st = unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                buffer.as_ptr(),
                CMTime::new(capture_ts_us as i64, 1_000_000),
                CMTime::new(1, self.config.fps.max(1) as i32),
                props,
                meta.cast(),
                ptr::null_mut(),
            )
        };
        cf::release(&[props, acks]);
        if st != 0 {
            // SAFETY: VideoToolbox refused the frame and will not call back.
            drop(unsafe { Box::from_raw(meta) });
            return Err(backend("VTCompressionSessionEncodeFrame", st));
        }
        let (mut out, token) = self
            .results
            .recv_timeout(ENCODE_TIMEOUT)
            .map_err(|_| Error::Backend("encoder stalled".into()))??;
        if out.keyframe {
            // An IDR drops every long-term reference.
            self.ltr_tokens.clear();
            self.acked = false;
        }
        out.refs_ltr = refresh && !out.keyframe;
        if let Some(token) = token {
            self.ltr_tokens.push((out.frame_id, token));
        }
        Ok(out)
    }

    fn ltr(&self) -> bool {
        self.ltr
    }

    fn ack_ltr(&mut self, frame_id: u64) {
        if let Some((_, token)) = self.ltr_tokens.iter().find(|(id, _)| *id == frame_id) {
            self.acks.push(*token);
            self.acked = true;
        }
    }

    fn refresh_ltr(&mut self) -> bool {
        self.refresh = self.ltr && self.acked;
        self.refresh
    }

    /// A new session for the new size; its first frame is an IDR.
    fn reconfigure(&mut self, config: EncodeConfig) -> Result<(), Error> {
        *self = VtEncoder::with_kind(config, config.kind)?;
        Ok(())
    }

    /// The session is opened with two layers, or one where the HEVC
    /// encoder lacks them.
    fn temporal_layers(&self) -> u8 {
        self.layers
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        if bps == self.config.bitrate_bps {
            return Ok(());
        }
        let value = cf::num_i32(bps.min(i32::MAX as u32) as i32);
        // SAFETY: a valid session, a process-wide key and a number we own.
        let st = unsafe {
            let st = VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_AverageBitRate,
                value,
            );
            cf::release(&[value]);
            st
        };
        if st != 0 {
            return Err(backend("set bitrate", st));
        }
        self.config.bitrate_bps = bps;
        Ok(())
    }
}

impl Drop for VtEncoder {
    fn drop(&mut self) {
        // SAFETY: invalidating waits for callbacks, so `sink` is free after.
        unsafe {
            VTCompressionSessionInvalidate(self.session);
            cf::CFRelease(self.session.cast_const());
            drop(Box::from_raw(self.sink));
        }
    }
}

// ---------------- decode ----------------

type DecodeSlot = Mutex<Option<Result<PixelBuffer, Error>>>;

extern "C" fn on_decoded(
    refcon: *mut c_void,
    _src: *mut c_void,
    status: OSStatus,
    _info: u32,
    image: *mut c_void,
    _pts: CMTime,
    _dur: CMTime,
) {
    // SAFETY: `refcon` is the decoder's slot, alive as long as its session.
    let slot = unsafe { &*(refcon as *const DecodeSlot) };
    let out = guard("decoder callback", || {
        if status != 0 {
            return Err(backend("decode", status));
        }
        // SAFETY: null or a CVPixelBufferRef borrowed for the callback.
        unsafe { PixelBuffer::retain(image) }
            .ok_or_else(|| Error::Backend("decoder gave no image".into()))
    })
    .map_err(|e| Error::Backend(e.to_string()))
    .and_then(|r| r);
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
}

/// Hardware H.264 or HEVC decoder to NV12 full-range IOSurface buffers. It starts
/// on the first keyframe's `avcC` and restarts when the sets change.
pub struct VtDecoder {
    kind: Kind,
    session: *mut c_void,
    format: *const c_void,
    /// The parameter sets, in wire order, the session was opened with.
    params: Option<Vec<Vec<u8>>>,
    slot: Box<DecodeSlot>,
}

// SAFETY: as for the encoder.
unsafe impl Send for VtDecoder {}

impl Default for VtDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VtDecoder {
    pub fn new() -> Self {
        Self::with_kind(Kind::H264)
    }

    /// A decoder of `kind`; it opens on the first keyframe.
    pub fn with_kind(kind: Kind) -> Self {
        VtDecoder {
            kind,
            session: ptr::null_mut(),
            format: ptr::null(),
            params: None,
            slot: Box::default(),
        }
    }

    fn close(&mut self) {
        // SAFETY: both are ours, or null.
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
            }
        }
        cf::release(&[self.session.cast_const(), self.format]);
        self.session = ptr::null_mut();
        self.format = ptr::null();
        self.params = None;
    }

    fn open(&mut self, params: Vec<Vec<u8>>) -> Result<(), Error> {
        self.close();
        let sets: Vec<&Vec<u8>> = params.iter().collect();
        let ptrs: Vec<_> = sets.iter().map(|s| s.as_ptr()).collect();
        let sizes: Vec<_> = sets.iter().map(|s| s.len()).collect();
        // SAFETY: the sets outlive the calls; outputs are owned by `self`.
        unsafe {
            let mut format = ptr::null();
            let st = match self.kind {
                Kind::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    ptr::null(),
                    sets.len(),
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                ),
                Kind::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    ptr::null(),
                    sets.len(),
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    ptr::null(),
                    &mut format,
                ),
            };
            if st != 0 {
                return Err(backend("format description", st));
            }
            self.format = format;
            let attrs = cf::surface_attributes();
            let spec = cf::dict(&[(
                kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                cf::yes(),
            )]);
            let record = DecompressionCallbackRecord {
                callback: on_decoded,
                refcon: (&raw const *self.slot).cast_mut().cast(),
            };
            let mut session = ptr::null_mut();
            let st = VTDecompressionSessionCreate(
                ptr::null(),
                format,
                spec,
                attrs,
                &record,
                &mut session,
            );
            cf::release(&[attrs, spec]);
            if st != 0 {
                return Err(if NO_CODEC.contains(&st) {
                    Error::NoHardware
                } else {
                    backend("VTDecompressionSessionCreate", st)
                });
            }
            VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime, cf::yes());
            self.session = session;
        }
        self.params = Some(params);
        Ok(())
    }
}

impl Decoder for VtDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error> {
        let (params, au) = match self.kind {
            Kind::H264 => {
                let (p, au) = split_payload(data)?;
                (
                    p.map(|p| p.sps.into_iter().chain(p.pps).collect::<Vec<_>>()),
                    au,
                )
            }
            Kind::Hevc => {
                let (p, au) = hevc::split_payload(data)?;
                (
                    p.map(|p| {
                        p.vps
                            .into_iter()
                            .chain(p.sps)
                            .chain(p.pps)
                            .collect::<Vec<_>>()
                    }),
                    au,
                )
            }
        };
        if let Some(params) = params
            && self.params.as_ref() != Some(&params)
        {
            self.open(params)?;
        }
        if self.session.is_null() {
            return Err(Error::NeedKeyframe);
        }
        // SAFETY: a valid session and format; buffers are released here.
        unsafe {
            let mut bb = ptr::null_mut();
            let st = CMBlockBufferCreateWithMemoryBlock(
                ptr::null(),
                ptr::null_mut(),
                au.len(),
                ptr::null(),
                ptr::null(),
                0,
                au.len(),
                1, // kCMBlockBufferAssureMemoryNowFlag
                &mut bb,
            );
            if st != 0 {
                return Err(backend("block buffer", st));
            }
            CMBlockBufferReplaceDataBytes(au.as_ptr().cast(), bb, 0, au.len());
            let mut sb = ptr::null_mut();
            let size = au.len();
            let st = CMSampleBufferCreateReady(
                ptr::null(),
                bb,
                self.format,
                1,
                0,
                ptr::null(),
                1,
                &size,
                &mut sb,
            );
            if st != 0 {
                cf::release(&[bb.cast_const()]);
                return Err(backend("sample buffer", st));
            }
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let st = VTDecompressionSessionDecodeFrame(
                self.session,
                sb,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            cf::release(&[sb.cast_const(), bb.cast_const()]);
            if st != 0 {
                return Err(backend("VTDecompressionSessionDecodeFrame", st));
            }
        }
        let image = self
            .slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| Error::Backend("decoder gave no image".into()))??;
        Ok(GpuFrame::Native(Frame {
            buffer: image,
            frame_id: 0,
            capture_ts_us: 0,
        }))
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
