//! Fake codec: the "bitstream" is the frame's id, capture time, layer,
//! keyframe flag, LTR mark and the LTR frame an LTR-P frame refers to, so a
//! decoder can read back exactly what was encoded and refuse an LTR-P
//! frame whose LTR frame it never decoded.

use ruda_capture::fake::FakeFaults;

use crate::{Decoder, EncodeConfig, EncodedFrame, Encoder, Error, GpuFrame, Kind};

const MAGIC: &[u8; 4] = b"FAKE";
/// HEVC's "bitstream": a decoder of the other codec refuses it.
const MAGIC_HEVC: &[u8; 4] = b"FAKH";

fn magic(kind: Kind) -> &'static [u8; 4] {
    match kind {
        Kind::H264 => MAGIC,
        Kind::Hevc => MAGIC_HEVC,
    }
}
const LEN: usize = 4 + 8 + 8 + 1 + 1 + 1 + 8;
const KEYFRAME_AT: usize = 21;
const LTR_MARK_AT: usize = 22;
const LTR_REF_AT: usize = 23;
/// `LTR_REF_AT` of a frame that refers to no LTR frame.
const NO_LTR_REF: u64 = u64::MAX;

/// An IDR made under a max QP, in average frames of the bitrate.
const CAPPED_IDR_FRAMES: u64 = 15;

/// An LTR-capable fake encoder marks the IDR, every recovery frame and
/// every this many frames after either as a long-term reference.
pub const LTR_EVERY: u64 = 8;

/// A configured fake encoder has refined a picture it was given this many
/// times in a row after the first, with no IDR between: from then on its
/// frames of that picture are tiny, as a real encoder's are once quality
/// stops improving. A [dense](FakeFaults::set_dense) picture never gets
/// there.
pub const CONVERGE_AFTER: u64 = 8;

/// Two temporal layers: base on every other frame, counted from each IDR.
/// Opened with a config, it pads frames so a bandwidth-capped link feels
/// the bitrate: base frames carry 60% of it, enhancement frames 40%. Only
/// repeats of a converged picture (see [`CONVERGE_AFTER`]) go unpadded.
#[derive(Default)]
pub struct FakeEncoder {
    kind: Kind,
    since_keyframe: u64,
    /// (bits per second, frames per second)
    rate: Option<(u32, u32)>,
    /// The config had a max QP: IDRs are much larger.
    capped: bool,
    ltr: bool,
    /// LTR frames since the last IDR that every Viewer acked.
    acked: Vec<u64>,
    /// The next frame refers to an acked LTR frame.
    refresh: bool,
    faults: FakeFaults,
    device: u64,
    /// The picture last encoded, and how many times in a row it was
    /// encoded again since it was new or an IDR.
    picture: Option<(u64, u64)>,
}

impl FakeEncoder {
    pub fn new(config: EncodeConfig) -> Self {
        Self::with_faults(Some(config), FakeFaults::new())
    }

    /// An encoder that fails as `faults` scripts.
    pub fn with_faults(config: Option<EncodeConfig>, faults: FakeFaults) -> Self {
        FakeEncoder {
            kind: Kind::H264,
            since_keyframe: 0,
            rate: config.map(|c| (c.bitrate_bps, c.fps.max(1))),
            capped: config.is_some_and(|c| c.max_qp.is_some()),
            device: faults.device(),
            faults,
            ltr: false,
            acked: Vec::new(),
            refresh: false,
            picture: None,
        }
    }

    /// Marks LTR frames and recovers from acked ones.
    pub fn with_ltr(mut self) -> Self {
        self.ltr = true;
        self
    }
}

impl FakeEncoder {
    /// The same encoder making `kind`.
    pub fn of_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// An encoder of `kind`.
    pub fn with_kind(config: EncodeConfig, kind: Kind) -> Self {
        FakeEncoder {
            kind,
            ..Self::new(config)
        }
    }
}

impl Encoder for FakeEncoder {
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, Error> {
        if self.faults.is_lost(self.device) {
            return Err(Error::DeviceLost("fake device lost".into()));
        }
        if self.faults.take_encode_failure() {
            return Err(Error::Backend("fake encoder error".into()));
        }
        if self.faults.take_encode_drop() {
            return Err(Error::FrameDropped);
        }
        let (Some((frame_id, capture_ts_us)), Some(picture)) =
            (frame.as_fake(), frame.fake_picture())
        else {
            return Err(Error::Backend("not a fake frame".into()));
        };
        let again = match self.picture {
            Some((last, n)) if last == picture && !keyframe => n + 1,
            _ => 0,
        };
        self.picture = Some((picture, again));
        let converged = again >= CONVERGE_AFTER && !self.faults.dense();
        if keyframe {
            self.since_keyframe = 0;
            self.acked.clear();
        }
        let refs_ltr = !keyframe && std::mem::take(&mut self.refresh);
        // The newest acked LTR frame.
        let ltr_ref = refs_ltr.then(|| self.acked.iter().max().copied()).flatten();
        if refs_ltr {
            // An LTR-P frame restarts the pattern on the base layer.
            self.since_keyframe = 0;
        }
        let ltr_mark = self.ltr && self.since_keyframe.is_multiple_of(LTR_EVERY);
        let layer = (self.since_keyframe % 2) as u8;
        self.since_keyframe += 1;
        let mut data = Vec::with_capacity(LEN);
        data.extend(magic(self.kind));
        data.extend(frame_id.to_le_bytes());
        data.extend(capture_ts_us.to_le_bytes());
        data.push(layer);
        data.push(u8::from(keyframe));
        data.push(u8::from(ltr_mark));
        data.extend(ltr_ref.unwrap_or(NO_LTR_REF).to_le_bytes());
        if let Some((bps, fps)) = self.rate
            && !converged
        {
            // Base frames carry 60% of the bitrate on half the frames.
            let share = if layer == 0 { 6 } else { 4 };
            let bytes = u64::from(bps) / 8 * share * 2 / 10 / u64::from(fps)
                * self.faults.size_halves(frame_id)
                / 2;
            // A max QP keeps the first frame of a page of text sharp: about
            // 15 frames' worth at the bitrate (316 KB at 5 Mbps, 30 fps). A
            // scripted size wins over it.
            let frames = match u64::from(self.faults.keyframe_frames()) {
                0 if self.capped => CAPPED_IDR_FRAMES,
                n => n,
            };
            let bytes = if keyframe && frames > 0 {
                u64::from(bps) / 8 * frames / u64::from(fps)
            } else {
                bytes
            };
            data.resize((bytes as usize).max(LEN), 0);
        }
        Ok(EncodedFrame {
            frame_id,
            capture_ts_us,
            layer,
            keyframe,
            ltr_mark,
            refs_ltr,
            data,
            ..Default::default()
        })
    }

    fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        if let Some((rate, _)) = &mut self.rate {
            *rate = bps;
        }
        Ok(())
    }

    fn reconfigure(&mut self, config: EncodeConfig) -> Result<(), Error> {
        if self.faults.take_reconfigure_failure() {
            return Err(Error::Backend("fake reconfigure error".into()));
        }
        self.since_keyframe = 0;
        self.kind = config.kind;
        self.rate = Some((config.bitrate_bps, config.fps.max(1)));
        self.capped = config.max_qp.is_some();
        Ok(())
    }

    fn temporal_layers(&self) -> u8 {
        2
    }

    fn ltr(&self) -> bool {
        self.ltr
    }

    fn ack_ltr(&mut self, frame_id: u64) {
        if self.ltr && !self.acked.contains(&frame_id) {
            self.acked.push(frame_id);
        }
    }

    fn refresh_ltr(&mut self) -> bool {
        self.refresh = !self.acked.is_empty();
        self.refresh
    }
}

/// Refuses delta frames until it has seen a keyframe.
#[derive(Default)]
pub struct FakeDecoder {
    kind: Kind,
    has_reference: bool,
    /// LTR frames decoded since the last keyframe.
    ltrs: Vec<u64>,
    faults: FakeFaults,
    device: u64,
}

impl FakeDecoder {
    /// A decoder that fails as `faults` scripts.
    pub fn with_faults(faults: FakeFaults) -> Self {
        FakeDecoder {
            kind: Kind::H264,
            has_reference: false,
            ltrs: Vec::new(),
            device: faults.device(),
            faults,
        }
    }
}

impl FakeDecoder {
    /// The same decoder reading `kind`.
    pub fn of_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// A decoder of `kind`.
    pub fn with_kind(kind: Kind) -> Self {
        FakeDecoder {
            kind,
            ..Default::default()
        }
    }
}

impl Decoder for FakeDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error> {
        if self.faults.is_lost(self.device) {
            return Err(Error::DeviceLost("fake device lost".into()));
        }
        if self.faults.take_decode_failure() {
            return Err(Error::Backend("fake decoder error".into()));
        }
        if data.len() < LEN || &data[..4] != magic(self.kind) {
            return Err(Error::Backend("not a fake access unit".into()));
        }
        let u64_at = |i: usize| u64::from_le_bytes(data[i..i + 8].try_into().expect("8 bytes"));
        let keyframe = data[KEYFRAME_AT] == 1;
        let frame_id = u64_at(4);
        // Bytes past LEN are padding.
        if !keyframe && !self.has_reference {
            return Err(Error::NeedKeyframe);
        }
        let ltr_ref = u64_at(LTR_REF_AT);
        if ltr_ref != NO_LTR_REF && !self.ltrs.contains(&ltr_ref) {
            return Err(Error::Backend(format!(
                "LTR-P frame {frame_id} refers to LTR frame {ltr_ref}, never decoded"
            )));
        }
        if keyframe {
            self.ltrs.clear();
        }
        if data[LTR_MARK_AT] == 1 {
            self.ltrs.push(frame_id);
        }
        self.has_reference = true;
        Ok(GpuFrame::Fake {
            frame_id,
            capture_ts_us: u64_at(12),
            picture: frame_id,
        })
    }
}
