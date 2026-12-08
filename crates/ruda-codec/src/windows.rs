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

use crate::annexb::{Packed, Packetizer, unpack};
use crate::present::{Present, must_move, present};
use crate::{Decoder, EncodeConfig, EncodedFrame, Encoder, Error, GpuFrame};
use crate::{Kind, hevc};
use ruda_capture::windows::{Device, Frame, Readback, Texture, com_init, render_device};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
    D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_TEXTURE2D_DESC, ID3D11Texture2D, ID3D11VideoDevice,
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
                activate,
            })
            .collect();
        CoTaskMemFree(Some(list as *const _));
        out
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

// ---------------- encode ----------------

struct Meta {
    pts: i64,
    frame_id: u64,
    capture_ts_us: u64,
    /// LTR slot this frame was marked into.
    ltr_slot: Option<u32>,
    /// Encoded as an LTR-P frame.
    refs_ltr: bool,
}

/// LTR slots the encoder keeps: marked in turn.
const LTR_SLOTS: u32 = 2;
/// Frames between LTR marks, counted from each IDR. Even, so marks land
/// on the base layer.
const LTR_EVERY: u64 = 16;

/// App-managed LTR on an MFT: which frame sits in each slot, which a
/// Viewer acked, and what the next frame should do.
#[derive(Default)]
struct Ltr {
    on: bool,
    /// Frame id held by each slot since the last IDR.
    slots: [Option<u64>; LTR_SLOTS as usize],
    /// Slots every Viewer acked.
    acked: [bool; LTR_SLOTS as usize],
    next_slot: u32,
    /// Frames since the last IDR.
    since_keyframe: u64,
    /// Use only this slot for the next frame.
    refresh: Option<u32>,
}

/// The wire packer of the encoder's codec.
enum Packer {
    H264(Packetizer),
    Hevc(hevc::Packetizer),
}

impl Packer {
    fn new(kind: Kind) -> Self {
        match kind {
            Kind::H264 => Packer::H264(Packetizer::default()),
            Kind::Hevc => Packer::Hevc(hevc::Packetizer::default()),
        }
    }

    fn set_sequence_header(&mut self, annexb: &[u8]) {
        match self {
            Packer::H264(p) => p.set_sequence_header(annexb),
            Packer::Hevc(p) => p.set_sequence_header(annexb),
        }
    }

    fn pack(&mut self, annexb: &[u8]) -> Result<Packed, Error> {
        match self {
            Packer::H264(p) => p.pack(annexb),
            Packer::Hevc(p) => p.pack(annexb),
        }
    }
}

/// Hardware H.264 or HEVC encoder MFT in low-latency mode.
pub struct MfEncoder {
    mft: IMFTransform,
    api: ICodecAPI,
    events: IMFMediaEventGenerator,
    _manager: IMFDXGIDeviceManager,
    /// `METransformNeedInput` events not yet answered.
    credits: u32,
    pending: VecDeque<Meta>,
    last_pts: i64,
    packetizer: Packer,
    config: EncodeConfig,
    /// 2 if the MFT took the temporal layer count, else 1.
    layers: u8,
    ltr: Ltr,
}

// SAFETY: MF hardware MFTs are free threaded; the encoder is used from
// one thread at a time inside the process MTA.
unsafe impl Send for MfEncoder {}

impl MfEncoder {
    /// Opens the adapter's hardware encoder; [`Error::NoHardware`] if
    /// there is none.
    pub fn new(config: EncodeConfig) -> Result<Self, Error> {
        Self::with_kind(config, Kind::H264)
    }

    /// Opens the adapter's hardware encoder of `kind`.
    pub fn with_kind(config: EncodeConfig, kind: Kind) -> Result<Self, Error> {
        let device = device()?;
        let encoders = hardware_encoders(kind);
        // The MFT of the adapter that holds the textures, else the first.
        let mft = encoders
            .iter()
            .find(|m| m.vendor_id == Some(device.vendor_id))
            .or(encoders.first())
            .ok_or(Error::NoHardware)?;
        let fail = |what: &'static str| move |e| backend(what, e);
        // SAFETY: plain MFT setup; every object is owned by the encoder.
        unsafe {
            let transform: IMFTransform = mft
                .activate
                .ActivateObject()
                .map_err(fail("ActivateObject"))?;
            let attrs = transform.GetAttributes().map_err(fail("GetAttributes"))?;
            attrs
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .map_err(fail("unlock async MFT"))?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let manager = device_manager(device)?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .map_err(|_| Error::NoHardware)?;
            let api: ICodecAPI = transform.cast().map_err(fail("ICodecAPI"))?;
            // Before the media types, as some MFTs read them only then.
            set(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            set(
                &api,
                &CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            );
            set(
                &api,
                &CODECAPI_AVEncCommonMeanBitRate,
                VARIANT::from(config.bitrate_bps),
            );
            set(
                &api,
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                VARIANT::from(0u32),
            );
            // Infinite GOP: IDRs only when asked.
            set(&api, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(0u32));
            // Two temporal layers where the MFT has them (NVIDIA does);
            // elsewhere one layer, and deadline drops do the rest.
            let layers = if set(
                &api,
                &CODECAPI_AVEncVideoTemporalLayerCount,
                VARIANT::from(2u32),
            ) {
                2
            } else {
                1
            };
            // LTR with acks where the MFT has it: two slots, trust mode 1
            // (the app says which acked slot a frame may refer to).
            let ltr = if kind == Kind::H264 {
                Ltr {
                    on: set(
                        &api,
                        &CODECAPI_AVEncVideoLTRBufferControl,
                        VARIANT::from((1u32 << 16) | LTR_SLOTS),
                    ),
                    ..Ltr::default()
                }
            } else {
                Ltr::default()
            };
            let output = video_type(&subtype(kind), &config).map_err(fail("output type"))?;
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate_bps)
                .map_err(fail("output type"))?;
            let profile = match kind {
                Kind::H264 => eAVEncH264VProfile_High.0,
                Kind::Hevc => eAVEncH265VProfile_Main_420_8.0,
            };
            output
                .SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)
                .map_err(fail("output type"))?;
            transform
                .SetOutputType(0, &output, 0)
                .map_err(fail("SetOutputType"))?;
            let input = video_type(&MFVideoFormat_NV12, &config).map_err(fail("input type"))?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(fail("SetInputType"))?;
            let events: IMFMediaEventGenerator =
                transform.cast().map_err(fail("event generator"))?;
            let mut encoder = MfEncoder {
                mft: transform,
                api,
                events,
                _manager: manager,
                credits: 0,
                pending: VecDeque::new(),
                last_pts: -1,
                packetizer: Packer::new(kind),
                config,
                layers,
                ltr,
            };
            encoder.read_sequence_header();
            for message in [
                MFT_MESSAGE_COMMAND_FLUSH,
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                encoder
                    .mft
                    .ProcessMessage(message, 0)
                    .map_err(fail("start streaming"))?;
            }
            Ok(encoder)
        }
    }

    /// Sets the LTR controls for the next input: marks it into a slot
    /// every [`LTR_EVERY`] frames from an IDR, or limits it to the acked
    /// slot after a refresh. Returns (marked slot, is LTR-P).
    fn ltr_controls(&mut self, keyframe: bool) -> (Option<u32>, bool) {
        if !self.ltr.on {
            return (None, false);
        }
        if keyframe {
            self.ltr.since_keyframe = 0;
        }
        let refresh = self.ltr.refresh.take().filter(|_| !keyframe);
        if let Some(slot) = refresh {
            // Low bits: the slots it may refer to; high bits: use only them.
            set(
                &self.api,
                &CODECAPI_AVEncVideoUseLTRFrame,
                VARIANT::from((1u32 << 16) | (1 << slot)),
            );
        }
        let mark = self.ltr.since_keyframe.is_multiple_of(LTR_EVERY) || refresh.is_some();
        self.ltr.since_keyframe += 1;
        let slot = mark.then(|| {
            let slot = self.ltr.next_slot;
            self.ltr.next_slot = (slot + 1) % LTR_SLOTS;
            set(
                &self.api,
                &CODECAPI_AVEncVideoMarkLTRFrame,
                VARIANT::from(slot),
            )
            .then_some(slot)
        });
        (slot.flatten(), refresh.is_some())
    }

    /// The SPS and PPS from the output type, for IDRs sent without them.
    fn read_sequence_header(&mut self) {
        // SAFETY: plain attribute reads into a buffer of the asked size.
        unsafe {
            let Ok(t) = self.mft.GetOutputCurrentType(0) else {
                return;
            };
            let Ok(len) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
                return;
            };
            let mut blob = vec![0u8; len as usize];
            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)
                .is_ok()
            {
                self.packetizer.set_sequence_header(&blob);
            }
        }
    }

    /// Waits for the MFT's next event of interest.
    fn next_event(&mut self, deadline: Instant) -> Result<MF_EVENT_TYPE, Error> {
        let start = Instant::now();
        loop {
            // SAFETY: a plain call on the MFT's event queue.
            match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                // SAFETY: a valid event.
                Ok(event) => {
                    return Ok(MF_EVENT_TYPE(unsafe { event.GetType() }.unwrap_or(0) as i32));
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {}
                Err(e) => return Err(backend("GetEvent", e)),
            }
            if Instant::now() >= deadline {
                return Err(Error::Backend("encoder stalled".into()));
            }
            if start.elapsed() < SPIN {
                std::thread::yield_now();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn drain(&mut self) -> Result<Option<EncodedFrame>, Error> {
        let mut sample = process_output(&self.mft);
        if sample
            .as_ref()
            .is_err_and(|e| e.code() == MF_E_TRANSFORM_STREAM_CHANGE)
        {
            // The output is still there once the new type is set.
            self.reset_output_type()?;
            sample = process_output(&self.mft);
        }
        let sample = match sample {
            Ok(Some(sample)) => sample,
            Ok(None) => return Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                self.reset_output_type()?;
                return Ok(None);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(e) => return Err(backend("ProcessOutput", e)),
        };
        self.output(sample).map(Some)
    }

    fn reset_output_type(&mut self) -> Result<(), Error> {
        // SAFETY: re-selecting the MFT's own offered type.
        unsafe {
            let t = self
                .mft
                .GetOutputAvailableType(0, 0)
                .map_err(|e| backend("output type", e))?;
            self.mft
                .SetOutputType(0, &t, 0)
                .map_err(|e| backend("SetOutputType", e))?;
        }
        self.read_sequence_header();
        Ok(())
    }

    fn output(&mut self, sample: IMFSample) -> Result<EncodedFrame, Error> {
        // SAFETY: a plain read.
        let pts = unsafe { sample.GetSampleTime() }.unwrap_or(-1);
        let bytes = sample_bytes(&sample).map_err(|e| backend("encoded bytes", e))?;
        let packed = self.packetizer.pack(&bytes)?;
        // Outputs come in input order; older inputs without one were
        // dropped by the MFT.
        while self.pending.front().is_some_and(|m| m.pts < pts) {
            self.pending.pop_front();
        }
        let meta = self
            .pending
            .pop_front()
            .ok_or_else(|| Error::Backend("encoded frame without metadata".into()))?;
        if packed.keyframe {
            // An IDR drops every long-term reference.
            self.ltr.slots = Default::default();
            self.ltr.acked = Default::default();
        }
        if let Some(slot) = meta.ltr_slot {
            self.ltr.slots[slot as usize] = Some(meta.frame_id);
            self.ltr.acked[slot as usize] = false;
        }
        Ok(EncodedFrame {
            frame_id: meta.frame_id,
            capture_ts_us: meta.capture_ts_us,
            layer: packed.layer,
            keyframe: packed.keyframe,
            ltr_mark: meta.ltr_slot.is_some(),
            refs_ltr: meta.refs_ltr && !packed.keyframe,
            data: packed.data,
            ..Default::default()
        })
    }
}

impl Encoder for MfEncoder {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, Error> {
        #[allow(unreachable_patterns, irrefutable_let_patterns)]
        let GpuFrame::Native(Frame {
            texture,
            frame_id,
            capture_ts_us,
            ..
        }) = frame
        else {
            return Err(Error::Backend("not a native frame".into()));
        };
        let deadline = Instant::now() + ENCODE_TIMEOUT;
        while self.credits == 0 {
            match self.next_event(deadline)? {
                METransformNeedInput => self.credits += 1,
                METransformHaveOutput => {
                    // A late output of an earlier frame: nobody waits for it.
                    self.drain()?;
                }
                _ => {}
            }
        }
        // Sample times must rise even if the pipeline clock repeats.
        let pts = (capture_ts_us as i64 * 10).max(self.last_pts + 1);
        self.last_pts = pts;
        let (ltr_slot, refs_ltr) = self.ltr_controls(keyframe);
        // SAFETY: the texture outlives the encode, which waits for its
        // output; the sample holds its own reference to it.
        unsafe {
            if keyframe {
                set(
                    &self.api,
                    &CODECAPI_AVEncVideoForceKeyFrame,
                    VARIANT::from(1u32),
                );
            }
            let buffer = MFCreateDXGISurfaceBuffer(
                &ID3D11Texture2D::IID,
                &texture.texture,
                texture.subresource,
                false,
            )
            .map_err(|e| backend("MFCreateDXGISurfaceBuffer", e))?;
            let sample = MFCreateSample().map_err(|e| backend("MFCreateSample", e))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| backend("AddBuffer", e))?;
            let _ = sample.SetSampleTime(pts);
            let _ = sample.SetSampleDuration(10_000_000 / i64::from(self.config.fps.max(1)));
            self.mft
                .ProcessInput(0, &sample, 0)
                .map_err(|e| backend("ProcessInput", e))?;
        }
        self.credits -= 1;
        self.pending.push_back(Meta {
            pts,
            frame_id,
            capture_ts_us,
            ltr_slot,
            refs_ltr,
        });
        loop {
            match self.next_event(deadline)? {
                METransformNeedInput => self.credits += 1,
                METransformHaveOutput => {
                    if let Some(out) = self.drain()?
                        && out.frame_id == frame_id
                    {
                        return Ok(out);
                    }
                }
                _ => {}
            }
            if !self.pending.iter().any(|m| m.frame_id == frame_id) {
                return Err(Error::FrameDropped);
            }
        }
    }

    /// A new MFT for the new size; its first frame is an IDR.
    fn reconfigure(&mut self, config: EncodeConfig) -> Result<(), Error> {
        *self = MfEncoder::new(config)?;
        Ok(())
    }

    fn temporal_layers(&self) -> u8 {
        self.layers
    }

    fn ltr(&self) -> bool {
        self.ltr.on
    }

    fn ack_ltr(&mut self, frame_id: u64) {
        if let Some(i) = self.ltr.slots.iter().position(|s| *s == Some(frame_id)) {
            self.ltr.acked[i] = true;
        }
    }

    fn refresh_ltr(&mut self) -> bool {
        // The acked slot holding the newest frame.
        let newest = (0..LTR_SLOTS)
            .filter(|&i| self.ltr.acked[i as usize])
            .max_by_key(|&i| self.ltr.slots[i as usize]);
        self.ltr.refresh = newest.filter(|_| self.ltr.on);
        self.ltr.refresh.is_some()
    }

    /// CBR's mean bitrate, which MF encoders take while streaming.
    fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        if bps == self.config.bitrate_bps {
            return Ok(());
        }
        if !set(
            &self.api,
            &CODECAPI_AVEncCommonMeanBitRate,
            VARIANT::from(bps),
        ) {
            return Err(Error::Backend("encoder refused the new bitrate".into()));
        }
        self.config.bitrate_bps = bps;
        Ok(())
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // SAFETY: plain calls; the MFT is released after.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

// ---------------- decode ----------------

/// Keeps a decoded sample, and with it its texture slice, from going back
/// to the decoder while a frame refers to it.
struct Keep(#[allow(dead_code)] IMFSample);

// SAFETY: MF samples are free threaded; this one is only held.
unsafe impl Send for Keep {}
// SAFETY: as above.
unsafe impl Sync for Keep {}

/// An H.264 decoder MFT on DXVA, or the installed HEVC one, to NV12
/// textures on the UI's device, else the shared one. It starts on the
/// first keyframe and restarts when the parameter sets change or the UI
/// replaces its device.
pub struct MfDecoder {
    kind: Kind,
    mft: Option<IMFTransform>,
    _manager: Option<IMFDXGIDeviceManager>,
    /// The device decoding now, and whether it is the UI's.
    device: Option<(Device, bool)>,
    params: Option<Vec<Vec<u8>>>,
    /// The picture size of the current output type.
    size: (u32, u32),
    /// Rising input sample times.
    pts: i64,
    readback: Readback,
}

// SAFETY: as for the encoder.
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    /// A decoder; [`Error::NoHardware`] if this device has no hardware
    /// H.264 decode.
    pub fn new() -> Result<Self, Error> {
        Self::with_kind(Kind::H264)
    }

    /// A decoder of `kind`; [`Error::NoHardware`] without a hardware path
    /// (for HEVC, the full eligibility of [`hevc_decode_probe`]).
    pub fn with_kind(kind: Kind) -> Result<Self, Error> {
        let capable = match kind {
            Kind::H264 => hardware_decode_available(),
            Kind::Hevc => hevc_decode_probe().eligible(),
        };
        if !capable {
            return Err(Error::NoHardware);
        }
        Ok(MfDecoder {
            kind,
            mft: None,
            _manager: None,
            device: None,
            params: None,
            size: (0, 0),
            pts: 0,
            readback: Readback::default(),
        })
    }

    fn open(&mut self, params: Vec<Vec<u8>>) -> Result<(), Error> {
        self.mft = None;
        self.params = None;
        self.device = None;
        let (device, on_render_device) = match render_device() {
            Some(render) => (Device::wrap(render).map_err(capture)?, true),
            None => (device()?.clone(), false),
        };
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype(self.kind),
        };
        let decoders = match self.kind {
            Kind::H264 => enumerate(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                None,
            ),
            Kind::Hevc => hevc_decoders(),
        };
        let fail = |what: &'static str| move |e| backend(what, e);
        // SAFETY: plain MFT setup; every object is owned by the decoder.
        unsafe {
            let mft: IMFTransform = decoders
                .first()
                .ok_or(Error::NoHardware)?
                .activate
                .ActivateObject()
                .map_err(fail("ActivateObject"))?;
            let attrs = mft.GetAttributes().map_err(fail("GetAttributes"))?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(Error::NoHardware);
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let manager = device_manager(&device)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .map_err(|_| Error::NoHardware)?;
            if on_render_device {
                // Output textures GPUI can sample, so it draws them with
                // no copy. A decoder that ignores this gets read back.
                if let Ok(out) = mft.GetOutputStreamAttributes(0) {
                    let _ = out.SetUINT32(
                        &MF_SA_D3D11_BINDFLAGS,
                        (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    );
                }
            }
            if let Ok(api) = mft.cast::<ICodecAPI>() {
                set(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            }
            // A placeholder size: the stream's own comes as a stream change.
            let config = EncodeConfig {
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_bps: 0,
            };
            let t = video_type(&subtype(self.kind), &config).map_err(fail("input type"))?;
            mft.SetInputType(0, &t, 0).map_err(fail("SetInputType"))?;
            let _ = self.set_output(&mft);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            self.mft = Some(mft);
            self._manager = Some(manager);
        }
        self.device = Some((device, on_render_device));
        self.params = Some(params);
        Ok(())
    }

    /// Picks the NV12 output type and notes its picture size.
    fn set_output(&mut self, mft: &IMFTransform) -> Result<(), Error> {
        // SAFETY: plain media type reads and writes.
        unsafe {
            let mut i = 0;
            while let Ok(t) = mft.GetOutputAvailableType(0, i) {
                i += 1;
                if t.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFVideoFormat_NV12) {
                    continue;
                }
                mft.SetOutputType(0, &t, 0)
                    .map_err(|e| backend("SetOutputType", e))?;
                let packed = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                self.size = ((packed >> 32) as u32, packed as u32);
                let mut aperture = MFVideoArea::default();
                let bytes = std::slice::from_raw_parts_mut(
                    (&raw mut aperture).cast::<u8>(),
                    size_of::<MFVideoArea>(),
                );
                if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
                    .is_ok()
                    && aperture.Area.cx > 0
                    && aperture.Area.cy > 0
                {
                    self.size = (aperture.Area.cx as u32, aperture.Area.cy as u32);
                }
                return Ok(());
            }
        }
        Err(Error::Backend("decoder offers no NV12 output".into()))
    }

    /// A decoded sample as a frame: its texture slice, kept alive, and, if
    /// GPUI can't draw it with no copy, the BGRA readback `img()` draws.
    fn frame(&mut self, sample: IMFSample) -> Result<GpuFrame, Error> {
        // SAFETY: plain reads; the texture is AddRef'd by `GetResource`.
        let (texture, subresource) = unsafe {
            let buffer = sample
                .GetBufferByIndex(0)
                .map_err(|e| backend("decoded buffer", e))?;
            // Not a texture: the decoder fell back to software.
            let dxgi: IMFDXGIBuffer = buffer.cast().map_err(|_| Error::NoHardware)?;
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)
                .map_err(|e| backend("decoded texture", e))?;
            let texture = ID3D11Texture2D::from_raw(raw);
            let subresource = dxgi
                .GetSubresourceIndex()
                .map_err(|e| backend("decoded slice", e))?;
            (texture, subresource)
        };
        let texture = Texture {
            texture,
            subresource,
            size: self.size,
            keep: Some(Arc::new(Keep(sample))),
        };
        let (device, on_render_device) = self
            .device
            .as_ref()
            .ok_or_else(|| Error::Backend("decoder has no device".into()))?;
        let image = match present(*on_render_device, sampleable_nv12(&texture.texture)) {
            Present::ZeroCopy => None,
            Present::Readback => Some(Arc::new(
                self.readback.read(device, &texture).map_err(capture)?,
            )),
        };
        Ok(GpuFrame::Native(Frame {
            texture,
            frame_id: 0,
            capture_ts_us: 0,
            image,
        }))
    }
}

impl Decoder for MfDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error> {
        let (params, annexb) = match self.kind {
            Kind::H264 => {
                let u = unpack(data)?;
                (
                    u.params.map(|p| p.sps.into_iter().chain(p.pps).collect()),
                    u.annexb,
                )
            }
            Kind::Hevc => {
                let u = hevc::unpack(data)?;
                (
                    u.params
                        .map(|p| p.vps.into_iter().chain(p.sps).chain(p.pps).collect()),
                    u.annexb,
                )
            }
        };
        // The UI replaced its device (or lent one late): start over on it
        // at the next keyframe.
        if let Some((device, _)) = &self.device
            && must_move(&device.device, render_device().as_ref())
        {
            self.mft = None;
            self._manager = None;
            self.device = None;
            self.params = None;
        }
        if let Some(params) = params
            && self.params.as_ref() != Some(&params)
        {
            self.open(params)?;
        }
        let mft = self.mft.clone().ok_or(Error::NeedKeyframe)?;
        // SAFETY: the input buffer is filled while locked; the sample is
        // released once MF has taken it.
        unsafe {
            let fail = |what: &'static str| move |e| backend(what, e);
            let len = annexb.len() as u32;
            let buffer = MFCreateMemoryBuffer(len).map_err(fail("MFCreateMemoryBuffer"))?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).map_err(fail("Lock"))?;
            std::ptr::copy_nonoverlapping(annexb.as_ptr(), ptr, annexb.len());
            buffer.Unlock().map_err(fail("Unlock"))?;
            buffer
                .SetCurrentLength(len)
                .map_err(fail("SetCurrentLength"))?;
            let sample = MFCreateSample().map_err(fail("MFCreateSample"))?;
            sample.AddBuffer(&buffer).map_err(fail("AddBuffer"))?;
            self.pts += 1;
            let _ = sample.SetSampleTime(self.pts);
            mft.ProcessInput(0, &sample, 0)
                .map_err(fail("ProcessInput"))?;
        }
        let mut last = None;
        loop {
            match process_output(&mft) {
                Ok(Some(sample)) => last = Some(sample),
                Ok(None) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e)
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                        || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET =>
                {
                    self.set_output(&mft)?
                }
                Err(e) => return Err(backend("ProcessOutput", e)),
            }
        }
        let sample = last.ok_or_else(|| Error::Backend("decoder gave no image".into()))?;
        self.frame(sample)
    }
}

/// Whether GPUI can sample a texture as NV12 planes.
fn sampleable_nv12(texture: &ID3D11Texture2D) -> bool {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: a valid texture.
    unsafe { texture.GetDesc(&mut desc) };
    desc.Format == DXGI_FORMAT_NV12 && desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        if let Some(mft) = &self.mft
            && let Ok(shutdown) = mft.cast::<IMFShutdown>()
        {
            // SAFETY: a plain call.
            let _ = unsafe { shutdown.Shutdown() };
        }
    }
}
