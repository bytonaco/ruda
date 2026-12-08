//! What a Share captures travels with its state.

use ruda_proto::{
    Codec, ControlMessage, EndpointId, Preset, ShareId, ShareSource, ShareState, ShareStatus,
    SourceKind,
};
use ruda_room::{Command, ShareEvent, Shares};

const ME: EndpointId = EndpointId([0; 32]);
const MINE: ShareId = ShareId(100);
const THEIRS: ShareId = ShareId(200);

fn peer(n: u8) -> EndpointId {
    EndpointId([n; 32])
}

fn state(share_id: ShareId, generation: u32) -> ShareState {
    ShareState {
        share_id,
        generation,
        state: ShareStatus::Live,
        codec: Codec::H264,
        preset: Preset::Balanced,
        width: 1280,
        height: 720,
        fps: 30,
        has_audio: false,
    }
}

fn source(share_id: ShareId, generation: u32, name: &str) -> ShareSource {
    ShareSource {
        share_id,
        generation,
        kind: SourceKind::Window,
        name: name.into(),
    }
}

fn drain(s: &mut Shares) -> Vec<Command> {
    std::iter::from_fn(|| s.poll_command()).collect()
}

fn room() -> Shares {
    let mut s = Shares::new(ME);
    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2)]));
    s
}

fn send(to: u8, msg: ControlMessage) -> Command {
    Command::Send { to: peer(to), msg }
}

#[test]
fn the_source_goes_to_every_member_and_to_late_joiners() {
    let mut s = room();
    s.start_share(MINE, Preset::Balanced).unwrap();
    s.handle(ShareEvent::MediaState(state(MINE, 0)));
    s.handle(ShareEvent::MediaSource(source(MINE, 0, "Docs")));
    drain(&mut s);

    s.handle(ShareEvent::MediaState(state(MINE, 1)));
    s.handle(ShareEvent::MediaSource(source(MINE, 1, "Slides")));
    let sent = drain(&mut s);
    assert!(sent.contains(&send(
        1,
        ControlMessage::ShareSource(source(MINE, 1, "Slides"))
    )));
    assert!(sent.contains(&send(
        2,
        ControlMessage::ShareSource(source(MINE, 1, "Slides"))
    )));

    s.handle(ShareEvent::Members(vec![ME, peer(1), peer(2), peer(3)]));
    assert_eq!(
        drain(&mut s),
        [
            send(3, ControlMessage::ShareState(state(MINE, 1))),
            send(3, ControlMessage::ShareSource(source(MINE, 1, "Slides"))),
        ]
    );
}

#[test]
fn a_viewer_knows_the_sharers_source_and_the_newest_wins() {
    let mut s = room();
    let received = |s: &mut Shares, msg| s.handle(ShareEvent::Received { from: peer(1), msg });
    // A Source before any Share is ignored.
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 0, "Early")),
    );
    assert_eq!(s.source_of(peer(1)), None);

    received(&mut s, ControlMessage::ShareState(state(THEIRS, 0)));
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 0, "Docs")),
    );
    assert_eq!(s.source_of(peer(1)).unwrap().name, "Docs");

    received(&mut s, ControlMessage::ShareState(state(THEIRS, 1)));
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 1, "Slides")),
    );
    // A late message of the old generation does not bring the old back.
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 0, "Docs")),
    );
    assert_eq!(s.source_of(peer(1)).unwrap().name, "Slides");

    // The name is cleaned like any name from the wire.
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 2, "Slides\u{202e}\n")),
    );
    assert_eq!(s.source_of(peer(1)).unwrap().name, "Slides");
}

#[test]
fn the_source_goes_when_the_share_ends_or_the_member_leaves() {
    let mut s = room();
    let received = |s: &mut Shares, msg| s.handle(ShareEvent::Received { from: peer(1), msg });
    received(&mut s, ControlMessage::ShareState(state(THEIRS, 0)));
    received(
        &mut s,
        ControlMessage::ShareSource(source(THEIRS, 0, "Docs")),
    );
    let mut ended = state(THEIRS, 0);
    ended.state = ShareStatus::Ended;
    received(&mut s, ControlMessage::ShareState(ended));
    assert_eq!(s.source_of(peer(1)), None);

    received(&mut s, ControlMessage::ShareState(state(ShareId(201), 0)));
    received(
        &mut s,
        ControlMessage::ShareSource(source(ShareId(201), 0, "Docs")),
    );
    s.handle(ShareEvent::Members(vec![ME, peer(2)]));
    assert_eq!(s.source_of(peer(1)), None);
}
