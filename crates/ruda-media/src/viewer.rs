//! Per-Viewer sending on the Sharer, and per-Share decoding on the Viewer.

use crate::Slot;
use crate::share::{ShareHandle, ViewerSlot};
use ruda_capture::GpuFrame;
use ruda_codec::{Decoder, EncodedFrame, Error as CodecError};
use ruda_proto::{
    FrameFlags, KeyframeReason, ShareId, VideoFrameHeader, decode_video_frame, encode_video_frame,
};
use ruda_transport::{Connection, Priority};
use std::sync::Arc;
use std::time::Duration;

/// A frame not delivered within this is reset by the transport.
pub const SEND_DEADLINE: Duration = Duration::from_millis(250);

/// Send order on a congested link: keyframe > base > enhancement.
pub fn priority(frame: &EncodedFrame) -> Priority {
    match (frame.keyframe, frame.layer) {
        (true, _) => Priority::Keyframe,
        (false, 0) => Priority::Base,
        (false, _) => Priority::Enhancement,
    }
}

/// One video frame ready for the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub bytes: Vec<u8>,
    pub priority: Priority,
}

/// One Viewer's send task: takes the newest frame from its slot and
/// frames it for the wire. Frames before the Viewer's first IDR are not
/// sent, since nothing could decode them.
pub struct ViewerSender {
    share: ShareHandle,
    slot: ViewerSlot,
    awaiting_keyframe: bool,
}

impl ViewerSender {
    pub fn new(share: &ShareHandle, slot: ViewerSlot) -> Self {
        ViewerSender {
            share: share.clone(),
            slot,
            awaiting_keyframe: true,
        }
    }

    pub fn poll(&mut self, now: Duration) -> Option<Outgoing> {
        let frame = self.slot.take(now)?;
        if self.awaiting_keyframe && !frame.keyframe {
            return None;
        }
        self.awaiting_keyframe = false;
        let state = self.share.state();
        let header = VideoFrameHeader {
            share_id: state.share_id,
            generation: state.generation,
            frame_id: frame.frame_id,
            layer: frame.layer,
            flags: if frame.keyframe {
                FrameFlags::KEYFRAME
            } else {
                FrameFlags::default()
            },
            capture_ts_us: frame.capture_ts_us,
            send_ts_us: now.as_micros() as u64,
        };
        Some(Outgoing {
            bytes: encode_video_frame(&header, &frame.data),
            priority: priority(&frame),
        })
    }

    /// Sends what [`poll`](Self::poll) yields on `conn`.
    pub fn send(
        &mut self,
        now: Duration,
        conn: &mut impl Connection,
    ) -> Result<(), ruda_transport::Error> {
        if let Some(out) = self.poll(now) {
            conn.send_frame(out.bytes, out.priority, SEND_DEADLINE)?;
        }
        Ok(())
    }
}

/// What the caller should do after a frame arrived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiveOutcome {
    /// Ask the Sharer for an IDR.
    pub keyframe_needed: Option<KeyframeReason>,
}

/// The one decode of a subscribed Share; its output slot serves every
/// window showing that Share.
pub struct ShareReceiver<D> {
    share_id: ShareId,
    generation: u32,
    decoder: D,
    display: Arc<Slot<GpuFrame>>,
    asked_keyframe: bool,
    decode_errors: u64,
}

impl<D: Decoder> ShareReceiver<D> {
    pub fn new(share_id: ShareId, decoder: D) -> Self {
        ShareReceiver {
            share_id,
            generation: 0,
            decoder,
            display: Arc::new(Slot::new()),
            asked_keyframe: false,
            decode_errors: 0,
        }
    }

    pub fn share_id(&self) -> ShareId {
        self.share_id
    }

    /// The newest generation from the Sharer's `ShareState`.
    pub fn set_generation(&mut self, generation: u32) {
        self.generation = self.generation.max(generation);
    }

    /// Decoded frames, newest wins.
    pub fn display(&self) -> &Arc<Slot<GpuFrame>> {
        &self.display
    }

    pub fn decode_errors(&self) -> u64 {
        self.decode_errors
    }

    pub fn receive(&mut self, now: Duration, bytes: &[u8]) -> ReceiveOutcome {
        let Ok((header, payload)) = decode_video_frame(bytes) else {
            return ReceiveOutcome::default();
        };
        if header.share_id != self.share_id || header.generation < self.generation {
            return ReceiveOutcome::default();
        }
        self.generation = header.generation;
        match self.decoder.decode(payload) {
            Ok(frame) => {
                if header.is_keyframe() {
                    self.asked_keyframe = false;
                }
                self.display.put(frame, now);
                ReceiveOutcome::default()
            }
            Err(e) => {
                if !matches!(e, CodecError::NeedKeyframe) {
                    self.decode_errors += 1;
                }
                if self.asked_keyframe {
                    return ReceiveOutcome::default();
                }
                self.asked_keyframe = true;
                ReceiveOutcome {
                    keyframe_needed: Some(KeyframeReason::DecoderReset),
                }
            }
        }
    }
}
