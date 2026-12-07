//! Profile name rules. The sender applies them and every receiver applies
//! them again, truncating rather than rejecting.

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Most grapheme clusters in a Profile name.
pub const MAX_NAME_GRAPHEMES: usize = 32;

/// Bidi embedding, override and isolate controls, and the marks.
fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// The name as it is shown: control, newline and bidi characters stripped,
/// NFC, trimmed, at most [`MAX_NAME_GRAPHEMES`] clusters. Empty when
/// nothing is left; the sender must refuse that, a receiver shows a fallback.
pub fn normalize_name(raw: &str) -> String {
    let stripped: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_bidi(*c))
        .collect();
    let nfc: String = stripped.nfc().collect();
    let kept: String = nfc
        .trim()
        .graphemes(true)
        .take(MAX_NAME_GRAPHEMES)
        .collect();
    // Cutting can leave a space at the end.
    kept.trim_end().to_string()
}

/// The first grapheme of each of the first two words, uppercased where the
/// script has case. A one-word name gives one letter.
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .take(2)
        .filter_map(|w| w.graphemes(true).next())
        .map(str::to_uppercase)
        .collect()
}
