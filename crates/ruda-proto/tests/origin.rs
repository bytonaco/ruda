use ruda_proto::{
    ControlMessage, FrameDecoder, ShareId, ShareSource, SourceKind, encode_frame,
    normalize_source_name,
};

fn message() -> ControlMessage {
    ControlMessage::ShareSource(ShareSource {
        share_id: ShareId(7),
        generation: 2,
        kind: SourceKind::Window,
        name: "Docs".into(),
    })
}

#[test]
fn share_source_round_trips() {
    let mut d = FrameDecoder::default();
    d.push(&encode_frame(&message()));
    assert_eq!(d.next_message(), Ok(Some(message())));
}

#[test]
fn share_source_bytes_are_frozen() {
    let frame = encode_frame(&message());
    let hex: String = frame.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "0c820b818407020164446f6373");
}

#[test]
fn source_names_are_cleaned_and_cut() {
    assert_eq!(normalize_source_name("  a\u{202e}b\nc "), "abc");
    assert_eq!(normalize_source_name(&"x".repeat(100)).len(), 64);
    assert_eq!(normalize_source_name("   "), "");
}
