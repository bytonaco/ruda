//! Version compatibility: a major mismatch is fatal, a minor is additive.

use crate::ProtoVersion;

/// How two Peers' protocol versions fit together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compat {
    /// Same major. The pair speaks `minor`, the lower of the two.
    Compatible { minor: u16 },
    /// Different majors. One side has to update.
    Incompatible { peer_is_newer: bool },
}

/// Compares this build's protocol with a Peer's.
pub fn negotiate(local: ProtoVersion, peer: ProtoVersion) -> Compat {
    if local.major == peer.major {
        Compat::Compatible {
            minor: local.minor.min(peer.minor),
        }
    } else {
        Compat::Incompatible {
            peer_is_newer: peer.major > local.major,
        }
    }
}

/// "<name> uses Rudá X.Y · update", shown by both sides of a refusal.
/// `X.Y` is the Peer's app version cut to major.minor.
pub fn update_notice(name: &str, peer_app_version: &str) -> String {
    let mut parts = peer_app_version.split('.');
    let short = match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => peer_app_version.to_string(),
    };
    format!("{name} uses Rudá {short} · update")
}
