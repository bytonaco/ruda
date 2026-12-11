use super::*;

/// The wire form of what a Share captures.
pub fn share_source(
    share_id: ShareId,
    generation: u32,
    source: &Source,
) -> ruda_proto::ShareSource {
    ruda_proto::ShareSource {
        share_id,
        generation,
        kind: match source.kind {
            SourceKind::Display => ruda_proto::SourceKind::Display,
            SourceKind::Window => ruda_proto::SourceKind::Window,
        },
        name: ruda_proto::normalize_source_name(&source.name),
    }
}

/// What media tells the Room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaEvent {
    /// The local Share changed; the Room sends it to every Member.
    ShareState(ShareState),
    /// What the local Share captures: sent after every start and Change
    /// Source, once the `ShareState` of that generation.
    ShareSource {
        share_id: ShareId,
        generation: u32,
        source: Source,
    },
    /// A watched Share needs an IDR from its Sharer.
    KeyframeNeeded {
        share_id: ShareId,
        reason: KeyframeReason,
    },
    /// The layer policy changed what one Viewer of the local Share gets;
    /// the Room tells that Viewer.
    Delivery {
        share_id: ShareId,
        viewer: EndpointId,
        delivery: Delivery,
    },
    /// Advice for the Sharer changed. Media never changes the preset.
    SharerHint(SharerHint),
    /// A watched Share's decoder failed past its retry budget: this device
    /// cannot play its codec. The Room tells every Member.
    DecodeFailed { share_id: ShareId },
    /// The local Share stopped by itself: its encoder (or the GPU) kept
    /// failing past the recovery budget. The Room is told it ended in a
    /// `ShareState` event too.
    ShareFailed { share_id: ShareId, reason: String },
    /// The local Share stopped because capture permission was taken away
    /// (or a Windows capture stream failed): "Screen recording permission
    /// removed · Open Settings". The Room is told it ended in a
    /// `ShareState` event too.
    CaptureRevoked { share_id: ShareId },
    /// The local Share's audio stopped or never started (the loopback
    /// failed): the Sharer sees an "Audio stopped" toast. Video goes on.
    AudioStopped { share_id: ShareId },
    /// A watched Share lost a base frame: ask its Sharer for an LTR-P
    /// frame (`LtrRecovery`).
    LtrRecovery {
        share_id: ShareId,
        last_good_frame_id: u64,
    },
    /// A watched Share's LTR frame decoded: ack it to the Sharer.
    LtrAck { share_id: ShareId, frame_id: u64 },
}

impl MediaEvent {
    /// What a receive outcome asks of the Room, in order.
    pub(super) fn from_outcome(share_id: ShareId, out: ReceiveOutcome) -> Vec<MediaEvent> {
        let mut events = Vec::new();
        if let Some(frame_id) = out.ltr_ack {
            events.push(MediaEvent::LtrAck { share_id, frame_id });
        }
        if let Some(last_good_frame_id) = out.ltr_recovery {
            events.push(MediaEvent::LtrRecovery {
                share_id,
                last_good_frame_id,
            });
        }
        if let Some(reason) = out.keyframe_needed {
            events.push(MediaEvent::KeyframeNeeded { share_id, reason });
        }
        events
    }
}
