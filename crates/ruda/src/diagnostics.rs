//! Diagnostics: clock sync from Ping/Pong, the glass-to-glass readout and
//! the text a user copies into a bug report.
//!
//! Nothing here leaves the device: the report goes to the clipboard when
//! the user asks, and the readout feeds nothing but the diagnostics view.

use crate::state::{PeerDiag, Phase, ShareProblem, Snapshot};
use ruda_proto::PROTO;
use ruda_transport::Path;
use std::collections::VecDeque;
use std::time::Duration;

/// Exchanges kept per Peer.
const WINDOW: usize = 8;

/// One Ping/Pong exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub rtt_us: u64,
    /// The Peer's clock minus ours.
    pub offset_us: i64,
}

/// Clock offset and round trip to one Peer. The exchange with the lowest
/// round trip in the window wins: its offset is the least skewed by queueing.
#[derive(Clone, Debug, Default)]
pub struct ClockSync {
    samples: VecDeque<Sample>,
}

impl ClockSync {
    /// `t0` and `t3` are our clock, `t1` and `t2` the Peer's.
    pub fn observe(&mut self, t0: u64, t1: u64, t2: u64, t3: u64) {
        if t3 < t0 {
            return;
        }
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample {
            rtt_us: ruda_proto::round_trip_us(t0, t1, t2, t3),
            offset_us: ruda_proto::clock_offset_us(t0, t1, t2, t3),
        });
    }

    pub fn best(&self) -> Option<Sample> {
        self.samples.iter().min_by_key(|s| s.rtt_us).copied()
    }
}

/// How long a frame took from the Sharer's screen to the Viewer's: the
/// Sharer's `capture_ts_us` moved onto our clock with `offset_us` (the
/// Sharer's clock minus ours), against `shown_at_us` on our clock.
pub fn glass_to_glass(capture_ts_us: u64, shown_at_us: u64, offset_us: i64) -> Duration {
    let captured = i128::from(capture_ts_us) - i128::from(offset_us);
    let micros = (i128::from(shown_at_us) - captured).max(0);
    Duration::from_micros(u64::try_from(micros).unwrap_or(u64::MAX))
}

/// Everything the report holds, gathered by the app.
#[derive(Clone, Debug)]
pub struct Report {
    pub snapshot: Snapshot,
    /// Latest glass-to-glass per watched Share, by the Sharer's name.
    pub glass_to_glass: Vec<(String, Duration)>,
    /// One line per video encoder opened: its name and refused settings.
    pub encoders: Vec<String>,
    pub log_level: String,
    pub log_dir: Option<String>,
    /// The end of the newest log file.
    pub log_tail: String,
}

impl Report {
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Rudá {} (protocol v{}.{})\n",
            env!("CARGO_PKG_VERSION"),
            PROTO.major,
            PROTO.minor
        ));
        out.push_str(&format!(
            "OS: {} {}\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        let phase = match &self.snapshot.phase {
            Phase::Home => "home".to_string(),
            Phase::Joining(_) => "joining".to_string(),
            Phase::JoinEnded(outcome) => format!("join ended: {outcome:?}"),
            Phase::Room(room) => format!(
                "in a Room ({} Members, {})",
                room.members.len(),
                if room.owner { "owner" } else { "member" }
            ),
        };
        out.push_str(&format!("State: {phase}\n"));
        if let Some(e) = &self.snapshot.offline {
            out.push_str(&format!("Offline: {e}\n"));
        }
        if let Phase::Room(room) = &self.snapshot.phase {
            out.push_str(&format!("Sharing: {}\n", room.sharing));
            match &room.share_error {
                Some(ShareProblem::NoHardware) => out.push_str("Share error: no hardware video\n"),
                Some(ShareProblem::CaptureRevoked) => {
                    out.push_str("Share error: capture permission removed\n")
                }
                Some(ShareProblem::Failed(e)) => out.push_str(&format!("Share error: {e}\n")),
                Some(ShareProblem::EncoderFailed(e)) => {
                    out.push_str(&format!("Video encoder failed: {e}\n"))
                }
                None => {}
            }
        }
        out.push_str("Peers:\n");
        if self.snapshot.diagnostics.is_empty() {
            out.push_str("  none\n");
        }
        for peer in &self.snapshot.diagnostics {
            out.push_str(&format!("  {}\n", peer.line()));
        }
        out.push_str("Glass to glass:\n");
        if self.glass_to_glass.is_empty() {
            out.push_str("  none\n");
        }
        for (name, d) in &self.glass_to_glass {
            out.push_str(&format!("  {name}: {} ms\n", d.as_millis()));
        }
        for line in &self.encoders {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&format!("Log level: {}\n", self.log_level));
        if let Some(dir) = &self.log_dir {
            out.push_str(&format!("Log folder: {dir}\n"));
        }
        if !self.log_tail.is_empty() {
            out.push_str("Log tail:\n");
            out.push_str(&self.log_tail);
            if !self.log_tail.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

impl PeerDiag {
    /// One line: a short id, the path, round trip and clock offset.
    pub fn line(&self) -> String {
        let id: String = self
            .peer
            .0
            .iter()
            .take(4)
            .map(|b| format!("{b:02x}"))
            .collect();
        let path = match self.path {
            Path::Direct => "direct",
            Path::Relayed => "relayed",
        };
        let rtt = self
            .rtt
            .map_or("rtt ?".to_string(), |r| format!("rtt {} ms", r.as_millis()));
        let offset = self
            .offset_us
            .map_or("offset ?".to_string(), |o| format!("offset {o} us"));
        format!("{id}… {path}, {rtt}, {offset}")
    }
}

/// The last `max_bytes` of `text`, from a line start.
pub fn tail(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    match text[start..].find('\n') {
        Some(i) => &text[start + i + 1..],
        None => &text[start..],
    }
}
