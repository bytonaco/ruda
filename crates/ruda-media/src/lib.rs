//! Share pipelines and sans-IO rate/keyframe/layer policy.

mod keyframe;
mod slot;

pub use keyframe::{KEYFRAME_MERGE, KeyframeGate};
pub use slot::{Slot, SlotStats};

use ruda_capture as _;
use ruda_codec as _;
use ruda_proto as _;

/// Media pipeline failures.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("pipeline stopped")]
    Stopped,
}
