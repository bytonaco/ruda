use ruda_proto::{
    Caps, Codec, ControlMessage, Delivery, EndpointId, KeyframeReason, Preset, ShareId, ShareState,
    ShareStatus,
};
use ruda_room::{Command, MediaCommand, ShareError, ShareEvent, Shares};

const ME: EndpointId = EndpointId([0; 32]);
const MINE: ShareId = ShareId(100);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn state(share_id: ShareId, state: ShareStatus) -> ShareState {
    ShareState {
        share_id,
        generation: 0,
        state,
        codec: Codec::H264,
        preset: Preset::Balanced,
        width: 2560,
        height: 1440,
        fps: 30,
        has_audio: false,
    }
}

/// Local Member in a Room with peers 1 and 2.
fn room() -> Shares {
    let mut s = Shares::new(ME);
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2)]));
    s
}

fn drain(s: &mut Shares) -> Vec<Command> {
    std::iter::from_fn(|| s.poll_command()).collect()
}

fn media(cmd: MediaCommand) -> Command {
    Command::Media(cmd)
}

/// Local Member sharing, media has reported it live.
fn sharing() -> Shares {
    let mut s = room();
    s.start_share(MINE, Preset::Balanced).unwrap();
    s.handle(ShareEvent::MediaState(state(MINE, ShareStatus::Live)));
    drain(&mut s);
    s
}

#[test]
fn one_share_per_member() {
    let mut s = room();
    assert_eq!(s.start_share(MINE, Preset::Balanced), Ok(()));
    assert_eq!(
        s.start_share(ShareId(101), Preset::Light),
        Err(ShareError::AlreadySharing)
    );
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::StartShare {
            share_id: MINE,
            preset: Preset::Balanced,
            codec: Codec::H264,
        })]
    );
}

#[test]
fn share_state_goes_directly_to_every_member() {
    let mut s = room();
    s.start_share(MINE, Preset::Balanced).unwrap();
    drain(&mut s);
    let live = state(MINE, ShareStatus::Live);
    s.handle(ShareEvent::MediaState(live));
    assert_eq!(
        drain(&mut s),
        [1, 2].map(|n| Command::Send {
            to: peer(n),
            msg: ControlMessage::ShareState(live)
        })
    );
}

#[test]
fn a_member_who_joins_later_learns_the_share() {
    let mut s = sharing();
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2), peer(3)]));
    assert_eq!(
        drain(&mut s),
        [Command::Send {
            to: peer(3),
            msg: ControlMessage::ShareState(state(MINE, ShareStatus::Live))
        }]
    );
}

#[test]
fn only_subscribed_members_become_viewers() {
    let mut s = sharing();
    let subscribe = ControlMessage::Subscribe { share_id: MINE };
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: subscribe.clone(),
    });
    // Not a Member: ignored.
    s.handle(ShareEvent::Received {
        from: peer(9),
        msg: subscribe,
    });
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::AddViewer {
            share_id: MINE,
            viewer: peer(1)
        })]
    );
    assert_eq!(s.viewers(), [peer(1)]);
}

#[test]
fn viewers_leave_on_unsubscribe_or_disconnect() {
    let mut s = sharing();
    for n in [1, 2] {
        s.handle(ShareEvent::Received {
            from: peer(n),
            msg: ControlMessage::Subscribe { share_id: MINE },
        });
    }
    drain(&mut s);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Unsubscribe { share_id: MINE },
    });
    s.handle(ShareEvent::Disconnected(peer(2)));
    assert_eq!(
        drain(&mut s),
        [1, 2].map(|n| media(MediaCommand::RemoveViewer {
            share_id: MINE,
            viewer: peer(n)
        }))
    );
    assert!(s.viewers().is_empty());
}

#[test]
fn keyframe_requests_from_viewers_reach_media() {
    let mut s = sharing();
    let request = ControlMessage::KeyframeRequest {
        share_id: MINE,
        reason: KeyframeReason::Loss,
    };
    // Not a Viewer yet: ignored.
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: request.clone(),
    });
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Subscribe { share_id: MINE },
    });
    drain(&mut s);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: request,
    });
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::KeyframeRequest {
            share_id: MINE,
            viewer: peer(1),
            reason: KeyframeReason::Loss
        })]
    );
}

#[test]
fn stopping_ends_the_share_once_media_reports_it() {
    let mut s = sharing();
    s.handle(ShareEvent::Stop);
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::StopShare { share_id: MINE })]
    );
    let ended = state(MINE, ShareStatus::Ended);
    s.handle(ShareEvent::MediaState(ended));
    assert_eq!(drain(&mut s).len(), 2);
    assert_eq!(s.start_share(ShareId(101), Preset::Light), Ok(()));
}

#[test]
fn watching_subscribes_to_the_sharer() {
    let mut s = room();
    let theirs = ShareId(7);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Live)),
    });
    assert_eq!(s.shares(), [(peer(1), state(theirs, ShareStatus::Live))]);
    s.handle(ShareEvent::Watch(theirs));
    s.handle(ShareEvent::RequestKeyframe {
        share_id: theirs,
        reason: KeyframeReason::Stall,
    });
    s.handle(ShareEvent::Unwatch(theirs));
    assert_eq!(
        drain(&mut s),
        [
            ControlMessage::Subscribe { share_id: theirs },
            ControlMessage::KeyframeRequest {
                share_id: theirs,
                reason: KeyframeReason::Stall
            },
            ControlMessage::Unsubscribe { share_id: theirs },
        ]
        .map(|msg| Command::Send { to: peer(1), msg })
    );
    assert!(!s.is_watching(theirs));
}

#[test]
fn a_members_newer_share_replaces_its_old_one() {
    let mut s = room();
    for id in [7, 8] {
        s.handle(ShareEvent::Received {
            from: peer(1),
            msg: ControlMessage::ShareState(state(ShareId(id), ShareStatus::Live)),
        });
    }
    s.handle(ShareEvent::Received {
        from: peer(2),
        msg: ControlMessage::ShareState(state(ShareId(9), ShareStatus::Live)),
    });
    s.handle(ShareEvent::Received {
        from: peer(2),
        msg: ControlMessage::ShareState(state(ShareId(9), ShareStatus::Ended)),
    });
    assert_eq!(
        s.shares(),
        [(peer(1), state(ShareId(8), ShareStatus::Live))]
    );
}

#[test]
fn a_dropped_link_keeps_the_tile_and_stalls_it() {
    let mut s = room();
    let theirs = ShareId(7);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Live)),
    });
    s.handle(ShareEvent::Watch(theirs));
    drain(&mut s);
    s.handle(ShareEvent::LinkDown(peer(1)));
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::Stalled { share_id: theirs })]
    );
    assert_eq!(s.shares(), [(peer(1), state(theirs, ShareStatus::Live))]);
    assert!(s.is_watching(theirs));
    assert!(s.is_reconnecting(peer(1)));
}

#[test]
fn reconnect_resubscribes_so_the_viewer_gets_an_idr() {
    let mut s = room();
    let theirs = ShareId(7);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Live)),
    });
    s.handle(ShareEvent::Watch(theirs));
    s.handle(ShareEvent::LinkDown(peer(1)));
    drain(&mut s);
    s.handle(ShareEvent::LinkUp(peer(1)));
    assert_eq!(
        drain(&mut s),
        [Command::Send {
            to: peer(1),
            msg: ControlMessage::Subscribe { share_id: theirs }
        }]
    );
    assert!(!s.is_reconnecting(peer(1)));
}

#[test]
fn sharer_drops_a_lost_viewer_and_retells_its_share_on_return() {
    let mut s = sharing();
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Subscribe { share_id: MINE },
    });
    drain(&mut s);
    s.handle(ShareEvent::LinkDown(peer(1)));
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::RemoveViewer {
            share_id: MINE,
            viewer: peer(1)
        })]
    );
    s.handle(ShareEvent::LinkUp(peer(1)));
    assert_eq!(
        drain(&mut s),
        [Command::Send {
            to: peer(1),
            msg: ControlMessage::ShareState(state(MINE, ShareStatus::Live))
        }]
    );
    // The returning Viewer resubscribes and becomes a Viewer again.
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Subscribe { share_id: MINE },
    });
    assert_eq!(s.viewers(), [peer(1)]);
}

#[test]
fn the_sharer_tells_only_that_viewer_what_its_path_gets() {
    let mut s = sharing();
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Subscribe { share_id: MINE },
    });
    drain(&mut s);
    for viewer in [peer(1), peer(2)] {
        s.handle(ShareEvent::Delivery {
            share_id: MINE,
            viewer,
            delivery: Delivery::Weak,
        });
    }
    // Peer 2 does not watch: nothing goes to it.
    assert_eq!(
        drain(&mut s),
        [Command::Send {
            to: peer(1),
            msg: ControlMessage::Delivery {
                share_id: MINE,
                delivery: Delivery::Weak
            }
        }]
    );
}

#[test]
fn a_viewer_learns_what_its_path_gets_from_that_sharer_only() {
    let mut s = room();
    let theirs = ShareId(7);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Live)),
    });
    s.handle(ShareEvent::Watch(theirs));
    assert_eq!(s.delivery(theirs), Delivery::Full);
    let told = |delivery| ControlMessage::Delivery {
        share_id: theirs,
        delivery,
    };
    s.handle(ShareEvent::Received {
        from: peer(2),
        msg: told(Delivery::Paused),
    });
    assert_eq!(s.delivery(theirs), Delivery::Full);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: told(Delivery::Paused),
    });
    assert_eq!(s.delivery(theirs), Delivery::Paused);
    // Watching anew starts from every frame until told otherwise.
    s.handle(ShareEvent::Unwatch(theirs));
    assert_eq!(s.delivery(theirs), Delivery::Full);
    s.handle(ShareEvent::Watch(theirs));
    assert_eq!(s.delivery(theirs), Delivery::Full);
}

/// Watching peer 1's live Share 7, its link up.
fn watching() -> (Shares, ShareId) {
    let mut s = room();
    let theirs = ShareId(7);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Live)),
    });
    s.handle(ShareEvent::LinkUp(peer(1)));
    s.handle(ShareEvent::Watch(theirs));
    drain(&mut s);
    (s, theirs)
}

#[test]
fn ltr_recovery_and_acks_go_to_the_sharer() {
    let (mut s, theirs) = watching();
    s.handle(ShareEvent::LtrAck {
        share_id: theirs,
        frame_id: 8,
    });
    s.handle(ShareEvent::LtrRecovery {
        share_id: theirs,
        last_good_frame_id: 19,
    });
    // Not watched: nothing goes out.
    s.handle(ShareEvent::LtrAck {
        share_id: ShareId(99),
        frame_id: 1,
    });
    assert_eq!(
        drain(&mut s),
        [
            ControlMessage::LtrAck {
                share_id: theirs,
                frame_id: 8
            },
            ControlMessage::LtrRecovery {
                share_id: theirs,
                last_good_frame_id: 19
            },
        ]
        .map(|msg| Command::Send { to: peer(1), msg })
    );
}

#[test]
fn ltr_messages_from_viewers_reach_media() {
    let mut s = sharing();
    let ack = ControlMessage::LtrAck {
        share_id: MINE,
        frame_id: 8,
    };
    // Not a Viewer yet: ignored.
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ack.clone(),
    });
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Subscribe { share_id: MINE },
    });
    drain(&mut s);
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ack,
    });
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::LtrRecovery {
            share_id: MINE,
            last_good_frame_id: 19,
        },
    });
    assert_eq!(
        drain(&mut s),
        [
            media(MediaCommand::LtrAck {
                share_id: MINE,
                viewer: peer(1),
                frame_id: 8
            }),
            media(MediaCommand::LtrRecovery {
                share_id: MINE,
                viewer: peer(1),
                last_good_frame_id: 19
            }),
        ]
    );
}

#[test]
fn frames_are_expected_only_from_a_live_reachable_unpaused_share() {
    let (mut s, theirs) = watching();
    assert!(s.expects_frames(theirs));
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Delivery {
            share_id: theirs,
            delivery: Delivery::Paused,
        },
    });
    assert!(!s.expects_frames(theirs), "paused Viewer");
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::Delivery {
            share_id: theirs,
            delivery: Delivery::Weak,
        },
    });
    assert!(s.expects_frames(theirs));
    s.handle(ShareEvent::LinkDown(peer(1)));
    assert!(!s.expects_frames(theirs), "link down");
    s.handle(ShareEvent::LinkUp(peer(1)));
    assert!(s.expects_frames(theirs));
    s.handle(ShareEvent::Received {
        from: peer(1),
        msg: ControlMessage::ShareState(state(theirs, ShareStatus::Minimised)),
    });
    assert!(!s.expects_frames(theirs), "not live");
    s.handle(ShareEvent::Unwatch(theirs));
    assert!(!s.expects_frames(theirs));
}

fn both() -> Caps {
    Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0)
}

/// Local Member able to encode HEVC, in a Room with peers 1 and 2.
fn hevc_room() -> Shares {
    let mut s = Shares::with_caps(ME, both());
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2)]));
    s
}

fn caps(s: &mut Shares, n: u8, caps: Caps) {
    s.handle(ShareEvent::Caps {
        from: peer(n),
        caps,
    });
}

fn start_codec(s: &mut Shares) -> Codec {
    s.start_share_codec(MINE, Preset::Balanced, Codec::Hevc)
        .unwrap();
    let Some(Command::Media(MediaCommand::StartShare { codec, .. })) = drain(s).pop() else {
        panic!("no StartShare")
    };
    codec
}

fn hevc_live(s: &mut Shares) {
    let mut live = state(MINE, ShareStatus::Live);
    live.codec = Codec::Hevc;
    s.handle(ShareEvent::MediaState(live));
    drain(s);
}

#[test]
fn hevc_starts_only_when_every_member_decodes_it() {
    let mut s = hevc_room();
    caps(&mut s, 1, Caps::HEVC_DECODE);
    assert_eq!(s.hevc_blockers(), [peer(2)], "unknown caps block");
    assert_eq!(start_codec(&mut s), Codec::H264);

    let mut s = hevc_room();
    caps(&mut s, 1, Caps::HEVC_DECODE);
    caps(&mut s, 2, Caps::HEVC_DECODE);
    assert!(s.hevc_blockers().is_empty());
    assert_eq!(start_codec(&mut s), Codec::Hevc);
}

#[test]
fn hevc_needs_the_sharers_own_hardware_encode() {
    let mut s = Shares::with_caps(ME, Caps::HEVC_DECODE);
    s.handle(ShareEvent::Members(vec![ME, peer(1)]));
    caps(&mut s, 1, Caps::HEVC_DECODE);
    assert!(!s.can_offer_hevc());
    assert_eq!(start_codec(&mut s), Codec::H264);
}

#[test]
fn a_non_capable_member_joining_mid_share_switches_to_h264() {
    let mut s = hevc_room();
    caps(&mut s, 1, Caps::HEVC_DECODE);
    caps(&mut s, 2, Caps::HEVC_DECODE);
    assert_eq!(start_codec(&mut s), Codec::Hevc);
    hevc_live(&mut s);

    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2), peer(3)]));
    drain(&mut s);
    // A joiner whose caps are not known yet changes nothing.
    assert!(drain(&mut s).is_empty());
    caps(&mut s, 3, Caps::empty());
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::SwitchCodec {
            share_id: MINE,
            codec: Codec::H264
        })]
    );
    // Once only.
    caps(&mut s, 3, Caps::empty());
    assert!(drain(&mut s).is_empty());
}

#[test]
fn a_capable_joiner_keeps_hevc() {
    let mut s = hevc_room();
    caps(&mut s, 1, Caps::HEVC_DECODE);
    caps(&mut s, 2, Caps::HEVC_DECODE);
    start_codec(&mut s);
    hevc_live(&mut s);
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2), peer(3)]));
    drain(&mut s);
    caps(&mut s, 3, Caps::HEVC_DECODE);
    assert!(drain(&mut s).is_empty());
}

#[test]
fn caps_changed_from_a_viewer_switches_to_h264() {
    let mut s = hevc_room();
    caps(&mut s, 1, Caps::HEVC_DECODE);
    caps(&mut s, 2, Caps::HEVC_DECODE);
    start_codec(&mut s);
    hevc_live(&mut s);
    s.handle(ShareEvent::Received {
        from: peer(2),
        msg: ControlMessage::CapsChanged {
            caps: Caps::empty(),
        },
    });
    assert_eq!(
        drain(&mut s),
        [media(MediaCommand::SwitchCodec {
            share_id: MINE,
            codec: Codec::H264
        })]
    );
}

#[test]
fn a_failed_decode_tells_every_member_and_drops_the_local_flag() {
    let mut s = Shares::with_caps(ME, both());
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2)]));
    s.handle(ShareEvent::DecodeFailed);
    let expected = Caps::HEVC_ENCODE;
    assert_eq!(s.local_caps(), expected);
    assert_eq!(
        drain(&mut s),
        [1, 2].map(|n| Command::Send {
            to: peer(n),
            msg: ControlMessage::CapsChanged { caps: expected }
        })
    );
}

#[test]
fn a_member_whose_link_was_down_when_the_share_ended_hears_it_on_return() {
    let mut s = sharing();
    s.handle(ShareEvent::LinkDown(peer(1)));
    s.handle(ShareEvent::Stop);
    let ended = state(MINE, ShareStatus::Ended);
    s.handle(ShareEvent::MediaState(ended));
    drain(&mut s);
    s.handle(ShareEvent::LinkUp(peer(1)));
    assert_eq!(
        drain(&mut s),
        [Command::Send {
            to: peer(1),
            msg: ControlMessage::ShareState(ended),
        }]
    );

    // A new Share replaces the old end: only it is told on return.
    s.start_share(ShareId(101), Preset::Balanced).unwrap();
    drain(&mut s);
    s.handle(ShareEvent::LinkDown(peer(1)));
    s.handle(ShareEvent::LinkUp(peer(1)));
    assert!(drain(&mut s).is_empty(), "nothing live to tell yet");
}
