//! The Fingerprint: 7 emoji from 42 bits of an EndpointId (SAS style), so
//! two people can compare them by eye or by voice. The emoji are the same
//! in every language; only their spoken names are translated.

use ruda_proto::EndpointId;

/// Matrix's SAS emoji (sas-emoji-v1), in its order. Index `i` is named by
/// the message `fingerprint-emoji-{i}`, which carries sas-emoji-v1-i18n's
/// name for it in each language.
pub const TABLE: [&str; 64] = [
    "🐶", "🐱", "🦁", "🐎", "🦄", "🐷", "🐘", "🐰", "🐼", "🐓", "🐧", "🐢", "🐟", "🐙", "🦋", "🌷",
    "🌳", "🌵", "🍄", "🌏", "🌙", "☁️", "🔥", "🍌", "🍎", "🍓", "🌽", "🍕", "🎂", "❤️", "😀", "🤖",
    "🎩", "👓", "🔧", "🎅", "👍", "☂️", "⌛", "⏰", "🎁", "💡", "📕", "✏️", "📎", "✂️", "🔒", "🔑",
    "🔨", "☎️", "🏁", "🚂", "🚲", "✈️", "🚀", "🏆", "⚽", "🎸", "🎺", "🔔", "⚓", "🎧", "📁", "📌",
];

/// Number of emoji in a Fingerprint.
pub const LEN: usize = 7;

/// The table index of each emoji: the first 42 bits, six at a time.
pub fn indices(id: &EndpointId) -> [usize; LEN] {
    let mut bits = 0u64;
    for b in &id.0[..6] {
        bits = bits << 8 | u64::from(*b);
    }
    // 48 bits read; keep the top 42.
    let bits = bits >> 6;
    std::array::from_fn(|i| ((bits >> (6 * (LEN - 1 - i))) & 0x3F) as usize)
}

/// The emoji, space separated.
pub fn glyphs(id: &EndpointId) -> String {
    indices(id).map(|i| TABLE[i]).join(" ")
}

/// The emoji's names in `lang`, comma separated, for reading aloud.
pub fn names(lang: &str, id: &EndpointId) -> String {
    indices(id)
        .map(|i| crate::i18n::emoji_name(lang, i))
        .join(", ")
}
