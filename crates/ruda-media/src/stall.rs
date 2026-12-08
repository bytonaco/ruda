use std::time::Duration;

/// A tile with no decodable frame for this long dims and shows
/// "Reconnecting…".
pub const STALL_UI_AFTER: Duration = Duration::from_secs(1);

/// What a Viewer's tile for one Share shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    Live,
    /// The last frame, held, with audio muted.
    Frozen,
    /// The last frame, dimmed, with "Reconnecting…" and audio muted.
    Reconnecting,
}

impl Tile {
    pub fn audio_muted(self) -> bool {
        self != Tile::Live
    }

    pub fn dimmed(self) -> bool {
        self == Tile::Reconnecting
    }
}

/// Watches one watched Share's frames for the stall UI. Sans-IO: the
/// caller passes the time. Paused or minimised Shares show their own
/// state instead; the caller checks `ShareStatus` first.
#[derive(Clone, Debug, Default)]
pub struct StallWatch {
    last_frame: Option<Duration>,
    gap: Option<Duration>,
}

impl StallWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// A frame was decoded and shown.
    pub fn frame(&mut self, now: Duration) {
        self.last_frame = Some(now);
        self.gap = None;
    }

    /// Frames stopped coming: the link to the Sharer dropped.
    pub fn gap(&mut self, now: Duration) {
        self.gap.get_or_insert(now);
    }

    /// The link to the Sharer is down right now.
    pub fn link_down(&self) -> bool {
        self.gap.is_some()
    }

    pub fn tile(&self, now: Duration) -> Tile {
        let Some(since) = self.last_frame.or(self.gap) else {
            return Tile::Live;
        };
        if now >= since + STALL_UI_AFTER {
            Tile::Reconnecting
        } else if self.gap.is_some() {
            Tile::Frozen
        } else {
            Tile::Live
        }
    }
}
