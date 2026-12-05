//! PROTOTYPE (Windows): Media Foundation HW H.264/HEVC encode (async MFT on D3D11, low-latency,
//! two temporal layers, infinite GOP) and MF decode (DXVA) to NV12 textures.
//! Wire format matches the macOS loop: param sets raw, access unit AVCC with 4-byte lengths.

use crate::common::*;
use crate::wd3d::*;
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

pub struct Encoded {
    pub id: u64,
    pub key: bool,
    pub droppable: bool,
    pub temporal_id: i32,
    pub params: Vec<Vec<u8>>,
    pub au: Vec<u8>,
    pub capture_us: u64,
    pub encoded_us: u64,
    pub bar: BarLayout,
    pub draw_to_capture_ms: f32,
}

#[derive(Clone, Copy)]
pub struct FrameMeta {
    pub capture_us: u64,
    pub bar: BarLayout,
    pub draw_to_capture_ms: f32,
}

/// COM + MF for the calling worker thread (MTA). On the main thread use `mf_init_main` instead:
/// GPUI needs the main thread as an OLE STA.
pub fn mf_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).expect("MFStartup");
    }
}

/// Keeps a process-wide MTA alive (so uninitialised threads, incl. main before GPUI starts, use the
/// implicit MTA) and starts MF without touching the main thread's apartment.
pub fn mf_init_main() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let _ = tx.send(());
        loop {
            std::thread::park();
        }
    });
    let _ = rx.recv();
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).expect("MFStartup") };
}

// ---------------- MFT enumeration ----------------

pub struct MftInfo {
    pub activate: IMFActivate,
    pub name: String,
    /// PCI vendor id from MFT_ENUM_HARDWARE_VENDOR_ID_Attribute ("VEN_10DE"), hardware MFTs only
    pub vendor: Option<u32>,
    pub hardware: bool,
}

pub fn enum_mfts(category: GUID, flags: MFT_ENUM_FLAG, input: Option<GUID>, output: Option<GUID>) -> Vec<MftInfo> {
    unsafe {
        let it = input.map(|g| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: g });
        let ot = output.map(|g| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: g });
        let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        if MFTEnumEx(
            category,
            flags,
            it.as_ref().map(|t| t as *const _),
            ot.as_ref().map(|t| t as *const _),
            &mut arr,
            &mut n,
        )
        .is_err()
        {
            return vec![];
        }
        let mut v = vec![];
        for i in 0..n as usize {
            let Some(a) = std::ptr::read(arr.add(i)) else { continue };
            let name = attr_string(&a, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_else(|| "?".into());
            let vendor = attr_string(&a, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("VEN_"), 16).ok());
            v.push(MftInfo { name, vendor, hardware: vendor.is_some(), activate: a });
        }
        CoTaskMemFree(Some(arr as _));
        v
    }
}

fn attr_string(a: &IMFAttributes, k: &GUID) -> Option<String> {
    unsafe {
        let n = a.GetStringLength(k).ok()?;
        let mut buf = vec![0u16; n as usize + 1];
        a.GetString(k, &mut buf, None).ok()?;
        Some(wstr(&buf))
    }
}

// ---------------- codec API helpers ----------------

pub fn cap_set(api: &ICodecAPI, name: &str, k: &GUID, v: VARIANT, log: bool) -> bool {
    unsafe {
        let sup = api.IsSupported(k).is_ok();
        let r = api.SetValue(k, &v);
        if log {
            match &r {
                Ok(()) => println!("  [enc] {name}: ok{}", if sup { "" } else { " (IsSupported said no)" }),
                Err(e) => println!("  [enc] {name}: REJECTED{} {e}", if sup { "" } else { " (unsupported)" }),
            }
        }
        r.is_ok()
    }
}

pub fn cap_range(api: &ICodecAPI, k: &GUID) -> Option<String> {
    unsafe {
        let (mut a, mut b, mut c) = (VARIANT::default(), VARIANT::default(), VARIANT::default());
        api.GetParameterRange(k, &mut a, &mut b, &mut c).ok()?;
        Some(format!("{a}..{b} step {c}"))
    }
}

pub fn cap_get(api: &ICodecAPI, k: &GUID) -> Option<String> {
    unsafe { api.GetValue(k).ok().map(|v| v.to_string()) }
}

fn video_type(sub: &GUID, w: u32, h: u32, fps: u32) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1u64 << 32 | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(t)
    }
}

fn dxgi_manager(d3d: &D3D) -> windows::core::Result<IMFDXGIDeviceManager> {
    unsafe {
        let mut token = 0u32;
        let mut m = None;
        MFCreateDXGIDeviceManager(&mut token, &mut m)?;
        let m = m.unwrap();
        m.ResetDevice(&d3d.device, token)?;
        Ok(m)
    }
}

// ---------------- encoder ----------------

pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bps: u32,
    pub hevc: bool,
    pub temporal_layers: u32,
    pub log: bool,
}

/// Creates and configures a HW encoder MFT for `d3d`'s adapter. Returns (mft, codec api, name).
pub fn open_encoder(d3d: &D3D, cfg: &EncoderConfig) -> anyhow::Result<(IMFTransform, ICodecAPI, String)> {
    unsafe {
        let sub = if cfg.hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
        let list = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(MFVideoFormat_NV12),
            Some(sub),
        );
        let want = std::env::var("ENCODER").ok().map(|s| s.to_lowercase());
        let info = list
            .iter()
            .find(|m| want.as_ref().is_some_and(|w| m.name.to_lowercase().contains(w)))
            .or_else(|| list.iter().find(|m| m.vendor == Some(d3d.vendor)))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no HW {} encoder MFT for {} (found: {})",
                    if cfg.hevc { "HEVC" } else { "H.264" },
                    d3d.adapter_name,
                    list.iter().map(|m| m.name.clone()).collect::<Vec<_>>().join(", ")
                )
            })?;
        let name = info.name.clone();
        let mft: IMFTransform = info.activate.ActivateObject()?;
        let attrs = mft.GetAttributes()?;
        let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        let mgr = dxgi_manager(d3d)?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;
        std::mem::forget(mgr);
        let api: ICodecAPI = mft.cast()?;
        let log = cfg.log;
        if log {
            println!("encoder: {name} {}x{} @{} {} kbps {}", cfg.width, cfg.height, cfg.fps, cfg.bps / 1000, if cfg.hevc { "HEVC" } else { "H.264" });
        }
        // Settings that must precede media types.
        let ll = std::env::var("LL").map(|v| v != "0").unwrap_or(true);
        cap_set(&api, &format!("AVLowLatencyMode={ll}"), &CODECAPI_AVLowLatencyMode, VARIANT::from(ll), log);
        let rc = std::env::var("RC").ok().and_then(|v| v.parse().ok()).unwrap_or(eAVEncCommonRateControlMode_CBR.0 as u32);
        cap_set(&api, &format!("AVEncCommonRateControlMode={rc}"), &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(rc), log);
        cap_set(&api, "AVEncCommonMeanBitRate", &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(cfg.bps), log);
        cap_set(&api, "AVEncMPVDefaultBPictureCount=0", &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32), log);
        let gop = std::env::var("GOP").ok().and_then(|v| v.parse().ok()).unwrap_or(0u32);
        cap_set(&api, &format!("AVEncMPVGOPSize={gop}"), &CODECAPI_AVEncMPVGOPSize, VARIANT::from(gop), log);
        if cfg.temporal_layers > 1 {
            if log {
                println!("  [enc] AVEncVideoTemporalLayerCount range: {}", cap_range(&api, &CODECAPI_AVEncVideoTemporalLayerCount).unwrap_or("-".into()));
            }
            cap_set(&api, &format!("AVEncVideoTemporalLayerCount={}", cfg.temporal_layers), &CODECAPI_AVEncVideoTemporalLayerCount, VARIANT::from(cfg.temporal_layers), log);
        }
        if log {
            // LTR is only probed here, not driven (needs frame-ack plumbing), as on macOS.
            println!("  [enc] supports AVEncVideoLTRBufferControl: {} range {}", api.IsSupported(&CODECAPI_AVEncVideoLTRBufferControl).is_ok(), cap_range(&api, &CODECAPI_AVEncVideoLTRBufferControl).unwrap_or("-".into()));
            println!("  [enc] supports AVEncVideoMarkLTRFrame: {}  UseLTRFrame: {}", api.IsSupported(&CODECAPI_AVEncVideoMarkLTRFrame).is_ok(), api.IsSupported(&CODECAPI_AVEncVideoUseLTRFrame).is_ok());
        }

        let out = video_type(&sub, cfg.width, cfg.height, cfg.fps)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bps)?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, if cfg.hevc { eAVEncH265VProfile_Main_420_8.0 as u32 } else { eAVEncH264VProfile_High.0 as u32 })?;
        mft.SetOutputType(0, &out, 0)?;
        let inp = video_type(&MFVideoFormat_NV12, cfg.width, cfg.height, cfg.fps)?;
        mft.SetInputType(0, &inp, 0)?;
        if log {
            for (n, k) in [
                ("AVLowLatencyMode", CODECAPI_AVLowLatencyMode),
                ("AVEncCommonRateControlMode", CODECAPI_AVEncCommonRateControlMode),
                ("AVEncMPVGOPSize", CODECAPI_AVEncMPVGOPSize),
                ("AVEncVideoTemporalLayerCount", CODECAPI_AVEncVideoTemporalLayerCount),
                ("AVEncVideoMaxNumRefFrame", CODECAPI_AVEncVideoMaxNumRefFrame),
            ] {
                println!("  [enc] readback {n} = {}", cap_get(&api, &k).unwrap_or("-".into()));
            }
        }
        Ok((mft, api, name))
    }
}

struct EncState {
    credits: u32,
    pending: Option<(IMFSample, FrameMeta, bool)>,
}

pub struct Encoder {
    mft: Sx<IMFTransform>,
    api: Sx<ICodecAPI>,
    state: Mutex<EncState>,
    metas: Mutex<VecDeque<(i64, FrameMeta)>>,
    pub name: String,
    pub busy_drops: std::sync::atomic::AtomicU64,
}

impl Encoder {
    pub fn new(d3d: &D3D, cfg: EncoderConfig, sink: Box<dyn Fn(Encoded) + Send>) -> anyhow::Result<Arc<Self>> {
        let hevc = cfg.hevc;
        let (mft, api, name) = open_encoder(d3d, &cfg)?;
        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        let enc = Arc::new(Encoder {
            mft: Sx(mft),
            api: Sx(api),
            state: Mutex::new(EncState { credits: 0, pending: None }),
            metas: Mutex::new(VecDeque::new()),
            name,
            busy_drops: Default::default(),
        });
        let e = enc.clone();
        std::thread::Builder::new().name("mf-enc-events".into()).spawn(move || {
            mf_init();
            let evgen: IMFMediaEventGenerator = e.mft.0.cast().unwrap();
            loop {
                let ev = match unsafe { evgen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) } {
                    Ok(ev) => ev,
                    Err(err) => {
                        eprintln!("encoder GetEvent: {err}");
                        return;
                    }
                };
                match unsafe { ev.GetType() }.unwrap_or(0) {
                    601 => {
                        // METransformNeedInput
                        let mut st = e.state.lock().unwrap();
                        if let Some((s, m, k)) = st.pending.take() {
                            e.feed(s, m, k);
                        } else {
                            st.credits += 1;
                        }
                    }
                    602 => {
                        // METransformHaveOutput
                        if let Err(err) = e.drain(hevc, &sink) {
                            eprintln!("encoder output: {err:#}");
                        }
                    }
                    _ => {}
                }
            }
        })?;
        Ok(enc)
    }

    fn feed(&self, s: IMFSample, m: FrameMeta, key: bool) {
        unsafe {
            if key {
                let _ = self.api.0.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
            }
            let pts = s.GetSampleTime().unwrap_or(0);
            self.metas.lock().unwrap().push_back((pts, m));
            if let Err(e) = self.mft.0.ProcessInput(0, &s, 0) {
                eprintln!("ProcessInput: {e}");
            }
        }
    }

    /// Queue one NV12 texture. If the MFT has not asked for input yet, the previous pending frame is replaced.
    pub fn encode(&self, tex: &ID3D11Texture2D, meta: FrameMeta, force_key: bool, fps: u32) {
        unsafe {
            let Ok(buf) = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false) else { return };
            let Ok(s) = MFCreateSample() else { return };
            let _ = s.AddBuffer(&buf);
            let _ = s.SetSampleTime(meta.capture_us as i64 * 10);
            let _ = s.SetSampleDuration(10_000_000 / fps as i64);
            let mut st = self.state.lock().unwrap();
            if st.credits > 0 {
                st.credits -= 1;
                self.feed(s, meta, force_key);
            } else {
                let old = st.pending.replace((s, meta, force_key));
                if let Some((_, _, k)) = old {
                    self.busy_drops.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if k {
                        // keep the keyframe request
                        st.pending.as_mut().unwrap().2 = true;
                    }
                }
            }
        }
    }

    fn drain(&self, hevc: bool, sink: &Box<dyn Fn(Encoded) + Send>) -> anyhow::Result<()> {
        unsafe {
            let info = self.mft.0.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
            let sample = if provides {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(4 << 20))?)?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
            let mut status = 0u32;
            let r = self.mft.0.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            ManuallyDrop::drop(&mut out[0].pEvents);
            if let Err(e) = r {
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    let t = self.mft.0.GetOutputAvailableType(0, 0)?;
                    self.mft.0.SetOutputType(0, &t, 0)?;
                    return Ok(());
                }
                anyhow::bail!("ProcessOutput {e}");
            }
            let Some(sample) = sample else { return Ok(()) };
            let pts = sample.GetSampleTime().unwrap_or(0);
            let encoded_us = now_us();
            let meta = {
                let mut q = self.metas.lock().unwrap();
                let mut m = None;
                while let Some((p, mm)) = q.pop_front() {
                    if p == pts {
                        m = Some(mm);
                        break;
                    }
                    if p > pts {
                        q.push_front((p, mm));
                        break;
                    }
                }
                m.unwrap_or(FrameMeta { capture_us: (pts / 10) as u64, bar: BarLayout::default(), draw_to_capture_ms: -1.0 })
            };
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            let annexb = std::slice::from_raw_parts(p, len as usize).to_vec();
            buf.Unlock()?;
            let clean = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let mut a = annexb_to_avcc(&annexb, hevc);
            a.key |= clean && !a.params.is_empty();
            sink(Encoded {
                id: 0,
                key: a.key,
                droppable: a.droppable,
                temporal_id: a.temporal_id,
                params: a.params,
                au: a.au,
                capture_us: meta.capture_us,
                encoded_us,
                bar: meta.bar,
                draw_to_capture_ms: meta.draw_to_capture_ms,
            });
            Ok(())
        }
    }
}

// ---------------- bitstream ----------------

pub fn split_annexb(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut v = vec![];
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { b.len() };
        while e > s && b[e - 1] == 0 {
            e -= 1; // trailing zero of a 4-byte start code
        }
        if e > s {
            v.push(&b[s..e]);
        }
    }
    v
}

pub struct Avcc {
    pub key: bool,
    pub droppable: bool,
    pub temporal_id: i32,
    pub params: Vec<Vec<u8>>,
    pub au: Vec<u8>,
}

pub fn annexb_to_avcc(b: &[u8], hevc: bool) -> Avcc {
    let mut r = Avcc { key: false, droppable: true, temporal_id: -1, params: vec![], au: vec![] };
    let mut slices = 0;
    for nal in split_annexb(b) {
        if hevc {
            let t = (nal[0] >> 1) & 0x3f;
            let tid = (nal.get(1).copied().unwrap_or(1) & 7) as i32 - 1;
            match t {
                32..=34 => {
                    r.params.push(nal.to_vec());
                    continue;
                }
                35 => continue, // AUD
                0..=31 => {
                    slices += 1;
                    r.temporal_id = r.temporal_id.max(tid);
                    if (16..=21).contains(&t) {
                        r.key = true;
                    }
                    // sub-layer non-reference pictures: even types below 16
                    if !(t < 16 && t % 2 == 0) {
                        r.droppable = false;
                    }
                }
                _ => {}
            }
        } else {
            let t = nal[0] & 0x1f;
            match t {
                7 | 8 => {
                    r.params.push(nal.to_vec());
                    continue;
                }
                9 => continue, // AUD
                14 | 20 => {
                    // SVC prefix / extension: read temporal_id, then strip
                    if nal.len() > 3 && nal[1] & 0x80 != 0 {
                        r.temporal_id = r.temporal_id.max(((nal[3] >> 5) & 7) as i32);
                    }
                    continue;
                }
                1 | 5 => {
                    slices += 1;
                    if t == 5 {
                        r.key = true;
                    }
                    if (nal[0] >> 5) & 3 != 0 {
                        r.droppable = false;
                    }
                }
                _ => {}
            }
        }
        r.au.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        r.au.extend_from_slice(nal);
    }
    if slices == 0 || r.key {
        r.droppable = false;
    }
    r
}

pub fn avcc_to_annexb(params: &[Vec<u8>], au: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(au.len() + 64);
    for p in params {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(p);
    }
    let mut o = 0;
    while o + 4 <= au.len() {
        let l = u32::from_be_bytes(au[o..o + 4].try_into().unwrap()) as usize;
        o += 4;
        if o + l > au.len() {
            break;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&au[o..o + l]);
        o += l;
    }
    out
}

// ---------------- decoder ----------------

pub struct Decoded {
    pub _sample: IMFSample, // keeps the decoder's texture alive
    pub tex: ID3D11Texture2D,
    pub slice: u32,
}
unsafe impl Send for Decoded {}
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

pub struct Decoder {
    d3d: D3D,
    mft: Option<IMFTransform>,
    hevc: bool,
    pub name: String,
    pub dxva: bool,
    log: bool,
}
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(d3d: &D3D, log: bool) -> Self {
        Decoder { d3d: d3d.clone(), mft: None, hevc: false, name: String::new(), dxva: false, log }
    }

    fn open(&mut self, hevc: bool) -> anyhow::Result<()> {
        unsafe {
            let sub = if hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
            let list = enum_mfts(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(sub), None);
            let info = list.first().ok_or_else(|| anyhow::anyhow!("no {} decoder MFT installed", if hevc { "HEVC" } else { "H.264" }))?;
            let mft: IMFTransform = info.activate.ActivateObject()?;
            let attrs = mft.GetAttributes()?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let d3d_aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0;
            let mgr = dxgi_manager(&self.d3d)?;
            self.dxva = d3d_aware && mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize).is_ok();
            std::mem::forget(mgr);
            if let Ok(api) = mft.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            }
            use anyhow::Context as _;
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &sub)?;
            // The HEVC Store decoder derives an incomplete output type (no frame rate etc.) from a bare
            // input type; describe it fully. The real size arrives as MF_E_TRANSFORM_STREAM_CHANGE.
            inp.SetUINT64(&MF_MT_FRAME_SIZE, 1920u64 << 32 | 1080)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, 30u64 << 32 | 1)?;
            inp.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1u64 << 32 | 1)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &inp, 0).context("SetInputType")?;
            // the HEVC Store decoder offers no typed output until it has parsed a VPS/SPS:
            // then ProcessOutput says TYPE_NOT_SET / STREAM_CHANGE and we set NV12 there
            if let Err(e) = set_nv12_output(&mft) {
                if self.log {
                    println!("decoder: no NV12 output before data ({e:#}); will set it on first output");
                    let mut i = 0;
                    while let Ok(t) = mft.GetOutputAvailableType(0, i) {
                        let sub = t.GetGUID(&MF_MT_SUBTYPE).ok();
                        let fs = t.GetUINT64(&MF_MT_FRAME_SIZE).ok().map(|v| (v >> 32, v & 0xffff_ffff));
                        println!("  output type {i}: subtype {sub:?} size {fs:?}");
                        i += 1;
                    }
                    if i == 0 {
                        println!("  (no output types offered)");
                    }
                }
            }
            // optional hints; they fail until an output type exists (HEVC Store decoder)
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            self.name = info.name.clone();
            if self.log {
                println!("decoder ready: {} ({}, dxva={})", self.name, if hevc { "HEVC" } else { "H.264" }, self.dxva);
            }
            self.mft = Some(mft);
            self.hevc = hevc;
            Ok(())
        }
    }

    pub fn decode(&mut self, params: &[Vec<u8>], au: &[u8], hevc: bool) -> anyhow::Result<Option<Decoded>> {
        if self.mft.is_none() || self.hevc != hevc {
            if params.is_empty() {
                return Ok(None);
            }
            self.open(hevc)?;
        }
        let mft = self.mft.as_ref().unwrap();
        unsafe {
            let data = avcc_to_annexb(params, au);
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(now_us() as i64 * 10)?;
            mft.ProcessInput(0, &s, 0)?;
            let mut last = None;
            loop {
                let info = mft.GetOutputStreamInfo(0)?;
                let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
                let sample = if provides {
                    None
                } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
                    Some(s)
                };
                let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(sample), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0u32;
                let r = mft.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                ManuallyDrop::drop(&mut out[0].pEvents);
                match r {
                    Ok(()) => {
                        let Some(sample) = sample else { continue };
                        let mb = sample.GetBufferByIndex(0)?;
                        let dx: IMFDXGIBuffer = mb.cast().map_err(|_| anyhow::anyhow!("decoder output is not a D3D11 texture (no DXVA)"))?;
                        let mut raw = std::ptr::null_mut();
                        dx.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
                        let tex = ID3D11Texture2D::from_raw(raw);
                        let slice = dx.GetSubresourceIndex()?;
                        last = Some(Decoded { _sample: sample, tex, slice });
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET => {
                        set_nv12_output(mft)?
                    }
                    Err(e) => anyhow::bail!("decoder ProcessOutput {e}"),
                }
            }
            Ok(last)
        }
    }
}

fn set_nv12_output(mft: &IMFTransform) -> anyhow::Result<()> {
    unsafe {
        let mut i = 0;
        while let Ok(t) = mft.GetOutputAvailableType(0, i) {
            if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                mft.SetOutputType(0, &t, 0)?;
                return Ok(());
            }
            i += 1;
        }
        anyhow::bail!("decoder offers no NV12 output")
    }
}
