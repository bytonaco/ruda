//! Current build against the frozen copy of the last released minor.

#[path = "frozen/proto_1_0.rs"]
mod v1_0;

use ruda_proto as cur;

fn body(frame: &[u8]) -> &[u8] {
    let (len, used) = cur::varint::read(frame).unwrap();
    assert_eq!(frame.len(), used + len as usize);
    &frame[used..]
}

fn current_messages() -> Vec<cur::ControlMessage> {
    let roster = cur::Roster {
        epoch: 2,
        members: vec![cur::RosterEntry {
            endpoint_id: cur::EndpointId([1; 32]),
            relay_url: "https://r.example".into(),
            name: "Ana".into(),
        }],
    };
    vec![
        cur::ControlMessage::Hello(cur::Hello {
            proto: cur::PROTO,
            app_version: "1.0.0".into(),
            caps: cur::Caps::HEVC_DECODE,
            room_id: cur::RoomId([7; 16]),
            kind: cur::HelloKind::Knock {
                invite_token: cur::InviteToken([9; 16]),
                profile: cur::Profile { name: "Bia".into() },
            },
        }),
        cur::ControlMessage::Welcome(cur::Welcome {
            proto: cur::PROTO,
            app_version: "1.0.0".into(),
            caps: cur::Caps::empty(),
        }),
        cur::ControlMessage::Admitted(cur::Admitted {
            roster: roster.clone(),
        }),
        cur::ControlMessage::Roster(roster),
        cur::ControlMessage::ShareState(cur::ShareState {
            share_id: cur::ShareId(5),
            generation: 1,
            state: cur::ShareStatus::Live,
            codec: cur::Codec::H264,
            preset: cur::Preset::Balanced,
            width: 1920,
            height: 1080,
            fps: 30,
            has_audio: false,
        }),
        cur::ControlMessage::Subscribe {
            share_id: cur::ShareId(5),
        },
        cur::ControlMessage::KeyframeRequest {
            share_id: cur::ShareId(5),
            reason: cur::KeyframeReason::Loss,
        },
        cur::ControlMessage::Incompatible(cur::Incompatible {
            proto: cur::ProtoVersion { major: 2, minor: 0 },
            app_version: "2.0.0".into(),
        }),
    ]
}

#[test]
fn previous_minor_reads_what_current_writes_and_back() {
    for msg in current_messages() {
        let frame = cur::encode_frame(&msg);
        let old: v1_0::ControlMessage = minicbor::decode(body(&frame)).unwrap();
        // The old reader sees the same bytes when it writes the message back.
        assert_eq!(minicbor::to_vec(&old).unwrap(), body(&frame), "{msg:?}");
        let mut d = cur::FrameDecoder::default();
        let mut framed = Vec::new();
        cur::varint::write(minicbor::to_vec(&old).unwrap().len() as u64, &mut framed);
        framed.extend(minicbor::to_vec(&old).unwrap());
        d.push(&framed);
        assert_eq!(d.next_message(), Ok(Some(msg)));
    }
}

#[test]
fn handshake_between_current_and_previous_minor() {
    // Previous-minor dialer knocks; the current acceptor welcomes it.
    let hello = v1_0::ControlMessage::Hello(v1_0::Hello {
        proto: v1_0::PROTO,
        app_version: "1.0.0".into(),
        caps: v1_0::Caps::HEVC_DECODE,
        room_id: v1_0::RoomId([7; 16]),
        kind: v1_0::HelloKind::Knock {
            invite_token: v1_0::InviteToken([9; 16]),
            profile: v1_0::Profile { name: "Old".into() },
        },
    });
    let mut d = cur::FrameDecoder::default();
    let mut framed = Vec::new();
    let bytes = minicbor::to_vec(&hello).unwrap();
    cur::varint::write(bytes.len() as u64, &mut framed);
    framed.extend(bytes);
    d.push(&framed);
    let Ok(Some(cur::ControlMessage::Hello(h))) = d.next_message() else {
        panic!("current build could not read the previous minor's hello")
    };
    assert_eq!(
        cur::negotiate(cur::PROTO, h.proto),
        cur::Compat::Compatible { minor: 0 }
    );
    let used = cur::Caps::HEVC_DECODE.intersect(h.caps);
    assert!(used.contains(cur::Caps::HEVC_DECODE));

    // The previous-minor reader takes the current welcome.
    let welcome = cur::encode_frame(&cur::ControlMessage::Welcome(cur::Welcome {
        proto: cur::PROTO,
        app_version: "1.0.0".into(),
        caps: used,
    }));
    let old: v1_0::ControlMessage = minicbor::decode(body(&welcome)).unwrap();
    assert!(matches!(old, v1_0::ControlMessage::Welcome(w) if w.proto == v1_0::PROTO));
}
