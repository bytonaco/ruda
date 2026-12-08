//! Known Peers: every Peer this device shared a Room with, one record per
//! EndpointId with the latest Profile, avatar and last-seen day. A newer
//! receipt overwrites; there is no history, no eviction and no cap. The
//! Nickname is local and never sent.

use crate::avatar;
use ruda_proto::{EndpointId, normalize_name};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeer {
    /// The latest Profile name received.
    pub name: String,
    /// The latest avatar received: a 256x256 JPEG.
    pub avatar: Option<Arc<[u8]>>,
    /// The name this device gave them; never sent.
    pub nickname: Option<String>,
    /// Days since 1970-01-01 (UTC) of the last Room shared.
    pub last_seen: u64,
}

pub struct KnownPeers {
    dir: Option<PathBuf>,
    today: Box<dyn Fn() -> u64 + Send>,
    peers: BTreeMap<EndpointId, KnownPeer>,
}

/// Today as days since 1970-01-01 (UTC).
pub fn system_today() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// Where the records live: a folder beside the Profile.
pub fn default_dir(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("known-peers")
}

/// "Nickname (Profile name)" when they differ, else the Profile name.
pub fn display_name(nickname: Option<&str>, name: &str) -> String {
    match nickname {
        Some(nick) if nick != name => format!("{nick} ({name})"),
        _ => name.to_string(),
    }
}

/// `YYYY-MM-DD` for days since 1970-01-01.
pub fn format_date(days: u64) -> String {
    // Civil-from-days (Howard Hinnant).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn hex(id: &EndpointId) -> String {
    id.0.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<EndpointId> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut id = [0u8; 32];
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(EndpointId(id))
}

impl KnownPeers {
    /// Records kept in memory only.
    pub fn new(today: impl Fn() -> u64 + Send + 'static) -> Self {
        KnownPeers {
            dir: None,
            today: Box::new(today),
            peers: BTreeMap::new(),
        }
    }

    /// Records kept in `dir`, read back now.
    pub fn open(dir: PathBuf, today: impl Fn() -> u64 + Send + 'static) -> Self {
        let mut peers = KnownPeers {
            peers: load(&dir),
            dir: Some(dir),
            today: Box::new(today),
        };
        peers.peers.retain(|_, p| !p.name.is_empty());
        peers
    }

    /// Records kept in `dir`, dated by the system clock.
    pub fn persistent(dir: PathBuf) -> Self {
        Self::open(dir, system_today)
    }

    pub fn get(&self, id: &EndpointId) -> Option<&KnownPeer> {
        self.peers.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&EndpointId, &KnownPeer)> {
        self.peers.iter()
    }

    /// Notes a Peer shared a Room with us just now. `avatar` is the newest
    /// one received, if any; without one the saved avatar stays.
    pub fn record(&mut self, id: EndpointId, name: &str, avatar: Option<&[u8]>) {
        if name.is_empty() {
            return;
        }
        let today = (self.today)();
        let old = self.peers.get(&id);
        let new_avatar = match (avatar, old.and_then(|p| p.avatar.as_ref())) {
            (Some(a), Some(kept)) if **kept == *a => Some(kept.clone()),
            (Some(a), _) => Some(Arc::from(a)),
            (None, kept) => kept.cloned(),
        };
        let new = KnownPeer {
            name: name.to_string(),
            avatar: new_avatar,
            nickname: old.and_then(|p| p.nickname.clone()),
            last_seen: today,
        };
        if old != Some(&new) {
            self.peers.insert(id, new);
            self.persist(&id);
        }
    }

    /// The Peer removed its avatar: drop the saved one.
    pub fn clear_avatar(&mut self, id: &EndpointId) {
        if let Some(peer) = self.peers.get_mut(id)
            && peer.avatar.take().is_some()
        {
            self.persist(id);
        }
    }

    /// Sets or, for blank text, clears the Nickname. `false` if `id` is not
    /// a Known Peer.
    pub fn set_nickname(&mut self, id: EndpointId, nickname: &str) -> bool {
        let nick = normalize_name(nickname);
        let Some(peer) = self.peers.get_mut(&id) else {
            return false;
        };
        peer.nickname = (!nick.is_empty()).then_some(nick);
        self.persist(&id);
        true
    }

    /// Deletes the record and its avatar.
    pub fn forget(&mut self, id: &EndpointId) {
        self.peers.remove(id);
        if let Some(dir) = &self.dir {
            let _ = std::fs::remove_file(dir.join(format!("{}.peer", hex(id))));
            let _ = std::fs::remove_file(dir.join(format!("{}.jpg", hex(id))));
        }
    }

    fn persist(&self, id: &EndpointId) {
        let (Some(dir), Some(peer)) = (&self.dir, self.peers.get(id)) else {
            return;
        };
        // Disk trouble must not stop the Room; the record stays in memory.
        let _ = std::fs::create_dir_all(dir);
        let mut text = format!("last_seen={}\n", peer.last_seen);
        if let Some(nick) = &peer.nickname {
            text.push_str(&format!("nickname={nick}\n"));
        }
        text.push_str(&format!("name={}\n", peer.name));
        let _ = std::fs::write(dir.join(format!("{}.peer", hex(id))), text);
        let jpg = dir.join(format!("{}.jpg", hex(id)));
        match &peer.avatar {
            Some(bytes) => {
                let _ = std::fs::write(jpg, bytes);
            }
            None => {
                let _ = std::fs::remove_file(jpg);
            }
        }
    }
}

fn load(dir: &Path) -> BTreeMap<EndpointId, KnownPeer> {
    let mut peers = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return peers;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".peer"))
            .and_then(from_hex)
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut peer = KnownPeer {
            name: String::new(),
            avatar: None,
            nickname: None,
            last_seen: 0,
        };
        for line in text.lines() {
            match line.split_once('=') {
                Some(("last_seen", v)) => peer.last_seen = v.parse().unwrap_or(0),
                Some(("nickname", v)) if !v.is_empty() => peer.nickname = Some(v.to_string()),
                Some(("name", v)) => peer.name = v.to_string(),
                _ => {}
            }
        }
        peer.avatar = std::fs::read(path.with_extension("jpg"))
            .ok()
            .filter(|b| avatar::check_decodes(b))
            .map(Arc::from);
        peers.insert(id, peer);
    }
    peers
}
