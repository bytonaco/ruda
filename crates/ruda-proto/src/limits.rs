//! Receive limits. A breach drops the item; repeated breaches close the
//! connection. Sizes count whole uni streams, header included.

use crate::{CloseCode, STREAM_AVATAR, varint};

/// Largest avatar stream.
pub const MAX_AVATAR: usize = 64 * 1024;
/// Largest video frame stream.
pub const MAX_VIDEO_FRAME: usize = 4 * 1024 * 1024;
/// Most uni streams a Peer may have open towards us at once.
pub const MAX_INCOMING_UNI_STREAMS: usize = 32;
/// Largest datagram.
pub const MAX_DATAGRAM: usize = 1200;
/// Breaches on one connection before it is closed.
pub const CLOSE_AFTER_BREACHES: u32 = 8;
/// Items accepted in good order that forgive one breach: a long Share
/// on a bad link may overrun a limit now and then without being closed.
pub const FORGIVE_BREACH_AFTER: u32 = 512;

/// What to do with the item just checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    /// Discard it and carry on.
    Drop,
    /// Discard it and close the connection with this code.
    Close(CloseCode),
}

/// Per-connection receive accounting. Sans-IO: the transport reports what
/// arrives and obeys the verdict.
#[derive(Clone, Debug, Default)]
pub struct RecvLimits {
    open_streams: usize,
    breaches: u32,
    /// Items accepted since the last breach was forgiven or made.
    good: u32,
}

impl RecvLimits {
    /// An item within every limit: enough of them forgive a breach.
    fn good(&mut self) {
        self.good += 1;
        if self.good >= FORGIVE_BREACH_AFTER {
            self.good = 0;
            self.breaches = self.breaches.saturating_sub(1);
        }
    }

    fn breach(&mut self) -> Verdict {
        self.good = 0;
        self.breaches = self.breaches.saturating_add(1);
        if self.breaches >= CLOSE_AFTER_BREACHES {
            Verdict::Close(CloseCode::InternalError)
        } else {
            Verdict::Drop
        }
    }

    /// A Peer opened an incoming uni stream. On `Accept` the caller must
    /// call [`stream_finished`](Self::stream_finished) when it ends.
    pub fn stream_opened(&mut self) -> Verdict {
        if self.open_streams >= MAX_INCOMING_UNI_STREAMS {
            return self.breach();
        }
        self.open_streams += 1;
        Verdict::Accept
    }

    /// An accepted stream ended, delivered or not.
    pub fn stream_finished(&mut self) {
        self.open_streams = self.open_streams.saturating_sub(1);
    }

    /// A stream read past the largest cap before it ended.
    pub fn stream_overflow(&mut self) -> Verdict {
        self.breach()
    }

    /// Checks the bytes of one complete uni stream. Unknown stream types
    /// pass under the video cap, for the reader to ignore.
    pub fn check_stream(&mut self, bytes: &[u8]) -> Verdict {
        let Some((kind, _)) = varint::read(bytes) else {
            return self.breach();
        };
        let cap = if kind == STREAM_AVATAR {
            MAX_AVATAR
        } else {
            MAX_VIDEO_FRAME
        };
        if bytes.len() > cap {
            return self.breach();
        }
        self.good();
        Verdict::Accept
    }

    pub fn check_datagram(&mut self, len: usize) -> Verdict {
        if len > MAX_DATAGRAM {
            return self.breach();
        }
        self.good();
        Verdict::Accept
    }
}
