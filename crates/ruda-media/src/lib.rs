//! Share pipelines and sans-IO rate/keyframe/layer policy.
//!
//! A Share's capture and encode stages hand frames on through latest-wins
//! [`Slot`]s. One encode fans out as an `Arc<EncodedFrame>` to one slot per
//! Viewer, drained by that Viewer's [`ViewerSender`]. On the Viewer, one
//! [`ShareReceiver`] decodes each subscribed Share.

mod audio_out;
mod audio_play;
mod audio_send;
mod engine;
mod kept;
mod keyframe;
mod layers;
mod loss;
#[cfg(target_os = "macos")]
#[path = "native_macos.rs"]
mod native;
#[cfg(target_os = "windows")]
#[path = "native_windows.rs"]
mod native;
mod queue;
mod rate;
mod recovery;
mod settings;
mod share;
mod slot;
mod stall;
mod viewer;

pub use audio_out::play_clip;
pub use audio_play::{
    AudioMixer, JitterBuffer, JitterStats, MAX_LAG, MAX_TARGET, MIN_TARGET, Playout,
};
pub use audio_send::{AudioOutbox, AudioSend};
pub use engine::{
    Backend, FEEDBACK_INTERVAL, MediaEngine, MediaEvent, NoMedia, STALL_GAP, Unavailable, kind_of,
    share_source,
};
#[cfg(feature = "fake")]
pub use engine::{FakeBackend, FlakyDecoder, ScriptedBackend};
pub use kept::{
    IDLE_REPEAT, KeptFrame, REFINE_LIMIT, Repeat, SETTLE_INTERVALS, TINY_FRAME, TINY_RUN,
};
pub use keyframe::{KEYFRAME_MERGE, KeyframeGate};
pub use layers::{
    LayerSelector, PAUSE_AFTER, PAUSE_DELAY, PROBE_ON_TIME, PathSample, RECOVER_AFTER,
    RESUME_AFTER, SharerHint, VERY_WEAK_FOR, WEAK_AFTER,
};
pub use loss::{LossRecovery, Recovery, STALL_IDR_AFTER, StallRecovery, Verdict};
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use native::{NativeBackend, hevc_extension_missing};

/// Whether HEVC would work here if the Store extension were installed.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn hevc_extension_missing() -> bool {
    false
}
pub use queue::{FrameKind, MAX_RECOVERY_DEADLINE, ViewerQueue};
pub use rate::{RateController, preset_floor};
pub use recovery::{RECOVERY_ATTEMPTS, RECOVERY_WINDOW, RecoveryBudget};
#[cfg(feature = "fake")]
pub use ruda_capture::fake::FakeFaults;
pub use ruda_capture::{GpuFrame, Source, SourceKind, SourceStatus};
pub use settings::{
    CodecChoice, FPS_CHOICES, MAX_BITRATE, MIN_BITRATE, Platform, ResolutionCap, ShareSettings,
    audio_bitrate, clamp_bitrate, max_qp_of, text_max_qp,
};
pub use share::{
    Clock, Factory, Notify, REPEAT_POLL, RESIZE_DEBOUNCE, Share, ShareHandle, ShareThreads,
    ViewerSlot, encode_config, preset_bitrate, preset_fps,
};
pub use slot::{Slot, SlotStats};
pub use stall::{STALL_UI_AFTER, StallWatch, Tile};
pub use viewer::{
    Outgoing, ReceiveOutcome, ReceiverThread, SEND_DEADLINE, ShareReceiver, ViewerSender, Wake,
    kind, priority,
};

/// The real capture and codecs of this platform; [`NoMedia`] where Rudá
/// has none yet.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub type PlatformBackend = NativeBackend;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub type PlatformBackend = NoMedia;

/// Media pipeline failures.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("pipeline stopped")]
    Stopped,
    #[error("a Member has at most one Share")]
    AlreadySharing,
    #[error(transparent)]
    Capture(#[from] ruda_capture::Error),
    #[error(transparent)]
    Codec(#[from] ruda_codec::Error),
    #[error("could not start a media thread: {0}")]
    Thread(String),
    #[error("could not play: {0}")]
    Output(&'static str),
}

impl Error {
    /// This device has no hardware H.264: "hardware video not available".
    pub fn is_no_hardware(&self) -> bool {
        matches!(self, Error::Codec(ruda_codec::Error::NoHardware))
    }
}
