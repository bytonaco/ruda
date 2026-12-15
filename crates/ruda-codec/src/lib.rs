//! Thin platform wrapper for codec. Platform modules are cfg-gated.
//!
//! Encoders take the capture crate's native `GpuFrame` and decoders give
//! one back, so this crate shares that one type with `ruda-capture`.

pub mod annexb;
pub mod audio;
pub mod avcc;
#[cfg(feature = "fake")]
pub mod fake;
pub mod hevc;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod present;
pub mod settings;
#[cfg(target_os = "windows")]
pub mod windows;

pub use ruda_capture::GpuFrame;

/// Failures reported by the platform backend.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("backend failure: {0}")]
    Backend(String),
    /// The decoder has no reference to decode against until an IDR.
    #[error("decoder needs a keyframe")]
    NeedKeyframe,
    /// No hardware H.264 codec: Rudá has no software fallback.
    #[error("hardware video not available")]
    NoHardware,
    /// The encoder skipped this frame; the next one goes on.
    #[error("frame dropped by the encoder")]
    FrameDropped,
    /// The graphics device under the codec was lost (a GPU reset or
    /// removal): the codec must be recreated on a new device.
    #[error("graphics device lost: {0}")]
    DeviceLost(String),
}

impl Error {
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Error::DeviceLost(_))
    }
}

/// The video codecs of a Share's encoder and decoder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    H264,
    Hevc,
}

/// What an encoder is opened with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Average bitrate the rate control aims for.
    pub bitrate_bps: u32,
    /// The codec the encoder makes, and keeps when it is reconfigured.
    pub kind: Kind,
    /// Highest quantizer the rate control may use; `None` leaves it to the
    /// encoder. Caps blur on a page of text, at the cost of bigger frames.
    pub max_qp: Option<u8>,
}

/// One encoder output. Shared by every Viewer as an `Arc`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EncodedFrame {
    pub frame_id: u64,
    pub capture_ts_us: u64,
    /// Temporal layer: 0 base, 1 enhancement.
    pub layer: u8,
    pub keyframe: bool,
    /// The encoder keeps this frame as a long-term reference (LTR) until
    /// the next IDR. A Viewer acks it once decoded.
    pub ltr_mark: bool,
    /// An LTR-P frame: it refers only to an acked LTR frame.
    pub refs_ltr: bool,
    /// Base-layer frames since the last IDR, mod 16; set by the Share
    /// pipeline, not the encoder.
    pub base_seq: u8,
    /// The Share pipeline encoded the kept frame again only to show the
    /// Share is still live; set by the pipeline, not the encoder.
    pub idle_repeat: bool,
    /// AVCC/HVCC access unit.
    pub data: Vec<u8>,
}

pub trait Encoder: Send {
    /// Encodes one frame; `keyframe` forces an IDR.
    fn encode(&mut self, frame: GpuFrame, keyframe: bool) -> Result<EncodedFrame, Error>;

    /// Changes the average bitrate from the next frame on, without an IDR
    /// or a change of fps or resolution. Encoders without the knob keep
    /// their opening bitrate.
    fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        let _ = bps;
        Ok(())
    }

    /// Reopens the encoder for `config`, e.g. after the Source was resized.
    /// The next frame must be an IDR.
    fn reconfigure(&mut self, config: EncodeConfig) -> Result<(), Error> {
        let _ = config;
        Err(Error::Backend("encoder cannot be reconfigured".into()))
    }

    /// Temporal layers in the output: 2 puts every other frame on an
    /// enhancement layer nothing refers to; 1 puts every frame on the base
    /// layer, leaving deadline drops as the only relief.
    fn temporal_layers(&self) -> u8 {
        1
    }

    /// Whether the encoder marks long-term reference frames and can
    /// recover from an acked one ("LTR with acks"). Without it, loss
    /// recovers with an IDR.
    fn ltr(&self) -> bool {
        false
    }

    /// Every Viewer has decoded the LTR frame `frame_id`: a recovery may
    /// refer to it. Acks of frames before the last IDR mean nothing.
    fn ack_ltr(&mut self, frame_id: u64) {
        let _ = frame_id;
    }

    /// Makes the next frame an LTR-P frame that refers only to the newest
    /// acked LTR frame. `false` if there is none: the caller asks for an
    /// IDR instead.
    fn refresh_ltr(&mut self) -> bool {
        false
    }
}

pub trait Decoder: Send {
    /// Decodes one access unit into a frame ready to show.
    fn decode(&mut self, data: &[u8]) -> Result<GpuFrame, Error>;
}
