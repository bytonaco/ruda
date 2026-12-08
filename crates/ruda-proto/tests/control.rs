use ruda_proto::{
    Admitted, Caps, CloseCode, ControlMessage, EndpointId, FrameDecoder, FrameError, Hello,
    HelloKind, InviteToken, MAX_CONTROL_MESSAGE, PROTO, Profile, ProtoVersion, RoomId, Roster,
    RosterEntry, Welcome, encode_frame, varint,
};

fn hello() -> Hello {
    Hello {
        proto: PROTO,
        app_version: "0.1.0".into(),
        caps: Caps::HEVC_DECODE,
        room_id: RoomId([7; 16]),
        kind: HelloKind::Knock {
            invite_token: InviteToken([9; 16]),
            profile: Profile { name: "Ana".into() },
        },
    }
}

fn decode_all(bytes: &[u8]) -> Vec<ControlMessage> {
    let mut decoder = FrameDecoder::default();
    decoder.push(bytes);
    let mut out = Vec::new();
    while let Some(msg) = decoder.next_message().unwrap() {
        out.push(msg);
    }
    out
}

#[test]
fn varint_uses_leb128() {
    let mut buf = Vec::new();
    varint::write(300, &mut buf);
    assert_eq!(buf, [0xac, 0x02]);
    assert_eq!(varint::read(&buf), Some((300, 2)));
    assert_eq!(varint::read(&[0x80]), None);
}

#[test]
fn close_codes_are_numbered_zero_to_ten() {
    let expected = [
        (0, CloseCode::Leave),
        (1, CloseCode::RoomEnded),
        (2, CloseCode::Removed),
        (3, CloseCode::DroppedAfterGrace),
        (4, CloseCode::ProtocolIncompatible),
        (5, CloseCode::Declined),
        (6, CloseCode::RoomFull),
        (7, CloseCode::AdmissionTimeout),
        (8, CloseCode::Refused),
        (9, CloseCode::Superseded),
        (10, CloseCode::InternalError),
    ];
    for (n, code) in expected {
        assert_eq!(code.code(), n);
        assert_eq!(CloseCode::from_code(n), Some(code));
    }
    assert_eq!(CloseCode::from_code(11), None);
}

#[test]
fn control_messages_round_trip_through_frames() {
    let roster = Roster {
        epoch: 3,
        members: vec![RosterEntry {
            endpoint_id: EndpointId([1; 32]),
            relay_url: "https://relay.example".into(),
            name: "Ana".into(),
        }],
    };
    let msgs = vec![
        ControlMessage::Hello(hello()),
        ControlMessage::Welcome(Welcome {
            proto: ProtoVersion { major: 1, minor: 0 },
            app_version: "0.1.0".into(),
            caps: Caps::empty(),
        }),
        ControlMessage::Admitted(Admitted { roster }),
    ];
    let mut stream = Vec::new();
    for msg in &msgs {
        stream.extend(encode_frame(msg));
    }
    assert_eq!(decode_all(&stream), msgs);
}

#[test]
fn frames_split_across_pushes_decode_once_complete() {
    let bytes = encode_frame(&ControlMessage::Hello(hello()));
    let mut decoder = FrameDecoder::default();
    let (a, b) = bytes.split_at(bytes.len() / 2);
    decoder.push(a);
    assert_eq!(decoder.next_message().unwrap(), None);
    decoder.push(b);
    assert_eq!(
        decoder.next_message().unwrap(),
        Some(ControlMessage::Hello(hello()))
    );
}

#[test]
fn hello_golden_bytes() {
    // Wire freeze: changing an index or field order breaks this vector.
    let bytes = encode_frame(&ControlMessage::Hello(hello()));
    let expected: Vec<u8> = [
        &[0x38][..],         // varint frame length (56)
        &[0x82, 0x00],       // [variant 0 = Hello,
        &[0x81],             //  [hello]
        &[0x85],             //  hello [proto, app_version, caps, room_id, kind]
        &[0x82, 0x01, 0x00], //  proto [1, 0]
        &[0x65],             //  "0.1.0"
        b"0.1.0",
        &[0x01], //  caps = HEVC_DECODE
        &[0x50], //  room_id bytes(16)
        &[7; 16],
        &[0x82, 0x00], //  kind [variant 0 = Knock,
        &[0x82],       //   [invite_token, profile]
        &[0x50],
        &[9; 16],
        &[0x81, 0x63], //   profile ["Ana"]
        b"Ana",
    ]
    .concat();
    assert_eq!(bytes, expected);
}

#[test]
fn oversized_frame_is_rejected() {
    let mut buf = Vec::new();
    varint::write(MAX_CONTROL_MESSAGE as u64 + 1, &mut buf);
    let mut decoder = FrameDecoder::default();
    decoder.push(&buf);
    assert_eq!(decoder.next_message(), Err(FrameError::TooLarge));
}

#[test]
fn unknown_variant_is_skipped() {
    // [99, []] is a message variant this build does not know.
    let body = [0x82, 0x18, 0x63, 0x80];
    let mut stream = vec![body.len() as u8];
    stream.extend(body);
    stream.extend(encode_frame(&ControlMessage::Hello(hello())));
    assert_eq!(decode_all(&stream), vec![ControlMessage::Hello(hello())]);
}

#[test]
fn unknown_trailing_fields_are_skipped() {
    // Profile with an extra index 1 field from a newer minor version.
    let body: Vec<u8> = [
        &[0x82, 0x00, 0x81, 0x85, 0x82, 0x01, 0x00, 0x65][..],
        b"0.1.0",
        &[0x00, 0x50],
        &[7; 16],
        &[0x82, 0x00, 0x82, 0x50],
        &[9; 16],
        &[0x82, 0x63],
        b"Ana",
        &[0xf5],
    ]
    .concat();
    let mut stream = vec![body.len() as u8];
    stream.extend(body);
    let msgs = decode_all(&stream);
    let ControlMessage::Hello(h) = &msgs[0] else {
        panic!("not hello")
    };
    let HelloKind::Knock { profile, .. } = &h.kind else {
        panic!("not a knock")
    };
    assert_eq!(profile.name, "Ana");
}

fn offer() -> Hello {
    Hello {
        kind: HelloKind::InviteOffer {
            invite: ruda_proto::Invite {
                owner: EndpointId([1; 32]),
                relay_url: "https://r.example".into(),
                room_id: RoomId([7; 16]),
                token: InviteToken([9; 16]),
            },
            profile: Profile { name: "Ana".into() },
        },
        ..hello()
    }
}

#[test]
fn invite_offer_round_trips_as_hello_kind_three() {
    let bytes = encode_frame(&ControlMessage::Hello(offer()));
    assert_eq!(decode_all(&bytes), vec![ControlMessage::Hello(offer())]);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, INVITE_OFFER_GOLDEN);
}

#[test]
fn invite_offer_with_a_corrupt_invite_is_malformed() {
    let mut bytes = encode_frame(&ControlMessage::Hello(offer()));
    // The invite is a byte string starting with its version byte.
    let at = bytes
        .windows(3)
        .position(|w| w == [0x58, 0x52, 0x01])
        .unwrap()
        + 2;
    bytes[at] = 99;
    let mut d = FrameDecoder::default();
    d.push(&bytes);
    assert_eq!(d.next_message(), Err(FrameError::Malformed));
}

const INVITE_OFFER_GOLDEN: &str = "7b8200818582010065302e312e300150070707070707070707070707070707078203825852010101010101010101010101010101010101010101010101010101010101010101070707070707070707070707070707070909090909090909090909090909090968747470733a2f2f722e6578616d706c658163416e61";

#[test]
fn mesh_hello_carries_the_roster_epoch() {
    let mesh = Hello {
        kind: HelloKind::Mesh { roster_epoch: 5 },
        ..hello()
    };
    let bytes = encode_frame(&ControlMessage::Hello(mesh.clone()));
    // Index 1 is `Resume`: Mesh is variant 2.
    assert!(bytes.ends_with(&[0x82, 0x02, 0x81, 0x05]), "{bytes:02x?}");
    assert_eq!(decode_all(&bytes), vec![ControlMessage::Hello(mesh)]);
}

#[test]
fn resume_hello_takes_index_one_and_carries_the_roster_epoch() {
    let resume = Hello {
        kind: HelloKind::Resume { roster_epoch: 7 },
        ..hello()
    };
    let bytes = encode_frame(&ControlMessage::Hello(resume.clone()));
    assert!(bytes.ends_with(&[0x82, 0x01, 0x81, 0x07]), "{bytes:02x?}");
    assert_eq!(decode_all(&bytes), vec![ControlMessage::Hello(resume)]);
}
