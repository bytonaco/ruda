//! Media Foundation hardware H.264 and HEVC on the shared D3D11 device.
//!
//! The encoder is the GPU vendor's hardware MFT (async), fed NV12
//! textures zero-copy, in low-latency mode with an infinite GOP and two
//! temporal layers. The decoder is Microsoft's H.264 MFT on DXVA, giving
//! NV12 textures. It runs on the device the UI renders with when the UI
//! lends one ([`render_device`]), so GPUI draws its textures with no copy
//! (ADR 0002); otherwise, or for a texture GPUI can't sample, each frame is
//! read back as BGRA for `img()`. Both run synchronously on the calling
//! thread. There is no software fallback:
//! with no hardware path they fail with [`Error::NoHardware`].
#![allow(non_upper_case_globals)]

use crate::Kind;
use crate::{EncodeConfig, Error};
use ruda_capture::windows::{Device, com_init};
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::time::Duration;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

/// Longest an encode may take before the Share counts it as failed.
const ENCODE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the encode loop spins before it starts sleeping between
/// event polls: an encode takes ~2 ms (#18).
const SPIN: Duration = Duration::from_millis(20);

fn backend(what: &str, e: windows::core::Error) -> Error {
    if ruda_capture::windows::is_device_lost(&e) {
        Error::DeviceLost(format!("{what}: {e}"))
    } else {
        Error::Backend(format!("{what}: {e}"))
    }
}

fn capture(e: ruda_capture::Error) -> Error {
    match e {
        ruda_capture::Error::DeviceLost(e) => Error::DeviceLost(e),
        e => Error::Backend(e.to_string()),
    }
}

/// Starts COM and Media Foundation once per process. A Windows without
/// Media Foundation (N editions) has no hardware video.
fn startup() -> Result<(), Error> {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let ok = *STARTED.get_or_init(|| {
        // SAFETY: plain calls; MF is never shut down.
        com_init().is_ok() && unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_ok()
    });
    if ok { Ok(()) } else { Err(Error::NoHardware) }
}

/// The shared device, or no hardware video.
fn device() -> Result<&'static Device, Error> {
    startup()?;
    Device::shared().map_err(|_| Error::NoHardware)
}

/// Whether the shared device decodes H.264 in hardware (DXVA).
pub fn hardware_decode_available() -> bool {
    let Ok(device) = device() else { return false };
    let Ok(video) = device.device.cast::<ID3D11VideoDevice>() else {
        return false;
    };
    // SAFETY: plain queries on a valid video device.
    unsafe {
        (0..video.GetVideoDecoderProfileCount()).any(|i| {
            video
                .GetVideoDecoderProfile(i)
                .is_ok_and(|p| p == D3D11_DECODER_PROFILE_H264_VLD_NOFGT)
        })
    }
}

/// Whether a hardware H.264 encoder MFT is installed.
pub fn hardware_encode_available() -> bool {
    hardware_encode_available_for(Kind::H264)
}

/// Whether a hardware encoder MFT of `kind` is installed.
pub fn hardware_encode_available_for(kind: Kind) -> bool {
    startup().is_ok() && !hardware_encoders(kind).is_empty()
}

fn subtype(kind: Kind) -> GUID {
    match kind {
        Kind::H264 => MFVideoFormat_H264,
        Kind::Hevc => MFVideoFormat_HEVC,
    }
}

/// What this machine offers for HEVC decode, probed once at launch: the
/// eligibility rule of decision #28. Main 8-bit only; Rudá ships no
/// decoder of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HevcDecode {
    /// The shared adapter lists `HEVC_VLD_MAIN` and decodes NV12 with it.
    pub gpu_profile: bool,
    /// A hardware HEVC to NV12 decoder MFT is installed (the Store
    /// "HEVC Video Extensions").
    pub mft: bool,
    /// That MFT is D3D11 aware and takes the shared device manager.
    pub mft_on_device: bool,
}

impl HevcDecode {
    /// All of it holds: the Member counts as "HW-decodes HEVC".
    pub fn eligible(&self) -> bool {
        self.gpu_profile && self.mft && self.mft_on_device
    }

    /// The GPU could, but the extension is missing: the UI links the Store
    /// listing (`9NMZLZ57R3T7`).
    pub fn needs_extension(&self) -> bool {
        self.gpu_profile && !self.mft
    }
}

/// The hardware HEVC to NV12 decoder MFTs, best first.
fn hevc_decoders() -> Vec<Mft> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_HEVC,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    enumerate(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT
            | MFT_ENUM_FLAG_ASYNCMFT
            | MFT_ENUM_FLAG_HARDWARE
            | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        Some(&output),
    )
}

/// Runs the HEVC decode eligibility checks on the shared adapter (GPUI's).
pub fn hevc_decode_probe() -> HevcDecode {
    let Ok(device) = device() else {
        return HevcDecode::default();
    };
    let gpu_profile = device
        .device
        .cast::<ID3D11VideoDevice>()
        .is_ok_and(|video| {
            // SAFETY: plain queries on a valid video device.
            unsafe {
                (0..video.GetVideoDecoderProfileCount()).any(|i| {
                    video
                        .GetVideoDecoderProfile(i)
                        .is_ok_and(|p| p == D3D11_DECODER_PROFILE_HEVC_VLD_MAIN)
                }) && video
                    .CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12)
                    .is_ok_and(|ok| ok.as_bool())
            }
        });
    let decoders = hevc_decoders();
    let mft_on_device = decoders.first().is_some_and(|mft| {
        // SAFETY: plain MFT setup, dropped at the end of the probe.
        unsafe {
            let Ok(transform) = mft.activate.ActivateObject::<IMFTransform>() else {
                return false;
            };
            let aware = transform
                .GetAttributes()
                .is_ok_and(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0);
            let accepted = device_manager(device).is_ok_and(|manager| {
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                    .is_ok()
            });
            if let Ok(shutdown) = transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            aware && accepted
        }
    });
    HevcDecode {
        gpu_profile,
        mft: !decoders.is_empty(),
        mft_on_device,
    }
}

struct Mft {
    activate: IMFActivate,
    vendor_id: Option<u32>,
    /// The MFT's friendly name, e.g. "NVIDIA H.264 Encoder MFT".
    name: String,
}

/// Hardware NV12 to `kind` encoders, best first.
fn hardware_encoders(kind: Kind) -> Vec<Mft> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(kind),
    };
    enumerate(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        Some(&output),
    )
}

fn enumerate(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input: Option<&MFT_REGISTER_TYPE_INFO>,
    output: Option<&MFT_REGISTER_TYPE_INFO>,
) -> Vec<Mft> {
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: MF allocates `list` with `count` activates, each taken
    // over below; the array itself is freed with CoTaskMemFree.
    unsafe {
        if MFTEnumEx(
            category,
            flags,
            input.map(|t| t as *const _),
            output.map(|t| t as *const _),
            &mut list,
            &mut count,
        )
        .is_err()
            || list.is_null()
        {
            return Vec::new();
        }
        let out = (0..count as usize)
            .filter_map(|i| std::ptr::read(list.add(i)))
            .map(|activate| Mft {
                vendor_id: vendor_id(&activate),
                name: friendly_name(&activate),
                activate,
            })
            .collect();
        CoTaskMemFree(Some(list as *const _));
        out
    }
}

/// The name of an MFT, or "unknown encoder".
fn friendly_name(activate: &IMFActivate) -> String {
    // SAFETY: plain attribute reads into a buffer of the asked length.
    unsafe {
        let Ok(len) = activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) else {
            return "unknown encoder".into();
        };
        let mut buf = vec![0u16; len as usize + 1];
        if activate
            .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None)
            .is_err()
        {
            return "unknown encoder".into();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// The PCI vendor of a hardware MFT, from its "VEN_10DE" attribute.
fn vendor_id(activate: &IMFActivate) -> Option<u32> {
    // SAFETY: plain attribute reads into a buffer of the asked length.
    unsafe {
        let len = activate
            .GetStringLength(&MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
            .ok()?;
        let mut buf = vec![0u16; len as usize + 1];
        activate
            .GetString(&MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, &mut buf, None)
            .ok()?;
        let text = String::from_utf16_lossy(&buf[..len as usize]);
        u32::from_str_radix(text.trim_start_matches("VEN_"), 16).ok()
    }
}

fn device_manager(device: &Device) -> Result<IMFDXGIDeviceManager, Error> {
    let mut token = 0u32;
    let mut manager = None;
    // SAFETY: plain MF calls; the manager is owned by the caller.
    unsafe {
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .map_err(|e| backend("MFCreateDXGIDeviceManager", e))?;
        let manager = manager.ok_or_else(|| Error::Backend("no DXGI device manager".into()))?;
        manager
            .ResetDevice(&device.device, token)
            .map_err(|e| backend("ResetDevice", e))?;
        Ok(manager)
    }
}

/// An uncompressed or H.264 video type. Rudá's colour contract (ADR 0002)
/// is full range with the BT.601 matrix; saying so on the H.264 type
/// writes it into the stream's VUI.
fn video_type(subtype: &GUID, config: &EncodeConfig) -> windows::core::Result<IMFMediaType> {
    // SAFETY: plain attribute writes on a new media type.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(config.width) << 32) | u64::from(config.height),
        )?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(config.fps.max(1)) << 32) | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_0_255.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)?;
        Ok(t)
    }
}

/// Sets a codec property; returns whether the MFT took it.
fn set(api: &ICodecAPI, key: &GUID, value: VARIANT) -> bool {
    // SAFETY: a plain property write.
    unsafe { api.SetValue(key, &value) }.is_ok()
}

/// One `ProcessOutput` call. `Ok(None)` when the MFT has nothing yet.
fn process_output(mft: &IMFTransform) -> windows::core::Result<Option<IMFSample>> {
    // SAFETY: the output buffer is ours; MF fills in the sample and
    // events, which are taken over or dropped here.
    unsafe {
        let info = mft.GetOutputStreamInfo(0)?;
        let provides = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32
            != 0;
        let sample = if provides {
            None
        } else {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 20))?)?;
            Some(s)
        };
        let mut out = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let result = mft.ProcessOutput(0, &mut out, &mut status);
        let sample = ManuallyDrop::take(&mut out[0].pSample);
        ManuallyDrop::drop(&mut out[0].pEvents);
        result.map(|()| sample)
    }
}

/// The bytes of an output sample.
fn sample_bytes(sample: &IMFSample) -> windows::core::Result<Vec<u8>> {
    // SAFETY: the buffer is locked for the copy only.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut ptr, None, Some(&mut len))?;
        let bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

mod decoder;
mod encoder;

pub use decoder::MfDecoder;
pub use encoder::MfEncoder;
