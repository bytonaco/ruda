//! Frozen wire bytes of `proto 1.0`. Changing an index, a field order or a
//! header layout changes these vectors and fails CI. Never edit a vector to
//! make this pass: add a new message or field instead (docs/protocol.md).

use ruda_proto::{
    Admitted, Caps, Codec, ControlMessage, Delivery, EndpointId, FrameDecoder, FrameFlags, Hello,
    HelloKind, Incompatible, Invite, InviteToken, KeyframeReason, PauseReason, Preset, Profile,
    ProtoVersion, RoomId, Roster, RosterEntry, STREAM_AVATAR, STREAM_VIDEO_FRAME, ShareId,
    ShareState, ShareStatus, VIDEO_HEADER_LEN, VideoFrameHeader, Welcome, decode_video_frame,
    encode_frame, encode_video_frame,
};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

const V1_0: ProtoVersion = ProtoVersion { major: 1, minor: 0 };

fn roster() -> Roster {
    Roster {
        epoch: 3,
        members: vec![RosterEntry {
            endpoint_id: EndpointId([1; 32]),
            relay_url: "https://r.example".into(),
            name: "Ana".into(),
        }],
    }
}

fn share(state: ShareStatus) -> ControlMessage {
    ControlMessage::ShareState(ShareState {
        share_id: ShareId(0x0102_0304_0506_0708),
        generation: 2,
        state,
        codec: Codec::Hevc,
        preset: Preset::Light,
        width: 2560,
        height: 1440,
        fps: 30,
        has_audio: true,
    })
}

/// Every control message, with its bytes as `proto 1.0` wrote them.
fn control_vectors() -> Vec<(&'static str, ControlMessage, &'static str)> {
    let share_id = ShareId(7);
    vec![
        (
            "hello",
            ControlMessage::Hello(Hello {
                proto: V1_0,
                app_version: "1.0.0".into(),
                caps: Caps(3),
                room_id: RoomId([7; 16]),
                kind: HelloKind::Knock {
                    invite_token: InviteToken([9; 16]),
                    profile: Profile { name: "Ana".into() },
                },
            }),
            "388200818582010065312e302e3003500707070707070707070707070707070782008250090909090909090909090909090909098163416e61",
        ),
        (
            "welcome",
            ControlMessage::Welcome(Welcome {
                proto: V1_0,
                app_version: "1.0.0".into(),
                caps: Caps(1),
            }),
            "0e8201818382010065312e302e3001",
        ),
        (
            "admitted",
            ControlMessage::Admitted(Admitted { roster: roster() }),
            "408202818182038183582001010101010101010101010101010101010101010101010101010101010101017168747470733a2f2f722e6578616d706c6563416e61",
        ),
        (
            "roster",
            ControlMessage::Roster(roster()),
            "3f82038182038183582001010101010101010101010101010101010101010101010101010101010101017168747470733a2f2f722e6578616d706c6563416e61",
        ),
        (
            "share_state_live",
            share(ShareStatus::Live),
            "1c820481891b0102030405060708028200800102190a001905a0181ef5",
        ),
        (
            "share_state_paused",
            share(ShareStatus::Paused(PauseReason::SourceClosed)),
            "1d820481891b010203040506070802820181000102190a001905a0181ef5",
        ),
        (
            "share_state_minimised",
            share(ShareStatus::Minimised),
            "1c820481891b0102030405060708028202800102190a001905a0181ef5",
        ),
        (
            "share_state_ended",
            share(ShareStatus::Ended),
            "1c820481891b0102030405060708028203800102190a001905a0181ef5",
        ),
        (
            "subscribe",
            ControlMessage::Subscribe { share_id },
            "0482058107",
        ),
        (
            "unsubscribe",
            ControlMessage::Unsubscribe { share_id },
            "0482068107",
        ),
        (
            "keyframe_request",
            ControlMessage::KeyframeRequest {
                share_id,
                reason: KeyframeReason::DecoderReset,
            },
            "058207820703",
        ),
        (
            "incompatible",
            ControlMessage::Incompatible(Incompatible {
                proto: ProtoVersion { major: 2, minor: 1 },
                app_version: "2.1.0".into(),
            }),
            "0d8208818282020165322e312e30",
        ),
        (
            "profile",
            ControlMessage::Profile(Profile { name: "Ana".into() }),
            "088209818163416e61",
        ),
        (
            "delivery",
            ControlMessage::Delivery {
                share_id,
                delivery: Delivery::Weak,
            },
            "05820a820701",
        ),
        (
            "relay_changed",
            ControlMessage::RelayChanged {
                url: "https://r.example".into(),
            },
            "15820c817168747470733a2f2f722e6578616d706c65",
        ),
        (
            "ltr_recovery",
            ControlMessage::LtrRecovery {
                share_id,
                last_good_frame_id: 9,
            },
            "05820d820709",
        ),
        (
            "ltr_ack",
            ControlMessage::LtrAck {
                share_id,
                frame_id: 8,
            },
            "05820e820708",
        ),
        (
            "caps_changed",
            ControlMessage::CapsChanged { caps: Caps(2) },
            "04820f8102",
        ),
    ]
}

#[test]
fn every_control_message_encodes_to_its_golden_bytes() {
    for (name, msg, hex) in control_vectors() {
        assert_eq!(encode_frame(&msg), unhex(hex), "{name}");
    }
}

#[test]
fn every_golden_control_vector_still_decodes() {
    for (name, msg, hex) in control_vectors() {
        let mut d = FrameDecoder::default();
        d.push(&unhex(hex));
        assert_eq!(d.next_message(), Ok(Some(msg)), "{name}");
        assert_eq!(d.next_message(), Ok(None), "{name}");
    }
}

#[test]
fn control_message_indices_are_frozen() {
    // Byte after the one-byte length and the array header is the variant index.
    let indices: Vec<_> = control_vectors()
        .into_iter()
        .map(|(name, _, hex)| (name, unhex(hex)[2]))
        .collect();
    assert_eq!(
        indices,
        [
            ("hello", 0),
            ("welcome", 1),
            ("admitted", 2),
            ("roster", 3),
            ("share_state_live", 4),
            ("share_state_paused", 4),
            ("share_state_minimised", 4),
            ("share_state_ended", 4),
            ("subscribe", 5),
            ("unsubscribe", 6),
            ("keyframe_request", 7),
            ("incompatible", 8),
            ("profile", 9),
            ("delivery", 10),
            ("relay_changed", 12),
            ("ltr_recovery", 13),
            ("ltr_ack", 14),
            ("caps_changed", 15),
        ]
    );
}

fn video_header() -> VideoFrameHeader {
    VideoFrameHeader {
        share_id: ShareId(0x11),
        generation: 3,
        frame_id: 0x0102_0304_0506_0708,
        layer: 1,
        flags: FrameFlags(5),
        capture_ts_us: 1_000_000,
        send_ts_us: 1_000_500,
    }
}

const VIDEO_FRAME: &str =
    "0028001100000000000000030000000807060504030201010540420f000000000034440f0000000000706179";

#[test]
fn video_frame_stream_golden_bytes() {
    assert_eq!(
        encode_video_frame(&video_header(), b"pay"),
        unhex(VIDEO_FRAME)
    );
    let bytes = unhex(VIDEO_FRAME);
    assert_eq!(
        decode_video_frame(&bytes),
        Ok((video_header(), &b"pay"[..]))
    );
}

#[test]
fn stream_types_and_header_len_are_frozen() {
    assert_eq!(STREAM_VIDEO_FRAME, 0);
    assert_eq!(STREAM_AVATAR, 1);
    assert_eq!(VIDEO_HEADER_LEN, 40);
    // `header_len` sits right after the stream type, little endian.
    assert_eq!(&unhex(VIDEO_FRAME)[1..3], [40, 0]);
}

#[test]
fn invite_text_golden() {
    let invite = Invite {
        owner: EndpointId([1; 32]),
        relay_url: "https://r.example".into(),
        room_id: RoomId([2; 16]),
        token: InviteToken([3; 16]),
    };
    let text = "aeaqcaibaeaqcaibaeaqcaibaeaqcaibaeaqcaibaeaqcaibaeaqcaqcaibaeaqcaibaeaqcaibaeaqdambqgaydambqgaydambqgaydnb2hi4dthixs64romv4gc3lqnrsq";
    assert_eq!(invite.to_text(), text);
    assert_eq!(Invite::parse(text), Ok(invite));
}
