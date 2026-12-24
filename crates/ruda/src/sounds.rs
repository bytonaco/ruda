//! Short sounds for Room and Share events, heard only on this device.
//!
//! [`RoomSounds`] compares each driver snapshot with the one before it and
//! says which sound the change makes, if any. The tones are made in code.
//! [`play`] gives each its own output stream, apart from the Shares' audio;
//! a Share's audio capture leaves out everything this process plays.

use crate::state::{MemberLink, Phase, RoomView, ShareView, Snapshot};
use ruda_capture::audio::{CHANNELS, SAMPLE_RATE};
use ruda_media::Tile;
use ruda_proto::{Delivery, EndpointId, ShareId, ShareStatus};
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Least time between two sounds, so changes that come together make one.
const GAP: Duration = Duration::from_millis(500);
/// Least time before the same sound again, e.g. for links that drop one
/// after the other.
const REPEAT_GAP: Duration = Duration::from_secs(2);
/// A Member announces its live Share as soon as we are linked. One heard of
/// this soon after was already live when we entered the Room.
const ANNOUNCE: Duration = Duration::from_secs(2);

/// Peak level of a sound, of 1.0.
const LEVEL: f32 = 0.12;
/// How long each note fades in; it fades out over the rest.
const ATTACK: f32 = 0.008;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    MemberJoined,
    MemberLeft,
    ShareStarted,
    ShareStopped,
    /// "Reconnecting…": a Member's link dropped, or a watched Share's
    /// frames stopped.
    ConnectionLost,
    ConnectionBack,
    /// The Room is over for this Member, e.g. "Disconnected from Room".
    Disconnected,
}

impl Sound {
    pub const ALL: [Sound; 7] = [
        Sound::MemberJoined,
        Sound::MemberLeft,
        Sound::ShareStarted,
        Sound::ShareStopped,
        Sound::ConnectionLost,
        Sound::ConnectionBack,
        Sound::Disconnected,
    ];

    /// The notes in order: pitch in Hz and length in milliseconds. Good
    /// news rises, bad news falls.
    fn notes(self) -> &'static [(f32, u32)] {
        match self {
            Sound::MemberJoined => &[(523.25, 90), (783.99, 160)],
            Sound::MemberLeft => &[(783.99, 90), (523.25, 160)],
            Sound::ShareStarted => &[(659.26, 70), (830.61, 70), (987.77, 160)],
            Sound::ShareStopped => &[(987.77, 70), (830.61, 70), (659.26, 160)],
            Sound::ConnectionLost => &[(392.0, 110), (392.0, 160)],
            Sound::ConnectionBack => &[(392.0, 90), (587.33, 160)],
            Sound::Disconnected => &[(392.0, 120), (329.63, 120), (261.63, 220)],
        }
    }

    /// The sound as interleaved stereo at 48 kHz.
    pub fn clip(self) -> Vec<f32> {
        let rate = SAMPLE_RATE as f32;
        let mut out = Vec::new();
        for &(pitch, ms) in self.notes() {
            let frames = SAMPLE_RATE * ms / 1000;
            let length = frames as f32 / rate;
            for i in 0..frames {
                let t = i as f32 / rate;
                let fade_out = 1.0 - ((t - ATTACK) / (length - ATTACK)).max(0.0);
                let level = LEVEL * (t / ATTACK).min(1.0) * fade_out * fade_out;
                let sample = level * (TAU * pitch * t).sin();
                out.extend([sample; CHANNELS]);
            }
        }
        out
    }
}

/// Plays `sound` on the default output device, on a thread that ends with
/// it. A device that is missing or will not open only leaves a log line.
pub fn play(sound: Sound) {
    let spawned = std::thread::Builder::new()
        .name("ruda-sound".into())
        .spawn(move || {
            if let Err(e) = ruda_media::play_clip(sound.clip()) {
                tracing::debug!("sound {sound:?}: {e}");
            }
        });
    if let Err(e) = spawned {
        tracing::debug!("sound {sound:?}: {e}");
    }
}

/// The file beside the Profile that keeps the on/off choice.
fn path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("sounds")
}

/// Whether sounds are on: yes unless they were turned off.
pub fn load(profile_path: &Path) -> bool {
    std::fs::read_to_string(path(profile_path)).map_or(true, |s| s.trim() != "off")
}

pub fn save(profile_path: &Path, on: bool) -> std::io::Result<()> {
    if let Some(dir) = profile_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path(profile_path), if on { "on" } else { "off" })
}

/// Turns snapshots into sounds.
#[derive(Debug, Default)]
pub struct RoomSounds {
    /// The Room as last seen; `None` outside one.
    room: Option<Heard>,
    /// The latest sound, and when it was made.
    last: Option<(Duration, Sound)>,
}

/// What of a Room can make a sound.
#[derive(Debug, Default)]
struct Heard {
    sharing: bool,
    /// The other Members.
    members: BTreeMap<EndpointId, Member>,
}

#[derive(Clone, Debug, Default)]
struct Member {
    share: Option<ShareId>,
    announce: Announce,
    link: Health,
    /// Its Share's tile, while watched.
    tile: Health,
}

/// Whether a Share new to us may have been live before we entered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Announce {
    /// It was in the Room when we entered, and we are not linked yet.
    Waiting,
    /// Linked: what it announces until then is not news.
    Until(Duration),
    #[default]
    Done,
}

/// A connection. Only one that worked can drop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Health {
    #[default]
    Unknown,
    Up,
    Down,
}

impl Health {
    fn drop_if_up(&mut self) {
        if *self == Health::Up {
            *self = Health::Down;
        }
    }
}

impl Member {
    fn down(&self) -> bool {
        self.link == Health::Down || self.tile == Health::Down
    }

    /// Takes in how `share`'s tile and the link look now.
    fn observe(&mut self, linked: bool, link: MemberLink, share: Option<&ShareView>, live: bool) {
        if link != MemberLink::Ok {
            self.link.drop_if_up();
        } else if linked {
            self.link = Health::Up;
        }
        match share {
            // Paused, by its Sharer or for a slow path, it has no frames to
            // miss.
            Some(s) if s.watching && live && !s.failed && s.delivery != Delivery::Paused => {
                match s.stall {
                    Tile::Live => self.tile = Health::Up,
                    Tile::Frozen => {}
                    Tile::Reconnecting => self.tile.drop_if_up(),
                }
            }
            _ => self.tile = Health::Unknown,
        }
    }
}

impl RoomSounds {
    /// The sound `snapshot` makes at `now`, if it changed something worth
    /// one. Entering a Room and leaving it are silent.
    pub fn next(&mut self, now: Duration, snapshot: &Snapshot) -> Option<Sound> {
        let sound = match &snapshot.phase {
            Phase::Room(room) => self.in_room(now, room, snapshot),
            Phase::JoinEnded(_) => self.room.take().map(|_| Sound::Disconnected),
            Phase::Home | Phase::Joining(_) => {
                self.room = None;
                None
            }
        }?;
        if let Some((at, last)) = self.last {
            let gap = if last == sound { REPEAT_GAP } else { GAP };
            // The Room being over is never dropped for coming soon after.
            if sound != Sound::Disconnected && now < at + gap {
                return None;
            }
        }
        self.last = Some((now, sound));
        Some(sound)
    }

    fn in_room(&mut self, now: Duration, room: &RoomView, snapshot: &Snapshot) -> Option<Sound> {
        let entering = self.room.is_none();
        let old = self.room.take().unwrap_or_default();
        let mut new = Heard {
            sharing: room.sharing,
            members: BTreeMap::new(),
        };
        let mut joined = false;
        let mut started = room.sharing && !old.sharing;
        let mut stopped = old.sharing && !room.sharing;
        let mut dropped = false;
        let mut back = false;
        for (i, &id) in room.member_ids.iter().enumerate() {
            if Some(id) == room.local {
                continue;
            }
            let before = old.members.get(&id);
            joined |= before.is_none();
            let mut member = before.cloned().unwrap_or_default();
            if entering {
                member.announce = Announce::Waiting;
            }
            let was = member.clone();

            let linked = snapshot.diagnostics.iter().any(|d| d.peer == id);
            let link = room.links.get(i).copied().unwrap_or_default();
            let share = room.shares.iter().find(|s| s.sharer == id);
            let live = room
                .statuses
                .iter()
                .find(|(sharer, _)| *sharer == id)
                .is_none_or(|(_, status)| *status == ShareStatus::Live);
            member.observe(linked, link, share, live);
            dropped |= member.down() && !was.down();
            // A tile no longer watched did not come back.
            back |= was.down()
                && !member.down()
                && [(was.link, member.link), (was.tile, member.tile)]
                    .contains(&(Health::Down, Health::Up));

            match member.announce {
                Announce::Waiting if linked => member.announce = Announce::Until(now + ANNOUNCE),
                Announce::Until(end) if now >= end => member.announce = Announce::Done,
                _ => {}
            }
            member.share = share.map(|s| s.share_id);
            if member.share.is_some() && member.share != was.share {
                started |= member.announce == Announce::Done;
                member.announce = Announce::Done;
            }
            stopped |= was.share.is_some() && member.share.is_none();
            new.members.insert(id, member);
        }
        let left = old.members.keys().any(|id| !new.members.contains_key(id));
        self.room = Some(new);
        if entering {
            return None;
        }
        // One sound per snapshot: the change that explains the others.
        [
            (dropped, Sound::ConnectionLost),
            (left, Sound::MemberLeft),
            (joined, Sound::MemberJoined),
            (started, Sound::ShareStarted),
            (stopped, Sound::ShareStopped),
            (back, Sound::ConnectionBack),
        ]
        .into_iter()
        .find_map(|(happened, sound)| happened.then_some(sound))
    }
}
