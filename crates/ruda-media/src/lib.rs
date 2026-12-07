//! Share pipelines and sans-IO rate/keyframe/layer policy.
//!
//! A Share's capture and encode stages hand frames on through latest-wins
//! [`Slot`]s. One encode fans out as an `Arc<EncodedFrame>` to one slot per
//! Viewer, drained by that Viewer's [`ViewerSender`]. On the Viewer, one
//! [`ShareReceiver`] decodes each subscribed Share.

mod engine;
mod keyframe;
mod share;
mod slot;
mod stall;
mod viewer;

#[cfg(feature = "fake")]
pub use engine::FakeBackend;
pub use engine::{Backend, MediaEngine, MediaEvent};
pub use keyframe::{KEYFRAME_MERGE, KeyframeGate};
pub use ruda_capture::GpuFrame;
pub use share::{Clock, Share, ShareHandle, ShareThreads, ViewerSlot, preset_fps};
pub use slot::{Slot, SlotStats};
pub use stall::{STALL_UI_AFTER, StallWatch, Tile};
pub use viewer::{Outgoing, ReceiveOutcome, SEND_DEADLINE, ShareReceiver, ViewerSender, priority};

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
}
