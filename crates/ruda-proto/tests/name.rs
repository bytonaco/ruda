use proptest::prelude::*;
use ruda_proto::{MAX_NAME_GRAPHEMES, initials, normalize_name};
use unicode_segmentation::UnicodeSegmentation;

#[test]
fn trims_and_keeps_inner_spaces() {
    assert_eq!(normalize_name("  Ana  Maria \n"), "Ana  Maria");
}

#[test]
fn composes_to_nfc() {
    assert_eq!(normalize_name("Jose\u{301}"), "Jos\u{e9}");
}

#[test]
fn strips_control_newline_and_bidi() {
    assert_eq!(
        normalize_name("A\u{0}b\nc\u{202E}d\u{2066}e\u{200F}"),
        "Abcde"
    );
}

#[test]
fn cuts_to_32_grapheme_clusters_not_chars() {
    // Each family emoji is one cluster of several chars.
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    let out = normalize_name(&family.repeat(40));
    assert_eq!(out.graphemes(true).count(), MAX_NAME_GRAPHEMES);
    assert_eq!(out, family.repeat(32));
}

#[test]
fn any_script_passes() {
    assert_eq!(normalize_name("\u{5C71}\u{7530}"), "\u{5C71}\u{7530}");
    assert_eq!(normalize_name("\u{1F680} Rud\u{e1}"), "\u{1F680} Rud\u{e1}");
}

#[test]
fn nothing_left_is_empty() {
    assert_eq!(normalize_name(" \n\u{202E} "), "");
}

#[test]
fn initials_take_two_words() {
    assert_eq!(initials("ana maria souza"), "AM");
    assert_eq!(initials("Bia"), "B");
    assert_eq!(initials("  "), "");
    assert_eq!(initials("\u{1F680} go"), "\u{1F680}G");
    assert_eq!(
        initials("\u{5C71}\u{7530}"),
        "\u{5C71}\u{7530}".graphemes(true).next().unwrap()
    );
}

proptest! {
    #[test]
    fn normalised_names_are_stable_and_within_rules(
        raw in prop_oneof![
            "\\PC{0,80}",
            "[ \\n\\u{202E}a\\u{301}e\\u{1F468}\\u{200D}]{0,80}",
        ]
    ) {
        let once = normalize_name(&raw);
        prop_assert_eq!(normalize_name(&once), once.clone());
        prop_assert!(once.graphemes(true).count() <= MAX_NAME_GRAPHEMES);
        prop_assert!(once.chars().all(|c| !c.is_control()));
        prop_assert_eq!(once.trim(), once.as_str());
    }

    #[test]
    fn any_input_never_panics(raw in any::<String>()) {
        let _ = normalize_name(&raw);
        let _ = initials(&raw);
    }
}
