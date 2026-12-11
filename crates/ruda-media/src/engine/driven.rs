use super::*;

pub(super) type OwnShare<B> = Share<<B as Backend>::Capture, <B as Backend>::Encoder>;

/// A part of the engine that either steps on the caller's thread or runs
/// on its own thread.
// One per engine and never moved after it starts: boxing the big stepped
// variant would buy nothing.
#[allow(clippy::large_enum_variant)]
pub(super) enum Driven<S, R> {
    Stepped(S),
    Running(R),
}

impl<S, R> Driven<S, R> {
    /// The thread of a running part, giving up ownership; a stepped part
    /// has none to stop.
    pub(super) fn into_running(self) -> Option<R> {
        match self {
            Driven::Running(r) => Some(r),
            Driven::Stepped(_) => None,
        }
    }
}

/// The local Share.
pub(super) type Own<B> = Driven<OwnShare<B>, ShareThreads>;

/// The local Share's audio.
pub(super) type OwnAudio = Driven<AudioSend, AudioThread>;

/// A watched Share's decode.
pub(super) type Decode<D> = Driven<ShareReceiver<D>, ReceiverThread>;

impl<C: Capture + 'static, E: Encoder + 'static> Driven<Share<C, E>, ShareThreads> {
    pub(super) fn handle(&self) -> ShareHandle {
        match self {
            Driven::Stepped(s) => s.handle(),
            Driven::Running(t) => t.handle(),
        }
    }
}

impl<D: Decoder> Decode<D> {
    pub(super) fn display(&self) -> &Arc<Slot<GpuFrame>> {
        match self {
            Driven::Stepped(r) => r.display(),
            Driven::Running(t) => t.display(),
        }
    }

    pub(super) fn decode_errors(&self) -> u64 {
        match self {
            Driven::Stepped(r) => r.decode_errors(),
            Driven::Running(t) => t.decode_errors(),
        }
    }

    pub(super) fn failed(&self) -> bool {
        match self {
            Driven::Stepped(r) => r.failed(),
            Driven::Running(t) => t.failed(),
        }
    }
}

/// How the app runs media on threads.
pub(super) struct Threads {
    pub(super) clock: Clock,
    pub(super) wake: Wake,
    pub(super) on_encoded: Option<Notify>,
}
