//! Per-Viewer sending on the Sharer, and per-Share decoding on the Viewer.

use crate::Slot;
use crate::layers::carries;
use crate::share::{ShareHandle, ViewerSlot};
use ruda_capture::GpuFrame;
use ruda_codec::{Decoder, EncodedFrame, Error as CodecError};
use ruda_proto::{
    Delivery, FrameFlags, KeyframeReason, ShareId, VideoFrameHeader, decode_video_frame,
    encode_video_frame,
};
use ruda_transport::{Connection, Priority};
use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A Viewer asks again for an IDR after a failed decode this many times
/// within [`RETRY_WINDOW`]; one failure more and it gives up on the codec.
pub const RETRY_BUDGET: usize = 3;
pub const RETRY_WINDOW: Duration = Duration::from_secs(10);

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
    pub frame_id: u64,
    pub bytes: Vec<u8>,
    pub priority: Priority,
}

/// One Viewer's send task: takes the newest frame from its slot and
/// frames it for the wire. Frames before the Viewer's first IDR are not
/// sent, since nothing could decode them, and only the layers its
/// [`Delivery`] allows go out.
pub struct ViewerSender {
    share: ShareHandle,
    slot: ViewerSlot,
    awaiting_keyframe: bool,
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
            priority: Priority::Base,
        }
    }

    pub fn poll(&mut self, now: Duration) -> Option<Outgoing> {
        let frame = self.slot.take(now)?;
        let generation = self.share.state().generation;
        if generation != self.generation {
            self.generation = generation;
            self.awaiting_keyframe = true;
        }
        if !carries(self.delivery, frame.layer) || (self.awaiting_keyframe && !frame.keyframe) {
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
            frame_id: frame.frame_id,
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
    /// The decoder failed past its retry budget: this device cannot play
    /// the Share's codec. Set once.
    pub gave_up: bool,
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
    /// When keyframes failed to decode, within [`RETRY_WINDOW`].
    failures: VecDeque<Duration>,
    given_up: bool,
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
            failures: VecDeque::new(),
            given_up: false,
        }
    }

    /// Decodes with `decoder` from now on, as after a codec switch: it
    /// waits for the new stream's IDR and its budget starts afresh.
    pub fn set_decoder(&mut self, decoder: D) {
        self.decoder = decoder;
        self.asked_keyframe = false;
        self.failures.clear();
        self.given_up = false;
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
        self.generation = header.generation;
        match self.decoder.decode(payload) {
            Ok(mut frame) => {
                frame.set_capture_ts_us(header.capture_ts_us);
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
                if header.is_keyframe() && !matches!(e, CodecError::NeedKeyframe) {
                    // The IDR we waited for failed: that is a retry spent.
                    self.asked_keyframe = false;
                    self.failures.push_back(now);
                    while self
                        .failures
                        .front()
                        .is_some_and(|t| now.saturating_sub(*t) > RETRY_WINDOW)
                    {
                        self.failures.pop_front();
                    }
                    if self.failures.len() > RETRY_BUDGET {
                        let first = !self.given_up;
                        self.given_up = true;
                        return ReceiveOutcome {
                            keyframe_needed: None,
                            gave_up: first,
                        };
                    }
                }
                if self.asked_keyframe || self.given_up {
                    return ReceiveOutcome::default();
                }
                self.asked_keyframe = true;
                ReceiveOutcome {
                    keyframe_needed: Some(KeyframeReason::DecoderReset),
                    gave_up: false,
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
    keyframes: mpsc::Receiver<KeyframeReason>,
    display: Arc<Slot<GpuFrame>>,
    decode_errors: Arc<AtomicU64>,
    /// A decoder for the thread to switch to before its next frame.
    mailbox: Arc<Mutex<Option<Box<dyn Any + Send>>>>,
    gave_up: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<D: Decoder + 'static> ShareReceiver<D> {
    /// Moves the decode to a dedicated thread, which calls `wake` after
    /// each decoded frame.
    pub fn spawn(mut self, wake: Wake) -> ReceiverThread {
        let (frames, rx) = mpsc::channel::<(Duration, Vec<u8>)>();
        let (keyframe_tx, keyframes) = mpsc::channel();
        let display = self.display.clone();
        let decode_errors = Arc::new(AtomicU64::new(0));
        let errors = decode_errors.clone();
        let mailbox: Arc<Mutex<Option<Box<dyn Any + Send>>>> = Arc::default();
        let new_decoder = mailbox.clone();
        let gave_up = Arc::new(AtomicBool::new(false));
        let gave_up_flag = gave_up.clone();
        let share_id = self.share_id;
        let thread = thread::Builder::new()
            .name(format!("ruda-decode-{}", share_id.0))
            .spawn(move || {
                for (now, bytes) in rx {
                    let swap = new_decoder.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(decoder) = swap.and_then(|d| d.downcast::<D>().ok()) {
                        self.set_decoder(*decoder);
                    }
                    let before = self.display.stats().puts;
                    let out = self.receive(now, &bytes);
                    if out.gave_up {
                        gave_up_flag.store(true, Ordering::Relaxed);
                    }
                    errors.store(self.decode_errors, Ordering::Relaxed);
                    if let Some(reason) = out.keyframe_needed {
                        let _ = keyframe_tx.send(reason);
                    }
                    if self.display.stats().puts > before {
                        wake(share_id, &self.display);
                    }
                }
            })
            .expect("spawn decode thread");
        ReceiverThread {
            share_id,
            frames: Some(frames),
            keyframes,
            display,
            decode_errors,
            mailbox,
            gave_up,
            thread: Some(thread),
        }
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

    /// Decodes with `decoder` from the next frame on, after a codec switch.
    pub fn set_decoder<D: Decoder + 'static>(&self, decoder: D) {
        *self.mailbox.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(decoder));
        self.gave_up.store(false, Ordering::Relaxed);
    }

    /// Whether the decoder failed past its retry budget; true until a new
    /// decoder is set.
    pub fn gave_up(&self) -> bool {
        self.gave_up.load(Ordering::Relaxed)
    }

    /// An IDR request from the decoder, if any.
    pub fn poll_keyframe_needed(&self) -> Option<KeyframeReason> {
        self.keyframes.try_recv().ok()
    }

    pub fn display(&self) -> &Arc<Slot<GpuFrame>> {
        &self.display
    }

    pub fn decode_errors(&self) -> u64 {
        self.decode_errors.load(Ordering::Relaxed)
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
