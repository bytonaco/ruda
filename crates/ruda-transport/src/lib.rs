//! Transport behind a trait (iroh lands here later).

use ruda_proto as _;

/// Transport failures.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("transport closed")]
    Closed,
}
