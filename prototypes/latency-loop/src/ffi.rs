//! PROTOTYPE: raw CoreFoundation / CoreMedia / CoreVideo / VideoToolbox FFI.
//! Hand-declared C signatures keep this short; nothing here is meant to survive.
#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CMTime {
    pub value: i64,
    pub timescale: i32,
    pub flags: u32,
    pub epoch: i64,
}

impl CMTime {
    pub fn new(value: i64, timescale: i32) -> Self {
        CMTime { value, timescale, flags: 1, epoch: 0 }
    }
    pub fn invalid() -> Self {
        CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 }
    }
}

#[repr(C)]
pub struct CFDictionaryKeyCallBacks([u8; 48]);
#[repr(C)]
pub struct CFDictionaryValueCallBacks([u8; 40]);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFAllocatorDefault: CFAllocatorRef;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;
    pub static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        alloc: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        kcb: *const CFDictionaryKeyCallBacks,
        vcb: *const CFDictionaryValueCallBacks,
    ) -> CFDictionaryRef;
    pub fn CFDictionaryGetValue(d: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFNumberCreate(alloc: CFAllocatorRef, ty: isize, value: *const c_void) -> CFTypeRef;
    pub fn CFArrayGetCount(a: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, i: isize) -> CFTypeRef;
    pub fn CFStringGetCStringPtr(s: CFStringRef, enc: u32) -> *const i8;
    pub fn CFStringGetCString(s: CFStringRef, buf: *mut i8, size: isize, enc: u32) -> u8;
    pub fn CFDictionaryGetCount(d: CFDictionaryRef) -> isize;
    pub fn CFDictionaryGetKeysAndValues(d: CFDictionaryRef, k: *mut CFTypeRef, v: *mut CFTypeRef);
}

pub const kCFNumberSInt32Type: isize = 3;
pub const kCFNumberSInt64Type: isize = 4;
pub const kCFNumberFloat64Type: isize = 6;

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub static kCMSampleAttachmentKey_NotSync: CFStringRef;
    pub static kCMSampleAttachmentKey_DependsOnOthers: CFStringRef;
    pub static kCMSampleAttachmentKey_IsDependedOnByOthers: CFStringRef;
    pub fn CMSampleBufferGetImageBuffer(sbuf: *const c_void) -> *mut c_void;
    pub fn CMSampleBufferGetDataBuffer(sbuf: *const c_void) -> *mut c_void;
    pub fn CMSampleBufferGetFormatDescription(sbuf: *const c_void) -> *const c_void;
    pub fn CMSampleBufferGetSampleAttachmentsArray(sbuf: *const c_void, create: u8) -> CFArrayRef;
    pub fn CMBlockBufferGetDataLength(bb: *const c_void) -> usize;
    pub fn CMBlockBufferCopyDataBytes(bb: *const c_void, off: usize, len: usize, dst: *mut c_void) -> OSStatus;
    pub fn CMBlockBufferCreateWithMemoryBlock(
        alloc: CFAllocatorRef,
        mem: *mut c_void,
        block_len: usize,
        block_alloc: CFAllocatorRef,
        custom: *const c_void,
        off: usize,
        data_len: usize,
        flags: u32,
        out: *mut *mut c_void,
    ) -> OSStatus;
    pub fn CMBlockBufferReplaceDataBytes(src: *const c_void, bb: *mut c_void, off: usize, len: usize) -> OSStatus;
    pub fn CMSampleBufferCreateReady(
        alloc: CFAllocatorRef,
        data: *mut c_void,
        fd: *const c_void,
        num_samples: isize,
        num_timing: isize,
        timing: *const c_void,
        num_sizes: isize,
        sizes: *const usize,
        out: *mut *mut c_void,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        fd: *const c_void,
        i: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_len: *mut i32,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
        fd: *const c_void,
        i: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_len: *mut i32,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        alloc: CFAllocatorRef,
        count: usize,
        ptrs: *const *const u8,
        sizes: *const usize,
        nal_len: i32,
        out: *mut *const c_void,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        alloc: CFAllocatorRef,
        count: usize,
        ptrs: *const *const u8,
        sizes: *const usize,
        nal_len: i32,
        ext: CFDictionaryRef,
        out: *mut *const c_void,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;
    pub static kCVPixelBufferMetalCompatibilityKey: CFStringRef;
    pub fn CVPixelBufferLockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferGetBaseAddressOfPlane(pb: *mut c_void, plane: usize) -> *const u8;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(pb: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetWidthOfPlane(pb: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetHeightOfPlane(pb: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetWidth(pb: *mut c_void) -> usize;
    pub fn CVPixelBufferGetHeight(pb: *mut c_void) -> usize;
    pub fn CVPixelBufferGetPixelFormatType(pb: *mut c_void) -> u32;
}

pub const PIXEL_420F: u32 = u32::from_be_bytes(*b"420f");
pub const CODEC_H264: u32 = u32::from_be_bytes(*b"avc1");
pub const CODEC_HEVC: u32 = u32::from_be_bytes(*b"hvc1");

pub type VTCompressionOutputCallback =
    extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void);
pub type VTDecompressionOutputCallback =
    extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void, CMTime, CMTime);

#[repr(C)]
pub struct VTDecompressionOutputCallbackRecord {
    pub callback: VTDecompressionOutputCallback,
    pub refcon: *mut c_void,
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    pub static kVTVideoEncoderSpecification_EnableLowLatencyRateControl: CFStringRef;
    pub static kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: CFStringRef;
    pub static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    pub static kVTCompressionPropertyKey_RealTime: CFStringRef;
    pub static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    pub static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    pub static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    pub static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    pub static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    pub static kVTCompressionPropertyKey_BaseLayerFrameRateFraction: CFStringRef;
    pub static kVTCompressionPropertyKey_BaseLayerBitRateFraction: CFStringRef;
    pub static kVTCompressionPropertyKey_EnableLTR: CFStringRef;
    pub static kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder: CFStringRef;
    pub static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    pub static kVTProfileLevel_H264_ConstrainedHigh_AutoLevel: CFStringRef;
    pub static kVTProfileLevel_HEVC_Main_AutoLevel: CFStringRef;
    pub static kVTDecompressionPropertyKey_RealTime: CFStringRef;
    pub static kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder: CFStringRef;

    pub fn VTCompressionSessionCreate(
        alloc: CFAllocatorRef,
        width: i32,
        height: i32,
        codec: u32,
        encoder_spec: CFDictionaryRef,
        src_attrs: CFDictionaryRef,
        compressed_alloc: CFAllocatorRef,
        cb: VTCompressionOutputCallback,
        refcon: *mut c_void,
        out: *mut *mut c_void,
    ) -> OSStatus;
    pub fn VTCompressionSessionPrepareToEncodeFrames(s: *mut c_void) -> OSStatus;
    pub fn VTCompressionSessionEncodeFrame(
        s: *mut c_void,
        image: *mut c_void,
        pts: CMTime,
        dur: CMTime,
        props: CFDictionaryRef,
        src_ref: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    pub fn VTSessionSetProperty(s: *mut c_void, key: CFStringRef, value: CFTypeRef) -> OSStatus;
    pub fn VTSessionCopyProperty(s: *mut c_void, key: CFStringRef, alloc: CFAllocatorRef, out: *mut CFTypeRef) -> OSStatus;
    pub fn VTSessionCopySupportedPropertyDictionary(s: *mut c_void, out: *mut CFDictionaryRef) -> OSStatus;
    pub fn VTDecompressionSessionCreate(
        alloc: CFAllocatorRef,
        fd: *const c_void,
        decoder_spec: CFDictionaryRef,
        dst_attrs: CFDictionaryRef,
        cb: *const VTDecompressionOutputCallbackRecord,
        out: *mut *mut c_void,
    ) -> OSStatus;
    pub fn VTDecompressionSessionDecodeFrame(
        s: *mut c_void,
        sbuf: *mut c_void,
        flags: u32,
        src_ref: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    pub fn VTDecompressionSessionInvalidate(s: *mut c_void);
    pub fn VTCompressionSessionInvalidate(s: *mut c_void);
    pub fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
}

// ---- tiny helpers ----

pub fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> CFDictionaryRef {
    let keys: Vec<_> = pairs.iter().map(|p| p.0).collect();
    let vals: Vec<_> = pairs.iter().map(|p| p.1).collect();
    unsafe {
        CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            vals.as_ptr(),
            pairs.len() as isize,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    }
}

pub fn num_i32(v: i32) -> CFTypeRef {
    unsafe { CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &v as *const i32 as _) }
}
pub fn num_f64(v: f64) -> CFTypeRef {
    unsafe { CFNumberCreate(kCFAllocatorDefault, kCFNumberFloat64Type, &v as *const f64 as _) }
}
pub fn yes() -> CFTypeRef {
    unsafe { kCFBooleanTrue }
}
pub fn no() -> CFTypeRef {
    unsafe { kCFBooleanFalse }
}

pub fn cfstr(s: CFStringRef) -> String {
    let mut buf = [0i8; 256];
    unsafe {
        if CFStringGetCString(s, buf.as_mut_ptr(), 256, 0x0800_0100) != 0 {
            std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
        } else {
            "?".into()
        }
    }
}
