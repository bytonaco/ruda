//! Per-Viewer sending on the Sharer, and per-Share decoding on the Viewer.

use crate::layers::carries;
use crate::queue::FrameKind;
use crate::share::{Factory, ShareHandle, ViewerSlot};
use crate::{LossRecovery, Recovery, RecoveryBudget, Slot};
use ruda_capture::GpuFrame;
use ruda_codec::{Decoder, EncodedFrame, Error as CodecError};
use ruda_proto::{
    Delivery, FrameFlags, KeyframeReason, ShareId, VideoFrameHeader, decode_video_frame,
    encode_video_frame,
};
use ruda_transport::Priority;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A frame not delivered within this is reset by the transport. An IDR or
/// LTR-P frame may get longer: see [`FrameKind::deadline`].
pub const SEND_DEADLINE: Duration = Duration::from_millis(250);

/// What an encoded frame is to the decoder.
pub fn kind(frame: &EncodedFrame) -> FrameKind {
    match (frame.keyframe, frame.refs_ltr, frame.layer) {
        (true, _, _) => FrameKind::Keyframe,
        (false, true, _) => FrameKind::LtrRecovery,
        (false, false, 0) => FrameKind::Base,
        (false, false, _) => FrameKind::Enhancement,
    }
}

/// Send order on a congested link: keyframe > base > enhancement.
pub fn priority(frame: &EncodedFrame) -> Priority {
    kind(frame).priority()
}

/// Header flags of an encoded frame: keyframe, LTR bits, base sequence.
fn frame_flags(frame: &EncodedFrame) -> FrameFlags {
    let bits = [
        (frame.keyframe, FrameFlags::KEYFRAME),
        (frame.ltr_mark, FrameFlags::LTR_MARK),
        (frame.refs_ltr, FrameFlags::REFS_LTR),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .fold(0, |acc, (_, f)| acc | f.0);
    FrameFlags(bits).with_base_seq(frame.base_seq)
}

/// One video frame ready for the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub frame_id: u64,
    pub bytes: Vec<u8>,
    pub kind: FrameKind,
    /// An idle repeat of the kept frame: the next one replaces it on a slow
    /// link without that saying the link is over-used.
    pub idle_repeat: bool,
    /// Reset by the transport if not delivered within this.
    pub deadline: Duration,
}

impl Outgoing {
    pub fn priority(&self) -> Priority {
        self.kind.priority()
    }
}

/// One Viewer's send task: takes the newest frame from its slot and
/// frames it for the wire. Frames before the Viewer's first IDR are not
/// sent, since nothing could decode them, and only the layers its
/// [`Delivery`] allows go out.
pub struct ViewerSender {
    share: ShareHandle,
    slot: ViewerSlot,
    awaiting_keyframe: bool,
    /// The first IDR sent must be newer than this one.
    after_keyframe: Option<u64>,
    delivery: Delivery,
    /// The generation of the last frame sent: a new one means a new
    /// encoder, which this Viewer joins at its IDR.
    generation: u32,
}

impl ViewerSender {
    pub fn new(share: &ShareHandle, slot: ViewerSlot) -> Self {
        ViewerSender {
            share: share.clone(),
            slot,
            awaiting_keyframe: true,
            after_keyframe: None,
            delivery: Delivery::Full,
            generation: share.state().generation,
        }
    }

    /// What the layer policy allows this Viewer. Leaving `Paused` waits
    /// for an IDR again, which the caller asks the encoder for.
    pub fn set_delivery(&mut self, delivery: Delivery) {
        if self.delivery == Delivery::Paused && delivery != Delivery::Paused {
            self.awaiting_keyframe = true;
        }
        self.delivery = delivery;
    }

    /// Waits for an IDR newer than `keyframe`, the last one encoded when
    /// this Viewer left `Paused` (from [`ShareHandle::resume_viewer`]):
    /// from that IDR on its LTR acks count, so it must not start earlier.
    pub fn start_after(&mut self, keyframe: Option<u64>) {
        self.awaiting_keyframe = true;
        self.after_keyframe = keyframe;
    }

    /// A probe of `bytes` padding, numbered `frame_id` outside the
    /// encoder's ids, for a paused Viewer's path.
    pub fn probe(&self, now: Duration, frame_id: u64, bytes: usize) -> Outgoing {
        let state = self.share.state();
        let header = VideoFrameHeader {
            share_id: state.share_id,
            generation: state.generation,
            frame_id,
            layer: 0,
            flags: FrameFlags::PROBE,
            capture_ts_us: now.as_micros() as u64,
            send_ts_us: now.as_micros() as u64,
        };
        Outgoing {
            frame_id,
            bytes: encode_video_frame(&header, &vec![0; bytes]),
            kind: FrameKind::Probe,
            idle_repeat: false,
            deadline: SEND_DEADLINE,
        }
    }

    pub fn poll(&mut self, now: Duration) -> Option<Outgoing> {
        let frame = self.slot.take(now)?;
        let generation = self.share.state().generation;
        if generation != self.generation {
            self.generation = generation;
            self.awaiting_keyframe = true;
        }
        let too_old = self
            .after_keyframe
            .is_some_and(|after| frame.frame_id <= after);
        if !carries(self.delivery, frame.layer)
            || (self.awaiting_keyframe && (!frame.keyframe || too_old))
        {
            return None;
        }
        self.awaiting_keyframe = false;
        self.after_keyframe = None;
        let state = self.share.state();
        let header = VideoFrameHeader {
            share_id: state.share_id,
            generation: state.generation,
            frame_id: frame.frame_id,
            layer: frame.layer,
            flags: frame_flags(&frame),
            capture_ts_us: frame.capture_ts_us,
            send_ts_us: now.as_micros() as u64,
        };
        Some(Outgoing {
            frame_id: frame.frame_id,
            bytes: encode_video_frame(&header, &frame.data),
            kind: kind(&frame),
            idle_repeat: frame.idle_repeat,
            deadline: SEND_DEADLINE,
        })
    }
}

/// What the caller should do after a frame arrived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiveOutcome {
    /// Ask the Sharer for an IDR.
    pub keyframe_needed: Option<KeyframeReason>,
    /// Ask the Sharer for an LTR-P frame: `LtrRecovery` with the newest
    /// frame decoded.
    pub ltr_recovery: Option<u64>,
    /// Ack this LTR frame to the Sharer.
    pub ltr_ack: Option<u64>,
    /// The decoder failed past its recovery budget: the tile shows "Can't
    /// play this Share" until the user retries.
    pub failed: bool,
}

impl ReceiveOutcome {
    fn asking(request: Option<Recovery>) -> Self {
        match request {
            Some(Recovery::Ltr { last_good_frame_id }) => ReceiveOutcome {
                ltr_recovery: Some(last_good_frame_id),
                ..Default::default()
            },
            Some(Recovery::Keyframe(reason)) => ReceiveOutcome {
                keyframe_needed: Some(reason),
                ..Default::default()
            },
            None => ReceiveOutcome::default(),
        }
    }

    /// Whether the Sharer needs to hear nothing about this frame.
    pub fn is_empty(&self) -> bool {
        *self == ReceiveOutcome::default()
    }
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
    loss: LossRecovery,
    factory: Option<Factory<D>>,
    budget: RecoveryBudget,
    failed: bool,
}

impl<D: Decoder> ShareReceiver<D> {
    /// Lets the receiver recreate its decoder on an error, then ask for
    /// an IDR: up to [`RECOVERY_ATTEMPTS`](crate::RECOVERY_ATTEMPTS) in
    /// [`RECOVERY_WINDOW`](crate::RECOVERY_WINDOW). Past that it is
    /// [`failed`](Self::failed) and decodes nothing.
    pub fn with_recovery(mut self, factory: Factory<D>) -> Self {
        self.factory = Some(factory);
        self
    }

    /// The decoder gave out past its budget.
    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn new(share_id: ShareId, decoder: D) -> Self {
        ShareReceiver {
            share_id,
            generation: 0,
            decoder,
            display: Arc::new(Slot::new()),
            asked_keyframe: false,
            decode_errors: 0,
            loss: LossRecovery::new(),
            factory: None,
            budget: RecoveryBudget::new(),
            failed: false,
        }
    }

    /// Decodes with `decoder` from now on, as after a codec switch: it
    /// waits for the new stream's IDR and its budget starts afresh. Its
    /// `factory` makes the decoders recovery replaces it with.
    pub fn set_decoder(&mut self, decoder: D, factory: Option<Factory<D>>) {
        self.decoder = decoder;
        self.factory = factory;
        self.budget = RecoveryBudget::new();
        self.failed = false;
        self.asked_keyframe = false;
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
        if header.share_id != self.share_id
            || header.generation < self.generation
            || header.is_probe()
        {
            return ReceiveOutcome::default();
        }
        if self.failed {
            return ReceiveOutcome {
                failed: true,
                ..Default::default()
            };
        }
        if header.generation > self.generation {
            self.loss = LossRecovery::new();
        }
        self.generation = header.generation;
        let verdict = self.loss.frame(now, &header);
        if !verdict.decode {
            return ReceiveOutcome::asking(verdict.request);
        }
        match self.decoder.decode(payload) {
            Ok(mut frame) => {
                frame.set_capture_ts_us(header.capture_ts_us);
                if header.is_keyframe() {
                    self.asked_keyframe = false;
                }
                self.display.put(frame, now);
                ReceiveOutcome {
                    ltr_ack: self.loss.decoded(&header),
                    ..Default::default()
                }
            }
            Err(e) => {
                self.loss.decode_failed(now);
                if !matches!(e, CodecError::NeedKeyframe) {
                    self.decode_errors += 1;
                    if self.factory.is_some() {
                        return self.recover(now);
                    }
                }
                if self.asked_keyframe {
                    return ReceiveOutcome::default();
                }
                self.asked_keyframe = true;
                ReceiveOutcome {
                    keyframe_needed: Some(KeyframeReason::DecoderReset),
                    ..Default::default()
                }
            }
        }
    }
}

impl<D: Decoder> ShareReceiver<D> {
    /// Replaces a decoder that errored and asks for an IDR to start from.
    /// A new decoder that cannot be made spends the attempt too.
    fn recover(&mut self, now: Duration) -> ReceiveOutcome {
        let made = match &mut self.factory {
            Some(factory) if self.budget.attempt(now) => Some(factory()),
            _ => None,
        };
        match made {
            Some(made) => {
                if let Ok(decoder) = made {
                    self.decoder = decoder;
                }
                self.asked_keyframe = true;
                ReceiveOutcome {
                    keyframe_needed: Some(KeyframeReason::DecoderReset),
                    failed: false,
                    ..Default::default()
                }
            }
            None => {
                self.failed = true;
                ReceiveOutcome {
                    keyframe_needed: None,
                    failed: true,
                    ..Default::default()
                }
            }
        }
    }
}

/// Tells whoever shows a Share that a new frame is in its display slot.
pub type Wake = Arc<dyn Fn(ShareId, &Arc<Slot<GpuFrame>>) + Send + Sync>;

/// A [`ShareReceiver`] decoding on its own thread. Received frames reach
/// it over a channel, not a slot: dropping a compressed frame would break
/// the frames that refer to it.
pub struct ReceiverThread {
    share_id: ShareId,
    frames: Option<mpsc::Sender<(Duration, Vec<u8>)>>,
    outcomes: mpsc::Receiver<ReceiveOutcome>,
    display: Arc<Slot<GpuFrame>>,
    decode_errors: Arc<AtomicU64>,
    /// A decoder (and its recovery factory) for the thread to switch to
    /// before its next frame.
    mailbox: Arc<Mutex<Option<Box<dyn Any + Send>>>>,
    failed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<D: Decoder + 'static> ShareReceiver<D> {
    /// Moves the decode to a dedicated thread, which calls `wake` after
    /// each decoded frame. Fails only if the OS refuses a thread.
    pub fn spawn(mut self, wake: Wake) -> Result<ReceiverThread, crate::Error> {
        let (frames, rx) = mpsc::channel::<(Duration, Vec<u8>)>();
        let (outcome_tx, outcomes) = mpsc::channel();
        let display = self.display.clone();
        let decode_errors = Arc::new(AtomicU64::new(0));
        let errors = decode_errors.clone();
        let mailbox: Arc<Mutex<Option<Box<dyn Any + Send>>>> = Arc::default();
        let new_decoder = mailbox.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let failed_flag = failed.clone();
        let share_id = self.share_id;
        let thread = thread::Builder::new()
            .name(format!("ruda-decode-{}", share_id.0))
            .spawn(move || {
                for (now, bytes) in rx {
                    let swap = new_decoder.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(next) =
                        swap.and_then(|d| d.downcast::<(D, Option<Factory<D>>)>().ok())
                    {
                        let (decoder, factory) = *next;
                        self.set_decoder(decoder, factory);
                    }
                    let before = self.display.stats().puts;
                    let out = self.receive(now, &bytes);
                    errors.store(self.decode_errors, Ordering::Relaxed);
                    failed_flag.store(self.failed, Ordering::Relaxed);
                    if !out.is_empty() {
                        let _ = outcome_tx.send(out);
                    }
                    if self.display.stats().puts > before {
                        wake(share_id, &self.display);
                    }
                }
            })
            .map_err(|e| crate::Error::Thread(e.to_string()))?;
        Ok(ReceiverThread {
            share_id,
            frames: Some(frames),
            outcomes,
            display,
            decode_errors,
            mailbox,
            failed,
            thread: Some(thread),
        })
    }
}

impl ReceiverThread {
    pub fn share_id(&self) -> ShareId {
        self.share_id
    }

    /// Hands one received video frame stream to the decode thread.
    pub fn push(&self, now: Duration, bytes: Vec<u8>) {
        if let Some(frames) = &self.frames {
            let _ = frames.send((now, bytes));
        }
    }

    /// The next thing the decode thread has for the Sharer, if any: an
    /// IDR or LTR-P request, or an LTR ack.
    pub fn poll_outcome(&self) -> Option<ReceiveOutcome> {
        self.outcomes.try_recv().ok()
    }

    /// Decodes with `decoder` from the next frame on, after a codec switch.
    pub fn set_decoder<D: Decoder + 'static>(&self, decoder: D, factory: Option<Factory<D>>) {
        *self.mailbox.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Box::new((decoder, factory)));
        self.failed.store(false, Ordering::Relaxed);
    }

    pub fn display(&self) -> &Arc<Slot<GpuFrame>> {
        &self.display
    }

    pub fn decode_errors(&self) -> u64 {
        self.decode_errors.load(Ordering::Relaxed)
    }

    /// The decoder gave out past its recovery budget.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for ReceiverThread {
    /// Ends the thread once it has decoded what it already has.
    fn drop(&mut self) {
        self.frames = None;
        self.display.close();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
