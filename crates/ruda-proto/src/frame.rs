//! Control-channel framing: varint length, then one `minicbor` message.

use crate::{ControlMessage, varint};

/// Receive limit for one control message body.
pub const MAX_CONTROL_MESSAGE: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("control message over {MAX_CONTROL_MESSAGE} bytes")]
    TooLarge,
    #[error("malformed control message")]
    Malformed,
}

/// Encodes `msg` as one length-prefixed frame.
pub fn encode_frame(msg: &ControlMessage) -> Vec<u8> {
    let body = minicbor::to_vec(msg).expect("Vec writer never fails");
    let mut out = Vec::with_capacity(body.len() + 3);
    varint::write(body.len() as u64, &mut out);
    out.extend(body);
    out
}

/// Reassembles frames from an ordered byte stream.
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete message, `None` if more bytes are needed.
    /// Messages of unknown variants are skipped. An error poisons the
    /// stream: the caller should close the connection.
    pub fn next_message(&mut self) -> Result<Option<ControlMessage>, FrameError> {
        loop {
            let Some((len, used)) = varint::read(&self.buf) else {
                if self.buf.len() >= 10 {
                    return Err(FrameError::Malformed);
                }
                return Ok(None);
            };
            let len = usize::try_from(len).map_err(|_| FrameError::TooLarge)?;
            if len > MAX_CONTROL_MESSAGE {
                return Err(FrameError::TooLarge);
            }
            if self.buf.len() < used + len {
                return Ok(None);
            }
            let body: Vec<u8> = self.buf.drain(..used + len).skip(used).collect();
            match minicbor::decode::<ControlMessage>(&body) {
                Ok(msg) => return Ok(Some(msg)),
                Err(e) if e.is_unknown_variant() => continue,
                Err(_) => return Err(FrameError::Malformed),
            }
        }
    }
}
