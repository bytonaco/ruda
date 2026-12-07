//! Hand-declared CoreFoundation, CoreMedia and CoreVideo calls shared by
//! the macOS capture and codec backends. Raw pointers keep the codec's
//! VideoToolbox glue short; owned objects are wrapped before leaving.
#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type OSStatus = i32;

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
}

const kCFNumberSInt32Type: isize = 3;
const kCFNumberFloat64Type: isize = 6;

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub fn CMSampleBufferGetImageBuffer(sbuf: *const c_void) -> *mut c_void;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;
    pub static kCVPixelBufferMetalCompatibilityKey: CFStringRef;
    pub fn CVPixelBufferCreate(
        alloc: CFAllocatorRef,
        width: usize,
        height: usize,
        format: u32,
        attrs: CFDictionaryRef,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CVPixelBufferLockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferUnlockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
    pub fn CVPixelBufferGetBaseAddressOfPlane(pb: *mut c_void, plane: usize) -> *mut u8;
    pub fn CVPixelBufferGetBytesPerRowOfPlane(pb: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetHeightOfPlane(pb: *mut c_void, plane: usize) -> usize;
    pub fn CVPixelBufferGetWidth(pb: *mut c_void) -> usize;
    pub fn CVPixelBufferGetHeight(pb: *mut c_void) -> usize;
    pub fn CVPixelBufferGetPixelFormatType(pb: *mut c_void) -> u32;
    pub fn CVPixelBufferGetIOSurface(pb: *mut c_void) -> *mut c_void;
}

/// A dictionary that owns retains on its keys and values. The caller
/// releases it, and the `owned` values it was given, with [`CFRelease`].
pub fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> CFDictionaryRef {
    let keys: Vec<_> = pairs.iter().map(|p| p.0).collect();
    let vals: Vec<_> = pairs.iter().map(|p| p.1).collect();
    // SAFETY: both arrays hold `pairs.len()` valid CF objects.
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

/// A new CFNumber; the caller releases it.
pub fn num_i32(v: i32) -> CFTypeRef {
    // SAFETY: `v` outlives the call, which copies it.
    unsafe {
        CFNumberCreate(
            kCFAllocatorDefault,
            kCFNumberSInt32Type,
            (&raw const v).cast(),
        )
    }
}

/// A new CFNumber; the caller releases it.
pub fn num_f64(v: f64) -> CFTypeRef {
    // SAFETY: `v` outlives the call, which copies it.
    unsafe {
        CFNumberCreate(
            kCFAllocatorDefault,
            kCFNumberFloat64Type,
            (&raw const v).cast(),
        )
    }
}

pub fn yes() -> CFTypeRef {
    // SAFETY: a process-wide constant.
    unsafe { kCFBooleanTrue }
}

pub fn no() -> CFTypeRef {
    // SAFETY: a process-wide constant.
    unsafe { kCFBooleanFalse }
}

/// Releases each non-null object.
pub fn release(objects: &[CFTypeRef]) {
    for &o in objects {
        if !o.is_null() {
            // SAFETY: the caller owns one retain on each.
            unsafe { CFRelease(o) };
        }
    }
}

/// Attributes for NV12 full-range, IOSurface-backed, Metal-compatible
/// pixel buffers: what GPUI's `surface()` draws. The caller releases it.
pub fn surface_attributes() -> CFDictionaryRef {
    let empty = dict(&[]);
    let format = num_i32(super::PIXEL_420F as i32);
    // SAFETY: process-wide constant keys.
    let attrs = unsafe {
        dict(&[
            (kCVPixelBufferPixelFormatTypeKey, format),
            (kCVPixelBufferIOSurfacePropertiesKey, empty),
            (kCVPixelBufferMetalCompatibilityKey, yes()),
        ])
    };
    release(&[empty, format]);
    attrs
}
