//! HEVC scenarios: offered only when every Member decodes it, and a Share
//! that falls back to H.264 when one cannot.

use ruda_proto::{Caps, Codec, ShareId};
use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

fn both() -> Caps {
    Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0)
}

/// A Room Owner who encodes and decodes HEVC.
fn owner(sim: &mut Sim) -> PeerIx {
    sim.add_owner_with_caps("Owner", both())
}

fn join(sim: &mut Sim, owner: PeerIx, name: &str, caps: Caps) -> PeerIx {
    let invite = sim.invite(owner);
    let joiner = sim.add_joiner_with_caps(name, invite, caps);
    assert!(sim.run_until(SECOND, |s| s.requests(owner) == [joiner]));
    sim.admit(owner, joiner);
    assert!(sim.run_until(SECOND, |s| matches!(
        s.join_state(joiner),
        JoinState::Admitted(_)
    )));
    joiner
}

fn codec_seen(sim: &Sim, viewer: PeerIx) -> Option<Codec> {
    sim.shares_seen(viewer).first().map(|(_, s)| s.codec)
}

fn generation_seen(sim: &Sim, viewer: PeerIx) -> Option<u32> {
    sim.shares_seen(viewer).first().map(|(_, s)| s.generation)
}

/// Waits until `viewer` shows `n` more frames of `share` than now.
fn shows_more(sim: &mut Sim, viewer: PeerIx, share: ShareId, n: usize) -> bool {
    let want = sim.shown(viewer, share).len() + n;
    sim.run_until(5 * SECOND, |s| s.shown(viewer, share).len() >= want)
}

#[test]
fn hevc_is_offered_when_every_member_decodes_it() {
    check("hevc_is_offered_when_every_member_decodes_it", |sim| {
        let o = owner(sim);
        let m = join(sim, o, "Ana", both());
        // The Room has to hear Ana's caps first.
        assert!(sim.run_until(SECOND, |s| s.hevc_blockers(o).is_empty()));
        let share = sim.start_share_codec(o, Codec::Hevc).unwrap();
        assert!(sim.run_until(SECOND, |s| codec_seen(s, m) == Some(Codec::Hevc)));
        sim.watch(m, share);
        assert!(shows_more(sim, m, share, 20));
        assert_eq!(sim.decode_errors(m), 0);
    });
}

#[test]
fn a_member_without_hevc_decode_keeps_the_share_on_h264() {
    check(
        "a_member_without_hevc_decode_keeps_the_share_on_h264",
        |sim| {
            let o = owner(sim);
            let m = join(sim, o, "Ana", both());
            let old = join(sim, o, "Old", Caps::empty());
            assert!(sim.run_until(SECOND, |s| s.hevc_blockers(o).len() == 1));
            assert_eq!(sim.hevc_blockers(o), [sim.id(old)]);
            sim.start_share_codec(o, Codec::Hevc).unwrap();
            assert!(sim.run_until(SECOND, |s| codec_seen(s, m) == Some(Codec::H264)));
        },
    );
}

#[test]
fn hevc_downgrades_when_a_non_capable_member_joins() {
    check("hevc_downgrades_when_a_non_capable_member_joins", |sim| {
        let o = owner(sim);
        let m = join(sim, o, "Ana", both());
        assert!(sim.run_until(SECOND, |s| s.hevc_blockers(o).is_empty()));
        let share = sim.start_share_codec(o, Codec::Hevc).unwrap();
        assert!(sim.run_until(SECOND, |s| codec_seen(s, m) == Some(Codec::Hevc)));
        sim.watch(m, share);
        assert!(shows_more(sim, m, share, 20));
        let idrs = sim.keyframe_times(o).len();

        join(sim, o, "Old", Caps::empty());
        assert!(sim.run_until(2 * SECOND, |s| codec_seen(s, m) == Some(Codec::H264)));
        assert_eq!(generation_seen(sim, m), Some(1));
        // The new encoder starts on an IDR, and Ana's Viewer plays on.
        assert!(sim.run_until(SECOND, |s| s.keyframe_times(o).len() > idrs));
        assert!(shows_more(sim, m, share, 20));
        // Once only: no flapping back.
        sim.run_for(3 * SECOND);
        assert_eq!(codec_seen(sim, m), Some(Codec::H264));
        assert_eq!(generation_seen(sim, m), Some(1));
    });
}

#[test]
fn a_capable_member_joining_keeps_hevc() {
    check("a_capable_member_joining_keeps_hevc", |sim| {
        let o = owner(sim);
        let m = join(sim, o, "Ana", both());
        assert!(sim.run_until(SECOND, |s| s.hevc_blockers(o).is_empty()));
        sim.start_share_codec(o, Codec::Hevc).unwrap();
        assert!(sim.run_until(SECOND, |s| codec_seen(s, m) == Some(Codec::Hevc)));
        join(sim, o, "Bia", both());
        sim.run_for(3 * SECOND);
        assert_eq!(codec_seen(sim, m), Some(Codec::Hevc));
        assert_eq!(generation_seen(sim, m), Some(0));
    });
}

#[test]
fn a_viewer_that_cannot_decode_hevc_tells_the_sharer_and_the_share_falls_back() {
    check("a_viewer_whose_hevc_decode_fails_falls_back", |sim| {
        let o = owner(sim);
        let m = join(sim, o, "Ana", both());
        assert!(sim.run_until(SECOND, |s| s.hevc_blockers(o).is_empty()));
        // Ana's driver advertised HEVC decode, but it fails when used.
        sim.break_hevc_decode(m);
        let share = sim.start_share_codec(o, Codec::Hevc).unwrap();
        assert!(sim.run_until(SECOND, |s| codec_seen(s, m) == Some(Codec::Hevc)));
        sim.watch(m, share);
        // After the retry budget, Ana sends CapsChanged and the Sharer
        // falls back; Ana then plays H.264.
        assert!(sim.run_until(15 * SECOND, |s| codec_seen(s, m) == Some(Codec::H264)));
        assert_eq!(sim.hevc_blockers(o), [sim.id(m)]);
        assert!(shows_more(sim, m, share, 20));
    });
}
