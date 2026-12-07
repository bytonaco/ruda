use ruda_proto::{
    Caps, Compat, ControlMessage, FrameDecoder, Incompatible, ProtoVersion, encode_frame,
    negotiate, update_notice,
};

const fn v(major: u16, minor: u16) -> ProtoVersion {
    ProtoVersion { major, minor }
}

#[test]
fn same_major_is_compatible_and_uses_the_lower_minor() {
    assert_eq!(negotiate(v(1, 0), v(1, 0)), Compat::Compatible { minor: 0 });
    assert_eq!(negotiate(v(1, 3), v(1, 1)), Compat::Compatible { minor: 1 });
    assert_eq!(negotiate(v(1, 1), v(1, 3)), Compat::Compatible { minor: 1 });
}

#[test]
fn major_mismatch_says_which_side_is_newer() {
    assert_eq!(
        negotiate(v(1, 4), v(2, 0)),
        Compat::Incompatible {
            peer_is_newer: true
        }
    );
    assert_eq!(
        negotiate(v(2, 0), v(1, 9)),
        Compat::Incompatible {
            peer_is_newer: false
        }
    );
}

#[test]
fn features_gate_on_caps_both_sides_have() {
    let both = Caps::HEVC_DECODE.intersect(Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0));
    assert_eq!(both, Caps::HEVC_DECODE);
    assert!(!both.contains(Caps::HEVC_ENCODE));
    assert_eq!(Caps::empty().intersect(Caps(u64::MAX)), Caps::empty());
}

#[test]
fn incompatible_round_trips_through_a_frame() {
    let msg = ControlMessage::Incompatible(Incompatible {
        proto: v(2, 0),
        app_version: "2.0.1".into(),
    });
    let mut d = FrameDecoder::default();
    d.push(&encode_frame(&msg));
    assert_eq!(d.next_message(), Ok(Some(msg)));
}

#[test]
fn update_notice_names_the_peer_and_its_version() {
    assert_eq!(update_notice("Ana", "2.0.1"), "Ana uses Rudá 2.0 · update");
    assert_eq!(update_notice("Ana", "1.12"), "Ana uses Rudá 1.12 · update");
    assert_eq!(
        update_notice("Ana", "weird"),
        "Ana uses Rudá weird · update"
    );
}
