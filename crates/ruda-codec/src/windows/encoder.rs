//! The hardware encoder MFT.

use super::{
    ENCODE_TIMEOUT, SPIN, backend, device, device_manager, hardware_encoders, process_output,
    sample_bytes, set, subtype, video_type,
};
use crate::annexb::{Packed, Packetizer};
use crate::settings::{Recorder, announce};
use crate::{EncodeConfig, EncodedFrame, Encoder, Error, GpuFrame};
use crate::{Kind, hevc};
use ruda_capture::windows::Frame;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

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
            let cap = config
                .max_qp
                .map_or_else(String::new, |q| format!(", max QP {q}"));
            let mut rec = Recorder::new(format!("{} ({kind:?}{cap})", mft.name));
            // Before the media types, as some MFTs read them only then.
            let ok = set(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            rec.set("low latency mode", ok);
            let ok = set(
                &api,
                &CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            );
            rec.set("CBR rate control", ok);
            let ok = set(
                &api,
                &CODECAPI_AVEncCommonMeanBitRate,
                VARIANT::from(config.bitrate_bps),
            );
            rec.set("mean bitrate", ok);
            let ok = set(
                &api,
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                VARIANT::from(0u32),
            );
            rec.set("no B pictures", ok);
            // Infinite GOP: IDRs only when asked. An explicit length, as 0
            // lets the encoder choose its own; a driver that refuses it
            // gets 0, as before.
            rec.gop(|len| set(&api, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(len)));
            // Two temporal layers where the MFT has them (NVIDIA does);
            // elsewhere one layer, and deadline drops do the rest.
            let two_layers = set(
                &api,
                &CODECAPI_AVEncVideoTemporalLayerCount,
                VARIANT::from(2u32),
            );
            rec.set("temporal layers", two_layers);
            let layers = if two_layers { 2 } else { 1 };
            // LTR with acks where the MFT has it: two slots, trust mode 1
            // (the app says which acked slot a frame may refer to).
            let ltr = if kind == Kind::H264 {
                let on = set(
                    &api,
                    &CODECAPI_AVEncVideoLTRBufferControl,
                    VARIANT::from((1u32 << 16) | LTR_SLOTS),
                );
                rec.set("long-term references", on);
                Ltr {
                    on,
                    ..Ltr::default()
                }
            } else {
                Ltr::default()
            };
            // Optional, and before the media types: a driver that refuses
            // it keeps encoding without a cap, and the refusal is logged.
            if let Some(qp) = config.max_qp {
                let ok = set(
                    &api,
                    &CODECAPI_AVEncVideoMaxQP,
                    VARIANT::from(u32::from(qp)),
                );
                rec.set("max QP", ok);
            }
            announce(rec.finish());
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
        let Some(Frame {
            texture,
            frame_id,
            capture_ts_us,
            ..
        }) = frame.into_native()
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
        *self = MfEncoder::with_kind(config, config.kind)?;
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
