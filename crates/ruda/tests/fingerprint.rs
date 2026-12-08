//! The Fingerprint: 7 emoji from 42 bits of the EndpointId.

use ruda::fingerprint::{self, TABLE};
use ruda_proto::EndpointId;
use std::collections::BTreeSet;

#[test]
fn table_has_64_distinct_emoji() {
    assert_eq!(TABLE.len(), 64);
    assert_eq!(TABLE.iter().collect::<BTreeSet<_>>().len(), 64);
}

#[test]
fn takes_the_first_42_bits_six_at_a_time() {
    // 000001 000010 000011 000100 000101 000110 000111, then ignored bits.
    let mut id = [0xFF; 32];
    id[..6].copy_from_slice(&[
        0b0000_0100,
        0b0010_0000,
        0b1100_0100,
        0b0001_0100,
        0b0110_0001,
        0b1111_1111,
    ]);
    assert_eq!(fingerprint::indices(&EndpointId(id)), [1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn bits_past_the_42nd_do_not_matter() {
    let mut a = [7u8; 32];
    let mut b = a;
    a[5] = 0b1100_0000;
    b[5] = 0b1111_1111;
    b[20] = 0;
    assert_eq!(
        fingerprint::indices(&EndpointId(a)),
        fingerprint::indices(&EndpointId(b))
    );
}

#[test]
fn glyphs_are_seven_emoji_from_the_table() {
    let glyphs = fingerprint::glyphs(&EndpointId([9; 32]));
    assert_eq!(glyphs.split(' ').count(), 7);
    assert!(glyphs.split(' ').all(|g| TABLE.contains(&g)));
}

#[test]
fn every_language_names_every_emoji_distinctly() {
    for lang in ["en", "es", "pt-BR"] {
        let names: Vec<String> = (0..64).map(|i| ruda::i18n::emoji_name(lang, i)).collect();
        assert!(
            names
                .iter()
                .all(|n| !n.is_empty() && !n.starts_with("No localization")),
            "{lang}: {names:?}"
        );
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), 64, "{lang}");
    }
}

#[test]
fn names_follow_the_glyph_order() {
    let id = EndpointId([0; 32]);
    assert_eq!(fingerprint::indices(&id), [0; 7]);
    assert_eq!(fingerprint::names("en", &id), ["Dog"; 7].join(", "));
    assert_eq!(fingerprint::names("es", &id), ["Perro"; 7].join(", "));
    assert_eq!(fingerprint::names("pt-BR", &id), ["Cachorro"; 7].join(", "));
}

#[test]
fn the_table_is_matrix_sas_emoji_v1_with_its_names() {
    // Spot checks against matrix-spec data-definitions/sas-emoji.json.
    assert_eq!((TABLE[2], TABLE[3], TABLE[63]), ("🦁", "🐎", "📌"));
    let name = |lang, i| ruda::i18n::emoji_name(lang, i);
    assert_eq!(name("en", 2), "Lion");
    assert_eq!(name("es", 36), "Pulgar arriba");
    assert_eq!(name("pt-BR", 63), "Alfinete");
}
