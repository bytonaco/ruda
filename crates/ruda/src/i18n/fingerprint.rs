//! The Fingerprint: 7 emoji from 42 bits of a Peer's EndpointId, each
//! picked from a table of 64 (Matrix SAS emoji). Every locale shows the
//! same emoji so Peers using different languages can compare them; only
//! the names, from Matrix's `sas-emoji-v1-i18n`, are translated.

use ruda_proto::EndpointId;

/// How many emoji a Fingerprint shows.
pub const LEN: usize = 7;

/// Matrix SAS emoji table, in index order, with each emoji's message id.
pub const TABLE: [(&str, &str); 64] = [
    ("🐶", "emoji-dog"),
    ("🐱", "emoji-cat"),
    ("🦁", "emoji-lion"),
    ("🐎", "emoji-horse"),
    ("🦄", "emoji-unicorn"),
    ("🐷", "emoji-pig"),
    ("🐘", "emoji-elephant"),
    ("🐰", "emoji-rabbit"),
    ("🐼", "emoji-panda"),
    ("🐓", "emoji-rooster"),
    ("🐧", "emoji-penguin"),
    ("🐢", "emoji-turtle"),
    ("🐟", "emoji-fish"),
    ("🐙", "emoji-octopus"),
    ("🦋", "emoji-butterfly"),
    ("🌷", "emoji-flower"),
    ("🌳", "emoji-tree"),
    ("🌵", "emoji-cactus"),
    ("🍄", "emoji-mushroom"),
    ("🌏", "emoji-globe"),
    ("🌙", "emoji-moon"),
    ("☁️", "emoji-cloud"),
    ("🔥", "emoji-fire"),
    ("🍌", "emoji-banana"),
    ("🍎", "emoji-apple"),
    ("🍓", "emoji-strawberry"),
    ("🌽", "emoji-corn"),
    ("🍕", "emoji-pizza"),
    ("🎂", "emoji-cake"),
    ("❤️", "emoji-heart"),
    ("😀", "emoji-smiley"),
    ("🤖", "emoji-robot"),
    ("🎩", "emoji-hat"),
    ("👓", "emoji-glasses"),
    ("🔧", "emoji-spanner"),
    ("🎅", "emoji-santa"),
    ("👍", "emoji-thumbs-up"),
    ("☂️", "emoji-umbrella"),
    ("⌛", "emoji-hourglass"),
    ("⏰", "emoji-clock"),
    ("🎁", "emoji-gift"),
    ("💡", "emoji-light-bulb"),
    ("📕", "emoji-book"),
    ("✏️", "emoji-pencil"),
    ("📎", "emoji-paperclip"),
    ("✂️", "emoji-scissors"),
    ("🔒", "emoji-lock"),
    ("🔑", "emoji-key"),
    ("🔨", "emoji-hammer"),
    ("☎️", "emoji-telephone"),
    ("🏁", "emoji-flag"),
    ("🚂", "emoji-train"),
    ("🚲", "emoji-bicycle"),
    ("✈️", "emoji-aeroplane"),
    ("🚀", "emoji-rocket"),
    ("🏆", "emoji-trophy"),
    ("⚽", "emoji-ball"),
    ("🎸", "emoji-guitar"),
    ("🎺", "emoji-trumpet"),
    ("🔔", "emoji-bell"),
    ("⚓", "emoji-anchor"),
    ("🎧", "emoji-headphones"),
    ("📁", "emoji-folder"),
    ("📌", "emoji-pin"),
];

/// One emoji of a Fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FingerprintEmoji(u8);

impl FingerprintEmoji {
    /// Its position in the table, 0 to 63.
    pub fn index(self) -> u8 {
        self.0
    }

    /// The emoji itself: the same in every locale.
    pub fn symbol(self) -> &'static str {
        TABLE[usize::from(self.0)].0
    }

    /// Its name in the active locale, with the English name as fallback.
    pub fn name(self) -> String {
        super::LOADER.get(TABLE[usize::from(self.0)].1)
    }
}

/// The Fingerprint of `id`: its first 42 bits as seven 6-bit indices.
pub fn of(id: &EndpointId) -> [FingerprintEmoji; LEN] {
    let mut head = [0u8; 8];
    head[..6].copy_from_slice(&id.0[..6]);
    let bits = u64::from_be_bytes(head) >> 16;
    std::array::from_fn(|i| {
        let shift = 6 * (LEN - 1 - i);
        FingerprintEmoji(((bits >> (shift + 6)) & 63) as u8)
    })
}
