//! What a reader does with bytes from a newer minor.

use minicbor::Encoder;
use ruda_proto::{
    Caps, ControlMessage, FrameDecoder, FrameError, Hello, HelloKind, InviteToken, PROTO, Profile,
    RoomId, encode_frame, varint,
};

fn framed(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    varint::write(body.len() as u64, &mut out);
    out.extend(body);
    out
}

fn subscribe(id: u64) -> ControlMessage {
    ControlMessage::Subscribe {
        share_id: ruda_proto::ShareId(id),
    }
}

fn all(bytes: &[u8]) -> Result<Vec<ControlMessage>, FrameError> {
    let mut d = FrameDecoder::default();
    d.push(bytes);
    let mut out = Vec::new();
    while let Some(m) = d.next_message()? {
        out.push(m);
    }
    Ok(out)
}

#[test]
fn unknown_message_variant_is_skipped_and_the_stream_continues() {
    let mut e = Encoder::new(Vec::new());
    e.array(2)
        .unwrap()
        .u32(99)
        .unwrap()
        .array(1)
        .unwrap()
        .u8(0)
        .unwrap();
    let mut bytes = framed(e.into_writer());
    bytes.extend(encode_frame(&subscribe(5)));
    assert_eq!(all(&bytes), Ok(vec![subscribe(5)]));
}

#[test]
fn unknown_trailing_fields_of_a_message_are_skipped() {
    // A `Welcome` from a newer minor: two extra fields after `caps`.
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().u8(1).unwrap().array(1).unwrap();
    e.array(5).unwrap();
    e.array(2)
        .unwrap()
        .u16(PROTO.major)
        .unwrap()
        .u16(1)
        .unwrap();
    e.str("1.1.0").unwrap().u64(3).unwrap();
    e.str("new field").unwrap().array(1).unwrap().u8(7).unwrap();
    let mut bytes = framed(e.into_writer());
    bytes.extend(encode_frame(&subscribe(1)));
    let msgs = all(&bytes).unwrap();
    assert_eq!(msgs.len(), 2);
    let ControlMessage::Welcome(w) = &msgs[0] else {
        panic!("not a welcome: {:?}", msgs[0])
    };
    assert_eq!((w.proto.minor, w.caps), (1, Caps(3)));
}

#[test]
fn unknown_hello_kind_skips_the_whole_message() {
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().u8(0).unwrap().array(1).unwrap();
    e.array(5).unwrap();
    e.array(2).unwrap().u16(1).unwrap().u16(0).unwrap();
    e.str("1.0.0").unwrap().u64(0).unwrap();
    e.bytes(&[7; 16]).unwrap();
    e.array(2).unwrap().u8(42).unwrap().array(0).unwrap();
    let mut bytes = framed(e.into_writer());
    bytes.extend(encode_frame(&subscribe(2)));
    assert_eq!(all(&bytes), Ok(vec![subscribe(2)]));
}

#[test]
fn known_hello_still_decodes_with_unknown_trailing_fields() {
    let hello = Hello {
        proto: PROTO,
        app_version: "1.0.0".into(),
        caps: Caps::empty(),
        room_id: RoomId([7; 16]),
        kind: HelloKind::Knock {
            invite_token: InviteToken([9; 16]),
            profile: Profile { name: "Ana".into() },
        },
    };
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().u8(0).unwrap().array(1).unwrap();
    e.array(6).unwrap();
    e.array(2).unwrap().u16(1).unwrap().u16(0).unwrap();
    e.str("1.0.0").unwrap().u64(0).unwrap();
    e.bytes(&[7; 16]).unwrap();
    e.array(2).unwrap().u8(0).unwrap();
    e.array(3).unwrap();
    e.bytes(&[9; 16]).unwrap();
    e.array(2)
        .unwrap()
        .str("Ana")
        .unwrap()
        .str("extra")
        .unwrap();
    // Extra field of the Knock payload, then of the Hello itself.
    e.str("newer knock field").unwrap();
    e.str("newer hello field").unwrap();
    let msgs = all(&framed(e.into_writer())).unwrap();
    assert_eq!(msgs, vec![ControlMessage::Hello(hello)]);
}

#[test]
fn garbage_body_is_malformed_not_skipped() {
    assert_eq!(all(&framed(vec![0xff, 0xff])), Err(FrameError::Malformed));
}

#[test]
fn unknown_codec_in_a_share_state_decodes_as_unknown() {
    // A `ShareState` from a newer minor whose codec index we do not know.
    let mut e = Encoder::new(Vec::new());
    e.array(2).unwrap().u8(4).unwrap().array(1).unwrap();
    e.array(9).unwrap();
    e.u64(5).unwrap().u32(0).unwrap();
    e.array(2).unwrap().u8(0).unwrap().array(0).unwrap(); // Live
    e.u8(77).unwrap(); // codec: unknown
    e.u8(1).unwrap(); // Balanced
    e.u32(1280).unwrap().u32(720).unwrap().u32(30).unwrap();
    e.bool(false).unwrap();
    let msgs = all(&framed(e.into_writer())).unwrap();
    let [ControlMessage::ShareState(state)] = msgs.as_slice() else {
        panic!("not a share state: {msgs:?}")
    };
    assert_eq!(state.codec, ruda_proto::Codec::Unknown);
    assert_eq!(state.width, 1280);
}
