//! Locale choice, formatting and the Fingerprint, none of which touch the
//! process-wide UI language (that is `tests/language.rs`).

use ruda::i18n::drift;
use ruda::i18n::fingerprint::{self, TABLE};
use ruda::i18n::format::{date, decimal, integer, list};
use ruda::i18n::{Language, Locale};
use ruda::link;
use ruda_proto::EndpointId;

#[test]
fn os_languages_negotiate_to_the_three_locales() {
    let pick = |tags: &[&str]| Locale::negotiate(tags);
    assert_eq!(pick(&["en-US"]), Locale::En);
    assert_eq!(pick(&["es"]), Locale::Es);
    assert_eq!(pick(&["es-MX"]), Locale::Es);
    assert_eq!(pick(&["es-ES"]), Locale::Es);
    assert_eq!(pick(&["es-419"]), Locale::Es);
    assert_eq!(pick(&["pt"]), Locale::PtBr);
    assert_eq!(pick(&["pt-BR"]), Locale::PtBr);
    assert_eq!(pick(&["pt-PT"]), Locale::PtBr);
    assert_eq!(pick(&["fr-FR"]), Locale::En);
    assert_eq!(pick(&["ja", "de"]), Locale::En);
    assert_eq!(pick(&[]), Locale::En);
    // The first language Rudá has wins, in the user's order.
    assert_eq!(pick(&["fr-FR", "es-MX", "pt-BR"]), Locale::Es);
    assert_eq!(pick(&["pt-PT", "es"]), Locale::PtBr);
    // macOS may hand over underscores; junk is ignored.
    assert_eq!(pick(&["pt_BR"]), Locale::PtBr);
    assert_eq!(pick(&["!!", "es"]), Locale::Es);
}

#[test]
fn an_override_beats_the_os_language() {
    let system = ["pt-BR"];
    assert_eq!(Language::System.resolve(&system), Locale::PtBr);
    assert_eq!(Language::Fixed(Locale::En).resolve(&system), Locale::En);
    assert_eq!(Language::Fixed(Locale::Es).resolve(&system), Locale::Es);
}

#[test]
fn language_settings_round_trip() {
    for language in Language::ALL {
        assert_eq!(Language::from_setting(language.setting()), Some(language));
    }
    assert_eq!(
        Language::from_setting(" es\n"),
        Some(Language::Fixed(Locale::Es))
    );
    assert_eq!(Language::from_setting("fr"), None);
}

#[test]
fn numbers_use_the_locale_separators() {
    assert_eq!(decimal("1234.5", Locale::En), "1,234.5");
    assert_eq!(decimal("1234.5", Locale::PtBr), "1.234,5");
    assert_eq!(decimal("12345.5", Locale::Es), "12.345,5");
    // Spanish leaves four digits ungrouped.
    assert_eq!(decimal("1234.5", Locale::Es), "1234,5");
    assert_eq!(decimal("-1234567", Locale::En), "-1,234,567");
    assert_eq!(decimal("0.25", Locale::Es), "0,25");
    assert_eq!(integer(8, Locale::PtBr), "8");
    assert_eq!(integer(1_000_000, Locale::PtBr), "1.000.000");
}

#[test]
fn dates_follow_the_locale_order() {
    assert_eq!(date(2026, 12, 5, Locale::En), "12/5/2026");
    assert_eq!(date(2026, 12, 5, Locale::Es), "5/12/2026");
    assert_eq!(date(2026, 12, 5, Locale::PtBr), "5/12/2026");
}

#[test]
fn lists_join_with_the_locale_conjunction() {
    let names = ["Ana", "Bruno", "Carla"];
    assert_eq!(list(&names, Locale::En), "Ana, Bruno, and Carla");
    assert_eq!(list(&names, Locale::Es), "Ana, Bruno y Carla");
    assert_eq!(list(&names, Locale::PtBr), "Ana, Bruno e Carla");
    assert_eq!(list(&names[..2], Locale::En), "Ana and Bruno");
    assert_eq!(list(&names[..2], Locale::PtBr), "Ana e Bruno");
    assert_eq!(list(&["Ana", "Ignacio"], Locale::Es), "Ana e Ignacio");
    assert_eq!(list(&["Ana"], Locale::Es), "Ana");
    assert_eq!(list::<&str>(&[], Locale::Es), "");
}

#[test]
fn fingerprint_is_seven_emoji_from_42_bits() {
    let mut id = [0u8; 32];
    // 0b000001 000010 000011 000100 000101 000110 000111 then 6 spare bits.
    id[..6].copy_from_slice(&[
        0b0000_0100,
        0b0010_0000,
        0b1100_0100,
        0b0001_0100,
        0b0110_0001,
        0b1111_1111,
    ]);
    let fp = fingerprint::of(&EndpointId(id));
    assert_eq!(fp.map(|e| e.index()), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(fp[0].symbol(), "🐱");
    // Bits past the 42nd do not matter.
    id[5] = 0b1100_0000;
    id[31] = 9;
    assert_eq!(fingerprint::of(&EndpointId(id)), fp);
}

#[test]
fn fingerprint_table_has_64_distinct_emoji_with_names() {
    let en = drift::messages(include_str!("../i18n/en/ruda.ftl")).unwrap();
    let symbols: std::collections::BTreeSet<_> = TABLE.iter().map(|(e, _)| *e).collect();
    assert_eq!(symbols.len(), 64);
    for (_, id) in TABLE {
        assert!(en.contains_key(id), "no en name for {id}");
    }
}

#[test]
fn invite_link_is_found_in_a_copied_message() {
    assert_eq!(
        link::find_invite("Join my Room on Rudá: ruda://join/abc"),
        Some("ruda://join/abc")
    );
    assert_eq!(
        link::find_invite("  ruda://join/abc \n"),
        Some("ruda://join/abc")
    );
    assert_eq!(
        link::find_invite("Únete a mi Sala en Rudá: RUDA://join/x"),
        Some("RUDA://join/x")
    );
    assert_eq!(link::find_invite("https://example.com"), None);
}

// The drift checker itself, on small fixtures.

#[test]
fn drift_finds_missing_extra_and_changed_messages() {
    let en = drift::messages("a = One\nb = { $x } and { $y }\nc = Same\n-term = T\n").unwrap();
    let ok = drift::messages("a = Uno\nb = { $y } y { $x }\nc = Igual\n-term = T\n").unwrap();
    assert!(drift::compare(&en, &ok, "es").is_empty());

    let bad = drift::messages("b = { $x }\nc = Igual\nd = Extra\n").unwrap();
    let problems = drift::compare(&en, &bad, "es");
    assert_eq!(problems.len(), 4, "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("missing message `a`")));
    assert!(
        problems
            .iter()
            .any(|p| p.contains("missing message `-term`"))
    );
    assert!(problems.iter().any(|p| p.contains("`b` uses arguments")));
    assert!(problems.iter().any(|p| p.contains("`d` is not in en")));
}

#[test]
fn drift_sees_arguments_inside_selectors_and_attributes() {
    let en = drift::messages(
        "n = { $count ->\n    [one] { $name } one\n   *[other] { $name } many\n }\n",
    )
    .unwrap();
    assert_eq!(
        en["n"].iter().map(String::as_str).collect::<Vec<_>>(),
        ["count", "name"]
    );
    let attr = drift::messages("m = M\n    .tip = { $who }\n").unwrap();
    assert!(attr["m"].contains("who"));
}

/// The shipped bundles agree with `en`. A dev build only warns (the build
/// script already printed it); a release build, with `RUDA_I18N_STRICT`
/// set, fails.
#[test]
fn shipped_translations_match_en() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut problems = drift::check_dir(&root.join("i18n"));
    problems.extend(drift::check_info_plist_strings(
        &root.join("../../packaging/macos"),
    ));
    let strict = std::env::var("RUDA_I18N_STRICT").is_ok_and(|v| !v.is_empty() && v != "0");
    for problem in &problems {
        eprintln!("warning: translation drift: {problem}");
    }
    assert!(
        !strict || problems.is_empty(),
        "translation drift in a release build: {problems:#?}"
    );
}
