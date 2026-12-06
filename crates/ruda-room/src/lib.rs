//! Sans-IO Room state machine: events in, commands out.

use ruda_proto as _;

/// Room logic failures.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("room closed")]
    Closed,
}
