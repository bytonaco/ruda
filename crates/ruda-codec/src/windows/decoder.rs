//! The decoder MFT on DXVA.

use super::{
    backend, capture, device, device_manager, enumerate, hardware_decode_available,
    hevc_decode_probe, hevc_decoders, process_output, set, subtype, video_type,
};
use crate::annexb::unpack;
use crate::present::{Present, must_move, present};
use crate::{Decoder, EncodeConfig, Error, GpuFrame};
use crate::{Kind, hevc};
use ruda_capture::windows::{Device, Frame, Readback, Texture, render_device};
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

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
                kind: Kind::H264,
                max_qp: None,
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
